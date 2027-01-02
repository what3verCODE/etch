mod form;
mod input;
mod manager;
pub use manager::TokenEditor;

use crate::{After, Editor, style};
use eframe::egui::{self, Ui, vec2};
use etch_core::{
    component::Attribute,
    document::{Kind, Layer, Stroke},
    edit::{Operation, Properties},
    scene::Scene,
    tokens::{Binding, Bindings, Library, Slot, Sources, Value},
};
use std::sync::Arc;

const fn label(slot: Slot) -> &'static str {
    match slot {
        Slot::Fill => "Заливка",
        Slot::StrokeColor => "Цвет обводки",
        Slot::StrokeWidth => "Толщина",
        Slot::StrokeWidthTop => "Толщина сверху",
        Slot::StrokeWidthRight => "Толщина справа",
        Slot::StrokeWidthBottom => "Толщина снизу",
        Slot::StrokeWidthLeft => "Толщина слева",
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
            Slot::StrokeWidthTop,
            Slot::StrokeWidthRight,
            Slot::StrokeWidthBottom,
            Slot::StrokeWidthLeft,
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
    /// Показывает доступные источники, наборы и темы с учётом прав и ожидаемой записи.
    pub(super) fn theme_picker(&mut self, ui: &mut Ui) {
        let library = Arc::clone(&self.view.state.document.tokens);
        if self.actor.can_edit()
            && !library.is_external()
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
        if library.is_empty() {
            return;
        }
        ui.add_enabled_ui(self.actor.can_edit() && self.pending.is_none(), |ui| {
            if let Some(sources) = &library.sources {
                self.token_source_picker(ui, sources);
            }
            ui.horizontal(|ui| {
                if !library.sets.is_empty() {
                    self.set_picker(ui, &library);
                }
                if !library.themes.is_empty() {
                    self.named_themes(ui, &library);
                }
            });
        });
        ui.separator();
    }

    /// Выбор заменяет соседний вариант в той же группе. Повторный щелчок отключает группу.
    fn named_themes(&mut self, ui: &mut Ui, library: &Library) {
        let active = library.active_themes();
        let title = if active.is_empty() {
            String::from("Вручную")
        } else {
            active.join(" · ")
        };
        let button = egui::ComboBox::from_id_salt("design-theme")
            .width(ui.available_width())
            .selected_text(format!("Тема · {title}"))
            .truncate()
            .show_ui(ui, |ui| {
                for theme in &library.themes {
                    let current = library.is_active(&theme.name);
                    if !ui.selectable_label(current, &theme.name).clicked() {
                        continue;
                    }
                    let operation = if current {
                        Operation::SetActiveThemes {
                            themes: active
                                .iter()
                                .copied()
                                .filter(|name| *name != theme.name)
                                .map(str::to_owned)
                                .collect(),
                        }
                    } else {
                        Operation::SetTheme {
                            name: theme.name.clone(),
                        }
                    };
                    self.edit("Сменить тему", vec![operation], After::Stay);
                }
            })
            .response;
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::ComboBox, button.enabled(), "Активные темы")
        });
        button.on_hover_text(title);
    }

    /// Выбирает локальный или подключённый справочник без правки его источника.
    fn token_source_picker(&mut self, ui: &mut Ui, sources: &Sources) {
        const OWN: &str = "Локальные токены";
        let current = sources.current();
        let name = sources
            .providers
            .get(current)
            .map_or(OWN, |provider| &provider.name);
        let button = egui::ComboBox::from_id_salt("token-source")
            .width(ui.available_width())
            .selected_text(format!("Источник · {name}"))
            .truncate()
            .show_ui(ui, |ui| {
                let mut option = |id: &str, title: &str| {
                    let selected = current == id;
                    if ui
                        .add(egui::Button::selectable(selected, title).truncate())
                        .on_hover_text(title)
                        .clicked()
                        && !selected
                    {
                        self.edit(
                            "Сменить источник токенов",
                            vec![Operation::SetTokenSource { source: id.into() }],
                            After::Stay,
                        );
                    }
                };
                option(&sources.local, OWN);
                for (id, provider) in &sources.providers {
                    option(id, &format!("{} · {id}", provider.name));
                }
            })
            .response;
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::ComboBox, button.enabled(), "Источник токенов")
        });
    }

    /// Предлагает ручной выбор наборов отдельно от именованных тем.
    fn set_picker(&mut self, ui: &mut Ui, library: &Library) {
        let button = ui
            .menu_button("Наборы", |ui| {
                egui::ScrollArea::vertical()
                    .max_height(180.)
                    .id_salt("active-token-sets")
                    .show(ui, |ui| {
                        let active_sets = library.active_sets();
                        for set in &library.sets {
                            let mut enabled = active_sets.contains(&set.name);
                            if ui
                                .checkbox(&mut enabled, format!("Набор {}", set.name))
                                .changed()
                            {
                                let mut sets = active_sets.clone();
                                if enabled {
                                    sets.push(set.name.clone());
                                } else {
                                    sets.retain(|name| name != &set.name);
                                }
                                self.edit(
                                    "Сменить активные наборы",
                                    vec![Operation::SetActiveSets { sets }],
                                    After::Stay,
                                );
                                ui.close();
                            }
                        }
                    });
            })
            .response;
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, button.enabled(), "Активные наборы")
        });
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
                let sides = self
                    .canvas
                    .root_items(scene)
                    .all(|item| item.layer.supports_stroke_sides());
                for slot in choices {
                    if !sides && slot.stroke_side_index().is_some() {
                        continue;
                    }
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
                if slot == Slot::StrokeWidth && item.layer.supports_stroke_sides() {
                    bindings.remove(&Slot::StrokeWidth);
                    for side in Slot::STROKE_SIDES {
                        bindings.insert(side, Binding::Token(name.into()));
                    }
                } else {
                    if slot.stroke_side_index().is_some()
                        && let Some(common) = bindings.remove(&Slot::StrokeWidth)
                    {
                        for side in Slot::STROKE_SIDES {
                            if item.layer.stroke.sides.is_none() || side == Slot::StrokeWidthTop {
                                bindings.entry(side).or_insert_with(|| common.clone());
                            }
                        }
                    }
                    bindings.insert(slot, Binding::Token(name.into()));
                }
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
                        let raw = self.view.state.document.layer(&layer.id).unwrap_or(layer);
                        let origin = self.view.components.origin(raw, Attribute::for_slot(slot));
                        detach(layer, slot, origin)
                    };
                    self.set(&layer.id, fields);
                }
                let name = if let Binding::Unavailable { token, library } = binding {
                    let source = self
                        .view
                        .state
                        .document
                        .external_libraries
                        .get(library)
                        .and_then(|pending| pending.name.as_deref())
                        .unwrap_or(library);
                    format!("{} · {token} · нет библиотеки «{source}»", label(displayed))
                } else {
                    format!("{} · {}", label(displayed), binding.name())
                };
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

