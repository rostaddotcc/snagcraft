//! W80 gate: the Snipping-Tool ruler straight-edge. Enabling it (Select or Brush
//! rail) makes Brush strokes snap to the ruler's lower drawing edge, so a wavy
//! drag becomes a perfectly straight line.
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
fn ruler_snaps_brush_strokes_to_a_straight_edge() {
    let mut h = harness();
    h.run_steps(2);
    h.key_press(egui::Key::V); // Select rail carries the Ruler checkbox
    h.run_steps(2);
    h.get_by_label("Ruler").click();
    h.run_steps(2);
    assert!(h.state().ruler_on);

    h.key_press(egui::Key::E); // Brush
    h.run_steps(2);
    assert_eq!(h.state().tool, Tool::Brush);

    // Drag below the band (default centre 500,320 / thickness 60 -> edge y=350);
    // a sloppy vertical wobble must collapse onto the straight edge.
    drag(&mut h, egui::pos2(400.0, 420.0), egui::pos2(700.0, 450.0));

    let objs = h.state().sess().doc().map(|d| d.objects.clone()).unwrap();
    let pts = match objs.last() {
        Some(AnnotObject::BrushStroke { points, .. }) => points.clone(),
        other => panic!("expected a brush stroke, got {other:?}"),
    };
    assert!(pts.len() >= 2, "stroke too short: {pts:?}");
    let edge = 320.0 + 60.0 / 2.0;
    for p in &pts {
        assert!((p.y - edge).abs() < 0.5, "not snapped to edge: {p:?}");
    }
    assert!(pts.last().unwrap().x > pts[0].x + 50.0, "stroke should span horizontally");
    h.snapshot("w80_ruler");
}
