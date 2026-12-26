#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable
)]
//! L4 — screen capture.
//!
//! Linux goes through the xdg-desktop-portal *Screenshot* interface (Wayland
//! native: works on GNOME/KDE without XWayland shims); macOS/Windows go through
//! `xcap`. Both paths return a [`Surface`], never an encoded blob — the data-URL
//! glue belongs to the app layer, not to the engine.
//!
//! Every portal interaction is bounded: a locked or unresponsive session must
//! surface as [`CaptureError::Timeout`], never as a hung UI thread.

pub mod scrolling;
pub mod timelapse;

/// The scrolling-capture entry points, re-exported for the app layer.
pub use scrolling::{ScrollConfig, ScrollEvent, ScrollHandle, spawn_scrolling};

use std::path::PathBuf;
use std::time::Duration;

use snagcraft_raster::{Surface, dims_ok};
use thiserror::Error;

/// Hard cap on how long the screenshot portal may take before we give up.
pub const PORTAL_TIMEOUT: Duration = Duration::from_secs(15);

/// Budget for establishing the session-bus connection itself.
#[cfg(target_os = "linux")]
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Budget for the *interactive* fallback: the user answers a real dialog, so
/// give them the same time as the ScreenCast picker (`scrolling/source.rs`).
pub const PORTAL_INTERACTIVE_TIMEOUT: Duration = Duration::from_secs(120);

/// W43: startup diagnostic — log the D-Bus session environment and probe the
/// portal connection so a wrong/unreachable bus is visible in the portal log.
/// The env is logged synchronously; the connection probe runs off-thread.
///
/// W46: RAW zbus calls only on the probe's own connection. Never build an
/// ashpd `Proxy` here: ashpd caches its connection in a process-global
/// `OnceLock`, and a connection created inside this throwaway runtime dies
/// when the runtime drops — every later portal call in the process (Screenshot,
/// the ScreenCast window picker, GlobalShortcuts) then hangs until its
/// timeout. That was the "no screenshots, no window picker, no hotkeys" bug.
#[cfg(target_os = "linux")]
pub fn diagnose_portal_at_startup() {
    let dbus = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_else(|_| "<unset>".into());
    let xrd = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "<unset>".into());
    let st = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "<unset>".into());
    portal_log(&format!("STARTUP ENV DBUS_SESSION_BUS_ADDRESS={dbus}"));
    portal_log(&format!("STARTUP ENV XDG_RUNTIME_DIR={xrd} XDG_SESSION_TYPE={st}"));
    std::thread::spawn(|| {
        let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(err) => {
                portal_log(&format!("STARTUP PROBE runtime error: {err}"));
                return;
            }
        };
        runtime.block_on(async {
            use ashpd::zbus::Connection;
            let conn = match tokio::time::timeout(Duration::from_secs(8), Connection::session()).await {
                Ok(Ok(c)) => c,
                Ok(Err(e)) => { portal_log(&format!("STARTUP PROBE session() ERR: {e}")); return; }
                Err(_) => { portal_log("STARTUP PROBE session() TIMEOUT 8s"); return; }
            };
            let uniq = conn.unique_name().map(|n| n.to_string()).unwrap_or_else(|| "<none>".into());
            portal_log(&format!("STARTUP PROBE connected unique_name={uniq}"));
            // 1) transport: Peer.Ping (answered by the portal's D-Bus library)
            let ping = tokio::time::timeout(Duration::from_secs(6), conn.call_method(
                Some("org.freedesktop.portal.Desktop"), "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.DBus.Peer"), "Ping", &())).await;
            portal_log(&format!("STARTUP PROBE Peer.Ping: {}", match ping {
                Ok(Ok(_)) => "OK".to_string(), Ok(Err(e)) => format!("ERR {e}"), Err(_) => "TIMEOUT".to_string() }));
            // 2) the call ashpd makes first: Properties.Get version
            let get = tokio::time::timeout(Duration::from_secs(6), conn.call_method(
                Some("org.freedesktop.portal.Desktop"), "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.DBus.Properties"), "Get",
                &("org.freedesktop.portal.ScreenCast", "version"))).await;
            portal_log(&format!("STARTUP PROBE Properties.Get(version): {}", match get {
                Ok(Ok(_)) => "OK".to_string(), Ok(Err(e)) => format!("ERR {e}"), Err(_) => "TIMEOUT".to_string() }));
        });
    });
}

#[cfg(not(target_os = "linux"))]
pub fn diagnose_portal_at_startup() {}

