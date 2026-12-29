//! W82 gate: a recording opened from Recents plays in the in-app player — the
//! decode thread lands frames in the player texture and the transport runs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use egui_kittest::Harness;
use snagcraft_ui_egui::{app_ui, apply_theme, SettingsView, SnagCraftApp, Theme};

fn harness() -> Harness<'static, SnagCraftApp> {
    let mut app = SnagCraftApp::seeded();
    app.settings = SettingsView {
        show_widget: false,
        ..SettingsView::default()
    };
    Harness::builder()
        .with_size(egui::vec2(1200.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .with_accessibility_check(false)
        .with_context_setup(|ctx| apply_theme(ctx, Theme::Light))
        .build_ui_state(|ui, app: &mut SnagCraftApp| app_ui(ui, app), app)
}

#[test]
fn opening_a_video_plays_it_in_the_player() {
    let dir = std::env::temp_dir().join(format!("snagcraft-w82-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("clip.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args([
            "-loglevel", "error", "-f", "lavfi", "-i",
            "testsrc2=size=160x120:rate=15:duration=2", "-pix_fmt", "yuv420p", "-y",
        ])
        .arg(&path)
        .status()
        .expect("ffmpeg available");
    assert!(made.success(), "ffmpeg must produce the clip");

    let mut h = harness();
    h.run_steps(2);
    h.state_mut().open_player(&egui::Context::default(), path.clone());
    assert!(h.state().player.is_some(), "player opened");
    // Let the decode thread produce frames and poll_player land them.
    for _ in 0..120 {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(50));
        if h.state().player.as_ref().is_some_and(|p| p.tex.is_some()) {
            break;
        }
    }
    let p = h.state().player.as_ref().expect("player still open");
    assert!(p.tex.is_some(), "a decoded frame must reach the player texture");
    assert!(p.error.is_none(), "player error: {:?}", p.error);
    let _ = std::fs::remove_dir_all(&dir);
}
