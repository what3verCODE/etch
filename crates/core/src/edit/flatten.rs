//! Преобразование фигур в редактируемые контуры без смены ID слоя.
use super::{Access, Document, Kind, Layer, Locations, Operation, Step};
use crate::{
    combination::Combination, document::Bounds, scene::Scene, tokens::Slot, vector::Vector,
};
use kurbo::{Affine, BezPath, Point};
use std::sync::Arc;

/// В Penpot 2.19.6 на четверть эллипса приходится ровно один кубический сегмент.
/// Коэффициент взят из `common/types/path/shape_to_path.cljc`.
const QUARTER: f64 = 0.551_915_024_494;

/// У прямоугольника первым идёт левое верхнее скругление. Эллипс начинается в верхней точке.
fn primitive(layer: &Layer) -> Result<Vector, String> {
    let frame = layer.bounds;
    let (w, h) = (f64::from(frame.width), f64::from(frame.height));
    let corners = if matches!(layer.kind, Kind::Ellipse) {
        let (x, y) = (w / 2., h / 2.);
        [
            ((x, 0.), (w, 0.), (w, y)),
            ((w, y), (w, h), (x, h)),
            ((x, h), (0., h), (0., y)),
            ((0., y), (0., 0.), (x, 0.)),
        ]
    } else {
        let [tl, tr, br, bl] = layer.corner_radii(frame, 0.).map(f64::from);
        [
            ((0., tl), (0., 0.), (tl, 0.)),
            ((w - tr, 0.), (w, 0.), (w, tr)),
            ((w, h - br), (w, h), (w - br, h)),
            ((bl, h), (0., h), (0., h - bl)),
        ]
    };
    let mut path = BezPath::new();
    let mut last = None;
    for (from, corner, to) in corners {
        let start = Point::from(from);
        let end = Point::from(to);
        if last.is_none() {
            path.move_to(start);
        } else if last != Some(start) {
            path.line_to(start);
        }
        if start != end {
            path.curve_to(
                start.lerp(corner.into(), QUARTER),
                end.lerp(corner.into(), QUARTER),
                end,
            );
        }
        last = Some(end);
    }
    path.close_path();
    Vector::new(
        path.to_svg(),
        Bounds::new(0., 0., frame.width, frame.height),
        false,
    )
}

impl Layer {
    /// Enter на примитиве показывает его узлы, но сохраняет тип до первой правки.
    #[must_use]
    pub fn can_edit_nodes(&self) -> bool {
        matches!(self.kind, Kind::Path { .. })
            || (matches!(self.kind, Kind::Ellipse | Kind::Rectangle)
                && self.component.is_none()
                && !self.strokes().any(crate::document::Stroke::uneven))
    }

    /// Вычисляет исходные узлы с учётом уже применённых размеров и радиусов.
    ///
    /// # Errors
    /// Возвращает ошибку для недоступной геометрии или превышения пределов контура.
    pub fn node_path(&self) -> Result<Arc<Vector>, String> {
        if let Kind::Path { path } = &self.kind {
            return Ok(Arc::clone(path));
        }
        if !self.can_edit_nodes() {
            return Err(format!("{} has no editable nodes", self.id));
        }
        primitive(self).map(Arc::new)
    }

    /// Для булевой группы нужен непустой результат, а не первый операнд или контур маски.
    #[must_use]
    pub fn can_flatten(&self) -> bool {
        self.component.is_none()
            && (self.can_edit_nodes() || (self.combination.is_boolean() && self.path().is_some()))
    }

