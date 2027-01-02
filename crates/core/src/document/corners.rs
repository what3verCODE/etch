use super::{Bounds, Kind, Layer};
use kurbo::{Arc, BezPath, Point};
use std::f64::consts::{FRAC_PI_2, PI};

fn fit(radii: [f32; 4], width: f32, height: f32) -> [f32; 4] {
    let [tl, tr, br, bl] = radii;
    let ratio = |side: f32, sum: f32| if sum > side { side / sum } else { 1. };
    // CSS corner overlap uses one common scale. A single corner can extend
    // beyond the centre of the box when its neighbours leave enough room.
    let scale = ratio(width, (tl + tr).max(bl + br)).min(ratio(height, (tl + bl).max(tr + br)));
    radii.map(|radius| radius * scale)
}

impl Layer {
    #[must_use]
    pub const fn supports_corners(&self) -> bool {
        matches!(
            self.kind,
            Kind::Rectangle | Kind::Board { .. } | Kind::Image { .. }
        )
    }

    #[must_use]
    pub fn same_corners(&self, other: &Self) -> bool {
        self.radius.to_bits() == other.radius.to_bits() && self.radii == other.radii
    }

    #[must_use]
    pub const fn corner_values(&self) -> [f32; 4] {
        match self.radii {
            Some(values) => values,
            None => [self.radius; 4],
        }
    }

    /// Effective radii for the current layout, optionally offset for a stroke.
    #[must_use]
    pub fn corner_radii(&self, bounds: Bounds, offset: f32) -> [f32; 4] {
        let radii = fit(self.corner_values(), bounds.width, bounds.height);
        if offset == 0. {
            return radii;
        }
        let offset = offset.max(-bounds.width.min(bounds.height) / 2.);
        fit(
            radii.map(|radius| {
                if radius == 0. {
                    0.
                } else {
                    (radius + offset).max(0.)
                }
            }),
            offset.mul_add(2., bounds.width),
            offset.mul_add(2., bounds.height),
        )
    }

    pub(crate) fn inside_corners(
        &self,
        bounds: Bounds,
        x: f32,
        y: f32,
        offset: f32,
        strict: bool,
    ) -> bool {
        if self.radii.is_none() && self.radius == 0. {
            return true;
        }
        let left = x - bounds.x + offset;
        let top = y - bounds.y + offset;
        let right = offset.mul_add(2., bounds.width) - left;
        let bottom = offset.mul_add(2., bounds.height) - top;
        let [tl, tr, br, bl] = self.corner_radii(bounds, offset);
        let inside = |a: f32, b: f32, r: f32| {
            if a >= r || b >= r {
                return true;
            }
            let distance = (r - a).hypot(r - b);
            if strict { distance < r } else { distance <= r }
        };
        inside(left, top, tl)
            && inside(right, top, tr)
            && inside(right, bottom, br)
            && inside(left, bottom, bl)
    }

    /// The same local outline for operands, masks, stroke tessellation and SVG.
    #[must_use]
    pub fn corner_path(&self, bounds: Bounds, offset: f32) -> BezPath {
        let [tl, tr, br, bl] = self.corner_radii(bounds, offset).map(f64::from);
        let offset = f64::from(offset.max(-bounds.width.min(bounds.height) / 2.));
        let x = f64::from(bounds.x) - offset;
        let y = f64::from(bounds.y) - offset;
        let right = f64::from(bounds.x) + f64::from(bounds.width) + offset;
        let bottom = f64::from(bounds.y) + f64::from(bounds.height) + offset;
        outline(
            [x, y, right, bottom],
            [(tl, tl), (tr, tr), (br, br), (bl, bl)],
        )
    }

