//! Положение вставки на холсте в локальных осях Flex.
use super::Canvas;
use eframe::egui::{Painter, Rect, Stroke};
use etch_core::{document::Bounds, layout::Layout, scene::Item};

pub struct FlexDrop {
    pub index: usize,
    marker: [(f32, f32); 2],
}

impl FlexDrop {
    /// Ближайшая строка выбирается поперёк потока, место в ней — по серединам соседей.
    pub fn at(board: &Item, point: (f32, f32)) -> Option<Self> {
        let Layout::Flex {
            direction,
            wrap,
            settings,
        } = &board.layer.layout
        else {
            return None;
        };
        let horizontal = direction.horizontal();
        let axes = |(x, y)| if horizontal { (x, y) } else { (y, x) };
        let (along, across) = axes(board.local(point));
        let children = board.layer.children();
        let mut entries: Vec<_> = children
            .iter()
            .enumerate()
            .filter(|(_, child)| !child.hidden && !child.item.absolute)
            .map(|(index, child)| {
                let b = child.transform.extent(child.bounds);
                let (x, y) = axes((b.x, b.y));
                let (width, height) = axes((b.width, b.height));
                (index, Bounds::new(x, y, width, height))
            })
            .collect();
        if !direction.reverse() {
            entries.reverse();
        }
        let marker = |index, position, from, to| Self {
            index,
            marker: [from, to].map(|cross| board.world(axes((position, cross)))),
        };
        let lines = entries.chunk_by(|a, b| !wrap || b.1.x > a.1.x);
        let line = lines
            .map(|items| {
                let from = items.iter().map(|(_, b)| b.y).fold(f32::INFINITY, f32::min);
                let to = items
                    .iter()
                    .map(|(_, b)| b.y + b.height)
                    .fold(f32::NEG_INFINITY, f32::max);
                let distance = (from - across).max(across - to).max(0.);
                (items, from, to, distance)
            })
            .min_by(|a, b| a.3.total_cmp(&b.3));
        let Some((items, from, to, _)) = line else {
            let pad = settings.padding;
            let (start, from) = axes((pad.left, pad.top));
            let (_, to) = axes((
                board.bounds.width - pad.right,
                board.bounds.height - pad.bottom,
            ));
            return Some(marker(children.len(), start, from, to.max(from)));
        };
        let slot = items.partition_point(|(_, child)| child.center().0 < along);
        let (index, position) = if let Some((index, next)) = items.get(slot) {
            let x = slot.checked_sub(1).map_or(next.x, |i| {
                let previous = items[i].1;
                f32::midpoint(previous.x + previous.width, next.x)
            });
            (index + usize::from(!direction.reverse()), x)
        } else {
            let (index, last) = items.last()?;
            (
                index + usize::from(direction.reverse()),
                last.x + last.width,
            )
        };
        Some(marker(index, position, from, to))
    }

    /// Показывает положение вставки над временным изображением перетаскиваемого слоя.
    pub fn draw(&self, canvas: &Canvas, painter: &Painter, area: Rect) {
        let points = self
            .marker
            .map(|(x, y)| canvas.screen(area, Bounds::new(x, y, 0., 0.)).min);
        painter.line_segment(points, Stroke::new(3., crate::style::ACCENT));
    }
}

#[cfg(test)]
mod tests {
    use super::FlexDrop;
    use etch_core::{document::Document, edit::Operation, scene::Scene};
    use serde_json::json;

    /// Сторона середины, ближайшая строка и пропущенные дети определяют индекс в дереве.
    #[test]
    fn flex_drop_uses_visible_centers_and_the_nearest_wrapped_line() {
        let mut operations = vec![json!({"op":"set","id":"board","fields":{"width":200,
            "layout":{"type":"flex","wrap":true,"settings":{"gap":{"column":10,"row":12},"lines":"start"}}}})];
        for id in ["a", "b"] {
            operations.push(json!({"op":"set","id":id,"fields":{"width":80,"height":20}}));
        }
        for (id, x, y) in [
            ("pinned", 0, 33),
            ("hidden", 100, 80),
            ("c", 0, 0),
            ("d", 0, 0),
        ] {
            operations.push(json!({"op":"insert","parent":"board","layer":{
                "id":id,"name":id,"kind":{"type":"rectangle"},"fill":"#2255FF",
                "bounds":{"x":x,"y":y,"width":80,"height":20},"hidden":id=="hidden","item":{"absolute":id=="pinned"}
            }}));
        }
        let setup: Vec<Operation> = serde_json::from_value(json!(operations)).expect("fixture");
        let doc = Document::starter().apply(&setup).expect("setup").document;
        let scene = Scene::for_document(&doc, &doc.pages[1]).expect("layout");
        let board = scene.get("board").expect("board");
        for (x, y, index) in [
            (0., 0., 6),
            (40., 15., 6),
            (40.1, 15., 5),
            (130., 25., 5),
            (130.1, 12., 4),
            (25., 27., 2),
            (45., 32., 1),
            (170., 40., 0),
            (90., 80., 1),
        ] {
            let slot = FlexDrop::at(board, board.world((x, y))).expect("drop");
            assert_eq!(slot.index, index, "{x} {y}");
        }
    }
}
