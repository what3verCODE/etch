//! Изменение порядка и копирование строк и колонок. Номера дорожек начинаются с единицы.
use super::{Cell, Draft, GridPosition, HashSet, INVALID, LIMIT, Slot, Track};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Column,
    Row,
}

impl Axis {
    /// Возвращает первую занятую дорожку в выбранном направлении.
    pub const fn start(self, cell: Cell) -> i16 {
        match self {
            Self::Column => cell.column,
            Self::Row => cell.row,
        }
    }

    /// Последняя дорожка входит в диапазон.
    pub const fn end(self, cell: Cell) -> i16 {
        let span = match self {
            Self::Column => cell.column_span,
            Self::Row => cell.row_span,
        };
        self.start(cell).saturating_add_unsigned(span) - 1
    }

    /// Меняет только одну ось, вторая сохраняет перекрываемые дорожки.
    pub const fn set(self, cell: &mut Cell, start: i16, end: i16) {
        let span = start.abs_diff(end) + 1;
        match self {
            Self::Column => {
                cell.column = start;
                cell.column_span = span;
            }
            Self::Row => {
                cell.row = start;
                cell.row_span = span;
            }
        }
    }

    /// Переносит ячейку вдоль выбранной оси с сохранением размера.
    const fn translate(self, cell: &mut Cell, delta: i16) {
        match self {
            Self::Column => cell.column += delta,
            Self::Row => cell.row += delta,
        }
    }

    /// Возвращает ось, по которой выделение должно покрывать всю сетку.
    pub const fn other(self) -> Self {
        match self {
            Self::Column => Self::Row,
            Self::Row => Self::Column,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Block {
    pub axis: Axis,
    first: i16,
    last: i16,
}

impl Block {
    /// Одна строка или колонка для команды дублирования из меню заголовка.
    pub const fn one(axis: Axis, number: i16) -> Self {
        Self {
            axis,
            first: number,
            last: number,
        }
    }

    /// Shift захватывает все ячейки между крайними точками выделения.
    pub fn cover(axis: Axis, selected: &HashSet<Cell>) -> Self {
        let mut range = Self {
            axis,
            first: i16::MAX,
            last: 0,
        };
        for &cell in selected {
            range.first = range.first.min(axis.start(cell));
            range.last = range.last.max(axis.end(cell));
        }
        range
    }

    /// Для выделения трека достаточно пересечения с объединённой областью.
    pub const fn intersects(self, cell: Cell) -> bool {
        self.axis.start(cell) <= self.last && self.axis.end(cell) >= self.first
    }

    /// После удаления дорожек прежние индексы буфера могли выйти за пределы сетки.
    pub fn valid(self, draft: &Draft) -> bool {
        self.first > 0 && self.first <= self.last && self.last <= draft.count(self.axis)
    }

    /// В Penpot строки копируются при выборе от первой колонки до последней и наоборот.
    pub fn selection(axis: Axis, selected: &HashSet<Cell>, draft: &Draft) -> Option<Self> {
        let across = Self::cover(axis.other(), selected);
        (across.first == 1 && across.last == draft.count(across.axis))
            .then(|| Self::cover(axis, selected))
    }
}

impl Draft {
    /// Размер проверяется при чтении сетки и перед добавлением дорожек.
    pub fn count(&self, axis: Axis) -> i16 {
        i16::try_from(self.tracks(axis).len()).unwrap_or_default()
    }

    /// Единый порядок изменения размеров для обеих осей.
    pub(super) const fn tracks_mut(&mut self, axis: Axis) -> &mut Vec<Track> {
        match axis {
            Axis::Column => &mut self.columns,
            Axis::Row => &mut self.rows,
        }
    }

    /// Изменение размера дорожки не должно привязывать автоматически размещённые слои.
    pub fn resized_layout(
        &self,
        layout: &super::Layout,
        axis: Axis,
    ) -> Result<super::Layout, &'static str> {
        let mut result = layout.clone();
        let super::Layout::Grid { columns, rows, .. } = &mut result else {
            return Err(INVALID);
        };
        match axis {
            Axis::Column => columns.clone_from(&self.columns),
            Axis::Row => rows.clone_from(&self.rows),
        }
        Ok(result)
    }

    /// При разрезе области слой и имя остаются в первой части, вторая часть остаётся пустой.
    fn split(&mut self, axis: Axis, at: i16) {
        let mut rest = Vec::new();
        for slot in &mut self.slots {
            let cell = &mut slot.props.cell;
            let (start, end) = (axis.start(*cell), axis.end(*cell));
            if start < at && end >= at {
                let mut other = Slot::empty(*cell);
                axis.set(cell, start, at - 1);
                axis.set(&mut other.props.cell, at, end);
                other.props.position = match slot.props.position {
                    GridPosition::Area => GridPosition::Manual,
                    mode => mode,
                };
                rest.push(other);
            }
        }
        self.slots.extend(rest);
    }

    /// Без Cmd вместе с размером меняется содержимое, при Cmd меняются только размеры.
    pub fn reorder(
        &mut self,
        axis: Axis,
        from: i16,
        before: i16,
        with_content: bool,
    ) -> Result<(), &'static str> {
        let count = self.count(axis);
        if !(1..=count).contains(&from) || !(1..=count + 1).contains(&before) {
            return Err(INVALID);
        }
        let to = before - i16::from(before > from);
        if from == to {
            return Ok(());
        }
        let tracks = self.tracks_mut(axis);
        let source = tracks.remove(usize::try_from(from - 1).map_err(|_| INVALID)?);
        tracks.insert(usize::try_from(to - 1).map_err(|_| INVALID)?, source);
        if with_content {
            for cut in [from, from + 1, before] {
                self.split(axis, cut);
            }
            for slot in &mut self.slots {
                let start = axis.start(slot.props.cell);
                let delta = if start == from {
                    to - from
                } else if (from.min(to)..=from.max(to)).contains(&start) {
                    (from - to).signum()
                } else {
                    0
                };
                axis.translate(&mut slot.props.cell, delta);
            }
            self.complete()?;
        }
        Ok(())
    }

    /// Добавляет пустую дорожку в заданном месте, сохраняя объединённые области.
    pub fn insert(&mut self, axis: Axis, at: i16) -> Result<(), &'static str> {
        let count = self.count(axis);
        if count >= 256 {
            return Err(LIMIT);
        }
        if !(1..=count + 1).contains(&at) {
            return Err(INVALID);
        }
        self.tracks_mut(axis).insert(
            usize::try_from(at - 1).map_err(|_| INVALID)?,
            Track::Fraction { value: 1. },
        );
        for slot in &mut self.slots {
            let cell = &mut slot.props.cell;
            let start = axis.start(*cell);
            if start >= at {
                axis.translate(cell, 1);
            } else if axis.end(*cell) >= at {
                axis.set(cell, start, axis.end(*cell) + 1);
            }
        }
        self.complete()
    }

