mod children;
mod grid;
use crate::{After, Editor};
use eframe::egui::{self, Ui};
use etch_core::{
    component::Attribute,
    document::{Kind, Layer, Page},
    edit::{Operation, Properties},
    layout::{Align, Arrangement, Direction, Gap, Justify, Layout, Sizing, Track},
    scene::{Item, Scene},
    tokens::Slot,
};

fn preset(grid: bool) -> Layout {
    let settings = Arrangement {
        gap: Gap {
            column: 8.,
            row: 8.,
        },
        ..Arrangement::default()
    };
    if grid {
        Layout::Grid {
            columns: vec![Track::Fraction { value: 1. }; 2],
            rows: vec![],
            settings,
        }
    } else {
        Layout::Flex {
            direction: Direction::Row,
            wrap: false,
            settings,
        }
    }
}

pub(super) fn choose<T: Copy + PartialEq>(
    ui: &mut Ui,
    name: &str,
    current: &mut T,
    choices: &[(T, &str)],
) {
    ui.horizontal(|ui| {
        ui.label(name);
        let selected = choices
            .iter()
            .find(|(value, _)| *value == *current)
            .map_or("—", |(_, text)| *text);
        let response = egui::ComboBox::from_id_salt(name)
            .selected_text(selected)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for (value, label) in choices {
                    ui.selectable_value(current, *value, *label);
                }
            })
            .response;
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::ComboBox, response.enabled(), name)
        });
    });
}

fn options(ui: &mut Ui, layout: &mut Layout) {
    match layout {
        Layout::Free => return,
        Layout::Flex {
            direction, wrap, ..
        } => {
            choose(
                ui,
                "Направление",
                direction,
                &[
                    (Direction::Row, "Ряд"),
                    (Direction::RowReverse, "Ряд обратно"),
                    (Direction::Column, "Столбец"),
                    (Direction::ColumnReverse, "Столбец обратно"),
                ],
            );
            ui.checkbox(wrap, "Переносить на новую строку");
        }
        Layout::Grid { settings, .. } => {
            optional_alignment(ui, "Элементы по X", &mut settings.justify_items);
        }
    }
    let grid = matches!(layout, Layout::Grid { .. });
    let distribute = grid || matches!(layout, Layout::Flex { wrap: true, .. });
    if let Some(settings) = layout.settings_mut() {
        choose(
            ui,
            if grid {
                "Элементы по Y"
            } else {
                "Выравнивание"
            },
            &mut settings.align,
            &[
                (Align::Start, "В начале"),
                (Align::Center, "По центру"),
                (Align::End, "В конце"),
                (Align::Stretch, "Растянуть"),
            ],
        );
        let places = [
            (Justify::Start, "В начале"),
            (Justify::Center, "По центру"),
            (Justify::End, "В конце"),
            (Justify::SpaceBetween, "Между"),
            (Justify::SpaceAround, "Вокруг"),
            (Justify::SpaceEvenly, "Равномерно"),
            (Justify::Stretch, "Растянуть"),
        ];
        choose(
            ui,
            if grid {
                "Колонки"
            } else {
                "Размещение"
            },
            &mut settings.justify,
            &places,
        );
        if distribute {
            choose(ui, "Строки", &mut settings.lines, &places);
        }
    }
}

fn optional_alignment(ui: &mut Ui, name: &str, current: &mut Option<Align>) {
    choose(
        ui,
        name,
        current,
        &[
            (None, "Авто"),
            (Some(Align::Start), "В начале"),
            (Some(Align::Center), "По центру"),
            (Some(Align::End), "В конце"),
            (Some(Align::Stretch), "Растянуть"),
        ],
    );
}

impl Editor {
    pub(crate) fn toggle_layout(&mut self, scene: &Scene, page: &Page, grid: bool) {
        if !self.actor.can_edit() {
            return;
        }
        if let Some(item) = self.selected(scene)
            && matches!(item.layer.kind, Kind::Board { .. })
        {
            let next = if matches!(
                (&item.layer.layout, grid),
                (Layout::Flex { .. }, false) | (Layout::Grid { .. }, true)
            ) {
                Layout::Free
            } else {
                preset(grid)
            };
            self.change_layout(&item.layer, next);
        } else if !self.canvas.selection.is_empty() {
            self.wrap_layers(scene, page, crate::actions::Wrapper::Board(preset(grid)));
        }
    }

