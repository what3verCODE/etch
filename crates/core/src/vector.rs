//! A validated SVG path and the source rectangle mapped to the layer frame.
mod nodes;
use crate::document::{Alignment, Bounds, Stroke};
use kurbo::{BezPath, ParamCurveNearest as _, PathEl, Point, Rect, Shape};
pub use nodes::{Contour, Control, Node, NodeId, Nodes, PathEdit};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use svgtypes::{SimplePathSegment, SimplifyingPathParser};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Source {
    d: String,
    view_box: Bounds,
    #[serde(default)]
    even_odd: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(try_from = "Source")]
#[schemars(with = "Source")]
pub struct Vector {
    #[serde(flatten)]
    source: Source,
    #[serde(skip)]
    outline: BezPath,
    #[serde(skip)]
    open: bool,
    #[serde(skip)]
    overflow: Option<Rect>,
}

fn point(x: f64, y: f64) -> Result<Point, String> {
    if x.abs() <= 100_000_000. && y.abs() <= 100_000_000. {
        Ok(Point::new(x, y))
    } else {
        Err("invalid path coordinate".into())
    }
}

impl TryFrom<Source> for Vector {
    type Error = String;

    fn try_from(source: Source) -> Result<Self, Self::Error> {
        if !source.view_box.valid()
            || source.d.len() > 512 * 1024
            || !source.d.trim_start().starts_with(['M', 'm'])
        {
            return Err("invalid path or view box".into());
        }
        let mut outline = BezPath::new();
        for segment in SimplifyingPathParser::from(source.d.as_str()) {
            if outline.elements().len() >= 16384 {
                return Err("too many path segments".into());
            }
            match segment.map_err(|e| format!("invalid SVG path: {e}"))? {
                SimplePathSegment::MoveTo { x, y } => outline.move_to(point(x, y)?),
                SimplePathSegment::LineTo { x, y } => outline.line_to(point(x, y)?),
                SimplePathSegment::Quadratic { x1, y1, x, y } => {
                    outline.quad_to(point(x1, y1)?, point(x, y)?);
                }
                SimplePathSegment::CurveTo {
                    x1,
                    y1,
                    x2,
                    y2,
                    x,
                    y,
                } => outline.curve_to(point(x1, y1)?, point(x2, y2)?, point(x, y)?),
                SimplePathSegment::ClosePath => outline.close_path(),
            }
        }
        if outline.segments().next().is_none() && !matches!(outline.elements(), [PathEl::MoveTo(_)])
        {
            return Err("empty path".into());
        }
        let open = outline
            .elements()
            .chunk_by(|_, next| !matches!(next, PathEl::MoveTo(_)))
            .any(|part| part.len() > 1 && !matches!(part.last(), Some(PathEl::ClosePath)));
        let area = geometry_bounds(&outline);
        let frame = source.view_box;
        let overflow = (area.x0 < f64::from(frame.x)
            || area.y0 < f64::from(frame.y)
            || area.x1 > f64::from(frame.x) + f64::from(frame.width)
            || area.y1 > f64::from(frame.y) + f64::from(frame.height))
        .then_some(area);
        Ok(Self {
            source,
            outline,
            open,
            overflow,
        })
    }
}

/// У одиночного узла нет рёбер, поэтому рамку задаёт сама точка.
fn geometry_bounds(outline: &BezPath) -> Rect {
    match outline.elements() {
        [PathEl::MoveTo(point)] => Rect::from_points(*point, *point),
        _ => outline.bounding_box(),
    }
}

impl Vector {
    /// # Errors
    /// Empty paths, non-finite coordinates and unsupported sizes are rejected.
    pub fn fitted(outline: &BezPath, even_odd: bool) -> Result<Self, String> {
        use num_traits::ToPrimitive as _;
        let frame = geometry_bounds(outline);
        let width = frame.width().max(0.01);
        let height = frame.height().max(0.01);
        let convert = |n: f64| n.to_f32().ok_or("invalid path coordinate");
        let bounds = Bounds::new(
            convert(frame.center().x - width / 2.)?,
            convert(frame.center().y - height / 2.)?,
            convert(width)?,
            convert(height)?,
        );
        Self::from_geometry(outline.to_svg(), bounds, even_odd)
    }