/// W41: append a timestamped line to the shared portal log so "Copy diagnostics"
/// covers still Screenshot capture too (the ScreenCast paths already log).
/// Best-effort: a log write must never be the reason a capture fails.
#[cfg(target_os = "linux")]
fn portal_log(message: &str) {
    use std::io::Write;
    let path = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir)
        .join("snagcraft-portal.log");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(file, "[{stamp}] screenshot: {message}");
    }
}

/// Anything that can go wrong trying to obtain a screen image.
#[derive(Debug, Error)]
pub enum CaptureError {
    /// The portal (or the platform backend) refused or failed the request.
    #[error("portal: {0}")]
    Portal(String),
    /// The portal did not answer inside [`PORTAL_TIMEOUT`].
    #[error("portal timed out")]
    Timeout,
    /// Local I/O or decoding of the delivered file failed.
    #[error("io: {0}")]
    Io(String),
    /// This platform/build cannot capture at all.
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// The user dismissed the portal dialog. The UI's cancel classification
    /// keys on the word "cancel", so keep it in the display text.
    #[error("cancelled")]
    Cancelled,
}

/// Capture the full primary screen as an RGBA surface.
///
/// Non-interactive first (instant grab on GNOME and on fixed KDE backends).
/// Plasma ≤ 6.7's portal backend fails non-interactive requests outright —
/// it instantiates the screenshot dialog even when nothing should be shown
/// (KDE bug 527399, fixed 2026-11-17; flameshot#4883 documents the same
/// failure) — so on a portal refusal we retry once through the interactive
/// dialog, which works on every backend. A user cancel, a timeout or a local
/// I/O failure is final: retrying would only nag the user or hang.
#[cfg(target_os = "linux")]
pub async fn capture_full() -> Result<Surface, CaptureError> {
    match portal_screenshot(false).await {
        Ok(surface) => Ok(surface),
        Err(err) if retry_interactive(&err) => {
            tracing::debug!(
                error = %err,
                "non-interactive screenshot refused; retrying with the portal dialog"
            );
            match portal_screenshot(true).await {
                Ok(surface) => Ok(surface),
                Err(err) => x11_fallback(err),
            }
        }
        Err(err) => x11_fallback(err),
    }
}

/// W60: plain X11 sessions without a reachable xdg-desktop-portal (Xfce on a
/// VNC desktop, minimal WMs) — grab the root window directly with XGetImage.
/// Wayland sessions never fall back: an X11 grab there would only see XWayland
/// clients. A user cancel and a portal timeout are final, as before.
#[cfg(target_os = "linux")]
fn x11_fallback(portal_err: CaptureError) -> Result<Surface, CaptureError> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var_os("DISPLAY").is_none()
        || matches!(portal_err, CaptureError::Cancelled | CaptureError::Timeout)
    {
        return Err(portal_err);
    }
    match x11_grab_full() {
        Ok(surface) => {
            tracing::info!("screen grabbed through X11 (portal unavailable)");
            Ok(surface)
        }
        Err(err) => {
            tracing::warn!(portal = %portal_err, x11 = %err, "screen grab failed");
            Err(portal_err)
        }
    }
}

/// W60: XGetImage on the default root window, converted from BGRX to RGBA.
#[cfg(target_os = "linux")]
fn x11_grab_full() -> Result<Surface, CaptureError> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};
    let (conn, screen_num) = x11rb::connect(None)
        .map_err(|err| CaptureError::Io(format!("x11 connect: {err}")))?;
    let screen = &conn.setup().roots[screen_num];
    let (w, h) = (screen.width_in_pixels, screen.height_in_pixels);
    if !dims_ok(w as u32, h as u32) {
        return Err(CaptureError::Io(format!(
            "x11 screen is {w}x{h}, outside the supported range"
        )));
    }
    // W81: park our own windows off-screen synchronously, before the grab, so
    // the editor/widget can never end up in their own shot (egui viewport
    // commands are applied a frame later and raced the grab).
    let parked = park_own_windows(&conn, screen.root);
    // Give the WM time to act on the iconify request before reading pixels.
    if !parked.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let reply = conn
        .get_image(ImageFormat::Z_PIXMAP.into(), screen.root, 0, 0, w, h, !0)
        .map_err(|err| CaptureError::Io(format!("x11 get_image: {err}")))?
        .reply()
        .map_err(|err| CaptureError::Io(format!("x11 get_image reply: {err}")))?;
    restore_parked_windows(&conn, &parked);
    let bpp = reply.data.len() / (w as usize * h as usize);
    if !(3..=4).contains(&bpp) {
        return Err(CaptureError::Io(format!(
            "x11 image has {bpp} bytes per pixel"
        )));
    }
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    for px in reply.data.chunks_exact(bpp) {
        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    Surface::from_raw(w as u32, h as u32, rgba)
        .ok_or_else(|| CaptureError::Io("x11 grab buffer mismatch".into()))
}

