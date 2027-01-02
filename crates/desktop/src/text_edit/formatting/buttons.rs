//! Кнопки выравнивания, размера рамки и дополнительных настроек текста в правой панели.
use super::{Action, Change, Values};
use eframe::egui::{self, Align2, FontId, Stroke, Ui, vec2};
use etch_core::text::{Align, Decoration, Direction, Growth, VerticalAlign};

#[derive(Clone, Copy)]
enum Symbol {
    Horizontal(Align),
    Vertical(VerticalAlign),
    Growth(Growth),
    Decoration(Decoration),
    Direction(Direction),
    More,
}

impl Symbol {
    /// Рисует значки в координатах кнопки независимо от масштаба холста.
    fn show(self, ui: &mut Ui, name: &str, selected: bool, side: f32) -> bool {
        let button = ui
            .add_sized([side, side], egui::Button::selectable(selected, ""))
            .on_hover_text(name);
        button.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, name)
        });
        let color = if selected {
            ui.visuals().selection.stroke.color
        } else {
            ui.visuals().text_color()
        };
        let stroke = Stroke::new(1.2, color);
        let center = button.rect.center();
        let line = |x1, y1, x2, y2| {
            ui.painter()
                .line_segment([center + vec2(x1, y1), center + vec2(x2, y2)], stroke);
        };
        let letter = |text: &str| {
            ui.painter().text(
                center,
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(12.),
                color,
            );
        };
        match self {
            Self::Horizontal(Align::Justify) => {
                for y in [-5., -1.5, 2., 5.5] {
                    line(-7., y, 7., y);
                }
            }
            Self::Horizontal(align) => {
                let offset = match align {
                    Align::Left => -3.,
                    Align::Center | Align::Justify => 0.,
                    Align::Right => 3.,
                };
                line(-6., -5., 6., -5.);
                line(offset - 3., -1.5, offset + 3., -1.5);
                line(-6., 2., 6., 2.);
                line(offset - 3., 5.5, offset + 3., 5.5);
            }
            Self::Vertical(align) => {
                let (y, step) = match align {
                    VerticalAlign::Top => (-6., 1.),
                    VerticalAlign::Center => (0., 1.),
                    VerticalAlign::Bottom => (6., -1.),
                };
                line(-7., y, 7., y);
                line(-5., 3_f32.mul_add(step, y), 5., 3_f32.mul_add(step, y));
                if align == VerticalAlign::Center {
                    line(-5., -3., 5., -3.);
                } else {
                    line(-3., 6_f32.mul_add(step, y), 3., 6_f32.mul_add(step, y));
                }
            }
            Self::Growth(Growth::Fixed) => {
                letter("A");
                ui.painter().rect_stroke(
                    egui::Rect::from_center_size(center, vec2(15., 15.)),
                    2,
                    stroke,
                    egui::StrokeKind::Inside,
                );
            }
            Self::Growth(Growth::AutoWidth) => {
                letter("A");
                line(-7., 6., 7., 6.);
                line(-7., 4., -7., 8.);
                line(7., 4., 7., 8.);
            }
            Self::Growth(Growth::AutoHeight) => {
                line(-6., -7., -6., 7.);
                line(-8., -7., -4., -7.);
                line(-8., 7., -4., 7.);
                line(-3., -4., 7., -4.);
                line(-3., 0., 4., 0.);
                line(-3., 4., 7., 4.);
            }
            Self::Decoration(Decoration::Underline) => {
                letter("U");
                line(-5., 6., 5., 6.);
            }
            Self::Decoration(_) => {
                letter("S");
                line(-6., 0., 6., 0.);
            }
            Self::Direction(direction) => letter(if direction == Direction::Ltr {
                "›¶"
            } else {
                "‹¶"
            }),
            Self::More => {
                for y in [-4., 0., 4.] {
                    ui.painter().circle_filled(center + vec2(0., y), 1., color);
                }
            }
        }
        button.clicked()
    }
}

/// Дополнительная строка раскрывается в том же разделе, не перекрывая документ.
fn more(ui: &mut Ui, current: &Values<'_>, side: f32) -> Option<Action> {
    let mut action = None;
    for (value, label) in [
        (VerticalAlign::Top, "Вверху"),
        (VerticalAlign::Center, "Посередине"),
        (VerticalAlign::Bottom, "Внизу"),
    ] {
        if Symbol::Vertical(value).show(ui, label, current.vertical == value, side)
            && current.vertical != value
        {
            action = Some(Action::Vertical(value));
        }
    }
    for (value, label) in [
        (Decoration::Underline, "Подчёркнутый"),
        (Decoration::Strikethrough, "Зачёркнутый"),
    ] {
        let selected = current.style.decoration == value;
        if Symbol::Decoration(value).show(ui, label, selected, side) {
            action = Some(Action::Inline(Change::Decoration(if selected {
                Decoration::None
            } else {
                value
            })));
        }
    }
    for (value, label) in [
        (Direction::Ltr, "Слева направо"),
        (Direction::Rtl, "Справа налево"),
    ] {
        let selected = current.direction == Some(value);
        if Symbol::Direction(value).show(ui, label, selected, side) {
            action = Some(Action::Direction(if selected {
                Direction::Auto
            } else {
                value
            }));
        }
    }
    action
}

/// Размер рамки и горизонтальное выравнивание всегда доступны, как в меню текста Penpot.
pub(super) fn rows(ui: &mut Ui, current: &Values<'_>) -> Option<Action> {
    let side = ((ui
        .spacing()
        .item_spacing
        .x
        .mul_add(-7., ui.available_width()))
        / 8.)
        .min(33.);
    let id = ui.make_persistent_id("text-more");
    let mut expanded = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or_default();
    let mut action = None;
    ui.horizontal(|ui| {
        for (value, label) in [
            (Align::Left, "Слева"),
            (Align::Center, "По центру"),
            (Align::Right, "Справа"),
            (Align::Justify, "По ширине"),
        ] {
            let selected = current.align == Some(value);
            if Symbol::Horizontal(value).show(ui, label, selected, side) && !selected {
                action = Some(Action::Align(value));
            }
        }
        for (value, label) in [
            (Growth::Fixed, "Фикс."),
            (Growth::AutoWidth, "Автоширина"),
            (Growth::AutoHeight, "Автовысота"),
        ] {
            if Symbol::Growth(value).show(ui, label, current.growth == value, side)
                && current.growth != value
            {
                action = Some(Action::Growth(value));
            }
        }
        if Symbol::More.show(ui, "Дополнительные параметры текста", expanded, side)
        {
            expanded = !expanded;
            ui.data_mut(|d| d.insert_temp(id, expanded));
        }
    });
    if expanded {
        action = ui.horizontal(|ui| more(ui, current, side)).inner.or(action);
    }
    action
}
