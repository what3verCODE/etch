use super::{choice, common, optional_alignment, pixels, self_alignments};
use crate::{After, Editor};
use eframe::egui::Ui;
use etch_core::{
    document::Layer,
    edit::{Operation, Properties},
    layout::{Cell, ItemLayout, Layout, Sizing},
    scene::{Item, Scene},
};
use std::collections::{BTreeMap, HashMap};

/// При выходе из потока сохраняем рамку, но оставляем режимы осей для возврата к раскладке.
fn set_item(layer: &Layer, item: ItemLayout) -> Operation {
    let pin = item.absolute && !layer.item.absolute;
    let width = (pin || item.width == Sizing::Fixed) && layer.item.width != Sizing::Fixed;
    let height = (pin || item.height == Sizing::Fixed) && layer.item.height != Sizing::Fixed;
    let bounds = layer.bounds;
    Operation::set(
        layer.id.clone(),
        Properties {
            item: Some(item),
            x: pin.then_some(bounds.x),
            y: pin.then_some(bounds.y),
            width: width.then_some(bounds.width),
            height: height.then_some(bounds.height),
            ..Properties::default()
        },
    )
}

/// Вдоль потока достаточно одного Fill. Поперёк требуется заполнение всей строки или колонки.
fn depends_on_fill(
    board: &Layer,
    mut items: impl Iterator<Item = ItemLayout> + Clone,
) -> (bool, bool) {
    let Layout::Flex { direction, .. } = &board.layout else {
        return (false, false);
    };
    (
        direction.horizontal() || items.clone().all(|l| l.width == Sizing::Fill),
        !direction.horizontal() || items.all(|l| l.height == Sizing::Fill),
    )
}

/// Сохраняет независимую ось и остальные локальные свойства при фиксации размера соседа.
fn freeze(layer: &Layer, mode: Sizing, width: bool, height: bool) -> Option<Operation> {
    let mut item = layer.item;
    if width && item.width == mode {
        item.width = Sizing::Fixed;
    }
    if height && item.height == mode {
        item.height = Sizing::Fixed;
    }
    (item != layer.item).then(|| set_item(layer, item))
}

/// Все выбранные соседи участвуют в проверке родителя уже с новыми режимами заполнения.
fn item_edits(scene: &Scene, changes: &[(&Item, ItemLayout)]) -> Vec<Operation> {
    let mut edits = Vec::with_capacity(changes.len());
    let mut fill = HashMap::new();
    let mut parents = BTreeMap::<usize, (bool, bool)>::new();
    for &(selected, item) in changes {
        let layer = &selected.layer;
        edits.push(set_item(layer, item));
        if item.absolute {
            continue;
        }
        let switched_to = |mode| {
            (
                item.width != layer.item.width && item.width == mode,
                item.height != layer.item.height && item.height == mode,
            )
        };
        let (width, height) = switched_to(Sizing::Hug);
        if width || height {
            let flow = layer.children().iter().filter(|child| !child.item.absolute);
            let (x, y) = depends_on_fill(layer, flow.clone().map(|child| child.item));
            edits.extend(
                flow.filter_map(|child| freeze(child, Sizing::Fill, x && width, y && height)),
            );
        }
        let (width, height) = switched_to(Sizing::Fill);
        if let Some(parent) = selected.parent
            && (width || height)
        {
            fill.insert(layer.id.as_str(), item);
            let axes = parents.entry(parent).or_default();
            axes.0 |= width;
            axes.1 |= height;
        }
    }
    for (index, (width, height)) in parents {
        let parent = &scene.items[index].layer;
        let items = parent
            .children()
            .iter()
            .map(|child| fill.get(child.id.as_str()).copied().unwrap_or(child.item));
        let (x, y) = depends_on_fill(parent, items);
        edits.extend(freeze(parent, Sizing::Hug, x && width, y && height));
    }
    edits
}

