//! SVG text becomes editable Etch text. No external fonts or text paths are resolved.
mod attributes;
mod content;
use super::{
    Element, Import,
    geometry::{Space, length, scalar},
    paint,
    style::Style,
};
use content::Content;
use etch_core::{
    document::{Bounds, Kind, Layer},
    text::{Align, Decoration, Direction, InlineStyle, PositionedLine, TextOptions},
};
use kurbo::Rect;
use num_traits::ToPrimitive as _;

const XML: &str = "http://www.w3.org/XML/1998/namespace";

fn font_weight(value: &str) -> Option<u16> {
    match value {
        "bold" | "bolder" => Some(700),
        "lighter" => Some(300),
        "normal" => Some(400),
        n => n.parse().ok().filter(|w| (1..=1000).contains(w)),
    }
}

#[derive(Clone, Copy)]
struct Face<'a> {
    family: &'a str,
    size: f32,
    weight: u16,
    tracking: f32,
    italic: bool,
    decoration: Decoration,
    color: Option<svgtypes::Color>,
    gradient: Option<&'a str>,
    alpha: f32,
}

impl<'a> Face<'a> {
    fn resolve(style: &Style<'a>, space: Space, opacity: f32) -> Result<Self, String> {
        let [xx, xy, yx, yy, _, _] = space.matrix.as_coeffs();
        let size = scalar(space.em * yx.hypot(yy))?;
        let family = style
            .get("font-family")
            .unwrap_or_default()
            .split(',')
            .next()
            .unwrap_or_default()
            .trim()
            .trim_matches(['\'', '"']);
        if family.len() > 256 || !(1.0..=1024.).contains(&size) {
            return Err("Недопустимый шрифт SVG".into());
        }
        let decoration = match style.get("text-decoration") {
            Some("underline") => Decoration::Underline,
            Some("line-through") => Decoration::Strikethrough,
            _ => Decoration::None,
        };
        let fill = style.get("fill").unwrap_or("black");
        let (color, gradient, alpha) =
            if let Ok(svgtypes::Paint::FuncIRI(id, _)) = svgtypes::Paint::from_str(fill) {
                (None, Some(id), 1.)
            } else {
                let color = paint::solid(style, fill).ok().flatten();
                (color, None, color.map_or(0., |c| f32::from(c.alpha) / 255.))
            };
        let alpha = opacity * paint::opacity(style.get("fill-opacity"))? * alpha;
        Ok(Self {
            family,
            size,
            weight: style
                .get("font-weight")
                .and_then(font_weight)
                .unwrap_or(400),
            tracking: scalar(space.tracking * xx.hypot(xy))?,
            italic: matches!(style.get("font-style"), Some("italic" | "oblique")),
            decoration,
            color,
            gradient,
            alpha,
        })
    }

    fn difference(self, base: Self) -> InlineStyle {
        let rgb = |c: svgtypes::Color| [c.red, c.green, c.blue];
        InlineStyle {
            family: (self.family != base.family).then(|| self.family.into()),
            size: (self.size.to_bits() != base.size.to_bits()).then_some(self.size),
            weight: (self.weight != base.weight).then_some(self.weight),
            tracking: (self.tracking.to_bits() != base.tracking.to_bits()).then_some(self.tracking),
            italic: (self.italic != base.italic).then_some(self.italic),
            decoration: (self.decoration != base.decoration).then_some(self.decoration),
            fill: self
                .color
                .filter(|&c| Some(rgb(c)) != base.color.map(rgb))
                .map(paint::rgb),
            fill_opacity: (self.alpha.to_bits() != base.alpha.to_bits()).then_some(self.alpha),
            ..InlineStyle::default()
        }
    }

    fn label(self, content: Content<'_>, align: Align, direction: Direction) -> Kind {
        Kind::Text {
            text: content.text,
            ranges: content.ranges,
            size: self.size,
            weight: self.weight,
            family: self.family.to_owned(),
            line_height: 1.25,
            tracking: self.tracking,
            options: TextOptions {
                align,
                direction,
                decoration: self.decoration,
                italic: self.italic,
                ..TextOptions::default()
            },
        }
    }
}

impl<'a> Import<'a> {
    // Measure unconstrained before placing the text frame: its left edge
    // depends on the advance for both centered and right-aligned SVG anchors.
    fn natural_width(&mut self, kind: Kind, space: Space) -> Result<(Kind, f64), String> {
        let frame = Bounds::new(0., 0., 1_000_000., 1_000_000.);
        let mut sample = Layer::new("line", "SVG text", kind, frame, "#000000");
        self.typesetter.measure_within(&mut sample)?;
        let width = sample
            .positioned_lines()
            .ok_or("Недоступны метрики текста SVG")?
            .iter()
            .map(|line| line.bounds.width)
            .fold(0., f32::max);
        let [_, _, yx, yy, _, _] = space.matrix.as_coeffs();
        Ok((sample.kind, f64::from(width) / yx.hypot(yy)))
    }

    fn check_family(&mut self, node: Element<'a>, family: &'a str) {
        if !matches!(
            family,
            "" | "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui"
        ) && self.report.issues.len() < super::MAX_ISSUES
            && self.families.insert(family)
            && !crate::fonts::available(family)
        {
            self.report.warn(
                node,
                &format!("Не найден шрифт {family}, временно используется системный"),
            );
        }
    }

