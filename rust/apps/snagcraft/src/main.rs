#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable
)]
// Tests may unwrap: a broken fixture should fail loudly, not be swallowed.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
//! SnagCraft desktop (Rust edition) — eframe/wgpu shell over the engine.
//!
//! W3b: single instance (`acquire_or_forward`), tray + global hotkeys with
//! graceful headless degradation, `--capture` / `--region` / image-path argv,
//! and settings persistence (`io::settings::save`) drained after each frame.
//!
//! W5b: `--control <port>` serves the automation control channel (W5a) on the
//! *same* session the UI edits, so an agent drives the document the user sees.
//! The token lives in `control.token` beside `settings.json` (0600) and is
//! reused across launches; absent flags mean no control server at all.
//!
//! Usage: snagcraft [--capture] [--region] [image] [--selftest --shot-out out.png]
//!                  [--control <port>] [--control-token-file <path>]

use std::path::PathBuf;
use std::sync::mpsc;

use snagcraft_platform::{HotkeyDef, HotkeyEvent, TrayEvent};
use snagcraft_ui_egui::SnagCraftApp;

/// Tray icon: the 32×32 RGBA PNG AppIndicator expects (ksni scales it).
const TRAY_ICON: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/tray-32.png"
));

/// W52: forward `log` records (winit/eframe/wgpu) into tracing — the app only
/// installs `tracing_subscriber`, so window-creation errors were previously
/// swallowed and invisible in the log.
struct LogBridge;

