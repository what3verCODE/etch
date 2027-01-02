//! Non-destructive shape operations. The operands remain in their original stacking order.
use crate::{
    document::{Bounds, Kind, Layer},
    vector::Vector,
};
use kurbo::{Affine, BezPath, PathEl, Rect, Shape as _};
use linesweeper::{BinaryOp, FillRule, binary_op};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Combination {
    #[default]
    Plain,
    Mask,
    Union,
    Difference,
    Intersection,
    Exclude,
}

impl Combination {
    #[must_use]
    pub const fn is_plain(&self) -> bool {
        matches!(self, Self::Plain)
    }

    #[must_use]
    pub const fn is_mask(self) -> bool {
        matches!(self, Self::Mask)
    }

    #[must_use]
    pub const fn is_boolean(self) -> bool {
        !self.is_plain() && !self.is_mask()
    }

    pub(crate) const fn conceals(self, index: usize) -> bool {
        self.is_boolean() || (self.is_mask() && index == 0)
    }

    const fn operator(self) -> Option<BinaryOp> {
        match self {
            Self::Plain | Self::Mask => None,
            Self::Union => Some(BinaryOp::Union),
            Self::Difference => Some(BinaryOp::Difference),
            Self::Intersection => Some(BinaryOp::Intersection),
            Self::Exclude => Some(BinaryOp::Xor),
        }
    }
}

impl Layer {
    /// An image mask uses the original asset's alpha, including transparent pixels.
    #[must_use]
    pub fn image_mask(&self) -> Option<&Self> {
        if !self.combination.is_mask() {
            return None;
        }
        let mask = self.children().first()?;
        matches!(mask.kind, Kind::Image { .. }).then_some(mask)
    }

    /// Explicit path, computed boolean result, or the boundary clipping this mask's contents.
    #[must_use]
    pub fn path(&self) -> Option<&Vector> {
        if let Kind::Path { path } = &self.kind {
            Some(path)
        } else if self.combination.is_plain() {
            None
        } else {
            self.silhouette.as_deref()
        }
    }

    /// The derived outline may move outside the group when an operand is edited.
    #[must_use]
    pub fn path_bounds(&self, frame: Bounds) -> Bounds {
        if !self.combination.is_plain()
            && let Some(path) = self.path()
        {
            let local = path.view_box();
            Bounds::new(
                frame.x + local.x,
                frame.y + local.y,
                local.width,
                local.height,
            )
        } else {
            frame
        }
    }
}

pub(crate) fn compose(layer: &mut Arc<Layer>) -> Result<(), String> {
    let mode = layer.combination;
    if mode.is_plain() {
        return Ok(());
    }
    let children = layer.children();
    let Some((first, rest)) = children.split_first() else {
        return Err(format!("{} needs a shape to combine", layer.id));
    };
    let mut outline = operand(first)?;
    if let Some(operator) = mode.operator() {
        if children.len() > 256 {
            return Err("a boolean group supports up to 256 shapes".into());
        }
        for child in rest {
            outline = calculate(&outline, &operand(child)?, FillRule::NonZero, operator)?;
        }
    }
    Arc::make_mut(layer).silhouette = if outline.is_empty() {
        None
    } else {
        Some(Arc::new(Vector::fitted(&outline, false)?))
    };
    Ok(())
}

/// Clip a doubled stroke to one side of the original path. Resolve the
/// shape's winding separately so even-odd holes never cancel overlapping ink.
///
/// # Errors
/// Returns an error if the contours exceed the boolean operation budget.
pub fn clip_stroke(
    ink: BezPath,
    shape: &BezPath,
    even_odd: bool,
    alignment: crate::document::Alignment,
) -> Result<BezPath, String> {
    use crate::document::Alignment;
    let operation = match alignment {
        Alignment::Inner => BinaryOp::Intersection,
        Alignment::Outer => BinaryOp::Difference,
        Alignment::Center => return Ok(ink),
    };
    let normalized;
    let contour = if even_odd {
        normalized = calculate(shape, shape, FillRule::EvenOdd, BinaryOp::Union)?;
        &normalized
    } else {
        shape
    };
    // A round zero-length dash can end at its start without an explicit Z.
    calculate(&close(ink), contour, FillRule::NonZero, operation)
}

