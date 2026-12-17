//! Close-guard, quit flag and minimize-to-tray preference.
//!
//! Flow when the user clicks the window's X (or the WM asks to close):
//!
//! ```text
//! CloseRequested
//!   └─ api.prevent_close()            (the window NEVER closes on its own)
//!        ├─ force_quit set?      → app.exit(0)            (tray Quit / force_close)
//!        ├─ editor dirty?        → emit "close-requested" (frontend shows save modal,
//!        │                                                  then calls force_close)
//!        ├─ minimize_to_tray?    → window.hide()          (lives on in the tray)
//!        └─ otherwise            → app.exit(0)
//! ```
//!
//! `dirty` and `minimize_to_tray` are pushed in by the frontend through the
//! `set_dirty` / `set_minimize_to_tray` commands; Rust never guesses.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use tauri::{
    AppHandle, Emitter, Manager, Runtime, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};

/// Process-wide close-guard flags, registered as managed state in `lib.rs`.
pub struct AppFlags {
    /// Set when the user has already confirmed they want out, so re-entering the
    /// close handler must not ask again.
    force_quit: AtomicBool,
    /// Frontend-reported: the editor holds unsaved work.
    dirty: AtomicBool,
    /// User preference: closing hides to tray instead of quitting.
    minimize_to_tray: Mutex<bool>,
}

impl Default for AppFlags {
    fn default() -> Self {
        Self {
            force_quit: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            minimize_to_tray: Mutex::new(false),
        }
    }
}

impl AppFlags {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn force_quit(&self) -> bool {
        self.force_quit.load(Ordering::SeqCst)
    }

    pub fn set_force_quit(&self) {
        self.force_quit.store(true, Ordering::SeqCst);
    }

    pub fn dirty(&self) -> bool {
        self.dirty.load(Ordering::SeqCst)
    }

    pub fn set_dirty(&self, dirty: bool) {
        self.dirty.store(dirty, Ordering::SeqCst);
    }

    pub fn minimize_to_tray(&self) -> bool {
        // A poisoned lock still holds a usable bool; recover rather than panic
        // inside a window event handler.
        *self
            .minimize_to_tray
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn set_minimize_to_tray(&self, enabled: bool) {
        let mut guard = self
            .minimize_to_tray
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = enabled;
    }
}

/// Quit for real: mark the flag so the close guard stops asking, then exit.
/// Used by the tray "Quit" item and by the `force_close` command after the
/// frontend finished its save/discard decision.
pub fn request_quit<R: Runtime>(app: &AppHandle<R>) {
    if let Some(flags) = app.try_state::<AppFlags>() {
        flags.set_force_quit();
    }
    // Last chance to remember where the widget sat (a drag that ended less
    // than the throttle window ago would otherwise be lost).
    if let Some(widget) = widget_window(app) {
        save_widget_position(&widget);
    }
    app.exit(0);
}

/// Run the close-guard decision tree. See the module docs for the flow.
fn handle_close<R: Runtime>(app: &AppHandle<R>) {
    let flags = app.try_state::<AppFlags>();

    if flags.as_ref().map(|f| f.force_quit()).unwrap_or(false) {
        app.exit(0);
        return;
    }

    if flags.as_ref().map(|f| f.dirty()).unwrap_or(false) {
        // Ask the frontend; it shows its own non-blocking save modal and calls
        // `force_close` (or `set_dirty(false)`) when the user decides.
        let _ = app.emit("close-requested", ());
        return;
    }

    // The floating widget doubles as the app's "always available" mode: closing
    // the editor must leave the widget on top rather than kill the process.
    if let Some(widget) = app.get_webview_window("widget") {
        if widget.is_visible().unwrap_or(false) {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.hide();
                let _ = app.emit("window-hidden-to-tray", ());
            }
            return;
        }
    }

    // Hide only when a tray icon really exists, or the app would become
    // unreachable. No tray (e.g. no appindicator on this desktop) → just quit.
    if flags
        .as_ref()
        .map(|f| f.minimize_to_tray())
        .unwrap_or(false)
        && crate::tray::is_available()
    {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.hide();
            let _ = app.emit("window-hidden-to-tray", ());
        }
        return;
    }

    app.exit(0);
}