impl log::Log for LogBridge {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let target = record.target();
        let message = record.args();
        match record.level() {
            log::Level::Error => tracing::error!(target: "log", "{target}: {message}"),
            log::Level::Warn => tracing::warn!(target: "log", "{target}: {message}"),
            log::Level::Info => tracing::info!(target: "log", "{target}: {message}"),
            log::Level::Debug => tracing::debug!(target: "log", "{target}: {message}"),
            log::Level::Trace => tracing::trace!(target: "log", "{target}: {message}"),
        }
    }

    fn flush(&self) {}
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let _ = log::set_logger(&LogBridge);
    log::set_max_level(if std::env::var("RUST_LOG").is_ok() {
        log::LevelFilter::Debug
    } else {
        log::LevelFilter::Info
    });

    // W43: capture the D-Bus session environment + portal reachability into the
    // portal log at startup, so a wrong/unreachable bus is diagnosable.
    snagcraft_capture::diagnose_portal_at_startup();

    let argv: Vec<String> = std::env::args().skip(1).collect();

    // W53: the floating-widget helper. Wayland gives a normal window neither a
    // position nor an always-on-top flag (winit's set_window_level /
    // set_outer_position are no-ops there), so the widget runs as its own small
    // process on XWayland, where those work; its buttons forward actions to the
    // running app over the single-instance socket.
    if argv.iter().any(|a| a == "--widget-float") {
        // The parent spawns this mode with WAYLAND_DISPLAY removed (see
        // sync_widget_helper), so winit picks the X11/XWayland backend here.
        let mut app = SnagCraftApp::new();
        app.widget_remote = true;
        app.widget_external = true;
        let (w, h) = snagcraft_ui_egui::WIDGET_FOLDED_SIZE;
        let viewport = egui::ViewportBuilder::default()
            .with_inner_size([w, h])
            .with_title("SnagCraft widget")
            .with_decorations(false)
            .with_transparent(true)
            .with_window_level(egui::WindowLevel::AlwaysOnTop)
            .with_resizable(true);
        let options = eframe::NativeOptions {
            viewport,
            ..Default::default()
        };
        return eframe::run_native(
            "snagcraft-widget",
            options,
            Box::new(|cc| {
                snagcraft_ui_egui::apply_theme(&cc.egui_ctx, app.settings.theme);
                Ok(Box::new(WidgetShell { app, frames: 0, last_hide: false }))
            }),
        );
    }

    // W49: `--pick-region` is the internal mode of the region picker process
    // that the editor spawns right before closing itself. It takes the
    // instance lock only after the editor released it, and NEVER forwards its
    // argv (forwarding it back into the dying editor would loop).
    let pick_region = argv.iter().any(|a| a == "--pick-region");

    // Single instance first: a second launch only forwards its argv and exits.
    let instance = if pick_region {
        match snagcraft_platform::acquire_waited(std::time::Duration::from_secs(4)) {
            Ok(snagcraft_platform::Instance::Primary { rx }) => Some(rx),
            Ok(snagcraft_platform::Instance::Secondary) => return Ok(()),
            Err(err) => {
                tracing::warn!("single instance unavailable: {err}");
                None
            }
        }
    } else {
        match snagcraft_platform::acquire_or_forward(&argv) {
            Ok(snagcraft_platform::Instance::Secondary) => {
                tracing::info!("another SnagCraft instance owns the session — argv forwarded");
                return Ok(());
            }
            Ok(snagcraft_platform::Instance::Primary { rx }) => Some(rx),
            Err(err) => {
                // No socket is not fatal: run without single-instance forwarding.
                tracing::warn!("single instance unavailable: {err}");
                None
            }
        }
    };

    // W49: a cold `--region` launch (hotkey/tray with no editor open) IS the
    // picker: no editor window is ever created, so nothing of ours can be in
    // the freeze.
    let pick_mode = pick_region || argv.iter().any(|a| a == "--region");

    let mut selftest = false;
    let mut shot_out = PathBuf::from("snagcraft-selftest.png");
    let mut play_path: Option<PathBuf> = None;
    let mut launch_args: Vec<String> = Vec::new();
    let mut control_port: Option<u16> = None;
    let mut control_token_file = snagcraft_io::settings::path().with_file_name("control.token");
    let mut args = argv.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--selftest" => selftest = true,
            "--pick-region" => {},
            "--play" => match args.next() {
                Some(p) => play_path = Some(PathBuf::from(p)),
                None => return usage_error("--play needs a video path"),
            },
            "--shot-out" => {
                if let Some(p) = args.next() {
                    shot_out = PathBuf::from(p);
                }
            }
            "--control" => match args.next().and_then(|p| p.parse::<u16>().ok()) {
                Some(port) => control_port = Some(port),
                None => return usage_error("--control needs a TCP port (0 = ephemeral)"),
            },
            "--control-token-file" => match args.next() {
                Some(path) => control_token_file = PathBuf::from(path),
                None => return usage_error("--control-token-file needs a path"),
            },
            "--help" | "-h" => {
                tracing::info!(
                    "snagcraft [--capture] [--region] [image] [--selftest --shot-out out.png] \
                     [--control <port>] [--control-token-file <path>]"
                );
                return Ok(());
            }
            other => launch_args.push(other.to_string()),
        }
    }
    if pick_mode {
        // The picker already grabbed the screen in main(); never re-enter
        // capture_region from the launch args.
        launch_args.retain(|a| a != "--region");
    }

    let mut app = if selftest {
        SnagCraftApp::seeded()
    } else {
        SnagCraftApp::new()
    };
    // W53: on Wayland the floating widget is hosted by the XWayland helper.
    app.widget_external = std::env::var("WAYLAND_DISPLAY").is_ok();
    if selftest {
        app.selftest = Some(snagcraft_ui_egui::SelfTest::new(shot_out));
    }
    if pick_mode {
        // W49: grab BEFORE eframe creates the window. The editor has already
        // closed (or never opened); the short settle lets its window vanish
        // from the compositor, so the freeze is a clean desktop.
        std::thread::sleep(std::time::Duration::from_millis(150));
        match snagcraft_capture::capture_full_blocking() {
            Ok(screen) => {
                app.seed_region_pick(snagcraft_ui_egui::PickPurpose::Region, screen);
            }
            Err(err) => {
                tracing::warn!("region grab failed: {err}");
                app.status = format!("Region capture failed: {err}");
            }
        }
    }
    // First-launch flags are honoured from inside the eframe creator, once the
    // egui Context exists — a --region/--capture start must be able to hide its
    // own window for the grab (W47c). Forwarded second launches arrive through
    // the single-instance channel instead.
    if let Some(rx) = instance {
        app.attach_instance(rx);
    }

    // ---- control channel (W5b) ---------------------------------------------
    // Spawned before eframe starts so an agent never races the first frame, and
    // torn down after the UI loop returns (Drop would do it too — be explicit).
    let control = match control_port {
        Some(port) => match start_control(&app, port, &control_token_file) {
            Ok(handle) => Some(handle),
            Err(err) => {
                eprintln!("control: {err}");
                std::process::exit(1);
            }
        },
        None => None,
    };
    app.control_active = control.is_some();

    // ---- tray --------------------------------------------------------------
    let (tray_tx, tray_rx) = mpsc::channel::<TrayEvent>();
    match snagcraft_platform::spawn_tray(TRAY_ICON, tray_tx) {
        Ok(handle) => app.attach_tray(handle, tray_rx),
        Err(err) => {
            tracing::warn!("tray unavailable: {err}");
            app.tray_failed(&err);
        }
    }

    // ---- global hotkeys ----------------------------------------------------
    let settings = snagcraft_io::settings::load();
    let (hotkey_tx, hotkey_rx) = mpsc::channel::<HotkeyEvent>();
    let defs = vec![
        HotkeyDef::new("capture-full", settings.hotkey_full.clone()),
        HotkeyDef::new("capture-region", settings.hotkey_region.clone()),
    ];
    let hotkey_handle = snagcraft_platform::spawn_hotkeys(defs, hotkey_tx.clone());
    if let Err(err) = &hotkey_handle {
        tracing::warn!("global hotkeys unavailable: {err}");
    }
    app.attach_hotkeys(hotkey_tx, hotkey_rx, hotkey_handle);

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1100.0, 760.0])
        .with_title("SnagCraft")
        // W81: lets the editor clear to true transparency while a capture hides
        // it (Wayland cannot unmap the window); normal frames paint opaque.
        .with_transparent(true);
    if pick_mode {
        // Start borderless fullscreen so the frozen desktop covers the screen
        // from the first frame (no windowed flash before the overlay grows).
        viewport = viewport.with_fullscreen(true);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        "snagcraft",
        options,
        Box::new(|cc| {
            snagcraft_ui_egui::apply_theme(&cc.egui_ctx, app.settings.theme);
            app.prime_context(&cc.egui_ctx);
            // W63: size the startup blank canvas to the user's screen.
            app.startup_screen_canvas = true;
            if !launch_args.is_empty() {
                app.handle_launch_args(&launch_args);
            }
            // W51: `--play <video>` opens the built-in player straight away.
            if let Some(video) = play_path.take() {
                app.open_player(&cc.egui_ctx, video);
            }
            Ok(Box::new(Shell {
                app,
                widget_helper: None,
                last_rec_state: None,
                last_hide_state: None,
            }))
        }),
    );
    if let Some(handle) = &control {
        handle.shutdown();
    }
    result
}