    fn change_layout(&mut self, layer: &Layer, mut layout: Layout) {
        if std::mem::discriminant(&layout) != std::mem::discriminant(&layer.layout)
            && let Some(previous) = layer.layout.settings()
            && let Some(settings) = layout.settings_mut()
        {
            *settings = *previous;
        }
        let remove = layout.is_free();
        let mut operations = vec![self.layout_edit(layer, layout, None)];
        if remove {
            for child in layer
                .children()
                .iter()
                .filter(|l| !l.item.absolute && !l.hidden)
            {
                let bounds = child.bounds;
                operations.push(Operation::set(
                    child.id.clone(),
                    Properties {
                        x: Some(bounds.x),
                        y: Some(bounds.y),
                        width: (child.item.width == Sizing::Fill).then_some(bounds.width),
                        height: (child.item.height == Sizing::Fill).then_some(bounds.height),
                        ..Properties::default()
                    },
                ));
            }
        }
        self.edit("Изменить раскладку", operations, After::Stay);
    }

    pub(super) fn layout_controls(&mut self, ui: &mut Ui, item: &Item, scene: &Scene) {
        let layer = &item.layer;
        let parent = item
            .parent
            .map(|p| &scene.items[p].layer.layout)
            .filter(|layout| !layout.is_free());
        if parent.is_some() || !layer.layout.is_free() {
            self.sizing_controls(ui, item, parent);
        }
        if !matches!(layer.kind, Kind::Board { .. }) {
            return;
        }
        ui.separator();
        ui.label("РАСКЛАДКА");
        ui.horizontal(|ui| {
            for (active, label, next) in [
                (layer.layout.is_free(), "Свободно", Layout::Free),
                (
                    matches!(layer.layout, Layout::Flex { .. }),
                    "Flex",
                    preset(false),
                ),
                (
                    matches!(layer.layout, Layout::Grid { .. }),
                    "Grid",
                    preset(true),
                ),
            ] {
                if ui.selectable_label(active, label).clicked() && !active {
                    self.change_layout(layer, next);
                }
            }
        });
        if layer.layout.is_free() {
            return;
        }
        if let Layout::Grid { columns, rows, .. } = &layer.layout {
            self.track_controls(ui, item, columns, rows);
        }
        let mut next = layer.layout.clone();
        options(ui, &mut next);
        if layer.layout != next {
            self.change_layout(layer, next);
        }
        ui.label("Промежутки");
        ui.columns(2, |columns| {
            self.spacing_field(&mut columns[0], item, Slot::ColumnGap, "По X");
            self.spacing_field(&mut columns[1], item, Slot::RowGap, "По Y");
        });
        ui.label("Внутренние отступы");
        ui.columns(2, |columns| {
            self.spacing_field(&mut columns[0], item, Slot::PaddingLeft, "Слева");
            self.spacing_field(&mut columns[1], item, Slot::PaddingRight, "Справа");
            self.spacing_field(&mut columns[0], item, Slot::PaddingTop, "Сверху");
            self.spacing_field(&mut columns[1], item, Slot::PaddingBottom, "Снизу");
        });
    }

