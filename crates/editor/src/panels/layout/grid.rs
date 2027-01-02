use crate::{After, Editor};
use eframe::egui::{self, Ui};
use etch_core::{
    document::Layer,
    edit::{Operation, Properties},
    layout::{Cell, GridCell, GridPosition, Layout, Track},
    scene::Item,
};

/// Смена оси перераспределяет только одиночные автоматические ячейки, без перестановки дерева.
pub(super) fn reflow(layer: &Layer, next: &Layout) -> Vec<Operation> {
    let (
        Layout::Grid {
            direction: from,
            cells,
            ..
        },
        Layout::Grid { direction: to, .. },
    ) = (&layer.layout, next)
    else {
        return vec![];
    };
    if from == to {
        return vec![];
    }
    let mut slots: Vec<_> = cells
        .iter()
        .filter(|slot| slot.flows())
        .map(|slot| slot.cell)
        .collect();
    let occupied: std::collections::HashMap<_, _> = layer
        .children()
        .iter()
        .filter(|child| !child.item.absolute)
        .filter_map(|child| Some((child.item.cell?, child)))
        .collect();
    slots.sort_unstable_by_key(|cell| from.order(*cell));
    let mut destinations = slots.clone();
    destinations.sort_unstable_by_key(|cell| to.order(*cell));
    slots
        .into_iter()
        .filter_map(|cell| occupied.get(&cell))
        .zip(destinations)
        .filter_map(|(child, cell)| {
            let mut item = child.item;
            if item.cell == Some(cell) {
                return None;
            }
            item.cell = Some(cell);
            Some(Operation::set(
                child.id.clone(),
                Properties {
                    item: Some(item),
                    ..Properties::default()
                },
            ))
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Axis {
    Column,
    Row,
}

impl Axis {
    const fn title(self) -> &'static str {
        match self {
            Self::Column => "Колонки",
            Self::Row => "Строки",
        }
    }

    const fn singular(self) -> &'static str {
        match self {
            Self::Column => "Колонка",
            Self::Row => "Строка",
        }
    }

    const fn minimum(self) -> usize {
        match self {
            Self::Column => 1,
            Self::Row => 0,
        }
    }

    fn after_removal(self, mut cell: Cell, index: usize) -> Option<Cell> {
        let (start, span) = match self {
            Self::Column => (&mut cell.column, &mut cell.column_span),
            Self::Row => (&mut cell.row, &mut cell.row_span),
        };
        let first = usize::try_from(*start).ok()?.checked_sub(1)?;
        if index < first {
            *start -= 1;
        } else if index < first + usize::from(*span) {
            if *span == 1 {
                return None;
            }
            *span -= 1;
        }
        Some(cell)
    }
}

fn display(track: Track) -> String {
    match track {
        Track::Auto => "auto".into(),
        Track::Pixels { value } => format!("{value}px"),
        Track::Fraction { value } => format!("{value}fr"),
        Track::Percent { value } => format!("{value}%"),
    }
}

fn parse(input: &str, previous: Track) -> Option<Track> {
    let text = input.trim().to_ascii_lowercase();
    if text == "auto" {
        return Some(Track::Auto);
    }
    let fallback = match previous {
        Track::Fraction { .. } => "fr",
        Track::Percent { .. } => "%",
        Track::Pixels { .. } | Track::Auto => "px",
    };
    let (number, unit) = ["px", "fr", "%"]
        .into_iter()
        .find_map(|unit| text.strip_suffix(unit).map(|value| (value, unit)))
        .unwrap_or((text.as_str(), fallback));
    let value = number.trim().replace(',', ".").parse::<f32>().ok()?;
    let result = match unit {
        "fr" => Track::Fraction { value },
        "%" => Track::Percent { value },
        _ => Track::Pixels { value },
    };
    result.is_valid().then_some(result)
}

#[derive(Clone, Copy)]
enum Change {
    Add,
    Remove(usize),
    Set(usize, Track),
}

impl Editor {
    /// Имя и режим принадлежат ячейке контейнера. Перемещение ребёнка освобождает область.
    pub(super) fn grid_position(&mut self, ui: &mut Ui, child: &Item, board: &Item, cell: Cell) {
        let Layout::Grid { cells, .. } = &board.layer.layout else {
            return;
        };
        let same = |slot: &GridCell| slot.cell.column == cell.column && slot.cell.row == cell.row;
        let mut slot = cells
            .iter()
            .find(|slot| same(slot))
            .cloned()
            .unwrap_or(GridCell {
                cell,
                position: GridPosition::Manual,
                area_name: None,
            });
        let previous = slot.clone();
        let mut choices = vec![
            (GridPosition::Manual, "Вручную"),
            (GridPosition::Area, "Именованная"),
        ];
        if cell.column_span == 1 && cell.row_span == 1 {
            choices.insert(0, (GridPosition::Auto, "В потоке"));
        }
        super::choose(ui, "Режим ячейки", &mut slot.position, &choices);
        if slot.position == GridPosition::Area {
            ui.label("Имя области");
            let current = slot.area_name.as_deref().unwrap_or_default();
            if let Some(value) = self.layout_input(ui, child, "Имя области", current, None)
            {
                let name = value.trim();
                if name.chars().count() > 256 || name.contains(char::is_control) {
                    self.error =
                        Some("Имя области должно быть в одну строку, до 256 символов".into());
                    return;
                }
                slot.area_name = (!name.is_empty()).then(|| name.to_owned());
            }
        } else if previous.position != slot.position {
            slot.area_name = None;
        }
        if slot == previous {
            return;
        }
        slot.cell = cell;
        let mut layout = board.layer.layout.clone();
        let Layout::Grid { cells, .. } = &mut layout else {
            return;
        };
        if let Some(current) = cells.iter_mut().find(|slot| same(slot)) {
            *current = slot;
        } else {
            cells.push(slot);
        }
        self.change_layout(&board.layer, layout);
    }

    pub(super) fn track_controls(
        &mut self,
        ui: &mut Ui,
        item: &Item,
        columns: &[Track],
        rows: &[Track],
    ) {
        if self.canvas.grid.is_none() && ui.button("Редактировать сетку").clicked()
        {
            self.open_grid(item);
        }
        for (axis, tracks) in [(Axis::Column, columns), (Axis::Row, rows)] {
            if let Some(change) = self.track_list(ui, item, axis, tracks) {
                self.commit_track(item, axis, change);
            }
        }
        ui.weak("Размеры в px, %, fr или auto");
    }

    fn track_list(
        &mut self,
        ui: &mut Ui,
        item: &Item,
        axis: Axis,
        tracks: &[Track],
    ) -> Option<Change> {
        let mut change = None;
        ui.horizontal(|ui| {
            ui.label(format!("{}   {}", axis.title(), tracks.len()));
            let label = match axis {
                Axis::Column => "Добавить колонку",
                Axis::Row => "Добавить строку",
            };
            if ui
                .add_enabled(tracks.len() < 256, egui::Button::new(label).small())
                .clicked()
            {
                change = Some(Change::Add);
            }
        });
        if tracks.is_empty() {
            return change;
        }
        let height = 32.;
        egui::ScrollArea::vertical()
            .id_salt((&item.layer.id, axis.title()))
            .max_height(155.)
            .auto_shrink([false, true])
            .show_rows(ui, height, tracks.len(), |ui, range| {
                for index in range {
                    let track = tracks[index];
                    ui.push_id((axis.title(), index), |ui| {
                        ui.horizontal(|ui| {
                            let key = format!("{} {}", axis.singular(), index + 1);
                            ui.colored_label(self.colors.dim, format!("{}", index + 1));
                            let space = (ui.available_width() - 70.).max(60.);
                            ui.allocate_ui(egui::vec2(space, height), |ui| {
                                ui.set_width(space);
                                if let Some(value) =
                                    self.layout_input(ui, item, &key, &display(track), None)
                                {
                                    match parse(&value, track) {
                                        Some(next) if next != track => {
                                            change = Some(Change::Set(index, next));
                                        }
                                        Some(_) => {}
                                        None => {
                                            self.error = Some(format!(
                                                "«{key}» — введи 100px, 20%, 1fr или auto"
                                            ));
                                        }
                                    }
                                }
                            });
                            ui.menu_button("▾", |ui| {
                                for next in [
                                    Track::Pixels { value: 100. },
                                    Track::Percent { value: 20. },
                                    Track::Fraction { value: 1. },
                                    Track::Auto,
                                ] {
                                    if ui.button(display(next)).clicked() {
                                        if next != track {
                                            change = Some(Change::Set(index, next));
                                        }
                                        ui.close();
                                    }
                                }
                            });
                            let label = match axis {
                                Axis::Column => format!("Удалить колонку {}", index + 1),
                                Axis::Row => format!("Удалить строку {}", index + 1),
                            };
                            let remove = ui
                                .add_enabled(tracks.len() > axis.minimum(), egui::Button::new("−"))
                                .on_hover_text(&label);
                            remove.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::Role::Button,
                                    remove.enabled(),
                                    &label,
                                )
                            });
                            if remove.clicked() {
                                change = Some(Change::Remove(index));
                            }
                        });
                    });
                }
            });
        change
    }

    fn commit_track(&mut self, item: &Item, axis: Axis, change: Change) {
        let layer = &item.layer;
        let mut layout = layer.layout.clone();
        let Layout::Grid {
            columns,
            rows,
            cells,
            ..
        } = &mut layout
        else {
            return;
        };
        let tracks = match axis {
            Axis::Column => columns,
            Axis::Row => rows,
        };
        match change {
            Change::Set(index, track) => tracks[index] = track,
            Change::Add => tracks.push(Track::Fraction { value: 1. }),
            Change::Remove(index) => {
                tracks.remove(index);
                cells.retain_mut(|slot| {
                    let Some(address) = axis.after_removal(slot.cell, index) else {
                        return false;
                    };
                    slot.cell = address;
                    true
                });
            }
        }
        let mut operations = vec![self.layout_edit(layer, layout, None)];
        if let Change::Remove(index) = change {
            for child in layer.children() {
                let Some(cell) = child.item.cell else {
                    continue;
                };
                let next = axis.after_removal(cell, index);
                if next != Some(cell) {
                    let mut placement = child.item;
                    placement.cell = next;
                    operations.push(Operation::set(
                        child.id.clone(),
                        Properties {
                            item: Some(placement),
                            ..Properties::default()
                        },
                    ));
                }
            }
        }
        self.edit("Изменить сетку", operations, After::Stay);
    }
}
