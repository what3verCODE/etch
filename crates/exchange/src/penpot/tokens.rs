//! Penpot v3 stores tokens as nested DTCG groups plus set order and theme metadata.
mod compose;
mod linked;
pub(super) use linked::Links;

use super::{Report, Tree, shape::hex_color};
use etch_core::{
    document::Layer,
    tokens::{Binding, Library, Slot, Term, Theme, Token, TokenSet, Value as ResolvedValue},
};
use serde::Deserialize as _;
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn library(source: &Value, report: &mut Report) -> Result<Library, String> {
    let metadata = &source["$metadata"];
    let mut order = names(&metadata["tokenSetOrder"])?;
    for key in source.as_object().ok_or("invalid token library")?.keys() {
        if !key.starts_with('$') && !order.contains(key) {
            order.push(key.clone());
        }
    }
    let mut sets = Vec::new();
    for name in &order {
        let mut tokens = BTreeMap::new();
        flatten(&source[name], "", None, &mut tokens, report)?;
        sets.push(TokenSet {
            name: name.clone(),
            tokens,
        });
    }
    if sets.is_empty() {
        return Ok(Library::default());
    }
    let mut themes = Vec::new();
    let mut membership = Vec::new();
    let mut active = String::new();
    let enabled = names(&metadata["activeThemes"])?;
    let selected = names(&metadata["activeSets"])?;
    for raw in source["$themes"].as_array().into_iter().flatten() {
        let group = raw["group"].as_str().unwrap_or_default();
        let short = raw["name"].as_str().ok_or("unnamed theme")?;
        let path = format!("{group}/{short}");
        let name = if group.is_empty() {
            short.to_owned()
        } else {
            path.clone()
        };
        let enabled_sets = raw["selectedTokenSets"]
            .as_object()
            .ok_or("missing theme sets")?;
        let mut used = Vec::new();
        for set in &order {
            if enabled_sets
                .get(set)
                .is_some_and(|status| status == "enabled" || status == "source")
            {
                used.push(set.clone());
            }
        }
        for (set, status) in enabled_sets {
            if !order.contains(set) && status != "disabled" {
                return Err(format!("missing set {set} in {name}"));
            }
        }
        let current = enabled.contains(&path)
            || enabled.contains(&name)
            || (enabled.is_empty()
                && used.len() == selected.len()
                && used.iter().all(|s| selected.contains(s)));
        membership.push((group, current));
        if current {
            active.clone_from(&name);
        }
        themes.push(Theme { name, sets: used });
    }
    if !report.libraries.is_empty() && enabled.len() > 1 && !themes.is_empty() {
        (themes, active) = compose::groups(themes, membership, &order, report)?;
    } else if themes.is_empty() || enabled.len() > 1 || (active.is_empty() && !selected.is_empty())
    {
        if enabled.len() > 1 {
            report.warn(None, None, "Сочетание тем сохранено отдельной темой");
        }
        active = "Активные наборы".into();
        let sets = order
            .into_iter()
            .filter(|s| selected.is_empty() || selected.contains(s))
            .collect();
        themes.push(Theme {
            name: active.clone(),
            sets,
        });
    }
    if active.is_empty() {
        active.clone_from(&themes[0].name);
        report.warn(
            None,
            None,
            "Активная тема неизвестна, использована первая тема",
        );
    }
    let library = Library {
        sets,
        themes,
        active,
    };
    library.resolve()?;
    Ok(library)
}

fn names(input: &Value) -> Result<Vec<String>, String> {
    if input.is_null() {
        return Ok(Vec::new());
    }
    Vec::<String>::deserialize(input).map_err(|e| e.to_string())
}

fn flatten(
    group: &Value,
    prefix: &str,
    inherited: Option<&str>,
    out: &mut BTreeMap<String, Token>,
    report: &mut Report,
) -> Result<(), String> {
    let kind = group["$type"].as_str().or(inherited);
    if prefix.len() > 256 {
        return Err("token name is too long".into());
    }
    for (key, value) in group.as_object().ok_or("invalid token group")? {
        if key.starts_with('$') {
            continue;
        }
        let name = format!("{prefix}{key}");
        if let Some(data) = value.get("$value") {
            let parsed = value["$type"]
                .as_str()
                .or(kind)
                .and_then(|kind| token(kind, data));
            if let Some(token) = parsed {
                if out.insert(name.clone(), token).is_some() {
                    return Err(format!("duplicate token {name}"));
                }
            } else {
                report.warn(None, None, &format!("Токен {name} не поддерживается"));
            }
        } else {
            flatten(value, &format!("{name}."), kind, out, report)?;
        }
    }
    Ok(())
}

fn decimal(input: &Value) -> Option<f32> {
    input.as_str().map_or_else(
        || f32::deserialize(input).ok(),
        |source| {
            let text = source.trim();
            text.strip_suffix("px").unwrap_or(text).trim().parse().ok()
        },
    )
}

fn reference(input: &Value) -> Option<&str> {
    let name = input
        .as_str()?
        .trim()
        .strip_prefix('{')?
        .strip_suffix('}')?
        .trim();
    (!name.is_empty() && !name.contains(['{', '}'])).then_some(name)
}

fn term(input: &Value) -> Option<Term<f32>> {
    reference(input).map_or_else(
        || decimal(input).map(Term::Literal),
        |target| {
            Some(Term::Ref {
                target: target.into(),
            })
        },
    )
}

fn family(input: &Value) -> Option<&Value> {
    if let Some(values) = input.as_array() {
        if values.len() != 1 {
            return None;
        }
        values.first()
    } else {
        Some(input)
    }
}

