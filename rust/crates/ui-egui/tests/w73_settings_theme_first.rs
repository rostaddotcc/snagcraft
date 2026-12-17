//! W73: the frequently used appearance setting is first in Settings, not buried
//! below the advanced groups. The controls still change and persist the theme.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use snagcraft_ui_egui::{app_ui, apply_theme, SettingsView, SnagCraftApp, Theme};

#[test]
fn theme_is_the_first_settings_section_and_still_changes() {
    let mut app = SnagCraftApp::new();
    app.push_settings(SettingsView {
        show_widget: false,
        ..SettingsView::default()
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(1100.0, 760.0))
        .with_step_dt(1.0 / 60.0)
        .with_accessibility_check(false)
        .with_context_setup(|ctx| apply_theme(ctx, Theme::Light))
        .build_ui_state(|ui, app: &mut SnagCraftApp| app_ui(ui, app), app);
    h.run_steps(2);
    h.state_mut().settings_open = true;
    h.run_steps(2);

    let theme = h.get_by_label("Theme");
    let general = h.get_by_label("General");
    assert!(
        theme.rect().bottom() <= general.rect().top(),
        "Theme must be above General: theme={:?}, general={:?}",
        theme.rect(),
        general.rect()
    );

    h.get_by_label("Dark").click();
    h.run_steps(2);
    assert_eq!(h.state().settings.theme, Theme::Dark);
    assert!(h.state_mut().take_settings_dirty());
    h.snapshot("w73_settings_theme_first");
}
