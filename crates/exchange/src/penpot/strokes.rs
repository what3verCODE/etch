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

fn parse(raw: &Value, mut warn: impl FnMut(&str)) -> Result<Stroke, &'static str> {
    if !raw["strokeImage"].is_null() {
        return Err("изображение в обводке не поддерживается");
    }
    if !raw["strokeColorGradient"].is_null() {
        return Err("градиент в обводке не поддерживается");
    }
    let color = raw["strokeColor"].as_str().ok_or("нет сплошного цвета")?;
    let amount = |field: &str| {
        raw.get(field).map_or(Ok(1.), |v| {
            number(v).ok_or("неверная толщина или прозрачность")
        })
    };
    let width = amount("strokeWidth")?;
    if raw["strokePerSide"] == true
        && [
            "strokeWidthTop",
            "strokeWidthRight",
            "strokeWidthBottom",
            "strokeWidthLeft",
        ]
        .iter()
        .any(|&field| number(&raw[field]).is_some_and(|side| side.to_bits() != width.to_bits()))
    {
        warn("Для всех сторон оставлена одна толщина обводки");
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
        color: hex_color(color),
        width,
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
        let Some(list) = strokes.as_array().filter(|v| !v.is_empty()) else {
            return;
        };
        let id = &layer.id;
        if matches!(layer.kind, Kind::Text { .. }) {
            self.issue(id, "Обводка букв пока не поддерживается");
            return;
        }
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
            match parse(raw, |reason| {
                self.issue(id, &format!("Обводка №{slot}. {reason}"));
            }) {
                Ok(stroke) if index == 0 => layer.stroke = stroke,
                Ok(stroke) => layer.additional_strokes.push(stroke),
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
    fn text_strokes_are_reported_instead_of_drawing_a_border_around_the_paragraph() {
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
        assert!(
            label
                .report
                .issues
                .iter()
                .any(|issue| issue.layer.as_deref() == Some("a") && issue.reason.contains("букв")),
            "{:?}",
            label.report.issues
        );
        assert!(label.document.layer("a").expect("text").stroke.width <= 0.);
        let svg=crate::svg::read(r##"<svg width="100" height="40"><text x="0" y="24" stroke="#f00" stroke-width="3">Цена</text></svg>"##.as_bytes(),"Label").expect("svg");
        assert!(
            svg.report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("букв")),
            "{:?}",
            svg.report.issues
        );
        assert!(svg.document.pages[0].layers[0].children()[0].stroke.width <= 0.);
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
        assert_eq!(issues.len(), 6, "{issues:?}");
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