/// W81: send WM_CHANGE_STATE (IconicState=3 / NormalState=1) to a client.
#[cfg(target_os = "linux")]
fn wm_change_state<C: x11rb::connection::Connection>(
    conn: &C,
    win: x11rb::protocol::xproto::Window,
    state: u32,
) {
    use x11rb::protocol::xproto::{ClientMessageEvent, ConnectionExt, EventMask};
    let Some(atom) = conn.intern_atom(false, b"WM_CHANGE_STATE").ok().and_then(|c| c.reply().ok()).map(|r| r.atom) else {
        return;
    };
    let event = ClientMessageEvent {
        response_type: x11rb::protocol::xproto::CLIENT_MESSAGE_EVENT,
        format: 32,
        sequence: 0,
        window: win,
        type_: atom,
        data: [state, 0, 0, 0, 0].into(),
    };
    // The WM listens for redirect on the ROOT, not on the client window.
    let root = conn.setup().roots[0].root;
    let _ = conn.send_event(false, root, EventMask::SUBSTRUCTURE_REDIRECT, event);
}

/// W81: move every top-level window titled "SnagCraft…" far off-screen and
/// return (window, original x, original y) so the grab can restore them.
#[cfg(target_os = "linux")]
fn park_own_windows<C: x11rb::connection::Connection>(
    conn: &C,
    root: x11rb::protocol::xproto::Window,
) -> Vec<(x11rb::protocol::xproto::Window, i16, i16)> {
    use x11rb::connection::RequestConnection;
    use x11rb::protocol::xproto::{AtomEnum, ConfigureWindowAux, ConnectionExt};
    let mut parked = Vec::new();
    // WM reparents clients into decoration frames, so query_tree(root) lists
    // frames, not our windows. _NET_CLIENT_LIST lists the clients directly.
    let client_list = conn.intern_atom(false, b"_NET_CLIENT_LIST").ok().and_then(|c| c.reply().ok()).map(|r| r.atom);
    let clients: Vec<x11rb::protocol::xproto::Window> = match client_list
        .and_then(|a| conn.get_property(false, root, a, AtomEnum::WINDOW, 0, 1024).ok().and_then(|c| c.reply().ok()))
    {
        Some(reply) => reply.value32().map(|v| v.collect()).unwrap_or_default(),
        None => return parked,
    };
    // winit sets _NET_WM_NAME (UTF8), not the legacy WM_NAME (STRING).
    let net_wm_name = conn.intern_atom(false, b"_NET_WM_NAME").ok().and_then(|c| c.reply().ok()).map(|r| r.atom);
    let utf8 = conn.intern_atom(false, b"UTF8_STRING").ok().and_then(|c| c.reply().ok()).map(|r| r.atom);
    for win in clients {
        let mut title = String::new();
        if let (Some(prop), Some(ty)) = (net_wm_name, utf8) {
            if let Some(n) = conn.get_property(false, win, prop, ty, 0, 256).ok().and_then(|c| c.reply().ok()) {
                title = String::from_utf8_lossy(&n.value).into_owned();
            }
        }
        if title.is_empty() {
            if let Some(n) = conn.get_property(false, win, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256).ok().and_then(|c| c.reply().ok()) {
                title = String::from_utf8_lossy(&n.value).into_owned();
            }
        }
        if !title.contains("SnagCraft") {
            continue;
        }
        // Ask the WM to iconify (minimize) the client — the only hide a WM
        // reliably honors for a managed window (foreign unmap gets re-mapped).
        parked.push((win, 0, 0));
        wm_change_state(conn, win, 3 /* IconicState */);
    }
    let _ = conn.flush();
    let _ = conn.get_input_focus().ok().and_then(|c| c.reply().ok());
    parked
}

#[cfg(target_os = "linux")]
fn restore_parked_windows<C: x11rb::connection::Connection>(
    conn: &C,
    parked: &[(x11rb::protocol::xproto::Window, i16, i16)],
) {
    use x11rb::connection::RequestConnection;
    use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt};
    for (win, _x, _y) in parked {
        let _ = conn.map_window(*win);
        wm_change_state(conn, *win, 1 /* NormalState */);
    }
    let _ = conn.flush();
    let _ = conn.get_input_focus().ok().and_then(|c| c.reply().ok());
}

