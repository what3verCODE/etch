use super::{Scene, Targets, decimal, numeric_fields, section_title, strokes};
use crate::{After, Editor, canvas::Frame};
use eframe::egui::{IdSalt, Ui};
use etch_core::{
    component::Attribute,
    document::{Kind, Layer, rgb},
    edit::{Operation, Properties},
    layout::Sizing,
    scene::Item,
    text::Growth,
    tokens::Slot,
};

#[derive(Clone, Copy, PartialEq)]
enum Value<'a> {
    Number(f32),
    Text(&'a str),
    Corners([f32; 4]),
}

impl Value<'_> {
    fn display(self) -> String {
        match self {
            Self::Number(value) => decimal(value),
            Self::Text(value) => value.into(),
            Self::Corners(_) => String::new(),
        }
    }
}

fn read<'a>(layer: &'a Layer, key: &str) -> Option<Value<'a>> {
    displayed(layer, key, None)
}

fn unchanged(previous: &Layer, current: &Layer, key: &str) -> bool {
    if read(previous, key) != read(current, key) {
        return false;
    }
    let companion = match key {
        "W" => "H",
        "H" => "W",
        _ => return true,
    };
    previous.proportions == current.proportions
        && (!current.proportions.locked || read(previous, companion) == read(current, companion))
}

fn displayed<'a>(layer: &'a Layer, key: &str, preview: Option<Frame>) -> Option<Value<'a>> {
    let bounds = preview.map_or(layer.bounds, |frame| frame.bounds);
    let shape = !matches!(layer.kind, Kind::Group { .. } | Kind::SvgDefinitions { .. })
        || layer.combination.is_boolean();
    let fill = shape && !matches!(layer.kind, Kind::Image { .. });
    let stroke = shape && !matches!(layer.kind, Kind::Text { .. });
    let number = match key {
        "W" => bounds.width,
        "H" => bounds.height,
        "X" => bounds.x,
        "Y" => bounds.y,
        "Угол, °" => {
            preview.map_or(layer.transform.rotation, |frame| frame.transform.rotation)
        }
        "Непрозрачность, %" => layer.opacity * 100.,
        "Радиус" if layer.supports_corners() => {
            let values = layer.corner_values();
            if values.iter().any(|r| r.to_bits() != values[0].to_bits()) {
                return Some(Value::Corners(values));
            }
            values[0]
        }
        "Цвет заливки" if fill && layer.gradient.is_none() => {
            return Some(Value::Text(&layer.fill));
        }
        "Заливка, %" if fill => layer.fill_opacity * 100.,
        "Цвет обводки" if stroke && layer.stroke.solid_color() => {
            return Some(Value::Text(&layer.stroke.color));
        }
        "Толщина" if stroke && layer.stroke.sides.is_none() => layer.stroke.width,
        "Обводка, %" if stroke => layer.stroke.opacity * 100.,
        _ => {
            let Kind::Text {
                family,
                size,
                weight,
                tracking,
                line_height,
                ..
            } = &layer.kind
            else {
                return None;
            };
            match key {
                "Шрифт" => return Some(Value::Text(family)),
                "Размер" => *size,
                "Насыщенность" => f32::from(*weight),
                "Трекинг" => *tracking,
                "Интерлиньяж" => *line_height,
                _ => return None,
            }
        }
    };
    Some(Value::Number(number))
}

fn restricted(layer: &Layer, key: &str) -> bool {
    let bound = |slot| layer.bindings.contains_key(&slot);
    let linked = |attr| {
        layer
            .bindings
            .keys()
            .any(|slot| Attribute::for_slot(*slot) == attr)
    };
    let options = if let Kind::Text { options, .. } = &layer.kind {
        Some(options)
    } else {
        None
    };
    match key {
        "W" | "H" => {
            let width = key == "W" || layer.proportions.locked;
            let height = key == "H" || layer.proportions.locked;
            (width
                && (layer.item.width != Sizing::Fixed
                    || bound(Slot::Width)
                    || options.is_some_and(|text| text.growth == Growth::AutoWidth)))
                || (height
                    && (layer.item.height != Sizing::Fixed
                        || bound(Slot::Height)
                        || options.is_some_and(|text| text.growth != Growth::Fixed)))
        }
        "Радиус" => linked(Attribute::Radius),
        "Непрозрачность, %" => bound(Slot::Opacity),
        "Цвет заливки" => bound(Slot::Fill),
        "Цвет обводки" | "Толщина" | "Обводка, %" => {
            linked(Attribute::Stroke)
        }
        "Размер" | "Шрифт" | "Насыщенность" | "Интерлиньяж" | "Трекинг" => {
            linked(Attribute::Typography) || options.is_some_and(|text| text.style.is_some())
        }
        _ => false,
    }
}

fn change(layer: &Layer, key: &str, input: &str) -> Result<Option<Properties>, &'static str> {
    let mut fields = Properties::default();
    match key {
        "Цвет заливки" | "Цвет обводки" => {
            let color = format!(
                "#{}",
                input.trim().trim_start_matches('#').to_ascii_uppercase()
            );
            if rgb(&color).is_none() {
                return Err("Укажи цвет в формате #RRGGBB");
            }
            if matches!(read(layer,key), Some(Value::Text(old)) if old.eq_ignore_ascii_case(&color))
            {
                return Ok(None);
            }
            if key == "Цвет заливки" {
                fields.fill = Some(color);
            } else {
                let mut stroke = layer.stroke.clone();
                stroke.color = color;
                fields.stroke = Some(stroke);
            }
        }
        "Шрифт" => {
            if read(layer, key) == Some(Value::Text(input.trim())) {
                return Ok(None);
            }
            fields.family = Some(input.trim().into());
        }
        _ => {
            let value;
            (value, fields) = numeric_fields(layer, key, input)?;
            let next = fields
                .transform
                .map_or(value, |transform| transform.rotation);
            if read(layer, key) == Some(Value::Number(next)) {
                return Ok(None);
            }
        }
    }
    Ok(Some(fields))
}

