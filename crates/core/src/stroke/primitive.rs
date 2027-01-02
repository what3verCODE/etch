use crate::document::{Alignment, Bounds, Kind, Layer, Pattern, Stroke};
use crate::scene::{Item, Scene};
use kurbo::{Affine, Ellipse, Point, Rect, Shape as _};

impl Item {
    /// A frame's foreground stroke is painted over its children. The fill and
    /// empty spaces between dashes belong to earlier passes.
    #[must_use]
    pub fn contains_board_stroke(&self, scene: &Scene, point: (f32, f32)) -> bool {
        matches!(self.layer.kind, Kind::Board { .. })
            && self.contains(scene, point)
            && self.layer.hits_border(
                self.bounds,
                self.transform.inverse().point(self.bounds, point),
            )
    }
}

impl Layer {
    /// Clipping uses only the body. A board's border may paint outside its
    /// frame without making any part of its children visible there.
    pub(crate) fn hits_primitive(&self, bounds: Bounds, pos: (f32, f32), clip: bool) -> bool {
        // У вышедшей за рамку подписи выбираются строки, включая видимую часть над и под рамкой.
        let body = if !clip && self.text_overflow(bounds).is_some() {
            self.positioned_lines().is_some_and(|lines| {
                lines.iter().any(|line| {
                    let area = line.area(bounds);
                    !line.text.trim().is_empty()
                        && pos.0 >= area.x
                        && pos.0 <= area.x + area.width
                        && pos.1 >= area.y
                        && pos.1 <= area.y + area.height
                })
            })
        } else {
            self.within(bounds, pos, 0., false)
        };
        if clip || self.strokes().all(|stroke| !stroke.has_width()) {
            return body;
        }
        if body && (!matches!(self.kind, Kind::Rectangle | Kind::Ellipse) || self.hits_fill()) {
            return true;
        }
        self.hits_border(bounds, pos)
    }

    fn hits_border(&self, bounds: Bounds, pos: (f32, f32)) -> bool {
        self.visible_strokes().any(|stroke| {
            if stroke.glyphs || stroke.opacity <= 0. {
                return false;
            }
            let point = Point::new(f64::from(pos.0), f64::from(pos.1));
            if let Some(hit) = stroke.hits_band(self, bounds, point) {
                return hit;
            }
            // Increasing both radii by the same amount gives the parallel
            // curve only for circles. For ellipses, measure from the actual
            // centerline with the same tolerance as the drawing code.
            if stroke.pattern != Pattern::Solid
                || matches!(self.kind, Kind::Ellipse)
                    && (bounds.width - bounds.height).abs() > f32::EPSILON
            {
                return self.hits_outline(bounds, pos, stroke);
            }
            let outside = stroke.outset(stroke.alignment);
            self.within(bounds, pos, outside, false)
                && !self.within(bounds, pos, outside - stroke.width, true)
        })
    }

    fn within(&self, bounds: Bounds, (x, y): (f32, f32), offset: f32, strict: bool) -> bool {
        let half_width = bounds.width / 2. + offset;
        let half_height = bounds.height / 2. + offset;
        if half_width <= 0. || half_height <= 0. {
            return false;
        }
        let (cx, cy) = bounds.center();
        let dx = (x - cx).abs();
        let dy = (y - cy).abs();
        if matches!(self.kind, Kind::Ellipse) {
            let distance = (dx / half_width).hypot(dy / half_height);
            return if strict {
                distance < 1.
            } else {
                distance <= 1.
            };
        }
        let edge = if strict {
            dx < half_width && dy < half_height
        } else {
            dx <= half_width && dy <= half_height
        };
        edge && self.inside_corners(bounds, x, y, offset, strict)
    }

    fn hits_outline(&self, bounds: Bounds, pos: (f32, f32), stroke: &Stroke) -> bool {
        let (alignment, offset) = if stroke.clip_primitive(bounds) {
            let outer = stroke.alignment == Alignment::Outer;
            if self.within(bounds, pos, 0., outer) == outer {
                return false;
            }
            (stroke.alignment, 0.)
        } else {
            (Alignment::Center, stroke.offset())
        };
        let outline = if matches!(self.kind, Kind::Ellipse) {
            let frame = Rect::new(
                f64::from(bounds.x - offset),
                f64::from(bounds.y - offset),
                f64::from(bounds.x + bounds.width + offset),
                f64::from(bounds.y + bounds.height + offset),
            );
            Ellipse::from_rect(frame).to_path(0.055)
        } else {
            self.corner_path(bounds, offset)
        };
        let point = Point::new(f64::from(pos.0), f64::from(pos.1));
        stroke.hits_contour(&outline, Affine::IDENTITY, point, alignment)
    }
}
