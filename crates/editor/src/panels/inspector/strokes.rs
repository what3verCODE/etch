use super::{Editor, Icon, Item, Layer, PaintFields, Properties, Scene, Ui, caps, decimal, egui};
use crate::style::Palette;
use etch_core::{
    component::Attribute,
    document::{Alignment, Pattern, Stroke},
    tokens::Slot,
};

enum Action {
    Add(usize),
    Toggle(usize),
    Swap(usize, usize),
    Remove(usize),
}

impl Action {
    fn apply(self, strokes: &mut Vec<Stroke>, glyphs: bool) {
        match self {
            Self::Add(i) => strokes.insert(
                i,
                Stroke {
                    width: 1.,
                    glyphs,
                    alignment: Alignment::Inner,
                    ..Stroke::default()
                },
            ),
            Self::Toggle(i) => {
                let stroke = &mut strokes[i];
                stroke.hidden = stroke.visible();
                if !stroke.has_width() {
                    stroke.width = 1.;
                }
            }
            Self::Swap(i, j) => strokes.swap(i, j),
            Self::Remove(i) => {
                strokes.remove(i);
            }
        }
    }
}

fn header(
    ui: &mut Ui,
    colors: Palette,
    index: usize,
    count: usize,
    hidden: bool,
    layer: &Layer,
) -> Option<Action> {
    ui.add_space(6.);
    ui.horizontal(|ui| {
        let n = index + 1;
        let linked = bound(layer);
        // Только верхняя линия может обводить рамку текстового блока.
        let frame =
            matches!(layer.kind, etch_core::document::Kind::Text { .. }) && !layer.stroke.glyphs;
        let first_movable = usize::from(linked || frame);
        let label = if count > 1 {
            format!("ОБВОДКА {n}")
        } else {
            "ОБВОДКА".into()
        };
        ui.label(egui::RichText::new(label).size(12.));
        let mut button = |icon: Icon, label: &str| {
            let (_, rect) = ui.allocate_space(egui::Vec2::splat(22.));
            icon.button(ui, rect, label, false, colors).clicked()
        };
        if index == 0 && count <= Stroke::MAX_ADDITIONAL && button(Icon::Plus, "Добавить обводку")
        {
            return Some(Action::Add(first_movable));
        }
        if count == 0 {
            return None;
        }
        if index > first_movable && button(Icon::ArrowUp, &format!("Поднять обводку {n}"))
        {
            return Some(Action::Swap(index, index - 1));
        }
        if index >= first_movable
            && n < count
            && button(Icon::ArrowDown, &format!("Опустить обводку {n}"))
        {
            return Some(Action::Swap(index, n));
        }
        let (icon, verb) = if hidden {
            (Icon::Hidden, "Показать")
        } else {
            (Icon::Eye, "Скрыть")
        };
        if button(icon, &format!("{verb} обводку {n}")) {
            return Some(Action::Toggle(index));
        }
        let suffix = if index == 0 && linked {
            " и её привязки"
        } else {
            ""
        };
        if button(Icon::Close, &format!("Удалить обводку {n}{suffix}")) {
            return Some(Action::Remove(index));
        }
        None
    })
    .inner
}

fn choices<T: Copy + PartialEq>(ui: &mut Ui, current: &mut T, options: &[(T, &str)], suffix: &str) {
    ui.horizontal_wrapped(|ui| {
        for &(value, name) in options {
            let button = ui.selectable_value(current, value, name);
            button.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Button,
                    button.enabled(),
                    *current == value,
                    format!("{name}{suffix}"),
                )
            });
        }
    });
}

/// Показывает только видимые строки каталога и берёт готовые текстуры из документа.
fn image_menu(ui: &mut Ui, view: &crate::worker::View, stroke: &mut Stroke, suffix: &str) {
    let images = &view.state.document.images;
    if images.is_empty() {
        return;
    }
    ui.collapsing(
        format!("Изображение обводки{suffix}"),
        |ui| {
            egui::ScrollArea::vertical()
                .id_salt("stroke-images")
                .max_height(110.)
                .show_rows(ui, 30., images.len(), |ui, range| {
                    for (i, (asset, photo)) in images
                        .iter()
                        .enumerate()
                        .skip(range.start)
                        .take(range.len())
                    {
                        let Some(texture) = view
                            .images
                            .get(asset)
                            .and_then(|picture| picture.texture(ui.ctx()))
                        else {
                            ui.weak("Размер превышает лимит GPU");
                            continue;
                        };
                        let selected = stroke.image.as_ref().is_some_and(|ink| ink.asset == *asset);
                        let label = format!("Изображение {}{suffix}", i + 1);
                        let button =
                            egui::Button::image_and_text((texture, egui::Vec2::splat(28.)), label)
                                .selected(selected);
                        let [w, h] = photo.size();
                        if ui
                            .add_sized([ui.available_width(), 30.], button)
                            .on_hover_text(format!("{w} × {h}"))
                            .clicked()
                            && !selected
                        {
                            let keep_aspect_ratio = stroke
                                .image
                                .as_ref()
                                .is_some_and(|ink| ink.keep_aspect_ratio);
                            stroke.gradient = etch_core::gradient::Gradient::None;
                            stroke.image = Some(Box::new(etch_core::stroke::Image {
                                asset: asset.clone(),
                                keep_aspect_ratio,
                            }));
                        }
                    }
                });
        },
    );
    if let Some(ink) = &mut stroke.image {
        let ratio = ui.checkbox(
            &mut ink.keep_aspect_ratio,
            format!("Сохранять соотношение сторон{suffix}"),
        );
        // Флажки размеров самого слоя и его изображения должны различаться для диктора.
        ratio.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::CheckBox,
                ratio.enabled(),
                ink.keep_aspect_ratio,
                format!("Сохранять пропорции изображения обводки{suffix}"),
            )
        });
        if ui.button(format!("Вернуть цвет обводки{suffix}")).clicked() {
            stroke.image = None;
        }
    }
}

