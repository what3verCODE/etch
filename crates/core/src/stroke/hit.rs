//! Hit testing follows the projected curve in document units, independent of zoom.
use super::Cap;
use crate::document::{Alignment, Stroke};
use kurbo::{
    Affine, BezPath, ParamCurve as _, ParamCurveArclen as _, ParamCurveNearest as _, PathEl,
    PathSeg, Point,
};

const ACCURACY: f64 = 0.001;

fn degenerate(segment: &PathSeg) -> bool {
    if segment.start() != segment.end() {
        return false;
    }
    let curve = segment.to_cubic();
    curve.p0 == curve.p1 && curve.p0 == curve.p2
}

// An endpoint may have coincident control points. Find the first real tangent
// instead of rounding a flat end just because the derivative vanishes there.
fn endpoint(segment: PathSeg, point: Point, cap: Cap, radius: f64) -> bool {
    let curve = segment.to_cubic();
    let Some(next) = [curve.p1, curve.p2, curve.p3]
        .into_iter()
        .find(|&p| p != curve.p0)
    else {
        return false;
    };
    let axis = (curve.p0 - next).normalize();
    let delta = point - curve.p0;
    let along = delta.dot(axis);
    if along <= 0. || cap == Cap::Round {
        delta.dot(delta) <= radius * radius
    } else {
        cap == Cap::Square && along <= radius && axis.cross(delta).abs() <= radius
    }
}

fn covers(segment: PathSeg, point: Point, radius: f64, start: Cap, end: Cap) -> bool {
    let near = segment.nearest(point, ACCURACY);
    if near.distance_sq > 2. * radius * radius {
        return false;
    }
    if near.t <= f64::EPSILON {
        endpoint(segment, point, start, radius)
    } else if near.t >= 1. - f64::EPSILON {
        endpoint(segment.reverse(), point, end, radius)
    } else {
        near.distance_sq <= radius * radius
    }
}

struct Pen {
    radius: f64,
    cap: Cap,
    pattern: Vec<f32>,
    period: f64,
}

impl Pen {
    fn new(stroke: &Stroke, alignment: Alignment) -> Self {
        let pattern = stroke.pattern.lengths(stroke.width);
        let width = f64::from(stroke.width);
        Self {
            radius: if alignment == Alignment::Center {
                width / 2.
            } else {
                width
            },
            cap: stroke.line_cap(),
            period: pattern.iter().map(|&n| f64::from(n)).sum(),
            pattern,
        }
    }

    fn contour(&self, elements: &[PathEl], place: Affine, point: Point) -> bool {
        let closed = matches!(elements.last(), Some(PathEl::ClosePath));
        let mut segments = kurbo::segments(elements.iter().copied())
            .map(|s| place * s)
            .filter(|s| !degenerate(s))
            .peekable();
        let mut start = if closed { Cap::Round } else { self.cap };
        let mut offset = 0.;
        while let Some(segment) = segments.next() {
            if self.pattern.is_empty() {
                let end = if closed || segments.peek().is_some() {
                    Cap::Round
                } else {
                    self.cap
                };
                if covers(segment, point, self.radius, start, end) {
                    return true;
                }
                start = Cap::Round;
            } else {
                let length = segment.arclen(ACCURACY);
                if self.dashed(segment, point, offset, length) {
                    return true;
                }
                offset += length;
            }
        }
        false
    }

    fn dashed(&self, segment: PathSeg, point: Point, offset: f64, length: f64) -> bool {
        let nearest = segment.nearest(point, ACCURACY);
        if nearest.distance_sq > 2. * self.radius * self.radius || length <= 0. {
            return false;
        }
        // Check the adjacent repeats rather than expanding every dash on a
        // potentially very long segment. Dash phase restarts at each MoveTo.
        let along = if nearest.t <= f64::EPSILON {
            offset
        } else if nearest.t >= 1. - f64::EPSILON {
            offset + length
        } else {
            offset + segment.subsegment(0.0..nearest.t).arclen(ACCURACY)
        };
        let base = (along / self.period).floor() * self.period;
        let to_parameter =
            |distance: f64| segment.inv_arclen((distance - offset).clamp(0., length), ACCURACY);
        let end = offset + length;
        for mut from in [base - self.period, base, base + self.period] {
            if from < 0. || from >= end {
                continue;
            }
            for &[dash, gap] in self.pattern.as_chunks::<2>().0 {
                let to = from + f64::from(dash);
                if dash == 0. && from >= offset && from < end {
                    let center = segment.eval(to_parameter(from));
                    if point.distance(center) <= self.radius {
                        return true;
                    }
                } else if to > offset && from < end {
                    let piece = segment.subsegment(to_parameter(from)..to_parameter(to));
                    let start_cap = if from < offset { Cap::Round } else { self.cap };
                    let end_cap = if to > end { Cap::Round } else { self.cap };
                    if covers(piece, point, self.radius, start_cap, end_cap) {
                        return true;
                    }
                }
                from = to + f64::from(gap);
            }
        }
        false
    }
}

impl Stroke {
    pub(crate) fn hits_contour(
        &self,
        path: &BezPath,
        place: Affine,
        point: Point,
        alignment: Alignment,
    ) -> bool {
        let pen = Pen::new(self, alignment);
        path.elements()
            .chunk_by(|_, next| !matches!(next, PathEl::MoveTo(_)))
            .any(|contour| pen.contour(contour, place, point))
    }
}
