use super::{
    Tree,
    shape::{hex_color, number},
};
use etch_core::effects::{Blur, Effects, Shadow, Style};
use serde_json::Value;

fn shadow(source: &Value) -> Option<Shadow> {
    let color = &source["color"];
    let result = Shadow {
        style: match source["style"].as_str()? {
            "drop-shadow" => Style::Drop,
            "inner-shadow" => Style::Inner,
            _ => return None,
        },
        x: number(&source["offsetX"])?,
        y: number(&source["offsetY"])?,
        blur: number(&source["blur"])?,
        spread: number(&source["spread"])?,
        color: hex_color(color["color"].as_str()?),
        opacity: color.get("opacity").map_or(Some(1.), number)?,
        hidden: source.get("hidden").map_or(Some(false), Value::as_bool)?,
    };
    result.valid().then_some(result)
}

fn blur(source: &Value) -> Option<Blur> {
    let result = Blur {
        radius: number(&source["value"])?,
        hidden: source.get("hidden").map_or(Some(false), Value::as_bool)?,
    };
    (source["type"] == "layer-blur" && result.valid()).then_some(result)
}

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    pub(super) fn effects(&mut self, id: &str, source: &Value) -> Effects {
        let mut effects = Effects::default();
        if let Some(shadows) = source["shadow"].as_array() {
            for (index, value) in shadows.iter().enumerate() {
                if effects.shadows.len() == Effects::MAX_SHADOWS {
                    self.issue(
                        id,
                        &format!("Оставлены первые {} теней", Effects::MAX_SHADOWS),
                    );
                    break;
                }
                if let Some(parsed) = shadow(value) {
                    effects.shadows.push(parsed);
                } else {
                    self.issue(id, &format!("Не удалось перенести тень №{}", index + 1));
                }
            }
        } else if !source["shadow"].is_null() {
            self.issue(id, "Некорректный список теней");
        }
        if !source["blur"].is_null() {
            effects.blur = blur(&source["blur"]);
            if effects.blur.is_none() {
                self.issue(id, "Не удалось перенести размытие слоя");
            }
        }
        self.report.shadows += effects.shadows.len();
        self.report.blurs += usize::from(effects.blur.is_some());
        effects
    }
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::archive};
    use etch_core::effects::{Blur, Shadow, Style};
    use serde_json::json;

    #[test]
    fn imports_an_ordered_stack_with_independent_visibility_and_layer_blur() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "shadow":[
                    {"style":"inner-shadow","offsetX":-5,"offsetY":2.5,"blur":8,"spread":-2,
                     "hidden":true, "color":{"color":"#acf","opacity":0.3}},
                    {"style":"drop-shadow","offsetX":4,"offsetY":4,"blur":4,"spread":0,
                     "hidden":false, "color":{"color":"#000000","opacity":0.2}}
                ],
                "blur":{"type":"layer-blur","value":2,"hidden":false}
            }),
        );
        let preview = read(input, None).expect("Penpot effects");
        assert_eq!((preview.report.shadows, preview.report.blurs), (2, 1));
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let effects = &preview.document.layer("a").expect("price").effects;
        assert_eq!(
            effects.shadows,
            [
                Shadow {
                    style: Style::Inner,
                    x: -5.,
                    y: 2.5,
                    blur: 8.,
                    spread: -2.,
                    hidden: true,
                    color: "#aaccff".into(),
                    opacity: 0.3
                },
                Shadow::default(),
            ]
        );
        assert_eq!(
            effects.blur,
            Some(Blur {
                radius: 2.,
                hidden: false
            })
        );
    }

    #[test]
    fn reports_only_broken_effects_and_keeps_other_shadows() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "shadow":[
                    {"style":"inner-shadow","offsetX":2,"offsetY":9,"blur":-1,"spread":0,
                     "color":{"color":"#000000"}},
                    {"style":"drop-shadow","offsetX":4,"offsetY":4,"blur":4,"spread":0,
                     "color":{"color":"#000000","opacity":0.2}}
                ],
                "blur":{"type":"layer-blur","value":"oops"},
                "backgroundBlur":{"type":"background-blur","value":2}
            }),
        );
        let preview = read(input, None).expect("partial migration");
        assert_eq!(preview.report.issues.len(), 3);
        assert!(
            preview
                .report
                .issues
                .iter()
                .all(|issue| issue.layer.as_deref() == Some("a"))
        );
        let effects = &preview.document.layer("a").expect("price").effects;
        assert_eq!(effects.shadows, [Shadow::default()]);
        assert_eq!(effects.blur, None);
    }
}
