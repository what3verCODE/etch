mod form;
mod input;
mod manager;
pub use manager::TokenEditor;

use crate::{After, Editor, style};
use eframe::egui::{self, Ui, vec2};
use etch_core::{
    component::Attribute,
    document::{Kind, Layer},
    edit::{Operation, Properties},
    scene::Scene,
    tokens::{Binding, Slot, Value},
};
use std::sync::Arc;

const fn label(slot: Slot) -> &'static str {
    match slot {
        Slot::Fill => "Заливка",
        Slot::StrokeColor => "Цвет обводки",
        Slot::StrokeWidth => "Толщина",
        Slot::Width => "Ширина",
        Slot::Height => "Высота",
        Slot::Radius => "Радиус",
        Slot::RadiusTopLeft => "Верхний левый угол",
        Slot::RadiusTopRight => "Верхний правый угол",
        Slot::RadiusBottomRight => "Нижний правый угол",
        Slot::RadiusBottomLeft => "Нижний левый угол",
        Slot::Opacity => "Непрозрачность",
        Slot::Typography => "Стиль текста",
        Slot::FontFamily => "Шрифт",
        Slot::FontWeight => "Насыщенность",
        Slot::FontSize => "Кегль",
        Slot::LineHeight => "Интерлиньяж",
        Slot::Tracking => "Трекинг",
        Slot::PaddingTop => "Сверху",
        Slot::PaddingRight => "Справа",
        Slot::PaddingBottom => "Снизу",
        Slot::PaddingLeft => "Слева",
        Slot::ColumnGap => "Между колонками",
        Slot::RowGap => "Между рядами",
    }
}

const fn slots(value: &Value) -> &'static [Slot] {
    match value {
        Value::Color { .. } => &[Slot::Fill, Slot::StrokeColor],
        Value::Family { .. } => &[Slot::FontFamily],
        Value::Number { .. } => &[
            Slot::Width,
            Slot::Height,
            Slot::Radius,
            Slot::RadiusTopLeft,
            Slot::RadiusTopRight,
            Slot::RadiusBottomRight,
            Slot::RadiusBottomLeft,
            Slot::StrokeWidth,
            Slot::Opacity,
            Slot::FontSize,
            Slot::FontWeight,
            Slot::LineHeight,
            Slot::Tracking,
            Slot::PaddingTop,
            Slot::PaddingRight,
            Slot::PaddingBottom,
            Slot::PaddingLeft,
            Slot::ColumnGap,
            Slot::RowGap,
        ],
        Value::Typography { .. } => &[Slot::Typography],
    }
}

// Reflection has the same mapping from displayed corners to stored slots and back.
pub(super) const fn corner_order(layer: &Layer) -> [usize; 4] {
    match (layer.transform.flip_x, layer.transform.flip_y) {
        (false, false) => [0, 1, 2, 3],
        (true, false) => [1, 0, 3, 2],
        (false, true) => [3, 2, 1, 0],
        (true, true) => [2, 3, 0, 1],
    }
}

impl Editor {
    pub(super) fn theme_picker(&mut self, ui: &mut Ui) {
        if self.actor.can_edit()
            && ui
                .add_enabled(
                    self.pending.is_none(),
                    egui::Button::new("Управление токенами"),
                )
                .clicked()
        {
            self.dialog = Some(crate::files::Dialog::Tokens(Box::new(TokenEditor::new(
                &self.view.state.document,
            ))));
        }
        let library = Arc::clone(&self.view.state.document.tokens);
        if library.is_empty() {
            return;
        }
        ui.label("ТЕМА ДОКУМЕНТА");
        ui.add_enabled_ui(self.actor.can_edit() && self.pending.is_none(), |ui| {
            egui::ComboBox::from_id_salt("design-theme")
                .width(ui.available_width())
                .selected_text(&library.active)
                .truncate()
                .show_ui(ui, |ui| {
                    for theme in &library.themes {
                        let current = library.active == theme.name;
                        if ui.selectable_label(current, &theme.name).clicked() && !current {
                            self.edit(
                                "Сменить тему",
                                vec![Operation::SetTheme {
                                    name: theme.name.clone(),
                                }],
                                After::Stay,
                            );
                        }
                    }
                });
        });
        ui.separator();
    }