fn calculate(
    left: &BezPath,
    right: &BezPath,
    rule: FillRule,
    operation: BinaryOp,
) -> Result<BezPath, String> {
    if left.elements().len() + right.elements().len() > 16_384 {
        return Err("combined outline is too complex".into());
    }
    if left.is_empty() || right.is_empty() {
        return Ok(match operation {
            BinaryOp::Union | BinaryOp::Xor => {
                if left.is_empty() {
                    right.clone()
                } else {
                    left.clone()
                }
            }
            BinaryOp::Difference => left.clone(),
            BinaryOp::Intersection => BezPath::new(),
        });
    }
    let result = binary_op(left, right, rule, operation)
        .map_err(|error| format!("could not combine paths: {error}"))?;
    Ok(result
        .contours()
        .flat_map(|contour| contour.path.iter())
        .collect())
}

fn operand(layer: &Layer) -> Result<BezPath, String> {
    if layer.hidden {
        return Ok(BezPath::new());
    }
    let bounds = layer.bounds;
    let rect = Rect::new(
        f64::from(bounds.x),
        f64::from(bounds.y),
        f64::from(bounds.x) + f64::from(bounds.width),
        f64::from(bounds.y) + f64::from(bounds.height),
    );
    let outline = if let Some(vector) = layer.path() {
        let path = close(vector.placed(layer.path_bounds(bounds)));
        if vector.even_odd() {
            // Recover outside/inside winding before mixing different SVG fill rules.
            calculate(&path, &path, FillRule::EvenOdd, BinaryOp::Union)?
        } else {
            path
        }
    } else {
        match &layer.kind {
            Kind::Rectangle | Kind::Board { .. } | Kind::Image { .. } => {
                layer.corner_path(bounds, 0.)
            }
            // Полный оборот дуги в kurbo не добавляет ClosePath, обязательный для булевых операций.
            Kind::Ellipse => close(kurbo::Ellipse::from_rect(rect).to_path(0.01)),
            Kind::Text { .. } => {
                let glyphs = crate::text::outline(layer)?;
                if glyphs.is_empty() || rect.contains_rect(glyphs.bounding_box()) {
                    glyphs
                } else {
                    calculate(
                        &glyphs,
                        &rect.to_path(0.01),
                        FillRule::NonZero,
                        BinaryOp::Intersection,
                    )?
                }
            }
            Kind::Group { .. } if !layer.combination.is_plain() => BezPath::new(),
            Kind::Group { children } => {
                let mut merged = BezPath::new();
                for child in children {
                    merged = calculate(
                        &merged,
                        &operand(child)?,
                        FillRule::NonZero,
                        BinaryOp::Union,
                    )?;
                }
                Affine::translate((f64::from(bounds.x), f64::from(bounds.y))) * merged
            }
            _ => return Err(format!("{} cannot be used as a shape operand", layer.id)),
        }
    };
    Ok(Affine::new(layer.transform.matrix(bounds).map(f64::from)) * outline)
}

fn close(path: BezPath) -> BezPath {
    let mut result = BezPath::new();
    let mut open = false;
    for element in path {
        if open && matches!(element, PathEl::MoveTo(_)) {
            result.close_path();
        }
        open = !matches!(element, PathEl::ClosePath);
        result.push(element);
    }
    if open {
        result.close_path();
    }
    result
}

#[cfg(test)]
mod tests {
    use crate::document::{Bounds, Document, Kind, Layer, Page};
    use crate::edit::Operation;
    use crate::scene::Scene;
    use std::sync::Arc;

    fn overlap(mode: &str) -> Document {
        let block = |id: &str, x: f32| {
            Arc::new(Layer::new(
                id,
                id,
                Kind::Rectangle,
                Bounds::new(x, 0., 60., 50.),
                "#102030",
            ))
        };
        let mut page = Page::new("one", "One");
        page.layers.push(Arc::new(Layer::new(
            "g",
            "Group",
            Kind::Group {
                children: vec![block("left", 0.), block("right", 40.)],
            },
            Bounds::new(10., 10., 100., 50.),
            "#334455",
        )));
        Document::new("example", "Example", vec![page])
            .apply(&[serde_json::from_value(
                serde_json::json!({"op":"set","id":"g","fields":{"combination":mode}}),
            )
            .expect("set operation")])
            .expect("combine")
            .document
    }

    fn hits(doc: &Document) -> [Option<String>; 3] {
        let scene = Scene::for_document(doc, &doc.pages[0]).expect("project");
        [20., 60., 90.].map(|x| scene.hit((x, 30.)).map(|item| item.layer.id.clone()))
    }