    #[must_use]
    pub fn placed(&self, bounds: Bounds) -> BezPath {
        self.placement(bounds) * self.outline()
    }

    fn placement(&self, bounds: Bounds) -> kurbo::Affine {
        let source = self.view_box();
        kurbo::Affine::translate((f64::from(bounds.x), f64::from(bounds.y)))
            * kurbo::Affine::scale_non_uniform(
                f64::from(bounds.width) / f64::from(source.width),
                f64::from(bounds.height) / f64::from(source.height),
            )
            * kurbo::Affine::translate((-f64::from(source.x), -f64::from(source.y)))
    }

    /// Convert already transformed page coordinates into the layer's local axes.
    ///
    /// # Errors
    /// Rejects an outline exceeding the path size or coordinate limits.
    pub fn unrotate(self, transform: crate::transform::Transform) -> Result<Self, String> {
        if transform.is_identity() {
            return Ok(self);
        }
        let frame = self.view_box();
        let even_odd = self.even_odd();
        let affine = kurbo::Affine::new(transform.inverse().matrix(frame).map(f64::from));
        Self::from_geometry((affine * self.outline).to_svg(), frame, even_odd)
    }

    /// # Errors
    /// The path must contain drawable segments with finite coordinates.
    pub fn new(d: String, view_box: Bounds, even_odd: bool) -> Result<Self, String> {
        let path = Self::from_geometry(d, view_box, even_odd)?;
        if path.is_single_node() {
            return Err("empty path".into());
        }
        Ok(path)
    }

    /// Восстанавливает геометрию, включая сохранённый в макете отдельный узел без рёбер.
    ///
    /// # Errors
    /// Возвращает ошибку для пустого контура, неверных координат и превышения лимитов.
    pub fn from_geometry(d: String, view_box: Bounds, even_odd: bool) -> Result<Self, String> {
        Source {
            d,
            view_box,
            even_odd,
        }
        .try_into()
    }

    /// Отдельный узел остаётся редактируемым, хотя ничего не закрашивает.
    fn is_single_node(&self) -> bool {
        matches!(self.outline.elements(), [PathEl::MoveTo(_)])
    }

    #[must_use]
    pub fn data(&self) -> &str {
        &self.source.d
    }

    #[must_use]
    pub const fn view_box(&self) -> Bounds {
        self.source.view_box
    }

    #[must_use]
    pub const fn even_odd(&self) -> bool {
        self.source.even_odd
    }

    #[must_use]
    pub const fn outline(&self) -> &BezPath {
        &self.outline
    }

    #[must_use]
    pub const fn has_open_contour(&self) -> bool {
        self.open
    }

    /// The view box determines placement, but does not clip the stroke.
    pub(crate) fn paint_box(&self, frame: Bounds) -> Bounds {
        self.overflow
            .and_then(|area| crate::stroke::bounds(self.placement(frame).transform_rect_bbox(area)))
            .map_or(frame, |extra| frame.union(extra))
    }

    fn inside(&self, point: Point) -> bool {
        let mut winding = self.outline.winding(point);
        // SVG implicitly closes each open contour for fill only. Retain the
        // original open endpoints for strokes, caps and node editing.
        if self.open {
            for part in self
                .outline
                .elements()
                .chunk_by(|_, next| !matches!(next, PathEl::MoveTo(_)))
            {
                if let (
                    Some(PathEl::MoveTo(start)),
                    Some(PathEl::LineTo(end) | PathEl::QuadTo(_, end) | PathEl::CurveTo(_, _, end)),
                ) = (part.first(), part.last())
                {
                    winding += [PathEl::MoveTo(*end), PathEl::LineTo(*start)]
                        .as_slice()
                        .winding(point);
                }
            }
        }
        if self.even_odd() {
            winding % 2 != 0
        } else {
            winding != 0
        }
    }

