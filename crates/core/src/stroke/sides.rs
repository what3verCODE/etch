//! Разная толщина обводки у прямоугольников и досок.
mod pattern;
use crate::document::{Alignment, Bounds, Kind, Layer, Pattern, Stroke};
use kurbo::{BezPath, Point, Shape as _};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Верх задаётся полем width, включая привязку к токену.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sides {
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Layer {
    /// В растровом режиме раздельная внутренняя линия закрывает внешний пиксель подложки.
    #[must_use]
    pub fn inset_fill(&self) -> bool {
        self.supports_stroke_sides()
            && self
                .visible_strokes()
                .any(|line| line.alignment == Alignment::Inner && line.uneven())
    }

    /// Отступ рассчитывается в физических пикселях экспорта независимо по обеим осям.
    #[must_use]
    pub fn raster_fill_path(&self, frame: Bounds, [x, y]: [f32; 2]) -> BezPath {
        self.side_path(frame, [-y, -x, -y, -x])
    }

    #[must_use]
    pub const fn supports_stroke_sides(&self) -> bool {
        matches!(self.kind, Kind::Rectangle | Kind::Board { .. })
    }
}

impl Stroke {
    /// Нулевая верхняя сторона не скрывает остальные.
    #[must_use]
    pub const fn has_width(&self) -> bool {
        self.width > 0.
            || matches!(self.sides,Some(s) if s.right > 0. || s.bottom > 0. || s.left > 0.)
    }

    /// От верхней стороны по часовой стрелке, как в CSS.
    #[must_use]
    pub const fn widths(&self) -> [f32; 4] {
        match self.sides {
            Some(sides) => [self.width, sides.right, sides.bottom, sides.left],
            None => [self.width; 4],
        }
    }

    /// Явный выбор раздельного режима сохраняется и при одинаковых значениях.
    pub const fn set_widths(&mut self, [top, right, bottom, left]: [f32; 4]) {
        self.width = top;
        self.sides = Some(Sides {
            right,
            bottom,
            left,
        });
    }

    /// При равной толщине Penpot применяет обычный контур, включая пунктир.
    #[must_use]
    pub fn uneven(&self) -> bool {
        self.sides.is_some()
            && self
                .widths()
                .iter()
                .any(|w| w.to_bits() != self.width.to_bits())
    }

    const fn outside(&self) -> f32 {
        match self.alignment {
            Alignment::Inner => 0.,
            Alignment::Center => 0.5,
            Alignment::Outer => 1.,
        }
    }

    pub(crate) fn outer_bounds(&self, frame: Bounds) -> Bounds {
        let [top, right, bottom, left] = self.widths().map(|w| w * self.outside());
        Bounds::new(
            frame.x - left,
            frame.y - top,
            frame.width + (left + right),
            frame.height + (top + bottom),
        )
    }

    /// Внешняя и внутренняя границы задают одну фигуру с правилом evenodd.
    fn strip(&self, layer: &Layer, frame: Bounds) -> Option<(BezPath, bool)> {
        if !self.uneven() || !layer.supports_stroke_sides() {
            return None;
        }
        let edge = |scale: f32| layer.side_path(frame, self.widths().map(|w| w * scale));
        let outside = self.outside();
        let mut path = edge(outside);
        let inner = edge(outside - 1.);
        path.extend(inner.iter());
        // После схлопывания внутренней границы Penpot заполняет полосу целиком.
        Some((path, self.pattern != Pattern::Solid && !inner.is_empty()))
    }

    /// Проверка точки не требует булева объединения всех штрихов на каждом движении мыши.
    pub(super) fn hits_band(&self, layer: &Layer, frame: Bounds, at: Point) -> Option<bool> {
        let (strip, patterned) = self.strip(layer, frame)?;
        Some(
            strip.winding(at) % 2 != 0
                && (!patterned
                    || pattern::marks(self, layer, frame)
                        .is_none_or(|marks| marks.winding(at) != 0)),
        )
    }

    /// Подрезает точки и скругления. При превышении бюджета сохраняет исходную полосу.
    #[must_use]
    pub fn band(&self, layer: &Layer, frame: Bounds) -> Option<BezPath> {
        let (strip, patterned) = self.strip(layer, frame)?;
        if patterned
            && let Some(ink) = pattern::marks(self, layer, frame)
            && let Ok(path) = crate::combination::clip_stroke(ink, &strip, true, Alignment::Inner)
        {
            return Some(path);
        }
        Some(strip)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        document::{Document, Stroke},
        edit::Operation,
    };
    use serde_json::json;

    #[test]
    fn side_strokes_clip_the_raster_fill_only_for_a_visible_uneven_inner_line() {
        use crate::document::{Alignment, Bounds, Kind, Layer};
        use kurbo::Shape as _;
        let frame = Bounds::new(1., 2., 64., 40.);
        let mut layer = Layer::new("card", "Card", Kind::Rectangle, frame, "#FF0000");
        layer.stroke.alignment = Alignment::Inner;
        layer.stroke.set_widths([3.; 4]);
        assert!(!layer.inset_fill());
        layer.stroke.set_widths([0., 3., 5., 1.]);
        assert!(layer.inset_fill());
        assert_eq!(
            layer.raster_fill_path(frame, [0.5, 1.]).bounding_box(),
            kurbo::Rect::new(1.5, 3., 64.5, 41.)
        );
        assert!(layer.raster_fill_path(frame, [32., 1.]).is_empty());
        layer.stroke.hidden = true;
        assert!(!layer.inset_fill());
        layer.stroke.hidden = false;
        for alignment in [Alignment::Outer, Alignment::Center] {
            layer.stroke.alignment = alignment;
            assert!(!layer.inset_fill());
        }
        layer.additional_strokes.push(Stroke {
            alignment: Alignment::Inner,
            ..layer.stroke.clone()
        });
        assert!(layer.inset_fill());
        layer.kind = Kind::Ellipse;
        assert!(!layer.inset_fill());
    }

    #[test]
    fn patterned_sides_follow_the_reference_points_on_an_offset_rounded_and_outer_frame() {
        use crate::document::{Alignment, Bounds, Kind, Layer, Pattern};
        use kurbo::{Point, Shape as _};
        let frame = Bounds::new(85., 84., 170., 85.);
        let mut layer = Layer::new("card", "Card", Kind::Rectangle, frame, "#FFFFFF");
        layer.stroke.set_widths([5., 12., 16., 3.]);
        let dashed = Pattern::Dashed {
            dash: Some(7.),
            gap: Some(4.),
        };
        let samples = [
            (
                Alignment::Inner,
                dashed,
                Some([9., 18., 27., 36.]),
                [(7, 3), (8, 1), (27, 80), (154, 4), (164, 65)],
                [(0, 0), (9, 2), (143, 65), (166, 80), (128, 4)],
            ),
            (
                Alignment::Outer,
                dashed,
                None,
                [(-1, -1), (10, -1), (175, 0), (80, 99), (180, 99)],
                [(5, -1), (40, -4), (175, 4), (175, 14), (0, 0)],
            ),
            (
                Alignment::Center,
                Pattern::Dotted,
                None,
                [(0, 4), (169, 0), (165, 15), (171, 15), (90, 86)],
                [(-1, 15), (0, 15), (0, 10), (43, 0), (42, 2)],
            ),
        ];
        for (alignment, pattern, radii, black, clear) in samples {
            layer.stroke.alignment = alignment;
            layer.stroke.pattern = pattern;
            layer.radii = radii;
            let band = layer.stroke.band(&layer, frame).expect("band");
            for (points, expected) in [(black, true), (clear, false)] {
                for (x, y) in points {
                    let point = Point::new(f64::from(x) + 85.5, f64::from(y) + 84.5);
                    assert_eq!(
                        band.winding(point) % 2 != 0,
                        expected,
                        "{alignment:?} {x} {y}"
                    );
                    assert_eq!(
                        layer.stroke.hits_band(&layer, frame, point),
                        Some(expected),
                        "{alignment:?} {x} {y}"
                    );
                }
            }
        }
    }

    #[test]
    fn collapsed_sides_fill_the_box_instead_of_leaving_a_dashed_hole() {
        use crate::document::{Alignment, Bounds, Kind, Layer, Pattern};
        use kurbo::Shape as _;
        let frame = Bounds::new(0., 0., 60., 20.);
        let mut layer = Layer::new("card", "Card", Kind::Rectangle, frame, "#FFFFFF");
        layer.stroke.alignment = Alignment::Inner;
        layer.stroke.set_widths([3., 0., 17., 5.]);
        for pattern in [Pattern::Dotted, Pattern::Mixed] {
            layer.stroke.pattern = pattern;
            let path = layer.stroke.band(&layer, frame).expect("band");
            assert_eq!(path.area().abs(), 1200.);
        }
    }

    #[test]
    fn zero_sides_do_not_create_a_border_or_a_click_target() {
        let doc = Document::starter();
        let layer = doc.layer("a").expect("rectangle");
        let zero: Stroke =
            serde_json::from_value(json!({"width":0,"sides":{"right":0,"bottom":0,"left":0}}))
                .expect("stroke");
        for stroke in [zero, Stroke::default()] {
            assert!(!stroke.visible());
            assert!(stroke.band(layer, layer.bounds).is_none());
        }
    }

    #[test]
    fn equally_wide_sides_keep_the_normal_dash_contour() {
        let doc = Document::starter();
        let layer = doc.layer("a").expect("rectangle");
        let stroke: Stroke = serde_json::from_value(
            json!({"width":3,"sides":{"right":3,"bottom":3,"left":3},"pattern":{"type":"dotted"}}),
        )
        .expect("stroke");
        assert!(stroke.visible());
        assert!(stroke.band(layer, layer.bounds).is_none());
        let unequal: Stroke =
            serde_json::from_value(json!({"width":3,"sides":{"right":0,"bottom":3,"left":3}}))
                .expect("stroke");
        assert!(unequal.band(layer, layer.bounds).is_some());
        let ellipse = doc.layer("logo").expect("ellipse");
        assert!(unequal.band(ellipse, ellipse.bounds).is_none());
    }

    #[test]
    fn the_document_accepts_side_widths_only_on_rectangles_and_boards() {
        let doc = Document::starter();
        for (id, can_apply) in [
            ("logo", false),
            ("headline", false),
            ("a", true),
            ("board", true),
        ] {
            let operation:Operation=serde_json::from_value(json!({
                "op":"set","id":id,"fields":{"stroke":{"width":3,"sides":{"right":0,"bottom":9,"left":3}}}
            })).expect("set");
            let result = doc.apply(&[operation]);
            assert_eq!(result.is_ok(), can_apply, "{id}");
            if let Ok(changed) = result {
                assert_eq!(
                    changed.document.layer(id).expect("layer").stroke.widths(),
                    [3., 0., 9., 3.]
                );
                assert_eq!(
                    changed
                        .document
                        .revert(&changed.inverse)
                        .expect("undo")
                        .document,
                    doc
                );
            }
        }
    }
}
