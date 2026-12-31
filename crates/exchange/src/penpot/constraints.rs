use super::Tree;
use etch_core::{
    constraints::{Horizontal, Vertical},
    document::Layer,
};
use serde_json::Value;

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    pub(super) fn constraints(&mut self, layer: &mut Layer, source: &Value) {
        match source["fixedScroll"] {
            Value::Bool(fixed) => layer.scrolling.fixed = fixed,
            Value::Null => {}
            _ => self.issue(
                &layer.id,
                "Некорректный флаг fixedScroll. При прокрутке слой не закреплён.",
            ),
        }
        layer.constraints_h = match source["constraintsH"].as_str() {
            Some("left") => Horizontal::Left,
            Some("right") => Horizontal::Right,
            Some("leftright") => Horizontal::LeftRight,
            Some("center") => Horizontal::Center,
            Some("scale") => Horizontal::Scale,
            _ => {
                if !source["constraintsH"].is_null() {
                    self.issue(
                        &layer.id,
                        "Неизвестная привязка constraintsH заменена автоматической",
                    );
                }
                Horizontal::Auto
            }
        };
        layer.constraints_v = match source["constraintsV"].as_str() {
            Some("top") => Vertical::Top,
            Some("bottom") => Vertical::Bottom,
            Some("topbottom") => Vertical::TopBottom,
            Some("center") => Vertical::Center,
            Some("scale") => Vertical::Scale,
            _ => {
                if !source["constraintsV"].is_null() {
                    self.issue(
                        &layer.id,
                        "Неизвестная привязка constraintsV заменена автоматической",
                    );
                }
                Vertical::Auto
            }
        };
        match source["proportionLock"] {
            Value::Bool(locked) => layer.proportions.locked = locked,
            Value::Null => {}
            _ => self.issue(
                &layer.id,
                "Некорректное значение proportionLock, пропорции не зафиксированы",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::archive};
    use etch_core::{
        constraints::{Horizontal, Vertical},
        document::Bounds,
        edit::{Operation, Properties},
    };
    use serde_json::json;

    #[test]
    fn fixed_headers_and_footers_keep_their_penpot_flag_and_bad_flags_are_reported() {
        for (raw, expected, issues) in [
            (json!(true), true, 0),
            (json!(false), false, 0),
            (json!("false"), false, 1),
        ] {
            let input = archive(
                1,
                &["a", "b"],
                &json!({"fixedScroll":raw,"constraintsV":"bottom"}),
            );
            let output = read(input, None).expect("board");
            let layer = output.document.layer("a").expect("header");
            assert_eq!(
                serde_json::to_value(layer).expect("fixed")["fixed_scroll"] == true,
                expected
            );
            assert_eq!(layer.constraints_v, Vertical::Bottom);
            assert_eq!(output.report.issues.len(), issues);
            assert!(
                output
                    .report
                    .issues
                    .iter()
                    .all(|issue| issue.layer.as_deref() == Some("a")
                        && issue.reason.contains("fixedScroll"))
            );
        }
    }

    #[test]
    fn imports_both_anchors_and_lock_and_applies_them_when_the_parent_is_resized() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"constraintsH":"leftright","constraintsV":"bottom","proportionLock":true}),
        );
        let preview = read(input, None).expect("import");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let source = preview.document.layer("a").expect("child");
        assert_eq!(source.constraints_h, Horizontal::LeftRight);
        assert_eq!(source.constraints_v, Vertical::Bottom);
        assert!(source.proportions.locked);
        let resized = preview
            .document
            .apply(&[Operation::set(
                "outer".into(),
                Properties {
                    width: Some(280.),
                    height: Some(150.),
                    ..Properties::default()
                },
            )])
            .expect("resize")
            .document;
        assert_eq!(
            resized.layer("a").expect("anchored").bounds,
            Bounds::new(20., 67., 150., 24.)
        );
        assert_eq!(
            resized.layer("b").expect("fixed").bounds,
            preview.document.layer("b").expect("original").bounds
        );
    }

    #[test]
    fn penpot_defaults_remain_automatic_and_unknown_values_are_reported_on_their_layer() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"constraintsH":"diagonal","constraintsV":"topbottom","proportionLock":100}),
        );
        let preview = read(input, None).expect("import");
        let layer = preview.document.layer("a").expect("child");
        assert_eq!(layer.constraints_h, Horizontal::Auto);
        assert_eq!(layer.constraints_v, Vertical::TopBottom);
        assert!(!layer.proportions.locked);
        for key in ["constraintsH", "proportionLock"] {
            assert!(
                preview
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.layer.as_deref() == Some("a") && issue.reason.contains(key))
            );
        }
        let other = preview.document.layer("b").expect("normal");
        assert_eq!(other.constraints_h, Horizontal::Auto);
        assert_eq!(other.constraints_v, Vertical::Auto);
    }
}
