use super::Player;
use crate::{section, style::slot};
use eframe::egui::{Key, Rect, Ui, Vec2};
use etch_core::scene::Camera;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Scale {
    #[default]
    Actual,
    Fit,
    Fill,
    Width,
    Height,
    Manual(f32),
}

impl Scale {
    pub(super) fn factor(self, viewport: Vec2, board: Vec2) -> f32 {
        let width = viewport.x / board.x;
        let height = viewport.y / board.y;
        match self {
            Self::Actual => 1.,
            Self::Fit => width.min(height),
            Self::Fill => width.max(height),
            Self::Width => width,
            Self::Height => height,
            Self::Manual(value) => value,
        }
        .clamp(0.001, 200.)
    }

    fn step(current: f32, increase: bool) -> Self {
        let next = if increase {
            current * Camera::STEP
        } else {
            current / Camera::STEP
        };
        Self::Manual(next.clamp(Camera::MIN_ZOOM, Camera::MAX_ZOOM))
    }

    fn shortcut(self, ui: &Ui, current: f32) -> Self {
        ui.input(|input| {
            let mods = input.modifiers;
            if !input.focused || mods.alt || mods.command || mods.ctrl {
                return self;
            }
            if input.key_pressed(Key::Plus) || input.key_pressed(Key::Equals) {
                Self::step(current, true)
            } else if input.key_pressed(Key::Minus) {
                Self::step(current, false)
            } else if mods.shift && input.key_pressed(Key::Num0) {
                Self::Actual
            } else if !mods.shift && input.key_pressed(Key::F) {
                if self == Self::Fit {
                    Self::Fill
                } else {
                    Self::Fit
                }
            } else {
                self
            }
        })
    }
}

impl Player {
    pub(super) fn zoom_menu(&mut self, ui: &mut Ui, viewport: Rect, board: Vec2, menu_open: bool) {
        let current = self.scale.factor(viewport.size(), board);
        let mut next = if menu_open {
            self.scale
        } else {
            self.scale.shortcut(ui, current)
        };
        let mut menu = section(
            ui,
            slot(
                ui.max_rect(),
                144. + super::flow_width(ui.max_rect()),
                10.,
                112.,
                32.,
            ),
            "viewer-zoom",
        );
        menu.spacing_mut().interact_size.y = 32.;
        menu.menu_button(format!("{:.0}%", current * 100.), |ui| {
            for (label, scale) in [
                ("Увеличить   +", Scale::step(current, true)),
                ("Уменьшить   −", Scale::step(current, false)),
                ("100%   Shift+0", Scale::Actual),
                ("Вписать   F", Scale::Fit),
                ("Заполнить   F", Scale::Fill),
                ("По ширине", Scale::Width),
                ("По высоте", Scale::Height),
            ] {
                if ui.selectable_value(&mut next, scale, label).clicked() {
                    ui.close();
                }
            }
            ui.separator();
            ui.weak("Интерактивные области");
            for (label, mode) in [
                ("При щелчке", super::Highlights::OnClick),
                ("Всегда", super::Highlights::Always),
                ("Никогда", super::Highlights::Never),
            ] {
                if ui
                    .selectable_value(&mut self.highlights, mode, label)
                    .clicked()
                {
                    self.flash_until = 0.;
                    ui.close();
                }
            }
        });
        if next != self.scale {
            self.scale = next;
            self.horizontal = 0.;
            if let Some(state) = &mut self.inspection {
                state.horizontal = 0.;
            }
            for overlay in &mut self.overlays {
                overlay.horizontal = 0.;
            }
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;

    #[test]
    fn fit_and_fill_switch_axes_when_the_window_changes_shape() {
        let board = vec2(400., 200.);
        let wide = vec2(1200., 300.);
        let tall = vec2(200., 600.);
        for (area, width, height) in [(wide, 3.0_f32, 1.5_f32), (tall, 0.5, 3.)] {
            for (mode, expected) in [
                (Scale::Width, width),
                (Scale::Height, height),
                (Scale::Fit, width.min(height)),
                (Scale::Fill, width.max(height)),
                (Scale::Actual, 1.),
            ] {
                assert!((mode.factor(area, board) - expected).abs() < 0.001);
            }
        }
    }

    #[test]
    fn manual_zoom_is_reversible_and_bounded() {
        let area = vec2(100., 100.);
        for (initial, increase, expected) in [
            (1., true, 1.3),
            (1.3, false, 1.),
            (190., true, 200.),
            (0.01, false, 0.01),
        ] {
            let mode = Scale::step(initial, increase);
            assert!((mode.factor(area, area) - expected).abs() < 0.001);
        }
    }
}
