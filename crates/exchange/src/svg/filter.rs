//! Single SVG filter primitives with editable Etch equivalents.
use super::{
    Element, Import,
    geometry::{Space, scalar},
    paint::{opacity, rgb, solid},
    style::Style,
};
use etch_core::{
    document::Layer,
    effects::{Blur, Effects, Shadow},
};
use kurbo::Affine;
use svgtypes::{NumberListParser, Paint};

fn radius(node: Element<'_>, space: Space, default: &str) -> Result<f32, String> {
    let source = node.attribute("stdDeviation").unwrap_or(default);
    let mut values = NumberListParser::from(source);
    let mut next = || {
        values
            .next()
            .transpose()
            .map_err(|_| "Неверное размытие SVG")
    };
    let major = next()?.ok_or("Пустое размытие SVG")?;
    let minor = next()?.unwrap_or(major);
    let [xx, xy, yx, yy, _, _] = space.matrix.as_coeffs();
    let sigma = major * xx.hypot(xy);
    if major < 0.
        || minor < 0.
        || next()?.is_some()
        || space.skewed()
        || minor.mul_add(-yx.hypot(yy), sigma).abs() > 0.00001
        || sigma > 0. && sigma <= 0.5
    {
        return Err("Не поддерживается этот радиус размытия SVG".into());
    }
    scalar((sigma - 0.5).max(0.) * 3_f64.sqrt())
}

fn offset(node: Element<'_>, space: Space, layer: &Layer) -> Result<(f32, f32), String> {
    let dx = space.attr(node, "dx", space.width, 2.)?;
    let dy = space.attr(node, "dy", space.height, 2.)?;
    let matrix = Affine::new(
        layer
            .transform
            .inverse()
            .matrix(layer.bounds)
            .map(f64::from),
    ) * space.matrix;
    let [xx, xy, yx, yy, _, _] = matrix.as_coeffs();
    Ok((
        scalar(xx.mul_add(dx, yx * dy))?,
        scalar(xy.mul_add(dx, yy * dy))?,
    ))
}

impl Import<'_> {
    pub(super) fn filter(
        &mut self,
        value: &str,
        space: Space,
        layer: &Layer,
    ) -> Result<Effects, String> {
        let Ok(Paint::FuncIRI(key, None)) = Paint::from_str(value) else {
            return Err("Поддерживаются только локальные ссылки SVG".into());
        };
        let &filter = self
            .by_id
            .get(key)
            .filter(|n| n.tag_name().name() == "filter")
            .ok_or("Неизвестный фильтр SVG")?;
        self.charge(filter.range().len())?;
        let mut children = filter
            .children()
            .filter(resvg::usvg::roxmltree::Node::is_element);
        let node = children.next().ok_or("Пустой фильтр SVG")?;
        if children.next().is_some()
            || node.attribute("in").is_some_and(|s| s != "SourceGraphic")
            || filter
                .attribute("primitiveUnits")
                .is_some_and(|s| s != "userSpaceOnUse")
        {
            return Err("Сложный фильтр SVG пропущен".into());
        }
        let mut effects = Effects::default();
        match node.tag_name().name() {
            "feGaussianBlur" => {
                let blur = Blur {
                    radius: radius(node, space, "0")?,
                    hidden: false,
                };
                if !blur.valid() {
                    return Err("Радиус размытия вне допустимого диапазона".into());
                }
                effects.blur = Some(blur);
            }
            "feDropShadow" => {
                let parent = self.css.resolve(filter, &Style::default())?;
                let style = self.css.resolve(node, &parent)?;
                let color = solid(&style, style.get("flood-color").unwrap_or("black"))?
                    .ok_or("В тени SVG нет цвета")?;
                let (x, y) = offset(node, space, layer)?;
                let shadow = Shadow {
                    x,
                    y,
                    color: rgb(color),
                    opacity: opacity(style.get("flood-opacity"))? * f32::from(color.alpha) / 255.,
                    blur: radius(node, space, "2")?,
                    ..Shadow::default()
                };
                if !shadow.valid() {
                    return Err("Смещение или радиус тени вне допустимого диапазона".into());
                }
                effects.shadows.push(shadow);
            }
            _ => return Err("Этот фильтр SVG не поддерживается".into()),
        }
        Ok(effects)
    }
}