    fn flattened(&self, source: &Self) -> Result<Self, String> {
        let mut result = self.clone();
        let path = if source.combination.is_boolean() {
            let mut frame = source.path_bounds(self.bounds);
            // Центр результата пересечения может не совпадать с центром исходной группы.
            let (cx, cy) = self.transform.point(self.bounds, frame.center());
            frame.x = cx - frame.width / 2.;
            frame.y = cy - frame.height / 2.;
            result.bounds = frame;
            result.combination = Combination::Plain;
            source.silhouette.clone().ok_or("empty boolean result")?
        } else if let Kind::Path { path } = &source.kind {
            // Повторный Flatten переносит отражение и поворот в сами координаты узлов.
            let local = path.placed(source.bounds);
            let matrix = Affine::new(source.transform.matrix(source.bounds).map(f64::from));
            let path = Vector::fitted(&(matrix * local), path.even_odd())?;
            result.bounds = path.view_box();
            result.transform = crate::transform::Transform::default();
            Arc::new(path)
        } else {
            source.node_path()?
        };
        result.kind = Kind::Path { path };
        result.radius = 0.;
        result.radii = None;
        result
            .bindings
            .retain(|slot, _| *slot != Slot::Radius && slot.corner_index().is_none());
        Ok(result)
    }
}

impl Document {
    /// Удаление и вставка в исходную позицию образуют одну правку с обычными проверками истории.
    fn replace_with_path(
        &mut self,
        id: &str,
        source: &Layer,
        inverse: &mut Vec<Step>,
        locations: &mut Locations,
    ) -> Result<(), String> {
        let remove = self.delete(id, false, locations)?;
        let Operation::Insert {
            parent,
            index,
            layer,
        } = &remove.restore
        else {
            return Err("missing original shape".into());
        };
        let path = Arc::new(layer.flattened(source)?);
        // Переиспользовать разрешено только собственный ID фигуры. Потомки остаются выведенными из обращения.
        let insert = self.insert(parent, *index, &path, true, locations)?;
        inverse.extend([remove, insert]);
        Ok(())
    }

