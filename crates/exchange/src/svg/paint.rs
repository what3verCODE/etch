use super::{
    Element, Import,
    geometry::{Space, length, scalar},
    style::Style,
};
use etch_core::document::Stroke;
use etch_core::document::{Kind, Layer, Pattern};
use svgtypes::{Color, Paint, PaintFallback};

pub(super) fn rgb(value: Color) -> String {
    format!("#{:02X}{:02X}{:02X}", value.red, value.green, value.blue)
}

pub(super) fn opacity(raw: Option<&str>) -> Result<f32, String> {
    let Some(value) = raw else { return Ok(1.) };
    let (n, scale) = value
        .strip_suffix('%')
        .map_or((value, 1.), |percent| (percent, 0.01));
    let amount = n
        .parse::<f32>()
        .map_err(|_| "Недопустимая прозрачность SVG")?;
    if amount.is_finite() {
        Ok((amount * scale).clamp(0., 1.))
    } else {
        Err("Недопустимая прозрачность SVG".into())
    }
}

pub(super) fn solid(style: &Style<'_>, value: &str) -> Result<Option<Color>, String> {
    match Paint::from_str(value) {
        Ok(Paint::None) => Ok(None),
        Ok(Paint::Color(color)) => Ok(Some(color)),
        Ok(Paint::CurrentColor) => style
            .get("color")
            .unwrap_or("black")
            .parse()
            .map(Some)
            .map_err(|_| "Неизвестный текущий цвет SVG".into()),
        _ => Err("Неизвестная краска SVG".into()),
    }
}

impl Import<'_> {
    fn fill(
        &mut self,
        node: Element<'_>,
        style: &Style<'_>,
        space: Space,
        layer: &mut Layer,
    ) -> Result<(), String> {
        let value = style.get("fill").unwrap_or("black");
        let color = if let Ok(Paint::FuncIRI(id, fallback)) = Paint::from_str(value) {
            match self.gradient(id, space, layer) {
                Ok(gradient) => {
                    if let Some(first) = gradient.ramp().and_then(|r| r.stops.first()) {
                        layer.fill.clone_from(&first.color);
                    }
                    layer.fill_opacity = opacity(style.get("fill-opacity"))?;
                    layer.gradient = gradient;
                    return Ok(());
                }
                Err(reason) => {
                    self.report.warn(node, &reason);
                    match fallback {
                        Some(PaintFallback::Color(color)) => Some(color),
                        Some(PaintFallback::CurrentColor) => solid(style, "currentColor")?,
                        None | Some(PaintFallback::None) => None,
                    }
                }
            }
        } else {
            match solid(style, value) {
                Ok(color) => color,
                Err(reason) => {
                    self.report.warn(node, &reason);
                    None
                }
            }
        };
        if let Some(color) = color {
            layer.fill = rgb(color);
            layer.fill_opacity =
                opacity(style.get("fill-opacity"))? * f32::from(color.alpha) / 255.;
        } else {
            layer.fill_opacity = 0.;
        }
        Ok(())
    }

    pub(super) fn paint(
        &mut self,
        node: Element<'_>,
        style: &Style<'_>,
        space: Space,
        layer: &mut Layer,
    ) -> Result<(), String> {
        layer.opacity = opacity(style.get("opacity"))?;
        if let Some(value) = style.get("filter").filter(|s| *s != "none") {
            match self.filter(value, space, layer) {
                Ok(effects) => layer.effects = effects,
                Err(reason) => self
                    .report
                    .warn(node, &format!("Свойство filter. {reason}")),
            }
        }
        layer.hidden = style.get("display") == Some("none")
            || matches!(style.get("visibility"), Some("hidden" | "collapse"));
        // A recovered stroke stack already has its original contour's paint.
        // The enclosing SVG group contributes opacity, visibility and effects.
        if node.has_tag_name("g")
            || matches!(
                layer.kind,
                Kind::Group { .. } | Kind::Board { .. } | Kind::Image { .. }
            )
        {
            return Ok(());
        }
        self.fill(node, style, space, layer)?;
        if matches!(layer.kind, Kind::Text { .. })
            && style.get("stroke").is_some_and(|paint| paint != "none")
        {
            self.report
                .warn(node, "Обводка букв пока не поддерживается");
            return Ok(());
        }
        self.stroke(node, style, space, &mut layer.stroke, false)
    }

    pub(super) fn stroke(
        &mut self,
        node: Element<'_>,
        style: &Style<'_>,
        space: Space,
        stroke: &mut Stroke,
        doubled: bool,
    ) -> Result<(), String> {
        let color = match solid(style, style.get("stroke").unwrap_or("none")) {
            Ok(Some(color)) => color,
            Ok(None) => return Ok(()),
            Err(reason) => {
                self.report.warn(node, &reason);
                return Ok(());
            }
        };
        let scale = if style.get("vector-effect") == Some("non-scaling-stroke") {
            1.
        } else {
            space.matrix.determinant().abs().sqrt()
        };
        let basis = space.width.hypot(space.height) / std::f64::consts::SQRT_2;
        let size = |value| scalar(length(value, basis, space.em)? * scale);
        stroke.color = rgb(color);
        stroke.opacity = opacity(style.get("stroke-opacity"))? * f32::from(color.alpha) / 255.;
        let authored = length(style.get("stroke-width").unwrap_or("1"), basis, space.em)?
            / if doubled { 2. } else { 1. };
        stroke.width = scalar(authored * scale)?;
        stroke.round = style.get("stroke-linecap") == Some("round");
        if style.get("stroke-linecap") == Some("square") {
            stroke.cap_start = Some(etch_core::stroke::Cap::Square);
            stroke.cap_end = stroke.cap_start;
        }
        if let Some(raw) = style.get("stroke-dasharray").filter(|s| *s != "none") {
            let values = raw
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|s| !s.is_empty())
                .take(5)
                .map(size)
                .collect::<Result<Vec<_>, _>>()?;
            match values.as_slice() {
                [dash] | [dash, _] if *dash >= 0.1 && values.iter().all(|n| *n >= 0.1) => {
                    stroke.pattern = Pattern::Dashed {
                        dash: Some(*dash),
                        gap: Some(values.get(1).copied().unwrap_or(*dash)),
                    };
                }
                [0., _] if stroke.round => stroke.pattern = Pattern::Dotted,
                // The fixed gaps of a mixed dash are authored before scaling the viewport.
                [_, _, _, _]
                    if values == Pattern::Mixed.lengths(stroke.width)
                        || values
                            .iter()
                            .zip(Pattern::Mixed.lengths(scalar(authored)?))
                            .all(|(&actual, local)| {
                                f64::from(local).mul_add(scale, -f64::from(actual)).abs() < 0.001
                            }) =>
                {
                    stroke.pattern = Pattern::Mixed;
                }
                _ => self
                    .report
                    .warn(node, "Сложный пунктир заменён сплошной линией"),
            }
        }
        Ok(())
    }
}
