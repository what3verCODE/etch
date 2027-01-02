//! Свойства ячеек принадлежат сетке, в том числе когда в области пока нет слоя.
use super::{Cell, Layout};
use crate::document::{Axis, Bounds, Layer};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use taffy::prelude::{Line, Style, TaffyTree, line, span};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GridDirection {
    #[default]
    Row,
    Column,
}

impl GridDirection {
    /// Возвращает ключ для чтения ячеек по выбранной оси.
    #[must_use]
    pub const fn order(self, cell: Cell) -> (i16, i16) {
        match self {
            Self::Row => (cell.row, cell.column),
            Self::Column => (cell.column, cell.row),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GridPosition {
    Auto,
    Manual,
    Area,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GridCell {
    pub cell: Cell,
    pub position: GridPosition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_name: Option<String>,
}

impl GridCell {
    /// При смене направления содержимое может поменяться только у одиночной автоматической ячейки.
    #[must_use]
    pub fn flows(&self) -> bool {
        self.position == GridPosition::Auto && self.cell.column_span == 1 && self.cell.row_span == 1
    }
}

impl Cell {
    /// Адрес и размеры задаются целыми числами, отсчёт начинается с единицы.
    #[must_use]
    pub fn is_valid(self) -> bool {
        (1..=256).contains(&self.row)
            && (1..=256).contains(&self.column)
            && (1..=256).contains(&self.row_span)
            && (1..=256).contains(&self.column_span)
    }

    /// Проверяет принадлежность позиции прямоугольной области.
    #[must_use]
    pub const fn contains(self, row: i16, column: i16) -> bool {
        self.row <= row
            && row < self.row.saturating_add_unsigned(self.row_span)
            && self.column <= column
            && column < self.column.saturating_add_unsigned(self.column_span)
    }

    /// Явную позицию применяем и к занятым, и к зарезервированным областям.
    pub(super) fn place(self, style: &mut Style) {
        style.grid_column = Line {
            start: line(self.column),
            end: span(self.column_span),
        };
        style.grid_row = Line {
            start: line(self.row),
            end: span(self.row_span),
        };
    }
}

/// Координаты треков и назначения, вычисленные для уже спроецированной доски.
pub struct GridGeometry<'a> {
    columns: Vec<Line<f32>>,
    rows: Vec<Line<f32>>,
    cells: &'a [GridCell],
    pub placements: Vec<Option<Cell>>,
}

impl Layer {
    /// Возвращает фактические границы треков с учётом зазоров, выравнивания и размеров содержимого.
    #[must_use]
    pub fn grid_geometry(&self) -> Option<GridGeometry<'_>> {
        let Layout::Grid {
            settings, cells, ..
        } = &self.layout
        else {
            return None;
        };
        let computed = super::compute(self, settings).ok()?;
        let taffy::DetailedLayoutInfo::Grid(grid) =
            computed.tree.detailed_layout_info(computed.root)
        else {
            return None;
        };
        let mut placements: Vec<_> = self
            .children()
            .iter()
            .map(|child| child.item.cell.filter(|_| !child.item.absolute))
            .collect();
        for ((index, _), item) in computed.nodes.iter().zip(&grid.items) {
            let cell = Cell {
                column: i16::try_from(item.column_start).ok()?,
                row: i16::try_from(item.row_start).ok()?,
                column_span: item.column_end.checked_sub(item.column_start)?,
                row_span: item.row_end.checked_sub(item.row_start)?,
            };
            placements[*index] = cell.is_valid().then_some(cell);
        }
        let mut rows = grid.rows.positions.clone();
        if rows.is_empty() {
            // До первого ребёнка неявная строка не имеет собственной высоты.
            let start = settings.padding.top;
            rows.push(Line {
                start,
                end: (self.bounds.height - settings.padding.bottom).max(start),
            });
        }
        Some(GridGeometry {
            columns: grid.columns.positions.clone(),
            rows,
            cells,
            placements,
        })
    }
}

impl GridGeometry<'_> {
    /// Интервалы в локальных координатах доски включают неявные треки и пропускают зазоры.
    pub fn tracks(&self, axis: Axis) -> impl ExactSizeIterator<Item = (f32, f32)> + '_ {
        let lines = match axis {
            Axis::X => &self.columns,
            Axis::Y => &self.rows,
        };
        lines.iter().map(|line| (line.start, line.end))
    }