impl Editor {
    /// Сначала проверяем всю правку. Слой с уже выбранным значением не получает переопределение.
    pub(super) fn change_items(
        &mut self,
        scene: &Scene,
        items: &[&Item],
        update: impl Fn(&mut ItemLayout),
    ) {
        let changes: Vec<_> = items
            .iter()
            .filter_map(|&item| {
                let mut next = item.layer.item;
                update(&mut next);
                (next != item.layer.item).then_some((item, next))
            })
            .collect();
        if changes.is_empty() {
            return;
        }
        if changes.iter().any(|(_, item)| !item.is_valid()) {
            self.error = Some("Проверь пределы размеров, отступы и координаты ячейки".into());
            return;
        }
        let label = if items.len() == 1 {
            "Свойства слоя"
        } else {
            "Свойства выделения"
        };
        self.edit(label, item_edits(scene, &changes), After::Stay);
    }

    /// Пустое поле возвращает порядок наложения соседей, заданный раскладкой.
    pub(super) fn stacking(&mut self, ui: &mut Ui, items: &[&Item], scene: &Scene) {
        ui.horizontal(|ui| {
            ui.label("Z-index").on_hover_text(
                "Слои с большим значением отображаются поверх соседних. Очисти поле для сброса.",
            );
            let Some(value) =
                self.selected_layout_input(ui, items, "Z-index", None, |layer| layer.item.z_index)
            else {
                return;
            };
            let index = if value.trim().is_empty() {
                None
            } else if let Ok(index) = value.trim().parse() {
                Some(index)
            } else {
                self.error = Some("В поле «Z-index» укажи целое число".into());
                return;
            };
            self.change_items(scene, items, |item| item.z_index = index);
        });
    }

    /// Адрес и выравнивание внутри ячейки редактируются у отдельного ребёнка сетки.
    fn alignment(&mut self, ui: &mut Ui, items: &[&Item], scene: &Scene) {
        let parent = |item: &Item| item.parent.map(|p| &scene.items[p].layer.layout);
        if let [selected] = items
            && matches!(parent(selected), Some(Layout::Grid { .. }))
        {
            let mut item = selected.layer.item;
            self.cell_controls(ui, selected, &mut item.cell);
            ui.add_enabled_ui(item.width != Sizing::Fill, |ui| {
                optional_alignment(ui, "В ячейке по X", &mut item.justify);
            });
            ui.add_enabled_ui(item.height != Sizing::Fill, |ui| {
                optional_alignment(ui, "В ячейке по Y", &mut item.align);
            });
            if selected.layer.item != item {
                self.change_items(scene, items, |next| *next = item);
            }
            return;
        }
        if !items
            .iter()
            .all(|l| matches!(parent(l), Some(Layout::Flex { .. })))
        {
            return;
        }
        let enabled = items.iter().all(|l| {
            let column =
                matches!(parent(l),Some(Layout::Flex{direction,..}) if !direction.horizontal());
            let cross = if column {
                l.layer.item.width
            } else {
                l.layer.item.height
            };
            cross != Sizing::Fill
        });
        let current = common(items, |l| l.layer.item.align);
        let options = self_alignments(false);
        let next = ui
            .add_enabled_ui(enabled, |ui| {
                choice(ui, "Выровнять слой", current, &options)
            })
            .inner;
        if let Some(value) = next {
            self.change_items(scene, items, |item| item.align = value);
        }
    }

    /// Пределы размеров видны только по общей оси заполнения.
    pub(super) fn item_settings(
        &mut self,
        ui: &mut Ui,
        items: &[&Item],
        scene: &Scene,
        flow: bool,
    ) {
        if flow {
            self.alignment(ui, items, scene);
        }
        let width = items
            .iter()
            .all(|item| item.layer.item.width == Sizing::Fill);
        let height = items
            .iter()
            .all(|item| item.layer.item.height == Sizing::Fill);
        if width || height {
            ui.label("Пределы размеров");
            ui.columns(2, |cols| {
                if width {
                    self.limit(&mut cols[0], items, scene, "Мин. ширина", |item| {
                        &mut item.min_width
                    });
                    self.limit(
                        &mut cols[1],
                        items,
                        scene,
                        "Макс. ширина",
                        |item| &mut item.max_width,
                    );
                }
                if height {
                    self.limit(&mut cols[0], items, scene, "Мин. высота", |item| {
                        &mut item.min_height
                    });
                    self.limit(
                        &mut cols[1],
                        items,
                        scene,
                        "Макс. высота",
                        |item| &mut item.max_height,
                    );
                }
            });
            ui.weak("Очисти поле, чтобы снять ограничение.");
        }
        if !flow {
            return;
        }
        ui.label("Внешние отступы");
        ui.columns(2, |cols| {
            self.margin(
                &mut cols[0],
                items,
                scene,
                "Слева",
                "Отступ слева",
                |item| &mut item.margin.left,
            );
            self.margin(
                &mut cols[1],
                items,
                scene,
                "Справа",
                "Отступ справа",
                |item| &mut item.margin.right,
            );
            self.margin(
                &mut cols[0],
                items,
                scene,
                "Сверху",
                "Отступ сверху",
                |item| &mut item.margin.top,
            );
            self.margin(
                &mut cols[1],
                items,
                scene,
                "Снизу",
                "Отступ снизу",
                |item| &mut item.margin.bottom,
            );
        });
    }

