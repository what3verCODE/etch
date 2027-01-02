//! Перемещение стрелками меняет порядок потока или содержимое ячеек.
use eframe::egui::Vec2;
use etch_core::{
    document::Layer,
    edit::{Operation, Properties},
    layout::{Cell, Layout},
    scene::Scene,
};
use num_traits::ToPrimitive as _;
use std::collections::{BTreeMap, HashSet};

/// Разные контейнеры обрабатываем отдельно, в документ они попадают одной правкой.
pub fn steps(scene: &Scene, ids: &[String], delta: Vec2) -> Vec<Operation> {
    let mut groups = BTreeMap::<usize, HashSet<usize>>::new();
    for id in ids {
        let Some(item) = scene.get(id) else {
            return Vec::new();
        };
        let Some(parent) = item.parent.filter(|_| item.managed(scene)) else {
            return Vec::new();
        };
        if item.locked || item.hidden() || crate::canvas::protected(scene, &scene.items[parent]) {
            return Vec::new();
        }
        groups.entry(parent).or_default().insert(item.index);
    }
    let mut operations = Vec::new();
    for (parent, selected) in groups {
        let board = &scene.items[parent].layer;
        match &board.layout {
            Layout::Flex { direction, .. } => {
                let amount = delta.x + delta.y;
                let forward = (amount > 0.) == direction.reverse();
                let count = amount.abs().to_usize().unwrap_or_default();
                flex(board, &selected, forward, count, &mut operations);
            }
            Layout::Grid { .. } => grid(board, &selected, delta, &mut operations),
            Layout::Free => {}
        }
    }
    operations
}

/// Двигаемся от дальнего края выделения, чтобы предыдущая карточка не обогнала следующую.
fn flex(
    board: &Layer,
    selected: &HashSet<usize>,
    forward: bool,
    count: usize,
    operations: &mut Vec<Operation>,
) {
    let mut flow: Vec<_> = board
        .children()
        .iter()
        .enumerate()
        .filter(|(_, child)| !child.hidden && !child.item.absolute)
        .collect();
    if !forward {
        flow.reverse();
    }
    let mut stop = flow.len();
    for (at, (index, child)) in flow.iter().enumerate().rev() {
        if selected.contains(index) {
            let target = at.saturating_add(count).min(stop - 1);
            stop = target;
            if at != target {
                operations.push(Operation::Reorder {
                    id: child.id.clone(),
                    index: flow[target].0,
                });
            }
        }
    }
}

/// Адрес справа или снизу отсчитывается от конца занимаемой области.
fn neighbor(cell: Cell, horizontal: bool, forward: bool) -> Option<(i16, i16)> {
    let step = |span| {
        if forward {
            i16::try_from(span).ok()
        } else {
            Some(-1)
        }
    };
    if horizontal {
        Some((cell.row, cell.column + step(cell.column_span)?))
    } else {
        Some((cell.row + step(cell.row_span)?, cell.column))
    }
}

/// Соседние слои меняются адресами. Имя и размер именованной области остаются на сетке.
fn grid(board: &Layer, selected: &HashSet<usize>, delta: Vec2, operations: &mut Vec<Operation>) {
    let Layout::Grid {
        columns,
        rows,
        cells,
        ..
    } = &board.layout
    else {
        return;
    };
    let Some(geometry) = board.grid_geometry() else {
        return;
    };
    let before = geometry.placements;
    let mut current = before.clone();
    for (horizontal, amount) in [(true, delta.x), (false, delta.y)] {
        let forward = amount > 0.;
        let mut order: Vec<_> = selected.iter().copied().collect();
        order.sort_unstable_by_key(|&i| {
            current[i].map(|cell| {
                if horizontal {
                    (cell.column, cell.row)
                } else {
                    (cell.row, cell.column)
                }
            })
        });
        if forward {
            order.reverse();
        }
        for _ in 0..amount.abs().min(256.).to_usize().unwrap_or_default() {
            for &i in &order {
                let Some(point) = current[i].and_then(|cell| neighbor(cell, horizontal, forward))
                else {
                    continue;
                };
                if let Some(other) = current
                    .iter()
                    .position(|cell| cell.is_some_and(|cell| cell.contains(point.0, point.1)))
                {
                    if !selected.contains(&other) && !board.children()[other].locked {
                        current.swap(i, other);
                    }
                } else if let Some(slot) = cells
                    .iter()
                    .find(|slot| slot.cell.contains(point.0, point.1))
                {
                    current[i] = Some(slot.cell);
                } else if (1..=columns.len())
                    .contains(&usize::try_from(point.1).unwrap_or_default())
                    && (1..=rows.len()).contains(&usize::try_from(point.0).unwrap_or_default())
                {
                    current[i] = Some(Cell {
                        row: point.0,
                        column: point.1,
                        row_span: 1,
                        column_span: 1,
                    });
                }
            }
        }
    }
    for (index, cell) in current.into_iter().enumerate() {
        if before[index] != cell {
            let child = &board.children()[index];
            let mut item = child.item;
            item.cell = cell;
            operations.push(Operation::set(
                child.id.clone(),
                Properties {
                    item: Some(item),
                    ..Properties::default()
                },
            ));
        }
    }
}