    /// Compares the same outline placed in different coordinate systems by Penpot.
    #[must_use]
    pub fn equivalent(&self, other: &Self) -> bool {
        use kurbo::Affine;
        if self.even_odd() != other.even_odd()
            || self.outline.elements().len() != other.outline.elements().len()
        {
            return false;
        }
        let origin = self.view_box();
        let target = other.view_box();
        let remap = Affine::translate((f64::from(target.x), f64::from(target.y)))
            * Affine::scale_non_uniform(
                f64::from(target.width / origin.width),
                f64::from(target.height / origin.height),
            )
            * Affine::translate((-f64::from(origin.x), -f64::from(origin.y)));
        let close = |left: Point, right: Point| left.distance(right) < 0.002;
        self.outline
            .iter()
            .zip(other.outline.iter())
            .all(|(left, right)| match (remap * left, right) {
                (PathEl::ClosePath, PathEl::ClosePath) => true,
                (PathEl::MoveTo(start), PathEl::MoveTo(end))
                | (PathEl::LineTo(start), PathEl::LineTo(end)) => close(start, end),
                (PathEl::QuadTo(ctrl, start), PathEl::QuadTo(handle, end)) => {
                    close(ctrl, handle) && close(start, end)
                }
                (PathEl::CurveTo(first, second, start), PathEl::CurveTo(first2, second2, end)) => {
                    close(first, first2) && close(second, second2) && close(start, end)
                }
                _ => false,
            })
    }

    pub(crate) fn line(&self, bounds: Bounds) -> Option<[Point; 2]> {
        let [kurbo::PathEl::MoveTo(first), kurbo::PathEl::LineTo(last)] = self.outline.elements()
        else {
            return None;
        };
        let place = self.placement(bounds);
        let line = [place * *first, place * *last];
        (line[0].distance(line[1]) > f64::EPSILON).then_some(line)
    }