/// Install the close guard on the main window. Called from `lib.rs` setup.
pub fn register_close_guard<R: Runtime>(app: &tauri::App<R>) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    let handle = app.handle().clone();
    win.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            handle_close(&handle);
        }
    });
}

/// Exit the process, bypassing the close guard (save modal already resolved).
#[tauri::command]
pub fn force_close(app: AppHandle) {
    request_quit(&app);
}

/// Frontend reports whether the editor has unsaved changes.
#[tauri::command]
pub fn set_dirty(flags: State<'_, AppFlags>, dirty: bool) {
    flags.set_dirty(dirty);
}

/// Read the current dirty flag (frontend restore after a reload, tests, menus).
#[tauri::command]
pub fn is_dirty(flags: State<'_, AppFlags>) -> bool {
    flags.dirty()
}

/// Persist "closing the window hides it to the tray" (settings toggle).
#[tauri::command]
pub fn set_minimize_to_tray(flags: State<'_, AppFlags>, enabled: bool) {
    flags.set_minimize_to_tray(enabled);
}

#[tauri::command]
pub fn get_minimize_to_tray(flags: State<'_, AppFlags>) -> bool {
    flags.minimize_to_tray()
}

// ---------------------------------------------------------------------------
// Floating quick-capture widget
// ---------------------------------------------------------------------------
//
// A frameless, small window ("widget") that the hotkey can summon for a
// one-click capture. It loads `widget.html` from the frontend bundle.
//
// Wayland caveats, stated plainly (tao docs: `set_always_on_top` and
// `set_outer_position` are "Linux(Wayland): Unsupported"):
//   * `always_on_top` is applied best-effort — under Wayland the compositor
//     owns stacking. On KDE Plasma the documented fix is a KWin window rule
//     ("Keep above other windows"); `widget_rules.rs` installs one (with
//     consent + restore) that also lets KWin REMEMBER the widget's position.
//   * the top-right placement is best-effort too; under Wayland the compositor
//     decides where the window appears. On X11/Windows/macOS the last user
//     position is persisted here and restored at startup (see
//     `save_widget_position` / `load_widget_position`).
//   * `skip_taskbar` is an X11-only GTK hint and is ignored under Wayland
//     (the KDE rule forces it compositor-side instead).
// Everything essential — decorations(false), resizable(false), show/hide,
// set_focus — does work under Wayland.

/// Label of the widget webview window.
pub const WIDGET_LABEL: &str = "widget";

/// Window title of the widget. Unique against the editor ("SnagCraft" / a
/// document name) so desktop-side window rules can match exactly this window
/// (see `widget_rules.rs`). Keep in sync with widget.html's <title>.
pub const WIDGET_TITLE: &str = "SnagCraft Widget";

/// Size of the widget in its two visual states, in logical pixels. These must
/// stay in step with `src/widget.css`:
///
/// | state    | window  | drawn surface                          |
/// |----------|---------|----------------------------------------|
/// | compact  | 62x124  | 50x114 tab ("flärp" + its 2 buttons)   |
/// | expanded | 304x60  | 292x50 capture pill                    |
///
/// The window genuinely changes size (see [`widget_apply_size`]) rather than
/// keeping one large transparent surface: on Wayland a surface's input region
/// is the whole surface, so a permanently large window would swallow desktop
/// clicks around a collapsed tab.
const WIDGET_WIDTH: f64 = 304.0;
const WIDGET_HEIGHT: f64 = 60.0;
const WIDGET_TAB_WIDTH: f64 = 62.0;
const WIDGET_TAB_HEIGHT: f64 = 124.0;

fn widget_window<R: Runtime>(app: &AppHandle<R>) -> Option<WebviewWindow<R>> {
    app.get_webview_window(WIDGET_LABEL)
}

