//! Resolve local paint servers into Etch's layer-relative gradient handles.
use super::{
    Element, Import,
    geometry::{Space, length, scalar, transform},
    href,
    paint::{opacity, rgb, solid},
    style::Style,
};
use etch_core::{
    document::{Bounds, Layer},
    gradient::{Fill, Gradient, Ramp, Stop},
};
use kurbo::{Affine, Ellipse, Point, Vec2};

fn coords(point: Point) -> Result<[f32; 2], String> {
    Ok([scalar(point.x)?, scalar(point.y)?])
}

fn normalize(layer: &Layer) -> Affine {
    let b = layer.bounds;
    Affine::scale_non_uniform(1. / f64::from(b.width), 1. / f64::from(b.height))
        * Affine::translate((-f64::from(b.x), -f64::from(b.y)))
        * Affine::new(layer.transform.inverse().matrix(b).map(f64::from))
}

fn linear(map: Affine, start: Point, end: Point, stops: Vec<Stop>) -> Result<Gradient, String> {
    // A nonuniform scale changes the normal to equal-color lines.
    let direction = end - start;
    let [xx, xy, yx, yy, _, _] = map.inverse().as_coeffs();
    let normal = Vec2::new(
        xx.mul_add(direction.x, xy * direction.y),
        yx.mul_add(direction.x, yy * direction.y),
    );
    let origin = map * start;
    let target = origin + normal * (direction.hypot2() / normal.hypot2());
    Ok(Gradient::Linear(Ramp {
        start: coords(origin)?,
        end: coords(target)?,
        width: 1.,
        stops,
    }))
}

fn radial(ellipse: Ellipse, stops: Vec<Stop>) -> Result<Gradient, String> {
    let (radii, rotation) = ellipse.radii_and_rotation();
    let start = ellipse.center();
    let end = start + Vec2::from_angle(rotation) * radii.x;
    Ok(Gradient::Radial(Ramp {
        start: coords(start)?,
        end: coords(end)?,
        width: scalar(radii.y / radii.x)?,
        stops,
    }))
}

/// Preserve the gradient axis when moving the paint from its oversized
/// backing rectangle to the actual shape that clips it.
pub(super) fn reframe(source: &Layer, frame: Bounds, shape: &Layer) -> Option<Fill> {
    let mut fill = source.primary_fill();
    let Some(ramp) = fill.gradient.ramp() else {
        return Some(fill);
    };
    let map = normalize(shape)
        * Affine::new(source.transform.matrix(frame).map(f64::from))
        * Affine::new(ramp.matrix(frame).map(f64::from));
    fill.gradient = match fill.gradient {
        Gradient::Linear(ramp) => linear(map, Point::ORIGIN, Point::new(1., 0.), ramp.stops),
        Gradient::Radial(ramp) => {
            radial(map * Ellipse::new(Point::ORIGIN, (1., 1.), 0.), ramp.stops)
        }
        Gradient::None => return None,
    }
    .ok()?;
    fill.valid().then_some(fill)
}

impl<'a> Import<'a> {
    fn stops(&self, parent: Element<'a>) -> Result<Vec<Stop>, String> {
        let inherited = self.css.resolve(parent, &Style::default())?;
        let mut stops = vec![];
        let mut offset = 0_f32;
        for node in parent.children().filter(|n| n.tag_name().name() == "stop") {
            if stops.len() == 64 {
                return Err("Более 64 точек градиента SVG".into());
            }
            let style = self.css.resolve(node, &inherited)?;
            offset = offset.max(opacity(Some(style.get("offset").unwrap_or("0")))?);
            let color = solid(&style, style.get("stop-color").unwrap_or("black"))?
                .ok_or("В градиенте SVG нет цвета")?;
            stops.push(Stop {
                offset,
                color: rgb(color),
                opacity: opacity(style.get("stop-opacity"))? * f32::from(color.alpha) / 255.,
            });
        }
        if let [stop] = stops.as_slice() {
            stops.push(stop.clone());
        }
        Ok(stops)
    }

    pub(super) fn gradient(
        &mut self,
        id: &str,
        space: Space,
        layer: &Layer,
    ) -> Result<Gradient, String> {
        let mut chain = Vec::new();
        let mut cursor = Some(id);
        while let Some(key) = cursor {
            let &node = self.by_id.get(key).ok_or("Неизвестный градиент SVG")?;
            if !matches!(node.tag_name().name(), "linearGradient" | "radialGradient")
                || chain.contains(&node)
                || chain.len() >= 16
            {
                return Err("Неподдерживаемая ссылка на градиент SVG".into());
            }
            self.charge(node.range().len())?;
            chain.push(node);
            cursor = href(node)
                .map(|v| v.strip_prefix('#').ok_or("Внешняя ссылка на градиент SVG"))
                .transpose()?;
        }
        let source = chain
            .iter()
            .find(|gradient| gradient.children().any(|n| n.tag_name().name() == "stop"))
            .ok_or("В градиенте SVG нет точек")?;
        let stops = self.stops(*source)?;
        let attr = |key: &str| chain.iter().find_map(|node| node.attribute(key));
        if attr("spreadMethod").is_some_and(|s| s != "pad") {
            return Err("Повторение градиента SVG не поддерживается".into());
        }
        let (width, height, mut map) = match attr("gradientUnits") {
            Some("userSpaceOnUse") => (space.width, space.height, normalize(layer) * space.matrix),
            None | Some("objectBoundingBox") => (1., 1., Affine::IDENTITY),
            _ => return Err("Неизвестные единицы градиента SVG".into()),
        };
        map *= transform(attr("gradientTransform"))?;
        let dim = |key: &str, fallback: &str, basis| {
            length(attr(key).unwrap_or(fallback), basis, space.em)
        };
        let gradient = if chain[0].tag_name().name() == "linearGradient" {
            let start = Point::new(dim("x1", "0", width)?, dim("y1", "0", height)?);
            let end = Point::new(dim("x2", "100%", width)?, dim("y2", "0", height)?);
            linear(map, start, end, stops)?
        } else {
            let cx = dim("cx", "50%", width)?;
            let cy = dim("cy", "50%", height)?;
            let basis = width.hypot(height) / std::f64::consts::SQRT_2;
            let radius = dim("r", "50%", basis)?;
            if radius <= 0.
                || dim("fr", "0", basis)? != 0.
                || (dim("fx", attr("cx").unwrap_or("50%"), width)? - cx).abs() > 0.00001
                || (dim("fy", attr("cy").unwrap_or("50%"), height)? - cy).abs() > 0.00001
            {
                return Err(
                    "Не поддерживается смещённый фокус или нулевой радиус градиента SVG".into(),
                );
            }
            radial(map * Ellipse::new((cx, cy), (radius, radius), 0.), stops)?
        };
        if gradient.valid_for(&layer.kind) {
            Ok(gradient)
        } else {
            Err("К этому слою нельзя применить градиент SVG".into())
        }
    }
}
