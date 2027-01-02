//! Recover editable lines from the geometry and actual paint of an Etch SVG.
//! If an editor moves a line or changes its source, keep the separate shapes.
use super::{Element, Import, Space, Style, group, href, name, paint::Trace, roxmltree};
use etch_core::document::{Alignment, Kind, Layer, Stroke};
use etch_core::vector::Vector;
use std::sync::Arc;

fn attr(node: Element<'_>, key: &str) -> Option<f32> {
    node.attribute(key)?
        .parse()
        .ok()
        .filter(|n: &f32| n.is_finite())
}

fn near(node: Element<'_>, key: &str, value: f32) -> bool {
    attr(node, key).is_some_and(|n| (n - value).abs() <= 0.001)
}

fn follows(shape: Element<'_>, line: Element<'_>, align: Alignment) -> Option<bool> {
    let tag = shape.tag_name().name();
    if tag != line.tag_name().name() {
        return None;
    }
    let width = attr(line, "stroke-width")?;
    let shift = match align {
        Alignment::Center => 0.,
        Alignment::Inner => -width / 2.,
        Alignment::Outer => width / 2.,
    };
    Some(match tag {
        "path" => {
            let source = super::geometry::corner_source(shape)?;
            line.attribute("d")? == source.corner_path(source.bounds, shift).to_svg()
        }
        "ellipse" => {
            near(line, "cx", attr(shape, "cx")?)
                && near(line, "cy", attr(shape, "cy")?)
                && near(line, "rx", attr(shape, "rx")? + shift)
                && near(line, "ry", attr(shape, "ry")? + shift)
        }
        "rect" => {
            near(line, "x", attr(shape, "x")? - shift)
                && near(line, "y", attr(shape, "y")? - shift)
                && near(line, "width", shift.mul_add(2., attr(shape, "width")?))
                && near(line, "height", shift.mul_add(2., attr(shape, "height")?))
                && near(
                    line,
                    "rx",
                    match attr(shape, "rx")? {
                        0. => 0.,
                        radius => (radius + shift).max(0.),
                    },
                )
        }
        _ => false,
    })
}

