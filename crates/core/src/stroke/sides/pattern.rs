//! Подгонка штрихов и точек к длине каждой стороны обводки.
use crate::document::{Alignment, Bounds, Layer, Pattern, Stroke};
use kurbo::{BezPath, Circle, Point, Rect, Shape as _, Vec2};
use num_traits::ToPrimitive as _;

const MAX_ELEMENTS: usize = 16_384;
const TOLERANCE: f64 = 0.05;

struct Edge {
    start: Point,
    along: Vec2,
    inward: Vec2,
    length: f64,
    width: f64,
}

/// Четыре прохода по часовой стрелке, начало каждого совпадает с внешним углом.
fn edges(stroke: &Stroke, frame: Bounds) -> [Edge; 4] {
    let outer = stroke.outer_bounds(frame);
    let [x, y, w, h] = [outer.x, outer.y, outer.width, outer.height].map(f64::from);
    let starts = [
        Point::new(x, y),
        Point::new(x + w, y),
        Point::new(x + w, y + h),
        Point::new(x, y + h),
    ];
    let right = Vec2::new(1., 0.);
    let down = Vec2::new(0., 1.);
    let directions = [right, down, -right, -down];
    let widths = stroke.widths();
    std::array::from_fn(|i| Edge {
        start: starts[i],
        along: directions[i],
        inward: directions[(i + 1) % 4],
        length: [w, h, w, h][i],
        width: f64::from(widths[i]),
    })
}

impl Edge {
    /// Штрихи одной стороны имеют общий коэффициент растяжения и завершающий штрих.
    fn dashes(&self, path: &mut BezPath, pattern: Pattern) -> Option<()> {
        let runs = pattern
            .lengths(self.width.to_f32()?)
            .into_iter()
            .map(f64::from)
            .collect::<Vec<_>>();
        let first = *runs.first()?;
        let period = runs.iter().sum::<f64>();
        let repeats = ((self.length - first) / period)
            .round()
            .max(0.)
            .to_usize()?;
        let scale = self.length / repeats.to_f64()?.mul_add(period, first);
        let mut offset = 0.;
        for _ in 0..repeats {
            for pair in runs.as_chunks::<2>().0 {
                let end = pair[0].mul_add(scale, offset);
                self.dash(path, offset, end)?;
                offset = pair[1].mul_add(scale, end);
            }
        }
        self.dash(path, offset, self.length)
    }

    /// Совпадающие штрихи на стыках образуют единую фигуру даже при частичной прозрачности.
    fn dash(&self, path: &mut BezPath, from: f64, to: f64) -> Option<()> {
        if path.elements().len() >= MAX_ELEMENTS {
            return None;
        }
        let start = self.start + self.along * from;
        let end = self.start + self.along * to + self.inward * self.width;
        path.extend(Rect::from_points(start, end).path_elements(TOLERANCE));
        Some(())
    }

    /// У внутренней и внешней линии центр круга лежит на краю исходного прямоугольника.
    fn dots(&self, path: &mut BezPath, alignment: Alignment) -> Option<()> {
        let fraction = match alignment {
            Alignment::Inner => 0.,
            Alignment::Center => 0.5,
            Alignment::Outer => 1.,
        };
        let radius = if alignment == Alignment::Center {
            self.width / 2.
        } else {
            self.width
        };
        let start = self.start + self.inward * (self.width * fraction);
        let count = (self.length / (self.width + 5.))
            .round()
            .max(1.)
            .to_usize()?;
        let advance = self.length / count.to_f64()?;
        for i in 0..count {
            if path.elements().len() >= MAX_ELEMENTS {
                return None;
            }
            let center = start + self.along * (i.to_f64()? * advance);
            path.extend(Circle::new(center, radius).path_elements(TOLERANCE));
        }
        Some(())
    }
}

/// Дуги в углах пунктирной линии остаются закрашенными до касания с прямыми участками.
fn corners(path: &mut BezPath, edges: &[Edge; 4], radii: [f32; 4], outside: f64) {
    for (i, radius) in radii.into_iter().map(f64::from).enumerate() {
        let edge = &edges[i];
        let previous = edges[(i + 3) % 4].width;
        let span = |width: f64| outside.mul_add(width, radius).max(width);
        let (x, y) = (span(previous), span(edge.width));
        if x > previous || y > edge.width {
            let end = edge.start + edge.along * x + edge.inward * y;
            path.extend(Rect::from_points(edge.start, end).path_elements(TOLERANCE));
        }
    }
}

/// Рисунок с ненулевой заливкой до отсечения по полосе обводки.
pub(super) fn marks(stroke: &Stroke, layer: &Layer, frame: Bounds) -> Option<BezPath> {
    let edges = edges(stroke, frame);
    let mut ink = BezPath::new();
    for edge in &edges {
        if edge.width <= 0. {
            continue;
        }
        if stroke.pattern == Pattern::Dotted {
            edge.dots(&mut ink, stroke.alignment)?;
        } else {
            edge.dashes(&mut ink, stroke.pattern)?;
        }
    }
    if stroke.pattern != Pattern::Dotted {
        corners(
            &mut ink,
            &edges,
            layer.corner_radii(frame, 0.),
            f64::from(stroke.outside()),
        );
    }
    (ink.elements().len() <= MAX_ELEMENTS).then_some(ink)
}
