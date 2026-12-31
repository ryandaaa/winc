//! Drawing of the optional unified title bar (Linux): window buttons, breadcrumb, theme toggle.

use std::f32::consts::PI;

use super::*;
use crate::app::WindowControl;
use crate::layout::{TITLE_ROW, lights, lights_area, theme_button};

/// The colours of the close, minimize and maximize buttons.
const LIGHT_COLORS: [u32; 3] = [0xff5f57, 0xfebc2e, 0x28c840];

/// Draws the unified title bar row when it is on.
pub(in crate::view) fn draw_unified_title_bar(app: &App, frame: &mut Frame<'_>) {
    if !app.unified_title_bar() {
        return;
    }
    let p = &*app.palette;
    let row = Rect::new(0.0, 0.0, app.layout.window.w, TITLE_ROW);
    let (mx, my) = app.pointer_at();
    draw_lights(app, frame, row, lights_area().contains(mx, my));
    draw_crumb(app, frame, row);

    let toggle = theme_button(row.w);
    let open = app.overlays.menu_button == Some(MenuButton::Appearance);
    let hovered = toggle.contains(mx, my);
    draw_button(frame, p, toggle, row, hovered, open);
    let color = if hovered || open {
        p.text
    } else {
        p.text_muted
    };
    if p.dark {
        moon(frame, center(toggle), color, row);
    } else {
        sun(frame, center(toggle), color, row);
    }
}

/// Draws the three window buttons: grey while the window is in the background, coloured when it
/// has focus or the pointer is over them; the pointer also shows × − + on them.
fn draw_lights(app: &App, frame: &mut Frame<'_>, row: Rect, hovered: bool) {
    let p = &*app.palette;
    let lit = hovered || app.window.focused;
    let grey = if p.dark {
        Color::hex(0x4a4d55)
    } else {
        Color::hex(0xc8cad0)
    };
    let glyph = Color::hex(0x000000).alpha(0.55);
    let maximized = app.window_maximized();
    for ((rect, control), rgb) in lights()
        .into_iter()
        .zip(crate::app::LIGHT_CONTROLS)
        .zip(LIGHT_COLORS)
    {
        let color = if lit { Color::hex(rgb) } else { grey };
        frame.rect_clipped(rect, rect.w / 2.0, color, row);
        if !hovered {
            continue;
        }
        let at = center(rect);
        match control {
            WindowControl::Close => icons::close(frame, at, 6.0, glyph, rect),
            WindowControl::Minimize => icons::minimize(frame, at, 6.0, glyph, rect),
            WindowControl::Maximize if maximized => icons::minimize(frame, at, 6.0, glyph, rect),
            WindowControl::Maximize => icons::plus(frame, at, 7.0, glyph, rect),
        }
    }
}

/// Draws `folder › file` centred in the row, with " [unsaved]" after the file name when the tab
/// has unsaved changes.
fn draw_crumb(app: &App, frame: &mut Frame<'_>, row: Rect) {
    let Some((folder, file, dirty)) = app.title_crumb() else {
        return;
    };
    let p = &*app.palette;
    let font = Font::ui(app.fonts.ui);
    let sep = "  ›  ";
    let tag = format!(" {}", t!("workspace-crumb-unsaved"));
    let folder_w = folder
        .as_ref()
        .map_or(0.0, |f| frame.measure(font, f) + frame.measure(font, sep));
    let file_w = frame.measure(font, &file);
    let tag_w = if dirty {
        frame.measure(font, &tag)
    } else {
        0.0
    };
    // Keep clear of the window buttons on the left and the theme toggle on the right.
    let left = lights_area().right() + 8.0;
    let right = theme_button(row.w).x - 8.0;
    let total = folder_w + file_w + tag_w;
    let x = ((row.w - total) / 2.0).max(left).round();
    let clip = Rect::new(left, row.y, (right - left).max(0.0), row.h);
    let mut x = x;
    if let Some(folder) = &folder {
        x = ui_text(frame, app, x, row, folder, p.text_muted, clip);
        x = ui_text(frame, app, x, row, sep, p.text_muted, clip);
    }
    x = ui_text(frame, app, x, row, &file, p.text, clip);
    if dirty {
        ui_text(frame, app, x, row, &tag, p.text_muted, clip);
    }
}

/// A sun: a disc with eight rays.
fn sun(frame: &mut Frame<'_>, (cx, cy): (f32, f32), color: Color, clip: Rect) {
    frame.rect_clipped(Rect::new(cx - 3.5, cy - 3.5, 7.0, 7.0), 3.5, color, clip);
    let rays: Vec<Stroke> = (0..8)
        .map(|i| {
            let a = i as f32 * PI / 4.0;
            let (s, c) = a.sin_cos();
            Stroke::Line(cx + c * 5.5, cy + s * 5.5, cx + c * 7.0, cy + s * 7.0)
        })
        .collect();
    frame.stroke(&rays, 1.4, color, clip);
}

/// A crescent moon: a disc with a smaller disc cut away towards the upper right.
fn moon(frame: &mut Frame<'_>, (cx, cy): (f32, f32), color: Color, clip: Rect) {
    let (r, ri) = (6.0_f32, 5.0_f32);
    let (dx, dy) = (3.2_f32, -3.2_f32);
    let away = (-dy).atan2(-dx);
    let inside_inner = |x: f32, y: f32| (x - cx - dx).powi(2) + (y - cy - dy).powi(2) < ri * ri;
    let inside_outer = |x: f32, y: f32| (x - cx).powi(2) + (y - cy).powi(2) <= r * r;
    let n = 64;
    let mut points = Vec::new();
    for i in 0..=n {
        let a = away - PI + 2.0 * PI * i as f32 / n as f32;
        let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
        if !inside_inner(x, y) {
            points.push((x, y));
        }
    }
    let toward = dy.atan2(dx) + PI;
    for i in (0..=n).rev() {
        let a = toward - PI + 2.0 * PI * i as f32 / n as f32;
        let (x, y) = (cx + dx + ri * a.cos(), cy + dy + ri * a.sin());
        if inside_outer(x, y) {
            points.push((x, y));
        }
    }
    frame.polygon(&points, color, clip);
}
