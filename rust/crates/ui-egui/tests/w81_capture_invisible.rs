//! W81 gate: while a capture hides the app, the editor paints NOTHING (Wayland
//! cannot unmap the window, so an unpainted transparent surface is what keeps
//! it out of its own shot). After the grab lands the UI returns.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use snagcraft_ui_egui::{app_ui, apply_theme, CaptureMsg, SettingsView, SnagCraftApp, Theme};

fn harness() -> Harness<'static, SnagCraftApp> {
    let mut app = SnagCraftApp::seeded();
    app.settings = SettingsView {
        show_widget: false,
        ..SettingsView::default()
    };
    Harness::builder()
        .with_size(egui::vec2(1100.0, 760.0))
        .with_step_dt(1.0 / 60.0)
        .with_accessibility_check(false)
        .with_context_setup(|ctx| apply_theme(ctx, Theme::Light))
        .build_ui_state(|ui, app: &mut SnagCraftApp| app_ui(ui, app), app)
}

#[test]
fn hidden_capture_paints_nothing_then_restores() {
    let mut h = harness();
    h.run_steps(2);
    let _ = h.get_by_label("Capture");

    let tx = h.state_mut().seed_capture_channel();
    tx.send(CaptureMsg::HideForGrab).unwrap();
    h.run_steps(3);
    assert!(h.state().hidden, "HideForGrab must hide the app");
    // No toolbar / panels while hidden: the surface is left fully transparent.
    let img = h.render().expect("render hidden frame");
    assert!(
        img.pixels().all(|p| p.0[3] == 0),
        "hidden frame must paint nothing (fully transparent)"
    );
    h.snapshot("w81_hidden_blank");

    tx.send(CaptureMsg::Done(Ok(snagcraft_raster::filled(
        snagcraft_geom::Size::new(8, 8),
        snagcraft_color::Rgba::WHITE,
    ))))
    .unwrap();
    h.run_steps(3);
    assert!(!h.state().hidden, "windows restored after the grab");
    let _ = h.get_by_label("Capture");
}
