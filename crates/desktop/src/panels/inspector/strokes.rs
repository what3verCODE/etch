use super::{Editor, Icon, Inspector, Item, Layer, Properties, Scene, Ui, caps, decimal, egui};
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
    fn apply(self, strokes: &mut Vec<Stroke>) {
        match self {
            Self::Add(i) => strokes.insert(
                i,
                Stroke {
                    width: 1.,
                    alignment: Alignment::Inner,
                    ..Stroke::default()
                },
            ),
            Self::Toggle(i) => {
                let stroke = &mut strokes[i];
                stroke.hidden = stroke.visible();
                if stroke.width == 0. {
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
    linked: bool,
) -> Option<Action> {
    ui.add_space(6.);
    ui.horizontal(|ui| {
        let n = index + 1;
        let first_movable = usize::from(linked);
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

struct Fields<'a> {
    inspector: &'a mut Inspector,
    base: u64,
    id: &'a str,
    invalid: bool,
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

impl Fields<'_> {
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

    fn edit(&mut self, ui: &mut Ui, stroke: &mut Stroke, index: usize, open: bool) {
        let suffix = if index == 0 {
            String::new()
        } else {
            format!(" {}", index + 1)
        };
        if open {
            caps::edit(ui, stroke, &suffix);
        }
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
        if let Some(width) = self.number(ui, &format!("Толщина{suffix}"), stroke.width) {
            stroke.width = width;
        }
        if let Some(alpha) = self.number(ui, &format!("Обводка{suffix}, %"), stroke.opacity * 100.)
        {
            stroke.opacity = alpha / 100.;
        }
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
    layer.bindings.contains_key(&Slot::StrokeColor)
        || layer.bindings.contains_key(&Slot::StrokeWidth)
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
            bindings.remove(&Slot::StrokeColor);
            bindings.remove(&Slot::StrokeWidth);
            if !removed
                && next.color == layer.stroke.color
                && let Some(color) = layer.bindings.get(&Slot::StrokeColor)
            {
                next.color.clone_from(&origin.stroke.color);
                bindings.insert(Slot::StrokeColor, color.clone());
            }
            if !removed
                && next.width.to_bits() == layer.stroke.width.to_bits()
                && let Some(width) = layer.bindings.get(&Slot::StrokeWidth)
            {
                next.width = origin.stroke.width;
                bindings.insert(Slot::StrokeWidth, width.clone());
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
        if strokes.len() == 1 && layer.stroke.width == 0. && !linked {
            if header(ui, self.colors, 0, 0, false, false).is_none() {
                return;
            }
            let stroke = &mut strokes[0];
            if *stroke == Stroke::default() {
                stroke.alignment = Alignment::Inner;
            }
            stroke.width = 1.;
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
        let open = layer
            .path()
            .is_some_and(etch_core::vector::Vector::has_open_contour);
        for (index, stroke) in strokes.iter_mut().enumerate() {
            let id = format!("{}:stroke:{index}", layer.id);
            let mut fields = Fields {
                inspector: &mut self.inspector,
                base: revision,
                id: &id,
                invalid: false,
            };
            ui.push_id((&layer.id, "stroke", index), |ui| {
                if let Some(change) = header(ui, self.colors, index, count, !stroke.visible(), linked) {
                    action = Some(change);
                }
                if index == 0 && linked {
                    ui.weak("Новые обводки добавляются ниже. Чтобы переместить верхнюю, отвяжи её токены в «Привязках».");
                }
                fields.edit(ui, stroke, index, open);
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
            change.apply(&mut strokes);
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
