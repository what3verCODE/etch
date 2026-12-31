//! Keep a simple SVG clipping shape as the first editable child of a mask.
use super::{Element, Import, geometry::Space, group, name, style::Style};
use etch_core::{
    combination::Combination,
    document::{Kind, Layer},
    gradient::Fill,
};
use kurbo::Affine;
use std::sync::Arc;
use svgtypes::Paint;

fn relative(layer: &Layer, em: f64) -> Space {
    let b = layer.bounds;
    Space {
        matrix: Affine::new(layer.transform.matrix(b).map(f64::from))
            * Affine::translate((f64::from(b.x), f64::from(b.y)))
            * Affine::scale_non_uniform(f64::from(b.width), f64::from(b.height)),
        width: 1.,
        height: 1.,
        em,
        tracking: 0.,
    }
}

fn clipped(style: &Style<'_>) -> bool {
    style.get("clip-path").is_some_and(|s| s != "none")
}

// The marker only invites this check. Read the actual SVG paints, and keep
// the original mask if any edited child is no longer a covering rectangle.
fn paint_stack(group: &Layer, mask: &Layer) -> Option<Layer> {
    let children = group.children();
    if !(2..=Fill::MAX_ADDITIONAL + 1).contains(&children.len())
        || group.effects.active()
        || mask.hidden
    {
        return None;
    }
    let mut paints = Vec::with_capacity(children.len());
    for child in children {
        if !matches!(child.kind, Kind::Rectangle)
            || !child.additional_fills.is_empty()
            || child.radius > 0.
            || child.radii.is_some()
            || child.has_stroke()
            || child.effects.active()
            || child.hidden
            || child.opacity < 1.
        {
            return None;
        }
        let mut frame = child.bounds;
        frame.x += group.bounds.x;
        frame.y += group.bounds.y;
        let local = child.transform.inverse();
        let target = mask.bounds;
        for x in [target.x, target.x + target.width] {
            for y in [target.y, target.y + target.height] {
                let (u, v) = local.point(frame, mask.transform.point(target, (x, y)));
                if u < frame.x
                    || u > frame.x + frame.width
                    || v < frame.y
                    || v > frame.y + frame.height
                {
                    return None;
                }
            }
        }
        paints.push(super::gradient::reframe(child, frame, mask)?);
    }
    let front = paints.pop()?;
    paints.reverse();
    let mut shape = mask.clone();
    shape.fill = front.color;
    shape.fill_opacity = front.opacity;
    shape.gradient = front.gradient;
    shape.additional_fills = paints;
    shape.opacity = group.opacity;
    shape.hidden = group.hidden;
    Some(shape)
}

impl Import<'_> {
    fn outline(&mut self, value: &str, space: Space, layer: &Layer) -> Result<Layer, String> {
        let Ok(Paint::FuncIRI(key, None)) = Paint::from_str(value) else {
            return Err("Поддерживаются только локальные ссылки SVG".into());
        };
        let &source = self
            .by_id
            .get(key)
            .filter(|n| n.tag_name().name() == "clipPath")
            .ok_or("Неизвестный контур SVG")?;
        self.charge(source.range().len())?;
        let mut children = source
            .children()
            .filter(resvg::usvg::roxmltree::Node::is_element);
        let shape = children.next().ok_or("Пустой контур SVG")?;
        let parent = self.css.resolve(source, &Style::default())?;
        let style = self.css.resolve(shape, &parent)?;
        if children.next().is_some() || clipped(&style) || clipped(&parent) {
            return Err("Составной контур обрезки SVG пропущен".into());
        }
        let units = match source.attribute("clipPathUnits") {
            Some("objectBoundingBox") => relative(layer, space.em),
            None | Some("userSpaceOnUse") => space,
            _ => return Err("Неизвестные единицы контура SVG".into()),
        };
        let mapped = units.child(source)?.child(shape)?;
        let name = name(shape);
        let mut mask = match shape.tag_name().name() {
            "circle" | "ellipse" | "rect" => mapped
                .primitive(shape, &name)?
                .ok_or("Пустая фигура обрезки SVG")?,
            "path" | "polygon" | "polyline" => {
                let rule = style.get("clip-rule").or_else(|| parent.get("clip-rule"));
                mapped.path(shape, &name, rule == Some("evenodd"))?
            }
            _ => return Err("Неизвестная фигура обрезки SVG".into()),
        };
        mask.hidden = [style, parent].iter().any(|s| {
            s.get("display") == Some("none")
                || matches!(s.get("visibility"), Some("hidden" | "collapse"))
        });
        Ok(mask)
    }

    pub(super) fn clip(
        &mut self,
        node: Element<'_>,
        value: &str,
        space: Space,
        layer: Layer,
    ) -> Result<Layer, String> {
        let mask = match self.outline(value, space, &layer) {
            Ok(mask) => mask,
            Err(reason) => {
                self.report
                    .warn(node, &format!("Свойство clip-path. {reason}"));
                return Ok(layer);
            }
        };
        if node.attribute("data-etch-fills") == Some("1") {
            if let Some(shape) = paint_stack(&layer, &mask) {
                self.report.layers -= layer.children().len();
                return Ok(shape);
            }
            self.report.warn(
                node,
                "Изменённые заливки SVG оставлены отдельными фигурами под маской",
            );
        }
        self.remaining = self
            .remaining
            .checked_sub(2)
            .ok_or("Превышено число слоёв SVG")?;
        self.report.layers += 2;
        let mut clipped =
            group(&name(node), vec![Arc::new(mask), Arc::new(layer)]).ok_or("Пустая маска SVG")?;
        clipped.combination = Combination::Mask;
        Ok(clipped)
    }
}
