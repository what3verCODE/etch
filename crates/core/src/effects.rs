//! Editable layer shadows and blur.
use crate::document::{Bounds, Kind, Layer};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Blend {
    #[default]
    Normal,
    Darken,
    Multiply,
    ColorBurn,
    Lighten,
    Screen,
    ColorDodge,
    Overlay,
    SoftLight,
    HardLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl Blend {
    pub const ALL: [Self; 16] = [
        Self::Normal,
        Self::Darken,
        Self::Multiply,
        Self::ColorBurn,
        Self::Lighten,
        Self::Screen,
        Self::ColorDodge,
        Self::Overlay,
        Self::SoftLight,
        Self::HardLight,
        Self::Difference,
        Self::Exclusion,
        Self::Hue,
        Self::Saturation,
        Self::Color,
        Self::Luminosity,
    ];

    #[must_use]
    pub const fn css(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Darken => "darken",
            Self::Multiply => "multiply",
            Self::ColorBurn => "color-burn",
            Self::Lighten => "lighten",
            Self::Screen => "screen",
            Self::ColorDodge => "color-dodge",
            Self::Overlay => "overlay",
            Self::SoftLight => "soft-light",
            Self::HardLight => "hard-light",
            Self::Difference => "difference",
            Self::Exclusion => "exclusion",
            Self::Hue => "hue",
            Self::Saturation => "saturation",
            Self::Color => "color",
            Self::Luminosity => "luminosity",
        }
    }

    #[must_use]
    pub const fn normal(&self) -> bool {
        matches!(self, Self::Normal)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Effects {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shadows: Vec<Shadow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blur: Option<Blur>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_blur: Option<Blur>,
    #[serde(skip_serializing_if = "Blend::normal")]
    pub blend: Blend,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    #[default]
    Drop,
    Inner,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Shadow {
    pub style: Style,
    pub color: String,
    pub opacity: f32,
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub hidden: bool,
}

impl Default for Shadow {
    fn default() -> Self {
        Self {
            style: Style::Drop,
            color: "#000000".into(),
            opacity: 0.2,
            x: 4.,
            y: 4.,
            blur: 4.,
            spread: 0.,
            hidden: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Blur {
    pub radius: f32,
    pub hidden: bool,
}

impl Default for Blur {
    fn default() -> Self {
        Self {
            radius: 4.,
            hidden: false,
        }
    }
}

impl Effects {
    pub const MAX_SHADOWS: usize = 16;

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.shadows.is_empty()
            && self.blur.is_none()
            && self.background_blur.is_none()
            && self.blend.normal()
    }

    pub(crate) fn valid(&self) -> bool {
        self.shadows.len() <= Self::MAX_SHADOWS
            && self.shadows.iter().all(Shadow::valid)
            && self.blur.is_none_or(Blur::valid)
            && self.background_blur.is_none_or(Blur::valid)
    }

    #[must_use]
    pub fn active(&self) -> bool {
        !self.blend.normal() || self.blur_sigma() > 0. || self.shadows.iter().any(Shadow::visible)
    }

    #[must_use]
    pub fn blur_sigma(&self) -> f32 {
        self.blur
            .filter(|blur| !blur.hidden)
            .map_or(0., |blur| sigma(blur.radius))
    }

    #[must_use]
    pub fn background_sigma(&self) -> f32 {
        self.background_blur
            .filter(|blur| !blur.hidden)
            .map_or(0., |blur| sigma(blur.radius))
    }

    fn extent(&self, source: Bounds) -> Bounds {
        let mut area = source;
        for shadow in &self.shadows {
            if shadow.visible() && shadow.style == Style::Drop {
                let margin = shadow.sigma().mul_add(3., shadow.spread.max(0.)).ceil();
                let mut projected = expand(source, margin);
                projected.x += shadow.x;
                projected.y += shadow.y;
                area = area.union(projected);
            }
        }
        expand(area, (3. * self.blur_sigma()).ceil())
    }
}

impl Shadow {
    #[must_use]
    pub const fn visible(&self) -> bool {
        !self.hidden && self.opacity > 0.
    }

    #[must_use]
    pub fn sigma(&self) -> f32 {
        sigma(self.blur)
    }

    #[must_use]
    pub fn valid(&self) -> bool {
        crate::document::rgb(&self.color).is_some()
            && (0.0..=1.).contains(&self.opacity)
            && self.x.abs() <= 100_000.
            && self.y.abs() <= 100_000.
            && self.spread.abs() <= 1024.
            && (0.0..=1024.).contains(&self.blur)
    }
}

// Penpot stores a Skia radius. SVG expects a Gaussian standard deviation.
fn sigma(radius: f32) -> f32 {
    if radius > 0. {
        radius.mul_add(1. / 3_f32.sqrt(), 0.5)
    } else {
        0.
    }
}

fn expand(rect: Bounds, amount: f32) -> Bounds {
    Bounds::new(
        rect.x - amount,
        rect.y - amount,
        amount.mul_add(2., rect.width),
        amount.mul_add(2., rect.height),
    )
}

impl Layer {
    /// Intermediate masks also need transparent samples outside the final ink,
    /// especially for inset and eroded shadows against a straight edge.
    #[must_use]
    pub fn filter_bounds(&self, frame: Bounds) -> Bounds {
        let source = self.with_children(frame, self.ink_bounds(frame));
        let padding = self
            .effects
            .shadows
            .iter()
            .filter(|s| s.visible())
            .map(|s| s.sigma().mul_add(3., s.spread.abs()).ceil())
            .fold(0., f32::max);
        self.effects.extent(source).union(expand(source, padding))
    }

    /// Local paint bounds before this layer's transform. Includes overflowing
    /// children when a filter or group opacity composites the entire subtree.
    #[must_use]
    pub fn paint_bounds(&self, frame: Bounds) -> Bounds {
        let source = self.ink_bounds(frame);
        if self.effects.active() || self.opacity < 1. {
            self.effects.extent(self.with_children(frame, source))
        } else {
            source
        }
    }

    /// Bounds of this entire subtree in parent coordinates, including ink from
    /// children that extend beyond a group or a board without clipping.
    #[must_use]
    pub fn subtree_bounds(&self) -> Bounds {
        let frame = self.bounds;
        let ink = self.with_children(frame, self.ink_bounds(frame));
        let area = self.effects.extent(ink).union(frame);
        self.transform.extent(self.transform.place(frame, area))
    }

    fn ink_bounds(&self, frame: Bounds) -> Bounds {
        let geometry = self.path_bounds(frame);
        if self.combination.is_mask() {
            return geometry;
        }
        let strokes = self
            .visible_strokes()
            .filter(|stroke| !stroke.glyphs && stroke.opacity > 0.);
        if let Some(path) = self.path() {
            let extent = path.paint_box(geometry);
            strokes
                .map(|stroke| {
                    let margin = stroke.outset(stroke.path_alignment(path));
                    stroke.path_bounds(path, geometry, expand(extent, margin))
                })
                .reduce(Bounds::union)
                .unwrap_or(geometry)
        } else {
            let frame = strokes
                .map(|stroke| stroke.outer_bounds(geometry))
                .reduce(Bounds::union)
                .unwrap_or(geometry);
            self.text_overflow(geometry)
                .map_or(frame, |ink| frame.union(ink))
        }
    }

    fn with_children(&self, frame: Bounds, mut source: Bounds) -> Bounds {
        if self.combination.is_plain()
            && (matches!(self.kind, Kind::Group { .. }) || self.show_content)
        {
            for child in self.children().iter().filter(|child| !child.hidden) {
                let mut local = child.bounds;
                local.x += frame.x;
                local.y += frame.y;
                let ink = child.with_children(local, child.ink_bounds(local));
                let area = child.effects.extent(ink);
                source = source.union(child.transform.extent(child.transform.place(local, area)));
            }
        }
        source
    }
}

impl Blur {
    #[must_use]
    pub fn valid(self) -> bool {
        (0.0..=1024.).contains(&self.radius)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::{Bounds, Document, Kind, Layer, Page},
        edit::{Operation, Properties},
    };
    use serde_json::json;
    use std::sync::Arc;

    fn document() -> Document {
        let mut page = Page::new("sheet", "Sheet");
        page.layers.push(Arc::new(Layer::new(
            "card",
            "Card",
            Kind::Rectangle,
            Bounds::new(0., 0., 20., 12.),
            "#FFFFFF",
        )));
        Document::new("doc", "Document", vec![page])
    }

    #[test]
    fn invalid_effects_cannot_enter_history_even_when_hidden() {
        let document = document();
        let invalid = [
            Shadow {
                x: f32::NAN,
                ..Shadow::default()
            },
            Shadow {
                y: f32::INFINITY,
                ..Shadow::default()
            },
            Shadow {
                color: "red".into(),
                ..Shadow::default()
            },
            Shadow {
                opacity: 1.1,
                ..Shadow::default()
            },
            Shadow {
                blur: -1.,
                ..Shadow::default()
            },
            Shadow {
                spread: f32::INFINITY,
                ..Shadow::default()
            },
        ];
        let rejects = |effects| {
            let fields = Properties {
                effects: Some(effects),
                ..Properties::default()
            };
            let result = document.apply(&[Operation::set("card".into(), fields)]);
            assert!(result.expect_err("invalid effects").contains("effect"));
        };
        for shadow in invalid {
            rejects(Effects {
                shadows: vec![shadow],
                ..Effects::default()
            });
        }
        rejects(Effects {
            shadows: vec![],
            blur: Some(Blur {
                radius: -1.,
                hidden: true,
            }),
            ..Effects::default()
        });
        rejects(Effects {
            shadows: vec![Shadow::default(); 17],
            ..Effects::default()
        });
    }

    #[test]
    fn instances_follow_effects_until_modified_and_detach_keeps_the_appearance() {
        let changes: Vec<Operation> = serde_json::from_value(json!([
            {"op":"set", "id":"card", "fields":{"component":{"type":"main", "id":"button"}}},
            {"op":"instantiate", "component":"button", "parent":"sheet", "x":40, "y":1, "id":"copy"},
            {"op":"set", "id":"card", "fields":{"effects":{"blur":{"radius":8}}}}
        ])).expect("component operations");
        let mut source = document();
        Arc::make_mut(&mut source.pages[0].layers[0]).kind = Kind::Board { children: vec![] };
        let document = source.apply(&changes).expect("create copy").document;
        let projected = |doc: &Document| {
            let scene =
                crate::scene::Scene::for_document(doc, &doc.pages[0]).expect("resolve effects");
            scene.get("copy").expect("instance").layer.effects.blur
        };
        let blur = Some(Blur {
            radius: 8.,
            hidden: false,
        });
        assert_eq!(projected(&document), blur);
        let fields = Properties {
            effects: Some(Effects::default()),
            ..Properties::default()
        };
        let overridden = document
            .apply(&[Operation::set("copy".into(), fields)])
            .expect("override")
            .document;
        assert_eq!(projected(&overridden), None);
        let detached = overridden
            .apply(&[
                Operation::ResetOverrides { id: "copy".into() },
                Operation::DetachInstance { id: "copy".into() },
            ])
            .expect("reset and detach")
            .document;
        assert_eq!(projected(&detached), blur);
    }

    #[test]
    fn shadow_expands_the_rotated_paint_area_but_never_the_hit_target_or_child_clip() {
        let mut document = document();
        let layer = Arc::make_mut(&mut document.pages[0].layers[0]);
        layer.kind = Kind::Board {
            children: vec![Arc::new(Layer::new(
                "outside",
                "Invisible",
                Kind::Ellipse,
                Bounds::new(21., 3., 2., 2.),
                "#0000FF",
            ))],
        };
        layer.effects.shadows = vec![
            Shadow {
                x: 8.,
                y: 0.,
                blur: 0.,
                spread: 1.,
                ..Shadow::default()
            },
            Shadow {
                x: -40.,
                style: Style::Inner,
                ..Shadow::default()
            },
            Shadow {
                x: 40.,
                hidden: true,
                ..Shadow::default()
            },
        ];
        layer.transform.rotation = 90.;
        let scene = crate::scene::Scene::new(&document.pages[0]);
        let card = scene.get("card").expect("board");
        assert_eq!(card.paint_extent(), Bounds::new(3., -4., 14., 29.));
        assert!(
            scene
                .get("outside")
                .expect("clipped child")
                .visible_bounds
                .is_none()
        );
        assert!(scene.hit((10., 20.)).is_none());
        assert_eq!(scene.visible(Bounds::new(9., 19., 2., 2.)).len(), 1);
    }

    #[test]
    fn editing_effects_survives_reload_and_undo_restores_the_original_layer() {
        let document = document();
        let properties: Properties = serde_json::from_value(json!({
            "effects": {
                "shadows": [{"style":"inner", "x":-3, "y":1, "color":"#882211", "opacity":0.5,
                    "spread":2, "blur":3, "hidden":false}],
                "blur":{"radius":4, "hidden":true}
            }
        }))
        .expect("effect properties");
        let applied = document
            .apply(&[Operation::set("card".into(), properties)])
            .expect("apply effects");
        let saved = serde_json::to_value(&applied.document).expect("serialize effects");
        let effects = &saved["pages"][0]["layers"][0]["effects"];
        assert_eq!(effects["shadows"][0]["style"], "inner");
        assert_eq!(effects["blur"]["hidden"], true);
        let reopened: Document = serde_json::from_value(saved).expect("reopen document");
        assert_eq!(reopened, applied.document);
        assert_eq!(
            reopened
                .revert(&applied.inverse)
                .expect("undo effects")
                .document,
            document
        );
    }
}
