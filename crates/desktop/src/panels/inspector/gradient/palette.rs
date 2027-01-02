//! Палитра заливки фигуры и перестановка красок за захват слева от миниатюры.
use super::{Action, Editor, Fill, Gradient, Icon, PaintFields, Ui, decimal, egui};
use crate::style::{self, Palette};
use eframe::egui::{Color32, Id, Rect, Response, Role, Sense, WidgetInfo, vec2};
use etch_core::document::Layer;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Solid,
    Gradient,
    Image,
}

impl Mode {
    /// Непрозрачность не влияет на тип заливки.
    const fn of(fill: &Fill) -> Self {
        if fill.image.is_some() {
            Self::Image
        } else if fill.gradient.is_none() {
            Self::Solid
        } else {
            Self::Gradient
        }
    }

    /// Названия пунктов русской палитры Penpot.
    const fn label(self) -> &'static str {
        match self {
            Self::Solid => "Сплошной",
            Self::Gradient => "Градиент",
            Self::Image => "Изображение",
        }
    }
}

#[derive(Clone, Copy)]
struct Grip {
    owner: Id,
    index: usize,
}

/// На ограниченном слое нельзя сдвигать первую краску за пределы привязки.
fn grip(ui: &mut Ui, colors: Palette, owner: Id, index: usize) -> Option<Action> {
    let (area, response) = ui.allocate_exact_size(vec2(12., 28.), Sense::drag());
    let label = format!("Переместить заливку {}", index + 1);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, response.enabled(), &label));
    let response = response
        .on_hover_cursor(egui::CursorIcon::Grab)
        .on_hover_text(label);
    for x in [-2., 2.] {
        for y in [-4., 0., 4.] {
            ui.painter()
                .circle_filled(area.center() + vec2(x, y), 1., colors.dim);
        }
    }
    response.dnd_set_drag_payload(Grip { owner, index });
    let source = response.dnd_hover_payload::<Grip>()?;
    if source.owner != owner || source.index == index {
        return None;
    }
    let below = ui.input(|i| i.pointer.hover_pos().is_some_and(|p| p.y > area.center().y));
    let to = index + usize::from(below) - usize::from(source.index < index);
    if to == source.index {
        return None;
    }
    let y = if below { area.bottom() } else { area.top() };
    ui.painter()
        .hline(area.left()..=ui.max_rect().right(), y, (2., colors.accent));
    response
        .dnd_release_payload::<Grip>()
        .map(|drag| Action::Move(drag.index, to))
}

/// Элементы управления остаются на тех же местах при появлении новой строки.
pub(super) fn header(ui: &mut Ui, colors: Palette, can_add: bool) -> Option<Action> {
    ui.add_space(6.);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("ЗАЛИВКА").size(12.));
        if can_add {
            ui.add_space((ui.available_width() - 26.).max(0.));
            let (_, rect) = ui.allocate_space(egui::Vec2::splat(22.));
            return Icon::Plus
                .button(ui, rect, "Добавить заливку", false, colors)
                .clicked()
                .then_some(Action::Add);
        }
        None
    })
    .inner
}

