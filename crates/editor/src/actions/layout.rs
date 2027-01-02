//! Параметры первой раскладки определяет геометрия видимых слоёв в координатах их родителя.
mod step;
pub use step::steps;

use etch_core::{
    document::{Bounds, Layer},
    edit::{Operation, Properties},
    layout::{
        Align, Cell, Direction, Edges, Gap, GridCell, GridDirection, GridPosition, Justify, Layout,
        Sizing, Track,
    },
    scene::{Item, Scene},
};
use std::collections::HashSet;

/// Обёртка выделения сначала принимает размеры содержимого и не скрывает выступающие детали.
pub fn wrap(board: &mut Layer, items: &[&Item], scene: &Scene, nested: bool) -> Vec<Operation> {
    let mut operations = if board.layout.is_free() {
        Vec::new()
    } else {
        board.item.width = Sizing::Hug;
        board.item.height = Sizing::Hug;
        board.hide_in_viewer = Some(true);
        board.show_content = true;
        infer(
            &mut board.layout,
            items.iter().map(|item| item.layer.as_ref()),
            false,
        )
    };
    if nested || !board.layout.is_free() {
        operations.extend(
            items
                .iter()
                .filter(|item| item.managed(scene))
                .filter_map(|item| super::shapes::freeze_fill(&item.layer)),
        );
    }
    operations
}

/// На готовой доске расстояние до верхнего левого угла задаёт парные поля.
pub fn infer<'a>(
    layout: &mut Layout,
    children: impl Iterator<Item = &'a Layer>,
    inside: bool,
) -> Vec<Operation> {
    let layers: Vec<_> = children
        .filter(|child| !child.hidden && !child.item.absolute)
        .collect();
    let Some(bounds) = layers
        .iter()
        .map(|child| child.bounds)
        .reduce(Bounds::union)
    else {
        return Vec::new();
    };
    if inside && let Some(settings) = layout.settings_mut() {
        let left = bounds.x.clamp(0., 100_000.);
        let top = bounds.y.clamp(0., 100_000.);
        settings.padding = Edges {
            left,
            top,
            right: left,
            bottom: top,
        };
    }
    match layout {
        Layout::Flex {
            direction,
            settings,
            ..
        } => {
            *direction = flow(&layers);
            settings.gap = gap(&layers, *direction, bounds);
            Vec::new()
        }
        Layout::Grid { .. } => grid(layout, &layers),
        Layout::Free => Vec::new(),
    }
}

/// От верхнего по стеку слоя выбираем ближайшую к центру остальных ось и её знак.
fn flow(layers: &[&Layer]) -> Direction {
    let Some((first, rest)) = layers.split_last() else {
        return Direction::Row;
    };
    let (x, y) = first.bounds.center();
    let (dx, dy) = rest.iter().fold((0., 0.), |(dx, dy), layer| {
        let center = layer.bounds.center();
        (dx + center.0 - x, dy + center.1 - y)
    });
    if dx.abs() >= dy.abs() {
        if dx < 0. {
            Direction::RowReverse
        } else {
            Direction::Row
        }
    } else if dy < 0. {
        Direction::ColumnReverse
    } else {
        Direction::Column
    }
}

/// Промежутки распределяют свободную часть общей длины вдоль потока.
fn gap(layers: &[&Layer], direction: Direction, bounds: Bounds) -> Gap {
    let count = u16::try_from(layers.len().saturating_sub(1)).unwrap_or_default();
    if count == 0 {
        return Gap::default();
    }
    let mut result = Gap::default();
    if direction.horizontal() {
        let taken: f32 = layers.iter().map(|layer| layer.bounds.width).sum();
        result.column = ((bounds.width - taken) / f32::from(count)).clamp(0., 100_000.);
    } else {
        let taken: f32 = layers.iter().map(|layer| layer.bounds.height).sum();
        result.row = ((bounds.height - taken) / f32::from(count)).clamp(0., 100_000.);
    }
    result
}

struct Tracks {
    count: i16,
    gap: f32,
    positions: Vec<i16>,
}

/// Перекрывающиеся проекции прямоугольников вдоль оси входят в одну полосу сетки.
fn tracks(layers: &[&Layer], axis: fn(Bounds) -> (f32, f32)) -> Option<Tracks> {
    let mut ranges: Vec<_> = layers
        .iter()
        .enumerate()
        .map(|(index, layer)| {
            let (start, size) = axis(layer.transform.extent(layer.bounds));
            (start, start + size, index)
        })
        .collect();
    ranges.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut end = f32::NEG_INFINITY;
    let mut distance = 0.;
    let mut count = 0;
    let mut positions = vec![0; layers.len()];
    for (from, to, index) in ranges {
        if from >= end {
            if count == 256 {
                return None;
            }
            if count > 0 {
                distance += from - end;
            }
            count += 1;
        }
        end = end.max(to);
        positions[index] = count;
    }
    Some(Tracks {
        count,
        gap: (distance / f32::from((count - 1).max(1))).min(100_000.),
        positions,
    })
}

/// Сохраняем адрес каждого слоя. После первого пропуска ячейки закрепляются вручную.
fn grid(layout: &mut Layout, layers: &[&Layer]) -> Vec<Operation> {
    let Layout::Grid {
        columns,
        rows,
        cells,
        direction,
        settings,
    } = layout
    else {
        return Vec::new();
    };
    let (Some(x), Some(y)) = (
        tracks(layers, |b| (b.x, b.width)),
        tracks(layers, |b| (b.y, b.height)),
    ) else {
        return Vec::new();
    };
    columns.resize(
        usize::try_from(x.count).unwrap_or_default(),
        Track::Fraction { value: 1. },
    );
    rows.resize(
        usize::try_from(y.count).unwrap_or_default(),
        Track::Fraction { value: 1. },
    );
    *direction = if x.count > y.count {
        GridDirection::Row
    } else {
        GridDirection::Column
    };
    settings.gap = Gap {
        column: x.gap,
        row: y.gap,
    };
    settings.justify_items = Some(Align::Start);
    settings.justify = Justify::Stretch;
    let mut used = HashSet::new();
    let mut operations = Vec::new();
    for (i, child) in layers.iter().enumerate().rev() {
        let address = Cell {
            row: y.positions[i],
            column: x.positions[i],
            row_span: 1,
            column_span: 1,
        };
        let mut item = child.item;
        item.cell = used.insert(address).then_some(address);
        if item.cell != child.item.cell {
            operations.push(Operation::set(
                child.id.clone(),
                Properties {
                    item: Some(item),
                    ..Properties::default()
                },
            ));
        }
    }
    let mut position = GridPosition::Auto;
    for row in 1..=y.count {
        for column in 1..=x.count {
            let cell = Cell {
                row,
                column,
                column_span: 1,
                row_span: 1,
            };
            if !used.contains(&cell) {
                position = GridPosition::Manual;
            }
            cells.push(GridCell {
                cell,
                position,
                area_name: None,
            });
        }
    }
    operations
}