/// Whether a failed non-interactive attempt deserves the interactive retry.
/// Only a portal refusal (the KDE bug shape) — never a cancel/timeout/I/O.
#[cfg(target_os = "linux")]
fn retry_interactive(err: &CaptureError) -> bool {
    matches!(err, CaptureError::Portal(_))
}

/// One Screenshot portal round trip with the given interactivity.
#[cfg(target_os = "linux")]
async fn portal_screenshot(interactive: bool) -> Result<Surface, CaptureError> {
    use ashpd::desktop::screenshot::Screenshot;
    use ashpd::zbus::Connection;

    let budget = if interactive {
        PORTAL_INTERACTIVE_TIMEOUT
    } else {
        PORTAL_TIMEOUT
    };
    portal_log(&format!("request sent (interactive={interactive})"));
    // W46: open our own session connection, timed and logged separately, so a
    // hang can be attributed: D-Bus connect vs. the portal round trip itself.
    let conn = match tokio::time::timeout(CONNECT_TIMEOUT, Connection::session()).await {
        Err(_) => {
            portal_log("session connection timed out after 5s");
            return Err(CaptureError::Timeout);
        }
        Ok(Err(err)) => {
            portal_log(&format!("session connection failed: {err}"));
            return Err(CaptureError::Portal(err.to_string()));
        }
        Ok(Ok(conn)) => conn,
    };
    portal_log(&format!(
        "session connection ok ({})",
        conn.unique_name()
            .map(|n| n.to_string())
            .unwrap_or_else(|| "<none>".into())
    ));
    let sent_at = std::time::Instant::now();
    let request = Screenshot::request()
        .connection(Some(conn))
        .interactive(interactive)
        .send();
    let response = match tokio::time::timeout(budget, request).await {
        Err(_) => {
            portal_log(&format!(
                "timed out after {}s (method+response waited {} ms)",
                budget.as_secs(),
                sent_at.elapsed().as_millis()
            ));
            return Err(CaptureError::Timeout);
        }
        Ok(Err(err)) => {
            let mapped = map_ashpd_error(err);
            portal_log(&format!("request failed: {mapped}"));
            return Err(mapped);
        }
        Ok(Ok(response)) => {
            portal_log(&format!(
                "portal answered in {} ms",
                sent_at.elapsed().as_millis()
            ));
            response
        }
    };

    let shot = match response.response() {
        Err(err) => {
            let mapped = map_ashpd_error(err);
            portal_log(&format!("response failed: {mapped}"));
            return Err(mapped);
        }
        Ok(shot) => shot,
    };
    portal_log("response ok");

    // ashpd 0.14 models the reply URI as an opaque string: no `to_file_path`.
    let uri = shot.uri().as_str();
    let path = file_uri_to_path(uri)?;
    tracing::debug!(path = %path.display(), interactive, "portal delivered a screenshot file");

    let bytes = std::fs::read(&path)
        .map_err(|err| CaptureError::Io(format!("reading {}: {err}", path.display())))?;
    decode_screenshot(&bytes)
}

/// Keep the user's cancel distinguishable from a backend refusal.
#[cfg(target_os = "linux")]
fn map_ashpd_error(err: ashpd::Error) -> CaptureError {
    match err {
        ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => CaptureError::Cancelled,
        other => CaptureError::Portal(other.to_string()),
    }
}

/// Capture the primary screen on macOS/Windows through `xcap`.
#[cfg(not(target_os = "linux"))]
pub async fn capture_full() -> Result<Surface, CaptureError> {
    capture_full_native()
}

#[cfg(not(target_os = "linux"))]
fn capture_full_native() -> Result<Surface, CaptureError> {
    let monitor = xcap::Monitor::from_point(0, 0)
        .map_err(|err| CaptureError::Portal(format!("no monitor at 0,0: {err}")))?;
    let surface = monitor
        .capture_image()
        .map_err(|err| CaptureError::Io(format!("monitor capture failed: {err}")))?;
    let (w, h) = surface.dimensions();
    if !dims_ok(w, h) {
        return Err(CaptureError::Io(format!(
            "captured frame is {w}x{h}, outside the supported range"
        )));
    }
    tracing::debug!(width = w, height = h, "xcap delivered a screen image");
    Ok(surface)
}