    pub(super) fn token_asset(&mut self, ui: &mut Ui, scene: &Scene, name: &str, enabled: bool) {
        let tokens = Arc::clone(&self.view.tokens);
        let Some(value) = tokens.0.get(name) else {
            return;
        };
        match value {
            Value::Color { value } => {
                let (rect, response) = ui.allocate_exact_size(vec2(22., 22.), egui::Sense::hover());
                ui.painter().rect_filled(rect, 5, style::color(value));
                response.on_hover_text(value);
            }
            Value::Number { value } => {
                ui.colored_label(self.colors.dim, value.to_string());
            }
            Value::Family { value } => {
                ui.label("Aa").on_hover_text(value);
            }
            Value::Typography {
                size,
                weight,
                family,
                ..
            } => {
                ui.label("Tt")
                    .on_hover_text(format!("{family} · {size} / {weight}"));
            }
        }
        let response = ui.add_enabled(enabled, egui::Button::new(name).frame(false).truncate());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                response.enabled(),
                format!("Применить токен {name}"),
            )
        });
        if !enabled {
            response.on_disabled_hover_text(name);
            return;
        }
        let choices = slots(value);
        if response.clicked() {
            self.apply_token(scene, name, choices[0]);
        }
        response
            .on_hover_text(format!(
                "{name} · {}\nДругие свойства по правой кнопке",
                label(choices[0])
            ))
            .context_menu(|ui| {
                for slot in choices {
                    if ui.button(label(*slot)).clicked() {
                        self.apply_token(scene, name, *slot);
                        ui.close();
                    }
                }
            });
    }

    fn apply_token(&mut self, scene: &Scene, name: &str, slot: Slot) {
        let mut operations = Vec::new();
        for id in self.canvas.roots(scene) {
            if let Some(item) = scene.get(&id) {
                if Attribute::for_slot(slot) == Attribute::Radius {
                    if item.layer.supports_corners() {
                        let index = slot.corner_index().map(|i| corner_order(&item.layer)[i]);
                        let fields = self.radius_edit(&item.layer, index, Radius::Token(name));
                        operations.push(Operation::set(id, fields));
                    }
                    continue;
                }
                let mut bindings = item.layer.bindings.clone();
                bindings.insert(slot, Binding::Token(name.into()));
                let fields = Properties {
                    bindings: Some(bindings),
                    fill_opacity: (slot == Slot::Fill && item.layer.fill_opacity == 0.)
                        .then_some(1.),
                    ..Properties::default()
                };
                operations.push(Operation::set(id, fields));
            }
        }
        self.edit("Привязать токен", operations, After::Stay);
    }

    pub(super) fn binding_controls(&mut self, ui: &mut Ui, layer: &Layer) {
        if layer.bindings.is_empty() {
            return;
        }
        ui.separator();
        ui.label("ПРИВЯЗКИ");
        for (&slot, binding) in &layer.bindings {
            let displayed = slot
                .corner_index()
                .map_or(slot, |i| Slot::CORNERS[corner_order(layer)[i]]);
            ui.horizontal(|ui| {
                let remove = ui
                    .small_button("×")
                    .on_hover_text("Отвязать и сохранить текущее значение");
                remove.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Button,
                        remove.enabled(),
                        format!("Отвязать · {}", label(displayed)),
                    )
                });
                if remove.clicked() {
                    let fields = if Attribute::for_slot(slot) == Attribute::Radius {
                        self.radius_edit(layer, slot.corner_index(), Radius::Detach)
                    } else {
                        detach(layer, slot)
                    };
                    self.set(&layer.id, fields);
                }
                let name = format!("{} · {}", label(displayed), binding.name());
                ui.add(egui::Label::new(&name).truncate())
                    .on_hover_text(name);
            });
        }
        ui.separator();
    }
}

