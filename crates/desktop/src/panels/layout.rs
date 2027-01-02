mod children;
mod grid;
use super::inspector::common;
use crate::{After, Editor};
use eframe::egui::{self, Ui};
use etch_core::{
    component::Attribute,
    document::{Kind, Layer, Page},
    edit::{Operation, Properties},
    layout::{Align, Arrangement, Direction, GridDirection, Justify, Layout, Sizing, Track},
    scene::{Item, Scene},
    tokens::Slot,
};

fn preset(grid: bool) -> Layout {
    let settings = Arrangement::default();
    if grid {
        Layout::Grid {
            direction: GridDirection::Row,
            cells: vec![],
            columns: vec![Track::Fraction { value: 1. }; 2],
            rows: vec![Track::Fraction { value: 1. }; 2],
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

/// Один выпадающий список показывает выбранный вариант или разные режимы выделенных слоёв.
fn choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    name: &str,
    current: Option<T>,
    choices: &[(T, &str)],
) -> Option<T> {
    let mut next = current;
    ui.horizontal(|ui| {
        ui.label(name);
        let selected = choices
            .iter()
            .find(|(value, _)| Some(*value) == current)
            .map_or_else(
                || {
                    if current.is_some() {
                        "—"
                    } else {
                        "Разные"
                    }
                },
                |(_, text)| *text,
            );
        let response = egui::ComboBox::from_id_salt(name)
            .selected_text(selected)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for (value, label) in choices {
                    ui.selectable_value(&mut next, Some(*value), *label);
                }
            })
            .response;
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::ComboBox, response.enabled(), name)
        });
    });
    next.filter(|&value| Some(value) != current)
}

/// Записывает выбор в черновик одного слоя.
pub(super) fn choose<T: Copy + PartialEq>(
    ui: &mut Ui,
    name: &str,
    current: &mut T,
    choices: &[(T, &str)],
) {
    if let Some(value) = choice(ui, name, Some(*current), choices) {
        *current = value;
    }
}

/// Промежутки и направление используют одну и ту же ось выделения.
fn flex_direction(items: &[&Item]) -> Option<Direction> {
    common(items, |item| match &item.layer.layout {
        Layout::Flex { direction, .. } => Some(*direction),
        _ => None,
    })
    .flatten()
}

/// У доски выравнивание элементов доступно в начале, по центру или в конце.
const ALIGNMENTS: [(Align, &str); 3] = [
    (Align::Start, "В начале"),
    (Align::Center, "По центру"),
    (Align::End, "В конце"),
];

/// У отдельной ячейки сетки есть также режим растягивания.
fn self_alignments(cell: bool) -> Vec<(Option<Align>, &'static str)> {
    let mut choices = vec![(None, "Авто")];
    choices.extend(ALIGNMENTS.map(|(value, name)| (Some(value), name)));
    if cell {
        choices.push((Some(Align::Stretch), "Растянуть"));
    }
    choices
}