/// Create the widget window. Returns the live window; the caller decides
/// whether to show it.
fn build_widget<R: Runtime>(app: &AppHandle<R>) -> Result<WebviewWindow<R>, String> {
    let builder =
        WebviewWindowBuilder::new(app, WIDGET_LABEL, WebviewUrl::App("widget.html".into()))
            .title(WIDGET_TITLE)
            // Starts folded: an idle widget is a small tab, never a parked pill.
            .inner_size(WIDGET_TAB_WIDTH, WIDGET_TAB_HEIGHT)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            // A widget, not a window: the user must never be able to stretch,
            // maximise or minimise it (KDE offers all three even on frameless
            // windows via Alt-drag / the window menu). Programmatic tab↔pill
            // resizes still work: `widget_apply_size` briefly unlocks the
            // geometry hints around each `set_size` — GTK clamps resizes to the
            // hints, and `resizable(false)` pins them to the CURRENT size.
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .skip_taskbar(true)
            .visible(true)
            .focused(true);

    // Requesting always-on-top at build time can fail on Wayland; apply it the
    // same best-effort way everywhere so window creation itself never fails.
    let window = builder
        .build()
        .map_err(|err| format!("could not create the widget window: {err}"))?;

    // GTK computes every min-size hint as MAX(content requisition, requested
    // min) — see gtk_window_compute_hints — and the WebKit view reports a
    // 200x200 preferred size. That silently inflated every widget size: live
    // on KWin 6.8 (Wayland) the folded tab stuck at 200x200 and the pill at
    // 304x200, leaving a large invisible input region around the glass. A 1x1
    // size request on the webview container overrides the requisition, so the
    // geometry hints set in `widget_apply_size` reach the compositor intact.
    // The container is still ALLOCATED the full window size — the request
    // only lowers the preferred-size floor.
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        if let Ok(vbox) = window.default_vbox() {
            vbox.set_size_request(1, 1);
        }
    }

    // Best-effort on Wayland (see module comment above).
    if let Err(err) = window.set_always_on_top(true) {
        eprintln!(
            "snagcraft: widget always-on-top not supported here ({err}); normal stacking applies"
        );
    }
    // Pin the compositor-side size limits to the folded tab as well.
    let tab = tauri::LogicalSize::new(WIDGET_TAB_WIDTH, WIDGET_TAB_HEIGHT);
    let _ = window.set_min_size(Some(tab));
    let _ = window.set_max_size(Some(tab));

    // Come back where the user left the widget, when the platform lets a
    // client position its window (X11/Windows/macOS). Under Wayland the
    // compositor owns placement — on KDE the KWin rule from `widget_rules.rs`
    // remembers the position instead. (tao's outer_position returns Ok with a
    // stale (0,0) under Wayland rather than an error, so gate explicitly.)
    let mut placed = false;
    if !is_wayland_session() {
        if let Some((x, y)) = load_widget_position() {
            if position_is_on_screen(&window, x, y) {
                placed = window
                    .set_position(tauri::PhysicalPosition::new(x, y))
                    .is_ok();
            }
        }
    }
    if !placed {
        place_top_right(&window, WIDGET_TAB_WIDTH);
    }

    // Persist drag results: Moved fires on X11/Windows/macOS (never under
    // Wayland, where outer_position is unsupported and the save is a no-op).
    // Throttled so an interactive drag does not hammer the disk; the hide /
    // close paths save the final position unthrottled.
    let watcher = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::Moved(_) = event {
            save_widget_position_throttled(&watcher);
        }
    });
    Ok(window)
}

/* ------------------------------------------- widget position persistence */

/// Where the last widget position lives (per-user config, same base as the
/// default-tool backup — not the webview's localStorage, which Rust cannot
/// read and which a frontend reinstall would wipe).
fn widget_position_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from("."));
            home.join(".config")
        });
    base.join("snagcraft").join("widget-position.json")
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedPosition {
    x: i32,
    y: i32,
}

fn load_widget_position() -> Option<(i32, i32)> {
    let raw = std::fs::read_to_string(widget_position_path()).ok()?;
    let saved: SavedPosition = serde_json::from_str(&raw).ok()?;
    Some((saved.x, saved.y))
}

/// Read the window's current outer position and store it. No-op under
/// Wayland — tao reports a stale (0,0) there and the compositor owns
/// placement (KDE: the KWin rule remembers it instead).
fn save_widget_position<R: Runtime>(window: &WebviewWindow<R>) {
    if is_wayland_session() {
        return;
    }
    let Ok(pos) = window.outer_position() else {
        return;
    };
    let path = widget_position_path();
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let json = match serde_json::to_string(&SavedPosition { x: pos.x, y: pos.y }) {
        Ok(json) => json,
        Err(_) => return,
    };
    let _ = std::fs::write(path, json);
}

