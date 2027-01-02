//! Изменение охвата ячейки и вытеснение её соседей за одну операцию.
use super::{Axis, Cell, Draft, GridDirection, GridPosition, INVALID, LIMIT, Slot, Track};
use std::collections::VecDeque;

/// Возвращает непустые части соседней области в том порядке, в котором выбирается держатель слоя.
fn remainder(cell: Cell, cut: Cell) -> Vec<Cell> {
    let x = Axis::Column;
    let y = Axis::Row;
    let left = x.start(cell).max(x.start(cut));
    let right = x.end(cell).min(x.end(cut));
    let top = y.start(cell).max(y.start(cut));
    let bottom = y.end(cell).min(y.end(cut));
    if left > right || top > bottom {
        return vec![cell];
    }
    let mut parts = Vec::new();
    let mut keep = |x1, y1, x2, y2| {
        if x1 <= x2 && y1 <= y2 {
            let mut part = cell;
            x.set(&mut part, x1, x2);
            y.set(&mut part, y1, y2);
            parts.push(part);
        }
    };
    keep(cell.column, cell.row, x.end(cell), top - 1);
    keep(cell.column, top, left - 1, bottom);
    keep(right + 1, top, x.end(cell), bottom);
    keep(cell.column, bottom + 1, x.end(cell), y.end(cell));
    parts
}

type Displaced = (usize, GridPosition);

impl Slot {
    /// Имя области остаётся в сетке, режим перемещается вместе с вытесненным ребёнком.
    const fn take(&mut self) -> Option<Displaced> {
        if let Some(index) = self.child.take() {
            return Some((index, self.props.position));
        }
        None
    }

    /// На освободившемся месте должен оказаться ближайший предыдущий сосед.
    const fn put(&mut self, (index, position): Displaced) {
        self.child = Some(index);
        self.props.position = position;
    }
}

impl Draft {
    /// Соседи последовательно смещаются в направлении сетки до ближайшего пропуска.
    pub(super) fn resize(&mut self, original: Cell, target: Cell) -> Result<(), &'static str> {
        let mut pending = VecDeque::new();
        let mut tail = VecDeque::new();
        let mut next = Vec::new();
        let mut found = false;
        for mut slot in self.slots.drain(..) {
            if slot.props.cell == original {
                found = true;
                if let Some(displaced) = pending.pop_front() {
                    // При росте влево или вверх одна ссылка в Penpot встречается дважды.
                    // Видимую позицию сохраняем, освободив занятый новым охватом адрес.
                    tail.push_back(displaced);
                    pending.extend(slot.take());
                }
                slot.props.cell = target;
                slot.props.position = GridPosition::Manual;
                next.push(slot);
                continue;
            }
            let mut parts = remainder(slot.props.cell, target).into_iter();
            let Some(first) = parts.next() else {
                pending.extend(slot.take());
                continue;
            };
            slot.props.cell = first;
            if let Some(displaced) = pending.pop_front() {
                pending.extend(slot.take());
                slot.put(displaced);
            }
            next.push(slot);
            next.extend(parts.map(Slot::empty));
        }
        if !found {
            return Err(INVALID);
        }
        pending.extend(tail);
        self.slots = next;
        self.complete()?;
        self.fill_remaining(target, pending)
    }

    /// Нехватка места расширяет сетку целыми треками 1fr вдоль оси заполнения.
    fn fill_remaining(
        &mut self,
        target: Cell,
        mut pending: VecDeque<Displaced>,
    ) -> Result<(), &'static str> {
        if pending.is_empty() {
            return Ok(());
        }
        let free = |slot: &Slot| slot.props.cell != target && slot.child.is_none();
        let available = self.slots.iter().filter(|s| free(s)).count();
        let needed = pending.len().saturating_sub(available);
        if needed > 0 {
            let (tracks, lines) = match self.direction {
                GridDirection::Row => (&mut self.columns, self.rows.len()),
                GridDirection::Column => (&mut self.rows, self.columns.len()),
            };
            let count = tracks.len() + needed.div_ceil(lines.max(1));
            if count > 256 {
                return Err(LIMIT);
            }
            tracks.resize(count, Track::Fraction { value: 1. });
            self.complete()?;
        }
        for slot in self.slots.iter_mut().filter(|s| free(s)) {
            let Some(displaced) = pending.pop_front() else {
                break;
            };
            slot.put(displaced);
        }
        if pending.is_empty() {
            Ok(())
        } else {
            Err(INVALID)
        }
    }
}