impl Editor {
    pub(super) fn multiple_properties(
        &mut self,
        ui: &mut Ui,
        targets: &Targets<'_>,
        scene: &Scene,
    ) {
        ui.label(format!("Выбрано слоёв   {}", self.canvas.selection.len()));
        self.swap_button(ui, &targets.items);
        let selection = IdSalt::new(&self.canvas.selection);
        ui.push_id(selection, |ui| {
            section_title(ui, "РАЗМЕРЫ И ПОЛОЖЕНИЕ");
            ui.columns(2, |cols| {
                self.common_field(&mut cols[0], targets, "W");
                self.common_field(&mut cols[1], targets, "H");
            });
            if !targets.managed
                && let Some((head, others)) = targets.items.split_first()
                && others.iter().any(|item| item.parent != head.parent)
            {
                ui.weak("X и Y относительно каждого родителя");
            }
            ui.add_enabled_ui(!targets.managed, |ui| {
                ui.columns(2, |cols| {
                    self.common_field(&mut cols[0], targets, "X");
                    self.common_field(&mut cols[1], targets, "Y");
                });
            });
            self.common_field(ui, targets, "Угол, °");
            self.resize_controls(ui, &targets.items, targets.managed);
            self.selected_layout_controls(ui, &targets.items, scene);
            self.common_field(ui, targets, "Радиус");
            ui.separator();
            for key in ["Непрозрачность, %", "Цвет заливки", "Заливка, %"]
            {
                self.common_field(ui, targets, key);
            }
            if targets
                .items
                .iter()
                .all(|item| strokes::paints_outline(item, scene))
            {
                for key in ["Цвет обводки", "Толщина", "Обводка, %"] {
                    self.common_field(ui, targets, key);
                }
            }
            if targets
                .items
                .iter()
                .all(|item| matches!(item.layer.kind, Kind::Text { .. }))
            {
                section_title(ui, "ТЕКСТ");
                for key in ["Размер", "Шрифт", "Насыщенность", "Интерлиньяж", "Трекинг"]
                {
                    self.common_field(ui, targets, key);
                }
            }
        });
    }

    /// При одновременной правке сравниваем каждое исходное поле, включая разные значения и привязки.
    pub(in crate::panels) fn selected_layout_input<T: PartialEq + ToString>(
        &mut self,
        ui: &mut Ui,
        items: &[&Item],
        key: &str,
        slot: Option<Slot>,
        read: impl Fn(&Layer) -> Option<T>,
    ) -> Option<String> {
        let (head, others) = items.split_first()?;
        let initial = read(&head.layer);
        let current = others
            .iter()
            .all(|item| read(&item.layer) == initial)
            .then(|| initial.as_ref().map_or_default(ToString::to_string));
        if others.is_empty() {
            return self.layout_input(ui, head, key, current.as_deref().unwrap_or_default(), slot);
        }
        let revision = self.view.state.revision;
        let draft =
            self.inspector
                .entry(ui, ("selection", key), current.as_deref(), revision, items)?;
        if draft.base != revision
            && (draft.layers.len() != items.len()
                || draft.layers.iter().zip(items).any(|(before, item)| {
                    read(before) != read(&item.layer)
                        || slot.is_some_and(|slot| {
                            before.bindings.get(&slot) != item.layer.bindings.get(&slot)
                        })
                }))
        {
            self.error = Some(format!(
                "Поле «{key}» уже изменилось. Проверь новые значения."
            ));
            return None;
        }
        Some(draft.value)
    }

    fn common_field(&mut self, ui: &mut Ui, targets: &Targets<'_>, key: &str) {
        let Some((head, others)) = targets.items.split_first() else {
            return;
        };
        let drag = self.canvas.transform_drag();
        let Some(first) = displayed(&head.layer, key, drag.and_then(|d| d.local(head))) else {
            return;
        };
        let mut common = !matches!(first, Value::Corners(_));
        let mut enabled = !restricted(&head.layer, key);
        for item in others {
            let Some(value) = displayed(&item.layer, key, drag.and_then(|d| d.local(item))) else {
                return;
            };
            common &= first == value;
            enabled &= !restricted(&item.layer, key);
        }
        let current = common.then(|| first.display());
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(self.colors.dim, key);
                let revision = self.view.state.revision;
                let Some(draft) = self.inspector.entry(
                    ui,
                    ("selection", key),
                    current.as_deref(),
                    revision,
                    &targets.items,
                ) else {
                    return;
                };
                // A remote edit can update a different part of a stroke or transform.
                // Rebuild from the latest layers only if the edited values still agree.
                if draft.base != revision
                    && (draft.layers.len() != targets.items.len()
                        || !draft
                            .layers
                            .iter()
                            .zip(&targets.items)
                            .all(|(layer, item)| unchanged(layer, &item.layer, key)))
                {
                    self.error = Some(format!(
                        "Свойство «{key}» уже изменилось. Проверь новые значения."
                    ));
                    return;
                }
                let mut operations = Vec::new();
                for item in &targets.items {
                    match change(&item.layer, key, &draft.value) {
                        Ok(Some(fields)) => {
                            operations.push(Operation::set(item.layer.id.clone(), fields));
                        }
                        Ok(None) => {}
                        Err(reason) => {
                            self.error = Some(reason.into());
                            return;
                        }
                    }
                }
                self.edit_at(revision, "Свойства выделения", operations, After::Stay);
            })
        })
        .response
        .on_disabled_hover_text("Свойство задано токеном, стилем или компоновкой");
    }
}
