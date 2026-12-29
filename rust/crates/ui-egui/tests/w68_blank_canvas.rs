//! W68 gate: the pristine blank canvas (startup / New canvas — a real Document,
//! not `doc() == None`) overlays the friendly empty-state guidance, and the
//! overlay disappears as soon as an annotation is drawn or an image is loaded.
//! This is the live startup state after W63 sized the blank canvas to the screen.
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

fn add_arrow(h: &mut Harness<'static, SnagCraftApp>) {
    let _ = h.state_mut().sess().dispatch(
        "edit.add",
        serde_json::json!({"object": {"kind": "Arrow", "id": 0,
            "from": {"x": 20.0, "y": 20.0}, "to": {"x": 200.0, "y": 150.0},
            "color": [255, 59, 48, 255], "width": 4.0}}),
    );
}

#[test]
fn blank_canvas_overlays_the_empty_state_guidance() {
    let mut h = harness();
    h.run_steps(3);
    assert!(
        h.state().sess().is_blank_canvas(),
        "startup doc is a blank canvas"
    );
    assert!(
        h.query_by_label("No capture yet").is_some(),
        "the blank canvas shows the friendly guidance"
    );
}

#[test]
fn drawing_an_annotation_hides_the_guidance() {
    let mut h = harness();
    h.run_steps(2);
    assert!(h.query_by_label("No capture yet").is_some());
    add_arrow(&mut h);
    h.run_steps(2);
    assert!(
        !h.state().sess().is_blank_canvas(),
        "an annotation clears the blank state"
    );
    assert!(
        h.query_by_label("No capture yet").is_none(),
        "the guidance hides once there is something on the canvas"
    );
}

#[test]
fn a_new_blank_canvas_brings_the_guidance_back() {
    let mut h = harness();
    h.run_steps(2);
    add_arrow(&mut h);
    h.run_steps(2);
    assert!(h.query_by_label("No capture yet").is_none());
    h.state_mut().create_new_canvas(400.0, 300.0, "white");
    h.run_steps(2);
    assert!(h.state().sess().is_blank_canvas());
    assert!(h.query_by_label("No capture yet").is_some());
}

#[test]
fn loading_an_image_hides_the_guidance() {
    let mut h = harness();
    h.run_steps(2);
    assert!(h.query_by_label("No capture yet").is_some());
    let surface = snagcraft_raster::filled(
        snagcraft_geom::Size::new(120, 90),
        snagcraft_color::Rgba::new(200, 60, 60, 255),
    );
    h.state_mut().sess().load_surface(surface);
    h.run_steps(2);
    assert!(
        !h.state().sess().is_blank_canvas(),
        "a loaded image clears the blank state"
    );
    assert!(h.query_by_label("No capture yet").is_none());
}