    /// Соседние стороны изменяют две полуоси скругления независимо.
    pub(crate) fn side_path(&self, frame: Bounds, offsets: [f32; 4]) -> BezPath {
        let [top, right, bottom, left] = offsets;
        let width = frame.width + (left + right);
        let height = frame.height + (top + bottom);
        // Когда внутренние края пересеклись, у обводки нет отверстия.
        if width <= 0. || height <= 0. {
            return BezPath::new();
        }
        let x = frame.x - left;
        let y = frame.y - top;
        let mut radii = [(0., 0.); 4];
        let shifts = [(left, top), (right, top), (right, bottom), (left, bottom)];
        for ((axes, radius), (dx, dy)) in radii
            .iter_mut()
            .zip(self.corner_radii(frame, 0.))
            .zip(shifts)
        {
            if radius > 0. && radius + dx > 0. && radius + dy > 0. {
                *axes = (radius + dx, radius + dy);
            }
        }
        let [tl, tr, br, bl] = radii;
        let horizontal = (tl.0 + tr.0).max(bl.0 + br.0).max(width);
        let vertical = (tl.1 + bl.1).max(tr.1 + br.1).max(height);
        let ratio = (width / horizontal).min(height / vertical);
        outline(
            [x, y, x + width, y + height].map(f64::from),
            radii.map(|(rx, ry)| (f64::from(rx * ratio), f64::from(ry * ratio))),
        )
    }
}

/// Замкнутый контур с независимыми горизонтальными и вертикальными радиусами.
fn outline([x, y, right, bottom]: [f64; 4], [tl, tr, br, bl]: [(f64, f64); 4]) -> BezPath {
    let mut path = BezPath::new();
    path.move_to((x + tl.0, y));
    for (start, center, radii, angle) in [
        ((right - tr.0, y), (right - tr.0, y + tr.1), tr, -FRAC_PI_2),
        (
            (right, bottom - br.1),
            (right - br.0, bottom - br.1),
            br,
            0.,
        ),
        ((x + bl.0, bottom), (x + bl.0, bottom - bl.1), bl, FRAC_PI_2),
        ((x, y + tl.1), (x + tl.0, y + tl.1), tl, PI),
    ] {
        path.line_to(start);
        if radii.0 > 0. && radii.1 > 0. {
            Arc::new(Point::from(center), radii, angle, FRAC_PI_2, 0.)
                .to_cubic_beziers(0.01, |a, b, end| path.curve_to(a, b, end));
        }
    }
    path.close_path();
    path
}

#[cfg(test)]
mod tests {
    use crate::{
        document::{Bounds, Document, Kind, Layer, Page},
        edit::Operation,
        scene::Scene,
    };
    use serde_json::{Value, json};
    use std::sync::Arc;

    fn sample() -> Document {
        let bounds = Bounds::new(0., 0., 100., 80.);
        let child = Layer::new("card", "Card", Kind::Rectangle, bounds, "#336699");
        let board = Layer::new(
            "board",
            "Board",
            Kind::Board {
                children: vec![Arc::new(child)],
            },
            bounds,
            "#FFFFFF",
        );
        let mut page = Page::new("page", "Page");
        page.layers.push(Arc::new(board));
        Document::new("doc", "Document", vec![page])
    }

    fn set(id: &str, fields: Value) -> Operation {
        let mut operation = json!({"op":"set", "id":id});
        operation["fields"] = fields;
        serde_json::from_value(operation).expect("set corners")
    }

    #[test]
    fn individual_and_uniform_corners_round_trip_as_one_guarded_property() {
        let original = sample();
        let uniform = original
            .apply(&[set("card", json!({"radius":7}))])
            .expect("legacy edit");
        let saved = serde_json::to_value(&uniform.document).expect("legacy json");
        let fields = &saved["pages"][0]["layers"][0]["kind"]["children"][0];
        assert_eq!(fields["radius"], 7.);
        assert!(fields.get("radii").is_none());
        let split = uniform
            .document
            .apply(&[set("card", json!({"radii":[7,18,0,9]}))])
            .expect("split");
        let encoded = serde_json::to_string(&split.document).expect("save");
        let loaded: Document = serde_json::from_str(&encoded).expect("open");
        let merged = loaded
            .apply(&[set("card", json!({"radius":7}))])
            .expect("merge");
        assert_eq!(merged.document, uniform.document);
        assert!(merged.document.revert(&split.inverse).is_err());
        let undo = merged.document.revert(&merged.inverse).expect("undo merge");
        assert_eq!(undo.document, loaded);
        assert_eq!(
            undo.document
                .revert(&undo.inverse)
                .expect("redo merge")
                .document,
            uniform.document
        );
        assert_eq!(
            loaded.revert(&split.inverse).expect("undo split").document,
            uniform.document
        );
        assert_eq!(
            uniform.document.replay(&split.inverse).expect("replay"),
            split.document
        );
        let conflict = loaded
            .apply(&[set("card", json!({"radii":[7,18,0,8]}))])
            .expect("other corner");
        assert!(conflict.document.revert(&split.inverse).is_err());
        assert!(conflict.document.revert(&uniform.inverse).is_err());
    }

