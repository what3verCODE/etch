use crate::{After, Editor};
use eframe::egui::{self, Ui};
use etch_core::{
    edit::{Operation, Properties},
    layout::{Cell, Layout, Track},
    scene::Item,
};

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
    pub(super) fn track_controls(
        &mut self,
        ui: &mut Ui,
        item: &Item,
        columns: &[Track],
        rows: &[Track],
    ) {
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
        let Layout::Grid { columns, rows, .. } = &mut layout else {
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