/// Bad CLI usage: say what was wrong on stderr and stop with a non-zero code.
fn usage_error(message: &str) -> eframe::Result<()> {
    eprintln!("snagcraft: {message}");
    std::process::exit(2);
}

/// Token for the control channel: reuse the file when present (so a client's
/// stored token keeps working across launches), otherwise mint one and write it
/// `0600`.
fn control_token(path: &std::path::Path) -> Result<String, String> {
    if path.exists() {
        return snagcraft_automation::read_token_file(path).map_err(|e| e.to_string());
    }
    let token = snagcraft_automation::generate_token();
    snagcraft_automation::write_token_file(path, &token).map_err(|e| e.to_string())?;
    Ok(token)
}

/// Bind the loopback control channel to the app's own session and report where
/// it listens. The one line on stderr is the machine-readable handshake.
fn start_control(
    app: &SnagCraftApp,
    port: u16,
    token_file: &std::path::Path,
) -> Result<snagcraft_automation::ControlHandle, String> {
    let token = control_token(token_file)?;
    let handle = snagcraft_automation::spawn_control(app.session_arc(), port, token)
        .map_err(|e| e.to_string())?;
    let addr = handle.local_addr();
    eprintln!(
        "control: listening on {addr} (token file {})",
        token_file.display()
    );
    tracing::info!(%addr, token_file = %token_file.display(), "control channel ready");
    Ok(handle)
}

