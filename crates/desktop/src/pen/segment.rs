//! Выбор участка и добавление узла в режиме перемещения точек.
use super::{Change, Input, bending::curve_parameter, selection::Parts};
use eframe::egui::Pos2;
use etch_core::{
    scene::Item,
    vector::{NodeId, Nodes, PathEdit},
};
use kurbo::{CubicBez, ParamCurve as _, PathSeg, Point};

/// Как в Penpot, середина определяется по длине ломаной из ста отрезков.
fn arc_midpoint(curve: CubicBez) -> f64 {
    const SAMPLES: usize = 100;
    let mut previous = curve.p0;
    let mut distances = [0.; SAMPLES];
    let mut total = 0.;
    let number = |i: usize| f64::from(u16::try_from(i).unwrap_or_default());
    for (index, distance) in distances.iter_mut().enumerate() {
        let point = curve.eval(number(index + 1) / number(SAMPLES));
        total += point.distance(previous);
        *distance = total;
        previous = point;
    }
    if total < 0.0001 {
        return 0.5;
    }
    let half = total * 0.5;
    let index = distances.partition_point(|d| *d < half);
    let start = if index == 0 { 0. } else { distances[index - 1] };
    let length = distances[index] - start;
    let fraction = if length < 0.0001 {
        0.
    } else {
        (half - start) / length
    };
    (number(index) + fraction) / number(SAMPLES)
}

enum Click {
    Select,
    Toggle,
    Split(f64),
    Remove,
    Cancel,
}

pub(super) struct Segment {
    ends: [NodeId; 2],
    start: Pos2,
    click: Click,
    alt: bool,
    pub(super) preview: Option<PathEdit>,
}

impl Segment {
    pub(super) fn begin(nodes: &Nodes, input: &Input, zoom: f32) -> Option<Self> {
        let scale = f64::from(zoom);
        let (after @ [part, index], nearest) = nodes.nearest(input.point, 7.5 / scale)?;
        let contour = &nodes.0[part];
        let next = (index + 1) % contour.nodes.len();
        let edge = contour.segment(index)?;
        let keys = input.modifiers;
        let click = if keys.command && keys.alt {
            Click::Remove
        } else if keys.shift && !keys.alt {
            Click::Toggle
        } else if next == 0 || keys.command {
            Click::Select
        } else {
            let t = match edge {
                PathSeg::Cubic(curve) if keys.alt => curve_parameter(curve, input.point, 7),
                PathSeg::Cubic(curve) => arc_midpoint(curve),
                _ if keys.alt => nearest,
                _ => 0.5,
            };
            if t > 0. && t < 1. && input.point.distance(edge.eval(t)) * scale <= 12. {
                Click::Split(t)
            } else {
                Click::Select
            }
        };
        Some(Self {
            ends: [after, [part, next]],
            start: input.world,
            click,
            alt: keys.alt,
            preview: None,
        })
    }

    pub(super) fn marker(&self, nodes: &Nodes) -> Option<Point> {
        let Click::Split(t) = self.click else {
            return None;
        };
        let [part, index] = self.ends[0];
        Some(nodes.0[part].segment(index)?.eval(t))
    }

    /// При перемещении сохраняется уже выделенный набор, иначе выбирается захваченный участок.
    pub(super) fn motion(
        &mut self,
        item: &Item,
        input: &Input,
        selected: &mut Parts,
        pixels: bool,
        zoom: f32,
    ) {
        let Some(mut target) = input.drag_target(self.start, pixels, zoom, self.preview.is_some())
        else {
            return;
        };
        if self.alt {
            // Протягивание с Alt не должно превращаться во вставку или вырезание участка.
            self.click = Click::Cancel;
            return;
        }
        if !selected.segments.contains(&self.ends)
            && !self.ends.iter().all(|n| selected.nodes.contains(n))
        {
            self.select(selected);
        }
        let origin = Point::new(f64::from(self.start.x), f64::from(self.start.y));
        if input.modifiers.shift {
            target = super::drawing::constrained(origin, target);
        }
        let local = |point| {
            let (x, y) = item.local(super::point(point));
            Point::new(f64::from(x), f64::from(y))
        };
        let delta = local(target) - local(origin);
        self.preview = Some(PathEdit::Move {
            nodes: selected.moving_nodes(),
            delta: [delta.x, delta.y],
        });
    }

    fn select(&self, selected: &mut Parts) {
        if matches!(self.click, Click::Toggle) {
            if selected.segments.remove(&self.ends) {
                return;
            }
        } else {
            *selected = Parts::default();
        }
        selected.segments.insert(self.ends);
    }

    pub(super) fn finish(self, selected: &mut Parts) -> Option<Change> {
        if let Some(action) = self.preview {
            return Some(Change::Nodes(action));
        }
        let after = self.ends[0];
        match self.click {
            Click::Split(t) => Some(Change::Nodes(PathEdit::Insert { after, t })),
            Click::Remove => Some(Change::RemoveSegments(vec![after])),
            Click::Cancel => None,
            Click::Select | Click::Toggle => {
                self.select(selected);
                None
            }
        }
    }
}
