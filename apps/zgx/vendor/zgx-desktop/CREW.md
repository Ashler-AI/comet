# zgx-desktop, Crew's copy

zgx's `crates/zgx-desktop` at the commit `apps/zgx/Cargo.toml` pins
(`7a8d5a4298c6`), patched in through that manifest's
`[patch."https://github.com/zeronsh/zgx"]`. Its `Cargo.toml` writes out the
fields it took from zgx's workspace and takes sibling `zgx*` crates from the
same commit by git, as the rest of zgx comes (examples and integration tests
omitted to keep the vendored copy small).

Two changes on macOS, fixing mispositioned context menus, hover submenus,
tooltips, and popovers on multi-display (especially mixed-DPI) setups:

1. `src/popup_window.rs` (`clip_popup_bounds`, `screen_for`, `screen_to_scene`,
   `Panel::place`, `PopupHost::update`):
   - Resolve the popup's target screen from its visible layout panel
     (`panel_of(scene, root)` -> `scene.bounds(...)`) rather than its
     shadow-expanded ink bounds, and update backing scale for non-preview
     popups when they move across displays.
   - Clip non-preview popup shadow padding strictly to the target screen's
     frame (and below the menu bar's bottom edge for `PopupRole::Popover`,
     which sits at `parent.level()`), snapping the clip edges inward to whole
     device pixels so `GpuRenderer::set_plane_rect`'s outward pixel rounding
     cannot expand the `NSPanel` back across the boundary. Without this,
     transparent shadow padding spilling from a 1x display into an adjacent
     2x display flips `NSWindow.screen` (4x backing-pixel density per pt²),
     causing WindowServer to asynchronously revert a pooled `NSPanel` to its
     previous position or offset it by the adjacent screen's origin — leaving
     the menu visually displaced while hover submenus open at the real layout
     position and cannot be reached.
   - Compare the live `NSWindow` screen frame (within epsilon) in
     `Panel::place` and `PopupHost::update` so open popups stay aligned when
     the parent window moves, and redraw if the renderer is reallocated or the
     plane origin shifts.

2. `src/application.rs`:
   - `apply_zoom`: refresh `self.context.ui.set_popup_screens(...)` after zoom
     changes so popup clamping uses the current zoomed screen rects.
   - `WindowEvent::Moved`: request a redraw when popups are showing so open
     popups re-place and re-clip against the updated window position.

When the pin moves: copy the new `crates/zgx-desktop` (`src/`, `assets/`,
`build.rs`, `Cargo.toml`) over this folder, write its workspace fields out
again, keep the changes above (or drop this vendored copy once upstream
carries them), and set the sibling git revs to the new pin.