/// eframe shell wrapper: the one job the UI crate cannot do itself is
/// persisting settings (`io::settings::save` — it does not link io).
struct Shell {
    app: SnagCraftApp,
    /// W53: the XWayland floating-widget helper process (Wayland sessions).
    widget_helper: Option<std::process::Child>,
    /// W55: last recording state written to widget.state (for the helper).
    last_rec_state: Option<bool>,
    /// W81: last capture-hide state written to widget.hide.
    last_hide_state: Option<bool>,
}

/// W55: keep `widget.state` in step with the local recording state, so the
/// XWayland widget helper shows Stop while a take is rolling.
fn sync_widget_state(shell: &mut Shell) {
    let rec = shell.app.recording();
    if shell.last_rec_state != Some(rec) {
        let _ = std::fs::write(widget_state_path(), if rec { "1" } else { "0" });
        shell.last_rec_state = Some(rec);
    }
    // W81: the XWayland widget helper must also vanish during a capture.
    let hide = shell.app.hidden;
    if shell.last_hide_state != Some(hide) {
        let _ = std::fs::write(widget_hide_path(), if hide { "1" } else { "0" });
        shell.last_hide_state = Some(hide);
    }
}

/// W53: the widget helper process — only the compact widget. Every button
/// forwards its action to the main app over the single-instance socket.
struct WidgetShell {
    app: SnagCraftApp,
    frames: u64,
    /// W81: last widget.hide value applied to the helper window.
    last_hide: bool,
}

impl eframe::App for WidgetShell {
    /// W58: eframe's default clear color is rgba(12,12,12,180) — on the
    /// transparent X11 widget window that painted a dark rectangle around the
    /// rounded pill. Clear to true transparency instead.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // W55: mirror the main app's recording state (shared widget.state file)
        // and never outlive the main app: wake every 400 ms, read the state,
        // close when the instance socket is gone.
        self.app.remote_recording = std::fs::read_to_string(widget_state_path())
            .map(|s| s.trim() == "1")
            .unwrap_or(false);
        // W81: mirror the capture hide so the helper is not in the shot either.
        let hide = std::fs::read_to_string(widget_hide_path())
            .map(|s| s.trim() == "1")
            .unwrap_or(false);
        if hide != self.last_hide {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Visible(!hide));
            self.last_hide = hide;
        }
        snagcraft_ui_egui::widget_ui(ui, &mut self.app, egui::ViewportClass::Immediate);
        self.frames += 1;
        // W57: the creation-time always-on-top hint is sent before the window is
        // mapped, and KWin ignores it (verified: _NET_WM_STATE was empty) — so
        // re-send it as a command shortly after map.
        if self.frames == 2 {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                    egui::WindowLevel::AlwaysOnTop,
                ));
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(120));
        if !snagcraft_platform::instance_alive() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// W55: the tiny shared state between the main app and the widget helper
/// (`widget.state` beside settings.json): "1" while a recording is running.
fn widget_state_path() -> PathBuf {
    snagcraft_io::settings::path().with_file_name("widget.state")
}

