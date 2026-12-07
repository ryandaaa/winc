//! Geometry of the optional unified title bar row (Linux, `ui.unifiedTitleBar`).
//!
//! When the row is on, every card moves down by [`title_row`]; the row itself holds the window
//! buttons on the left, the breadcrumb in the middle and the theme toggle on the right.

use std::sync::atomic::{AtomicU32, Ordering};

use cpui_render::Rect;

use crate::theme::TOP_BAR_END;

/// Height of the unified title bar row (logical pixels).
pub const TITLE_ROW: f32 = 38.0;
/// Diameter of one window button ("traffic light").
pub const LIGHT: f32 = 12.0;
/// Space between two window buttons.
pub const LIGHT_GAP: f32 = 8.0;
/// Distance from the window's left edge to the first window button.
pub const LIGHTS_LEFT: f32 = 14.0;
/// Size of the theme toggle button.
pub const THEME_BUTTON: f32 = 26.0;

/// Current height of the title row, stored as `f32` bits; 0 while the row is off.
static ROW: AtomicU32 = AtomicU32::new(0);

/// Height of the unified title bar row now (0 while it is off).
pub fn title_row() -> f32 {
    f32::from_bits(ROW.load(Ordering::Relaxed))
}

/// Turns the row on or off; returns whether it changed.
pub fn set_title_row(on: bool) -> bool {
    let h: f32 = if on { TITLE_ROW } else { 0.0 };
    ROW.swap(h.to_bits(), Ordering::Relaxed) != h.to_bits()
}

/// The lower edge of the top bar (tab row), below the title row when it is on.
pub fn top_bar_end() -> f32 {
    TOP_BAR_END + title_row()
}

/// The three window buttons (close, minimize, maximize), left to right.
pub fn lights() -> [Rect; 3] {
    let y = (TITLE_ROW - LIGHT) / 2.0;
    std::array::from_fn(|i| {
        Rect::new(
            LIGHTS_LEFT + i as f32 * (LIGHT + LIGHT_GAP),
            y,
            LIGHT,
            LIGHT,
        )
    })
}

/// The area around the window buttons that shows their glyphs on hover.
pub fn lights_area() -> Rect {
    let l = lights();
    Rect::new(l[0].x - 4.0, 0.0, l[2].right() - l[0].x + 8.0, TITLE_ROW)
}

/// The theme toggle at the right end of a window `width` wide.
pub fn theme_button(width: f32) -> Rect {
    let y = (TITLE_ROW - THEME_BUTTON) / 2.0;
    Rect::new(width - 10.0 - THEME_BUTTON, y, THEME_BUTTON, THEME_BUTTON)
}