#[derive(Clone, Copy)]
pub(super) enum Radius<'a> {
    Number(f32),
    Token(&'a str),
    Detach,
}

impl Editor {
    pub(super) fn radius_edit(
        &self,
        layer: &Layer,
        index: Option<usize>,
        edit: Radius<'_>,
    ) -> Properties {
        let raw = self.view.state.document.layer(&layer.id).unwrap_or(layer);
        let origin = self.view.components.origin(raw, Attribute::Radius);
        let mut bindings = raw.bindings.clone();
        bindings.retain(|slot, _| Attribute::for_slot(*slot) != Attribute::Radius);
        let mut fields = Properties::default();
        if let Some(index) = index {
            // A uniform token becomes three independent links when just one corner is edited.
            for (i, slot) in Slot::CORNERS.into_iter().enumerate() {
                if i != index
                    && let Some(binding) = origin
                        .bindings
                        .get(&slot)
                        .or_else(|| origin.bindings.get(&Slot::Radius))
                {
                    bindings.insert(slot, binding.clone());
                }
            }
            let mut values = origin.corner_values();
            match edit {
                Radius::Number(value) => values[index] = value,
                Radius::Detach => values[index] = layer.corner_values()[index],
                Radius::Token(name) => {
                    bindings.insert(Slot::CORNERS[index], Binding::Token(name.into()));
                }
            }
            fields.radii = Some(values);
        } else {
            match edit {
                Radius::Number(value) => fields.radius = Some(value),
                Radius::Detach => {
                    // A specific corner can override the shared token. Retain its own
                    // binding and fallback while freezing the other visible corners.
                    if let Some(mut values) = layer.radii {
                        for (i, slot) in Slot::CORNERS.into_iter().enumerate() {
                            if let Some(binding) = origin.bindings.get(&slot) {
                                bindings.insert(slot, binding.clone());
                                values[i] = origin.corner_values()[i];
                            }
                        }
                        fields.radii = Some(values);
                    } else {
                        fields.radius = Some(layer.radius);
                    }
                }
                Radius::Token(name) => {
                    fields.radius = Some(origin.radius);
                    fields.radii = origin.radii;
                    bindings.insert(Slot::Radius, Binding::Token(name.into()));
                }
            }
        }
        if bindings != raw.bindings
            || bindings
                .keys()
                .any(|slot| Attribute::for_slot(*slot) == Attribute::Radius)
        {
            fields.bindings = Some(bindings);
        }
        fields
    }
}

fn detach(layer: &Layer, slot: Slot) -> Properties {
    let mut bindings = layer.bindings.clone();
    bindings.remove(&slot);
    let mut fields = Properties {
        bindings: Some(bindings),
        ..Properties::default()
    };
    match slot {
        Slot::Fill => fields.fill = Some(layer.fill.clone()),
        Slot::StrokeColor | Slot::StrokeWidth => fields.stroke = Some(layer.stroke.clone()),
        Slot::Width => fields.width = Some(layer.bounds.width),
        Slot::Height => fields.height = Some(layer.bounds.height),
        Slot::Opacity => fields.opacity = Some(layer.opacity),
        Slot::PaddingTop
        | Slot::PaddingRight
        | Slot::PaddingBottom
        | Slot::PaddingLeft
        | Slot::ColumnGap
        | Slot::RowGap => fields.layout = Some(layer.layout.clone()),
        _ => {
            if let Kind::Text {
                size,
                family,
                weight,
                line_height,
                tracking,
                ..
            } = &layer.kind
            {
                let all = slot == Slot::Typography;
                fields.size = (all || slot == Slot::FontSize).then_some(*size);
                fields.weight = (all || slot == Slot::FontWeight).then_some(*weight);
                fields.family = (all || slot == Slot::FontFamily).then(|| family.clone());
                fields.line_height = (all || slot == Slot::LineHeight).then_some(*line_height);
                fields.tracking = (all || slot == Slot::Tracking).then_some(*tracking);
            }
        }
    }
    fields
}
