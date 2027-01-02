//! Editable gradients expressed in fractions of a layer's local box.
use crate::document::{Bounds, Kind, Layer, rgb};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FillHit {
    #[default]
    Visible,
    Transparent,
}

impl FillHit {
    #[must_use]
    pub const fn is_visible(&self) -> bool {
        matches!(self, Self::Visible)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Gradient {
    #[default]
    None,
    Linear(Ramp),
    Radial(Ramp),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Ramp {
    pub start: [f32; 2],
    pub end: [f32; 2],
    #[serde(default = "unit")]
    pub width: f32,
    pub stops: Vec<Stop>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Stop {
    pub offset: f32,
    pub color: String,
    #[serde(default = "unit")]
    pub opacity: f32,
}

const fn unit() -> f32 {
    1.
}

/// One paint below the primary fill. A solid color is also the fallback
/// exposed when a gradient is removed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Fill {
    pub color: String,
    #[serde(default = "unit")]
    pub opacity: f32,
    #[serde(default, skip_serializing_if = "Gradient::is_none")]
    pub gradient: Gradient,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<Box<crate::media::Image>>,
}

impl Fill {
    pub const MAX_ADDITIONAL: usize = 15;

    #[must_use]
    pub fn valid(&self) -> bool {
        rgb(&self.color).is_some()
            && (0.0..=1.).contains(&self.opacity)
            && self.gradient.valid()
            && (self.image.is_none() || self.gradient.is_none())
    }
}

impl Layer {
    /// Текст принимает градиент на слое или фрагменте независимо от стека заливок фигур.
    #[must_use]
    pub const fn supports_gradient(&self) -> bool {
        self.kind.supports_gradient()
    }

    #[must_use]
    pub const fn supports_additional_fills(&self) -> bool {
        self.kind.supports_paints()
    }

    #[must_use]
    pub fn primary_fill(&self) -> Fill {
        Fill {
            color: self.fill.clone(),
            opacity: self.fill_opacity,
            gradient: self.gradient.clone(),
            image: self.primary_image().map(crate::media::Image::copy_of),
        }
    }

    #[must_use]
    pub fn hits_fill(&self) -> bool {
        self.fill_hit == FillHit::Transparent || self.has_fill()
    }

    #[must_use]
    pub fn has_fill(&self) -> bool {
        self.fills().any(|(_, opacity, _)| opacity > 0.)
    }

    /// Color, opacity and gradient for each paint, from front to back.
    pub fn fills(&self) -> impl DoubleEndedIterator<Item = (&str, f32, &Gradient)> {
        std::iter::once((self.fill.as_str(), self.fill_opacity, &self.gradient)).chain(
            self.additional_fills
                .iter()
                .map(|fill| (fill.color.as_str(), fill.opacity, &fill.gradient)),
        )
    }

    pub(crate) fn validate_fills(&self) -> Result<(), String> {
        if self.fill_image.is_some()
            && (!self.supports_additional_fills()
                || matches!(self.kind, Kind::Rectangle | Kind::Image { .. }))
        {
            return Err(format!("invalid image fill on {}", self.id));
        }
        if !self.gradient.valid_for(&self.kind)
            || (!self.gradient.is_none() && self.primary_image().is_some())
        {
            return Err(format!("invalid gradient on {}", self.id));
        }
        if !self.additional_fills.is_empty()
            && (!self.supports_additional_fills()
                || self.additional_fills.len() > Fill::MAX_ADDITIONAL
                || !self.additional_fills.iter().all(Fill::valid))
        {
            return Err(format!("invalid additional fills on {}", self.id));
        }
        Ok(())
    }
}

impl Kind {
    const fn supports_gradient(&self) -> bool {
        self.supports_paints() || matches!(self, Self::Text { .. })
    }

    const fn supports_paints(&self) -> bool {
        matches!(
            self,
            Self::Rectangle
                | Self::Image { .. }
                | Self::Ellipse
                | Self::Board { .. }
                | Self::Path { .. }
                | Self::Group { .. }
        )
    }
}

impl Gradient {
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    #[must_use]
    pub const fn ramp(&self) -> Option<&Ramp> {
        match self {
            Self::Linear(ramp) | Self::Radial(ramp) => Some(ramp),
            Self::None => None,
        }
    }

    /// Проверяет геометрию градиента и точки цвета независимо от назначения краски.
    #[must_use]
    pub fn valid(&self) -> bool {
        self.ramp().is_none_or(Ramp::valid)
    }

    #[must_use]
    pub fn valid_for(&self, kind: &Kind) -> bool {
        self.is_none() || (kind.supports_gradient() && self.valid())
    }

    /// The horizontal coordinate is the linear color position. For a radial
    /// gradient the distance from the origin determines the color.
    #[must_use]
    pub fn uv(&self, point: [f32; 2]) -> [f32; 2] {
        let Some(ramp) = self.ramp() else {
            return point;
        };
        let [dx, dy] = ramp.direction();
        let x = point[0] - ramp.start[0];
        let y = point[1] - ramp.start[1];
        let length_sq = dx.mul_add(dx, dy * dy);
        let u = x.mul_add(dx, y * dy) / length_sq;
        if matches!(self, Self::Linear(_)) {
            return [u, 0.5];
        }
        let v = y.mul_add(dx, -x * dy) / (length_sq * ramp.width);
        [f32::midpoint(u, 1.), f32::midpoint(v, 1.)]
    }
}

impl Ramp {
    fn direction(&self) -> [f32; 2] {
        [self.end[0] - self.start[0], self.end[1] - self.start[1]]
    }

    fn valid(&self) -> bool {
        let [dx, dy] = self.direction();
        self.start
            .iter()
            .chain(&self.end)
            .all(|n| n.abs() <= 10_000.)
            && dx.hypot(dy) >= 0.00001
            && (0.0001..=10_000.).contains(&self.width)
            && (2..=64).contains(&self.stops.len())
            && self.stops.iter().all(|s| {
                (0.0..=1.).contains(&s.offset)
                    && (0.0..=1.).contains(&s.opacity)
                    && rgb(&s.color).is_some()
            })
            && self.stops.windows(2).all(|s| s[0].offset <= s[1].offset)
    }

    /// Affine map from a unit gradient to SVG user coordinates.
    #[must_use]
    pub fn matrix(&self, frame: Bounds) -> [f32; 6] {
        let [dx, dy] = self.direction();
        [
            frame.width * dx,
            frame.height * dy,
            -frame.width * dy * self.width,
            frame.height * dx * self.width,
            self.start[0].mul_add(frame.width, frame.x),
            self.start[1].mul_add(frame.height, frame.y),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lower_fills_survive_replay_and_clear_together_without_touching_the_primary() {
        use crate::{document::Document, edit::Operation};
        use serde_json::json;
        let doc = Document::starter();
        let change = |id: &str, paints: serde_json::Value| {
            serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set","id":id,"fields":{"additional_fills":paints}}
            ]))
            .expect("set")
        };
        let extra = json!([{"color":"#12AB34","opacity":0.5},{"color":"#ABCDEF","gradient":{
        "type":"linear","start":[0,0],"end":[1,0],"stops":[
            {"offset":0,"color":"#660033"},{"offset":1,"color":"#DDDA00"}
        ]}}]);
        let edit = doc.apply(&change("a", extra)).expect("layered");
        let painted = edit.document.layer("a").expect("rectangle");
        assert_eq!(painted.fill, doc.layer("a").expect("before").fill);
        let wire = serde_json::to_value(painted).expect("snapshot");
        assert_eq!(wire["additional_fills"][0]["color"], "#12AB34");
        assert_eq!(wire["additional_fills"][1]["opacity"], 1.);
        assert_eq!(
            wire["additional_fills"][1]["gradient"]["stops"][1]["color"],
            "#DDDA00"
        );
        assert_eq!(doc.replay(&edit.inverse).expect("replay"), edit.document);
        assert_eq!(
            edit.document.revert(&edit.inverse).expect("undo").document,
            doc
        );
        assert_eq!(
            edit.document
                .apply(&change("a", json!([])))
                .expect("clear")
                .document,
            doc
        );
        for bad in [
            json!([{"color":"#123"}]),
            json!([{"color":"#123456","opacity":1.02}]),
            json!([{"color":"#123456","gradient":{"type":"radial","start":[0,0],"end":[0,0],"stops":[]}}]),
            json!(vec![json!({"color":"#123456"}); 16]),
        ] {
            assert!(doc.apply(&change("a", bad)).is_err());
        }
        let max = json!(vec![json!({"color":"#123456"}); 15]);
        assert!(doc.apply(&change("price1", max.clone())).is_err());
        assert!(doc.apply(&change("a", max)).is_ok());
    }

    #[test]
    fn distinguishes_radial_axes_and_rejects_degenerate_or_unordered_stops() {
        let mut ramp = Ramp {
            start: [0.5, 0.5],
            end: [0.5, 1.],
            width: 0.5,
            stops: vec![
                Stop {
                    offset: 0.,
                    color: "#001122".into(),
                    opacity: 1.,
                },
                Stop {
                    offset: 1.,
                    color: "#FFEEDD".into(),
                    opacity: 0.,
                },
            ],
        };
        let paint = Gradient::Radial(ramp.clone());
        assert_eq!(paint.uv([0.5, 0.5]), [0.5, 0.5]);
        assert_eq!(paint.uv([0.5, 1.]), [1., 0.5]);
        assert_eq!(paint.uv([0.25, 0.5]), [0.5, 1.]);
        assert!(paint.valid_for(&Kind::Ellipse));
        ramp.stops.reverse();
        assert!(!ramp.valid());
        ramp.stops.reverse();
        ramp.end = ramp.start;
        assert!(!ramp.valid());
    }
}