    #[test]
    fn text_mask_uses_real_glyph_counters_and_reacts_to_text_changes() {
        let doc = overlap("mask");
        let mut page = Page::new("one", "Letters");
        let ink = Layer::new(
            "ink",
            "Ink",
            Kind::Rectangle,
            Bounds::new(0., 0., 200., 120.),
            "#112233",
        );
        let mut glyph = Layer::new(
            "glyph",
            "Glyph",
            serde_json::from_value(serde_json::json!({"type":"text","text":"О","size":80}))
                .expect("text"),
            ink.bounds,
            "#FFFFFF",
        );
        glyph.remember_lines(vec![crate::text::PositionedLine {
            text: "О".into(),
            bounds: Bounds::new(0., 92., 80., 100.),
        }]);
        let mut group = doc.layer("g").expect("mask").clone();
        group.bounds = ink.bounds;
        group.kind = Kind::Group {
            children: vec![Arc::new(glyph), Arc::new(ink)],
        };
        page.layers.push(Arc::new(group));
        let doc = Document::new("example", "Example", vec![page]);
        let read = |doc: &Document| {
            let scene = Scene::for_document(doc, &doc.pages[0]).expect("shaped mask");
            let bounds = scene.get("g").expect("mask").paint_extent();
            assert!(bounds.width > 20. && bounds.height > 20.);
            let (x, y) = bounds.center();
            assert!(scene.hit((x, y)).is_none(), "counter is hollow");
            assert!(scene.hit((bounds.x + 1., y)).is_some());
            bounds
        };
        let before = read(&doc);
        let change = doc
            .apply(&[Operation::set(
                "glyph".into(),
                crate::edit::Properties {
                    text: Some(" ".into()),
                    ..crate::edit::Properties::default()
                },
            )])
            .expect("edit glyph");
        assert!(
            Scene::for_document(&change.document, &change.document.pages[0])
                .expect("empty ink")
                .hit(before.center())
                .is_none()
        );
        let undone = change.document.revert(&change.inverse).expect("undo");
        assert_eq!(before, read(&undone.document));
    }

    /// Замкнутая геометрия эллипса должна работать в булевых операциях и оставаться доступной после отмены.
    #[test]
    fn combining_an_ellipse_with_a_rectangle_preserves_the_curved_boundary() {
        let doc = Document::new("example", "Example", vec![Page::new("one", "Shapes")]);
        for (mode, inside) in [
            ("union", [true, true, true, false]),
            ("difference", [true, false, false, false]),
            ("intersection", [false, true, false, false]),
            ("exclude", [true, false, true, false]),
        ] {
            let op:Operation=serde_json::from_value(serde_json::json!({
                "op":"insert","parent":"one","layer":{
                    "id":"result","name":"Result","combination":mode,"fill":"#353535",
                    "bounds":{"x":200,"y":500,"width":200,"height":120},
                    "kind":{"type":"group","children":[
                        {"id":"left","name":"Rectangle","kind":{"type":"rectangle"},"fill":"#353535",
                         "bounds":{"x":0,"y":0,"width":100,"height":100}},
                        {"id":"right","name":"Ellipse","kind":{"type":"ellipse"},"fill":"#FEFEFE",
                         "bounds":{"x":50,"y":0,"width":120,"height":100}}
                    ]}
                }
            })).expect("shapes");
            let change = doc.apply(&[op]).expect("combine");
            let view =
                Scene::for_document(&change.document, &change.document.pages[0]).expect("scene");
            let hits = [(220., 550.), (275., 550.), (355., 550.), (355., 505.)].map(|point| {
                view.hit(point)
                    .is_some_and(|item| item.layer.id == "result")
            });
            assert_eq!(hits, inside, "{mode}");
            let undo = change.document.revert(&change.inverse).expect("undo");
            assert_eq!(undo.document.pages, doc.pages);
            assert_eq!(
                undo.document.revert(&undo.inverse).expect("redo").document,
                change.document
            );
        }
    }

    #[test]
    fn boolean_shapes_keep_their_operands_editable_and_recompute_after_undo() {
        let selected = || Some("g".to_owned());
        assert_eq!(
            hits(&overlap("union")),
            [selected(), selected(), selected()]
        );
        assert_eq!(hits(&overlap("intersection")), [None, selected(), None]);
        assert_eq!(hits(&overlap("exclude")), [selected(), None, selected()]);
        let doc = overlap("difference");
        assert_eq!(hits(&doc), [selected(), None, None]);
        let moved = doc
            .apply(&[Operation::Move {
                id: "right".into(),
                dx: 40.,
                dy: 0.,
            }])
            .expect("move operand");
        assert_eq!(hits(&moved.document), [selected(), selected(), None]);
        let undone = moved.document.revert(&moved.inverse).expect("undo");
        assert_eq!(hits(&undone.document), hits(&doc));
    }
}
