//! The optional unified title bar on Linux (`ui.unifiedTitleBar`): a row above the cards with
//! macOS-style window buttons on the left, a `folder › file` breadcrumb in the middle and a theme
//! toggle on the right. The row's geometry lives in [`crate::layout::title_row`]; drawing is in
//! `view/workspace/unified_title.rs`.

use winc_config::ThemeChoice;
use winit::event::MouseButton;

use super::*;
use crate::app::input::context_menu::{MenuButton, MenuTarget, menu_below};
use crate::layout::{TITLE_ROW, lights, lights_area, theme_button};

/// The window buttons of the unified title bar, in drawing order.
pub(crate) const LIGHT_CONTROLS: [WindowControl; 3] = [
    WindowControl::Close,
    WindowControl::Minimize,
    WindowControl::Maximize,
];

impl App {
    /// Whether the unified title bar row is shown: Linux only, while the app draws its own title
    /// bar, the setting is on and the window is not full screen.
    pub(crate) fn unified_title_bar(&self) -> bool {
        cfg!(target_os = "linux")
            && self.window.controls
            && !self.window.fullscreen
            && self.config.ui_unified_title_bar == Some(true)
    }

    /// Updates the shared row height before a relayout.
    pub(in crate::app) fn sync_unified_title_row(&self) {
        crate::layout::set_title_row(self.unified_title_bar());
    }

    /// The breadcrumb of the active tab: its folder name (if any), file name and whether it has
    /// unsaved changes.
    pub(crate) fn title_crumb(&self) -> Option<(Option<String>, String, bool)> {
        let doc = self.editor.active()?;
        let folder = doc
            .path
            .as_deref()
            .and_then(|p| p.parent())
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        Some((folder, doc.name().into_owned(), doc.is_dirty()))
    }

    /// The window button under `(x, y)` in the unified title bar.
    pub(crate) fn title_light_at(&self, x: f32, y: f32) -> Option<WindowControl> {
        if !self.unified_title_bar() {
            return None;
        }
        let spot = |r: Rect| Rect::new(r.x - 3.0, r.y - 3.0, r.w + 6.0, r.h + 6.0);
        lights()
            .into_iter()
            .zip(LIGHT_CONTROLS)
            .find(|(r, _)| spot(*r).contains(x, y))
            .map(|(_, c)| c)
    }

    /// The pointer position (logical pixels), for drawing hover states.
    pub(crate) fn pointer_at(&self) -> (f32, f32) {
        self.pointer.mouse
    }

    /// Whether `(x, y)` is on the theme toggle of the unified title bar.
    pub(crate) fn over_theme_button(&self, x: f32, y: f32) -> bool {
        self.unified_title_bar() && theme_button(self.layout.window.w).contains(x, y)
    }

    /// Handles a press in the unified title bar row; returns whether it was used. Presses on
    /// empty parts of the row fall through to the usual title bar handling (drag, double click).
    pub(in crate::app) fn unified_mouse_down(&mut self, button: MouseButton) -> bool {
        let (x, y) = self.pointer.mouse;
        if !self.unified_title_bar() || y >= TITLE_ROW {
            return false;
        }
        if let Some(control) = self.title_light_at(x, y) {
            if button == MouseButton::Left {
                self.press_window_control(control);
            }
            return true;
        }
        if self.over_theme_button(x, y) {
            match button {
                MouseButton::Left => {
                    let next = if self.palette.dark {
                        ThemeChoice::Light
                    } else {
                        ThemeChoice::Dark
                    };
                    self.set_theme_choice(next);
                }
                MouseButton::Right => {
                    let at = menu_below(theme_button(self.layout.window.w));
                    self.open_button_menu(MenuButton::Appearance, MenuTarget::Appearance, at);
                }
                _ => {}
            }
            return true;
        }
        false
    }

    /// Redraws when the pointer enters or leaves the window buttons or the theme toggle.
    pub(in crate::app) fn unified_mouse_move(&mut self, from: (f32, f32), to: (f32, f32)) {
        if !self.unified_title_bar() {
            return;
        }
        let toggle = theme_button(self.layout.window.w);
        let area = lights_area();
        let changed = |r: Rect| r.contains(from.0, from.1) != r.contains(to.0, to.1);
        if changed(area) || changed(toggle) {
            self.request_redraw();
        }
    }
}
