//! W77 gate: the Stamps picker places a built-in vector stamp on the canvas.
//! Open Stamps, pick a kind, click the image — one Stamp object is added and the
//! pending selection clears.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use snagcraft_doc::AnnotObject;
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
fn stamps_picker_places_a_stamp_on_click() {
    let mut h = harness();
    h.run_steps(2);

    h.get_by_label("Stamps").click();
    h.run_steps(2);
    h.get_by_label("Check").click();
    h.run_steps(2);
    assert!(h.state().stamp_pending.is_some(), "stamp should be pending");

    // Click the canvas to place it.
    let p = egui::pos2(600.0, 420.0);
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(2);

    assert!(h.state().stamp_pending.is_none(), "pending cleared after place");
    let objs = h.state().sess().doc().map(|d| d.objects.clone()).unwrap();
    assert_eq!(objs.len(), 1, "one stamp placed");
    assert!(matches!(objs[0], AnnotObject::Stamp { .. }));
    h.snapshot("w77_stamps_placed");
}