impl PaintFields<'_> {
    fn number(&mut self, ui: &mut Ui, label: &str, value: f32) -> Option<f32> {
        ui.horizontal(|ui| {
            ui.weak(label);
            let (base, text) =
                self.inspector
                    .field(ui, (self.id, label), &decimal(value), self.base)?;
            self.base = self.base.min(base);
            let mut input = text.trim();
            if label.ends_with('%') {
                input = input.trim_end_matches('%');
            }
            if let Ok(number) = input.replace(',', ".").parse::<f32>() {
                Some(number)
            } else {
                self.invalid = true;
                None
            }
        })
        .inner
    }

    /// Отдельные стороны можно изменять независимо, в том числе у первой линии с токенами.
    fn widths(&mut self, ui: &mut Ui, stroke: &mut Stroke, suffix: &str, layer: &Layer) {
        ui.horizontal(|ui| {
            if layer.supports_stroke_sides() {
                let mut independent = stroke.sides.is_some();
                if ui
                    .toggle_value(&mut independent, format!("По сторонам{suffix}"))
                    .on_hover_text("При объединении все стороны получат толщину верхней")
                    .changed()
                {
                    stroke.sides = independent.then_some(etch_core::stroke::Sides {
                        right: stroke.width,
                        bottom: stroke.width,
                        left: stroke.width,
                    });
                }
            }
            if stroke.sides.is_none()
                && let Some(width) = self.number(ui, &format!("Толщина{suffix}"), stroke.width)
            {
                stroke.width = width;
            }
        });
        let Some(sides) = &mut stroke.sides else {
            return;
        };
        for (name, value) in [
            ("Сверху", &mut stroke.width),
            ("Справа", &mut sides.right),
            ("Снизу", &mut sides.bottom),
            ("Слева", &mut sides.left),
        ] {
            if let Some(width) = self.number(ui, &format!("{name}{suffix}"), *value) {
                *value = width;
            }
        }
    }

    fn edit(
        &mut self,
        ui: &mut Ui,
        stroke: &mut Stroke,
        index: usize,
        layer: &Layer,
        view: &crate::worker::View,
    ) {
        let suffix = if index == 0 {
            String::new()
        } else {
            format!(" {}", index + 1)
        };
        if layer
            .path()
            .is_some_and(etch_core::vector::Vector::has_open_contour)
        {
            caps::edit(ui, stroke, &suffix);
        }
        image_menu(ui, view, stroke, &suffix);
        if stroke.image.is_none() {
            ui.collapsing(format!("Градиент обводки{suffix}"), |ui| {
                self.gradient(
                    ui,
                    &stroke.color,
                    &mut stroke.gradient,
                    &format!("обводки{suffix}"),
                );
            });
        }
        if stroke.solid_color() {
            ui.horizontal(|ui| {
                let label = format!("HEX обводки{suffix}");
                if let Some((base, color)) =
                    self.inspector
                        .swatch(ui, (self.id, &label), &stroke.color, self.base)
                {
                    self.base = self.base.min(base);
                    stroke.color = color;
                }
            });
        }
        if matches!(layer.kind, etch_core::document::Kind::Text { .. }) && index == 0 {
            ui.checkbox(&mut stroke.glyphs, format!("По буквам{suffix}"))
                .on_hover_text("Если выключить, линия будет окружать текстовый блок");
        }
        self.widths(ui, stroke, &suffix, layer);
        if let Some(alpha) = self.number(ui, &format!("Обводка{suffix}, %"), stroke.opacity * 100.)
        {
            stroke.opacity = alpha / 100.;
        }
        if !stroke.glyphs || stroke.pattern != Pattern::Solid {
            let dashed = match stroke.pattern {
                current @ Pattern::Dashed { .. } => current,
                _ => Pattern::Dashed {
                    dash: None,
                    gap: None,
                },
            };
            choices(
                ui,
                &mut stroke.pattern,
                &[
                    (Pattern::Solid, "Сплошная"),
                    (dashed, "Пунктир"),
                    (Pattern::Dotted, "Точки"),
                    (Pattern::Mixed, "Смешанная"),
                ],
                &suffix,
            );
            if let Pattern::Dashed { dash, gap } = &mut stroke.pattern {
                for (name, value) in [("Штрих", dash), ("Пробел", gap)] {
                    if let Some(length) = self.number(
                        ui,
                        &format!("{name}{suffix}"),
                        value.unwrap_or(stroke.width + 10.),
                    ) {
                        *value = Some(length);
                    }
                }
            }
        }
        choices(
            ui,
            &mut stroke.alignment,
            &[
                (Alignment::Inner, "Внутри"),
                (Alignment::Center, "По центру"),
                (Alignment::Outer, "Снаружи"),
            ],
            &suffix,
        );
    }
}

