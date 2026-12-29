//! W72 gate: a one-click light/dark toggle in the toolbar switches the theme and
//! persists it (the Theme radio in Settings still works too). The toggle's label
//! flips to reflect the action it will perform next.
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
fn toolbar_toggle_switches_to_dark_and_back() {
    let mut h = harness();
    h.run_steps(3);
    assert_eq!(h.state().settings.theme, Theme::Light, "starts light");

    // One click -> dark, persisted.
    h.get_by_label("Switch to dark mode").click();
    h.run_steps(2);
    assert_eq!(
        h.state().settings.theme,
        Theme::Dark,
        "toggle switches to dark"
    );
    assert!(h.state_mut().take_settings_dirty(), "theme change is persisted");

    // The label flips; clicking again returns to light.
    h.get_by_label("Switch to light mode").click();
    h.run_steps(2);
    assert_eq!(h.state().settings.theme, Theme::Light, "toggle switches back to light");
}
