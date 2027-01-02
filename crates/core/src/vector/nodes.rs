mod topology;

use super::Vector;
use crate::{
    document::{Bounds, Document, Kind, Layer},
    edit::Properties,
    scene::Scene,
};
use kurbo::{BezPath, CubicBez, Line, ParamCurveNearest as _, PathEl, PathSeg, Point, Vec2};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Zero-based contour and anchor indices, in the order returned by `get_path`.
pub type NodeId = [usize; 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Incoming,
    Outgoing,
}

/// Coordinates are relative to the unrotated top-left of the layer, before the edit.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum PathEdit {
    Move {
        nodes: Vec<NodeId>,
        delta: [f64; 2],
    },
    Handle {
        node: NodeId,
        control: Control,
        point: [f64; 2],
        #[serde(default)]
        mirror: bool,
    },
    Insert {
        after: NodeId,
        t: f64,
    },
    Delete {
        nodes: Vec<NodeId>,
    },
    Corner {
        nodes: Vec<NodeId>,
    },
    Smooth {
        nodes: Vec<NodeId>,
    },
    /// Connect two open endpoints, or close the loop if they share a contour.
    Join {
        nodes: [NodeId; 2],
    },
    /// Cut at each selected anchor and remove only edges whose two ends are selected.
    Separate {
        nodes: Vec<NodeId>,
    },
    Close {
        contour: usize,
        closed: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Node {
    pub point: Point,
    pub incoming: Option<Point>,
    pub outgoing: Option<Point>,
}

impl Node {
    #[must_use]
    pub const fn corner(point: Point) -> Self {
        Self {
            point,
            incoming: None,
            outgoing: None,
        }
    }

    fn translate(&mut self, delta: Vec2) {
        self.point += delta;
        if let Some(value) = &mut self.incoming {
            *value += delta;
        }
        if let Some(value) = &mut self.outgoing {
            *value += delta;
        }
    }

    pub fn handle(&mut self, control: Control, point: Point, mirror: bool) {
        let (target, opposite) = match control {
            Control::Incoming => (&mut self.incoming, &mut self.outgoing),
            Control::Outgoing => (&mut self.outgoing, &mut self.incoming),
        };
        *target = Some(point);
        if mirror {
            *opposite = Some(self.point + (self.point - point));
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contour {
    pub nodes: Vec<Node>,
    pub closed: bool,
}

impl Contour {
    const fn next(&self, index: usize) -> Option<usize> {
        if index + 1 < self.nodes.len() {
            Some(index + 1)
        } else if self.closed && self.nodes.len() > 1 {
            Some(0)
        } else {
            None
        }
    }

    #[must_use]
    pub fn segment(&self, index: usize) -> Option<PathSeg> {
        let a = self.nodes.get(index)?;
        let b = &self.nodes[self.next(index)?];
        Some(if a.outgoing.is_none() && b.incoming.is_none() {
            PathSeg::Line(Line::new(a.point, b.point))
        } else {
            PathSeg::Cubic(CubicBez::new(
                a.point,
                a.outgoing.unwrap_or(a.point),
                b.incoming.unwrap_or(b.point),
                b.point,
            ))
        })
    }

    fn append(&self, path: &mut BezPath) {
        let Some(first) = self.nodes.first() else {
            return;
        };
        path.move_to(first.point);
        for index in 0..self.nodes.len() {
            match self.segment(index) {
                Some(PathSeg::Cubic(curve)) => path.curve_to(curve.p1, curve.p2, curve.p3),
                Some(PathSeg::Line(edge)) if index + 1 < self.nodes.len() => path.line_to(edge.p1),
                _ => (),
            }
        }
        if self.closed {
            path.close_path();
        }
    }

    fn split(&mut self, index: usize, t: f64) -> Result<(), String> {
        if !(t > 0. && t < 1.) || self.nodes.get(index).is_none() {
            return Err("select a segment and a fraction between 0 and 1".into());
        }
        let next = self.next(index).ok_or("no segment after this node")?;
        let a = self.nodes[index];
        let b = self.nodes[next];
        let node = if a.outgoing.is_none() && b.incoming.is_none() {
            Node::corner(a.point.lerp(b.point, t))
        } else {
            let first = a.outgoing.unwrap_or(a.point);
            let second = b.incoming.unwrap_or(b.point);
            let left = a.point.lerp(first, t);
            let center = first.lerp(second, t);
            let right = second.lerp(b.point, t);
            let incoming = left.lerp(center, t);
            let outgoing = center.lerp(right, t);
            self.nodes[index].outgoing = Some(left);
            self.nodes[next].incoming = Some(right);
            Node {
                point: incoming.lerp(outgoing, t),
                incoming: Some(incoming),
                outgoing: Some(outgoing),
            }
        };
        self.nodes.insert(index + 1, node);
        Ok(())
    }

    fn smooth(&mut self, index: usize) {
        let previous = index
            .checked_sub(1)
            .or_else(|| self.closed.then(|| self.nodes.len() - 1));
        let next = self.next(index);
        let point = self.nodes[index].point;
        let a = previous.map_or(point, |i| self.nodes[i].point);
        let b = next.map_or(point, |i| self.nodes[i].point);
        let direction = b - a;
        if direction.hypot() > f64::EPSILON {
            let unit = direction.normalize() / 3.;
            self.nodes[index].incoming = previous.map(|_| point - unit * point.distance(a));
            self.nodes[index].outgoing = next.map(|_| point + unit * point.distance(b));
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Nodes(pub Vec<Contour>);

impl Nodes {
    #[must_use]
    pub fn for_layer(layer: &Layer) -> Option<Self> {
        let Kind::Path { path } = &layer.kind else {
            return None;
        };
        Some(Self::for_path(path, layer.bounds))
    }

    /// Размещает сохранённый путь или предварительный контур фигуры в локальной системе слоя.
    #[must_use]
    pub fn for_path(path: &Vector, frame: Bounds) -> Self {
        let outline = path.placed(Bounds::new(0., 0., frame.width, frame.height));
        Self::read(&outline)
    }

    #[must_use]
    pub fn read(path: &BezPath) -> Self {
        let mut contours = Vec::new();
        let mut current = Contour::default();
        for element in path.iter() {
            let node = match element {
                PathEl::MoveTo(point) => {
                    if !current.nodes.is_empty() {
                        contours.push(std::mem::take(&mut current));
                    }
                    Node::corner(point)
                }
                PathEl::LineTo(point) => Node::corner(point),
                PathEl::QuadTo(handle, point) => {
                    if let Some(previous) = current.nodes.last_mut() {
                        previous.outgoing = Some(previous.point.lerp(handle, 2. / 3.));
                    }
                    Node {
                        incoming: Some(point.lerp(handle, 2. / 3.)),
                        ..Node::corner(point)
                    }
                }
                PathEl::CurveTo(first, second, point) => {
                    if let Some(previous) = current.nodes.last_mut() {
                        previous.outgoing = (first != previous.point).then_some(first);
                    }
                    Node {
                        incoming: (second != point).then_some(second),
                        ..Node::corner(point)
                    }
                }
                PathEl::ClosePath => {
                    current.closed = true;
                    if current.nodes.len() > 2
                        && let Some(last) = current.nodes.last().copied()
                        && last.point.distance(current.nodes[0].point) < 0.000_001
                    {
                        current.nodes[0].incoming = last.incoming;
                        current.nodes.pop();
                    }
                    continue;
                }
            };
            current.nodes.push(node);
        }
        if !current.nodes.is_empty() {
            contours.push(current);
        }
        Self(contours)
    }

    #[must_use]
    pub fn outline(&self) -> BezPath {
        let mut path = BezPath::new();
        for contour in &self.0 {
            contour.append(&mut path);
        }
        path
    }

    #[must_use]
    pub fn node(&self, [contour, index]: NodeId) -> Option<&Node> {
        self.0.get(contour)?.nodes.get(index)
    }

    #[must_use]
    pub fn nearest(&self, point: Point, tolerance: f64) -> Option<(NodeId, f64)> {
        let mut closest = tolerance.powi(2);
        let mut segment = None;
        for (part, contour) in self.0.iter().enumerate() {
            for index in 0..contour.nodes.len() {
                if let Some(edge) = contour.segment(index) {
                    let nearest = edge.nearest(point, 0.001);
                    if nearest.distance_sq < closest {
                        closest = nearest.distance_sq;
                        segment = Some(([part, index], nearest.t));
                    }
                }
            }
        }
        segment
    }
}

impl PathEdit {
    /// Apply to a transient set of nodes for a preview or a commit.
    ///
    /// # Errors
    /// Rejects missing nodes, invalid coordinates and removal of the final segment.
    pub fn apply(&self, path: &mut Nodes) -> Result<(), String> {
        let contour = |index: usize| {
            (index < path.0.len())
                .then_some(index)
                .ok_or("missing contour")
        };
        let selected = match self {
            Self::Join { nodes } => return path.join(*nodes),
            Self::Insert {
                after: [part, index],
                t,
            } => {
                let part = contour(*part)?;
                return path.0[part].split(*index, *t);
            }
            Self::Handle {
                node: [part, index],
                control,
                point: [x, y],
                mirror,
            } => {
                let part = contour(*part)?;
                let node = path.0[part]
                    .nodes
                    .get_mut(*index)
                    .ok_or("missing path node")?;
                node.handle(*control, super::point(*x, *y)?, *mirror);
                return Ok(());
            }
            Self::Close {
                contour: part,
                closed,
            } => {
                let part = contour(*part)?;
                path.0[part].closed = *closed;
                return Ok(());
            }
            Self::Move { nodes, .. }
            | Self::Delete { nodes }
            | Self::Separate { nodes }
            | Self::Smooth { nodes }
            | Self::Corner { nodes } => nodes,
        };
        if selected.is_empty()
            || selected.len() > 16384
            || selected.iter().any(|id| path.node(*id).is_none())
        {
            return Err("select existing path nodes".into());
        }
        let mut selected = selected.clone();
        selected.sort_unstable();
        selected.dedup();
        if matches!(self, Self::Separate { .. }) {
            return path.separate(&selected);
        }
        for [part, index] in selected.into_iter().rev() {
            let contour = &mut path.0[part];
            let node = &mut contour.nodes[index];
            match self {
                Self::Move {
                    delta: [dx, dy], ..
                } => node.translate(super::point(*dx, *dy)?.to_vec2()),
                Self::Delete { .. } => {
                    contour.nodes.remove(index);
                }
                Self::Corner { .. } => *node = Node::corner(node.point),
                Self::Smooth { .. } => contour.smooth(index),
                _ => return Err("invalid path edit".into()),
            }
        }
        if matches!(self, Self::Delete { .. }) {
            path.0.retain(|contour| contour.nodes.len() > 1);
            if path.0.is_empty() {
                return Err("a path needs at least one segment".into());
            }
        }
        Ok(())
    }

    pub(crate) fn fields(&self, doc: &Document, id: &str) -> Result<Properties, String> {
        let page = doc.page_for(id).ok_or("missing layer")?;
        let projected = crate::scene::project(
            &page.layers,
            &doc.tokens.resolve()?,
            &crate::component::Components::collect(doc)?,
            doc,
            None,
        )?;
        let scene = Scene::from_layers(projected.as_deref().unwrap_or(&page.layers));
        let item = scene.get(id).ok_or("missing path")?;
        let mut nodes =
            Nodes::for_layer(&item.layer).ok_or_else(|| format!("{id} is not a path"))?;
        self.apply(&mut nodes)?;
        nodes.fields_for(&scene, id)
    }
}

impl Nodes {
    /// Подгоняет рамку после изменения одного или нескольких узлов в исходных локальных осях.
    ///
    /// # Errors
    /// Возвращает ошибку для отсутствующего слоя, недопустимой геометрии или слоя без контура.
    pub fn fields_for(&self, scene: &Scene, id: &str) -> Result<Properties, String> {
        let item = scene.get(id).ok_or("missing path")?;
        let layer = &item.layer;
        let vector = Vector::fitted(&self.outline(), layer.node_path()?.even_odd())?;
        let old = layer.bounds;
        let next = vector.view_box();
        let (cx, cy) = next.center();
        let (cx, cy) = layer.transform.point(old, (old.x + cx, old.y + cy));
        let free = !item.managed(scene);
        let x = cx - next.width / 2.;
        let y = cy - next.height / 2.;
        let changed = |a: f32, b: f32| (a - b).abs() > 0.0001;
        Ok(Properties {
            x: (free && changed(x, old.x)).then_some(x),
            y: (free && changed(y, old.y)).then_some(y),
            width: changed(next.width, old.width).then_some(next.width),
            height: changed(next.height, old.height).then_some(next.height),
            vector: Some(Arc::new(vector)),
            ..Properties::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::Operation;
    use serde_json::{Value, json};

    fn read(data: &str) -> Nodes {
        Nodes::read(&BezPath::from_svg(data).expect("path"))
    }

    fn edit(path: &mut Nodes, action: &Value) -> Result<(), String> {
        serde_json::from_value::<PathEdit>(action.clone())
            .map_err(|error| error.to_string())?
            .apply(path)
    }

    #[test]
    fn joining_open_endpoints_orients_both_curves_and_keeps_unrelated_contours() {
        let data = "M10 40 C20 0 30 0 40 40 M60 10 L65 16 Z M70 40 C80 70 90 70 100 40";
        for (ends, expected) in [
            (
                [[0, 1], [2, 0]],
                "M10 40 C20 0 30 0 40 40 L70 40 C80 70 90 70 100 40",
            ),
            (
                [[2, 1], [0, 0]],
                "M40 40 C30 0 20 0 10 40 L100 40 C90 70 80 70 70 40",
            ),
            (
                [[0, 1], [2, 1]],
                "M10 40 C20 0 30 0 40 40 L100 40 C90 70 80 70 70 40",
            ),
            (
                [[0, 0], [2, 0]],
                "M40 40 C30 0 20 0 10 40 L70 40 C80 70 90 70 100 40",
            ),
        ] {
            let mut path = read(data);
            edit(&mut path, &json!({"type":"join","nodes":ends})).expect("join");
            assert_eq!(path, read(&format!("{expected} M60 10 L65 16 Z")));
            assert_eq!(Nodes::read(&path.outline()), path);
        }
    }

    #[test]
    fn joining_an_open_loop_restores_the_original_curved_closing_edge() {
        let mut path = read("M0 0 L40 0 L40 40 C30 55 -20 10 0 0");
        edit(&mut path, &json!({"type":"join","nodes":[[0,3],[0,0]]})).expect("close");
        assert_eq!(path, read("M0 0 L40 0 L40 40 C30 55 -20 10 0 0 Z"));
        assert_eq!(Nodes::read(&path.outline()), path);
    }

    #[test]
    fn joining_coincident_endpoints_retains_both_handles_without_creating_a_zero_length_segment() {
        let mut path = read("M0 10 C1 3 19 3 20 10 M20 10 C22 18 42 13 45 4");
        edit(&mut path, &json!({"type":"join","nodes":[[0,1],[1,0]]})).expect("join");
        assert_eq!(path, read("M0 10 C1 3 19 3 20 10 C22 18 42 13 45 4"));
    }

    #[test]
    fn invalid_join_selections_leave_all_contours_untouched() {
        let path = read("M0 0 L20 0 L40 10 M40 0 L50 20 L60 0 Z");
        for ends in [
            json!([]),
            json!([[0, 0]]),
            json!([[0, 0], [0, 0]]),
            json!([[0, 1], [0, 2]]),
            json!([[0, 0], [1, 0]]),
            json!([[0, 2], [9, 9]]),
            json!([[0, 0], [0, 2], [1, 0]]),
        ] {
            let mut next = path.clone();
            assert!(edit(&mut next, &json!({"type":"join","nodes":ends})).is_err());
            assert_eq!(next, path);
        }
    }

    #[test]
    fn separating_one_interior_node_keeps_both_cubic_segments_and_can_be_rejoined() {
        let mut path = read("M0 10 C1 3 19 3 20 10 C22 18 42 13 45 4");
        let original = path.clone();
        edit(&mut path, &json!({"type":"separate","nodes":[[0,1]]})).expect("break");
        assert_eq!(path, read("M0 10 C1 3 19 3 20 10 M20 10 C22 18 42 13 45 4"));
        assert_eq!(Nodes::read(&path.outline()), path);
        edit(&mut path, &json!({"type":"join","nodes":[[0,1],[1,0]]})).expect("join");
        assert_eq!(path, original);
    }

    #[test]
    fn separating_adjacent_nodes_removes_only_their_common_edge_on_open_and_closed_contours() {
        let mut path =
            read("M1 1 C2 1 4 3 5 5 L9 1 C12 0 15 0 20 1 M40 0 L50 0 L50 10 C45 11 41 2 40 0 Z");
        edit(
            &mut path,
            &json!({"type":"separate","nodes":[[1,2],[0,2],[0,1],[1,0]]}),
        )
        .expect("remove two edges");
        assert_eq!(
            path,
            read("M1 1 C2 1 4 3 5 5 M9 1 C12 0 15 0 20 1 M40 0 L50 0 L50 10")
        );
        assert_eq!(Nodes::read(&path.outline()), path);
    }

    #[test]
    fn multiple_cuts_unroll_a_closed_path_at_the_selected_nodes_and_preserve_the_wraparound_arc() {
        let mut path = read("M0 0 L30 0 L30 30 L0 30 C-8 28 -12 7 0 0 Z");
        edit(
            &mut path,
            &json!({"type":"separate","nodes":[[0,3],[0,1],[0,1]]}),
        )
        .expect("two cuts");
        assert_eq!(
            path,
            read("M30 0 L30 30 L0 30 M0 30 C-8 28 -12 7 0 0 L30 0")
        );
        assert_eq!(Nodes::read(&path.outline()), path);
    }

    #[test]
    fn cutting_a_closed_contour_at_one_anchor_keeps_the_curve_returning_to_that_anchor() {
        let mut path = read("M0 0 L30 0 L30 30 C8 28 -12 7 0 0 Z");
        let original = path.clone();
        edit(&mut path, &json!({"type":"separate","nodes":[[0,0]]})).expect("open");
        assert_eq!(path, read("M0 0 L30 0 L30 30 C8 28 -12 7 0 0"));
        edit(&mut path, &json!({"type":"join","nodes":[[0,0],[0,3]]})).expect("close");
        assert_eq!(path, original);
    }

    #[test]
    fn disjoint_segment_cuts_retain_the_wrapping_curve_and_fail_as_a_whole() {
        let mut path = read("M0 0 L40 0 L40 40 L0 40 C-10 40 -10 0 0 0 Z");
        let before = path.clone();
        assert!(path.remove_segments(vec![[0, 0], [0, 9]]).is_err());
        assert_eq!(path, before);
        assert!(
            path.remove_segments(vec![[0, 0], [0, 1], [0, 2], [0, 3]])
                .is_err()
        );
        assert_eq!(path, before);
        path.remove_segments(vec![[0, 2], [0, 0], [0, 2]])
            .expect("two cuts");
        assert_eq!(path, read("M40 0 L40 40 M0 40 C-10 40 -10 0 0 0"));
    }

    #[test]
    fn invalid_breaks_never_erase_the_last_segment_or_partially_change_the_path() {
        let original = read("M0 0 L50 0 L20 40");
        for selected in [
            json!([]),
            json!([[0, 0]]),
            json!([[0, 2]]),
            json!([[0, 1], [0, 9]]),
            json!([[0, 0], [0, 1], [0, 2]]),
        ] {
            let mut path = original.clone();
            assert!(edit(&mut path, &json!({"type":"separate","nodes":selected})).is_err());
            assert_eq!(path, original);
        }
    }

    #[test]
    fn joining_is_one_serializable_document_edit_with_exact_undo_and_redo() {
        let insert: Operation =
            serde_json::from_value(json!({"op":"insert","parent":"board","layer":{
                "id":"wave","name":"wave","kind":{"type":"path","path":{
                    "d":"M0 0 C10 20 20 20 40 0 M80 40 L100 20","even_odd":true,
                    "view_box":{"x":0,"y":0,"width":100,"height":40}}},
                "bounds":{"x":40,"y":60,"width":100,"height":40},"fill":"#4351FC",
                "transform":{"rotation":35,"flip_y":true}
            }}))
            .expect("path");
        let initial = Document::starter()
            .apply(&[insert])
            .expect("create")
            .document;
        let operation: Operation = serde_json::from_value(json!({
            "op":"edit_path","id":"wave","action":{"type":"join","nodes":[[0,1],[1,0]]}
        }))
        .expect("join operation");
        let changed = initial.apply(&[operation]).expect("join");
        let layer = changed.document.layer("wave").expect("wave");
        let previous = initial.layer("wave").expect("previous");
        assert_eq!(layer.bounds, previous.bounds);
        assert_eq!(layer.transform, previous.transform);
        assert!(layer.path().expect("path").even_odd());
        assert_eq!(
            Nodes::for_layer(layer).expect("nodes"),
            read("M0 0 C10 20 20 20 40 0 L80 40 L100 20")
        );
        let undo = changed.document.revert(&changed.inverse).expect("undo");
        assert_eq!(undo.document, initial);
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            changed.document
        );
    }
}