    fn sizing_controls(&mut self, ui: &mut Ui, selected: &Item, parent: Option<&Layout>) {
        let layer = &selected.layer;
        let inside = parent.is_some();
        let mut item = layer.item;
        if inside {
            ui.checkbox(&mut item.absolute, "Абсолютное положение");
        }
        let mut choices = vec![(Sizing::Fixed, "Фиксированная")];
        if inside && !item.absolute {
            choices.push((Sizing::Fill, "Заполнить"));
        }
        if !layer.layout.is_free() {
            choices.push((Sizing::Hug, "По содержимому"));
        }
        if choices.len() > 1 {
            choose(ui, "Ширина", &mut item.width, &choices);
            choose(ui, "Высота", &mut item.height, &choices);
        }
        if let Some(layout) = parent
            && !item.absolute
        {
            self.item_settings(ui, selected, layout, &mut item);
        }
        if item != layer.item {
            if !item.is_valid() {
                self.error = Some("Проверь пределы размеров, отступы и координаты ячейки".into());
                return;
            }
            let bounds = layer.bounds;
            let pin = item.absolute && !layer.item.absolute;
            if pin {
                item.width = Sizing::Fixed;
                item.height = Sizing::Fixed;
            }
            let width = item.width == Sizing::Fixed && layer.item.width != Sizing::Fixed;
            let height = item.height == Sizing::Fixed && layer.item.height != Sizing::Fixed;
            self.set(
                &layer.id,
                Properties {
                    item: Some(item),
                    x: pin.then_some(bounds.x),
                    y: pin.then_some(bounds.y),
                    width: width.then_some(bounds.width),
                    height: height.then_some(bounds.height),
                    ..Properties::default()
                },
            );
        }
    }

    fn layout_input(
        &mut self,
        ui: &mut Ui,
        item: &Item,
        key: &str,
        current: &str,
        slot: Option<Slot>,
    ) -> Option<String> {
        match self
            .inspector
            .layout_field(ui, item, key, current, self.view.state.revision, slot)
        {
            Ok(value) => value,
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }

    fn spacing_field(&mut self, ui: &mut Ui, item: &Item, slot: Slot, key: &str) {
        let layer = &item.layer;
        let Some(mut settings) = layer.layout.settings().copied() else {
            return;
        };
        let Some(field) = slot.spacing(&mut settings) else {
            return;
        };
        let changed = ui
            .horizontal(|ui| {
                ui.colored_label(self.colors.dim, key);
                self.layout_input(ui, item, key, &field.to_string(), Some(slot))
            })
            .inner;
        if let Some(text) = changed {
            let Some(value) = pixels(&text) else {
                self.error = Some("Укажи отступ от 0 до 100 000 пикселей".into());
                return;
            };
            if value.to_bits() == field.to_bits() {
                return;
            }
            *field = value;
            let mut next = layer.layout.clone();
            if let Some(target) = next.settings_mut() {
                *target = settings;
                let operation = self.layout_edit(layer, next, Some(slot));
                self.edit("Изменить отступ", vec![operation], After::Stay);
            }
        }
    }

    // Scene layout includes the active theme's resolved numbers. Editing a
    // different field must preserve the stored fallback and its token link.
    fn layout_edit(&self, layer: &Layer, mut next: Layout, edited: Option<Slot>) -> Operation {
        let mut fields = Properties::default();
        let spacing = |slot: &Slot| Attribute::for_slot(*slot) == Attribute::Layout;
        if (layer.bindings.keys().any(spacing) || layer.component.source().is_some())
            && let Some(raw) = self.view.state.document.layer(&layer.id)
        {
            let inherited = self.view.components.origin(raw, Attribute::Layout);
            let mut bindings = raw.bindings.clone();
            bindings.retain(|slot, _| !spacing(slot));
            let mut stored = inherited.layout.settings().copied();
            if let Some(settings) = next.settings_mut() {
                for (&slot, binding) in &layer.bindings {
                    if Some(slot) != edited
                        && let Some(field) = slot.spacing(settings)
                    {
                        if let Some(value) = stored.as_mut().and_then(|s| slot.spacing(s)) {
                            *field = *value;
                        }
                        bindings.insert(slot, binding.clone());
                    }
                }
            }
            if bindings != raw.bindings || bindings.keys().any(spacing) {
                fields.bindings = Some(bindings);
            }
        }
        fields.layout = Some(next);
        Operation::set(layer.id.clone(), fields)
    }
}

fn pixels(input: &str) -> Option<f32> {
    let text = input.trim();
    let value = text
        .strip_suffix("px")
        .unwrap_or(text)
        .trim()
        .replace(',', ".")
        .parse::<f32>()
        .ok()?;
    (0.0..=100_000.).contains(&value).then_some(value)
}