/// W81: "1" while a capture hides the app; the widget helper mirrors it.
fn widget_hide_path() -> PathBuf {
    snagcraft_io::settings::path().with_file_name("widget.hide")
}

impl Shell {
    /// W53: keep the XWayland widget helper in step with `show_widget`.
    fn sync_widget_helper(&mut self) {
        if !self.app.widget_external {
            return;
        }
        let want = self.app.settings.show_widget;
        // W56: reap a helper that exited (crash / watchdog) so it respawns.
        if let Some(child) = self.widget_helper.as_mut() {
            if matches!(child.try_wait(), Ok(Some(_))) {
                self.widget_helper = None;
            }
        }
        if want && self.widget_helper.is_none() {
            if let Ok(exe) = std::env::current_exe() {
                match std::process::Command::new(exe)
                    .arg("--widget-float")
                    // W53: no Wayland display → winit picks the X11 backend
                    // (XWayland), where position + always-on-top work.
                    .env_remove("WAYLAND_DISPLAY")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::inherit())
                    .spawn()
                {
                    Ok(child) => self.widget_helper = Some(child),
                    Err(err) => tracing::warn!("widget helper failed to start: {err}"),
                }
            }
        } else if !want {
            if let Some(mut child) = self.widget_helper.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

/// The one job the UI crate cannot do itself: write the settings file.
fn persist_settings(app: &mut SnagCraftApp) {
    if !app.take_settings_dirty() {
        return;
    }
    let settings = app.sess().settings().clone();
    if let Err(err) = snagcraft_io::settings::save(&settings) {
        tracing::warn!("settings save failed: {err}");
        app.status = format!("Could not save settings: {err}");
    }
}

impl eframe::App for Shell {
    /// W58: the in-process floating widget viewport shares this app's clear
    /// color; eframe's default rgba(12,12,12,180) shows as a dark slab behind
    /// the rounded pill on transparent X11 windows, so clear to true
    /// transparency while the widget is up.
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        if self.app.hidden || (self.app.widget_shown && !self.app.widget_external) {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            eframe::App::clear_color(&self.app, visuals)
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        snagcraft_ui_egui::app_ui(ui, &mut self.app);
        persist_settings(&mut self.app);
        sync_widget_state(self);
        self.sync_widget_helper();
    }

    /// Hidden window (tray/widget): eframe skips `ui`, so keep the shell's
    /// channels pumped and flush any pending settings write.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        snagcraft_ui_egui::SnagCraftApp::logic(&mut self.app, ctx);
        persist_settings(&mut self.app);
        sync_widget_state(self);
        self.sync_widget_helper();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A token file in a per-test scratch directory.
    fn token_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("snagcraft-w5b-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir.join("control.token")
    }

    #[test]
    fn token_is_minted_once_then_reused() {
        let path = token_path("reuse");
        let first = control_token(&path).expect("mint a token");
        assert!(snagcraft_automation::is_valid_token(&first));
        // The 0600 privacy guarantee is a Unix mode-bit concept; on Windows the
        // token lives in user-scoped app data (ACL-protected) instead.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path)
                .expect("stat token")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "token file must be private");
        }
        // A second launch keeps the token: a client's stored copy stays valid.
        assert_eq!(control_token(&path).expect("reuse the token"), first);
    }

    #[test]
    fn corrupt_token_file_fails_loudly() {
        let path = token_path("corrupt");
        std::fs::write(&path, "not-a-token").expect("write fixture");
        assert!(control_token(&path).is_err(), "must not silently rotate");
    }

    #[test]
    fn start_control_serves_the_app_session() {
        let app = SnagCraftApp::new();
        let path = token_path("live");
        let handle = start_control(&app, 0, &path).expect("start the control channel");
        assert!(handle.local_addr().ip().is_loopback(), "loopback only");
        assert!(path.exists(), "the token file is written for clients");
        handle.shutdown();
    }
}