// A mask uses the first child's geometry. Boolean operands likewise never
// paint their own outlines, even when selected directly in the tree.
pub(super) fn paints_outline<'a>(mut item: &'a Item, scene: &'a Scene) -> bool {
    if !item.layer.supports_additional_strokes() {
        return false;
    }
    while let Some(index) = item.parent {
        let parent = &scene.items[index];
        let mode = parent.layer.combination;
        if mode.is_boolean() || (mode.is_mask() && item.index == 0) {
            return false;
        }
        item = parent;
    }
    true
}

fn bound(layer: &Layer) -> bool {
    layer
        .bindings
        .keys()
        .any(|slot| Attribute::for_slot(*slot) == Attribute::Stroke)
}

impl Editor {
    fn update_strokes(&mut self, base: u64, layer: &Layer, mut fields: Properties, removed: bool) {
        // The inspector displays resolved theme values. Keep the original
        // fallback of each untouched slot, including on a linked instance.
        if let Some(next) = &mut fields.stroke
            && bound(layer)
        {
            let raw = self.view.state.document.layer(&layer.id).unwrap_or(layer);
            let origin = self.view.components.origin(raw, Attribute::Stroke);
            let mut bindings = raw.bindings.clone();
            bindings.retain(|slot, _| Attribute::for_slot(*slot) != Attribute::Stroke);
            if !removed
                && next.same_paint(&layer.stroke)
                && let Some(color) = layer.bindings.get(&Slot::StrokeColor)
            {
                bindings.insert(Slot::StrokeColor, color.clone());
            }
            if !removed {
                layer.keep_stroke_widths(next, &mut bindings);
                crate::panels::tokens::restore_stroke_values(next, &origin.stroke, &bindings);
            }
            fields.bindings = Some(bindings);
        }
        self.update_field(base, layer, fields);
    }

    pub(super) fn stroke_controls(
        &mut self,
        ui: &mut Ui,
        item: &Item,
        scene: &Scene,
        revision: u64,
    ) {
        if !paints_outline(item, scene) {
            return;
        }
        let layer = &item.layer;
        ui.separator();
        let mut strokes: Vec<_> = layer.strokes().cloned().collect();
        let linked = bound(layer);
        if strokes.len() == 1
            && !layer.stroke.has_width()
            && layer.stroke.sides.is_none()
            && !linked
        {
            if header(ui, self.colors, 0, 0, false, layer).is_none() {
                return;
            }
            let stroke = &mut strokes[0];
            if *stroke == Stroke::default() {
                stroke.alignment = Alignment::Inner;
            }
            stroke.width = 1.;
            stroke.glyphs = matches!(layer.kind, etch_core::document::Kind::Text { .. });
            stroke.hidden = false;
            self.update_field(
                revision,
                layer,
                Properties {
                    stroke: strokes.pop(),
                    ..Properties::default()
                },
            );
            return;
        }
        let count = strokes.len();
        let mut action = None;
        let mut base = revision;
        for (index, stroke) in strokes.iter_mut().enumerate() {
            let id = format!("{}:stroke:{index}", layer.id);
            let mut fields = PaintFields {
                inspector: &mut self.inspector,
                base: revision,
                id: &id,
                invalid: false,
            };
            ui.push_id((&layer.id, "stroke", index), |ui| {
                if let Some(change) = header(ui, self.colors, index, count, !stroke.visible(), layer) {
                    action = Some(change);
                }
                if index == 0 && linked {
                    ui.weak("Новые обводки добавляются ниже. Чтобы переместить верхнюю, отвяжи её токены в «Привязках».");
                }
                fields.edit(ui, stroke, index, layer, &self.view);
            });
            if fields.invalid || !stroke.valid() {
                self.error =
                    Some("Проверь цвет, толщину, непрозрачность и длину штрихов обводки".into());
                return;
            }
            base = base.min(fields.base);
        }
        if base != revision {
            self.error = Some("Обводки изменились. Проверь значения и повтори правку.".into());
            return;
        }
        let removed = matches!(action, Some(Action::Remove(0)));
        if let Some(change) = action {
            change.apply(
                &mut strokes,
                matches!(layer.kind, etch_core::document::Kind::Text { .. }),
            );
        }
        let primary = if strokes.is_empty() {
            Stroke::default()
        } else {
            strokes.remove(0)
        };
        let lower = strokes != layer.additional_strokes;
        let top = primary != layer.stroke || (linked && removed);
        if top || lower {
            self.update_strokes(
                base,
                layer,
                Properties {
                    stroke: top.then_some(primary),
                    additional_strokes: lower.then_some(strokes),
                    ..Properties::default()
                },
                removed,
            );
        }
    }
}
