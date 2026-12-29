//! W46 gate: the Region button is a real region picker — freeze, drag a
//! rectangle on the frozen screen, and load ONLY that region as the document
//! (Tauri `runRegionCapture` parity). Before W46 it ran a full-screen capture
//! that landed the whole desktop in the canvas behind a crop tool.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use egui_kittest::Harness;
use snagcraft_ui_egui::{PickPurpose, SettingsView, SnagCraftApp, Theme, app_ui, apply_theme};

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "snagcraft-w46-{tag}-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn region_button_is_a_picker_and_enter_loads_only_the_dragged_region() {
    let dir = scratch("region");
    let mut app = SnagCraftApp::seeded();
    app.settings = SettingsView {
        show_widget: false,
        save_dir: Some(dir.to_string_lossy().to_string()),
        ..SettingsView::default()
    };
    // Seed the picker with a frozen "screen" so no portal is needed.
    let mut screen = snagcraft_raster::Surface::new(400, 300);
    for y in 0..300 {
        for x in 0..400 {
            screen.put_pixel(x, y, image::Rgba([30, 60, 90, 255]));
        }
    }
    app.seed_region_pick(PickPurpose::Region, screen);
    let mut h = Harness::builder()
        .with_size(egui::vec2(900.0, 700.0))
        .with_accessibility_check(false)
        .with_context_setup(|ctx| apply_theme(ctx, Theme::Light))
        .build_ui_state(|ui, app: &mut SnagCraftApp| app_ui(ui, app), app);
    h.run_steps(2);
    assert_eq!(
        h.state().region_pick(),
        Some(PickPurpose::Region),
        "the region picker is up, not the crop tool"
    );

    // Drag a rectangle on the frozen screen, then confirm with Enter.
    let from = egui::pos2(300.0, 250.0);
    let to = egui::pos2(600.0, 450.0);
    h.hover_at(from);
    h.run_steps(1);
    h.drag_at(from);
    h.run_steps(1);
    h.hover_at(to);
    h.run_steps(1);
    h.drop_at(to);
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);

    assert_eq!(h.state().region_pick(), None, "Enter closes the picker");
    let doc = h.state().sess().doc().cloned().expect("a document is loaded");
    let (w, hh) = (doc.size.w, doc.size.h);
    assert!(
        w > 0 && hh > 0 && w < 400 && hh < 300,
        "only the dragged region is loaded, got {w}x{hh}"
    );
    assert!(
        h.state().status.contains("Captured region"),
        "status reports the region: {}",
        h.state().status
    );
}