/// At most one write per 400 ms while a drag streams Moved events.
fn save_widget_position_throttled<R: Runtime>(window: &WebviewWindow<R>) {
    use std::sync::atomic::{AtomicI64, Ordering};
    static LAST_SAVE_MS: AtomicI64 = AtomicI64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let last = LAST_SAVE_MS.load(Ordering::Relaxed);
    if now - last < 400 {
        return;
    }
    LAST_SAVE_MS.store(now, Ordering::Relaxed);
    save_widget_position(window);
}

/// A saved spot is only usable when it is on a connected monitor — otherwise
/// (display unplugged, resolution changed) the widget would vanish off-screen.
fn position_is_on_screen<R: Runtime>(window: &WebviewWindow<R>, x: i32, y: i32) -> bool {
    let Ok(monitors) = window.available_monitors() else {
        return false;
    };
    monitors.iter().any(|m| {
        let origin = m.position();
        let size = m.size();
        // 16px slack: a tab dragged slightly past an edge is still findable.
        x >= origin.x - 16
            && x < origin.x + size.width as i32
            && y >= origin.y - 16
            && y < origin.y + size.height as i32
    })
}

/// The widget's default spot: top-right of the monitor it lives on, 16px in
/// from the right edge and 32px down. Used for the first placement and as the
/// seed position of the KDE window rule.
pub fn widget_seed_position<R: Runtime>(app: &AppHandle<R>) -> Option<(i32, i32)> {
    let window = widget_window(app).or_else(|| app.get_webview_window("main"))?;
    let monitor = window.current_monitor().ok()??;
    let scale = monitor.scale_factor();
    let size = monitor.size();
    let origin = monitor.position();
    let x =
        origin.x + size.width as i32 - (WIDGET_TAB_WIDTH * scale) as i32 - (16.0 * scale) as i32;
    let y = origin.y + (32.0 * scale) as i32;
    Some((x, y))
}

/// Ask the compositor to park the widget in the top-right corner, keeping its
/// right edge fixed whichever state it is in.
///
/// Under Wayland this is a no-op (positioning is the compositor's job) and the
/// error is ignored on purpose: the window then keeps its top-left corner and
/// grows rightwards when it expands.
fn place_top_right<R: Runtime>(window: &WebviewWindow<R>, logical_width: f64) {
    let Ok(Some(monitor)) = window.current_monitor() else {
        return;
    };
    let scale = monitor.scale_factor();
    let size = monitor.size();
    let origin = monitor.position();
    let x = origin.x + size.width as i32 - (logical_width * scale) as i32 - (16.0 * scale) as i32;
    let y = origin.y + (32.0 * scale) as i32;
    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
}

/// Wayland session? GTK picks Wayland when a display is present unless
/// GDK_BACKEND forces x11 (used for interactive XWayland testing).
fn is_wayland_session() -> bool {
    if std::env::var("GDK_BACKEND")
        .map(|v| v.eq_ignore_ascii_case("x11"))
        .unwrap_or(false)
    {
        return false;
    }
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var("XDG_SESSION_TYPE")
            .map(|v| v.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false)
}

/// Resize the widget for one visual state (see [`WIDGET_TAB_WIDTH`]).
///
/// `set_size` is the only supported size path on Wayland. Where the client
/// CAN position its window (X11/Windows/macOS) the right edge is anchored
/// across the resize, so a widget the user dragged somewhere stays put
/// instead of jumping back to the corner on every expand/collapse. Under
/// Wayland `outer_position` is unsupported and the compositor keeps the
/// top-left corner — nothing to anchor.
fn widget_apply_size<R: Runtime>(window: &WebviewWindow<R>, expanded: bool) -> Result<(), String> {
    let (width, height) = if expanded {
        (WIDGET_WIDTH, WIDGET_HEIGHT)
    } else {
        (WIDGET_TAB_WIDTH, WIDGET_TAB_HEIGHT)
    };
    // Capture the current right edge BEFORE the resize lands (X11/Win/mac
    // only — under Wayland tao reports a stale position, and the compositor
    // keeps the top-left corner across resizes anyway).
    let anchor = if is_wayland_session() {
        None
    } else {
        window.outer_position().ok().zip(window.inner_size().ok())
    };
    // Unlock → new limits → resize. GTK clamps `set_size` to the geometry
    // hints, so the hints must move first.
    let size = tauri::LogicalSize::new(width, height);
    let _ = window.set_resizable(true);
    let _ = window.set_min_size(Some(size));
    let _ = window.set_max_size(Some(size));
    let result = window.set_size(size);
    // Re-lock ONLY where set_size actually moved the window. GTK pins the
    // geometry hints to the CURRENT size when a window is made non-resizable;
    // under Wayland resize is compositor-driven (gtk_window_resize is a
    // no-op), so that pin would freeze the OLD size — measured live on
    // KWin 6.8: the widget stuck at 200px tall with an invisible input
    // region around the tab. There, min==max hints alone keep the widget
    // un-stretchable, and KWin re-clamps the window when they change.
    if !is_wayland_session() {
        let _ = window.set_resizable(false);
    }
    result.map_err(|err| format!("could not resize the widget: {err}"))?;
    if let Some((pos, old)) = anchor {
        let scale = window.scale_factor().unwrap_or(1.0);
        let new_w = (width * scale).round() as i32;
        let monitor = window
            .current_monitor()
            .ok()
            .flatten()
            .map(|m| (m.position().x, m.size().width as i32));
        let x = anchored_x(pos.x, old.width as i32, new_w, monitor);
        let _ = window.set_position(tauri::PhysicalPosition::new(x, pos.y));
    }
    Ok(())
}

