//! W78 gate: a document mutation made OUTSIDE the UI dispatch path (the control
//! channel / automation) still refreshes the cached canvas texture, via the
//! session revision counter.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use egui_kittest::Harness;
use snagcraft_ui_egui::{app_ui, apply_theme, SettingsView, SnagCraftApp, Theme};

fn harness() -> Harness<'static, SnagCraftApp> {
    let mut app = SnagCraftApp::new();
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
fn external_session_mutation_refreshes_the_canvas() {
    let mut h = harness();
    h.run_steps(3);
    let rev_before = h.state().last_revision;

    // Mutate the session directly, bypassing the UI's own dispatch (this is what
    // the control channel does).
    h.state()
        .sess()
        .dispatch(
            "edit.add",
            serde_json::json!({"object": {"kind": "Stamp", "id": 0, "stamp": "Star", "pos": {"x": 300.0, "y": 300.0}, "size": 80.0, "color": [220, 40, 40, 255]}}),
        )
        .unwrap();
    h.run_steps(3);

    assert_eq!(
        h.state().last_revision,
        h.state().sess().revision(),
        "canvas cache must catch up to the external mutation"
    );
    assert!(h.state().last_revision > rev_before);
    assert_eq!(h.state().sess().doc().map(|d| d.objects.len()).unwrap(), 1);
}
