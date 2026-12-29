//! W69 gate: the status bar carries a true zoom readout (last_scale) and an
//! unsaved-changes dot. The zoom % is rendered right-aligned; the amber ● appears
//! next to the canvas size only while the document is dirty.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use snagcraft_ui_egui::{app_ui, apply_theme, SettingsView, SnagCraftApp, Theme};

fn harness() -> Harness<'static, SnagCraftApp> {
    let mut app = SnagCraftApp::new();
    app.push_settings(SettingsView {
        show_widget: false,
        ..SettingsView::default()
    });
    Harness::builder()
        .with_size(egui::vec2(1100.0, 760.0))
        .with_step_dt(1.0 / 60.0)
        .with_accessibility_check(false)
        .with_context_setup(|ctx| apply_theme(ctx, Theme::Light))
        .build_ui_state(|ui, app: &mut SnagCraftApp| app_ui(ui, app), app)
}

#[test]
fn status_bar_tracks_zoom_and_unsaved_state() {
    let mut h = harness();
    h.run_steps(3);
    // The canvas rendered, so a real zoom scale was recorded for the readout.
    assert!(h.state().last_scale > 0.0, "canvas scale recorded for the zoom %");
    // Clean document: no unsaved-changes dot.
    assert!(h.query_by_label("•").is_none(), "no dot while clean");
    // Dirty document: the amber dot appears.
    h.state_mut().doc_dirty = true;
    h.run_steps(2);
    assert!(h.query_by_label("•").is_some(), "unsaved-changes dot shows when dirty");
    // Back to clean: the dot disappears.
    h.state_mut().doc_dirty = false;
    h.run_steps(2);
    assert!(h.query_by_label("•").is_none(), "dot clears when saved/clean");
}