/// New left edge that keeps the right edge fixed, clamped so the widget never
/// grows off its monitor (a tab near the left edge grows rightwards instead).
fn anchored_x(old_x: i32, old_w: i32, new_w: i32, monitor: Option<(i32, i32)>) -> i32 {
    let x = old_x + old_w - new_w;
    match monitor {
        Some((left, width)) => x.clamp(left, (left + width - new_w).max(left)),
        None => x,
    }
}

fn show_widget<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), String> {
    // Always come back folded: `widget_capture` hides the widget mid-pill, and
    // it has to reappear as a tab rather than a pill parked over the desktop.
    let _ = widget_apply_size(window, false);
    window
        .show()
        .map_err(|err| format!("could not show the widget: {err}"))?;
    // Focus is the part that still works under Wayland; a failure is not fatal.
    let _ = window.set_focus();
    Ok(())
}

/// Show the widget, creating it on first use.
#[tauri::command]
pub fn open_widget(app: AppHandle) -> Result<(), String> {
    match widget_window(&app) {
        Some(window) => show_widget(&window),
        None => {
            let window = build_widget(&app)?;
            show_widget(&window)
        }
    }
}

/// Close the widget and release its webview.
#[tauri::command]
pub fn close_widget(app: AppHandle) -> Result<(), String> {
    if let Some(window) = widget_window(&app) {
        save_widget_position(&window);
        window
            .close()
            .map_err(|err| format!("could not close the widget: {err}"))?;
    }
    // The widget doubles as the app's always-available mode: closing it while the
    // editor is hidden must bring the editor back, never leave the app unreachable.
    if let Some(main) = app.get_webview_window("main") {
        if !main.is_visible().unwrap_or(true) {
            let _ = main.show();
            let _ = main.set_focus();
        }
    }
    Ok(())
}

/// Toggle the widget; returns whether it is visible afterwards.
/// Generic over the runtime so the tray (which is built for any `R: Runtime`)
/// can call it directly — the command wrapper below pins `Wry`.
pub fn toggle_widget_for<R: Runtime>(app: &AppHandle<R>) -> Result<bool, String> {
    match widget_window(app) {
        Some(window) => {
            if window.is_visible().unwrap_or(false) {
                save_widget_position(&window);
                window
                    .hide()
                    .map_err(|err| format!("could not hide the widget: {err}"))?;
                Ok(false)
            } else {
                show_widget(&window)?;
                Ok(true)
            }
        }
        None => {
            let window = build_widget(app)?;
            show_widget(&window)?;
            Ok(true)
        }
    }
}

/// Toggle the widget; returns whether it is visible afterwards.
#[tauri::command]
pub fn toggle_widget(app: AppHandle) -> Result<bool, String> {
    toggle_widget_for(&app)
}

