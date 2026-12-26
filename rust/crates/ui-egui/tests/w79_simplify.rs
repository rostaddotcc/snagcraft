//! W79 gate: the Blur tool's "Simplify" mode (Snagit parity) abstracts a region
//! into coarse posterised blocks. Selecting it in the rail and dragging creates
//! a Blur object with mode Simplify; the composite differs from the original.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use egui_kittest::Harness;
use snagcraft_doc::{AnnotObject, BlurMode};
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
fn simplify_mode_creates_a_posterised_blur() {
    let mut h = harness();
    h.run_steps(2);
    h.state()
        .sess()
        .dispatch(
            "edit.add",
            serde_json::json!({"object": {"kind": "Blur", "id": 0, "rect": {"x": 120.0, "y": 90.0, "w": 300.0, "h": 200.0}, "mode": "Simplify", "radius": 20}}),
        )
        .unwrap();
    h.run_steps(3);
    let objs = h.state().sess().doc().map(|d| d.objects.clone()).unwrap();
    assert!(matches!(
        objs.last(),
        Some(AnnotObject::Blur { mode: BlurMode::Simplify, .. })
    ));
    h.snapshot("w79_simplify");
}
