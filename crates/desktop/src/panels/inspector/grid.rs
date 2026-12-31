use super::{Editor, Inspector, Item, Properties, Ui, decimal};
use crate::panels::layout::choose;
use etch_core::grid::{Align, Bands, Grid, Square};
use std::str::FromStr;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Square,
    Column,
    Row,
}

struct Controls<'a> {
    inspector: &'a mut Inspector,
    item: &'a Item,
    revision: u64,
    problem: Option<&'static str>,
}

const CHANGED: &str = "Сетки доски уже изменились. Проверь новые значения.";

impl Controls<'_> {
    fn input(&mut self, ui: &mut Ui, label: &str, value: &str) -> Option<String> {
        ui.horizontal(|ui| {
            ui.weak(label);
            let draft = self.inspector.entry(
                ui,
                (&self.item.layer.id, label),
                Some(value),
                self.revision,
                &[self.item],
            )?;
            if self.revision != draft.base
                && draft
                    .layers
                    .first()
                    .is_none_or(|old| old.grids != self.item.layer.grids)
            {
                self.problem = Some(CHANGED);
                return None;
            }
            Some(draft.value.trim().trim_end_matches('%').replace(',', "."))
        })
        .inner
    }

    fn number(&mut self, ui: &mut Ui, label: &str, value: &mut f32) {
        if let Some(input) = self.input(ui, label, &decimal(*value)) {
            if let Ok(parsed) = input.parse() {
                *value = parsed;
            } else {
                self.problem = Some("Укажи число для сетки");
            }
        }
    }

    fn optional<T: FromStr>(
        &mut self,
        ui: &mut Ui,
        label: &str,
        current: Option<&str>,
        target: &mut Option<T>,
    ) {
        let Some(value) = self.input(ui, label, current.unwrap_or("Авто")) else {
            return;
        };
        if value.is_empty() || value.eq_ignore_ascii_case("auto") || value.to_lowercase() == "авто"
        {
            *target = None;
        } else if let Ok(parsed) = value.parse() {
            *target = Some(parsed);
        } else {
            self.problem = Some("Проверь число или оставь поле пустым для автоматического расчёта");
        }
    }

    fn bands(&mut self, ui: &mut Ui, bands: &mut Bands, rows: bool) {
        let length = if rows {
            self.item.bounds.height
        } else {
            self.item.bounds.width
        };
        self.optional(
            ui,
            "Количество",
            bands.size.map(|n| n.to_string()).as_deref(),
            &mut bands.size,
        );
        if bands.size.is_none() && bands.item_length.is_none() {
            let space = bands.margin.mul_add(-2., length);
            bands.item_length = Some((bands.gutter.mul_add(-11., space) / 12.).max(1.));
        }
        let label = if rows {
            "Высота строки"
        } else {
            "Ширина колонки"
        };
        self.optional(
            ui,
            label,
            bands.item_length.map(decimal).as_deref(),
            &mut bands.item_length,
        );
        if bands.item_length.is_none() && bands.size.is_none() {
            bands.size = Bands::default().size;
        }
        self.number(ui, "Интервал сетки", &mut bands.gutter);
        self.number(ui, "Поле сетки", &mut bands.margin);
        choose(
            ui,
            "Позиция",
            &mut bands.align,
            &[
                (Align::Stretch, "Растянуть"),
                (Align::Left, if rows { "Сверху" } else { "Слева" }),
                (Align::Center, "По центру"),
                (Align::Right, if rows { "Снизу" } else { "Справа" }),
            ],
        );
        ui.weak("Пустое поле количества или размера — автоматический расчёт.");
    }

    fn ink(&mut self, ui: &mut Ui, index: usize, color: &mut String, opacity: &mut f32) {
        ui.collapsing("Цвет сетки", |ui| {
            ui.horizontal(|ui| {
                let id = format!("grid-{}-{index}", self.item.layer.id);
                if let Some((base, hex)) = self.inspector.color(ui, &id, color, self.revision) {
                    if base == self.revision {
                        *color = hex;
                    } else {
                        self.problem = Some(CHANGED);
                    }
                }
            });
            let mut percent = *opacity * 100.;
            let current = percent;
            self.number(ui, "Непрозрачность сетки, %", &mut percent);
            if current.to_bits() != percent.to_bits() {
                *opacity = percent / 100.;
            }
        });
    }

    fn grid(&mut self, ui: &mut Ui, index: usize, grid: &mut Grid) -> bool {
        let (old, display) = match grid {
            Grid::Square(square) => (Kind::Square, &mut square.display),
            Grid::Column(bands) => (Kind::Column, &mut bands.display),
            Grid::Row(bands) => (Kind::Row, &mut bands.display),
        };
        let remove = ui
            .horizontal_wrapped(|ui| {
                ui.checkbox(display, "Показать сетку");
                ui.small_button("Убрать сетку").clicked()
            })
            .inner;
        if remove || !*display {
            return remove;
        }
        let mut next = old;
        choose(
            ui,
            "Вид сетки",
            &mut next,
            &[
                (Kind::Square, "Квадраты"),
                (Kind::Column, "Колонки"),
                (Kind::Row, "Строки"),
            ],
        );
        if next != old {
            *grid = match next {
                Kind::Square => Grid::Square(Square::default()),
                Kind::Column => Grid::Column(Bands::default()),
                Kind::Row => Grid::Row(Bands::default()),
            };
        }
        match grid {
            Grid::Square(square) => {
                self.number(ui, "Шаг сетки", &mut square.size);
                self.ink(ui, index, &mut square.color, &mut square.opacity);
            }
            Grid::Column(bands) | Grid::Row(bands) => {
                self.bands(ui, bands, next == Kind::Row);
                self.ink(ui, index, &mut bands.color, &mut bands.opacity);
            }
        }
        false
    }
}

impl Editor {
    pub(super) fn grid_controls(&mut self, ui: &mut Ui, item: &Item) {
        let layer = &item.layer;
        let mut next = layer.grids.clone();
        let mut controls = Controls {
            inspector: &mut self.inspector,
            item,
            revision: self.view.state.revision,
            problem: None,
        };
        ui.horizontal(|ui| {
            ui.weak("СЕТКИ ДОСКИ");
            if next.len() < Grid::MAX_PER_BOARD
                && ui
                    .small_button("+ Сетка")
                    .on_hover_text(
                        "Добавить сетку для дизайна. В просмотре и экспорте её не будет.",
                    )
                    .clicked()
            {
                next.push(Grid::Square(Square::default()));
            }
        });
        if next.is_empty() {
            return;
        }
        if item.transform.rotation % 360. != 0. {
            ui.weak("На повёрнутой доске сетки и привязка к ним скрыты.");
        } else if !self.preferences.guides.visible
            && ui.small_button("Показать сетки и направляющие").clicked()
        {
            self.preferences.guides.visible = true;
        }
        let mut removed = None;
        for (index, grid) in next.iter_mut().enumerate() {
            ui.push_id(("board-grid", &layer.id, index), |ui| {
                ui.separator();
                if controls.grid(ui, index, grid) {
                    removed = Some(index);
                }
            });
        }
        if let Some(index) = removed {
            next.remove(index);
        }
        if let Some(message) = controls.problem {
            self.flash(message);
        } else if !next.iter().all(Grid::valid) {
            self.flash("Проверь шаг, количество, поля, интервалы, цвет и непрозрачность сетки");
        } else if next != layer.grids {
            self.set(
                &layer.id,
                Properties {
                    grids: Some(next),
                    ..Properties::default()
                },
            );
        }
    }
}