/// The widget's single channel to the backend.
///
/// `mode` is one of:
///   * `"full"` / `"region"` — start a capture in the main window;
///   * `"record"` / `"stop-record"` — start / stop a screen recording;
///   * `"move"`              — native interactive window move (the drag);
///   * `"expand"` / `"collapse"` — resize between the pill and the edge tab.
///
/// Why window plumbing rides on a "capture" command: the `default` capability
/// is scoped to `windows: ["main"]`, so every `plugin:window|*` command is
/// rejected from the widget webview with "not allowed by ACL". That is the real
/// reason the widget never moved — `getCurrentWindow().startDragging()` *and*
/// `data-tauri-drag-region` both invoke `plugin:window|start_dragging`, which
/// this window may not call. Application commands are not ACL-gated, so the
/// widget asks here and Rust performs the very same native calls
/// (`start_dragging`, `set_size`) with no permission in the way.
#[tauri::command]
pub fn widget_capture(app: AppHandle, mode: String) -> Result<(), String> {
    match mode.as_str() {
        "move" => widget_drag(&app),
        "expand" => widget_resize(&app, true),
        "collapse" => widget_resize(&app, false),
        "full" | "region" => capture_from_widget(&app, &mode),
        "record" => record_from_widget(&app, true),
        "stop-record" => record_from_widget(&app, false),
        other => Err(format!("unknown widget mode: {other}")),
    }
}

/// "Rec" pressed inside the widget: hand the recording to the main window and
/// hide the widget so it never ends up in the video. "Stop" keeps the widget
/// visible — the user asked for it mid-take, and the main window's Stop button,
/// tray and hotkeys keep working as before.
fn record_from_widget(app: &AppHandle, start: bool) -> Result<(), String> {
    if start {
        if let Some(window) = widget_window(app) {
            save_widget_position(&window);
            let _ = window.hide();
        }
        app.emit_to("main", "widget-record", ())
            .map_err(|err| format!("could not reach the main window: {err}"))?;
        if let Some(main) = app.get_webview_window("main") {
            let _ = main.unminimize();
            let _ = main.show();
            let _ = main.set_focus();
        }
    } else {
        app.emit_to("main", "widget-stop-record", ())
            .map_err(|err| format!("could not reach the main window: {err}"))?;
    }
    Ok(())
}

/// Start a compositor-driven move. This maps to `xdg_toplevel.move` on Wayland
/// with the serial of the press that is still current; a manual `set_position`
/// would simply be ignored there.
fn widget_drag(app: &AppHandle) -> Result<(), String> {
    let Some(window) = widget_window(app) else {
        return Ok(());
    };
    window
        .start_dragging()
        .map_err(|err| format!("could not start the widget drag: {err}"))
}

/// Resize the widget to one of its two visual states. Failures are logged and
/// swallowed: a compositor that refuses the resize must not break the widget's
/// capture buttons.
fn widget_resize(app: &AppHandle, expanded: bool) -> Result<(), String> {
    let Some(window) = widget_window(app) else {
        return Ok(());
    };
    if let Err(err) = widget_apply_size(&window, expanded) {
        eprintln!(
            "snagcraft: widget resize to {} refused ({err}); keeping the current size",
            if expanded { "the pill" } else { "the tab" }
        );
    }
    Ok(())
}

/// "Capture" pressed inside the widget: hand the mode to the main window, hide
/// the widget (so it never ends up in the screenshot) and bring the main window
/// forward.
fn capture_from_widget(app: &AppHandle, mode: &str) -> Result<(), String> {
    if let Some(window) = widget_window(app) {
        save_widget_position(&window);
        let _ = window.hide();
    }
    app.emit_to(
        "main",
        "widget-capture",
        serde_json::json!({ "mode": mode }),
    )
    .map_err(|err| format!("could not reach the main window: {err}"))?;

    if let Some(main) = app.get_webview_window("main") {
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
    }
    Ok(())
}

/// Saved main-window size while a HUD (scrolling card / countdown) owns it.
#[derive(Default)]
pub struct HudWindowSize(pub Mutex<Option<tauri::LogicalSize<f64>>>);

