use super::{
    Tree,
    shape::{hex_color, number},
};
use etch_core::document::{Alignment, Kind, Layer, Pattern, Stroke};
use etch_core::stroke::Cap;
use serde_json::Value;

fn cap(stroke: &Value, field: &str, warn: &mut impl FnMut(&str)) -> Option<Cap> {
    let value = &stroke[field];
    if value.is_null() {
        return None;
    }
    if value.as_str() == Some("none") {
        return Some(Cap::Butt);
    }
    let end = value.as_str().and_then(crate::caps::parse);
    if end.is_none() {
        warn(&format!("Неизвестный наконечник {field} пропущен"));
    }
    end
}

/// У Penpot растровая обводка ссылается на тот же список медиа, что и заливка.
fn picture(
    raw: &Value,
    warn: &mut impl FnMut(&str),
) -> Result<Option<Box<etch_core::stroke::Image>>, &'static str> {
    if raw.is_null() {
        return Ok(None);
    }
    let asset = raw["id"]
        .as_str()
        .ok_or("у изображения нет идентификатора")?;
    let keep_aspect_ratio = match raw["keepAspectRatio"] {
        Value::Bool(value) => value,
        Value::Null => false,
        _ => return Err("некорректный флаг пропорций изображения"),
    };
    if !raw["transform"].is_null() || !raw["crop"].is_null() {
        warn("Кадрирование изображения обводки пропущено");
    }
    Ok(Some(Box::new(etch_core::stroke::Image {
        asset: asset.into(),
        keep_aspect_ratio,
    })))
}

/// В 2.19 определяющими стали сами толщины. В старом формате явное false отключало их.
fn widths(
    raw: &Value,
    base: f32,
    supports_sides: bool,
    warn: &mut impl FnMut(&str),
) -> Result<(f32, Option<etch_core::stroke::Sides>), &'static str> {
    let legacy = match raw.get("strokePerSide") {
        Some(Value::Bool(false)) => return Ok((base, None)),
        Some(Value::Bool(true)) => true,
        None => false,
        Some(_) => return Err("некорректный флаг отдельных сторон"),
    };
    let side = |field: &str| {
        raw.get(field).map_or(Ok(base), |v| {
            number(v)
                .filter(|n| (0.0..=100_000.).contains(n))
                .ok_or("неверная толщина стороны")
        })
    };
    let top = side("strokeWidthTop")?;
    let right = side("strokeWidthRight")?;
    let bottom = side("strokeWidthBottom")?;
    let left = side("strokeWidthLeft")?;
    if !legacy
        && [right, bottom, left]
            .iter()
            .all(|n| n.to_bits() == top.to_bits())
    {
        return Ok((top, None));
    }
    if !supports_sides {
        warn("Разная толщина сторон доступна только у прямоугольников и досок");
        return Ok((base, None));
    }
    Ok((
        top,
        Some(etch_core::stroke::Sides {
            right,
            bottom,
            left,
        }),
    ))
}