/// W41: grab one still frame of a user-picked WINDOW through the ScreenCast
/// portal's system picker (the Screenshot portal can only grab whole screens).
/// Restores the Tauri `capture_window` flow. Blocking: call from a dedicated
/// thread — the share dialog alone can take up to two minutes.
#[cfg(target_os = "linux")]
pub fn capture_window_blocking() -> Result<Surface, CaptureError> {
    use ashpd::desktop::screencast::SourceType;
    scrolling::grab_one_blocking(SourceType::WINDOW)
}

/// W41: grab one still frame of a user-picked MONITOR through the ScreenCast
/// portal's system picker. Restores the Tauri `capture_monitor` flow.
#[cfg(target_os = "linux")]
pub fn capture_monitor_blocking() -> Result<Surface, CaptureError> {
    use ashpd::desktop::screencast::SourceType;
    scrolling::grab_one_blocking(SourceType::MONITOR)
}

/// Non-Linux: the in-app monitor picker (xcap) covers these; the ScreenCast
/// system picker is a Wayland/portal path.
#[cfg(not(target_os = "linux"))]
pub fn capture_window_blocking() -> Result<Surface, CaptureError> {
    Err(CaptureError::Unsupported(
        "window capture uses the in-app picker on this platform".into(),
    ))
}

#[cfg(not(target_os = "linux"))]
pub fn capture_monitor_blocking() -> Result<Surface, CaptureError> {
    Err(CaptureError::Unsupported(
        "monitor capture uses the in-app picker on this platform".into(),
    ))
}

/// Blocking wrapper for callers without an async runtime (CLI, egui event loop).
#[cfg(target_os = "linux")]
pub fn capture_full_blocking() -> Result<Surface, CaptureError> {
    // W42: multi-thread so the interactive-fallback picker wait keeps zbus
    // polled (current-thread can stall the socket task; see recording/session.rs).
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| CaptureError::Io(format!("cannot start a tokio runtime: {err}")))?;
    runtime.block_on(capture_full())
}

/// Blocking wrapper; the non-Linux backend is synchronous already, so no
/// runtime is spun up.
#[cfg(not(target_os = "linux"))]
pub fn capture_full_blocking() -> Result<Surface, CaptureError> {
    capture_full_native()
}


/// W25: one connected output, as the in-app monitor picker lists it.
///
/// A plain serde value so no `xcap` type leaks past this crate — the engine
/// serializes it straight to the UI, and kittest seeds it for picker gates.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MonitorInfo {
    /// Stable index into `Monitor::all()` order (the capture selector).
    pub index: usize,
    /// Human label (xcap `friendly_name`, falling back to `name`).
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
    pub scale_factor: f32,
}

/// W25: enumerate connected outputs for the in-app monitor picker.
///
/// Windows/macOS: `xcap::Monitor::all()`. Linux returns an empty list — the
/// desktop portal provides its own screen picker there (a Wayland-native
/// in-app enumeration needs output-management protocols; that is a later
/// sub-wave). An empty list tells the UI "use the system picker".
pub fn list_monitors() -> Result<Vec<MonitorInfo>, CaptureError> {
    #[cfg(target_os = "linux")]
    {
        Ok(Vec::new())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let monitors = xcap::Monitor::all()
            .map_err(|err| CaptureError::Io(format!("cannot enumerate monitors: {err}")))?;
        let mut out = Vec::with_capacity(monitors.len());
        for (index, m) in monitors.iter().enumerate() {
            let name = m
                .friendly_name()
                .or_else(|_| m.name())
                .unwrap_or_else(|_| format!("Monitor {}", index + 1));
            out.push(MonitorInfo {
                index,
                name,
                x: m.x().unwrap_or(0),
                y: m.y().unwrap_or(0),
                width: m.width().unwrap_or(0),
                height: m.height().unwrap_or(0),
                is_primary: m.is_primary().unwrap_or(false),
                scale_factor: m.scale_factor().unwrap_or(1.0),
            });
        }
        Ok(out)
    }
}

/// W25: capture one specific output by its `list_monitors` index.
///
/// Windows/macOS: `xcap` per-monitor capture (this is the issue #1 fix — the
/// user picks the screen in-app where no OS picker exists). Linux: the portal
/// picker is the selector, so a direct index is unsupported here.
pub fn capture_monitor_index(index: usize) -> Result<Surface, CaptureError> {
    #[cfg(target_os = "linux")]
    {
        let _ = index;
        Err(CaptureError::Unsupported(
            "monitor selection on Linux uses the system portal picker".into(),
        ))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let monitors = xcap::Monitor::all()
            .map_err(|err| CaptureError::Io(format!("cannot enumerate monitors: {err}")))?;
        let monitor = monitors
            .get(index)
            .ok_or_else(|| CaptureError::Io(format!("monitor index {index} is out of range")))?;
        let surface = monitor
            .capture_image()
            .map_err(|err| CaptureError::Io(format!("monitor capture failed: {err}")))?;
        let (w, h) = surface.dimensions();
        if !dims_ok(w, h) {
            return Err(CaptureError::Io(format!(
                "captured frame is {w}x{h}, outside the supported range"
            )));
        }
        Ok(surface)
    }
}