    /// Указатель в промежутке относится к ближайшему краю соседних треков.
    #[must_use]
    pub fn hit(&self, (x, y): (f32, f32)) -> Option<(Cell, Bounds)> {
        let nearest = |tracks: &[Line<f32>], point: f32| {
            let distance = |track: &Line<f32>| (track.start - point).max(point - track.end).max(0.);
            let (index, _) = tracks
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))?;
            i16::try_from(index + 1).ok()
        };
        let row = nearest(&self.rows, y)?;
        let column = nearest(&self.columns, x)?;
        let cell = self.cell(row, column)?;
        let extent = |tracks: &[Line<f32>], start: i16, span: u16| {
            let index = usize::try_from(start - 1).ok()?;
            let first = tracks.get(index)?.start;
            let last = tracks.get(index + usize::from(span) - 1)?.end;
            Some((first, (last - first).max(0.)))
        };
        let (left, width) = extent(&self.columns, cell.column, cell.column_span)?;
        let (top, height) = extent(&self.rows, cell.row, cell.row_span)?;
        Some((cell, Bounds::new(left, top, width, height)))
    }

    /// Объединённая область занимает несколько треков, но даёт единственное место для вставки.
    fn cell(&self, row: i16, column: i16) -> Option<Cell> {
        let single = Cell {
            row,
            column,
            column_span: 1,
            row_span: 1,
        };
        if !single.is_valid() {
            return None;
        }
        Some(
            self.cells
                .iter()
                .map(|slot| slot.cell)
                .chain(self.placements.iter().flatten().copied())
                .find(|candidate| candidate.contains(row, column))
                .unwrap_or(single),
        )
    }

    /// Первое место нужно, если при сдвиге к концу осталось свободное место перед указателем.
    #[must_use]
    pub fn first(&self) -> Option<Cell> {
        self.cell(1, 1)
    }

    /// Добавляем одну колонку при заполнении по строкам или строку при заполнении по колонкам.
    #[must_use]
    pub fn extension(&self, direction: GridDirection) -> Option<Cell> {
        let mut address = Cell {
            row: 1,
            column: 1,
            column_span: 1,
            row_span: 1,
        };
        match direction {
            GridDirection::Row => {
                address.column = i16::try_from(self.columns.len().checked_add(1)?).ok()?;
            }
            GridDirection::Column => {
                address.row = i16::try_from(self.rows.len().checked_add(1)?).ok()?;
            }
        }
        address.is_valid().then_some(address)
    }

    /// Пропускает продолжения областей при сдвиге карточек вдоль потока.
    #[must_use]
    pub fn next(&self, cell: Cell, direction: GridDirection) -> Option<Cell> {
        let (mut line, mut offset) = direction.order(cell);
        let (lines, count) = match direction {
            GridDirection::Row => (self.rows.len(), self.columns.len()),
            GridDirection::Column => (self.columns.len(), self.rows.len()),
        };
        loop {
            offset = offset.checked_add(1)?;
            if usize::try_from(offset).ok()? > count {
                line = line.checked_add(1)?;
                offset = 1;
            }
            if usize::try_from(line).ok()? > lines {
                return None;
            }
            let (row, column) = match direction {
                GridDirection::Row => (line, offset),
                GridDirection::Column => (offset, line),
            };
            let next = self.cell(row, column)?;
            if next.row == row && next.column == column {
                return Some(next);
            }
        }
    }
}

/// Адрес начала области должен быть уникален в пределах сетки.
pub(super) fn valid_cells(cells: &[GridCell]) -> bool {
    let mut seen = HashSet::new();
    cells.len() <= 256 * 256
        && cells.iter().all(|slot| {
            slot.cell.is_valid()
                && seen.insert((slot.cell.row, slot.cell.column))
                && slot.area_name.as_ref().is_none_or(|name| {
                    name.chars().count() <= 256 && !name.contains(char::is_control)
                })
        })
}

/// Пустые ручные области участвуют в авторазмещении только при наличии свободных детей.
pub(super) fn reserve(
    layer: &Layer,
    tree: &mut TaffyTree<()>,
    ids: &mut Vec<taffy::NodeId>,
) -> Result<(), String> {
    let Layout::Grid { cells, .. } = &layer.layout else {
        return Ok(());
    };
    if cells.is_empty()
        || !layer
            .children()
            .iter()
            .any(|child| !child.hidden && !child.item.absolute && child.item.cell.is_none())
    {
        return Ok(());
    }
    let occupied: HashSet<_> = layer
        .children()
        .iter()
        .filter(|child| !child.hidden && !child.item.absolute)
        .filter_map(|child| child.item.cell)
        .collect();
    for slot in cells {
        if !slot.flows() && !occupied.contains(&slot.cell) {
            let mut style = Style::default();
            slot.cell.place(&mut style);
            ids.push(tree.new_leaf(style).map_err(|error| error.to_string())?);
        }
    }
    Ok(())
}