    pub(super) fn flatten(&mut self, id: &str, inverse: &mut Vec<Step>) -> Result<(), String> {
        let mut locations = Locations::default();
        let location = locations.find(self, id, Access::Edit)?;
        let page = &self.pages[location.page];
        let scene = Scene::for_document(self, page)?;
        let item = scene.get(id).ok_or("missing shape")?;
        let source = &item.layer;
        if !source.can_flatten() {
            return Err(format!("cannot flatten {id}"));
        }
        let mut parent = item.parent;
        while let Some(index) = parent {
            let ancestor = &scene.items[index];
            if ancestor.layer.component.source().is_some() {
                return Err("cannot flatten a child of a component instance".into());
            }
            parent = ancestor.parent;
        }
        let copies = crate::component::structure::propagate(
            self,
            &Operation::Delete { id: id.into() },
            |key| locations.in_main(self, key),
        )?;
        self.replace_with_path(id, source, inverse, &mut locations)?;
        // Сохраняем ID и собственные свойства связанных копий при смене типа исходного слоя.
        let mut recipients = Locations::for_batch(self, copies.iter()).normalized();
        for copy in &copies {
            if let Operation::Delete { id } = copy {
                self.replace_with_path(id, source, inverse, &mut recipients)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        document::{Bounds, Document, Kind},
        edit::{Operation, Step},
        scene::Scene,
        vector::Nodes,
    };
    use serde_json::{Value, json};
    use std::sync::Arc;

    fn operations(value: Value) -> Vec<Operation> {
        serde_json::from_value(value).expect("operations")
    }

    fn flatten(id: &str) -> Operation {
        Operation::Flatten { id: id.into() }
    }

    #[test]
    fn flatten_preserves_four_anchors_and_the_bezier_handles_of_a_rotated_ellipse() {
        let doc = Document::starter()
            .apply(&operations(json!([
                {"op":"insert","parent":"sample","layer":{
                    "id":"disc","name":"Ellipse","kind":{"type":"ellipse"},"fill":"#B1B2B5",
                    "bounds":{"x":180,"y":230,"width":120,"height":80},"transform":{"rotation":30.0}
                }}
            ])))
            .expect("ellipse")
            .document;
        let change = doc.apply(&[flatten("disc")]).expect("flatten");
        let layer = change.document.layer("disc").expect("path");
        let nodes = Nodes::for_layer(layer).expect("anchors");
        assert!(nodes.0[0].closed);
        assert_eq!(nodes.0[0].nodes.len(), 4);
        for (node, point) in
            nodes.0[0]
                .nodes
                .iter()
                .zip([(60., 0.), (120., 40.), (60., 80.), (0., 40.)])
        {
            assert_eq!(node.point, kurbo::Point::from(point));
        }
        let top = nodes.0[0].nodes[0];
        let right = top.outgoing.expect("right handle");
        let left = top.incoming.expect("left handle");
        assert!(right.distance((93.1149, 0.).into()) < 0.0001);
        assert!(left.distance((26.8851, 0.).into()) < 0.0001);
        let (x, y) = layer.transform.point(layer.bounds, (240., 230.));
        assert!((x - 260.).abs() < 0.001 && (y - 235.359).abs() < 0.001);
        assert_eq!(
            change
                .document
                .revert(&change.inverse)
                .expect("undo")
                .document,
            doc
        );
    }

    #[test]
    fn flatten_preserves_a_turned_rectangle_and_replays_at_the_same_position() {
        let document = Document::starter().apply(&operations(json!([
            {"op":"set","id":"a","fields":{"name":"Chip","radius":8.0,"fill":"#4351FC","transform":{"rotation":30.0}}}
        ]))).expect("turned rectangle").document;
        let change = document.apply(&[flatten("a")]).expect("flatten");
        let layer = change.document.layer("a").expect("same ID");
        assert_eq!(layer.name, "Chip");
        assert_eq!(
            layer.transform,
            document.layer("a").expect("original").transform
        );
        assert_eq!(layer.bounds, Bounds::new(80., 90., 200., 180.));
        assert_eq!(layer.fill, "#4351FC");
        let nodes = Nodes::for_layer(layer).expect("contour");
        let corners = [
            (0., 8.),
            (8., 0.),
            (192., 0.),
            (200., 8.),
            (200., 172.),
            (192., 180.),
            (8., 180.),
            (0., 172.),
        ];
        assert_eq!(nodes.0[0].nodes.len(), corners.len());
        for (node, point) in nodes.0[0].nodes.iter().zip(corners) {
            assert_eq!(node.point, kurbo::Point::from(point));
        }
        let history: Vec<Step> =
            serde_json::from_value(serde_json::to_value(&change.inverse).expect("save"))
                .expect("read");
        assert_eq!(document.replay(&history).expect("reopen"), change.document);
        let renewed = change.document.revert(&history).expect("undo");
        assert_eq!(renewed.document, document);
        assert_eq!(
            renewed
                .document
                .revert(&renewed.inverse)
                .expect("redo")
                .document,
            change.document
        );
        let moved = change
            .document
            .apply(&[Operation::Move {
                id: "a".into(),
                dx: 1.,
                dy: 0.,
            }])
            .expect("later move");
        assert!(moved.document.revert(&history).is_err());
    }

    #[test]
    fn flatten_crops_an_intersection_then_bakes_a_second_rotation_into_the_path() {
        let document=Document::starter().apply(&operations(json!([
            {"op":"insert","parent":"sample","layer":{
                "id":"result","name":"Intersection","combination":"intersection",
                "bounds":{"x":180,"y":230,"width":180,"height":110},"fill":"#4351FC",
                "kind":{"type":"group","children":[
                    {"id":"left","name":"First","kind":{"type":"rectangle"},"bounds":{"x":0,"y":0,"width":120,"height":80},"fill":"#B1B2B5"},
                    {"id":"right","name":"Second","kind":{"type":"rectangle"},"bounds":{"x":70,"y":40,"width":110,"height":70},"fill":"#B1B2B5"}
                ]}
            }}
        ]))).expect("intersection").document;
        let flattened = document
            .apply(&[flatten("result")])
            .expect("flatten intersection");
        let layer = flattened.document.layer("result").expect("intersection");
        assert_eq!(layer.bounds, Bounds::new(250., 270., 50., 40.));
        assert_eq!(Nodes::for_layer(layer).expect("nodes").0[0].nodes.len(), 4);
        assert!(
            flattened
                .document
                .apply(&[Operation::Insert {
                    parent: "sample".into(),
                    index: None,
                    layer: Arc::clone(document.shared_layer("left").expect("former operand"))
                }])
                .is_err()
        );
        let turned = flattened
            .document
            .apply(&operations(json!([
                {"op":"set","id":"result","fields":{"transform":{"rotation":30.}}}
            ])))
            .expect("rotate")
            .document;
        let baked = turned.apply(&[flatten("result")]).expect("bake transform");
        let result = baked.document.layer("result").expect("baked");
        assert!(result.transform.is_identity());
        let area = result.bounds;
        for (actual, expected) in [area.x, area.y, area.width, area.height]
            .into_iter()
            .zip([243.35, 260.18, 63.30, 59.64])
        {
            assert!((actual - expected).abs() < 0.01);
        }
        assert_eq!(
            baked
                .document
                .revert(&baked.inverse)
                .expect("undo")
                .document,
            turned
        );
    }

    #[test]
    fn flatten_in_a_main_updates_its_copy_without_losing_local_paint_and_rejects_direct_edits() {
        let doc = Document::starter()
            .apply(&operations(json!([
                {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
                {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":680,"y":0}
            ])))
            .expect("component")
            .document;
        let id = &doc.layer("copy").expect("instance").children()[0].id;
        let document = doc
            .apply(&operations(json!([
                {"op":"set","id":id,"fields":{"fill":"#ED31AA"}}
            ])))
            .expect("override")
            .document;
        assert!(document.apply(&[flatten(id)]).is_err());
        let converted = document.apply(&[flatten("a")]).expect("main shape");
        let scene = Scene::for_document(&converted.document, &converted.document.pages[1])
            .expect("preview");
        let child = &scene.get(id).expect("old instance layer ID").layer;
        assert!(matches!(child.kind, Kind::Path { .. }));
        assert_eq!(child.component.source(), Some("a"));
        assert!(!child.can_flatten());
        assert_eq!(child.fill, "#ED31AA");
        assert_eq!(
            converted
                .document
                .revert(&converted.inverse)
                .expect("undo")
                .document,
            document
        );
    }

    #[test]
    fn an_empty_result_a_locked_ancestor_or_an_unsupported_shape_cannot_consume_the_originals() {
        let doc = Document::starter();
        let ops = operations(json!([
            {"op":"insert","parent":"sample","layer":{
                "id":"empty","name":"Intersection","combination":"intersection",
                "bounds":{"x":0,"y":0,"width":64,"height":64},"fill":"#4351FC",
                "kind":{"type":"group","children":[
                    {"id":"left","name":"First","kind":{"type":"rectangle"},"bounds":{"x":0,"y":0,"width":8,"height":8},"fill":"#B1B2B5"},
                    {"id":"right","name":"Second","kind":{"type":"rectangle"},"bounds":{"x":24,"y":24,"width":8,"height":8},"fill":"#B1B2B5"}
                ]}
            }},
            {"op":"set","id":"board","fields":{"locked":true}}
        ]));
        let guarded = doc.apply(&ops).expect("guarded figures").document;
        assert!(!doc.layer("board").expect("board").can_edit_nodes());
        assert!(
            !guarded
                .layer("empty")
                .expect("original group")
                .can_flatten()
        );
        assert!(guarded.apply(&[flatten("empty")]).is_err());
        assert!(guarded.apply(&[flatten("a")]).is_err());
        assert!(doc.apply(&[flatten("a"), flatten("board")]).is_err());
        assert!(matches!(
            doc.layer("a").expect("untouched").kind,
            Kind::Rectangle
        ));
        assert_eq!(
            guarded.layer("empty").expect("original").children().len(),
            2
        );
    }
}
