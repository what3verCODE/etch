//! Краска SVG в файлах Penpot. У пустых групп SVG есть собственная чёрная заливка.
use super::{
    Tree,
    shape::{first_fill, hex_color, number},
};
use serde_json::Value;
use svgtypes::{Color, Paint};

/// Если стиль не задаёт цвет, WebAssembly использует значение атрибута элемента.
pub(super) fn value(source: &Value) -> Option<&str> {
    let attributes = &source["svgAttrs"];
    let style = attributes["style"]["fill"].as_str().map(str::trim);
    style
        .filter(|&value| value != "none" && !value.is_empty())
        .or_else(|| attributes["fill"].as_str().map(str::trim))
        .or(style)
}

/// Ближайшая группа задаёт заливку только для фигуры без своей краски.
/// Доски и группы сами никогда не наследуют заливку.
pub(super) fn paint<'a>(source: &'a Value, group: Option<&'a Value>) -> &'a Value {
    if let Some(parent) = group
        && matches!(
            source["type"].as_str(),
            Some("path" | "rect" | "circle" | "bool")
        )
        && source["fills"][0].is_null()
        && source["fillColor"].is_null()
        && source["fillImage"].is_null()
        && value(source).is_none_or(|value| value == "inherit")
    {
        parent
    } else {
        source
    }
}

/// Значение в style имеет приоритет над одноимённым атрибутом.
fn opacity(attributes: &Value) -> Result<f32, String> {
    let Some(alpha) = [&attributes["style"], attributes]
        .into_iter()
        .find_map(|attrs| {
            attrs
                .get("fillOpacity")
                .or_else(|| attrs.get("fill-opacity"))
        })
    else {
        return Ok(1.);
    };
    if let Some(value) = alpha.as_str() {
        return crate::svg::opacity(Some(value.trim()));
    }
    number(alpha)
        .filter(|n| n.is_finite())
        .map(|n| n.clamp(0., 1.))
        .ok_or_else(|| "Недопустимая прозрачность SVG".to_owned())
}

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    /// Переносит рассчитанную краску в редактируемое поле слоя. Градиент по ссылке разбирает `gradient::import`.
    pub(super) fn primary_color(&mut self, id: &str, source: &Value) -> (Option<String>, f32) {
        let own = &source["fills"][0];
        let attributes = &source["svgAttrs"];
        if !own.is_null() || !source["fillColor"].is_null() || attributes.is_null() {
            return (
                first_fill(source).map(hex_color),
                number(&own["fillOpacity"]).unwrap_or(1.),
            );
        }
        let Some(value) = value(source).filter(|&color| !matches!(color, "none" | "inherit"))
        else {
            // В WebAssembly даже fill="none" на самой SVG-группе оставляет чёрную краску по умолчанию.
            return (
                (source["type"] == "group").then(|| "#000000".to_owned()),
                1.,
            );
        };
        let opacity = opacity(attributes).unwrap_or_else(|reason| {
            self.issue(id, &reason);
            1.
        });
        if value.starts_with("url(") {
            return (None, opacity);
        }
        let color = match Paint::from_str(value) {
            Ok(Paint::Color(color)) => color,
            _ if value.eq_ignore_ascii_case("currentColor") => Color::black(),
            _ => {
                self.issue(id, "Неизвестный цвет заливки SVG");
                return (None, 1.);
            }
        };
        (
            Some(crate::svg::rgb(color)),
            opacity * (f32::from(color.alpha) / 255.),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::archive};
    use serde_json::json;

    /// Прозрачная краска сохраняет область попадания, отсутствие заливки её убирает.
    #[test]
    fn embedded_svg_colors_preserve_opacity_and_hit_testing() {
        for (attrs, color, alpha, hit) in [
            (json!({"fill":"none"}), "#000000", 0_f32, false),
            (
                json!({"fill":"currentColor","color":"red"}),
                "#000000",
                1.,
                true,
            ),
            (
                json!({"fill":"rgb(22,96,55)","fill-opacity":" 25% "}),
                "#166037",
                0.25,
                true,
            ),
            (json!({"fill":"red","fillOpacity":0}), "#FF0000", 0., true),
            (
                json!({"fill":"#abc8","fillOpacity":"0.5"}),
                "#AABBCC",
                0.5 * (136. / 255.),
                true,
            ),
            (
                json!({"fill":"#00aa5580","fillOpacity":2}),
                "#00AA55",
                128. / 255.,
                true,
            ),
            (
                json!({"fill":"#00aa55","fillOpacity":-1}),
                "#00AA55",
                0.,
                true,
            ),
            (
                json!({"fill":"red","style":{"fill":" "}}),
                "#FF0000",
                1.,
                true,
            ),
        ] {
            let input = archive(1, &["a", "b"], &json!({"fills":[],"svgAttrs":attrs}));
            let preview = read(input, None).expect("color");
            assert!(
                preview.report.issues.is_empty(),
                "{:?}",
                preview.report.issues
            );
            let shape = preview.document.layer("a").expect("shape");
            assert_eq!(shape.fill, color);
            assert_eq!(shape.hits_fill(), hit);
            assert_eq!(shape.fill_opacity.to_bits(), alpha.to_bits());
        }
    }

    /// Проверяемый локальный градиент имеет приоритет над цветом атрибута.
    #[test]
    fn style_gradients_override_attributes_but_not_native_colors() {
        for (native, expected) in [(None, true), (Some("#112233"), false)] {
            let input = archive(
                1,
                &["a", "b"],
                &json!({
                    "fills":[],"fillColor":native,
                    "svgAttrs":{"fill":"red","style":{"fill":"url(#linear)","fillOpacity":0.4}},
                    "svgDefs":{"linear":{"tag":"linearGradient","attrs":{},"content":[
                        {"tag":"stop","attrs":{"offset":0,"stopColor":"#FF0000"}},
                        {"tag":"stop","attrs":{"offset":1,"stopColor":"#0000FF"}}
                    ]}}
                }),
            );
            let preview = read(input, None).expect("gradient");
            assert!(
                preview.report.issues.is_empty(),
                "{:?}",
                preview.report.issues
            );
            let shape = preview.document.layer("a").expect("shape");
            assert_eq!(!shape.gradient.is_none(), expected);
            if expected {
                assert_eq!(shape.fill_opacity.to_bits(), 0.4_f32.to_bits());
            } else {
                assert_eq!(shape.fill, "#112233");
                assert_eq!(shape.fill_opacity.to_bits(), 1_f32.to_bits());
            }
        }
    }

    /// Ссылки вне архива не загружаются, повреждённая краска остаётся в отчёте источника.
    #[test]
    fn invalid_svg_values_warn_on_the_affected_shape() {
        for attrs in [
            json!({"fill":"url(https://example.invalid/a)"}),
            json!({"fill":"url(#missing)"}),
            json!({"fill":"red","fillOpacity":"NaN"}),
            json!({"fill":"red","fillOpacity":{}}),
            json!({"fill":"not-a-color"}),
        ] {
            let input = archive(1, &["a", "b"], &json!({"fills":[],"svgAttrs":attrs}));
            let preview = read(input, None).expect("report");
            assert_eq!(preview.report.issues.len(), 1);
            assert_eq!(preview.report.issues[0].layer.as_deref(), Some("a"));
            assert!(!preview.report.issues[0].reason.contains("example.invalid"));
        }
    }
}
