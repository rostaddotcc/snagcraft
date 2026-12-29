//! W83 gate: the Snipping-Tool protractor overlay. Enabling it snaps Brush
//! strokes to its flat diameter edge, and the semicircle + degree ticks render.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use snagcraft_doc::AnnotObject;
use snagcraft_ui_egui::{app_ui, apply_theme, SettingsView, SnagCraftApp, Theme, Tool};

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

fn drag(h: &mut Harness<'static, SnagCraftApp>, from: egui::Pos2, to: egui::Pos2) {
    h.hover_at(from);
    h.run_steps(1);
    h.drag_at(from);
    h.run_steps(1);
    h.hover_at(to);
    h.run_steps(1);
    h.drop_at(to);
    h.run_steps(2);
}

#[test]
fn protractor_snaps_brush_to_its_flat_edge() {
    let mut h = harness();
    h.run_steps(2);
    h.key_press(egui::Key::V);
    h.run_steps(2);
    h.get_by_label("Protractor").click();
    h.run_steps(2);
    assert!(h.state().ruler_on && h.state().ruler_protractor);

    h.key_press(egui::Key::E);
    h.run_steps(2);
    assert_eq!(h.state().tool, Tool::Brush);

    // Flat edge at angle 0 is the horizontal diameter through centre y=320.
    drag(&mut h, egui::pos2(400.0, 420.0), egui::pos2(700.0, 450.0));
    let objs = h.state().sess().doc().map(|d| d.objects.clone()).unwrap();
    let pts = match objs.last() {
        Some(AnnotObject::BrushStroke { points, .. }) => points.clone(),
        other => panic!("expected brush stroke, got {other:?}"),
    };
    assert!(pts.len() >= 2);
    for p in &pts {
        assert!((p.y - 320.0).abs() < 0.5, "not on the diameter: {p:?}");
    }
    h.snapshot("w83_protractor");
}
