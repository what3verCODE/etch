//! Stroke alignment and vector endpoints, shared by picking and both renderers.
mod hit;
mod primitive;
mod sides;

pub use sides::Sides;

use crate::{
    document::{Alignment, Bounds, Pattern, Stroke},
    vector::Vector,
};
use kurbo::{BezPath, Circle, PathEl, Point, Rect, Shape as _, Vec2};
use num_traits::ToPrimitive as _;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Растр для одной линии. Данные хранятся в общей коллекции изображений документа.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub asset: String,
    #[serde(default)]
    pub keep_aspect_ratio: bool,
}

impl Image {
    /// Нормализованные координаты источника до расширения под внешнюю обводку.
    #[must_use]
    pub fn source(&self, photo: &crate::media::Raster, bounds: Bounds) -> [f32; 4] {
        if !self.keep_aspect_ratio {
            return [0., 0., 1., 1.];
        }
        let area = Bounds::new(0., 0., bounds.width, bounds.height);
        let frame = photo.frame(area, crate::media::Fit::Cover);
        [
            -frame.x / frame.width,
            -frame.y / frame.height,
            area.width / frame.width,
            area.height / frame.height,
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Cap {
    Butt,
    Round,
    Square,
    LineArrow,
    TriangleArrow,
    SquareMarker,
    CircleMarker,
    DiamondMarker,
}

impl Cap {
    fn append(self, path: &mut BezPath, at: Point, neighbor: Point, width: f64) {
        let axis = (at - neighbor).normalize() * width;
        let normal = Vec2::new(-axis.y, axis.x);
        let mut polygon = |points: &[(f64, f64)]| {
            for (index, &(x, y)) in points.iter().enumerate() {
                let p = at + axis * x + normal * y;
                if index == 0 {
                    path.move_to(p);
                } else {
                    path.line_to(p);
                }
            }
            path.close_path();
        };
        match self {
            Self::Butt => (),
            Self::Round | Self::CircleMarker => {
                let radius = if self == Self::Round {
                    width / 2.
                } else {
                    width * 2.
                };
                path.extend(Circle::new(at, radius).path_elements(0.05));
            }
            Self::Square | Self::SquareMarker => {
                let half = if self == Self::Square { 0.5 } else { 2. };
                polygon(&[(-half, -half), (half, -half), (half, half), (-half, half)]);
            }
            Self::DiamondMarker => {
                let span = 2. * std::f64::consts::SQRT_2;
                polygon(&[(span, 0.), (0., span), (-span, 0.), (0., -span)]);
            }
            Self::TriangleArrow => polygon(&[(2., 0.), (-2., 4.), (-2., -4.)]),
            Self::LineArrow => {
                // Clip the two 45 degree arms to one outline, including the
                // short stem between the endpoint and their intersection.
                let offset = std::f64::consts::FRAC_1_SQRT_2 / 2.;
                let neck = 1.5 - std::f64::consts::FRAC_1_SQRT_2;
                polygon(&[
                    (2. + std::f64::consts::FRAC_1_SQRT_2, 0.),
                    (-2. + offset, 4. + offset),
                    (-2. - offset, 4. - offset),
                    (neck, 0.5),
                    (0., 0.5),
                    (0., -0.5),
                    (neck, -0.5),
                    (-2. - offset, -4. + offset),
                    (-2. + offset, -4. - offset),
                ]);
            }
        }
    }
}

struct Ends {
    start: Point,
    next: Option<Point>,
    previous: Point,
    end: Point,
}

impl Ends {
    const fn new(point: Point) -> Self {
        Self {
            start: point,
            next: None,
            previous: point,
            end: point,
        }
    }

    fn push(&mut self, point: Point) {
        if self.end.distance(point) > f64::EPSILON {
            self.next.get_or_insert(point);
            self.previous = self.end;
            self.end = point;
        }
    }

    fn append(&self, path: &mut BezPath, [start, end]: [Cap; 2], width: f64) {
        if let Some(next) = self.next {
            start.append(path, self.start, next, width);
            end.append(path, self.end, self.previous, width);
        }
    }
}

pub(crate) fn bounds(area: Rect) -> Option<Bounds> {
    Some(Bounds::new(
        area.x0.to_f32()?,
        area.y0.to_f32()?,
        area.width().to_f32()?,
        area.height().to_f32()?,
    ))
}

impl Stroke {
    /// Open paths always paint on both sides, including mixed compound paths.
    #[must_use]
    pub const fn path_alignment(&self, path: &Vector) -> Alignment {
        if path.has_open_contour() {
            Alignment::Center
        } else {
            self.alignment
        }
    }

    /// The distance beyond a figure's contour after resolving open paths.
    #[must_use]
    pub const fn outset(&self, alignment: Alignment) -> f32 {
        match alignment {
            Alignment::Inner => 0.,
            Alignment::Center => self.width / 2.,
            Alignment::Outer => self.width,
        }
    }

    /// Размещает изображение с запасом для центральных и внешних линий, как в Penpot.
    #[must_use]
    pub fn image_bounds(&self, bounds: Bounds) -> Bounds {
        let delta = 2. * self.outset(self.alignment);
        Bounds::new(
            bounds.x - delta,
            bounds.y - delta,
            delta.mul_add(2., bounds.width),
            delta.mul_add(2., bounds.height),
        )
    }

    /// Offset centerlines can collapse on small shapes. Dots need to keep
    /// their period even when the visible half of the stroke changes sides.
    #[must_use]
    pub const fn clip_primitive(&self, bounds: Bounds) -> bool {
        matches!(self.alignment, Alignment::Inner) && self.width >= bounds.width.min(bounds.height)
            || !matches!(self.alignment, Alignment::Center)
                && matches!(self.pattern, Pattern::Dotted)
    }

    /// Older documents use one round flag for both ends.
    #[must_use]
    pub fn caps(&self) -> [Cap; 2] {
        let legacy = if self.round { Cap::Round } else { Cap::Butt };
        [
            self.cap_start.unwrap_or(legacy),
            self.cap_end.unwrap_or(legacy),
        ]
    }

    /// Only equal simple caps can be delegated to the renderer. Dotted
    /// outlines also need a round cap on every dash.
    #[must_use]
    pub fn line_cap(&self) -> Cap {
        if self.pattern == Pattern::Dotted {
            return Cap::Round;
        }
        match self.caps() {
            [Cap::Round, Cap::Round] => Cap::Round,
            [Cap::Square, Cap::Square] => Cap::Square,
            _ => Cap::Butt,
        }
    }

    fn extra_caps(&self) -> [Cap; 2] {
        let native = self.line_cap();
        self.caps()
            .map(|cap| if cap == native { Cap::Butt } else { cap })
    }

    /// Filled marker outlines for each open subpath, in the same coordinate
    /// system as the positioned path. Closed and zero-length contours have none.
    #[must_use]
    pub fn markers(&self, outline: &BezPath) -> BezPath {
        self.marker_paths(outline, self.extra_caps())
    }

    fn marker_paths(&self, outline: &BezPath, caps: [Cap; 2]) -> BezPath {
        let mut markers = BezPath::new();
        if self.width <= 0. || caps == [Cap::Butt; 2] {
            return markers;
        }
        let width = f64::from(self.width);
        let mut current: Option<Ends> = None;
        for command in outline.iter() {
            match command {
                PathEl::MoveTo(start) => {
                    if let Some(last) = current.replace(Ends::new(start)) {
                        last.append(&mut markers, caps, width);
                    }
                }
                PathEl::ClosePath => current = None,
                PathEl::LineTo(last) => {
                    if let Some(part) = &mut current {
                        part.push(last);
                    }
                }
                PathEl::QuadTo(ctrl, last) => {
                    if let Some(part) = &mut current {
                        part.push(ctrl);
                        part.push(last);
                    }
                }
                PathEl::CurveTo(first, second, last) => {
                    if let Some(part) = &mut current {
                        part.push(first);
                        part.push(second);
                        part.push(last);
                    }
                }
            }
        }
        if let Some(last) = current {
            last.append(&mut markers, caps, width);
        }
        markers
    }

    // Native square caps still extend beyond the curve's endpoint in two
    // directions. Include them in culling, even before dash subdivision.
    fn endpoint_ink(&self, path: &Vector, frame: Bounds) -> Option<BezPath> {
        if !path.has_open_contour() || self.cap_start.is_none() && self.cap_end.is_none() {
            return None;
        }
        let caps = if self.line_cap() == Cap::Square && path.line(frame).is_none() {
            [Cap::Square; 2]
        } else {
            self.extra_caps()
        };
        if caps == [Cap::Butt; 2] {
            return None;
        }
        let markers = self.marker_paths(&path.placed(frame), caps);
        (!markers.is_empty()).then_some(markers)
    }

    pub(crate) fn path_bounds(&self, path: &Vector, frame: Bounds, fallback: Bounds) -> Bounds {
        if self.width <= 0. {
            return fallback;
        }
        let mut area = if let Some([a, b]) = path.line(frame) {
            let half = f64::from(self.width) / 2.;
            let unit = (a - b).normalize();
            let padding = match self.line_cap() {
                Cap::Round => Vec2::new(half, half),
                Cap::Square => Vec2::new(half, half) * (unit.x.abs() + unit.y.abs()),
                _ => Vec2::new(unit.y.abs(), unit.x.abs()) * half,
            };
            bounds(Rect::new(
                a.x.min(b.x) - padding.x,
                a.y.min(b.y) - padding.y,
                a.x.max(b.x) + padding.x,
                a.y.max(b.y) + padding.y,
            ))
            .unwrap_or(fallback)
        } else {
            fallback
        };
        if let Some(markers) = self.endpoint_ink(path, frame)
            && let Some(extent) = bounds(markers.bounding_box())
        {
            area = area.union(extent);
        }
        area
    }

    pub(crate) fn hits_marker(&self, path: &Vector, frame: Bounds, position: Point) -> bool {
        // Native square caps belong to each visible dash, including its
        // actual last endpoint. There need not be a dash at the path's end.
        self.line_cap() != Cap::Square
            && self
                .endpoint_ink(path, frame)
                .is_some_and(|markers| markers.winding(position) != 0)
    }

    pub(crate) fn hits_line(&self, [first, last]: [Point; 2], position: Point) -> bool {
        let direction = last - first;
        let along = direction.normalize();
        let point = position - first;
        let distance = along.dot(point);
        let length = direction.hypot();
        let half = f64::from(self.width) / 2.;
        let across = along.cross(point).abs();
        if across > half {
            return false;
        }
        let cap = self.line_cap();
        let covers = |start: f64, end: f64| {
            let gap = (start - distance).max(distance - end).max(0.);
            match cap {
                Cap::Round => gap.hypot(across) <= half,
                Cap::Square => gap <= half,
                _ => gap <= f64::EPSILON,
            }
        };
        let lengths = self.pattern.lengths(self.width);
        if lengths.is_empty() {
            return covers(0., length);
        }
        // Inspect only the local repeat and adjacent caps, even on very long lines.
        let period: f64 = lengths.iter().map(|n| f64::from(*n)).sum();
        let base = (distance.clamp(0., length) / period).floor() * period;
        for mut start in [base - period, base, base + period] {
            if start < 0. || start >= length {
                continue;
            }
            for &[dash, gap] in lengths.as_chunks::<2>().0 {
                if start >= length {
                    break;
                }
                let end = (start + f64::from(dash)).min(length);
                if covers(start, end) {
                    return true;
                }
                start = end + f64::from(gap);
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        document::{Alignment, Bounds, Document, Kind, Layer, Page, Pattern, Stroke},
        edit::Operation,
        scene::Scene,
        vector::Vector,
    };
    use serde_json::{Value, json};
    use std::sync::Arc;

    fn arrow(path: &str, stroke: Value) -> Scene {
        let mut page = Page::new("paths", "Paths");
        let bounds = Bounds::new(20., 20., 100., 20.);
        let path = Vector::new(path.into(), Bounds::new(0., 0., 100., 20.), false).expect("path");
        let mut layer = Layer::new(
            "edge",
            "Arrow",
            Kind::Path {
                path: Arc::new(path),
            },
            bounds,
            "#121212",
        );
        layer.fill_opacity = 0.;
        layer.stroke = serde_json::from_value(stroke).expect("caps");
        page.layers.push(Arc::new(layer));
        Scene::new(&page)
    }

    #[test]
    fn only_a_path_with_every_drawn_contour_closed_keeps_a_side_alignment() {
        let paths = [
            ("M0 10 H100 Z M20 6 H70 V14 H20 Z", false),
            ("M0 10 H100 Z M20 6 H70 V14 H20", true),
            ("M0 10 H100 M20 6 H70 V14 H20 Z", true),
            ("M0 10 C40 0 90 20 0 10", true),
            ("M0 10 H100 Z M10 15", false),
        ];
        for (data, open) in paths {
            let path =
                Vector::new(data.into(), Bounds::new(0., 0., 100., 20.), false).expect("path");
            assert_eq!(path.has_open_contour(), open, "{data}");
            for alignment in [Alignment::Inner, Alignment::Center, Alignment::Outer] {
                let stroke = Stroke {
                    alignment,
                    width: 4.,
                    ..Stroke::default()
                };
                let effective = if open { Alignment::Center } else { alignment };
                assert_eq!(stroke.path_alignment(&path), effective, "{data}");
                let margin: f32 = match effective {
                    Alignment::Inner => 0.,
                    Alignment::Center => 2.,
                    Alignment::Outer => 4.,
                };
                assert_eq!(stroke.outset(effective).to_bits(), margin.to_bits());
            }
        }
    }

    #[test]
    fn a_collapsed_centerline_and_one_sided_dots_use_a_clipped_primitive() {
        let frame = Bounds::new(0., 0., 30., 10.);
        let mut stroke = Stroke {
            width: 9.,
            alignment: Alignment::Inner,
            ..Stroke::default()
        };
        assert!(!stroke.clip_primitive(frame));
        stroke.width = 10.;
        assert!(stroke.clip_primitive(frame));
        stroke.alignment = Alignment::Outer;
        assert!(!stroke.clip_primitive(frame));
        stroke.pattern = Pattern::Dotted;
        assert!(stroke.clip_primitive(frame));
        stroke.alignment = Alignment::Center;
        assert!(!stroke.clip_primitive(frame));
        stroke.alignment = Alignment::Inner;
        stroke.width = 1.;
        assert!(stroke.clip_primitive(frame));
    }

    #[test]
    fn a_closed_contour_picks_the_ink_on_the_declared_side_including_on_a_hole() {
        let path = "M0 0 H100 V20 H0 Z M20 5 V15 H80 V5 Z";
        for (side, margin, inner, outer) in [
            ("inner", 0., true, false),
            ("center", 2., false, false),
            ("outer", 4., false, true),
        ] {
            let scene = arrow(path, json!({"width":4,"alignment":side}));
            assert_eq!(
                scene.items[0].paint_extent(),
                Bounds::new(
                    20. - margin,
                    20. - margin,
                    2.0_f32.mul_add(margin, 100.),
                    2.0_f32.mul_add(margin, 20.)
                ),
                "{side}"
            );
            for (x, y, hit) in [
                (23., 30., inner),
                (17., 30., outer),
                (37., 30., inner),
                (43., 30., outer),
                (70., 30., false),
            ] {
                assert_eq!(scene.hit((x, y)).is_some(), hit, "{side} {x} {y}");
            }
        }
    }

    #[test]
    fn open_subpaths_ignore_one_sided_alignment_even_beside_a_closed_one() {
        let mixed = "M0 0 H10 V20 H0 Z M20 10 C40 10 70 10 100 10";
        for side in ["inner", "outer"] {
            let scene = arrow(mixed, json!({"width":4,"alignment":side}));
            assert_eq!(
                scene.items[0].paint_extent(),
                Bounds::new(18., 18., 104., 24.)
            );
            for x in [19., 21.] {
                assert!(scene.hit((x, 30.)).is_some());
            }
            for x in [17., 23.] {
                assert!(scene.hit((x, 30.)).is_none());
            }
            for y in [28.5, 31.5] {
                assert!(scene.hit((90., y)).is_some());
            }
            for y in [27.5, 32.5] {
                assert!(scene.hit((90., y)).is_none());
            }
        }
    }

    #[test]
    fn curves_use_their_own_flat_ends_round_joins_and_explicit_caps() {
        let data = "M10 10 C10 10 35 10 50 10 L50 18 M60 10 Q80 10 90 10";
        let flat = arrow(data, json!({"width":6}));
        for p in [(28., 30.), (70., 40.), (78., 30.), (112., 30.)] {
            assert!(flat.hit(p).is_none(), "{p:?}");
        }
        for p in [(31., 30.), (72., 28.), (70., 37.), (109., 32.)] {
            assert!(flat.hit(p).is_some(), "{p:?}");
        }
        let capped = arrow(
            data,
            json!({"width":6,"cap_start":"round","cap_end":"square"}),
        );
        assert!(capped.hit((28., 30.)).is_some());
        assert!(capped.hit((28., 32.9)).is_none());
        assert!(capped.hit((112.9, 32.9)).is_some());
        assert!(capped.hit((113.1, 30.)).is_none());
    }

    #[test]
    fn dash_phase_continues_across_curve_segments_and_restarts_at_each_move() {
        let shape = "M0 4 H7 C14 4 22 4 50 4 M31 16 Q60 16 100 16";
        let dashed = arrow(
            shape,
            json!({"width":2,"pattern":{"type":"dashed","dash":8,"gap":4}}),
        );
        for x in [21., 27.5, 33., 39.] {
            assert!(dashed.hit((x, 24.)).is_some(), "{x}");
        }
        for x in [28.4, 30., 31.9, 41., 55.] {
            assert!(dashed.hit((x, 24.)).is_none(), "{x}");
        }
        assert!(dashed.hit((52., 36.)).is_some());
        assert!(dashed.hit((61., 36.)).is_none());
        let dotted = arrow(shape, json!({"width":4,"pattern":{"type":"dotted"}}));
        assert!(dotted.hit((29., 24.)).is_some());
        assert!(dotted.hit((24., 24.)).is_none());
        assert!(dotted.hit((51., 36.)).is_some());
        assert!(dotted.hit((55., 36.)).is_none());
    }

    #[test]
    fn lower_strokes_can_add_an_arrow_and_a_wider_hit_without_using_hidden_strokes() {
        let mut scene = arrow("M0 10 H100", json!({"width":40, "hidden":true}));
        let mut page = Page::new("one", "One");
        let mut original = scene.items.remove(0).layer;
        Arc::make_mut(&mut original).additional_strokes = serde_json::from_value(json!([
            {"width":2,"cap_end":"triangle_arrow"},{"width":8},
            {"width":32,"hidden":true},{"width":64,"opacity":0}
        ]))
        .expect("multiple strokes");
        page.layers.push(original);
        let picked = Scene::new(&page);
        assert_eq!(
            picked.items[0].paint_extent(),
            Bounds::new(20., 22., 104., 16.)
        );
        assert!(picked.hit((123., 30.)).is_some());
        assert!(picked.hit((118., 35.)).is_some());
        assert!(picked.hit((71., 26.1)).is_some());
        assert!(picked.hit((71., 25.9)).is_none());
        assert!(picked.hit((19., 30.)).is_none());
    }

    fn primitive(kind: Value, stroke: Value, more: Value) -> Scene {
        let mut page = Page::new("one", "One");
        let mut layer = Layer::new(
            "outline",
            "Outline",
            serde_json::from_value(kind).expect("shape"),
            Bounds::new(20., 20., 100., 80.),
            "#F33B77",
        );
        layer.fill_opacity = 0.;
        layer.stroke = serde_json::from_value(stroke).expect("stroke");
        layer.additional_strokes = serde_json::from_value(more).expect("more strokes");
        page.layers.push(Arc::new(layer));
        Scene::new(&page)
    }

    #[test]
    fn side_dashes_leave_real_gaps_for_picking_and_finish_on_a_dash() {
        let scene = primitive(
            json!({"type":"rectangle"}),
            json!({
                "width":3,"alignment":"inner","sides":{"right":9,"bottom":8,"left":0},
                "pattern":{"type":"dashed","dash":7,"gap":4}
            }),
            json!([]),
        );
        for (x, y, inside) in [
            (21., 21., true),
            (29., 21., false),
            (32., 21., true),
            (118., 21., true),
            (111., 29., false),
            (114., 34., true),
            (21., 50., false),
            (21., 95., true),
            (29., 95., false),
            (75., 95., false),
            (70., 95., true),
            (70., 90., false),
        ] {
            assert_eq!(scene.hit((x, y)).is_some(), inside, "{x} {y}");
        }
    }

    #[test]
    fn side_dots_are_cut_by_the_band_and_use_the_local_side_width() {
        let scene = primitive(
            json!({"type":"rectangle"}),
            json!({
                "width":5,"alignment":"inner","sides":{"right":12,"bottom":16,"left":3},
                "pattern":{"type":"dotted"}
            }),
            json!([]),
        );
        for (x, y, inside) in [
            (30., 24., true),
            (35., 24., false),
            (40., 24., true),
            (30., 26., false),
            (30., 19., false),
            (111., 36., true),
            (107., 36., false),
            (80., 85., true),
            (70., 85., false),
        ] {
            assert_eq!(scene.hit((x, y)).is_some(), inside, "{x} {y}");
        }
    }

    #[test]
    fn unequal_sides_extend_only_their_own_bounds_and_pick_even_with_zero_top() {
        for (alignment, frame, hit, miss) in [
            (
                "outer",
                Bounds::new(8., 20., 116., 86.),
                [9., 123., 105.],
                [7., 125., 107.],
            ),
            (
                "center",
                Bounds::new(14., 20., 108., 83.),
                [15., 121., 102.],
                [13., 123., 104.],
            ),
            (
                "inner",
                Bounds::new(20., 20., 100., 80.),
                [21., 119., 99.],
                [19., 121., 101.],
            ),
        ] {
            let scene = primitive(
                json!({"type":"rectangle"}),
                json!({
                    "width":0,"alignment":alignment,"sides":{"right":4,"bottom":6,"left":12}
                }),
                json!([]),
            );
            assert_eq!(scene.items[0].paint_extent(), frame);
            for (p, expected) in [(hit, true), (miss, false)] {
                for point in [(p[0], 60.), (p[1], 60.), (70., p[2])] {
                    assert_eq!(
                        scene.hit(point).is_some(),
                        expected,
                        "{alignment} {point:?}"
                    );
                }
            }
            assert!(scene.hit((70., 20.5)).is_none());
            assert!(scene.hit((70., 60.)).is_none());
        }
    }

    #[test]
    fn an_unfilled_rectangle_or_ellipse_can_be_picked_only_by_its_ink() {
        for shape in ["rectangle", "ellipse"] {
            for (alignment, hits) in [
                ("inner", [false, false, true, true]),
                ("center", [false, true, true, false]),
                ("outer", [true, true, false, false]),
            ] {
                let scene = primitive(
                    json!({"type":shape}),
                    json!({"width":8,"alignment":alignment}),
                    json!([]),
                );
                for (x, expected) in [13., 17., 23., 27.].into_iter().zip(hits) {
                    for point in [(x, 60.), (140. - x, 60.), (70., x), (70., 120. - x)] {
                        assert_eq!(
                            scene.hit(point).is_some(),
                            expected,
                            "{shape} {alignment} {point:?}"
                        );
                    }
                }
                assert!(scene.hit((70., 60.)).is_none());
                assert!(scene.hit((11., 60.)).is_none());
                assert_eq!(
                    scene.hit((20., 20.)).is_some(),
                    shape == "rectangle",
                    "{alignment}"
                );
            }
        }
    }

    #[test]
    fn a_transformed_rounded_rectangle_picks_the_lower_stroke_around_its_corner() {
        let mut figure = primitive(
            json!({"type":"rectangle"}),
            json!({"width":72,"hidden":true}),
            json!([
                {"width":4,"alignment":"inner"},
                {"width":8,"alignment":"outer"},
                {"width":50,"opacity":0}
            ]),
        );
        let mut page = Page::new("page", "Page");
        let mut layer = figure.items.remove(0).layer;
        let shape = Arc::make_mut(&mut layer);
        shape.radii = Some([20., 0., 5., 12.]);
        shape.transform.rotation = 31.;
        shape.transform.flip_x = true;
        assert_eq!(
            shape.paint_bounds(shape.bounds),
            Bounds::new(12., 12., 116., 96.)
        );
        page.layers.push(layer);
        let scene = Scene::new(&page);
        let item = &scene.items[0];
        for (x, y, hit) in [
            (2., 2., true),
            (-5., -5., false),
            (101., -6., true),
            (10., 10., false),
            (7., 7., true),
            (-7., 40., true),
            (-9., 40., false),
            (50., 40., false),
        ] {
            assert_eq!(scene.hit(item.world((x, y))).is_some(), hit, "{x} {y}");
        }
    }

    #[test]
    fn dashed_edges_and_dots_exclude_gaps_but_the_lower_stroke_may_fill_them() {
        let dashed = json!({"width":4,"pattern":{"type":"dashed","dash":8,"gap":4}});
        let kind = json!({"type":"rectangle"});
        let base = primitive(kind.clone(), dashed.clone(), json!([]));
        assert!(base.hit((25., 19.)).is_some());
        assert!(base.hit((30., 19.)).is_none());
        assert!(base.hit((30., 21.)).is_none());
        let layered = primitive(
            kind.clone(),
            dashed,
            json!([{"width":2,"alignment":"inner"}]),
        );
        assert!(layered.hit((30., 19.)).is_none());
        assert!(layered.hit((30., 21.)).is_some());
        for (alignment, y, other) in [("inner", 23., 17.), ("outer", 17., 23.)] {
            let dots = primitive(
                kind.clone(),
                json!({"width":4,"alignment":alignment,"pattern":{"type":"dotted"}}),
                json!([]),
            );
            assert!(dots.hit((29., y)).is_some());
            assert!(dots.hit((29., other)).is_none());
            assert!(dots.hit((33.5, y)).is_none());
        }
    }

    #[test]
    fn a_boards_outer_stroke_does_not_enlarge_its_child_clip() {
        let mut scene = primitive(
            json!({"type":"board","children":[{
                "id":"content","name":"Content","kind":{"type":"rectangle"},
                "bounds":{"x":0,"y":0,"width":100,"height":80},"fill":"#AA3366"
            }]}),
            json!({"width":8,"alignment":"outer"}),
            json!([]),
        );
        let mut page = Page::new("root", "Root");
        let mut board = scene.items.remove(0).layer;
        Arc::make_mut(&mut board).radius = 20.;
        page.layers.push(board);
        let scene = Scene::new(&page);
        let id = |p| scene.hit(p).map(|item| item.layer.id.as_str());
        assert_eq!(id((70., 15.)), Some("outline"));
        assert_eq!(id((22., 22.)), Some("outline"));
        assert_eq!(id((28., 28.)), Some("content"));
        assert_eq!(id((13., 13.)), None);
        let frame = scene.get("outline").expect("board");
        assert!(frame.contains_board_stroke(&scene, (70., 15.)));
        assert!(frame.contains_board_stroke(&scene, (22., 22.)));
        assert!(!frame.contains_board_stroke(&scene, (70., 60.)));
        let child = scene.get("content").expect("child");
        assert!(!child.contains_board_stroke(&scene, (70., 60.)));
        assert!(!child.inside_clips(&scene, (22., 22.)));
        assert!(child.inside_clips(&scene, (28., 28.)));
    }

    #[test]
    fn an_open_path_closes_its_fill_but_never_invents_a_closing_stroke() {
        let edge = arrow("M0 0 H100 V20", json!({"width":2,"alignment":"outer"}));
        assert!(edge.hit((70., 30.)).is_none());
        let mut page = Page::new("one", "One");
        let mut layer = Arc::clone(&edge.items[0].layer);
        Arc::make_mut(&mut layer).fill_opacity = 1.;
        page.layers.push(layer);
        let filled = Scene::new(&page);
        assert!(filled.hit((100., 25.)).is_some());
        assert!(filled.hit((37., 36.)).is_none());
    }

    #[test]
    fn curved_ink_that_escapes_the_declared_view_box_remains_pickable() {
        let curve = arrow("M-12 10 Q-2 0 10 10", json!({"width":4,"round":true}));
        let extent = curve.items[0].paint_extent();
        assert!(extent.x <= 6. && extent.y <= 23.);
        assert!(curve.hit((7., 30.)).is_some());
        assert!(curve.hit((5., 30.)).is_none());
        assert!(curve.hit((17., 25.)).is_some());
    }

    #[test]
    fn both_sides_include_the_actual_contour_and_respect_even_odd_holes() {
        let shape = "M0 0 H100 V20 H0 Z M20 5 H80 V15 H20 Z";
        for side in ["inner", "outer"] {
            let edge = arrow(shape, json!({"width":4,"alignment":side}));
            let mut page = Page::new("one", "One");
            let mut layer = Arc::clone(&edge.items[0].layer);
            let path =
                Vector::new(shape.into(), Bounds::new(0., 0., 100., 20.), true).expect("hole");
            Arc::make_mut(&mut layer).kind = Kind::Path {
                path: Arc::new(path),
            };
            page.layers.push(layer);
            let scene = Scene::new(&page);
            for point in [
                (20., 30.),
                (120., 30.),
                (70., 20.),
                (70., 40.),
                (40., 30.),
                (100., 30.),
            ] {
                assert!(scene.hit(point).is_some(), "{side} {point:?}");
            }
            assert_eq!(scene.hit((43., 30.)).is_some(), side == "outer");
            assert_eq!(scene.hit((37., 30.)).is_some(), side == "inner");
        }
    }

    #[test]
    fn a_native_square_cap_does_not_create_ink_after_the_last_dash() {
        let scene = arrow(
            "M0 10 H49 Q80 10 100 10",
            json!({
                "width":2,"cap_start":"square","cap_end":"square",
                "pattern":{"type":"dashed","dash":8,"gap":20}
            }),
        );
        assert!(scene.hit((112.75, 30.)).is_some());
        assert!(scene.hit((113.25, 30.)).is_none());
        assert!(scene.hit((120., 30.)).is_none());
    }

    #[test]
    fn a_hidden_or_transparent_stroke_never_becomes_a_solid_hit_target() {
        for paint in [
            json!({"hidden":true,"width":10}),
            json!({"opacity":0,"width":10}),
        ] {
            let shape = primitive(json!({"type":"rectangle"}), paint, json!([]));
            assert!(shape.hit((70., 60.)).is_none());
            assert!(shape.hit((20., 60.)).is_none());
            assert!(shape.hit((18., 60.)).is_none());
        }
    }

    #[test]
    fn a_visible_stroke_does_not_make_an_overflowing_fill_a_larger_hotspot() {
        let mut scene = arrow(
            "M-12 0 H112 V20 H-12 Z",
            json!({"width":4,"alignment":"inner"}),
        );
        let mut page = Page::new("one", "One");
        let mut layer = scene.items.remove(0).layer;
        Arc::make_mut(&mut layer).fill_opacity = 1.;
        page.layers.push(layer);
        let shape = Scene::new(&page);
        for x in [9., 11., 20., 70., 120., 129., 131.] {
            assert!(shape.hit((x, 30.)).is_some(), "{x}");
        }
        for x in [7., 13., 19., 121., 127., 133.] {
            assert!(shape.hit((x, 30.)).is_none(), "{x}");
        }
    }

    #[test]
    fn the_exact_corner_boundary_is_part_of_an_outer_stroke() {
        let mut scene = primitive(
            json!({"type":"rectangle"}),
            json!({"width":4,"alignment":"outer"}),
            json!([]),
        );
        let mut page = Page::new("one", "One");
        let mut layer = scene.items.remove(0).layer;
        Arc::make_mut(&mut layer).radii = Some([10., 0., 0., 0.]);
        page.layers.push(layer);
        let shape = Scene::new(&page);
        assert!(shape.hit((24., 22.)).is_some());
        assert!(shape.hit((24., 22.01)).is_none());
        assert!(shape.hit((24., 21.99)).is_some());
    }

    #[test]
    fn an_eccentric_ellipse_keeps_its_stroke_width_perpendicular_to_the_curve() {
        for (side, offset) in [("outer", 4.), ("center", 0.), ("inner", -4.)] {
            let mut scene = primitive(
                json!({"type":"ellipse"}),
                json!({"width":8,"alignment":side}),
                json!([]),
            );
            let mut page = Page::new("one", "One");
            let mut layer = scene.items.remove(0).layer;
            Arc::make_mut(&mut layer).bounds = Bounds::new(20., 20., 200., 20.);
            page.layers.push(layer);
            let shape = Scene::new(&page);
            let (sin, cos) = 0.8_f32.sin_cos();
            let rx = 100. + offset;
            let ry = 10. + offset;
            let normal = (cos / rx).hypot(sin / ry);
            let center = (cos.mul_add(rx, 120.), sin.mul_add(ry, 30.));
            for (distance, expected) in [
                (0., true),
                (-3.75, true),
                (3.75, true),
                (-4.25, false),
                (4.25, false),
            ] {
                let point = (
                    (cos / rx / normal).mul_add(distance, center.0),
                    (sin / ry / normal).mul_add(distance, center.1),
                );
                assert_eq!(shape.hit(point).is_some(), expected, "{side} {distance}");
            }
        }
    }

    #[test]
    fn square_curve_ends_extend_the_visible_ink_beyond_the_half_stroke_margin() {
        let polyline = arrow(
            "M0 0 L50 10 L100 20",
            json!({"width":6,"cap_start":"square","cap_end":"square"}),
        );
        assert!(polyline.hit((123.25, 37.9)).is_some());
        assert!(polyline.hit((123.5, 35.)).is_none());
    }

    #[test]
    fn plain_lines_and_dots_exclude_gaps_and_round_off_individual_dashes() {
        let dashed = arrow(
            "M0 10 H100",
            json!({"width":2,"pattern":{"type":"dashed","dash":8,"gap":4}}),
        );
        assert!(dashed.hit((24., 30.)).is_some());
        assert!(dashed.hit((30., 30.)).is_none());
        assert!(dashed.hit((33., 30.)).is_some());
        let dotted = arrow("M0 10 H100", json!({"width":4,"pattern":{"type":"dotted"}}));
        assert!(dotted.hit((29., 30.)).is_some());
        assert!(dotted.hit((24., 30.)).is_none());
        assert!(dotted.hit((30.7, 31.7)).is_none());
    }

    #[test]
    fn plain_lines_keep_their_ink_bounds_and_do_not_pick_beyond_a_flat_end() {
        let scene = arrow("M0 10 H100", json!({"width":2}));
        assert_eq!(
            scene.items[0].paint_extent(),
            Bounds::new(20., 29., 100., 2.)
        );
        assert!(scene.hit((25., 29.1)).is_some());
        assert!(scene.hit((19.5, 30.)).is_none());
        assert!(scene.hit((120.5, 30.)).is_none());
        let rounded = arrow("M0 10 H100", json!({"width":2,"round":true}));
        assert!(rounded.hit((19.5, 30.)).is_some());
        assert!(rounded.hit((19.2, 29.2)).is_none());
        let square = arrow(
            "M0 10 H100",
            json!({"width":2,"cap_start":"square","cap_end":"square"}),
        );
        assert!(square.hit((19.2, 29.2)).is_some());
        assert!(square.hit((120.8, 29.2)).is_some());
    }

    #[test]
    fn arrows_follow_both_tangents_ignore_closed_paths_and_leave_empty_corners_unselected() {
        let scene = arrow(
            "M0 10 H100",
            json!({"width":2,"cap_end":"triangle_arrow","cap_start":"circle_marker"}),
        );
        assert_eq!(
            scene.items[0].paint_extent(),
            Bounds::new(16., 22., 108., 16.)
        );
        for position in [(117., 36.), (123.5, 30.), (16.2, 30.), (20., 26.5)] {
            assert!(scene.hit(position).is_some(), "{position:?}");
        }
        for position in [(123., 34.), (116., 38.5), (16.4, 26.4), (12., 30.)] {
            assert!(scene.hit(position).is_none(), "{position:?}");
        }
        let rev = arrow("M100 10 H0", json!({"width":2,"cap_end":"triangle_arrow"}));
        assert!(rev.hit((17., 30.)).is_some());
        assert!(rev.hit((123., 30.)).is_none());
        let closed = arrow(
            "M0 10 H100 Z",
            json!({"width":2,"cap_end":"triangle_arrow"}),
        );
        assert!(
            scene.items[0]
                .layer
                .path()
                .expect("edge")
                .has_open_contour()
        );
        assert!(
            !closed.items[0]
                .layer
                .path()
                .expect("closed")
                .has_open_contour()
        );
        assert!(closed.hit((117., 36.)).is_none());
        assert!(closed.hit((17., 30.)).is_none());
        let tangent = arrow(
            "M0 10 C0 10 100 0 100 10",
            json!({"width":2,"cap_end":"triangle_arrow"}),
        );
        assert!(tangent.hit((120., 33.)).is_some());
        assert!(tangent.hit((120., 35.)).is_none());
    }

    #[test]
    fn each_open_contour_uses_its_own_nonzero_end_direction() {
        let scene = arrow(
            "M0 0 L40 0 L40 0 M100 20 L50 20",
            json!({"width":2,"cap_end":"triangle_arrow"}),
        );
        assert!(scene.hit((63., 20.)).is_some());
        assert!(scene.hit((67., 40.)).is_some());
        assert!(scene.hit((67., 20.)).is_none());
        let hollow = arrow("M0 10 H100", json!({"width":2,"cap_end":"line_arrow"}));
        assert!(hollow.hit((117., 37.)).is_some());
        assert!(hollow.hit((117., 34.)).is_none());
    }

    #[test]
    fn cap_changes_are_reversible_and_absent_from_legacy_strokes() {
        let old = json!({"color":"#000000","width":1,"opacity":1,"alignment":"center","round":true,"pattern":{"type":"solid"}});
        let stroke: Stroke = serde_json::from_value(old.clone()).expect("legacy");
        let stored = serde_json::to_value(stroke).expect("legacy save");
        assert!(stored.get("cap_start").is_none() && stored.get("cap_end").is_none());
        let doc = Document::starter();
        let create:Operation=serde_json::from_value(json!({"op":"insert","parent":"board","layer":{
            "id":"edge","name":"Line","kind":{"type":"path","path":{"d":"M0 10 H100","view_box":{"x":0,"y":0,"width":100,"height":20}}},
            "bounds":{"x":20,"y":10,"width":100,"height":20},"fill":"#121212","fill_opacity":0,"stroke":old
        }})).expect("line");
        let initial = doc.apply(&[create]).expect("line").document;
        for cap in [
            "round",
            "square",
            "butt",
            "line_arrow",
            "triangle_arrow",
            "square_marker",
            "circle_marker",
            "diamond_marker",
        ] {
            let set:Operation=serde_json::from_value(json!({"op":"set","id":"edge","fields":{"stroke":{"width":2,"cap_start":cap,"cap_end":"butt"}}})).expect("cap");
            let change = initial.apply(&[set]).expect("change");
            let layer = serde_json::to_value(change.document.layer("edge")).expect("save");
            assert_eq!(layer["stroke"]["cap_start"], cap);
            let undo = change.document.revert(&change.inverse).expect("undo");
            assert_eq!(undo.document, initial);
            assert_eq!(
                undo.document.revert(&undo.inverse).expect("redo").document,
                change.document
            );
        }
        assert!(serde_json::from_value::<Stroke>(json!({"cap_start":"unsupported"})).is_err());
    }
}