    /// Для userSpaceOnUse нужны окончательные границы и преобразование текстового блока.
    fn apply_gradients(
        &mut self,
        node: Element<'a>,
        space: Space,
        layer: &mut Layer,
        keys: Vec<(std::ops::Range<usize>, &'a str)>,
    ) {
        if keys.is_empty() {
            return;
        }
        let mut paints = keys
            .into_iter()
            .map(|(range, id)| (range, self.gradient(id, space, layer)))
            .collect::<Vec<_>>()
            .into_iter()
            .peekable();
        let Kind::Text { ranges, .. } = &mut layer.kind else {
            return;
        };
        for part in ranges.iter_mut() {
            // При объединении частей графемы начало диапазона сдвигается вправо.
            while paints
                .next_if(|(range, _)| range.end <= part.start)
                .is_some()
            {}
            if let Some((_, ink)) = paints.next_if(|(range, _)| range.contains(&part.start)) {
                match ink {
                    Ok(gradient) => {
                        part.style.fill = gradient
                            .ramp()
                            .and_then(|r| r.stops.first())
                            .map(|stop| stop.color.clone());
                        part.style.gradient = gradient;
                    }
                    Err(reason) => self
                        .report
                        .warn(node, &format!("Заливка tspan (fill). {reason}")),
                }
            }
        }
        ranges.retain(|part| part.style != InlineStyle::default());
    }

    pub(super) fn text(
        &mut self,
        node: Element<'a>,
        space: Space,
        style: &Style<'a>,
        name: &str,
    ) -> Result<Option<Layer>, String> {
        let base = Face::resolve(style, space, 1.)?;
        self.report.text_attributes(node, style);
        self.check_family(node, base.family);
        let mut content = self.content(node, space, style, base)?;
        let gradients = std::mem::take(&mut content.gradients);
        let text = &content.text;
        if text.is_empty() {
            return Ok(None);
        }
        let (x, y) = content.origin;
        // Enlarged spans share the parent baseline. Reserve space above it
        // for the tallest glyph, keeping the SVG x/y coordinates unchanged.
        let ascent = content
            .ranges
            .iter()
            .filter_map(|r| r.style.size)
            .fold(base.size, f32::max);
        let em = space.em * f64::from(ascent) / f64::from(base.size);
        let direction = if style.get("direction") == Some("rtl") {
            Direction::Rtl
        } else {
            Direction::Ltr
        };
        let align = match (style.get("text-anchor"), direction) {
            (Some("middle"), _) => Align::Center,
            (Some("end"), Direction::Rtl) => Align::Left,
            (Some("end"), _) | (_, Direction::Rtl) => Align::Right,
            _ => Align::Left,
        };
        let lines = text
            .split('\n')
            .count()
            .to_f64()
            .ok_or("Недопустимое число строк")?;
        let kind = base.label(content, align, direction);
        let (kind, width) = if let Some(raw) = node.attribute("textLength") {
            (kind, length(raw, space.width, space.em)?)
        } else {
            self.report.warn(
                node,
                "Габариты текста приблизительны и зависят от установленного шрифта",
            );
            self.natural_width(kind, space)?
        };
        let height = em * 1.25 * lines;
        let left = match align {
            Align::Left | Align::Justify => x,
            Align::Center => x - width / 2.,
            Align::Right => x - width,
        };
        let top = y - em;
        let bounds = Rect::new(left, top, left + width, top + height);
        let mut layer = space.layer(bounds, kind, name)?;
        self.apply_gradients(node, space, &mut layer, gradients);
        if let Kind::Text { text, .. } = &layer.kind
            && !text.contains('\n')
        {
            layer.remember_lines(vec![PositionedLine {
                text: text.clone(),
                bounds: Bounds::new(0., ascent, layer.bounds.width, layer.bounds.height),
            }]);
        } else {
            self.report.warn(
                node,
                "Интервалы между строками текста SVG рассчитаны приблизительно",
            );
        }
        if space.skewed() {
            self.report.warn(node, "Наклон текста заменён поворотом");
        }
        Ok(Some(layer))
    }
}

#[cfg(test)]
mod tests {
    use etch_core::document::Kind;

    /// Положение начала и конца SVG зависит от направления, в том числе унаследованного от группы.
    #[test]
    fn svg_direction_propagates_from_groups_and_flips_only_relative_anchors() {
        use etch_core::text::{Align, Direction};
        let source = r#"<svg width="200" height="100"><g direction="rtl">
            <text x="150" y="20" textLength="100">SKU 12 — מחיר 34!</text>
            <text x="10" y="40" textLength="100" text-anchor="end">מחיר 34</text>
            <text x="10" y="60" textLength="100" style="direction:ltr">SKU 12</text>
        </g></svg>"#;
        let preview = crate::svg::read(source.as_bytes(), "Caption").expect("SVG");
        let group = &preview.document.pages[0].layers[0].children()[0];
        let labels = group.children();
        assert_eq!(labels.len(), 3);
        for (label, (direction, align)) in labels.iter().zip([
            (Direction::Rtl, Align::Right),
            (Direction::Rtl, Align::Left),
            (Direction::Ltr, Align::Left),
        ]) {
            let Kind::Text { options, .. } = &label.kind else {
                panic!("text")
            };
            assert_eq!((options.direction, options.align), (direction, align));
        }
    }
}