/// Восстанавливаем стороны только по неизменённой геометрии, иначе импортируем обычный контур.
fn band(shape: Element<'_>, line: Element<'_>, alignment: Alignment) -> Option<Trace> {
    let source = if shape.has_tag_name("rect") {
        let frame = super::Bounds::new(
            attr(shape, "x")?,
            attr(shape, "y")?,
            attr(shape, "width")?,
            attr(shape, "height")?,
        );
        if !frame.valid() {
            return None;
        }
        let mut layer = Layer::new("source", "Контур", Kind::Rectangle, frame, "#000000");
        layer.radius = attr(shape, "rx")?;
        if !(0.0..=1_000_000.).contains(&layer.radius) {
            return None;
        }
        layer
    } else {
        super::geometry::corner_source(shape)?
    };
    let values = line
        .attribute("data-etch-sides")?
        .split_ascii_whitespace()
        .take(5)
        .map(str::parse::<f32>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let [width, right, bottom, left] = values.try_into().ok()?;
    // Старые SVG хранят сплошную полосу и параметры пунктира в stroke-dasharray.
    let pattern = line
        .attribute("data-etch-pattern")
        .map(serde_json::from_str)
        .transpose()
        .ok()?;
    let stroke = Stroke {
        pattern: pattern.unwrap_or_default(),
        width,
        alignment,
        sides: Some(etch_core::stroke::Sides {
            right,
            bottom,
            left,
        }),
        ..Stroke::default()
    };
    if !stroke.valid() || line.attribute("d")? != stroke.band(&source, source.bounds)?.to_svg() {
        return None;
    }
    Some(Trace::Band(stroke.widths(), pattern))
}

/// Учитываем изменения каскада, из-за которых объединение линий изменило бы результат.
fn modified(line: Element<'_>, style: &Style<'_>) -> bool {
    style.get("clip-path") != line.attribute("clip-path")
        || style.get("mask") != line.attribute("mask")
        || style.get("stroke-width") != line.attribute("stroke-width")
        || [
            "transform",
            "mix-blend-mode",
            "paint-order",
            "opacity",
            "filter",
            "display",
            "visibility",
            "stroke-dashoffset",
            "marker-start",
            "marker-end",
            "marker-mid",
        ]
        .iter()
        .any(|key| style.get(key).is_some())
}

fn tips(
    group: Element<'_>,
    path: Option<&Vector>,
    line: Element<'_>,
    stroke: &mut Stroke,
) -> Option<()> {
    let ends = line.next_sibling_element()?;
    if ends.next_sibling_element().is_some()
        || !ends.has_tag_name("path")
        || if stroke.gradient.is_none() {
            !ends.attribute("fill")?.eq_ignore_ascii_case(&stroke.color)
        } else {
            ends.attribute("fill")? != line.attribute("stroke")?
        }
        || ends.attribute("fill-opacity") != Some("1")
        || ends.attribute("stroke") != Some("none")
        || stroke.opacity < 1.
        || [group, ends].iter().any(|e| {
            [
                "transform",
                "style",
                "class",
                "filter",
                "display",
                "mask",
                "clip-path",
                "visibility",
            ]
            .iter()
            .any(|&key| e.has_attribute(key))
        })
    {
        return None;
    }
    stroke.opacity = super::paint::opacity(group.attribute("opacity")).ok()?;
    stroke.cap_start = Some(crate::caps::parse(group.attribute("data-etch-start")?)?);
    stroke.cap_end = Some(crate::caps::parse(group.attribute("data-etch-end")?)?);
    // Compare the marker path in SVG coordinates, before viewport scaling.
    let path = path?;
    let local = Stroke {
        width: attr(line, "stroke-width")?,
        ..stroke.clone()
    };
    if !local.valid() || ends.attribute("d")? != local.markers(path.outline()).to_svg() {
        return None;
    }
    Some(())
}

impl<'a> Import<'a> {
    fn linked(&self, node: Element<'_>, key: &str, tag: &str) -> Option<Element<'a>> {
        let id = node
            .attribute(key)?
            .strip_prefix("url(#")?
            .strip_suffix(')')?;
        self.by_id.get(id).copied().filter(|e| e.has_tag_name(tag))
    }

    fn trace(
        &self,
        shape: Element<'_>,
        line: Element<'_>,
        align: Alignment,
        open: bool,
    ) -> Option<bool> {
        if line.has_tag_name("use") {
            if self.by_id.get(href(line)?.strip_prefix('#')?) != Some(&shape)
                || line.has_attribute("x")
                || line.has_attribute("y")
            {
                return None;
            }
            let key = match (line.attribute("clip-path"), line.attribute("mask"), align) {
                (None, None, _) if align == Alignment::Center || open => return Some(false),
                _ if open => return None,
                (Some(_), None, Alignment::Inner) => self.linked(line, "clip-path", "clipPath")?,
                (None, Some(_), Alignment::Outer) => self.linked(line, "mask", "mask")?,
                _ => return None,
            };
            if key.has_attribute("transform") || key.has_attribute("style") {
                return None;
            }
            let mut contours = key.children().filter(roxmltree::Node::is_element);
            if align == Alignment::Outer {
                let backdrop = contours.next()?;
                if !backdrop.has_tag_name("rect")
                    || backdrop.attribute("fill") != Some("white")
                    || backdrop.has_attribute("transform")
                {
                    return None;
                }
            }
            let cut = contours.next()?;
            return (cut.has_tag_name("use")
                && href(cut) == href(line)
                && contours.next().is_none()
                && [
                    "transform",
                    "style",
                    "class",
                    "display",
                    "x",
                    "y",
                    "visibility",
                    "opacity",
                ]
                .iter()
                .all(|&attr| !cut.has_attribute(attr))
                && (align != Alignment::Outer || cut.attribute("fill") == Some("black")))
            .then_some(true);
        }
        (follows(shape, line, align)?
            && !line.has_attribute("clip-path")
            && !line.has_attribute("mask"))
        .then_some(false)
    }

    fn source(&self, base: Element<'a>) -> Option<Element<'a>> {
        let shape = if base.attribute("data-etch-fills") == Some("1") && base.has_tag_name("g") {
            self.linked(base, "clip-path", "clipPath")?
                .first_element_child()?
        } else {
            base
        };
        (matches!(shape.tag_name().name(), "path" | "ellipse" | "rect")
            && !shape.has_attribute("transform")
            && !base.has_attribute("transform"))
        .then_some(shape)
    }

    fn lines(
        &mut self,
        node: Element<'a>,
        space: Space,
        parent: &Style<'a>,
        depth: u8,
        original: &Layer,
    ) -> Result<Option<Vec<Stroke>>, String> {
        let mut children = super::painted_children(node);
        let Some(base) = children.next() else {
            return Ok(None);
        };
        let Some(shape) = self.source(base) else {
            return Ok(None);
        };
        let path = if let Some(source) = shape.attribute("d").filter(|_| shape.has_tag_name("path"))
        {
            self.charge(source.len())?;
            Some(Vector::new(
                source.to_owned(),
                super::Bounds::new(0., 0., 1., 1.),
                false,
            )?)
        } else {
            None
        };
        let open = path.as_ref().is_some_and(Vector::has_open_contour);
        let mut lines = Vec::new();
        for element in children {
            let grouped = element.has_tag_name("g");
            let line = if grouped {
                self.reserve(element, depth)?;
                self.charge(shape.range().len() + element.range().len())?;
                let Some(line) = element.first_element_child() else {
                    return Ok(None);
                };
                line
            } else {
                element
            };
            if lines.len() > Stroke::MAX_ADDITIONAL
                || line.has_attribute("transform")
                || line
                    .tag_name()
                    .namespace()
                    .is_some_and(|ns| ns != super::SVG_NS)
            {
                return Ok(None);
            }
            let alignment = match line.attribute("data-etch-align") {
                Some("inner") => Alignment::Inner,
                Some("outer") => Alignment::Outer,
                Some("center") => Alignment::Center,
                _ => return Ok(None),
            };
            self.reserve(line, depth + u8::from(grouped))?;
            let style = self.css.resolve(line, parent)?;
            let trace = if line.has_attribute("data-etch-sides") {
                if grouped
                    || !original.supports_stroke_sides()
                    || !line.has_tag_name("path")
                    || style.get("stroke") != Some("none")
                    || style.get("fill-rule") != Some("evenodd")
                    || style.get("mask").is_some()
                    || style.get("clip-path").is_some()
                    || style.get("vector-effect").is_some()
                {
                    return Ok(None);
                }
                let Some(trace) = band(shape, line, alignment) else {
                    return Ok(None);
                };
                trace
            } else {
                if style.get("fill") != Some("none") {
                    return Ok(None);
                }
                match self.trace(shape, line, alignment, open) {
                    None => return Ok(None),
                    Some(true) => Trace::Double,
                    Some(false) => Trace::Single,
                }
            };
            if modified(line, &style) {
                return Ok(None);
            }
            let mut stroke = self.stroke(line, &style, space, original, trace)?;
            stroke.alignment = alignment;
            if grouped && tips(element, path.as_ref(), line, &mut stroke).is_none() {
                return Ok(None);
            }
            if !stroke.valid() || !stroke.visible() {
                return Ok(None);
            }
            lines.push(stroke);
        }
        Ok(Some(lines))
    }

    pub(super) fn stroke_stack(
        &mut self,
        node: Element<'a>,
        space: Space,
        style: &Style<'a>,
        depth: u8,
    ) -> Result<Option<Layer>, String> {
        let mut children = super::painted_children(node);
        let mut fallback = Vec::new();
        // Геометрия исходного слоя нужна для градиентов в userSpaceOnUse.
        // При изменённом контуре используем её повторно без повторного обхода вложенных слоёв.
        if let Some(base) = children.next()
            && let Some(original) = self.object(base, space, style, depth)?
        {
            if matches!(
                original.kind,
                Kind::Rectangle | Kind::Ellipse | Kind::Path { .. }
            ) && !original.has_stroke()
                && !original.hidden
                && original.opacity >= 1.
                && !original.effects.active()
                && let Some(mut lines) = self.lines(node, space, style, depth, &original)?
                && let Some(front) = lines.pop()
            {
                self.report.layers -= 1;
                let mut shape = Arc::unwrap_or_clone(original);
                shape.name = name(node);
                shape.stroke = front;
                lines.reverse();
                shape.additional_strokes = lines;
                return Ok(Some(shape));
            }
            fallback.push(original);
        }
        self.report
            .warn(node, "Изменённые обводки SVG оставлены отдельными фигурами");
        fallback.extend(self.children(children, space, style, depth)?);
        Ok(group(&name(node), fallback))
    }
}
