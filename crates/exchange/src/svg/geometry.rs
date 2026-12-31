//! Resolve SVG lengths and map shape-local geometry into the imported board's coordinates.
use super::{Element, Style};
use etch_core::vector::Vector;
use etch_core::{
    document::{Bounds, Kind, Layer, new_id},
    transform::Transform,
};
use kurbo::{Affine, BezPath, Ellipse, Rect, RoundedRect, Shape};
use num_traits::ToPrimitive as _;
use std::sync::Arc;
use svgtypes::{Align, AspectRatio, Length, LengthUnit, ViewBox};

pub(super) fn scalar(n: f64) -> Result<f32, String> {
    n.to_f32()
        .filter(|v| v.is_finite())
        .ok_or_else(|| "Недопустимая координата SVG".into())
}

pub(super) fn length(source: &str, reference: f64, em: f64) -> Result<f64, String> {
    let value = source.trim().parse::<Length>().map_err(|_| {
        format!(
            "Неизвестный размер SVG «{}»",
            source.chars().take(40).collect::<String>()
        )
    })?;
    let scale = match value.unit {
        LengthUnit::None | LengthUnit::Px => 1.,
        LengthUnit::In => 96.,
        LengthUnit::Cm => 96. / 2.54,
        LengthUnit::Mm => 96. / 25.4,
        LengthUnit::Pt => 96. / 72.,
        LengthUnit::Pc => 16.,
        LengthUnit::Em => em,
        LengthUnit::Ex => em / 2.,
        LengthUnit::Percent => reference / 100.,
    };
    let n = value.number * scale;
    if n.abs() > 100_000_000. || !n.is_finite() {
        return Err("Размер SVG выходит за допустимые пределы".into());
    }
    Ok(n)
}

pub(super) fn transform(source: Option<&str>) -> Result<Affine, String> {
    let Some(source) = source.filter(|s| *s != "none") else {
        return Ok(Affine::IDENTITY);
    };
    let t = source
        .parse::<svgtypes::Transform>()
        .map_err(|_| "Недопустимое преобразование SVG")?;
    let m = Affine::new([t.a, t.b, t.c, t.d, t.e, t.f]);
    if !m.is_finite() {
        return Err("Недопустимая матрица SVG".into());
    }
    Ok(m)
}

fn view_transform(view: ViewBox, width: f64, height: f64, aspect: AspectRatio) -> Affine {
    let mut sx = width / view.w;
    let mut sy = height / view.h;
    if aspect.align != Align::None {
        sx = if aspect.slice { sx.max(sy) } else { sx.min(sy) };
        sy = sx;
    }
    let h = match aspect.align {
        Align::XMidYMin | Align::XMidYMid | Align::XMidYMax => 0.5,
        Align::XMaxYMin | Align::XMaxYMid | Align::XMaxYMax => 1.,
        _ => 0.,
    };
    let v = match aspect.align {
        Align::XMinYMid | Align::XMidYMid | Align::XMaxYMid => 0.5,
        Align::XMinYMax | Align::XMidYMax | Align::XMaxYMax => 1.,
        _ => 0.,
    };
    let offset = (
        (view.w.mul_add(-sx, width)) * h,
        (view.h.mul_add(-sy, height)) * v,
    );
    Affine::translate(offset)
        * Affine::scale_non_uniform(sx, sy)
        * Affine::translate((-view.x, -view.y))
}

#[derive(Clone, Copy)]
pub(super) struct Space {
    pub matrix: Affine,
    pub width: f64,
    pub height: f64,
    pub em: f64,
    pub tracking: f64,
}

