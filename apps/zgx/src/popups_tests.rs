//! A modal opening closes what floats over the page first (zgx #1419): the
//! composer's Work in panel left open under ⌘K stayed up, drawn over the
//! palette's device list (it had reached past the window's edge, so zgx
//! showed it in a popup window of its own, over everything). Mounted
//! headless on the shell's fixture.

use zgx::scene::NodeId;
use zgx_script::{ScriptHost, testing::TestApp};

fn mount() -> TestApp {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/shell_fixture.luau");
    let app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
    app.ui.scene.borrow_mut().resize(1240., 820.);
    app.frames(30);
    assert_eq!(app.error(), None, "the shell failed");
    app
}

/// Whether `target` is there and shows: its line in the tree (`line`
/// names it there) not marked hidden.
fn showing(app: &mut TestApp, target: &str, line: &str) -> bool {
    app.find(target).is_some() && app.tree().lines().any(|l| l.contains(line) && !l.contains(" hidden"))
}

/// The overlay (a modal's, a popover's panel) `node` shows in, if any.
fn overlay_of(app: &TestApp, node: NodeId) -> Option<NodeId> {
    let overlays: Vec<NodeId> = app.ui.portals().into_iter().map(|(_, overlay)| overlay).collect();
    let scene = app.ui.scene.borrow();
    let mut at = Some(node);
    while let Some(id) = at {
        if overlays.contains(&id) {
            return Some(id);
        }
        at = scene.parent(id);
    }
    None
}

// (Its Device row: a submenu's row, f5c307863.)
const WORK_IN: &str = "role:menuitem \"Device\"";
const WORK_IN_LINE: &str = "menuitem \"Device\"";

#[test]
fn a_modal_opening_closes_the_popups_and_draws_over_them() {
    let mut app = mount();
    assert!(app.host.run_command("shell.new_chat"));
    app.frames(30);
    // A new chat's Work in panel, open.
    app.click("role:button \"Branch\"");
    app.frames(30);
    assert!(showing(&mut app, WORK_IN, WORK_IN_LINE), "the Work in panel opened\n{}", app.tree());
    let row = app.find(WORK_IN).unwrap();
    let r = app.ui.scene.borrow().transformed_bounds(row);
    let (x, y) = (r.x + r.width / 2., r.y + r.height / 2.);

    // ⌘K: the palette opens, and the panel has closed first.
    assert!(app.host.run_command("shell.palette"));
    app.frames(30);
    assert!(showing(&mut app, "#palette-search", "#palette-search"), "the palette opened");
    assert!(!showing(&mut app, WORK_IN, WORK_IN_LINE), "the Work in panel closed as the palette opened");
    // And where the panel was, the palette (its card or its scrim) is what
    // the pointer meets: nothing floats over it.
    let palette = app.find("#palette-search").unwrap();
    let palette = overlay_of(&app, palette).expect("the palette's overlay");
    let hit = app.ui.scene.borrow().hit_test(x, y).expect("something there");
    assert_eq!(overlay_of(&app, hit), Some(palette), "the palette is on top at ({x}, {y})");
    assert_eq!(app.error(), None);
}

#[test]
fn popup_clip_leaves_single_screen_bounds_untouched() {
    let bounds = zgx::scene::Rect::new(58., 200., 400., 433.);
    let clip = zgx::scene::Rect::new(0., 0., 1920., 1080.);
    assert_eq!(zgx_desktop::clip_popup_bounds(bounds, clip, 1.0), bounds);
    assert_eq!(zgx_desktop::clip_popup_bounds(bounds, clip, 2.0), bounds);
}

#[test]
fn popup_clip_trims_bottom_shadow_overflow_at_mixed_dpi_display_edge() {
    // 1x primary display (y in [-520, 560] in scene coords) above a 2x built-in
    // display: a bottom-edge context menu's 104pt drop-shadow extends to y=662
    // past the display edge at y=560. Clipping must trim only the overflowing
    // shadow while preserving the menu's x, y, and width.
    let bounds = zgx::scene::Rect::new(58., 229., 400., 433.);
    let clip = zgx::scene::Rect::new(0., -520., 1920., 1080.);
    let clipped = zgx_desktop::clip_popup_bounds(bounds, clip, 1.0);
    assert_eq!(clipped, zgx::scene::Rect::new(58., 229., 400., 331.));
    assert!(clipped.y + clipped.height <= clip.y + clip.height);
}

#[test]
fn popup_clip_trims_popover_top_shadow_below_menu_bar() {
    // Normal-level popover near the top of a display with a 30pt menu bar.
    let bounds = zgx::scene::Rect::new(100., -40., 360., 300.);
    let clip = zgx::scene::Rect::new(0., 0., 1920., 1050.);
    let clipped = zgx_desktop::clip_popup_bounds(bounds, clip, 1.0);
    assert_eq!(clipped, zgx::scene::Rect::new(100., 0., 360., 260.));
    assert!(clipped.y >= clip.y);
}

#[test]
fn popup_clip_survives_outward_device_pixel_rounding_at_fractional_zoom() {
    // Mirrors `GpuRenderer::set_plane_rect`'s outward pixel rounding:
    // left = floor(x * scale), top = floor(y * scale),
    // right = ceil((x + w) * scale), bottom = ceil((y + h) * scale).
    for scale in [0.9_f32, 1.1, 1.25, 1.3333, 1.5, 1.75, 2.2, 2.5] {
        let clip = zgx::scene::Rect::new(-17.3, -41.7, 1920. / scale, 1080. / scale);
        let bounds = zgx::scene::Rect::new(
            clip.x - 45.2,
            clip.y + clip.height - 150.4,
            400.3,
            260.8,
        );
        let clipped = zgx_desktop::clip_popup_bounds(bounds, clip, scale);
        let plane_left = (clipped.x * scale).floor() / scale;
        let plane_top = (clipped.y * scale).floor() / scale;
        let plane_right = ((clipped.x + clipped.width) * scale).ceil() / scale;
        let plane_bottom = ((clipped.y + clipped.height) * scale).ceil() / scale;
        assert!(plane_left >= clip.x - 1e-4, "scale={scale}: left {plane_left} < {}", clip.x);
        assert!(plane_top >= clip.y - 1e-4, "scale={scale}: top {plane_top} < {}", clip.y);
        assert!(
            plane_right <= clip.x + clip.width + 1e-4,
            "scale={scale}: right {plane_right} > {}",
            clip.x + clip.width
        );
        assert!(
            plane_bottom <= clip.y + clip.height + 1e-4,
            "scale={scale}: bottom {plane_bottom} > {}",
            clip.y + clip.height
        );
    }
}

#[test]
fn popup_clip_falls_back_when_disjoint_or_invalid() {
    let bounds = zgx::scene::Rect::new(50., 50., 200., 100.);
    let disjoint = zgx::scene::Rect::new(500., 500., 300., 300.);
    assert_eq!(zgx_desktop::clip_popup_bounds(bounds, disjoint, 1.0), bounds);
    assert_eq!(zgx_desktop::clip_popup_bounds(bounds, zgx::scene::Rect::new(0., 0., 0., 100.), 1.0), bounds);
    assert_eq!(zgx_desktop::clip_popup_bounds(bounds, zgx::scene::Rect::new(0., 0., 100., 100.), 0.0), bounds);
    assert_eq!(zgx_desktop::clip_popup_bounds(bounds, zgx::scene::Rect::new(0., 0., 100., 100.), f32::NAN), bounds);
}

