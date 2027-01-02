//! Изменение отступов, интервалов и порядка элементов внутри копии не отвязывает всю раскладку.
use super::{Attribute, Component, Components, Layer};
use crate::layout::Layout;

impl Attribute {
    /// При замене типа раскладки сохраняется прежняя отметка для контейнера целиком.
    pub(super) const fn layout_part(self) -> bool {
        matches!(
            self,
            Self::LayoutPadding
                | Self::LayoutGap
                | Self::LayoutAlignItems
                | Self::LayoutJustifyItems
                | Self::LayoutJustifyContent
                | Self::LayoutAlignContent
                | Self::LayoutFlexDirection
                | Self::LayoutWrap
                | Self::LayoutGridDirection
                | Self::LayoutGridColumns
                | Self::LayoutGridRows
                | Self::LayoutGridCells
        )
    }
}

impl Layout {
    /// Полный набор нужен только при смене свободной раскладки, Flex или Grid.
    #[must_use]
    pub fn changed_attributes(&self, before: &Self) -> Vec<Attribute> {
        if self == before {
            return Vec::new();
        }
        if std::mem::discriminant(self) != std::mem::discriminant(before) {
            return vec![Attribute::Layout];
        }
        let mut changes = Vec::new();
        let mut mark = |attribute, different| {
            if different {
                changes.push(attribute);
            }
        };
        if let (Some(a), Some(b)) = (self.settings(), before.settings()) {
            mark(Attribute::LayoutPadding, a.padding != b.padding);
            mark(Attribute::LayoutGap, a.gap != b.gap);
            mark(Attribute::LayoutAlignItems, a.align != b.align);
            mark(
                Attribute::LayoutJustifyItems,
                a.justify_items != b.justify_items,
            );
            mark(Attribute::LayoutJustifyContent, a.justify != b.justify);
            mark(Attribute::LayoutAlignContent, a.lines != b.lines);
        }
        match (self, before) {
            (
                Self::Flex {
                    direction, wrap, ..
                },
                Self::Flex {
                    direction: old_direction,
                    wrap: old_wrap,
                    ..
                },
            ) => {
                mark(Attribute::LayoutFlexDirection, direction != old_direction);
                mark(Attribute::LayoutWrap, wrap != old_wrap);
            }
            (
                Self::Grid {
                    direction,
                    columns,
                    rows,
                    cells,
                    ..
                },
                Self::Grid {
                    direction: old_direction,
                    columns: old_columns,
                    rows: old_rows,
                    cells: old_cells,
                    ..
                },
            ) => {
                mark(Attribute::LayoutGridDirection, direction != old_direction);
                mark(Attribute::LayoutGridColumns, columns != old_columns);
                mark(Attribute::LayoutGridRows, rows != old_rows);
                mark(Attribute::LayoutGridCells, cells != old_cells);
            }
            _ => {}
        }
        changes
    }

    /// Ширина дорожек и ячейки передаются отдельно от общего выравнивания и отступов.
    pub(super) fn take_groups(&mut self, source: &Self, follows: impl Fn(Attribute) -> bool) {
        if let (Some(a), Some(b)) = (self.settings_mut(), source.settings()) {
            if follows(Attribute::LayoutPadding) {
                a.padding = b.padding;
            }
            if follows(Attribute::LayoutGap) {
                a.gap = b.gap;
            }
            if follows(Attribute::LayoutAlignItems) {
                a.align = b.align;
            }
            if follows(Attribute::LayoutJustifyItems) {
                a.justify_items = b.justify_items;
            }
            if follows(Attribute::LayoutJustifyContent) {
                a.justify = b.justify;
            }
            if follows(Attribute::LayoutAlignContent) {
                a.lines = b.lines;
            }
        }
        // Общие параметры продолжают наследоваться, даже если исходный Flex заменили сеткой.
        if std::mem::discriminant(self) != std::mem::discriminant(source) {
            if follows(Attribute::Layout) {
                let shared = self.settings().copied();
                self.clone_from(source);
                if let (Some(next), Some(shared)) = (self.settings_mut(), shared) {
                    *next = shared;
                }
            }
            return;
        }
        match (self, source) {
            (
                Self::Flex {
                    direction, wrap, ..
                },
                Self::Flex {
                    direction: next_direction,
                    wrap: next_wrap,
                    ..
                },
            ) => {
                if follows(Attribute::LayoutFlexDirection) {
                    *direction = *next_direction;
                }
                if follows(Attribute::LayoutWrap) {
                    *wrap = *next_wrap;
                }
            }
            (
                Self::Grid {
                    direction,
                    columns,
                    rows,
                    cells,
                    ..
                },
                Self::Grid {
                    direction: next_direction,
                    columns: next_columns,
                    rows: next_rows,
                    cells: next_cells,
                    ..
                },
            ) => {
                if follows(Attribute::LayoutGridDirection) {
                    *direction = *next_direction;
                }
                if follows(Attribute::LayoutGridColumns) {
                    columns.clone_from(next_columns);
                }
                if follows(Attribute::LayoutGridRows) {
                    rows.clone_from(next_rows);
                }
                if follows(Attribute::LayoutGridCells) {
                    cells.clone_from(next_cells);
                }
            }
            _ => {}
        }
    }
}

impl Components {
    /// Восстанавливает действующие параметры до привязки темы от исходного контейнера к вложенной копии.
    #[must_use]
    pub fn layout(&self, layer: &Layer) -> Layout {
        let mut chain = Vec::new();
        let mut current = layer;
        while let Component::Instance {
            source, overrides, ..
        } = &current.component
            && !overrides.contains(&Attribute::Layout)
            && let Some(base) = self.source(source)
            && chain.len() < 24
        {
            chain.push((&current.layout, overrides));
            current = base;
        }
        let mut layout = current.layout.clone();
        for (copy, overrides) in chain.into_iter().rev() {
            layout.take_groups(copy, |attr| attr.marked(overrides));
        }
        layout
    }
}
