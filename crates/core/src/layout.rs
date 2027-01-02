//! Responsive boards. The document stores preferences and the scene stores computed rectangles.
mod grid;
pub use grid::{GridCell, GridDirection, GridGeometry, GridPosition};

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

    /// Обратный поток идёт по порядку хранения слоёв в документе.
    #[must_use]
    pub const fn reverse(self) -> bool {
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
            // Маркер Penpot может схлопнуть фиксированный трек до нуля, сохранив его адрес.
            Self::Pixels { value } => (0.0..=100_000.).contains(&value),
            Self::Fraction { value } => (0.01..=100_000.).contains(&value),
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
        #[serde(default, skip_serializing_if = "crate::document::is_default")]
        direction: GridDirection,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cells: Vec<GridCell>,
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

    /// При равном Z верхним становится первый элемент прямого Flex и последний остальных раскладок.
    pub(crate) fn paint_order(&self, layers: &[Arc<Layer>]) -> Option<Vec<usize>> {
        if self.is_free() || layers.len() < 2 {
            return None;
        }
        let reverse = matches!(self, Self::Flex { direction, .. } if !direction.reverse());
        let stacked = layers.iter().any(|layer| layer.item.z_index.is_some());
        if !reverse && !stacked {
            return None;
        }
        let mut order: Vec<_> = (0..layers.len()).collect();
        if reverse {
            order.reverse();
        }
        if stacked {
            order.sort_by_key(|i| layers[*i].item.z_index.unwrap_or_default());
        }
        Some(order)
    }

    fn valid(&self) -> bool {
        if let Self::Grid {
            columns,
            rows,
            cells,
            ..
        } = self
            && (columns.is_empty()
                || columns.len() > 256
                || rows.len() > 256
                || !grid::valid_cells(cells)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z_index: Option<i32>,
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
        self.cell.is_none_or(Cell::is_valid)
            && self.margin.valid()
            && valid(self.min_width, self.max_width)
            && valid(self.min_height, self.max_height)
    }
}

impl Layer {
    /// Повторно вычисляет геометрию экземпляра сцены после изменения отступов либо ребёнка.
    ///
    /// # Errors
    /// Возвращает ошибку, если новая геометрия вышла за пределы допустимых размеров.
    pub fn preview_layout(mut self) -> Result<Self, String> {
        arrange(&mut self, Some(&mut crate::text::Typesetter::default()))?;
        Ok(self)
    }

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
        Layout::Grid {
            columns,
            rows,
            direction,
            ..
        } => {
            style.display = Display::Grid;
            if *direction == GridDirection::Column {
                style.grid_auto_flow = taffy::prelude::GridAutoFlow::Column;
            }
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
    // Ограничения остаются в документе при смене режима, но действуют только на заполняемой оси.
    let min_width = item.min_width.filter(|_| fill_x).unwrap_or_default();
    let min_height = item.min_height.filter(|_| fill_y).unwrap_or_default();
    // Flex распределяет остаток поровну после выделения каждому его минимума.
    let (main, cross, basis) = match layout {
        Layout::Flex { direction, .. } if direction.horizontal() => (fill_x, fill_y, min_width),
        Layout::Flex { .. } => (fill_y, fill_x, min_height),
        _ => (false, fill_y, 0.),
    };
    let extent = |fill, n| if fill { auto() } else { length(n) };
    let limit = |value: Option<f32>| value.map_or_else(auto, length);
    let mut style = Style {
        size: Size {
            width: extent(fill_x, layer.bounds.width),
            height: extent(fill_y, layer.bounds.height),
        },
        min_size: Size {
            width: length(min_width.max(0.01)),
            height: length(min_height.max(0.01)),
        },
        max_size: Size {
            width: limit(item.max_width.filter(|_| fill_x)),
            height: limit(item.max_height.filter(|_| fill_y)),
        },
        margin: Rect {
            left: length(margin.left),
            right: length(margin.right),
            top: length(margin.top),
            bottom: length(margin.bottom),
        },
        flex_grow: if main { 1. } else { 0. },
        flex_shrink: 0.,
        flex_basis: if main { length(basis) } else { auto() },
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
        cell.place(&mut style);
    }
    style
}

/// После назначения ширины дочерняя строка может перенестись, а столбец — расшириться при ограничении высоты.
/// Родитель должен узнать размер по содержимому до расстановки соседей.
fn measure_child(
    child: &mut Arc<Layer>,
    size: Size<f32>,
    typesetter: Option<&mut crate::text::Typesetter>,
) -> Result<bool, String> {
    let before = child.bounds;
    let resized = crate::document::Bounds {
        width: size.width,
        height: size.height,
        ..before
    };
    if !child.layout.is_free()
        && ((child.item.height == Sizing::Hug && before.width.to_bits() != size.width.to_bits())
            || (child.item.width == Sizing::Hug
                && before.height.to_bits() != size.height.to_bits()))
    {
        Arc::make_mut(child).resize_in_layout(resized, typesetter)?;
        return Ok(child.bounds != resized);
    }
    if matches!(child.kind, Kind::Text { .. })
        && let Some(typesetter) = typesetter
        && ((size.width - before.width).abs() > 0.001
            || (size.height - before.height).abs() > 0.001)
    {
        let child = Arc::make_mut(child);
        child.bounds = resized;
        typesetter.constrain(child)?;
        return Ok((size.height - child.bounds.height).abs() > 0.001);
    }
    Ok(false)
}

struct ComputedLayout {
    tree: TaffyTree<()>,
    root: taffy::NodeId,
    nodes: Vec<(usize, taffy::NodeId)>,
}

/// Один и тот же расчёт обслуживает визуальную раскладку и выбор ячейки под курсором.
fn compute(layer: &Layer, settings: &Arrangement) -> Result<ComputedLayout, String> {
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
    let mut ids: Vec<_> = nodes.iter().map(|&(_, id)| id).collect();
    grid::reserve(layer, &mut tree, &mut ids)?;
    if ids.is_empty() && matches!(layer.layout, Layout::Grid { .. }) {
        // Без детей Taffy считает доску листом. Внепоточный узел включает расчёт треков, не занимая ячейку.
        ids.push(
            tree.new_leaf(Style {
                position: taffy::Position::Absolute,
                ..Style::default()
            })
            .map_err(|error| error.to_string())?,
        );
    }
    let root = tree
        .new_with_children(root_style(layer, settings), &ids)
        .map_err(|e| e.to_string())?;
    tree.compute_layout(root, Size::MAX_CONTENT)
        .map_err(|e| e.to_string())?;

    Ok(ComputedLayout { tree, root, nodes })
}

/// Children are stored back-to-front. Penpot starts a normal row with the top layer.
pub(crate) fn arrange(
    layer: &mut Layer,
    mut typesetter: Option<&mut crate::text::Typesetter>,
) -> Result<(), String> {
    let Some(settings) = layer.layout.settings() else {
        return Ok(());
    };

    let ComputedLayout {
        mut tree,
        root,
        nodes,
    } = compute(layer, settings)?;
    if let Kind::Board { children } = &mut layer.kind {
        let mut changed = false;
        for &(index, node) in &nodes {
            let size = tree.layout(node).map_err(|e| e.to_string())?.size;
            let child = &mut children[index];
            if measure_child(child, size, typesetter.as_deref_mut())? {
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

    /// У одинаковых подписей в разных карточках измерение Fill не должно ограничивать естественную ширину.
    #[test]
    fn a_repeated_label_in_a_hug_button_ignores_its_neighbors_fill_frame() {
        let button = |id: &str, fill: bool| {
            json!({"op":"insert","parent":"sample","layer":{
                "id":id,"name":"Button","kind":{"type":"board","children":[{
                    "id":format!("{id}-label"),"name":"Caption","fill":"#2255FF",
                    "kind":{"type":"text","text":"Продолжить оформление заказа","size":16,
                        "options":{"growth":"auto_width"}},
                    "bounds":{"x":0,"y":0,"width":72,"height":48},
                    "item": if fill {json!({"width":"fill","height":"fill"})}else{json!({})}
                }]},"layout":{"type":"flex"},"fill":"#EEEEEE",
                "bounds":{"x":0,"y":0,"width":72,"height":48},
                "item":if fill {json!({})}else{json!({"width":"hug","height":"hug"})}
            }})
        };
        for order in [[true, false], [false, true]] {
            let operations: Vec<Operation> = serde_json::from_value(json!(
                order.map(|fill| { button(if fill { "limited" } else { "natural" }, fill) })
            ))
            .expect("buttons");
            let doc = Document::starter()
                .apply(&operations)
                .expect("insert")
                .document;
            let scene = Scene::for_document(&doc, &doc.pages[1]).expect("layout");
            let caption = &scene.get("natural-label").expect("label").layer;
            let fixed = &scene.get("limited-label").expect("other label").layer;
            assert_eq!(fixed.bounds, Bounds::new(0., 0., 72., 48.));
            assert!(fixed.positioned_lines().expect("wrap").len() > 1);
            assert!(caption.bounds.width > 72., "order {order:?}");
            assert_eq!(caption.positioned_lines().expect("one line").len(), 1);
            assert_eq!(
                scene.get("natural").expect("button").bounds.width,
                caption.bounds.width
            );
        }
    }

    /// При равной ширине Fill по высоте удерживает размер одной подписи, другая растёт по содержимому.
    #[test]
    fn repeated_labels_fill_width_but_only_the_requested_one_fills_height() {
        let labels = ["stretch", "wrap"].map(|id| json!({
            "id":id,"name":"Label","kind":{"type":"text","text":"Продолжить оформление заказа","size":16,
                "line_height":1.5,"options":{"growth":"auto_width"}},
            "bounds":{"x":0,"y":0,"width":72,"height":24},"fill":"#2255FF",
            "item":{"width":"fill","height": if id=="stretch" {"fill"}else{"fixed"}}
        }));
        let setup:Operation=serde_json::from_value(json!({"op":"insert","parent":"sample","layer":{
            "id":"row","name":"Toolbar","kind":{"type":"board","children":labels},"fill":"#EEEEEE",
            "bounds":{"x":0,"y":0,"width":144,"height":24},"layout":{"type":"flex","direction":"row_reverse"}
        }})).expect("row");
        let doc = Document::starter()
            .apply(&[setup])
            .expect("insert")
            .document;
        let scene = Scene::for_document(&doc, &doc.pages[1]).expect("layout");
        let stretch = scene.get("stretch").expect("stretch").bounds;
        let wrap = scene.get("wrap").expect("wrap").bounds;
        assert_eq!((stretch.width, stretch.height), (72., 24.));
        assert_eq!(wrap.width, 72.);
        assert!(wrap.height > stretch.height);
    }

    /// Координаты промежутков и занятые позиции берутся из той же проекции, что видит дизайнер.
    #[test]
    fn grid_hit_maps_mixed_tracks_implicit_children_and_an_empty_named_area() {
        let operations: Vec<Operation>=serde_json::from_value(json!([
            {"op":"set","id":"board","fields":{"width":360,"height":240,
             "layout":{"type":"grid","settings":{"gap":{"column":12,"row":16},
             "padding":{"left":12,"top":12,"right":12,"bottom":12}},
             "columns":[{"type":"pixels","value":104},{"type":"percent","value":25},{"type":"fraction","value":1}],
             "rows":[{"type":"fraction","value":1},{"type":"fraction","value":1}],
             "cells":[{"cell":{"column":1,"row":2,"column_span":2},"position":"area","area_name":"Footer"}]}}},
            {"op":"set","id":"a","fields":{"width":80,"height":48,"item":{"cell":{"column":1,"row":1}}}},
            {"op":"set","id":"b","fields":{"width":80,"height":48}}
        ])).expect("grid");
        let doc = Document::starter()
            .apply(&operations)
            .expect("setup")
            .document;
        let scene = Scene::for_document(&doc, &doc.pages[1]).expect("projection");
        let board = &scene.get("board").expect("board").layer;
        let grid = board.grid_geometry().expect("tracks");
        let first = grid.hit((122., 70.)).expect("first");
        assert_eq!(first.1, Bounds::new(12., 12., 104., 100.));
        let second = grid.hit((122.5, 70.)).expect("second");
        assert_eq!(second.1, Bounds::new(128., 12., 84., 100.));
        assert_eq!(grid.placements, [Some(first.0), Some(second.0)]);
        let (area, bounds) = grid.hit((195., 121.)).expect("area");
        assert_eq!(area.column_span, 2);
        assert_eq!(bounds, Bounds::new(12., 128., 200., 100.));
        assert_eq!(grid.next(first.0, super::GridDirection::Column), Some(area));
        let last = grid.hit((356., 228.)).expect("last");
        assert_eq!(grid.next(area, super::GridDirection::Row), Some(last.0));
        assert_eq!(last.1, Bounds::new(224., 128., 124., 100.));
        assert!(grid.next(last.0, super::GridDirection::Row).is_none());
    }

    /// Размер строки с переносом меняет положение соседей даже при изменении только экземпляра.
    #[test]
    fn a_wrapping_instance_reflows_its_siblings_in_flex_and_grid_at_each_width() {
        for layout in [
            json!({"type":"flex","direction":"column","settings":{"gap":{"row":12}}}),
            json!({"type":"grid","columns":[{"type":"fraction","value":1}],"settings":{"gap":{"row":12}}}),
        ] {
            let cards = ["blue", "green", "red"].map(|id| {
                json!({
                    "id":id,"name":id,"kind":{"type":"rectangle"},"fill":"#2255FF",
                    "bounds":{"x":0,"y":0,"width":100,"height":32}
                })
            });
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"insert","parent":"sample","layer":{
                    "id":"panel","name":"Panel","component":{"type":"main","id":"panel-source"},
                    "bounds":{"x":0,"y":0,"width":320,"height":160},"fill":"#FFFFFF",
                    "layout":layout,"item":{"height":"hug"},"kind":{"type":"board","children":[
                        {"id":"footer","name":"Footer","kind":{"type":"rectangle"},"fill":"#333333",
                        "bounds":{"x":0,"y":44,"width":320,"height":12},"item":{"width":"fill"}},
                        {"id":"tools","name":"Tools","kind":{"type":"board","children":cards},"fill":"#EEEEEE",
                        "bounds":{"x":0,"y":0,"width":320,"height":32},"item":{"width":"fill","height":"hug"},
                        "layout":{"type":"flex","wrap":true,"settings":{"gap":{"column":8,"row":8}}}}
                    ]}
                }},
                {"op":"instantiate","component":"panel-source","id":"copy","parent":"sample","x":400,"y":72}
            ])).expect("nested layout");
            let original = Document::starter()
                .apply(&setup)
                .expect("instance")
                .document;
            let scene = |doc: &Document| Scene::for_document(doc, &doc.pages[1]).expect("scene");
            let initial = scene(&original);
            let panel = &initial.get("copy").expect("copy").layer;
            for (width, height) in [(320., 32.), (216., 72.), (140., 112.)] {
                let edit: Operation = serde_json::from_value(json!({
                    "op":"set","id":"copy","fields":{"width":width}
                }))
                .expect("resize");
                let resized = original.apply(&[edit]).expect("override");
                let rendered = scene(&resized.document);
                let instance = &rendered.get("copy").expect("copy").layer;
                let [footer, tools] = instance.children() else {
                    panic!("two children")
                };
                assert_eq!(tools.bounds, Bounds::new(0., 0., width, height));
                assert_eq!(footer.bounds, Bounds::new(0., height + 12., width, 12.));
                assert_eq!(instance.bounds, Bounds::new(400., 72., width, height + 24.));
                let preview = panel
                    .preview_resize(width, panel.bounds.height)
                    .expect("preview");
                assert_eq!(preview.bounds, instance.bounds);
                assert_eq!(preview.children()[0].bounds, footer.bounds);
                assert_eq!(
                    rendered.get("tools").expect("main toolbar").bounds.height,
                    32.
                );
                assert_eq!(
                    resized
                        .document
                        .revert(&resized.inverse)
                        .expect("undo")
                        .document,
                    original
                );
            }
        }
    }

    /// При заполнении высоты перенос в новой колонке меняет ширину панели перед расположением соседа.
    #[test]
    fn a_wrapping_column_reflows_the_next_item_after_filling_its_height() {
        let cards = ["blue", "green", "red"].map(|id| {
            json!({
                "id":id,"name":id,"kind":{"type":"rectangle"},"fill":"#2255FF",
                "bounds":{"x":0,"y":0,"width":32,"height":100}
            })
        });
        let setup:Vec<Operation> = serde_json::from_value(json!([
            {"op":"set","id":"board","fields":{"height":320,"layout":{"type":"flex","settings":{"gap":{"column":12}}}}},
            {"op":"set","id":"a","fields":{"hidden":true}},
            {"op":"insert","parent":"board","layer":{"id":"tools","name":"Toolbar","fill":"#EEEFFF",
                "kind":{"type":"board","children":cards},"bounds":{"x":0,"y":0,"width":32,"height":320},
                "layout":{"type":"flex","direction":"column","wrap":true,"settings":{"gap":{"row":8,"column":8}}},
                "item":{"height":"fill","width":"hug"}}}
        ])).expect("column");
        let doc = Document::starter().apply(&setup).expect("panel").document;
        for (height, width) in [(320., 32.), (216., 72.), (140., 112.)] {
            let resize: Operation =
                serde_json::from_value(json!({"op":"set","id":"board","fields":{"height":height}}))
                    .expect("resize");
            let resized = doc.apply(&[resize]).expect("edit").document;
            let scene = Scene::for_document(&resized, &resized.pages[1]).expect("layout");
            assert_eq!(
                scene.get("tools").expect("toolbar").bounds,
                Bounds::new(0., 0., width, height)
            );
            assert_eq!(scene.get("b").expect("sibling").bounds.x, width + 12.);
        }
    }

    /// Элементы разной вложенности должны учитывать высоту перенесённого заголовка.
    #[test]
    fn a_nested_auto_height_title_pushes_its_outer_flex_sibling_in_the_same_layout_pass() {
        let setup:Vec<Operation> = serde_json::from_value(json!([
            {"op":"set","id":"board","fields":{"width":104,"layout":{"type":"flex","direction":"column","settings":{"gap":{"row":9}}}}},
            {"op":"set","id":"a","fields":{"hidden":true}},
            {"op":"insert","parent":"board","layer":{"id":"panel","name":"Panel","fill":"#EEEFFF",
                "kind":{"type":"board","children":[{"id":"nested-title","name":"Title","kind":{"type":"text",
                    "text":"Купить билеты на выставку","size":16,"line_height":1.5,"options":{"growth":"auto_height"}},
                    "bounds":{"x":0,"y":0,"width":400,"height":24},"fill":"#123456","item":{"width":"fill","height":"hug"}}]},
                "bounds":{"x":0,"y":0,"width":400,"height":24},
                "layout":{"type":"flex","direction":"column","settings":{"padding":{"top":6,"bottom":8}}},
                "item":{"height":"hug","width":"fill"}}}
        ])).expect("nested text");
        let doc = Document::starter().apply(&setup).expect("panel").document;
        let scene = Scene::for_document(&doc, &doc.pages[1]).expect("layout");
        let title = scene.get("nested-title").expect("title");
        assert!(title.layer.positioned_lines().expect("lines").len() >= 2);
        assert!(title.bounds.height >= 48.);
        assert_eq!(
            scene.get("panel").expect("panel").bounds.height,
            title.bounds.height + 14.
        );
        assert_eq!(
            scene.get("b").expect("sibling").bounds.y,
            title.bounds.height + 23.
        );
    }

    /// Средний по стеку слой с наибольшим индексом должен быть верхним во всём контейнере.
    #[test]
    fn layout_hit_order_keeps_the_highest_index_above_three_overlapping_items() {
        let setup:Vec<Operation> = serde_json::from_value(json!([
            {"op":"set","id":"board","fields":{"layout":{"type":"flex"}}},
            {"op":"set","id":"a","fields":{"x":80,"item":{"absolute":true,"z_index":1}}},
            {"op":"set","id":"b","fields":{"x":80,"item":{"absolute":true,"z_index":8}}},
            {"op":"insert","parent":"board","layer":{"id":"c","name":"Top","kind":{"type":"rectangle"},"fill":"#2255FF",
                "bounds":{"x":80,"y":90,"width":200,"height":120},"item":{"absolute":true,"z_index":6}}}
        ])).expect("fixture");
        let doc = Document::starter().apply(&setup).expect("edit").document;
        let scene = Scene::for_document(&doc, &doc.pages[1]).expect("layout");
        assert_eq!(scene.hit((120., 120.)).expect("top").layer.id, "b");
        assert_eq!(scene.get("b").expect("middle").index, 1);
    }

    /// При равном Z верхний сосед выбирается по направлению Flex, индексы хранения сохраняются.
    #[test]
    fn layout_hit_order_respects_z_and_direction_without_reordering_the_document() {
        for (layout, top) in [
            (json!({"type":"flex"}), "a"),
            (json!({"type":"flex","direction":"row_reverse"}), "b"),
            (json!({"type":"grid","columns":[{"type":"auto"}]}), "b"),
            (json!({"type":"free"}), "b"),
        ] {
            let operations: Vec<Operation> = serde_json::from_value(json!([
                {"op":"set","id":"board","fields":{"layout":layout}},
                {"op":"set","id":"a","fields":{"x":80,"item":{"absolute":true}}},
                {"op":"set","id":"b","fields":{"x":80,"item":{"absolute":true}}}
            ]))
            .expect("two overlapping children");
            let doc = Document::starter()
                .apply(&operations)
                .expect("layout")
                .document;
            let hit = |doc: &Document| {
                let scene = Scene::for_document(doc, &doc.pages[1]).expect("scene");
                assert_eq!(scene.get("a").expect("first").index, 0);
                assert_eq!(scene.get("b").expect("second").index, 1);
                scene.hit((120., 120.)).expect("hit").layer.id.clone()
            };
            assert_eq!(hit(&doc), top);
            for (id, z, winner) in [("a", 9, "a"), ("a", -5, "b"), ("b", 7, "b")] {
                let operation: Operation = serde_json::from_value(json!({
                    "op":"set","id":id,"fields":{"item":{"absolute":true,"z_index":z}}
                }))
                .expect("set z");
                let edit = doc.apply(&[operation]).expect("new stacking");
                let expected = if layout["type"] == "free" {
                    "b"
                } else {
                    winner
                };
                assert_eq!(hit(&edit.document), expected);
                assert_eq!(
                    edit.document.revert(&edit.inverse).expect("undo").document,
                    doc
                );
            }
        }
    }

    /// Неявные дети идут сверху вниз и обходят свободное место именованной области.
    #[test]
    fn grid_auto_flow_follows_the_column_direction_and_skips_named_areas() {
        let operations: Vec<Operation> = serde_json::from_value(json!([
            {"op":"set","id":"board","fields":{"layout":{"type":"grid","direction":"column",
                "columns":[{"type":"fraction","value":1},{"type":"fraction","value":1}],
                "rows":[{"type":"pixels","value":100},{"type":"pixels","value":100}],
                "cells":[{"cell":{"row":1,"column":1},"position":"area","area_name":"Hero"}]}}},
            {"op":"set","id":"a","fields":{"item":{"width":"fill","height":"fill"}}},
            {"op":"set","id":"b","fields":{"item":{"width":"fill","height":"fill"}}}
        ]))
        .expect("grid");
        let doc = Document::starter()
            .apply(&operations)
            .expect("edit")
            .document;
        let scene = Scene::for_document(&doc, &doc.pages[1]).expect("grid");
        assert_eq!(
            scene.get("b").expect("first").bounds,
            Bounds::new(0., 100., 320., 100.)
        );
        assert_eq!(
            scene.get("a").expect("second").bounds,
            Bounds::new(320., 0., 320., 100.)
        );
    }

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