    #[test]
    fn a_single_corner_can_exceed_half_a_side_and_reflected_boards_clip_their_children() {
        let doc = sample()
            .apply(&[set(
                "board",
                json!({"radii":[100,0,0,0], "transform":{"flip_x":true}}),
            )])
            .expect("reflected board")
            .document;
        let scene = Scene::for_document(&doc, &doc.pages[0]).expect("project");
        for point in [(98., 2.), (65., 2.), (99., 45.)] {
            assert!(scene.hit(point).is_none(), "{point:?}");
        }
        for point in [(2., 2.), (2., 78.), (99., 78.), (20., 0.)] {
            assert_eq!(
                scene.hit(point).expect("visible child").layer.id,
                "card",
                "{point:?}"
            );
        }
    }

    #[test]
    fn masks_and_intersections_preserve_long_arcs_when_neighbouring_corners_are_square() {
        use crate::combination::Combination;
        let bounds = Bounds::new(0., 0., 100., 80.);
        let mut shape = Layer::new("source", "Source", Kind::Rectangle, bounds, "#000000");
        shape.radii = Some([72., 0., 20., 0.]);
        let content = Layer::new("ink", "Ink", Kind::Rectangle, bounds, "#334455");
        let mut group = Layer::new(
            "result",
            "Result",
            Kind::Group {
                children: vec![Arc::new(shape), Arc::new(content)],
            },
            bounds,
            "#334455",
        );
        for (mode, painted) in [
            (Combination::Mask, "ink"),
            (Combination::Intersection, "result"),
        ] {
            group.combination = mode;
            let mut page = Page::new("one", "Test");
            page.layers.push(Arc::new(group.clone()));
            let doc = Document::new("doc", "Document", vec![page]);
            let scene = Scene::for_document(&doc, &doc.pages[0]).expect("project");
            for point in [(30., 2.), (2., 30.), (99., 79.)] {
                assert!(scene.hit(point).is_none(), "{mode:?} at {point:?}");
            }
            for point in [(2., 78.), (99., 1.), (50., 40.)] {
                assert_eq!(
                    scene.hit(point).expect("ink").layer.id,
                    painted,
                    "{mode:?} at {point:?}"
                );
            }
        }
    }

    #[test]
    fn adjacent_radii_follow_the_same_scale_and_strokes_keep_square_corners() {
        let bounds = Bounds::new(0., 0., 120., 80.);
        let mut layer = Layer::new("shape", "Shape", Kind::Rectangle, bounds, "#336699");
        layer.radii = Some([96., 32., 0., 64.]);
        for (offset, expected) in [
            (0., [48., 16., 0., 32.]),
            (6., [54., 22., 0., 38.]),
            (-10., [38., 6., 0., 22.]),
        ] {
            let radii = layer.corner_radii(bounds, offset);
            assert_eq!(radii.map(f32::to_bits), expected.map(f32::to_bits));
        }
    }

    #[test]
    fn invalid_corners_reject_the_entire_edit() {
        for bad in [json!([0, 2, 3, -1]), json!([0, 1_000_001, 0, 0])] {
            let outer = sample();
            assert!(
                outer
                    .apply(&[
                        set("board", json!({"radius":32})),
                        set("card", json!({"radii":bad}))
                    ])
                    .is_err()
            );
            assert_eq!(outer, sample());
        }
    }
}
