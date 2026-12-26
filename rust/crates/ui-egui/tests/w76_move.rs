//! W76 gate: the Snagit "Move" tool is two-phase — drag out a region, then drag
//! it to re-place that part of the image. The second drag commits
//! `edit.moveregion` (undo-able) and clears the lifted selection.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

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
fn move_tool_two_phase_commits_and_clears() {
    let mut h = harness();
    h.run_steps(2);
    h.key_press(egui::Key::W);
    h.run_steps(2);
    assert_eq!(h.state().tool, Tool::Move);

    // Phase 1: lift a region.
    drag(&mut h, egui::pos2(480.0, 380.0), egui::pos2(660.0, 470.0));
    assert!(h.state().move_sel.is_some(), "region should be lifted");
    assert!(!h.state().sess().can_undo(), "no commit yet");

    // Phase 2: drag it to a new spot.
    drag(&mut h, egui::pos2(520.0, 400.0), egui::pos2(600.0, 440.0));
    assert!(h.state().move_sel.is_none(), "selection cleared after move");
    assert!(h.state().sess().can_undo(), "move must be undo-able");
}