    pub(crate) fn hit<'a>(
        &self,
        bounds: Bounds,
        x: f32,
        y: f32,
        filled: bool,
        mut strokes: impl Iterator<Item = &'a Stroke>,
    ) -> bool {
        let placement = self.placement(bounds);
        let pos = Point::new(f64::from(x), f64::from(y));
        let line = self.line(bounds);
        let inside = std::cell::LazyCell::new(|| self.inside(placement.inverse() * pos));
        let boundary = std::cell::LazyCell::new(|| {
            self.outline
                .segments()
                .any(|segment| (placement * segment).nearest(pos, 0.001).distance_sq <= 1e-12)
        });
        // A stroke can extend a hotspot's indexed bounds. The fill keeps the
        // declared interactive window even when its contour overscans it.
        let in_frame = self.overflow.is_none()
            || (bounds.x..=bounds.x + bounds.width).contains(&x)
                && (bounds.y..=bounds.y + bounds.height).contains(&y);
        if filled && in_frame && line.is_none() && *inside {
            return true;
        }
        strokes.any(|stroke| {
            if stroke.opacity <= 0. {
                return false;
            }
            if stroke.hits_marker(self, bounds, pos) {
                return true;
            }
            if let Some(line) = line {
                return stroke.hits_line(line, pos);
            }
            let alignment = stroke.path_alignment(self);
            if alignment != Alignment::Center
                && (alignment == Alignment::Inner) != *inside
                && !*boundary
            {
                return false;
            }
            stroke.hits_contour(&self.outline, placement, pos, alignment)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn splitting_a_cubic_preserves_its_outline_and_node_edits_can_be_undone() {
        use crate::{
            document::{Document, Kind},
            edit::Operation,
        };
        use kurbo::ParamCurve as _;
        let input = Document::starter();
        let create:Operation=serde_json::from_value(serde_json::json!({"op":"insert","parent":"board","layer":{
            "id":"wave","name":"wave","kind":{"type":"path","path":{"d":"M10 60 C10 10 110 10 110 60 L10 80 Z","view_box":{"x":10,"y":10,"width":100,"height":70}}},
            "bounds":{"x":40,"y":60,"width":100,"height":70},"fill":"#4351FC"
        }})).expect("path");
        let doc = input.apply(&[create]).expect("create").document;
        let change = |d: &Document, action| {
            d.apply(&[serde_json::from_value(
                serde_json::json!({"op":"edit_path","id":"wave","action":action}),
            )
            .expect("path operation")])
        };
        let vector = |doc: &Document| {
            let layer = doc.layer("wave").expect("path");
            let Kind::Path { path } = &layer.kind else {
                panic!("vector")
            };
            let view = path.view_box();
            kurbo::Affine::translate((
                f64::from(layer.bounds.x - view.x),
                f64::from(layer.bounds.y - view.y),
            )) * path.outline()
        };
        let split = change(
            &doc,
            serde_json::json!({"type":"insert","after":[0,0],"t":0.5}),
        )
        .expect("split");
        let before = vector(&doc).segments().next().expect("curve");
        let after: Vec<_> = vector(&split.document).segments().collect();
        for index in 0..=100 {
            let at = f64::from(index) / 100.;
            let current = if at < 0.5 {
                after[0].eval(at * 2.)
            } else {
                after[1].eval(at.mul_add(2., -1.))
            };
            assert!(current.distance(before.eval(at)) < 0.0001);
        }
        let shifted = change(
            &split.document,
            serde_json::json!({"type":"move","nodes":[[0,1]],"delta":[5,-20]}),
        )
        .expect("drag");
        let point = vector(&shifted.document)
            .segments()
            .next()
            .expect("first")
            .eval(1.);
        assert!(point.distance(before.eval(0.5) + kurbo::Vec2::new(5., -20.)) < 0.0001);
        let reset = shifted.document.revert(&shifted.inverse).expect("undo");
        assert_eq!(reset.document, split.document);
        assert_eq!(
            reset
                .document
                .revert(&split.inverse)
                .expect("undo split")
                .document,
            doc
        );
        assert!(change(&doc, serde_json::json!({"type":"delete","nodes":[[0,20]]})).is_err());
    }

    /// После преобразования и подгонки одиночный узел сохраняет координаты и редактируемость.
    #[test]
    fn restored_single_node_stays_in_place_after_reflection_and_fitting() {
        let bounds = Bounds::new(10., 15., 20., 30.);
        let node = Vector::from_geometry("M12 19".into(), bounds, true).expect("single node");
        let local = node
            .unrotate(crate::transform::Transform {
                flip_x: true,
                ..Default::default()
            })
            .expect("reflect");
        let fitted = Vector::fitted(local.outline(), local.even_odd()).expect("fit");
        assert_eq!(fitted.view_box().center(), (28., 19.));
        assert_eq!(
            fitted.outline().elements(),
            &[PathEl::MoveTo(Point::new(28., 19.))]
        );
        assert!(fitted.even_odd());
        assert!(!fitted.has_open_contour());
        assert!(Vector::from_geometry("M12 19 M16 20".into(), bounds, false).is_err());
    }

    #[test]
    fn rejects_empty_invalid_and_out_of_range_paths_before_persistence() {
        let bounds = Bounds::new(0., 0., 80., 40.);
        for d in [
            "",
            "L0 0",
            "M0,0",
            "M0 0 C0 1 1",
            "M0 0L1e30 0",
            "M0 0L7 9<",
        ] {
            assert!(Vector::new(d.into(), bounds, false).is_err(), "{d}");
        }
        let path = Vector::new("M0 0h8 v9Z".into(), bounds, false).expect("relative");
        let text = serde_json::to_string(&path).expect("serialized");
        assert_eq!(
            serde_json::from_str::<Vector>(&text).expect("validated"),
            path
        );
    }
}
