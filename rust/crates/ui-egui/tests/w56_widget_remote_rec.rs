//! W56 gate: the XWayland widget helper mirrors the main app's recording state —
//! while a take rolls (`remote_recording`) the expanded pill shows Stop instead
//! of the Full / Region / Rec row, so the helper never offers a second "Rec".
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use snagcraft_ui_egui::{
    apply_theme, widget_ui, SettingsView, SnagCraftApp, Theme, WIDGET_EXPANDED_SIZE,
};

fn harness(recording: bool) -> Harness<'static, SnagCraftApp> {
    let mut app = SnagCraftApp::seeded();
    app.settings = SettingsView {
        show_widget: true,
        ..SettingsView::default()
    };
    app.widget_expanded = true;
    app.widget_remote = true;
    app.remote_recording = recording;
    let (w, h) = WIDGET_EXPANDED_SIZE;
    Harness::builder()
        .with_size(egui::vec2(w, h))
        .with_step_dt(1.0 / 60.0)
        .with_accessibility_check(false)
        .with_context_setup(|ctx| apply_theme(ctx, Theme::Dark))
        .build_ui_state(
            |ui, app: &mut SnagCraftApp| {
                widget_ui(ui, app, egui::ViewportClass::EmbeddedWindow);
            },
            app,
        )
}

#[test]
fn idle_helper_offers_the_three_actions() {
    let mut h = harness(false);
    h.run_steps(3);
    let _ = h.get_by_label("Full");
    let _ = h.get_by_label("Region");
    let _ = h.get_by_label("Rec");
}

#[test]
fn a_running_take_replaces_the_actions_with_stop() {
    let mut h = harness(true);
    h.run_steps(3);
    assert!(
        h.query_by_label("Rec").is_none(),
        "the helper must not offer Rec while the main app is already recording"
    );
    assert!(h.query_by_label("Full").is_none());
    assert!(h.query_by_label("Region").is_none());
    h.snapshot("w56_widget_remote_rec");
}
