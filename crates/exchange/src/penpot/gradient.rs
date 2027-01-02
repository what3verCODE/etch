use super::{
    Tree,
    shape::{hex_color, number},
};
use etch_core::{
    document::{Kind, Layer},
    gradient::{Fill, Gradient, Ramp, Stop},
};
use serde_json::Value;

fn fraction(value: &Value) -> Option<f32> {
    if let Some(percent) = value.as_str().and_then(|s| s.strip_suffix('%')) {
        Some(percent.trim().parse::<f32>().ok()? / 100.)
    } else {
        number(value)
    }
}

pub(super) fn native(raw: &Value) -> Option<Gradient> {
    let stops = raw["stops"].as_array()?;
    if stops.len() > 64 {
        return None;
    }
    let stops = stops
        .iter()
        .map(|stop| {
            Some(Stop {
                color: hex_color(stop["color"].as_str()?),
                offset: number(&stop["offset"])?,
                opacity: number(&stop["opacity"]).unwrap_or(1.),
            })
        })
        .collect::<Option<_>>()?;
    let ramp = Ramp {
        start: [number(&raw["startX"])?, number(&raw["startY"])?],
        end: [number(&raw["endX"])?, number(&raw["endY"])?],
        width: number(&raw["width"]).unwrap_or(1.),
        stops,
    };
    match raw["type"].as_str()? {
        "linear" => Some(Gradient::Linear(ramp)),
        "radial" => Some(Gradient::Radial(ramp)),
        _ => None,
    }
}

fn svg(source: &Value, reference: &str) -> Option<Gradient> {
    let id = reference.strip_prefix("url(#")?.strip_suffix(')')?;
    let def = &source["svgDefs"][id];
    let attrs = &def["attrs"];
    if !attrs["gradientTransform"].is_null() || !attrs["href"].is_null() {
        return None;
    }
    let stops = def["content"]
        .as_array()?
        .iter()
        .map(|s| {
            if s["tag"] != "stop" {
                return None;
            }
            let attrs = &s["attrs"];
            Some(Stop {
                color: hex_color(attrs["stopColor"].as_str()?),
                offset: fraction(&attrs["offset"])?,
                opacity: fraction(&attrs["stopOpacity"]).unwrap_or(1.),
            })
        })
        .collect::<Option<_>>()?;
    let frame = &source["svgViewbox"];
    let point = |x: &str, y: &str, defaults: [f32; 2]| {
        let px = fraction(&attrs[x]).unwrap_or(defaults[0]);
        let py = fraction(&attrs[y]).unwrap_or(defaults[1]);
        if attrs["gradientUnits"] == "userSpaceOnUse" {
            return Some([
                (px - number(&frame["x"])?) / number(&frame["width"])?,
                (py - number(&frame["y"])?) / number(&frame["height"])?,
            ]);
        }
        Some([px, py])
    };
    match def["tag"].as_str()? {
        "linearGradient" => Some(Gradient::Linear(Ramp {
            start: point("x1", "y1", [0., 0.])?,
            end: point("x2", "y2", [1., 0.])?,
            width: 1.,
            stops,
        })),
        "radialGradient" if attrs["fx"].is_null() && attrs["fy"].is_null() => {
            let start = point("cx", "cy", [0.5, 0.5])?;
            let radius = fraction(&attrs["r"]).unwrap_or(0.5);
            let (dx, width) = if attrs["gradientUnits"] == "userSpaceOnUse" {
                let w = number(&frame["width"])?;
                (radius / w, w / number(&frame["height"])?)
            } else {
                (radius, 1.)
            };
            Some(Gradient::Radial(Ramp {
                start,
                end: [start[0] + dx, start[1]],
                width,
                stops,
            }))
        }
        _ => None,
    }
}

pub(super) fn import(source: &Value) -> Option<Gradient> {
    let fill = &source["fills"][0];
    if !fill["fillColorGradient"].is_null() {
        native(&fill["fillColorGradient"])
    } else if fill.is_null()
        && source["fillColor"].is_null()
        && let Some(value) = super::svg::value(source)
        && value.starts_with("url(")
    {
        svg(source, value)
    } else {
        Some(Gradient::None)
    }
}

/// Отдельно проверяет прозрачность всех красок, в том числе изображений.
fn additional(
    raw: &Value,
    image: Option<Box<etch_core::media::Image>>,
) -> Result<Fill, &'static str> {
    let gradient = if raw["fillColorGradient"].is_null() {
        Gradient::None
    } else {
        native(&raw["fillColorGradient"]).ok_or("неподдерживаемый градиент")?
    };
    let color = raw["fillColor"]
        .as_str()
        .map(hex_color)
        .or_else(|| Some(gradient.ramp()?.stops.first()?.color.clone()))
        .or_else(|| image.as_ref().map(|_| "#FFFFFF".to_string()))
        .ok_or("нет цвета, градиента или изображения")?;
    let opacity = match raw.get("fillOpacity") {
        None => 1.,
        Some(amount) => number(amount).ok_or("неверная прозрачность")?,
    };
    let fill = Fill {
        image,
        color,
        opacity,
        gradient,
    };
    fill.valid()
        .then_some(fill)
        .ok_or("неверный цвет, прозрачность или градиент")
}

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    pub(super) fn additional_fills(&mut self, layer: &mut Layer, source: &Value) {
        let Some(fills) = source["fills"].as_array().filter(|v| v.len() > 1) else {
            return;
        };
        if !layer.supports_additional_fills() {
            let reason = match &layer.kind {
                Kind::Text { .. } => "У текста поддерживается один цвет или градиент на фрагмент",
                _ => "У этого типа слоя не поддерживаются дополнительные заливки",
            };
            self.issue(&layer.id, reason);
            return;
        }
        if matches!(layer.kind, Kind::Group { .. }) && !layer.combination.is_boolean() {
            self.issue(
                &layer.id,
                "Заливки группы сохранены, но не рисуются поверх её содержимого",
            );
        }
        let limit = Fill::MAX_ADDITIONAL + 1;
        if fills.len() > limit {
            self.issue(
                &layer.id,
                &format!("Переносятся только первые {limit} заливок"),
            );
        }
        for (index, raw) in fills.iter().take(limit).enumerate().skip(1) {
            let photo = &raw["fillImage"];
            let result = if photo.is_null() {
                Ok(None)
            } else {
                self.photo_paint(&layer.id, source, photo).map(Some)
            };
            match result.and_then(|image| additional(raw, image).map_err(str::to_owned)) {
                Ok(fill) => {
                    self.report.gradients += usize::from(!fill.gradient.is_none());
                    layer.additional_fills.push(fill);
                }
                Err(reason) => self.issue(
                    &layer.id,
                    &format!("Заливка №{} пропущена — {reason}", index + 1),
                ),
            }
        }
    }
}
