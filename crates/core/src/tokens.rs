//! Typed design tokens. Raw layers keep their local values for undo and round trips.
mod change;
use crate::{
    document::{Kind, Layer, rgb},
    edit::Properties,
};
pub use change::Change;
use num_traits::ToPrimitive as _;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub const MAX_SETS: usize = 512;
pub const MAX_TOKENS: usize = 50_000;
pub const MAX_THEMES: usize = 128;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Library {
    pub sets: Vec<TokenSet>,
    pub themes: Vec<Theme>,
    pub active: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TokenSet {
    pub name: String,
    pub tokens: BTreeMap<String, Token>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    pub name: String,
    pub sets: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum Term<T> {
    Ref { target: String },
    Literal(T),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Token {
    Color {
        value: String,
    },
    Number {
        value: f32,
    },
    Family {
        value: String,
    },
    Ref {
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        factor: Option<f32>,
    },
    Typography {
        family: Term<String>,
        size: Term<f32>,
        weight: Term<f32>,
        line_height: Term<f32>,
        tracking: Term<f32>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Value {
    Color {
        value: String,
    },
    Number {
        value: f32,
    },
    Family {
        value: String,
    },
    Typography {
        family: String,
        size: f32,
        weight: u16,
        line_height: f32,
        tracking: f32,
    },
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Slot {
    Fill,
    StrokeColor,
    StrokeWidth,
    Width,
    Height,
    Radius,
    RadiusTopLeft,
    RadiusTopRight,
    RadiusBottomRight,
    RadiusBottomLeft,
    Opacity,
    Typography,
    FontSize,
    FontWeight,
    FontFamily,
    LineHeight,
    Tracking,
    PaddingTop,
    PaddingRight,
    PaddingBottom,
    PaddingLeft,
    ColumnGap,
    RowGap,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum Binding {
    Token(String),
    /// Penpot retains the current paint on some instances even when the token changed.
    SavedPaint {
        token: String,
        when_color: String,
    },
    SavedFamily {
        token: String,
        when_family: String,
    },
}

impl Binding {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Token(name)
            | Self::SavedPaint { token: name, .. }
            | Self::SavedFamily { token: name, .. } => name,
        }
    }
}

pub type Bindings = BTreeMap<Slot, Binding>;

#[derive(Default, Debug, Serialize)]
pub struct Resolved(pub BTreeMap<String, Value>);

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

impl Library {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.sets.is_empty() && self.themes.is_empty() && self.active.is_empty()
    }

    /// # Errors
    /// Reports duplicate sets, invalid themes, alias cycles and incompatible values.
    pub fn resolve(&self) -> Result<Resolved, String> {
        self.resolve_with(|_, _| Ok(()))
    }

    fn resolve_with(
        &self,
        mut inspect: impl FnMut(&Theme, &Resolved) -> Result<(), String>,
    ) -> Result<Resolved, String> {
        if self.is_empty() {
            return Ok(Resolved::default());
        }
        let mut sets = BTreeMap::new();
        let mut count = 0;
        for set in &self.sets {
            if !valid_name(&set.name) || sets.insert(&set.name, &set.tokens).is_some() {
                return Err(format!("invalid or duplicate token set {}", set.name));
            }
            if set.tokens.keys().any(|key| !valid_name(key)) {
                return Err("invalid token name".into());
            }
            count += set.tokens.len();
        }
        if count > MAX_TOKENS || sets.len() > MAX_SETS || self.themes.len() > MAX_THEMES {
            return Err("token library exceeds document limits".into());
        }
        let mut names = BTreeSet::new();
        let mut current = None;
        for theme in &self.themes {
            if !valid_name(&theme.name) || !names.insert(&theme.name) {
                return Err(format!("invalid or duplicate theme {}", theme.name));
            }
            let values = theme.resolve(&sets)?;
            inspect(theme, &values)?;
            if theme.name == self.active {
                current = Some(values);
            }
        }
        current.ok_or_else(|| format!("unknown theme {}", self.active))
    }
}

impl Theme {
    fn resolve(
        &self,
        sets: &BTreeMap<&String, &BTreeMap<String, Token>>,
    ) -> Result<Resolved, String> {
        let mut used = BTreeSet::new();
        let mut entries = BTreeMap::new();
        for name in &self.sets {
            if !used.insert(name) {
                return Err(format!("duplicate token set {name} in theme"));
            }
            let set = sets
                .get(name)
                .ok_or_else(|| format!("unknown token set {name}"))?;
            entries.extend(set.iter().map(|(k, t)| (k.as_str(), t)));
        }
        let mut values = Resolved::default();
        for name in entries.keys() {
            values.evaluate(name, &entries, 0)?;
        }
        Ok(values)
    }
}

fn weight(value: f32) -> Result<u16, String> {
    if value.fract() == 0.
        && (1.0..=1000.).contains(&value)
        && let Some(n) = value.to_u16()
    {
        return Ok(n);
    }
    Err("expected font weight 1..1000".into())
}

type Entries<'a> = BTreeMap<&'a str, &'a Token>;

impl Resolved {
    fn number(
        &mut self,
        term: &Term<f32>,
        entries: &Entries<'_>,
        depth: u8,
    ) -> Result<f32, String> {
        match term {
            Term::Literal(number) => Ok(*number),
            Term::Ref { target } => match self.evaluate(target, entries, depth)? {
                Value::Number { value } => Ok(value),
                _ => Err(format!("expected numeric token {target}")),
            },
        }
    }

    fn evaluate(&mut self, name: &str, entries: &Entries<'_>, depth: u8) -> Result<Value, String> {
        if let Some(value) = self.0.get(name) {
            return Ok(value.clone());
        }
        if depth >= 32 {
            return Err(format!("cycle or too many aliases at {name}"));
        }
        let next = depth + 1;
        let token = entries
            .get(name)
            .ok_or_else(|| format!("unknown token {name}"))?;
        let result = match token {
            Token::Color { value } if rgb(value).is_some() => Value::Color {
                value: value.clone(),
            },
            Token::Number { value } if value.is_finite() => Value::Number { value: *value },
            Token::Family { value } if valid_name(value) => Value::Family {
                value: value.clone(),
            },
            Token::Ref { target, factor } => {
                let mut value = self.evaluate(target, entries, next)?;
                if let Some(factor) = factor {
                    let Value::Number { value: number } = &mut value else {
                        return Err(format!("cannot multiply {target}"));
                    };
                    *number *= factor;
                    if !number.is_finite() {
                        return Err(format!("invalid product at {name}"));
                    }
                }
                value
            }
            Token::Typography {
                family,
                size,
                weight: font_weight,
                line_height,
                tracking,
            } => {
                let family = match family {
                    Term::Literal(family) => family.clone(),
                    Term::Ref { target } => match self.evaluate(target, entries, next)? {
                        Value::Family { value } => value,
                        _ => return Err(format!("expected font family {target}")),
                    },
                };
                let size = self.number(size, entries, next)?;
                let weight = weight(self.number(font_weight, entries, next)?)?;
                let line_height = self.number(line_height, entries, next)?;
                let tracking = self.number(tracking, entries, next)?;
                if !valid_name(&family)
                    || !(1.0..=1024.).contains(&size)
                    || !(0.1..=100.).contains(&line_height)
                    || !(-1024.0..=1024.).contains(&tracking)
                {
                    return Err(format!("invalid typography {name}"));
                }
                Value::Typography {
                    family,
                    size,
                    weight,
                    line_height,
                    tracking,
                }
            }
            _ => return Err(format!("invalid token {name}")),
        };
        self.0.insert(name.into(), result.clone());
        Ok(result)
    }

    /// # Errors
    /// A binding must exist and match both the property and its permitted range.
    pub fn apply(&self, layer: &Arc<Layer>) -> Result<Arc<Layer>, String> {
        if layer.bindings.is_empty() {
            return Ok(Arc::clone(layer));
        }
        let mut styled = layer.as_ref().clone();
        for (&slot, binding) in &layer.bindings {
            self.bind(&mut styled, slot, binding)?;
        }
        Ok(Arc::new(styled))
    }

    /// # Errors
    /// Returns the offending token and shape for a broken link.
    pub fn bind(&self, layer: &mut Layer, slot: Slot, binding: &Binding) -> Result<(), String> {
        let name = binding.name();
        let value = self
            .0
            .get(name)
            .ok_or_else(|| format!("missing token {name} on {}", layer.id))?;
        if let Binding::SavedPaint { when_color, .. } = binding {
            if !matches!(slot, Slot::Fill | Slot::StrokeColor) || rgb(when_color).is_none() {
                return Err("invalid saved paint".into());
            }
            if let Value::Color { value } = value
                && value.eq_ignore_ascii_case(when_color)
            {
                return Ok(());
            }
        }
        if let Binding::SavedFamily { when_family, .. } = binding {
            if slot != Slot::FontFamily
                || !matches!(layer.kind, Kind::Text { .. })
                || !valid_name(when_family)
            {
                return Err("invalid saved font family".into());
            }
            if let Value::Family { value } = value
                && value == when_family
            {
                return Ok(());
            }
        }
        match (slot, value) {
            (Slot::Fill, Value::Color { value }) => {
                layer.gradient = crate::gradient::Gradient::None;
                layer.fill.clone_from(value);
            }
            (Slot::StrokeColor, Value::Color { value }) => layer.stroke.color.clone_from(value),
            (Slot::StrokeWidth, Value::Number { value }) if (0.0..=100_000.).contains(value) => {
                layer.stroke.width = *value;
            }
            (Slot::Radius, Value::Number { value }) if (0.0..=1_000_000.).contains(value) => {
                layer.radius = *value;
                layer.radii = None;
            }
            (Slot::Width, Value::Number { value }) if (0.01..=1_000_000.).contains(value) => {
                layer.bounds.width = *value;
            }
            (Slot::Height, Value::Number { value }) if (0.01..=1_000_000.).contains(value) => {
                layer.bounds.height = *value;
            }
            (Slot::Opacity, Value::Number { value }) if (0.0..=1.).contains(value) => {
                layer.opacity = *value;
            }
            _ if bind_corner(layer, slot, value)
                || bind_layout(&mut layer.layout, slot, value)
                || bind_type(&mut layer.kind, slot, value)? => {}
            _ => {
                return Err(format!(
                    "token {name} is incompatible with {slot:?} on {}",
                    layer.id
                ));
            }
        }
        Ok(())
    }
}

impl Slot {
    pub const CORNERS: [Self; 4] = [
        Self::RadiusTopLeft,
        Self::RadiusTopRight,
        Self::RadiusBottomRight,
        Self::RadiusBottomLeft,
    ];

    #[must_use]
    pub const fn corner_index(self) -> Option<usize> {
        match self {
            Self::RadiusTopLeft => Some(0),
            Self::RadiusTopRight => Some(1),
            Self::RadiusBottomRight => Some(2),
            Self::RadiusBottomLeft => Some(3),
            _ => None,
        }
    }

    pub const fn spacing(self, settings: &mut crate::layout::Arrangement) -> Option<&mut f32> {
        Some(match self {
            Self::PaddingTop => &mut settings.padding.top,
            Self::PaddingRight => &mut settings.padding.right,
            Self::PaddingBottom => &mut settings.padding.bottom,
            Self::PaddingLeft => &mut settings.padding.left,
            Self::ColumnGap => &mut settings.gap.column,
            Self::RowGap => &mut settings.gap.row,
            _ => return None,
        })
    }

    fn spacing_changed(self, layer: &Layer, next: &crate::layout::Layout) -> bool {
        let Some(mut before) = layer.layout.settings().copied() else {
            return false;
        };
        let Some(old) = self.spacing(&mut before) else {
            return false;
        };
        let Some(mut after) = next.settings().copied() else {
            return true;
        };
        self.spacing(&mut after)
            .is_none_or(|value| value.to_bits() != old.to_bits())
    }
}

fn bind_corner(layer: &mut Layer, slot: Slot, value: &Value) -> bool {
    if let Some(index) = slot.corner_index()
        && let Value::Number { value } = value
        && (0.0..=1_000_000.).contains(value)
        && layer.supports_corners()
    {
        let mut radii = layer.corner_values();
        radii[index] = *value;
        layer.radii = Some(radii);
        layer.radius = radii[0];
        return true;
    }
    false
}

fn bind_layout(layout: &mut crate::layout::Layout, slot: Slot, value: &Value) -> bool {
    if let Value::Number { value } = value
        && (0.0..=100_000.).contains(value)
        && let Some(field) = layout
            .settings_mut()
            .and_then(|settings| slot.spacing(settings))
    {
        *field = *value;
        return true;
    }
    false
}

fn bind_type(kind: &mut Kind, slot: Slot, value: &Value) -> Result<bool, String> {
    let Kind::Text {
        size,
        family,
        weight: font_weight,
        line_height,
        tracking,
        ..
    } = kind
    else {
        return Ok(false);
    };
    match (slot, value) {
        (
            Slot::Typography,
            Value::Typography {
                family: face,
                size: points,
                weight: strength,
                line_height: height,
                tracking: spacing,
            },
        ) => {
            family.clone_from(face);
            *size = *points;
            *font_weight = *strength;
            *line_height = *height;
            *tracking = *spacing;
        }
        (Slot::FontFamily, Value::Family { value }) => family.clone_from(value),
        (Slot::FontWeight, Value::Number { value }) => *font_weight = weight(*value)?,
        (Slot::FontSize, Value::Number { value }) if (1.0..=1024.).contains(value) => {
            *size = *value;
        }
        (Slot::LineHeight, Value::Number { value }) if (0.1..=100.).contains(value) => {
            *line_height = *value;
        }
        (Slot::Tracking, Value::Number { value }) if (-1024.0..=1024.).contains(value) => {
            *tracking = *value;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

impl Properties {
    pub(crate) fn detach_edited_tokens(&mut self, layer: &Layer) {
        if self.bindings.is_some() || self.component.is_some() || layer.bindings.is_empty() {
            return;
        }
        let mut next = layer.bindings.clone();
        next.retain(|slot, _| !match slot {
            Slot::Fill => self.fill.is_some() || self.gradient.is_some(),
            Slot::StrokeColor => self
                .stroke
                .as_ref()
                .is_some_and(|s| s.color != layer.stroke.color),
            Slot::StrokeWidth => self
                .stroke
                .as_ref()
                .is_some_and(|s| s.width.to_bits() != layer.stroke.width.to_bits()),
            Slot::Width => self.width.is_some(),
            Slot::Height => self.height.is_some(),
            Slot::Radius
            | Slot::RadiusTopLeft
            | Slot::RadiusTopRight
            | Slot::RadiusBottomRight
            | Slot::RadiusBottomLeft => self.radius.is_some(),
            Slot::Opacity => self.opacity.is_some(),
            Slot::Typography => {
                self.size.is_some()
                    || self.weight.is_some()
                    || self.family.is_some()
                    || self.line_height.is_some()
                    || self.tracking.is_some()
            }
            Slot::FontSize => self.size.is_some(),
            Slot::FontWeight => self.weight.is_some(),
            Slot::FontFamily => self.family.is_some(),
            Slot::LineHeight => self.line_height.is_some(),
            Slot::Tracking => self.tracking.is_some(),
            _ => self
                .layout
                .as_ref()
                .is_some_and(|layout| slot.spacing_changed(layer, layout)),
        });
        if next.len() != layer.bindings.len() {
            self.bindings = Some(next);
        }
    }
}
