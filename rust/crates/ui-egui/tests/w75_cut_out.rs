//! W75 gate: the Snagit "Cut Out" tool removes a band and joins the sides,
//! shrinking the canvas. The `U` shortcut selects it, the rail shows the cut
//! direction, and a drag on the canvas commits `edit.cutout`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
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
fn cut_out_tool_shrinks_the_canvas() {
    let mut h = harness();
    h.run_steps(2);
    let before = h.state().sess().doc().map(|d| d.size.h).unwrap();

    h.key_press(egui::Key::U);
    h.run_steps(2);
    assert_eq!(h.state().tool, Tool::CutOut);
    let _ = h.get_by_label("Horizontal");
    let _ = h.get_by_label("Vertical");

    // Vertical drag over the canvas => a horizontal band is removed.
    drag(&mut h, egui::pos2(480.0, 380.0), egui::pos2(660.0, 470.0));

    let after = h.state().sess().doc().map(|d| d.size.h).unwrap();
    assert!(
        after < before,
        "cut out must shrink height: {before} -> {after}"
    );
}
