//! Responsive boards. The document stores preferences and the scene stores computed rectangles.
use crate::document::{Kind, Layer};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use taffy::prelude::{
    AlignContent, AlignItems, Display, FlexDirection, FlexWrap, GridTemplateComponent, Rect, Size,
    Style, TaffyMaxContent as _, TaffyTree, auto, fr, length, percent,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

impl Direction {
    #[must_use]
    pub const fn horizontal(self) -> bool {
        matches!(self, Self::Row | Self::RowReverse)
    }

    const fn reverse(self) -> bool {
        matches!(self, Self::RowReverse | Self::ColumnReverse)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

impl Align {
    const fn items(self) -> AlignItems {
        match self {
            Self::Start => AlignItems::START,
            Self::Center => AlignItems::CENTER,
            Self::End => AlignItems::END,
            Self::Stretch => AlignItems::STRETCH,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    Stretch,
}

impl Justify {
    const fn content(self) -> AlignContent {
        match self {
            Self::Start => AlignContent::START,
            Self::Center => AlignContent::CENTER,
            Self::End => AlignContent::END,
            Self::SpaceBetween => AlignContent::SPACE_BETWEEN,
            Self::SpaceAround => AlignContent::SPACE_AROUND,
            Self::SpaceEvenly => AlignContent::SPACE_EVENLY,
            Self::Stretch => AlignContent::STRETCH,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Edges {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Edges {
    fn valid(self) -> bool {
        [self.left, self.right, self.top, self.bottom]
            .iter()
            .all(|n| (0.0..=100_000.).contains(n))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Gap {
    pub column: f32,
    pub row: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Arrangement {
    pub padding: Edges,
    pub gap: Gap,
    pub align: Align,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justify_items: Option<Align>,
    pub justify: Justify,
    pub lines: Justify,
}

impl Default for Arrangement {
    fn default() -> Self {
        Self {
            padding: Edges::default(),
            gap: Gap::default(),
            align: Align::Start,
            justify_items: None,
            justify: Justify::Start,
            lines: Justify::Stretch,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Track {
    Auto,
    Pixels { value: f32 },
    Fraction { value: f32 },
    Percent { value: f32 },
}

impl Track {
    #[must_use]
    pub fn is_valid(self) -> bool {
        match self {
            Self::Auto => true,
            Self::Pixels { value } | Self::Fraction { value } => (0.01..=100_000.).contains(&value),
            Self::Percent { value } => (0.01..=100.).contains(&value),
        }
    }

    fn track(self) -> GridTemplateComponent<String> {
        match self {
            Self::Auto => auto(),
            Self::Pixels { value } => length(value),
            Self::Fraction { value } => fr(value),
            Self::Percent { value } => percent(value / 100.),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Layout {
    #[default]
    Free,
    Flex {
        #[serde(default)]
        direction: Direction,
        #[serde(default)]
        wrap: bool,
        #[serde(default)]
        settings: Arrangement,
    },
    Grid {
        columns: Vec<Track>,
        #[serde(default)]
        rows: Vec<Track>,
        #[serde(default)]
        settings: Arrangement,
    },
}

impl Layout {
    #[must_use]
    pub const fn is_free(&self) -> bool {
        matches!(self, Self::Free)
    }

    #[must_use]
    pub const fn settings(&self) -> Option<&Arrangement> {
        match self {
            Self::Free => None,
            Self::Flex { settings, .. } | Self::Grid { settings, .. } => Some(settings),
        }
    }

    pub const fn settings_mut(&mut self) -> Option<&mut Arrangement> {
        match self {
            Self::Free => None,
            Self::Flex { settings, .. } | Self::Grid { settings, .. } => Some(settings),
        }
    }

    fn valid(&self) -> bool {
        if let Self::Grid { columns, rows, .. } = self
            && (columns.is_empty()
                || columns.len() > 256
                || rows.len() > 256
                || !columns.iter().chain(rows).copied().all(Track::is_valid))
        {
            return false;
        }
        self.settings().is_none_or(|s| {
            s.padding.valid()
                && [s.gap.column, s.gap.row]
                    .iter()
                    .all(|n| (0.0..=100_000.).contains(n))
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Sizing {
    #[default]
    Fixed,
    Fill,
    Hug,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cell {
    pub column: i16,
    pub row: i16,
    #[serde(default = "one")]
    pub column_span: u16,
    #[serde(default = "one")]
    pub row_span: u16,
}

const fn one() -> u16 {
    1
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ItemLayout {
    pub width: Sizing,
    pub height: Sizing,
    pub absolute: bool,
    pub min_width: Option<f32>,
    pub min_height: Option<f32>,
    pub max_width: Option<f32>,
    pub max_height: Option<f32>,
    pub margin: Edges,
    pub align: Option<Align>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justify: Option<Align>,
    pub cell: Option<Cell>,
}

impl ItemLayout {
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    #[must_use]
    pub fn is_valid(self) -> bool {
        let valid = |min: Option<f32>, max: Option<f32>| {
            let lo = min.unwrap_or(0.);
            let hi = max.unwrap_or(1_000_000.);
            (0.0..=1_000_000.).contains(&lo) && (0.01..=1_000_000.).contains(&hi) && lo <= hi
        };
        let valid_cell = self.cell.is_none_or(|cell| {
            (1..=256).contains(&cell.row)
                && (1..=256).contains(&cell.column)
                && (1..=256).contains(&cell.row_span)
                && (1..=256).contains(&cell.column_span)
        });
        valid_cell
            && self.margin.valid()
            && valid(self.min_width, self.max_width)
            && valid(self.min_height, self.max_height)
    }
}

impl Layer {
    pub(crate) fn validate_layout(&self) -> Result<(), String> {
        if (!self.layout.is_free()
            && (!matches!(self.kind, Kind::Board { .. }) || self.children().len() > 4096))
            || !self.layout.valid()
            || !self.item.is_valid()
        {
            return Err(format!("invalid layout or size limits on {}", self.id));
        }
        Ok(())
    }
}

fn root_style(layer: &Layer, settings: &Arrangement) -> Style {
    let size = |sizing, n| {
        if sizing == Sizing::Hug {
            auto()
        } else {
            length(n)
        }
    };
    let pad = settings.padding;
    let mut style = Style {
        size: Size {
            width: size(layer.item.width, layer.bounds.width),
            height: size(layer.item.height, layer.bounds.height),
        },
        padding: Rect {
            left: length(pad.left),
            top: length(pad.top),
            right: length(pad.right),
            bottom: length(pad.bottom),
        },
        gap: Size {
            width: length(settings.gap.column),
            height: length(settings.gap.row),
        },
        align_items: settings.align.items(),
        justify_content: settings.justify.content(),
        align_content: settings.lines.content(),
        ..Style::default()
    };
    match &layer.layout {
        Layout::Flex {
            direction, wrap, ..
        } => {
            style.display = Display::Flex;
            style.flex_direction = if direction.horizontal() {
                FlexDirection::Row
            } else {
                FlexDirection::Column
            };
            style.flex_wrap = if *wrap {
                FlexWrap::Wrap
            } else {
                FlexWrap::NoWrap
            };
        }
        Layout::Grid { columns, rows, .. } => {
            style.display = Display::Grid;
            if let Some(alignment) = settings.justify_items {
                style.justify_items = alignment.items();
            }
            style.grid_template_columns = columns.iter().copied().map(Track::track).collect();
            style.grid_template_rows = rows.iter().copied().map(Track::track).collect();
        }
        Layout::Free => {}
    }
    style
}

fn child_style(layer: &Layer, layout: &Layout) -> Style {
    let item = layer.item;
    let margin = item.margin;
    let fill_x = item.width == Sizing::Fill;
    let fill_y = item.height == Sizing::Fill;
    let (main, cross) = match layout {
        Layout::Flex { direction, .. } if direction.horizontal() => (fill_x, fill_y),
        Layout::Flex { .. } => (fill_y, fill_x),
        _ => (false, fill_y),
    };
    let extent = |fill, n| if fill { auto() } else { length(n) };
    let limit = |value: Option<f32>| value.map_or_else(auto, length);
    let mut style = Style {
        size: Size {
            width: extent(fill_x, layer.bounds.width),
            height: extent(fill_y, layer.bounds.height),
        },
        min_size: Size {
            width: length(item.min_width.unwrap_or(0.01)),
            height: length(item.min_height.unwrap_or(0.01)),
        },
        max_size: Size {
            width: limit(item.max_width),
            height: limit(item.max_height),
        },
        margin: Rect {
            left: length(margin.left),
            right: length(margin.right),
            top: length(margin.top),
            bottom: length(margin.bottom),
        },
        flex_grow: if main { 1. } else { 0. },
        flex_shrink: 0.,
        flex_basis: if main { length(0.) } else { auto() },
        align_self: if cross {
            Some(AlignItems::STRETCH)
        } else {
            item.align.map(Align::items)
        },
        justify_self: if fill_x {
            Some(AlignItems::STRETCH)
        } else if matches!(layout, Layout::Grid { .. }) {
            item.justify.map(Align::items)
        } else {
            None
        },
        ..Style::default()
    };
    if let Some(cell) = item.cell {
        use taffy::prelude::{Line, line, span};
        style.grid_column = Line {
            start: line(cell.column),
            end: span(cell.column_span),
        };
        style.grid_row = Line {
            start: line(cell.row),
            end: span(cell.row_span),
        };
    }
    style
}

/// Children are stored back-to-front. Penpot starts a normal row with the top layer.
pub(crate) fn arrange(
    layer: &mut Layer,
    mut typesetter: Option<&mut crate::text::Typesetter>,
) -> Result<(), String> {
    let Some(settings) = layer.layout.settings() else {
        return Ok(());
    };
    let mut tree = TaffyTree::<()>::with_capacity(layer.children().len() + 1);
    tree.disable_rounding();
    let mut nodes = Vec::new();
    for (index, child) in layer.children().iter().enumerate() {
        if !child.hidden && !child.item.absolute {
            let node = tree
                .new_leaf(child_style(child, &layer.layout))
                .map_err(|e| e.to_string())?;
            nodes.push((index, node));
        }
    }
    if !matches!(&layer.layout,Layout::Flex{direction,..} if direction.reverse()) {
        nodes.reverse();
    }
    let ids: Vec<_> = nodes.iter().map(|&(_, id)| id).collect();
    let root = tree
        .new_with_children(root_style(layer, settings), &ids)
        .map_err(|e| e.to_string())?;
    tree.compute_layout(root, Size::MAX_CONTENT)
        .map_err(|e| e.to_string())?;
    if let Some(typesetter) = typesetter.as_deref_mut()
        && let Kind::Board { children } = &mut layer.kind
    {
        let mut changed = false;
        for &(index, node) in &nodes {
            let size = tree.layout(node).map_err(|e| e.to_string())?.size;
            let child = &mut children[index];
            if !matches!(child.kind, Kind::Text { .. })
                || ((size.width - child.bounds.width).abs() <= 0.001
                    && (size.height - child.bounds.height).abs() <= 0.001)
            {
                continue;
            }
            let child = Arc::make_mut(child);
            child.bounds.width = size.width;
            child.bounds.height = size.height;
            typesetter.constrain(child)?;
            if (size.height - child.bounds.height).abs() > 0.001 {
                tree.set_style(node, child_style(child, &layer.layout))
                    .map_err(|e| e.to_string())?;
                changed = true;
            }
        }
        if changed {
            tree.compute_layout(root, Size::MAX_CONTENT)
                .map_err(|e| e.to_string())?;
        }
    }
    let size = tree.layout(root).map_err(|e| e.to_string())?.size;
    let bounds = crate::document::Bounds {
        width: size.width.max(0.01),
        height: size.height.max(0.01),
        ..layer.bounds
    };
    layer.project_anchors(bounds, typesetter.as_deref_mut())?;
    let Kind::Board { children } = &mut layer.kind else {
        return Err("layout requires a board".into());
    };
    for (index, node) in nodes {
        let result = tree.layout(node).map_err(|e| e.to_string())?;
        let child = Arc::make_mut(&mut children[index]);
        let bounds = crate::document::Bounds::new(
            result.location.x,
            result.location.y,
            result.size.width,
            result.size.height,
        );
        child.resize_in_layout(bounds, typesetter.as_deref_mut())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{
        document::{Bounds, Document},
        edit::Operation,
        scene::Scene,
    };
    use serde_json::json;

    #[test]
    fn a_grid_item_overrides_both_axes_and_falls_back_to_its_container_after_undo() {
        let doc = Document::starter();
        let setup = serde_json::from_value::<Vec<Operation>>(json!([
            {"op":"set","id":"board","fields":{"layout":{"type":"grid",
                "columns":[{"type":"fraction","value":1},{"type":"fraction","value":1}],
                "rows":[{"type":"pixels","value":240}],
                "settings":{"justify_items":"end","align":"center"}}}},
            {"op":"set","id":"a","fields":{"item":{"cell":{"column":1,"row":1}}}},
            {"op":"set","id":"b","fields":{"item":{"cell":{"column":2,"row":1}}}}
        ]))
        .expect("two-axis alignment");
        let doc = doc.apply(&setup).expect("grid").document;
        let bounds = |doc: &Document| {
            Scene::for_document(doc, &doc.pages[1])
                .expect("resolve")
                .get("a")
                .expect("child")
                .bounds
        };
        assert_eq!(bounds(&doc), Bounds::new(120., 30., 200., 180.));
        let local = serde_json::from_value::<Operation>(json!({"op":"set","id":"a","fields":{"item":{
            "cell":{"column":1,"row":1},"align":"end","justify":"center","margin":{"left":8,"right":4,"bottom":10}
        }}})).expect("local alignment");
        let applied = doc.apply(&[local]).expect("set");
        assert_eq!(bounds(&applied.document), Bounds::new(62., 50., 200., 180.));
        let bytes = serde_json::to_vec(&applied.document).expect("save");
        let restored: Document = serde_json::from_slice(&bytes).expect("open");
        assert_eq!(
            restored.revert(&applied.inverse).expect("undo").document,
            doc
        );
        assert!(
            !serde_json::to_string(&Document::starter())
                .expect("legacy document")
                .contains("justify_items")
        );
    }
}