/// Decode PNG/JPEG/WebP bytes into a validated RGBA surface.
///
/// Split out from [`capture_full`] so the decode + cap rules are testable
/// without a portal, and reused for any file the portal hands back.
///
/// Linux-only in production: `xcap` hands back a decoded `RgbaImage` already,
/// so keeping this compiled there would only be dead code.
#[cfg(any(target_os = "linux", test))]
fn decode_screenshot(bytes: &[u8]) -> Result<Surface, CaptureError> {
    let image = image::load_from_memory(bytes)
        .map_err(|err| CaptureError::Io(format!("screenshot is not a decodable image: {err}")))?;
    let (width, height) = (image.width(), image.height());
    if !dims_ok(width, height) {
        return Err(CaptureError::Io(format!(
            "captured image is {width}x{height}, outside the supported range"
        )));
    }
    Ok(image.to_rgba8())
}

/// Convert the portal's `file://` URI into a local path.
///
/// ashpd 0.14 models URIs as opaque strings, so decoding happens here: scheme,
/// optional `localhost` authority, query/fragment, then percent-escapes into
/// raw OS bytes (screenshot paths may legitimately be non-UTF-8).
pub fn file_uri_to_path(uri: &str) -> Result<PathBuf, CaptureError> {
    let rest = uri.strip_prefix("file://").ok_or_else(|| {
        CaptureError::Portal(format!("screenshot portal returned a non-file uri: {uri}"))
    })?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    if !rest.starts_with('/') {
        return Err(CaptureError::Portal(format!(
            "file uri without an absolute path: {uri}"
        )));
    }

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        Ok(PathBuf::from(std::ffi::OsString::from_vec(percent_decode(
            rest,
        ))))
    }
    #[cfg(not(unix))]
    {
        Ok(PathBuf::from(rest.to_string()))
    }
}

