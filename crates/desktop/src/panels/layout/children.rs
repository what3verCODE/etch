use super::{optional_alignment, pixels};
use crate::Editor;
use eframe::egui::Ui;
use etch_core::{
    layout::{Cell, ItemLayout, Layout, Sizing},
    scene::Item,
};

impl Editor {
    pub(super) fn item_settings(
        &mut self,
        ui: &mut Ui,
        selected: &Item,
        parent: &Layout,
        item: &mut ItemLayout,
    ) {
        let grid = matches!(parent, Layout::Grid { .. });
        if grid {
            self.cell_controls(ui, selected, &mut item.cell);
            ui.add_enabled_ui(item.width != Sizing::Fill, |ui| {
                optional_alignment(ui, "В ячейке по X", &mut item.justify);
            });
        }
        let horizontal = matches!(parent,Layout::Flex{direction,..} if !direction.horizontal());
        let cross = if horizontal { item.width } else { item.height };
        ui.add_enabled_ui(cross != Sizing::Fill, |ui| {
            optional_alignment(
                ui,
                if grid {
                    "В ячейке по Y"
                } else {
                    "Выровнять слой"
                },
                &mut item.align,
            );
        });
        ui.label("Пределы размеров");
        ui.columns(2, |cols| {
            self.limit(&mut cols[0], selected, "Мин. ширина", &mut item.min_width);
            self.limit(&mut cols[1], selected, "Макс. ширина", &mut item.max_width);
            self.limit(&mut cols[0], selected, "Мин. высота", &mut item.min_height);
            self.limit(&mut cols[1], selected, "Макс. высота", &mut item.max_height);
        });
        ui.weak("Очисти поле, чтобы снять ограничение.");
        ui.label("Внешние отступы");
        ui.columns(2, |cols| {
            self.margin(
                &mut cols[0],
                selected,
                "Слева",
                "Отступ слева",
                &mut item.margin.left,
            );
            self.margin(
                &mut cols[1],
                selected,
                "Справа",
                "Отступ справа",
                &mut item.margin.right,
            );
            self.margin(
                &mut cols[0],
                selected,
                "Сверху",
                "Отступ сверху",
                &mut item.margin.top,
            );
            self.margin(
                &mut cols[1],
                selected,
                "Снизу",
                "Отступ снизу",
                &mut item.margin.bottom,
            );
        });
    }

    fn limit(&mut self, ui: &mut Ui, item: &Item, key: &str, current: &mut Option<f32>) {
        ui.colored_label(self.colors.dim, key);
        let text = current.as_ref().map_or_default(ToString::to_string);
        if let Some(value) = self.layout_input(ui, item, key, &text, None) {
            if value.trim().is_empty() {
                *current = None;
            } else if let Ok(number) = value.trim().replace(',', ".").parse::<f32>()
                && (0.0..=1_000_000.).contains(&number)
            {
                *current = Some(number);
            } else {
                self.error = Some(format!("В поле «{key}» укажи размер до 1 000 000 пикселей"));
            }
        }
    }

    fn margin(&mut self, ui: &mut Ui, item: &Item, label: &str, key: &str, value: &mut f32) {
        ui.horizontal(|ui| {
            ui.colored_label(self.colors.dim, label);
            if let Some(text) = self.layout_input(ui, item, key, &value.to_string(), None) {
                if let Some(number) = pixels(&text) {
                    *value = number;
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