/// Сетка растягивает дорожки, а Flex умеет распределять интервалы равномерно, включая края.
const fn placements(grid: bool) -> [(Justify, &'static str); 6] {
    [
        (Justify::Start, "В начале"),
        (Justify::Center, "По центру"),
        (Justify::End, "В конце"),
        (Justify::SpaceBetween, "Между"),
        (Justify::SpaceAround, "Вокруг"),
        if grid {
            (Justify::Stretch, "Растянуть")
        } else {
            (Justify::SpaceEvenly, "Равномерно")
        },
    ]
}

/// Адреса и дорожки редактируются у одной сетки за раз.
fn grid_options(ui: &mut Ui, layout: &mut Layout) {
    if let Layout::Grid {
        settings,
        direction,
        ..
    } = layout
    {
        choose(
            ui,
            "Порядок сетки",
            direction,
            &[
                (GridDirection::Row, "По строкам"),
                (GridDirection::Column, "По колонкам"),
            ],
        );
        choose(
            ui,
            "Элементы по X",
            &mut settings.justify_items,
            &self_alignments(false),
        );
        choose(ui, "Элементы по Y", &mut settings.align, &ALIGNMENTS);
        let places = placements(true);
        choose(ui, "Колонки", &mut settings.justify, &places);
        choose(ui, "Строки", &mut settings.lines, &places);
    }
}

/// Индивидуальная привязка ячейки может быть снята отдельно от настроек всей сетки.
fn optional_alignment(ui: &mut Ui, name: &str, current: &mut Option<Align>) {
    choose(ui, name, current, &self_alignments(true));
}

/// Записывает видимые размеры для свободного размещения и сохраняет режимы осей для следующей раскладки.
fn keep_computed_size(layer: &Layer, sizing: Sizing) -> Properties {
    let width = (layer.item.width == sizing).then_some(layer.bounds.width);
    let height = (layer.item.height == sizing).then_some(layer.bounds.height);
    Properties {
        width,
        height,
        item: (width.is_some() || height.is_some()).then_some(layer.item),
        ..Properties::default()
    }
}

impl Editor {
    /// На доске с раскладкой обе комбинации снимают её. На свободной доске включается выбранный режим.
    pub(crate) fn toggle_layout(&mut self, scene: &Scene, page: &Page, grid: bool) {
        if !self.actor.can_edit() {
            return;
        }
        if let Some(item) = self.selected(scene)
            && matches!(item.layer.kind, Kind::Board { .. })
        {
            let next = if item.layer.layout.is_free() {
                preset(grid)
            } else {
                Layout::Free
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
        let mut operations = if layer.layout.is_free() {
            crate::actions::layout::infer(
                &mut layout,
                layer.children().iter().map(AsRef::as_ref),
                true,
            )
        } else {
            grid::reflow(layer, &layout)
        };
        operations.insert(0, self.layout_edit(layer, layout, None));
        if remove {
            for child in layer
                .children()
                .iter()
                .filter(|l| !l.item.absolute && !l.hidden)
            {
                operations.push(Operation::set(
                    child.id.clone(),
                    Properties {
                        x: Some(child.bounds.x),
                        y: Some(child.bounds.y),
                        ..keep_computed_size(child, Sizing::Fill)
                    },
                ));
            }
        }
        self.edit("Изменить раскладку", operations, After::Stay);
    }

    pub(super) fn layout_controls(&mut self, ui: &mut Ui, item: &Item, scene: &Scene) {
        let layer = &item.layer;
        if let Some(index) = item.parent
            && matches!(scene.items[index].layer.layout, Layout::Grid { .. })
            && !layer.item.absolute
            && let Some(cell) = layer.item.cell
        {
            self.grid_position(ui, item, &scene.items[index], cell);
        }
        self.sizing_controls(ui, &[item], scene);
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
            let mut next = layer.layout.clone();
            grid_options(ui, &mut next);
            if layer.layout != next {
                self.change_layout(layer, next);
            }
        } else {
            self.flex_controls(ui, &[item]);
        }
        self.spacing_controls(ui, &[item]);
    }

    /// Общие поля Flex меняют только указанную настройку в каждом выбранном контейнере.
    fn flex_controls(&mut self, ui: &mut Ui, items: &[&Item]) {
        let direction = flex_direction(items);
        let direction = choice(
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
        let wrapped = common(items, |item| {
            matches!(item.layer.layout, Layout::Flex { wrap: true, .. })
        });
        let mut wrap = wrapped.unwrap_or(false);
        let toggle = ui
            .add(
                egui::Checkbox::new(&mut wrap, "Переносить на новую строку")
                    .indeterminate(wrapped.is_none()),
            )
            .changed();
        let align = common(items, |l| l.layer.layout.settings().map(|s| s.align)).flatten();
        let align = choice(ui, "Выравнивание", align, &ALIGNMENTS);
        let justify = common(items, |l| l.layer.layout.settings().map(|s| s.justify)).flatten();
        let justify = choice(ui, "Размещение", justify, &placements(false));
        let lines = if wrap {
            let current = common(items, |l| l.layer.layout.settings().map(|s| s.lines)).flatten();
            let mut options = placements(false).to_vec();
            options.push((Justify::Stretch, "Растянуть"));
            choice(ui, "Строки", current, &options)
        } else {
            None
        };
        if !toggle && direction.is_none() && align.is_none() && justify.is_none() && lines.is_none()
        {
            return;
        }
        let operations: Vec<_> = items
            .iter()
            .filter_map(|item| {
                let layer = &item.layer;
                let mut next = layer.layout.clone();
                let Layout::Flex {
                    direction: axis,
                    wrap: enabled,
                    settings,
                } = &mut next
                else {
                    return None;
                };
                *axis = direction.unwrap_or(*axis);
                if toggle {
                    *enabled = wrap;
                }
                settings.align = align.unwrap_or(settings.align);
                settings.justify = justify.unwrap_or(settings.justify);
                settings.lines = lines.unwrap_or(settings.lines);
                (next != layer.layout).then(|| self.layout_edit(layer, next, None))
            })
            .collect();
        self.edit("Изменить раскладку", operations, After::Stay);
    }

    /// Разные контейнеры сохраняют собственную структуру. Общие поля доступны для набора Flex.
    pub(super) fn selected_layout_controls(&mut self, ui: &mut Ui, items: &[&Item], scene: &Scene) {
        if items.is_empty() {
            return;
        }
        self.sizing_controls(ui, items, scene);
        if items
            .iter()
            .all(|l| matches!(l.layer.layout, Layout::Flex { .. }))
        {
            ui.separator();
            ui.label("РАСКЛАДКА");
            self.flex_controls(ui, items);
            self.spacing_controls(ui, items);
        }
    }

    /// Промежутки и внутренние отступы для одной доски или нескольких Flex.
    fn spacing_controls(&mut self, ui: &mut Ui, items: &[&Item]) {
        let single = items
            .iter()
            .all(|l| matches!(l.layer.layout, Layout::Flex { wrap: false, .. }));
        let column = flex_direction(items).is_some_and(|axis| !axis.horizontal());
        ui.label("Промежутки");
        ui.columns(2, |columns| {
            columns[0].add_enabled_ui(!single || !column, |ui| {
                self.spacing_field(ui, items, Slot::ColumnGap, "По X");
            });
            columns[1].add_enabled_ui(!single || column, |ui| {
                self.spacing_field(ui, items, Slot::RowGap, "По Y");
            });
        });
        ui.label("Внутренние отступы");
        ui.columns(2, |columns| {
            self.spacing_field(&mut columns[0], items, Slot::PaddingLeft, "Слева");
            self.spacing_field(&mut columns[1], items, Slot::PaddingRight, "Справа");
            self.spacing_field(&mut columns[0], items, Slot::PaddingTop, "Сверху");
            self.spacing_field(&mut columns[1], items, Slot::PaddingBottom, "Снизу");
        });
    }

    /// Общие поля доступны только для режимов, поддерживаемых каждым выбранным слоем.
    fn sizing_controls(&mut self, ui: &mut Ui, items: &[&Item], scene: &Scene) {
        let inside = items.iter().all(|item| {
            item.parent
                .is_some_and(|p| !scene.items[p].layer.layout.is_free())
        });
        let hug = items.iter().all(|item| {
            matches!(item.layer.layout, Layout::Flex { .. })
                || items.len() == 1 && !item.layer.layout.is_free()
        });
        if !inside && !hug {
            return;
        }
        let absolute = common(items, |item| item.layer.item.absolute);
        if inside {
            let mut pin = absolute.unwrap_or(false);
            if ui
                .add(
                    egui::Checkbox::new(&mut pin, "Абсолютное положение")
                        .indeterminate(absolute.is_none()),
                )
                .changed()
            {
                self.change_items(scene, items, |item| {
                    if item.absolute && !pin {
                        item.z_index = None;
                    }
                    item.absolute = pin;
                });
            }
            self.stacking(ui, items, scene);
        }
        let flow = inside && absolute == Some(false);
        let mut choices = vec![(Sizing::Fixed, "Фиксированная")];
        if flow {
            choices.push((Sizing::Fill, "Заполнить"));
        }
        if hug {
            choices.push((Sizing::Hug, "По содержимому"));
        }
        if choices.len() > 1 {
            let width = common(items, |l| l.layer.item.width);
            let height = common(items, |l| l.layer.item.height);
            if let Some(mode) = choice(ui, "Ширина", width, &choices) {
                self.change_items(scene, items, |item| item.width = mode);
            }
            if let Some(mode) = choice(ui, "Высота", height, &choices) {
                self.change_items(scene, items, |item| item.height = mode);
            }
        }
        if inside {
            self.item_settings(ui, items, scene, flow);
        }
    }

    /// Значение одного слоя сохраняет прежнюю проверку черновика и привязки.
    pub(super) fn layout_input(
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

    /// Меняем только одно поле или промежуток, остальные стороны у каждого слоя остаются своими.
    fn spacing_field(&mut self, ui: &mut Ui, items: &[&Item], slot: Slot, key: &str) {
        let changed = ui
            .horizontal(|ui| {
                ui.colored_label(self.colors.dim, key);
                self.selected_layout_input(ui, items, key, Some(slot), |layer| {
                    let mut settings = *layer.layout.settings()?;
                    slot.spacing(&mut settings).copied()
                })
            })
            .inner;
        let Some(text) = changed else {
            return;
        };
        let Some(value) = pixels(&text) else {
            self.error = Some("Укажи отступ от 0 до 100 000 пикселей".into());
            return;
        };
        let operations: Vec<_> = items
            .iter()
            .filter_map(|item| {
                let layer = &item.layer;
                let mut next = layer.layout.clone();
                let field = slot.spacing(next.settings_mut()?)?;
                if value.to_bits() == field.to_bits() {
                    return None;
                }
                *field = value;
                Some(self.layout_edit(layer, next, Some(slot)))
            })
            .collect();
        self.edit("Изменить отступ", operations, After::Stay);
    }

    /// Отдельное поле инспектора использует то же сохранение токенов, что и жест на холсте.
    fn layout_edit(&self, layer: &Layer, next: Layout, edited: Option<Slot>) -> Operation {
        self.spacing_edit(layer, next, edited.as_slice())
    }

    /// Для нетронутых привязок возвращает исходные числа до подстановки активной темы.
    pub(crate) fn spacing_edit(
        &self,
        layer: &Layer,
        mut next: Layout,
        edited: &[Slot],
    ) -> Operation {
        let mut fields = if next.is_free() {
            keep_computed_size(layer, Sizing::Hug)
        } else {
            Properties::default()
        };
        let spacing = |slot: &Slot| {
            matches!(
                Attribute::for_slot(*slot),
                Attribute::LayoutPadding | Attribute::LayoutGap
            )
        };
        if (layer.bindings.keys().any(spacing) || layer.component.source().is_some())
            && let Some(raw) = self.view.state.document.layer(&layer.id)
        {
            let inherited = self.view.components.layout(raw);
            let mut bindings = raw.bindings.clone();
            bindings.retain(|slot, _| !spacing(slot));
            let mut stored = inherited.settings().copied();
            if let Some(settings) = next.settings_mut() {
                for (&slot, binding) in &layer.bindings {
                    if !edited.contains(&slot)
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
