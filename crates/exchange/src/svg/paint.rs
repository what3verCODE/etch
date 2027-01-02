use super::{
    Element, Import,
    geometry::{Space, length, scalar},
    style::Style,
};
use etch_core::document::Stroke;
use etch_core::document::{Kind, Layer, Pattern};
use svgtypes::{Color, Paint, PaintFallback};

#[derive(Clone, Copy)]
pub(super) enum Trace {
    Single,
    Double,
    Band([f32; 4], Option<Pattern>),
}

#[derive(Clone, Copy)]
enum PaintSource {
    Fill,
    Stroke,
    Band,
}

/// Собирает непрозрачный цвет слоя. Прозрачность хранится отдельно.
pub fn rgb(value: Color) -> String {
    format!("#{:02X}{:02X}{:02X}", value.red, value.green, value.blue)
}

/// Разбирает долю или процент, ограничивая значение диапазоном SVG.
pub fn opacity(raw: Option<&str>) -> Result<f32, String> {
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

impl PaintSource {
    /// Обводка с разными сторонами хранится в SVG как заливка замкнутой полосы.
    const fn fields(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Fill => ("fill", "fill-opacity", "black"),
            Self::Stroke => ("stroke", "stroke-opacity", "none"),
            Self::Band => ("fill", "fill-opacity", "none"),
        }
    }
}

impl Import<'_> {
    /// Разрешает цвет или градиент с резервным цветом в системе координат исходной фигуры.
    fn pigment(
        &mut self,
        node: Element<'_>,
        style: &Style<'_>,
        space: Space,
        layer: &Layer,
        source: PaintSource,
    ) -> Result<Option<etch_core::gradient::Fill>, String> {
        use etch_core::gradient::{Fill, Gradient};
        let (key, alpha, default) = source.fields();
        let value = style.get(key).unwrap_or(default);
        let alpha = style.get(alpha);
        let color = if let Ok(Paint::FuncIRI(id, fallback)) = Paint::from_str(value) {
            let paint = if matches!(source, PaintSource::Fill) && !layer.supports_gradient() {
                Err("К этому слою нельзя применить градиент SVG".into())
            } else {
                self.gradient(id, space, layer)
            };
            match paint {
                Ok(gradient) => {
                    let first = gradient
                        .ramp()
                        .and_then(|r| r.stops.first())
                        .ok_or("Пустой градиент SVG")?;
                    return Ok(Some(Fill {
                        image: None,
                        color: first.color.clone(),
                        opacity: opacity(alpha)?,
                        gradient,
                    }));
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
        let Some(color) = color else { return Ok(None) };
        Ok(Some(Fill {
            image: None,
            color: rgb(color),
            opacity: opacity(alpha)? * f32::from(color.alpha) / 255.,
            gradient: Gradient::None,
        }))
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
        if let Some(fill) = self.pigment(node, style, space, layer, PaintSource::Fill)? {
            layer.fill = fill.color;
            layer.fill_opacity = fill.opacity;
            layer.gradient = fill.gradient;
        } else {
            layer.fill_opacity = 0.;
        }
        layer.stroke = self.stroke(node, style, space, layer, Trace::Single)?;
        Ok(())
    }

    /// Выбирает краску линии до применения её геометрии и масштаба.
    fn stroke_paint(
        &mut self,
        node: Element<'_>,
        style: &Style<'_>,
        space: Space,
        layer: &Layer,
        source: PaintSource,
    ) -> Result<Option<Stroke>, String> {
        let (key, alpha, _) = source.fields();
        if let Some(value) = style.get(key)
            && let Ok(Paint::FuncIRI(id, _)) = Paint::from_str(value)
            && let Some(&pattern) = self.by_id.get(id)
            && pattern.has_tag_name("pattern")
            && pattern.has_attribute("data-etch-cover")
        {
            match self.stroke_image(pattern, layer.bounds) {
                Ok(image) => {
                    return Ok(Some(Stroke {
                        image: Some(image),
                        opacity: opacity(style.get(alpha))?,
                        ..Stroke::default()
                    }));
                }
                Err(reason) => self.report.warn(node, &reason),
            }
        }
        Ok(self
            .pigment(node, style, space, layer, source)?
            .map(|ink| Stroke {
                color: ink.color,
                gradient: ink.gradient,
                opacity: ink.opacity,
                ..Stroke::default()
            }))
    }

    pub(super) fn stroke(
        &mut self,
        node: Element<'_>,
        style: &Style<'_>,
        space: Space,
        layer: &Layer,
        trace: Trace,
    ) -> Result<Stroke, String> {
        let source = if matches!(trace, Trace::Band(..)) {
            PaintSource::Band
        } else {
            PaintSource::Stroke
        };
        let Some(ink) = self.stroke_paint(node, style, space, layer, source)? else {
            return Ok(Stroke::default());
        };
        let scale = if style.get("vector-effect") == Some("non-scaling-stroke") {
            1.
        } else {
            space.matrix.determinant().abs().sqrt()
        };
        let basis = space.width.hypot(space.height) / std::f64::consts::SQRT_2;
        let size = |value| scalar(length(value, basis, space.em)? * scale);
        let (authored, sides) = match trace {
            Trace::Band([top, right, bottom, left], _) => (
                f64::from(top),
                Some(etch_core::stroke::Sides {
                    right: scalar(f64::from(right) * scale)?,
                    bottom: scalar(f64::from(bottom) * scale)?,
                    left: scalar(f64::from(left) * scale)?,
                }),
            ),
            Trace::Single | Trace::Double => {
                let width = length(style.get("stroke-width").unwrap_or("1"), basis, space.em)?;
                (
                    if matches!(trace, Trace::Double) {
                        width / 2.
                    } else {
                        width
                    },
                    None,
                )
            }
        };
        let mut stroke = Stroke {
            sides,
            glyphs: matches!(layer.kind, Kind::Text { .. }),
            width: scalar(authored * scale)?,
            round: style.get("stroke-linecap") == Some("round"),
            ..ink
        };
        if style.get("stroke-linecap") == Some("square") {
            stroke.cap_start = Some(etch_core::stroke::Cap::Square);
            stroke.cap_end = stroke.cap_start;
        }
        if let Trace::Band(_, Some(pattern)) = trace {
            // Контур уже проверен по геометрии, сохраняем заданный и автоматический шаг.
            stroke.pattern = match pattern {
                Pattern::Dashed { dash, gap } => {
                    let scaled = |n: f32| scalar(f64::from(n) * scale);
                    Pattern::Dashed {
                        dash: dash.map(scaled).transpose()?,
                        gap: gap.map(scaled).transpose()?,
                    }
                }
                Pattern::Dotted => {
                    stroke.round = false;
                    pattern
                }
                _ => pattern,
            };
        } else if let Some(raw) = style.get("stroke-dasharray").filter(|s| *s != "none") {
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
        Ok(stroke)
    }
}
