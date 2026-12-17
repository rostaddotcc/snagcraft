//! W50 gate: the compact (folded) floating widget shows an expander chevron and
//! the two actions everyone reaches for — Screenshot and Record — and unfolds
//! into the expanded pill on click.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use egui_kittest::Harness;
use snagcraft_ui_egui::{
    SettingsView, SnagCraftApp, Theme, WIDGET_FOLDED_SIZE, apply_theme, widget_ui,
};

fn harness() -> Harness<'static, SnagCraftApp> {
    let mut app = SnagCraftApp::seeded();
    app.settings = SettingsView {
        show_widget: true,
        ..SettingsView::default()
    };
    app.widget_expanded = false;
    let (w, h) = WIDGET_FOLDED_SIZE;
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
fn compact_tab_has_a_chevron_and_the_two_action_buttons() {
    let mut h = harness();
    h.run_steps(3);
    assert_eq!(h.state().widget_expanded, false);
    // W62: horizontal compact pill (same orientation as the expanded bar).
    assert_eq!(WIDGET_FOLDED_SIZE, (116.0, 58.0));
    h.snapshot("w50_widget_compact");
}

#[test]
fn the_chevron_unfolds_the_tab() {
    let mut h = harness();
    h.run_steps(2);
    // W62: chevron is the leftmost cell of the horizontal row. pill = shrink(4),
    // row total = 22 + 6 + 34 + 6 + 34 = 104, centered in the 108-wide pill:
    // chevron center x = 4 + 2 + 11 = 17, y = 29.
    let center = egui::pos2(17.0, 29.0);
    h.event(egui::Event::PointerMoved(center));
    h.run_steps(1);
    h.event(egui::Event::PointerButton {
        pos: center,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(1);
    h.event(egui::Event::PointerButton {
        pos: center,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);
    assert!(h.state().widget_expanded, "the chevron unfolds the tab");
}