/// Percent-decode into raw bytes. Invalid escapes (`%zz`, truncated `%4`) are
/// kept literally: a hostile URI must produce a harmless path, not a panic.
#[cfg(unix)]
fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png(width: u32, height: u32) -> Vec<u8> {
        let surface = Surface::from_pixel(width, height, image::Rgba([10, 20, 30, 255]));
        let mut out = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut out);
        image::DynamicImage::ImageRgba8(surface)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode test png");
        out
    }

    #[test]
    #[cfg(unix)]
    fn file_uri_becomes_a_path() {
        assert_eq!(
            file_uri_to_path("file:///tmp/Screenshot%20from%202026.png").expect("percent space"),
            PathBuf::from("/tmp/Screenshot from 2026.png")
        );
        assert_eq!(
            file_uri_to_path("file://localhost/tmp/a.png").expect("localhost authority"),
            PathBuf::from("/tmp/a.png")
        );
        assert!(file_uri_to_path("https://example.com/a.png").is_err());
        assert!(file_uri_to_path("file://relative.png").is_err());
    }

    #[test]
    #[cfg(unix)]
    fn file_uri_ignores_query_and_fragment() {
        assert_eq!(
            file_uri_to_path("file:///tmp/shot.png?cache=1#top").expect("query and fragment"),
            PathBuf::from("/tmp/shot.png")
        );
    }

    #[cfg(unix)]
    #[test]
    fn invalid_escapes_stay_literal() {
        assert_eq!(percent_decode("%41"), b"A");
        assert_eq!(percent_decode("%zz%2"), b"%zz%2");
        // A trailing lone '%' cannot form an escape and must survive verbatim.
        assert_eq!(percent_decode("/tmp/100%"), b"/tmp/100%");
    }

    #[cfg(unix)]
    #[test]
    fn percent_decode_handles_non_utf8_bytes() {
        // 0xFF alone is not valid UTF-8; the raw byte must still reach the path.
        assert_eq!(percent_decode("/tmp/%FF.png"), b"/tmp/\xff.png");
        let path = file_uri_to_path("file:///tmp/%FF.png").expect("raw byte path");
        assert_eq!(
            path.as_os_str().as_encoded_bytes(),
            b"/tmp/\xff.png".as_slice()
        );
    }

    #[test]
    fn decoded_screenshots_are_rgba_and_capped() {
        let surface = decode_screenshot(&tiny_png(5, 3)).expect("decode tiny png");
        assert_eq!(surface.dimensions(), (5, 3));
        assert_eq!(surface.get_pixel(0, 0).0, [10, 20, 30, 255]);

        assert!(decode_screenshot(b"definitely not an image").is_err());
    }

    #[test]
    fn capture_errors_display_cleanly() {
        assert_eq!(
            CaptureError::Portal("denied".into()).to_string(),
            "portal: denied"
        );
        assert_eq!(CaptureError::Timeout.to_string(), "portal timed out");
        assert_eq!(
            CaptureError::Io("no such file".into()).to_string(),
            "io: no such file"
        );
        assert_eq!(
            CaptureError::Unsupported("wayland only".into()).to_string(),
            "unsupported: wayland only"
        );
        // The UI's cancel classification keys on "cancel" before portal
        // keywords — the display text must carry it.
        assert_eq!(CaptureError::Cancelled.to_string(), "cancelled");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_portal_refusal_earns_the_interactive_retry() {
        // The KDE bug 527399 shape: the backend refuses the non-interactive
        // request outright -> retry once through the interactive dialog.
        assert!(retry_interactive(&CaptureError::Portal(
            "Response error: Other".into()
        )));
        // Final outcomes: never nag the user twice, never hang on a dead
        // portal, never re-run a grab whose file already failed to decode.
        assert!(!retry_interactive(&CaptureError::Cancelled));
        assert!(!retry_interactive(&CaptureError::Timeout));
        assert!(!retry_interactive(&CaptureError::Io("read failed".into())));
        assert!(!retry_interactive(&CaptureError::Unsupported("no".into())));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ashpd_cancel_maps_to_cancelled_not_portal() {
        use ashpd::desktop::ResponseError;
        assert!(matches!(
            map_ashpd_error(ashpd::Error::Response(ResponseError::Cancelled)),
            CaptureError::Cancelled
        ));
        assert!(matches!(
            map_ashpd_error(ashpd::Error::Response(ResponseError::Other)),
            CaptureError::Portal(_)
        ));
    }

    /// W43: raw Properties.Get via call_method (bypasses Proxy cache) vs the
    /// Proxy.get_property path — isolates whether the portal's Get reply or the
    /// zbus Proxy property mechanism is the problem.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs a live bus"]
    async fn probe_raw_properties_get() {
        let conn = ashpd::zbus::Connection::session().await.unwrap();
        let raw = tokio::time::timeout(
            Duration::from_secs(6),
            conn.call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.freedesktop.portal.ScreenCast", "version"),
            ),
        )
        .await;
        match &raw {
            Ok(Ok(reply)) => eprintln!("raw Properties.Get OK body={:?}", reply.body().deserialize::<ashpd::zbus::zvariant::Value>()),
            Ok(Err(e)) => eprintln!("raw Properties.Get ERR {e}"),
            Err(_) => eprintln!("raw Properties.Get TIMEOUT"),
        }
        // GetAll for comparison
        let getall = tokio::time::timeout(
            Duration::from_secs(6),
            conn.call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.DBus.Properties"),
                "GetAll",
                &("org.freedesktop.portal.ScreenCast",),
            ),
        )
        .await;
        eprintln!("raw Properties.GetAll: {:?}", getall.map(|r| r.map(|_| "OK").map_err(|e| e.to_string())));
    }

    /// W43: does zbus get ANY method reply on this host? Ping the portal peer
    /// and call org.freedesktop.DBus.ListNames — isolates zbus transport vs the
    /// portal property path.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs a live bus"]
    async fn probe_zbus_basic_reply() {
        let conn = ashpd::zbus::Connection::session().await.unwrap();
        let ping = tokio::time::timeout(
            Duration::from_secs(6),
            conn.call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            ),
        )
        .await;
        eprintln!("portal Peer.Ping: {:?}", ping.map(|r| r.map(|_| "OK").map_err(|e| e.to_string())));
        let names = tokio::time::timeout(
            Duration::from_secs(6),
            conn.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "ListNames",
                &(),
            ),
        )
        .await;
        eprintln!("DBus.ListNames: {:?}", names.map(|r| r.map(|_| "OK").map_err(|e| e.to_string())));
    }

    /// W43: same probe but on the test harness's own multi-thread tokio runtime
    /// (a persistent runtime, like Tauri's) — no spawned thread, no fresh runtime.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs a live portal"]
    async fn probe_screencast_harness_runtime() {
        let r = tokio::time::timeout(
            Duration::from_secs(10),
            ashpd::desktop::screencast::Screencast::new(),
        )
        .await;
        let msg = match r {
            Ok(Ok(_)) => "OK".to_string(),
            Ok(Err(e)) => format!("ERR {e}"),
            Err(_) => "TIMEOUT".to_string(),
        };
        eprintln!("harness-runtime Screencast::new() probe: {msg}");
    }

    /// W43: isolate WHERE zbus hangs — connection handshake vs property reply.
    #[test]
    #[ignore = "needs a live portal"]
    fn probe_zbus_connection_stages() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap();
            let msg = rt.block_on(async {
                let conn = match tokio::time::timeout(
                    Duration::from_secs(8),
                    ashpd::zbus::Connection::session(),
                )
                .await
                {
                    Ok(Ok(c)) => c,
                    Ok(Err(e)) => return format!("session() ERR {e}"),
                    Err(_) => return "session() TIMEOUT".to_string(),
                };
                let uniq = conn
                    .unique_name()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "<none>".into());
                // Now a raw property Get on the portal ScreenCast interface.
                let proxy = match tokio::time::timeout(
                    Duration::from_secs(8),
                    ashpd::zbus::Proxy::new(
                        &conn,
                        "org.freedesktop.portal.Desktop",
                        "/org/freedesktop/portal/desktop",
                        "org.freedesktop.portal.ScreenCast",
                    ),
                )
                .await
                {
                    Ok(Ok(p)) => p,
                    Ok(Err(e)) => return format!("connected uniq={uniq}; Proxy::new ERR {e}"),
                    Err(_) => return format!("connected uniq={uniq}; Proxy::new TIMEOUT"),
                };
                match tokio::time::timeout(
                    Duration::from_secs(8),
                    proxy.get_property::<u32>("version"),
                )
                .await
                {
                    Ok(Ok(v)) => format!("connected uniq={uniq}; version={v} OK"),
                    Ok(Err(e)) => format!("connected uniq={uniq}; get_property ERR {e}"),
                    Err(_) => format!("connected uniq={uniq}; get_property TIMEOUT"),
                }
            });
            let _ = tx.send(msg);
        });
        let result = rx
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| "RECV_TIMEOUT".into());
        eprintln!("zbus stages probe: {result}");
    }

    /// W43: minimal reproduction of the app's portal probe — a fresh
    /// multi-thread runtime in a spawned thread, block_on Screencast::new().
    /// On a healthy portal (busctl version-Get answers instantly) this must
    /// return OK; a TIMEOUT here is the app's zbus connection bug, local.
    #[test]
    #[ignore = "needs a live portal; run on an unlocked session"]
    fn probe_screencast_fresh_runtime() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap();
            let r = rt.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(10),
                    ashpd::desktop::screencast::Screencast::new(),
                )
                .await
            });
            let msg = match r {
                Ok(Ok(_)) => "OK".to_string(),
                Ok(Err(e)) => format!("ERR {e}"),
                Err(_) => "TIMEOUT".to_string(),
            };
            let _ = tx.send(msg);
        });
        let result = rx
            .recv_timeout(Duration::from_secs(15))
            .unwrap_or_else(|_| "RECV_TIMEOUT".into());
        eprintln!("fresh-runtime Screencast::new() probe: {result}");
        assert_eq!(result, "OK", "the portal proxy must build on a healthy bus");
    }

    /// Live portal round trip. Ignored by default: it needs an unlocked,
    /// interactive desktop session (the CI/build host runs with a locked
    /// screen, where the portal prompt can never be answered).
    ///
    /// Run it from inside the session:
    /// `cargo test -p snagcraft-capture -- --ignored`
    /// (add `XDG_SESSION_TYPE=wayland` / a valid `DBUS_SESSION_BUS_ADDRESS`
    /// if the test process did not inherit the session bus).
    #[cfg(target_os = "linux")]
    #[ignore = "needs an unlocked desktop session with a live xdg-desktop-portal"]
    #[tokio::test]
    async fn live_portal_capture() {
        let surface = capture_full().await.expect("live portal capture");
        assert!(surface.width() > 0 && surface.height() > 0);
        assert!(dims_ok(surface.width(), surface.height()));
    }
}