/// Не подменяет локальные значения сохранённых привязок проекцией текущей темы.
pub(super) fn restore_stroke_values(next: &mut Stroke, origin: &Stroke, bindings: &Bindings) {
    if bindings.contains_key(&Slot::StrokeColor) {
        next.color.clone_from(&origin.color);
        next.gradient.clone_from(&origin.gradient);
        next.image.clone_from(&origin.image);
    }
    if bindings.contains_key(&Slot::StrokeWidth) {
        next.width = origin.width;
    }
    if next.sides.is_some() {
        let mut widths = next.widths();
        for (index, slot) in Slot::STROKE_SIDES.into_iter().enumerate() {
            if bindings.contains_key(&slot) {
                widths[index] = origin.widths()[index];
            }
        }
        next.set_widths(widths);
    }
}

/// Отвязывает выбранное свойство с его текущим отображаемым значением.
fn detach(layer: &Layer, slot: Slot, origin: &Layer) -> Properties {
    let mut bindings = layer.bindings.clone();
    bindings.remove(&slot);
    let mut fields = Properties::default();
    match slot {
        Slot::Fill => fields.fill = Some(layer.fill.clone()),
        Slot::StrokeColor
        | Slot::StrokeWidth
        | Slot::StrokeWidthTop
        | Slot::StrokeWidthRight
        | Slot::StrokeWidthBottom
        | Slot::StrokeWidthLeft => {
            let mut next = layer.stroke.clone();
            restore_stroke_values(&mut next, &origin.stroke, &bindings);
            fields.stroke = Some(next);
        }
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
    fields.bindings = Some(bindings);
    fields
}
