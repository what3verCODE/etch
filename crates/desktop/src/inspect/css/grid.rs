//! Печатать имена областей можно только при наличии корректного CSS-шаблона для всей сетки.
use etch_core::layout::{Cell, GridPosition, Layout};
use std::collections::HashSet;

/// Произвольные имена импортированных областей не должны становиться CSS-кодом.
fn identifier(name: &str) -> bool {
    name.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "none"
                | "span"
                | "auto"
                | "inherit"
                | "initial"
                | "unset"
                | "revert"
                | "revert-layer"
                | "default"
        )
}

/// Область должна быть единым прямоугольником, полностью помещающимся в объявленные треки.
fn areas(layout: &Layout) -> Option<Vec<Vec<&str>>> {
    let Layout::Grid {
        cells,
        rows,
        columns,
        ..
    } = layout
    else {
        return None;
    };
    let mut named = cells
        .iter()
        .filter(|slot| slot.position == GridPosition::Area)
        .peekable();
    named.peek()?;
    let mut used = HashSet::new();
    let mut result = vec![vec!["."; columns.len()]; rows.len()];
    for slot in named {
        let cell = slot.cell;
        let name = slot.area_name.as_deref()?;
        if !identifier(name) || !used.insert(name) {
            return None;
        }
        let y = usize::try_from(cell.row - 1).ok()?;
        let x = usize::try_from(cell.column - 1).ok()?;
        for row in result.get_mut(y..y + usize::from(cell.row_span))? {
            for position in row.get_mut(x..x + usize::from(cell.column_span))? {
                if *position != "." {
                    return None;
                }
                *position = name;
            }
        }
    }
    Some(result)
}

/// Генерирует одну строку шаблона на каждую строку Grid.
pub(super) fn template(layout: &Layout) -> Option<String> {
    let rows = areas(layout)?
        .into_iter()
        .map(|row| format!("\"{}\"", row.join(" ")))
        .collect::<Vec<_>>();
    Some(format!("grid-template-areas: {};", rows.join(" ")))
}

/// При неоднозначном шаблоне инспектор возвращается к числовым координатам.
pub(super) fn name(layout: &Layout, cell: Cell) -> Option<&str> {
    let Layout::Grid { cells, .. } = layout else {
        return None;
    };
    let slot = cells
        .iter()
        .find(|slot| slot.cell == cell && slot.position == GridPosition::Area)?;
    areas(layout)?;
    slot.area_name.as_deref()
}