    /// Очищенное ограничение возвращает прежнее заполнение без предела.
    fn limit(
        &mut self,
        ui: &mut Ui,
        items: &[&Item],
        scene: &Scene,
        key: &str,
        field: fn(&mut ItemLayout) -> &mut Option<f32>,
    ) {
        ui.colored_label(self.colors.dim, key);
        let Some(value) = self.selected_layout_input(ui, items, key, None, |layer| {
            let mut item = layer.item;
            *field(&mut item)
        }) else {
            return;
        };
        let limit = if value.trim().is_empty() {
            None
        } else if let Ok(number) = value.trim().replace(',', ".").parse::<f32>()
            && (0.0..=1_000_000.).contains(&number)
        {
            Some(number)
        } else {
            self.error = Some(format!("В поле «{key}» укажи размер до 1 000 000 пикселей"));
            return;
        };
        self.change_items(scene, items, |item| *field(item) = limit);
    }

    /// Правка одного внешнего отступа не выравнивает прочие поля выделения.
    fn margin(
        &mut self,
        ui: &mut Ui,
        items: &[&Item],
        scene: &Scene,
        label: &str,
        key: &str,
        field: fn(&mut ItemLayout) -> &mut f32,
    ) {
        ui.horizontal(|ui| {
            ui.colored_label(self.colors.dim, label);
            if let Some(text) = self.selected_layout_input(ui, items, key, None, |layer| {
                let mut item = layer.item;
                Some(*field(&mut item))
            }) {
                if let Some(number) = pixels(&text) {
                    self.change_items(scene, items, |item| *field(item) = number);
                } else {
                    self.error = Some("Укажи отступ от 0 до 100 000 пикселей".into());
                }
            }
        });
    }

    fn cell_controls(&mut self, ui: &mut Ui, item: &Item, current: &mut Option<Cell>) {
        let mut manual = current.is_some();
        if ui
            .checkbox(&mut manual, "Задать ячейку")
            .on_hover_text("Без привязки сетка сама размещает слой")
            .changed()
        {
            *current = manual.then_some(Cell {
                column: 1,
                row: 1,
                column_span: 1,
                row_span: 1,
            });
        }
        let Some(cell) = current else { return };
        ui.columns(2, |cols| {
            self.coordinate(&mut cols[0], item, "Колонка", &mut cell.column);
            self.coordinate(&mut cols[1], item, "Строка", &mut cell.row);
            self.coordinate(&mut cols[0], item, "Колонок", &mut cell.column_span);
            self.coordinate(&mut cols[1], item, "Строк", &mut cell.row_span);
        });
    }

    fn coordinate<T: ToString + TryFrom<u16>>(
        &mut self,
        ui: &mut Ui,
        item: &Item,
        key: &str,
        current: &mut T,
    ) {
        ui.colored_label(self.colors.dim, key);
        if let Some(text) = self.layout_input(ui, item, key, &current.to_string(), None) {
            if let Ok(number) = text.trim().parse::<u16>()
                && (1..=256).contains(&number)
                && let Ok(value) = T::try_from(number)
            {
                *current = value;
            } else {
                self.error = Some(format!("В поле «{key}» укажи целое число от 1 до 256"));
            }
        }
    }
}