fn parse(
    raw: &Value,
    supports_sides: bool,
    mut warn: impl FnMut(&str),
) -> Result<Stroke, &'static str> {
    let image = picture(&raw["strokeImage"], &mut warn)?;
    if image.is_some() && !raw["strokeColorGradient"].is_null() {
        return Err("градиент и изображение в одной обводке");
    }
    let gradient = if raw["strokeColorGradient"].is_null() {
        etch_core::gradient::Gradient::None
    } else {
        super::gradient::native(&raw["strokeColorGradient"]).ok_or("неверный градиент обводки")?
    };
    let color = raw["strokeColor"]
        .as_str()
        .map(hex_color)
        .or_else(|| Some(gradient.ramp()?.stops.first()?.color.clone()))
        .or_else(|| image.as_ref().map(|_| "#000000".into()))
        .ok_or("нет цвета обводки")?;
    let amount = |field: &str| {
        raw.get(field).map_or(Ok(1.), |v| {
            number(v).ok_or("неверная толщина или прозрачность")
        })
    };
    let (width, sides) = widths(raw, amount("strokeWidth")?, supports_sides, &mut warn)?;
    if raw.get("hidden").is_some_and(|field| !field.is_boolean()) {
        return Err("некорректный флаг видимости");
    }
    let mut step = |field: &str| {
        let v = raw.get(field)?;
        let value = number(v).filter(|n| (0.1..=100_000.).contains(n));
        if value.is_none() {
            warn(&format!("Вместо {field} использовано стандартное значение"));
        }
        value
    };
    let pattern = match raw["strokeStyle"].as_str() {
        None | Some("solid" | "none") => Pattern::Solid,
        Some("dashed") => Pattern::Dashed {
            dash: step("strokeDash"),
            gap: step("strokeGap"),
        },
        Some("dotted") => Pattern::Dotted,
        Some("mixed") => Pattern::Mixed,
        _ => {
            warn("Неизвестный стиль заменён сплошной линией");
            Pattern::Solid
        }
    };
    let alignment = match raw["strokeAlignment"].as_str() {
        Some("inner") => Alignment::Inner,
        Some("outer") => Alignment::Outer,
        None | Some("center") => Alignment::Center,
        _ => {
            warn("Неизвестное выравнивание заменено центральным");
            Alignment::Center
        }
    };
    let stroke = Stroke {
        pattern,
        color,
        gradient,
        image,
        width,
        sides,
        glyphs: false,
        opacity: amount("strokeOpacity")?,
        alignment,
        hidden: raw["hidden"] == true || raw["strokeStyle"] == "none",
        round: false,
        cap_start: cap(raw, "strokeCapStart", &mut warn),
        cap_end: cap(raw, "strokeCapEnd", &mut warn),
    };
    stroke
        .valid()
        .then_some(stroke)
        .ok_or("неверный цвет, толщина или прозрачность")
}

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    pub(super) fn strokes(&mut self, layer: &mut Layer, strokes: &Value) {
        let Some(list) = strokes.as_array() else {
            if !strokes.is_null() {
                self.issue(&layer.id, "У слоя неверный формат обводок");
            }
            return;
        };
        if list.is_empty() {
            return;
        }
        let id = &layer.id;
        if !layer.supports_additional_strokes() {
            self.issue(id, "Для этого типа слоя обводки не поддерживаются");
            return;
        }
        if matches!(layer.kind, Kind::Group { .. }) && !layer.combination.is_boolean() {
            self.issue(
                id,
                "Обводки группы сохранены, но не рисуются поверх её содержимого",
            );
        }
        let limit = Stroke::MAX_ADDITIONAL + 1;
        if list.len() > limit {
            self.issue(id, &format!("Переносятся только первые {limit} обводок"));
        }
        for (index, raw) in list.iter().take(limit).enumerate() {
            let slot = index + 1;
            match parse(raw, layer.supports_stroke_sides(), |reason| {
                self.issue(id, &format!("Обводка №{slot}. {reason}"));
            }) {
                Ok(stroke)
                    if stroke
                        .image
                        .as_ref()
                        .is_some_and(|ink| !self.images.contains_key(&ink.asset)) =>
                {
                    self.issue(
                        id,
                        &format!("Обводка №{slot} пропущена — отсутствует изображение"),
                    );
                }
                Ok(mut stroke) => {
                    stroke.glyphs = matches!(layer.kind, Kind::Text { .. });
                    if index == 0 {
                        layer.stroke = stroke;
                    } else {
                        layer.additional_strokes.push(stroke);
                    }
                }
                Err(reason) => self.issue(id, &format!("Обводка №{slot} пропущена — {reason}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::archive};
    use serde_json::json;

    #[test]
    fn penpot_and_svg_text_strokes_target_glyphs_instead_of_the_paragraph_box() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "type":"text","r1":0,"r2":0,"r3":0,"r4":0,
                "content":{"type":"root","children":[{"type":"paragraph","children":[{"text":"Цена","fontSize":15}]}]},
                "strokes":[{"strokeColor":"#f00","strokeWidth":3,"strokeAlignment":"inner"}]
            }),
        );
        let label = read(input, None).expect("label");
        assert!(label.report.issues.is_empty(), "{:?}", label.report.issues);
        let text = label.document.layer("a").expect("text");
        assert!(text.stroke.glyphs);
        assert_eq!(text.stroke.width.to_bits(), 3_f32.to_bits());
        let svg=crate::svg::read(r##"<svg width="100" height="40"><text x="0" y="24" textLength="40" stroke="#f00" stroke-width="3">Цена</text></svg>"##.as_bytes(),"Label").expect("svg");
        assert!(svg.report.issues.is_empty(), "{:?}", svg.report.issues);
        let line = &svg.document.pages[0].layers[0].children()[0].stroke;
        assert!(line.glyphs);
        assert_eq!(line.width.to_bits(), 3_f32.to_bits());
    }

    #[test]
    fn per_side_widths_retain_a_zero_top_and_reject_negative_or_non_numeric_values() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"strokes":[
                {"strokeColor":"#F00","strokeWidth":6,"strokePerSide":true,"strokeWidthTop":0,"strokeWidthLeft":15},
                {"strokeColor":"#00F","strokeWidth":4,"strokePerSide":true,"strokeWidthTop":-1},
                {"strokeColor":"#F00","strokeWidth":2,"strokePerSide":true,"strokeWidthRight":"oops"},
                {"strokeColor":"#112233","strokeWidth":7,"strokePerSide":false,"strokeWidthLeft":6}
            ]}),
        );
        let preview = read(input, None).expect("outlines");
        assert_eq!(
            preview.report.issues.len(),
            2,
            "{:?}",
            preview.report.issues
        );
        let shape = preview.document.layer("a").expect("shape");
        assert_eq!(shape.stroke.widths(), [0., 6., 6., 15.]);
        assert!(shape.stroke.visible());
        assert_eq!(shape.additional_strokes.len(), 1);
        assert_eq!(shape.additional_strokes[0].widths(), [7.; 4]);
    }

    #[test]
    fn side_widths_without_a_legacy_toggle_survive_import_and_reopen() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"strokes":[
                {"strokeColor":"#000000","strokeWidth":5,"strokeAlignment":"inner",
                 "strokeWidthTop":5,"strokeWidthRight":12,"strokeWidthBottom":16,"strokeWidthLeft":3},
                {"strokeColor":"#112233","strokeWidth":4,"strokeWidthTop":0,"strokeWidthRight":1.5},
                {"strokeColor":"#ff0000","strokeWidth":3,"strokeWidthBottom":3,"strokeWidthLeft":3},
                {"strokeColor":"#0077ff","strokeWidth":5,"strokeWidthLeft":-1}
            ]}),
        );
        let preview = read(input, None).expect("2.19 archive");
        assert_eq!(preview.report.issues.len(), 1);
        assert!(preview.report.issues[0].reason.contains("№4"));
        let document: etch_core::document::Document =
            serde_json::from_slice(&serde_json::to_vec(&preview.document).expect("save"))
                .expect("reopen");
        let layer = document.layer("a").expect("shape");
        assert_eq!(layer.stroke.widths(), [5., 12., 16., 3.]);
        assert_eq!(layer.additional_strokes[0].widths(), [0., 1.5, 4., 4.]);
        assert_eq!(layer.additional_strokes[1].widths(), [3.; 4]);
        assert!(layer.additional_strokes[1].sides.is_none());
    }

    #[test]
    fn malformed_stroke_data_warns_before_losing_an_outline() {
        for strokes in [
            json!({"strokeColor":"#000000"}),
            json!([{"strokeColor":"#000000","strokePerSide":"yes","strokeWidthBottom":4}]),
            json!([{"strokeColor":"#000000","strokeWidth":3,"hidden":"false"}]),
        ] {
            let input = archive(1, &["a", "b"], &json!({"strokes":strokes}));
            let preview = read(input, None).expect("preview");
            assert!(
                preview
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.layer.as_deref() == Some("a"))
            );
        }
    }

    #[test]
    fn gradient_strokes_keep_each_ramp_and_their_opacity_without_a_flat_color() {
        let ramp = |kind| {
            json!({
                "type":kind,"startX":0.0,"startY":0.5,"endX":1.0,"endY":0.5,
                "stops":[{"offset":0,"color":"#f00"},{"offset":1,"color":"#00f","opacity":0.25}]
            })
        };
        let input = archive(
            1,
            &["a", "b"],
            &json!({"strokes":[
                {"strokeWidth":3,"strokeColorGradient":ramp("linear"),"strokeOpacity":0.5},
                {"strokeWidth":6,"strokeColorGradient":ramp("radial"),"hidden":true}
            ]}),
        );
        let preview = read(input, None).expect("gradient strokes");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let layer =
            serde_json::to_value(preview.document.layer("a").expect("swatch")).expect("encode");
        assert_eq!(layer["stroke"]["gradient"]["type"], "linear");
        assert_eq!(layer["stroke"]["color"], "#ff0000");
        assert_eq!(layer["stroke"]["opacity"], 0.5);
        let bottom = &layer["additional_strokes"][0];
        assert_eq!(bottom["gradient"]["type"], "radial");
        assert_eq!(bottom["gradient"]["stops"][1]["opacity"], 0.25);
        assert_eq!(bottom["hidden"], true);
    }

    #[test]
    fn stacked_strokes_skip_unsupported_paints_without_discarding_lower_lines() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"strokes":[
                {"strokeImage":{"id":"unsupported"},"strokeWidth":12},
                {"strokeColorGradient":{"type":"linear"},"strokeWidth":10},
                {"strokeColor":"#xz1","strokeWidth":8},
                {"strokeColor":"#fff","strokeWidth":-3},
                {"strokeColor":"#123","strokeWidth":5,"strokeStyle":"dashed","strokeDash":0,"strokeGap":4},
                {"strokeColor":"#456","strokeWidth":6,"strokePerSide":true,"strokeWidthTop":6,"strokeWidthRight":4},
                {"strokeColor":"#789","strokeWidth":9}
            ]}),
        );
        let preview = read(input, None).expect("other outlines must survive");
        let issues = &preview.report.issues;
        assert_eq!(issues.len(), 5, "{issues:?}");
        for (i, issue) in issues.iter().enumerate() {
            assert_eq!(issue.layer.as_deref(), Some("a"));
            assert!(issue.reason.contains(&(i + 1).to_string()), "{issue:?}");
        }
        assert!(issues[0].reason.contains("изображени"));
        assert!(issues[1].reason.contains("градиент"));
        let layer =
            serde_json::to_value(preview.document.layer("a").expect("swatch")).expect("encode");
        let lower = layer["additional_strokes"]
            .as_array()
            .expect("surviving strokes");
        assert_eq!(lower.len(), 3);
        assert!(lower[0]["pattern"]["dash"].is_null());
        assert_eq!(lower[0]["pattern"]["gap"], 4.);
        assert_eq!(
            lower[1]["sides"],
            json!({"right":4.0,"bottom":6.0,"left":6.0})
        );
        assert_eq!(lower[2]["color"], "#778899");
        let many = json!({"strokes":vec![json!({"strokeColor":"#ace","strokeWidth":1});18]});
        let bounded = read(archive(1, &["a", "b"], &many), None).expect("bounded");
        let layer =
            serde_json::to_value(bounded.document.layer("a").expect("swatch")).expect("encode");
        assert_eq!(
            layer["additional_strokes"]
                .as_array()
                .expect("limited")
                .len(),
            15
        );
        assert_eq!(bounded.report.issues.len(), 1);
        assert!(bounded.report.issues[0].reason.contains("16"));
    }

    #[test]
    fn stacked_strokes_keep_their_order_hidden_flag_caps_and_spacing_through_a_copy() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "type":"path","content":"M240 99 H310","fills":[],"r1":0,"r2":0,"r3":0,"r4":0,
                "strokes":[
                    {"strokeColor":"#f90","strokeAlignment":"inner","strokeWidth":1,"hidden":true},
                    {"strokeColor":"#fff","strokeAlignment":"center","strokeWidth":3,"strokeStyle":"dashed",
                        "strokeDash":6,"strokeGap":4,"strokeCapStart":"square","strokeCapEnd":"triangle-arrow"},
                    {"strokeColor":"#123","strokeAlignment":"outer","strokeOpacity":0.5,"strokeWidth":8,"strokeStyle":"mixed"}
                ]
            }),
        );
        let preview = read(input, None).expect("decorated line");
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?}",
            preview.report.issues
        );
        let dir = tempfile::tempdir().expect("destination");
        let path = dir.path().join("decoration.etch");
        crate::portable::save(&preview.document, &path).expect("save");
        let copy = crate::portable::read(std::fs::File::open(path).expect("copy")).expect("reopen");
        let layer = serde_json::to_value(copy.document.layer("a").expect("line")).expect("encode");
        assert_eq!(layer["stroke"]["color"], "#ff9900");
        assert_eq!(layer["stroke"]["alignment"], "inner");
        assert_eq!(layer["stroke"]["hidden"], true);
        let under = &layer["additional_strokes"];
        assert_eq!(under.as_array().expect("lower strokes").len(), 2);
        assert_eq!(
            under[0]["pattern"],
            json!({"type":"dashed","dash":6.,"gap":4.})
        );
        assert_eq!(under[0]["cap_start"], "square");
        assert_eq!(under[0]["cap_end"], "triangle_arrow");
        assert_eq!(under[1]["color"], "#112233");
        assert_eq!(under[1]["alignment"], "outer");
        assert_eq!(under[1]["width"], 8.);
        assert_eq!(under[1]["opacity"], 0.5);
        assert_eq!(under[1]["pattern"]["type"], "mixed");
    }
}