/// Shrink/restore the main window for a HUD (the scrolling card or the timer).
///
/// Both used to be DOM overlays inside the full-size window: the scrolling card
/// was unclickable (the window was click-through) and the countdown covered the
/// whole editor while the user was supposed to prepare the screen. Shrinking the
/// main window to the HUD (decorations off, on top) leaves the desktop usable and
/// keeps the HUD's buttons clickable.
#[tauri::command]
pub fn set_hud_mode(
    app: AppHandle,
    saved: State<'_, HudWindowSize>,
    enabled: bool,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let Some(win) = app.get_webview_window("main") else {
        return Err("the main window is gone".to_string());
    };
    if enabled {
        let scale = win.scale_factor().unwrap_or(1.0);
        if let Ok(size) = win.inner_size() {
            if let Ok(mut slot) = saved.0.lock() {
                *slot = Some(size.to_logical::<f64>(scale));
            }
        }
        let _ = win.set_min_size(None::<tauri::LogicalSize<f64>>);
        win.set_size(tauri::LogicalSize::new(width.max(160.0), height.max(120.0)))
            .map_err(|e| format!("cannot shrink the window for the HUD: {e}"))?;
        let _ = win.set_decorations(false);
        let _ = win.set_always_on_top(true);
        let _ = win.set_focus();
    } else {
        let restore = saved.0.lock().ok().and_then(|g| *g);
        let _ = win.set_decorations(true);
        let _ = win.set_min_size(Some(tauri::LogicalSize::new(800.0, 560.0)));
        if let Some(size) = restore {
            let _ = win.set_size(size);
        }
        let _ = win.set_always_on_top(false);
        let _ = win.set_focus();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_start_closed_clean_and_visible() {
        let flags = AppFlags::new();
        assert!(!flags.force_quit());
        assert!(!flags.dirty());
        assert!(!flags.minimize_to_tray());
    }

    #[test]
    fn flags_round_trip() {
        let flags = AppFlags::new();
        flags.set_dirty(true);
        flags.set_minimize_to_tray(true);
        flags.set_force_quit();
        assert!(flags.dirty());
        assert!(flags.minimize_to_tray());
        assert!(flags.force_quit());
    }

    #[test]
    fn widget_folds_tighter_than_it_expands() {
        // Collapsed must block strictly less desktop than expanded. The flärp
        // is a vertical bookmark: intentionally TALLER than the pill, but far
        // smaller in area — and on Wayland the whole window surface is the
        // input region, so area is the invariant that matters.
        const { assert!(WIDGET_TAB_WIDTH < WIDGET_WIDTH) };
        const { assert!(WIDGET_TAB_WIDTH * WIDGET_TAB_HEIGHT < WIDGET_WIDTH * WIDGET_HEIGHT) };

        // Content boxes must match src/widget.css exactly:
        //   window − (6px + 6px horizontal, 5px + 5px vertical padding)
        assert_eq!(WIDGET_TAB_WIDTH - 12.0, 50.0, "tab width");
        assert_eq!(WIDGET_TAB_HEIGHT - 10.0, 114.0, "tab height");
        assert_eq!(WIDGET_WIDTH - 12.0, 292.0, "pill width");
        assert_eq!(WIDGET_HEIGHT - 10.0, 50.0, "pill height");
    }

    #[test]
    fn resize_keeps_the_right_edge_and_stays_on_monitor() {
        // Tab at x=1858 (right edge 1920) expanding to the 304px pill:
        // the right edge stays at 1920, the pill grows leftwards.
        assert_eq!(anchored_x(1858, 62, 304, Some((0, 1920))), 1616);
        // Collapsing back returns to the exact tab spot.
        assert_eq!(anchored_x(1616, 304, 62, Some((0, 1920))), 1858);
        // A tab near the LEFT edge cannot grow leftwards off-screen:
        // clamped to the monitor's left edge instead.
        assert_eq!(anchored_x(10, 62, 304, Some((0, 1920))), 0);
        // Negative monitor origin (multi-monitor): clamped to THAT monitor.
        assert_eq!(anchored_x(-1900, 62, 304, Some((-1920, 1920))), -1920);
        // No monitor info → pure right-edge anchoring, no clamp.
        assert_eq!(anchored_x(100, 62, 304, None), -142);
    }

    #[test]
    fn saved_position_round_trips_and_rejects_garbage() {
        // Hermetic: point XDG_CONFIG_HOME at a scratch dir so the real
        // user config is never touched.
        let dir = std::env::temp_dir().join("snagcraft-widget-position-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let prev = std::env::var_os("XDG_CONFIG_HOME");
        std::env::set_var("XDG_CONFIG_HOME", &dir);

        assert_eq!(load_widget_position(), None);
        let path = widget_position_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"x":123,"y":456}"#).unwrap();
        assert_eq!(load_widget_position(), Some((123, 456)));
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(load_widget_position(), None);

        match prev {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