fn typography(data: &Value) -> Option<Token> {
    if ["textCase", "textDecoration"]
        .iter()
        .any(|key| !data[*key].is_null() && data[*key] != "none")
    {
        return None;
    }
    let font = family(&data["fontFamilies"])?;
    let family = if let Some(target) = reference(font) {
        Term::Ref {
            target: target.into(),
        }
    } else {
        Term::Literal(font.as_str()?.into())
    };
    Some(Token::Typography {
        family,
        size: term(&data["fontSizes"])?,
        weight: term(&data["fontWeights"])?,
        line_height: term(&data["lineHeights"])?,
        tracking: if data["letterSpacing"].is_null() {
            Term::Literal(0.)
        } else {
            term(&data["letterSpacing"])?
        },
    })
}

fn token(kind: &str, input: &Value) -> Option<Token> {
    let input = if kind == "fontFamilies" {
        family(input)?
    } else {
        input
    };
    if let Some(target) = reference(input) {
        return Some(Token::Ref {
            target: target.into(),
            factor: None,
        });
    }
    if let Some((source, scale)) = input.as_str().and_then(|s| s.split_once('*')) {
        let target = source.trim().strip_prefix('{')?.strip_suffix('}')?.trim();
        return Some(Token::Ref {
            target: target.into(),
            factor: Some(scale.trim().parse().ok()?),
        });
    }
    match kind {
        "color" => Some(Token::Color {
            value: hex_color(input.as_str()?),
        }),
        "fontFamilies" => Some(Token::Family {
            value: input.as_str()?.into(),
        }),
        "typography" => typography(input),
        "number" | "dimension" | "sizing" | "spacing" | "borderRadius" | "borderWidth"
        | "fontWeights" | "fontSizes" | "letterSpacing" | "lineHeights" | "opacity" => {
            Some(Token::Number {
                value: decimal(input)?,
            })
        }
        _ => None,
    }
}

fn slot(key: &str) -> Option<Slot> {
    Some(match key {
        "fill" => Slot::Fill,
        "strokeColor" => Slot::StrokeColor,
        "strokeWidth" => Slot::StrokeWidth,
        "width" => Slot::Width,
        "height" => Slot::Height,
        "radius" => Slot::Radius,
        "r1" => Slot::RadiusTopLeft,
        "r2" => Slot::RadiusTopRight,
        "r3" => Slot::RadiusBottomRight,
        "r4" => Slot::RadiusBottomLeft,
        "opacity" => Slot::Opacity,
        "fontSize" => Slot::FontSize,
        "fontWeight" => Slot::FontWeight,
        "fontFamily" => Slot::FontFamily,
        "lineHeight" => Slot::LineHeight,
        "letterSpacing" => Slot::Tracking,
        "typography" => Slot::Typography,
        "p1" => Slot::PaddingTop,
        "p2" => Slot::PaddingRight,
        "p3" => Slot::PaddingBottom,
        "p4" => Slot::PaddingLeft,
        "columnGap" => Slot::ColumnGap,
        "rowGap" => Slot::RowGap,
        _ => return None,
    })
}

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    pub(super) fn bind_tokens(&mut self, layer: &mut Layer, data: &Value) {
        let Some(map) = data.as_object() else {
            if !data.is_null() {
                self.issue(&layer.id, "У слоя неверный формат привязок токенов");
            }
            return;
        };
        let mut projected = self.report.libraries.is_empty().then(|| layer.clone());
        let uniform =
            data["r1"].is_string() && ["r2", "r3", "r4"].iter().all(|key| data[key] == data["r1"]);
        for (key, raw) in map {
            if uniform && matches!(key.as_str(), "r2" | "r3" | "r4") {
                continue;
            }
            let key = if uniform && key == "r1" {
                "radius"
            } else {
                key.as_str()
            };
            let (Some(slot), Some(name)) = (slot(key), raw.as_str()) else {
                self.issue(
                    &layer.id,
                    &format!("Не поддерживается привязка токена {key}"),
                );
                continue;
            };
            let Some(projected) = &mut projected else {
                // In linked files the owning layer may be on a later page.
                layer.bindings.insert(slot, Binding::Token(name.into()));
                continue;
            };
            match binding(self.tokens, layer, projected, slot, name, self.report) {
                Ok(bound) => {
                    layer.bindings.insert(slot, bound);
                }
                Err(reason) => self.issue(&layer.id, &format!("Привязка не перенесена. {reason}")),
            }
        }
        if projected.is_some() && !layer.bindings.is_empty() {
            self.report.bound_layers += 1;
        }
    }
}

fn binding(
    tokens: &etch_core::tokens::Resolved,
    layer: &Layer,
    projected: &mut Layer,
    slot: Slot,
    name: &str,
    report: &mut Report,
) -> Result<Binding, String> {
    let mut binding = Binding::Token(name.into());
    tokens.bind(projected, slot, &binding)?;
    let saved = match slot {
        Slot::Fill => Some(&layer.fill),
        Slot::StrokeColor => Some(&layer.stroke.color),
        _ => None,
    };
    if let Some(paint) = saved
        && let Some(ResolvedValue::Color { value }) = tokens.0.get(name)
        && !value.eq_ignore_ascii_case(paint)
    {
        binding = Binding::SavedPaint {
            token: name.into(),
            when_color: value.clone(),
        };
        report.saved_paints += 1;
    }
    if slot == Slot::FontFamily
        && let etch_core::document::Kind::Text { family, .. } = &layer.kind
        && !family.is_empty()
        && let Some(ResolvedValue::Family { value }) = tokens.0.get(name)
        && value != family
    {
        binding = Binding::SavedFamily {
            token: name.into(),
            when_family: value.clone(),
        };
        report.saved_families += 1;
    }
    Ok(binding)
}