    /// Дубликат идёт сразу за источником. Локальный буфер вставляет диапазон в конец.
    pub fn duplicate(&mut self, range: Block, append: bool) -> Result<(), &'static str> {
        if !range.valid(self) {
            return Err(INVALID);
        }
        let Block { axis, first, last } = range;
        let width = 1 + last - first;
        if self.count(axis) + width > 256 {
            return Err(LIMIT);
        }
        let at = if append {
            self.count(axis) + 1
        } else {
            last + 1
        };
        let sources: HashSet<_> = self
            .slots
            .iter()
            .filter(|s| axis.start(s.props.cell) == axis.end(s.props.cell))
            .filter_map(|s| s.child)
            .collect();
        for cut in first + 1..=last + 1 {
            self.split(axis, cut);
        }
        let start = usize::try_from(first - 1).map_err(|_| INVALID)?;
        let end = usize::try_from(last).map_err(|_| INVALID)?;
        let pos = usize::try_from(at - 1).map_err(|_| INVALID)?;
        let tracks = self.tracks_mut(axis);
        let values = tracks[start..end].to_vec();
        tracks.splice(pos..pos, values);
        let mut copies = Vec::new();
        for slot in &mut self.slots {
            let cell = slot.props.cell;
            if axis.start(cell) >= at {
                axis.translate(&mut slot.props.cell, width);
            }
            if !range.intersects(cell) {
                continue;
            }
            let mut copy = Slot::empty(cell);
            axis.set(
                &mut copy.props.cell,
                at + axis.end(cell) - first,
                at + axis.end(cell) - first,
            );
            copy.props.position = match slot.props.position {
                GridPosition::Area => GridPosition::Manual,
                mode => mode,
            };
            if let Some(index) = slot.child.filter(|n| sources.contains(n)) {
                self.copies.push((index, copy.props.cell));
            }
            copies.push(copy);
        }
        self.slots.extend(copies);
        self.complete()
    }
}