/// Independent radii are authored as a cubic path. Restore the rectangle
/// only if its local parameters still reproduce that exact outline.
pub(super) fn corner_source(node: Element<'_>) -> Option<Layer> {
    let values = node
        .attribute("data-etch-corners")?
        .split_ascii_whitespace()
        .take(9)
        .map(str::parse::<f32>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let [x, y, width, height, tl, tr, br, bl] = values.try_into().ok()?;
    let bounds = Bounds::new(x, y, width, height);
    let radii = [tl, tr, br, bl];
    if !bounds.valid() || !radii.into_iter().all(|v| (0.0..=1_000_000.).contains(&v)) {
        return None;
    }
    let mut shape = Layer::new("source", "Corners", Kind::Rectangle, bounds, "#000000");
    shape.radii = Some(radii);
    (node.attribute("d")? == shape.corner_path(bounds, 0.).to_svg()).then_some(shape)
}

impl Space {
    pub fn viewport(node: Element<'_>) -> Result<(Self, Bounds), String> {
        let view = node
            .attribute("viewBox")
            .map(str::parse::<ViewBox>)
            .transpose()
            .map_err(|_| "Недопустимый viewBox SVG")?;
        let root = |name, default| {
            node.attribute(name)
                .map_or(Ok(default), |raw| length(raw, default, 16.))
        };
        let width = root("width", view.map_or(300., |v| v.w))?;
        let height = root("height", view.map_or(150., |v| v.h))?;
        let bounds = Bounds::new(0., 0., scalar(width)?, scalar(height)?);
        if !bounds.valid() {
            return Err("Недопустимый размер доски SVG".into());
        }
        let view = view.unwrap_or_else(|| ViewBox::new(0., 0., width, height));
        let aspect = node
            .attribute("preserveAspectRatio")
            .map(str::parse::<AspectRatio>)
            .transpose()
            .map_err(|_| "Недопустимое соотношение сторон SVG")?
            .unwrap_or_default();
        let matrix =
            transform(node.attribute("transform"))? * view_transform(view, width, height, aspect);
        Ok((
            Self {
                matrix,
                width: view.w,
                height: view.h,
                em: 16.,
                tracking: 0.,
            },
            bounds,
        ))
    }

    pub fn child(mut self, node: Element<'_>) -> Result<Self, String> {
        self.matrix *= transform(node.attribute("transform"))?;
        Ok(self)
    }

    // Inherit the computed lengths. Applying an inherited percentage or em
    // token again would multiply it at every nested group or tspan.
    pub fn typography(mut self, style: &Style<'_>) -> Result<Self, String> {
        if let Some(size) = style.get("font-size") {
            self.em = length(size, self.em, self.em)?;
        }
        if let Some(value) = style.get("letter-spacing") {
            self.tracking = if value == "normal" {
                0.
            } else {
                length(value, self.em, self.em)?
            };
        }
        Ok(self)
    }

    pub fn attr(
        self,
        node: Element<'_>,
        name: &str,
        reference: f64,
        default: f64,
    ) -> Result<f64, String> {
        node.attribute(name)
            .map_or(Ok(default), |raw| length(raw, reference, self.em))
    }

    pub fn rect(self, node: Element<'_>, width: f64, height: f64) -> Result<Rect, String> {
        let x = self.attr(node, "x", self.width, 0.)?;
        let y = self.attr(node, "y", self.height, 0.)?;
        let width = self.attr(node, "width", self.width, width)?;
        let height = self.attr(node, "height", self.height, height)?;
        // from_origin_size would silently turn negative sizes into a reflected box.
        Ok(Rect::new(x, y, x + width, y + height))
    }

    pub fn oval(self, node: Element<'_>) -> Result<Rect, String> {
        let cx = self.attr(node, "cx", self.width, 0.)?;
        let cy = self.attr(node, "cy", self.height, 0.)?;
        let (rx, ry) = if node.tag_name().name() == "circle" {
            let r = self.attr(
                node,
                "r",
                self.width.hypot(self.height) / std::f64::consts::SQRT_2,
                0.,
            )?;
            (r, r)
        } else {
            (
                self.attr(node, "rx", self.width, 0.)?,
                self.attr(node, "ry", self.height, 0.)?,
            )
        };
        Ok(Rect::new(cx - rx, cy - ry, cx + rx, cy + ry))
    }

    pub fn reference(mut self, node: Element<'_>, target: Element<'_>) -> Result<Self, String> {
        let x = self.attr(node, "x", self.width, 0.)?;
        let y = self.attr(node, "y", self.height, 0.)?;
        self.matrix *= Affine::translate((x, y));
        if matches!(target.tag_name().name(), "symbol" | "svg")
            && let Some(raw) = target.attribute("viewBox")
        {
            let view = raw
                .parse::<ViewBox>()
                .map_err(|_| "Недопустимый viewBox шаблона SVG")?;
            let width = self.attr(node, "width", self.width, view.w)?;
            let height = self.attr(node, "height", self.height, view.h)?;
            let aspect = target
                .attribute("preserveAspectRatio")
                .map(str::parse::<AspectRatio>)
                .transpose()
                .map_err(|_| "Недопустимое соотношение сторон шаблона SVG")?
                .unwrap_or_default();
            self.matrix *= view_transform(view, width, height, aspect);
            self.width = view.w;
            self.height = view.h;
        }
        Ok(self)
    }

    pub fn skewed(self) -> bool {
        let [a, b, c, d, _, _] = self.matrix.as_coeffs();
        a.mul_add(c, b * d).abs() > 1e-8 * a.hypot(b) * c.hypot(d)
    }

    fn curve(self, source: &BezPath, even_odd: bool, name: &str) -> Result<Layer, String> {
        let path = Arc::new(Vector::fitted(&(self.matrix * source), even_odd)?);
        let bounds = path.view_box();
        Ok(Layer::new(
            &new_id(),
            name,
            Kind::Path { path },
            bounds,
            "#000000",
        ))
    }

    pub fn path(self, node: Element<'_>, name: &str, even_odd: bool) -> Result<Layer, String> {
        let mut path = BezPath::new();
        match node.tag_name().name() {
            "path" => {
                if let Some(shape) = corner_source(node)
                    && !self.skewed()
                {
                    let [xx, xy, yx, yy, _, _] = self.matrix.as_coeffs();
                    let scale = xx.hypot(xy);
                    if (scale - yx.hypot(yy)).abs() < 1e-6 {
                        let Bounds {
                            x,
                            y,
                            width,
                            height,
                        } = shape.bounds;
                        let rect = Rect::from_origin_size(
                            (f64::from(x), f64::from(y)),
                            (f64::from(width), f64::from(height)),
                        );
                        let mut result = self.layer(rect, Kind::Rectangle, name)?;
                        let scale = scalar(scale)?;
                        result.radii = Some(shape.corner_values().map(|r| r * scale));
                        return Ok(result);
                    }
                }
                let d = node.attribute("d").ok_or("В пути нет данных d")?;
                let vector = Vector::new(d.to_owned(), Bounds::new(0., 0., 1., 1.), even_odd)?;
                return self.curve(vector.outline(), even_odd, name);
            }
            "line" => {
                let x = |key| self.attr(node, key, self.width, 0.);
                let y = |key| self.attr(node, key, self.height, 0.);
                path.move_to((x("x1")?, y("y1")?));
                path.line_to((x("x2")?, y("y2")?));
            }
            _ => {
                let raw = node.attribute("points").ok_or("Нет координат points")?;
                let mut numbers = svgtypes::NumberListParser::from(raw);
                while let Some(x) = numbers.next() {
                    let x = x.map_err(|_| "Недопустимая координата points")?;
                    let y = numbers
                        .next()
                        .ok_or("Неполная пара points")?
                        .map_err(|_| "Недопустимая координата points")?;
                    if path.elements().len() >= 16_383 {
                        return Err("Слишком много точек SVG".into());
                    }
                    if path.elements().is_empty() {
                        path.move_to((x, y));
                    } else {
                        path.line_to((x, y));
                    }
                }
                if node.has_tag_name("polygon") && !path.elements().is_empty() {
                    path.close_path();
                }
            }
        }
        self.curve(&path, even_odd, name)
    }

    pub fn primitive(self, node: Element<'_>, name: &str) -> Result<Option<Layer>, String> {
        let rectangle = node.tag_name().name() == "rect";
        let rect = if rectangle {
            self.rect(node, 0., 0.)?
        } else {
            self.oval(node)?
        };
        if rect.width() < 0. || rect.height() < 0. {
            return Err("Отрицательные размеры фигуры SVG".into());
        }
        if rect.width() == 0. || rect.height() == 0. {
            return Ok(None);
        }
        if !rectangle {
            if self.skewed() {
                return self
                    .curve(&Ellipse::from_rect(rect).to_path(0.01), false, name)
                    .map(Some);
            }
            return self.layer(rect, Kind::Ellipse, name).map(Some);
        }
        let rx = self.attr(
            node,
            "rx",
            self.width,
            self.attr(node, "ry", self.height, 0.)?,
        )?;
        let ry = self.attr(node, "ry", self.height, rx)?;
        if rx < 0. || ry < 0. {
            return Err("Недопустимые размеры прямоугольника SVG".into());
        }
        let rx = rx.min(rect.width() / 2.);
        let ry = ry.min(rect.height() / 2.);
        let [a, b, c, d, _, _] = self.matrix.as_coeffs();
        let radius = a.hypot(b) * rx;
        if self.skewed() || c.hypot(d).mul_add(-ry, radius).abs() > 1e-6 {
            let path = if rx > 0. && ry > 0. {
                let unit = Rect::new(0., 0., rect.width() / rx, rect.height() / ry);
                let rounded = RoundedRect::from_rect(unit, 1.);
                let scale = Affine::scale_non_uniform(rx, ry);
                Affine::translate((rect.x0, rect.y0)) * scale * rounded.to_path(0.0001)
            } else {
                rect.to_path(0.01)
            };
            return self.curve(&path, false, name).map(Some);
        }
        let mut layer = self.layer(rect, Kind::Rectangle, name)?;
        layer.radius = scalar(radius)?;
        Ok(Some(layer))
    }

    pub fn layer(self, rect: Rect, kind: Kind, name: &str) -> Result<Layer, String> {
        let [a, b, c, d, _, _] = self.matrix.as_coeffs();
        let center = self.matrix * rect.center();
        let width = a.hypot(b) * rect.width();
        let height = c.hypot(d) * rect.height();
        let bounds = Bounds::new(
            scalar(center.x - width / 2.)?,
            scalar(center.y - height / 2.)?,
            scalar(width)?,
            scalar(height)?,
        );
        if !bounds.valid() {
            return Err("Недопустимый размер фигуры SVG".into());
        }
        let mut layer = Layer::new(&new_id(), name, kind, bounds, "#000000");
        layer.transform = Transform {
            rotation: scalar(b.atan2(a).to_degrees())?,
            flip_x: false,
            flip_y: self.matrix.determinant().is_sign_negative(),
        };
        Ok(layer)
    }
}
