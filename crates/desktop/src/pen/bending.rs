//! Изгиб участка за точку между соседними узлами.
use super::{Input, point};
use eframe::egui::Pos2;
use etch_core::{
    scene::Item,
    vector::{NodeId, Nodes},
};
use kurbo::{CubicBez, ParamCurve as _, PathSeg, Point, Vec2};

pub(super) struct Bend {
    after: NodeId,
    curve: CubicBez,
    t: f64,
    start: Pos2,
    target: Option<Point>,
}

impl Bend {
    /// При захвате фиксируем параметр кривой. У прямой ручки лежат на третях хорды.
    pub(super) fn begin(nodes: &Nodes, input: &Input) -> Option<Self> {
        if !input.modifiers.command || input.modifiers.alt {
            return None;
        }
        let (after @ [part, index], _) = nodes.nearest(input.point, input.tolerance)?;
        let contour = &nodes.0[part];
        // Замыкающая команда Z не задаёт отдельную кривую для изгиба.
        contour.nodes.get(index + 1)?;
        let curve = match contour.segment(index)? {
            PathSeg::Line(line) => {
                let offset = (line.p1 - line.p0) / 3.;
                CubicBez::new(line.p0, line.p0 + offset, line.p1 - offset, line.p1)
            }
            PathSeg::Cubic(curve) => curve,
            PathSeg::Quad(_) => return None,
        };
        Some(Self {
            after,
            curve,
            t: curve_parameter(curve, input.point, 10),
            start: input.world,
            target: None,
        })
    }

    pub(super) fn motion(&mut self, item: &Item, input: &Input, pixels: bool, zoom: f32) {
        let Some(current) = input.drag_target(self.start, pixels, zoom, self.dragging()) else {
            return;
        };
        let (x, y) = item.local(point(current));
        self.target = Some(Point::new(f64::from(x), f64::from(y)));
    }

    pub(super) const fn dragging(&self) -> bool {
        self.target.is_some()
    }

    /// Щелчок по прямой выгибает её, повторный щелчок по кривой возвращает прямую.
    pub(super) fn apply(&self, nodes: &mut Nodes) -> bool {
        let [part, index] = self.after;
        let Some([a, b]) = nodes
            .0
            .get_mut(part)
            .and_then(|c| c.nodes.get_mut(index..=index + 1))
        else {
            return false;
        };
        let (first, last) = if let Some(target) = self.target {
            self.handles(target)
        } else if a.outgoing.is_some() || b.incoming.is_some() {
            a.outgoing = None;
            b.incoming = None;
            return true;
        } else {
            let chord = b.point - a.point;
            let bow = Vec2::new(-chord.y, chord.x) * 0.25;
            (self.curve.p1 + bow, self.curve.p2 + bow)
        };
        a.outgoing = Some(first);
        b.incoming = Some(last);
        true
    }

    /// Наименьшие совместные смещения ручек, при которых захваченная точка попадёт под курсор.
    fn handles(&self, target: Point) -> (Point, Point) {
        let t = self.t;
        let s = 1. - t;
        let left = 3. * s * s * t;
        let right = 3. * s * t * t;
        let weight = left.mul_add(left, right * right);
        if weight < 0.0001 {
            return (self.curve.p1, self.curve.p2);
        }
        let delta = target - self.curve.eval(t);
        (
            self.curve.p1 + delta * (left / weight),
            self.curve.p2 + delta * (right / weight),
        )
    }
}

/// Penpot берёт нижний край после десяти делений для изгиба (точность 0,001) и семи для вставки (0,01).
pub(super) fn curve_parameter(curve: CubicBez, point: Point, steps: u8) -> f64 {
    let distance = |t| curve.eval(t).distance(point);
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..steps {
        let mid = f64::midpoint(lo, hi);
        let a = f64::midpoint(lo, mid);
        let b = f64::midpoint(mid, hi);
        let left = distance(a);
        let right = distance(b);
        if left < right {
            hi = mid;
        } else if left > right {
            lo = mid;
        } else if distance(mid) < distance(lo).min(distance(hi)) {
            (lo, hi) = (a, b);
        } else if distance(lo) < distance(hi) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    lo
}
