//! Keep a simple SVG clipping shape as the first editable child of a mask.
use super::{
    Element, Import, geometry::Space, group, images::Images, name, painted_children, style::Style,
};
use etch_core::{
    combination::Combination,
    document::{Bounds, Kind, Layer},
    gradient::Fill,
    media::Fit,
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

/// Координаты исходника или внутренней рамки относительно контура заливки.
fn placement(layer: &Layer, origin: (f32, f32), mask: &Layer) -> Option<Bounds> {
    if layer.transform != mask.transform {
        return None;
    }
    let frame = layer.bounds;
    let (x, y) = frame.center();
    let bounds = mask.bounds;
    let (cx, cy) = mask
        .transform
        .inverse()
        .point(bounds, (x + origin.0, y + origin.1));
    Some(Bounds::new(
        (cx - frame.width / 2. - bounds.x) / bounds.width,
        (cy - frame.height / 2. - bounds.y) / bounds.height,
        frame.width / bounds.width,
        frame.height / bounds.height,
    ))
}

/// После редактирования SVG режим подгонки применим только при совпадении реального положения пикселей.
fn matches_frame(expected: Bounds, actual: Bounds) -> bool {
    const TOLERANCE: f32 = 0.001;
    (expected.x - actual.x).abs() <= TOLERANCE
        && (expected.y - actual.y).abs() <= TOLERANCE
        && (expected.width - actual.width).abs() <= TOLERANCE
        && (expected.height - actual.height).abs() <= TOLERANCE
}

/// Разбирает один исходник с необязательным прямоугольным окном. Произвольные маски остаются масками.
fn photo_fill(
    images: &Images<'_>,
    group: &Layer,
    child: &Layer,
    mask: &Layer,
    hint: Option<&str>,
) -> Option<Fill> {
    let mut origin = (group.bounds.x, group.bounds.y);
    let mut current = child;
    let mut opacity = 1.;
    let mut window = None;
    while let Kind::Group { children } = &current.kind {
        if current.effects.active() || current.hidden || !current.transform.is_identity() {
            return None;
        }
        opacity *= current.opacity;
        origin.0 += current.bounds.x;
        origin.1 += current.bounds.y;
        current = match children.as_slice() {
            [only] if current.combination.is_plain() => only,
            [frame, contents]
                if current.combination.is_mask()
                    && window.is_none()
                    && matches!(frame.kind, Kind::Rectangle)
                    && frame.radius == 0.
                    && frame.radii.is_none()
                    && !frame.hidden =>
            {
                window = Some(placement(frame, origin, mask)?);
                contents
            }
            _ => return None,
        };
    }
    let Kind::Image {
        asset,
        fit: Fit::Stretch,
    } = &current.kind
    else {
        return None;
    };
    if current.hidden
        || current.effects.active()
        || current.has_stroke()
        || current.radius > 0.
        || current.radii.is_some()
        || !current.additional_fills.is_empty()
    {
        return None;
    }
    let frame = placement(current, origin, mask)?;
    let fit = match (window, hint) {
        (Some(bounds), _) => Fit::window(bounds, true).ok()?,
        (_, Some("cover")) => Fit::Cover,
        (_, Some("contain")) => Fit::Contain,
        _ => Fit::window(frame, false).ok()?,
    };
    let asset_frame = images.assets.get(asset)?.frame(
        Bounds::new(0., 0., mask.bounds.width, mask.bounds.height),
        fit,
    );
    let actual = Bounds::new(
        frame.x * mask.bounds.width,
        frame.y * mask.bounds.height,
        frame.width * mask.bounds.width,
        frame.height * mask.bounds.height,
    );
    if !matches_frame(asset_frame, actual) {
        return None;
    }
    let mut paint = current.primary_fill();
    paint.opacity *= current.opacity * opacity;
    paint.image.as_mut()?.fit = fit;
    Some(paint)
}

/// Число дочерних фигур, которые после разбора становятся красками одного слоя.
fn descendants(layer: &Layer) -> usize {
    layer
        .children()
        .iter()
        .map(|child| 1 + descendants(child))
        .sum()
}

/// Служебный атрибут разрешает проверку. Порядок, цвета и кадры берём из видимых элементов SVG.
fn paint_stack(
    node: Element<'_>,
    images: &Images<'_>,
    group: &Layer,
    mask: &Layer,
) -> Option<Layer> {
    let children = group.children();
    if !(1..=Fill::MAX_ADDITIONAL + 1).contains(&children.len())
        || painted_children(node).count() != children.len()
        || group.effects.active()
        || mask.hidden
    {
        return None;
    }
    let mut paints = Vec::with_capacity(children.len());
    for (child, source) in children.iter().zip(painted_children(node)) {
        if !matches!(child.kind, Kind::Rectangle) {
            paints.push(photo_fill(
                images,
                group,
                child,
                mask,
                source.attribute("data-etch-fit"),
            )?);
            continue;
        }
        if children.len() == 1
            || child.primary_image().is_some()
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
    if let Some(photo) = front.image {
        if matches!(shape.kind, Kind::Rectangle) {
            shape.kind = Kind::Image {
                asset: photo.asset,
                fit: photo.fit,
            };
        } else {
            shape.fill_image = Some(photo);
        }
    }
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
            if let Some(shape) = paint_stack(node, &self.images, &layer, &mask) {
                self.report.layers -= descendants(&layer);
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