impl Editor {
    /// Слот в порядке от верхней заливки к нижней. Порядок и выбор файла изменяют исходный слой.
    pub(super) fn shape_fill(
        &mut self,
        ui: &mut Ui,
        layer: &Layer,
        fill: &mut Fill,
        index: usize,
        base: &mut u64,
    ) -> Result<Option<Action>, ()> {
        let first = usize::from(layer.bindings.contains_key(&etch_core::tokens::Slot::Fill));
        let count = layer.additional_fills.len() + 1;
        let key = format!("{}:paint:{index}", layer.id);
        let owner = Id::unique(("paint-drag", &self.view.state.document.id, &layer.id, *base));
        let result = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            let mut action = if index >= first && count > first + 1 {
                grip(ui, self.colors, owner, index)
            } else {
                None
            };
            let width = (ui.available_width() - 93.).max(48.);
            let mode = Mode::of(fill);
            let name = if mode == Mode::Image && index == 0 {
                "Изображение".to_owned()
            } else {
                format!("{} · заливка {}", mode.label(), index + 1)
            };
            let response = self.paint_thumbnail(ui, fill, width, &name);
            self.palette(layer, &key, index, fill, &response, base)?;
            if mode == Mode::Solid {
                let width = (ui.available_width() - 93.).max(42.);
                ui.allocate_ui(vec2(width, 28.), |ui| {
                    let label = if index == 0 {
                        "HEX".to_owned()
                    } else {
                        format!("HEX заливки {}", index + 1)
                    };
                    if let Some((revision, value)) = self.inspector.field(
                        ui,
                        (&key, &label),
                        fill.color.trim_start_matches('#'),
                        *base,
                    ) {
                        *base = revision;
                        fill.color = format!(
                            "#{}",
                            value.trim().trim_start_matches('#').to_ascii_uppercase()
                        );
                    }
                });
            }
            ui.weak("%");
            let label = if index == 0 {
                "Заливка, %".to_owned()
            } else {
                format!("Заливка {}, %", index + 1)
            };
            let changed = ui
                .allocate_ui(vec2(49., 28.), |ui| {
                    self.inspector
                        .field(ui, (&key, &label), &decimal(fill.opacity * 100.), *base)
                })
                .inner;
            if let Some((revision, value)) = changed {
                *base = revision;
                fill.opacity = value
                    .trim()
                    .trim_end_matches('%')
                    .replace(',', ".")
                    .parse::<f32>()
                    .map_err(|_| ())?
                    / 100.;
            }
            let (_, rect) = ui.allocate_space(egui::Vec2::splat(22.));
            let suffix = if index == 0 && first == 1 {
                " и её привязку"
            } else {
                ""
            };
            if Icon::Minus
                .button(
                    ui,
                    rect,
                    &format!("Удалить заливку {}{suffix}", index + 1),
                    false,
                    self.colors,
                )
                .clicked()
            {
                action = Some(Action::Remove(index));
            }
            Ok(action)
        });
        result.inner
    }

    /// Изображение и градиент узнаваемы до открытия палитры.
    fn paint_thumbnail(&self, ui: &mut Ui, fill: &Fill, width: f32, name: &str) -> Response {
        let mode = Mode::of(fill);
        let width = if mode == Mode::Solid { 25. } else { width };
        let response = ui.add_sized(vec2(width, 28.), egui::Button::new(""));
        response.widget_info(|| WidgetInfo::labeled(Role::Button, response.enabled(), name));
        let rect =
            Rect::from_center_size(response.rect.left_center() + vec2(12., 0.), vec2(16., 16.));
        if mode != Mode::Solid {
            let text_area = Rect::from_min_max(
                egui::pos2(rect.right() + 4., response.rect.top()),
                response.rect.max,
            );
            ui.painter().with_clip_rect(text_area).text(
                text_area.left_center(),
                egui::Align2::LEFT_CENTER,
                mode.label(),
                egui::TextStyle::Button.resolve(ui.style()),
                ui.visuals().text_color(),
            );
        }
        if let Some(image) = &fill.image {
            if let Some(texture) = self.view.images[&image.asset].texture(ui.ctx()) {
                let [w, h] = self.view.state.document.images[&image.asset].dimensions();
                let size = vec2(w, h) * (rect.width() / w.max(h));
                egui::Image::new((texture, size))
                    .paint_at(ui, Rect::from_center_size(rect.center(), size));
            }
        } else if fill.gradient.is_none() {
            egui::color_picker::show_color_at(
                ui.painter(),
                style::color(&fill.color).gamma_multiply(fill.opacity),
                rect,
            );
        } else {
            let sample =
                crate::vectors::fills::sampler((&fill.color, fill.opacity, &fill.gradient));
            for x in 0..16_u8 {
                let i = f32::from(x);
                ui.painter().vline(
                    rect.left() + i,
                    rect.y_range(),
                    (1., sample([i / 15., 0.5])),
                );
            }
        }
        response.on_hover_text(name)
    }

    /// До выбора файла в палитре виден пустой просмотр, а документ и история остаются прежними.
    fn palette(
        &mut self,
        layer: &Layer,
        key: &str,
        index: usize,
        fill: &mut Fill,
        response: &Response,
        base: &mut u64,
    ) -> Result<(), ()> {
        let ctx = &response.ctx;
        let id = response
            .id
            .with((&self.view.state.document.id, &layer.id, index, *base));
        // В egui может быть активен только один Popup. Пока открыт список типов, палитра остаётся под ним.
        let choosing = ctx
            .data(|d| d.get_temp::<Id>(id))
            .is_some_and(|combo| egui::ComboBox::is_open(ctx, combo));
        let popup = if choosing {
            egui::Popup::from_response(response)
                .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
        } else {
            egui::Popup::from_toggle_button_response(response)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        };
        let mut invalid = false;
        popup.id(id).align(egui::RectAlign::LEFT_START).show(|ui| {
            ui.set_width(258.);
            let previous = Mode::of(fill);
            let mut mode = if !response.clicked()
                && ctx.data(|d| d.get_temp::<bool>(id).unwrap_or_default())
            {
                Mode::Image
            } else {
                previous
            };
            let choice = egui::ComboBox::from_id_salt(id.with("kind"))
                .selected_text(mode.label())
                .width(150.)
                .show_ui(ui, |ui| {
                    for option in [Mode::Solid, Mode::Gradient, Mode::Image] {
                        ui.selectable_value(&mut mode, option, option.label());
                    }
                });
            choice.response.widget_info(|| {
                WidgetInfo::labeled(Role::ComboBox, ui.is_enabled(), "Тип заливки")
            });
            if egui::ComboBox::is_open(ctx, choice.response.id) {
                ctx.data_mut(|d| d.insert_temp(id, choice.response.id));
            } else if choosing {
                egui::Popup::open_id(ctx, id);
            }
            ctx.data_mut(|d| d.insert_temp(id, mode == Mode::Image));
            if mode == Mode::Image {
                self.picture_palette(ui, &layer.id, index, fill.image.as_deref_mut());
                return;
            }
            if fill.image.take().is_some() {
                fill.color = "#000000".into();
            }
            if mode == Mode::Solid {
                fill.gradient = Gradient::None;
                self.solid_picker(ui, key, fill, base);
            } else {
                let mut radial = matches!(fill.gradient, Gradient::Radial(_));
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut radial, false, "Линейный");
                    ui.selectable_value(&mut radial, true, "Радиальный");
                });
                if previous != Mode::Gradient
                    || matches!(fill.gradient, Gradient::Radial(_)) != radial
                {
                    fill.gradient = style::gradient(&fill.color, &fill.gradient, radial);
                }
                if let Gradient::Linear(ramp) | Gradient::Radial(ramp) = &mut fill.gradient {
                    let mut fields = PaintFields {
                        inspector: &mut self.inspector,
                        base: *base,
                        id: key,
                        invalid: false,
                    };
                    fields.geometry(ui, ramp, radial);
                    fields.stops(ui, ramp);
                    invalid = fields.invalid;
                    *base = fields.base;
                }
            }
        });
        if !choosing && !egui::Popup::is_id_open(ctx, id) {
            self.inspector.swatches.remove(key);
        }
        if invalid { Err(()) } else { Ok(()) }
    }

    /// Перетаскивание маркера цвета записывает один результат при отпускании.
    fn solid_picker(&mut self, ui: &mut Ui, key: &str, fill: &mut Fill, base: &mut u64) {
        let (revision, previous) = self.inspector.swatches.remove(key).unwrap_or_else(|| {
            (
                *base,
                etch_core::document::rgb(&fill.color).unwrap_or_default(),
            )
        });
        let mut color = Color32::from_rgb(previous[0], previous[1], previous[2]);
        egui::color_picker::color_picker_color32(ui, &mut color, egui::color_picker::Alpha::Opaque);
        let [red, green, blue, _] = color.to_array();
        let hex = format!("#{red:02X}{green:02X}{blue:02X}");
        if !hex.eq_ignore_ascii_case(&fill.color) {
            if ui.input(|input| input.pointer.any_down()) {
                self.inspector
                    .swatches
                    .insert(key.to_owned(), (revision, [red, green, blue]));
            } else {
                *base = revision;
                fill.color = hex;
            }
        }
    }
}
