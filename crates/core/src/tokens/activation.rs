//! Ручной выбор наборов и сохранение последнего видимого значения привязки.
use super::{Binding, Library, Resolved, Value, rgb, valid_name};
use crate::{
    document::{Document, Layer},
    edit::Operation,
};
use std::{collections::BTreeSet, sync::Arc};

impl Library {
    /// Порядок задаётся расположением наборов в библиотеке независимо от порядка щелчков.
    pub(super) fn manual_order(&self, selected: &[String]) -> Result<Vec<String>, String> {
        if selected.len() > self.sets.len() {
            return Err("too many active token sets".into());
        }
        let names: BTreeSet<_> = selected.iter().collect();
        let ordered: Vec<_> = self
            .sets
            .iter()
            .filter(|set| names.contains(&set.name))
            .map(|set| set.name.clone())
            .collect();
        if ordered.len() != selected.len() {
            return Err("unknown or duplicate active token set".into());
        }
        Ok(ordered)
    }

    /// Разворачивает новую команду до записи истории. Старые события воспроизводятся без пересчёта.
    pub(crate) fn activation(
        &self,
        op: &Operation,
        saved: &BTreeSet<String>,
    ) -> Result<Option<Vec<Operation>>, String> {
        let mut next = match op {
            Operation::SetActiveSets { sets } => {
                let mut next = self.clone();
                next.active.clear();
                next.additional_active.clear();
                next.manual = Some(self.manual_order(sets)?);
                next
            }
            Operation::SetActiveThemes { themes } => {
                let mut next = self.clone();
                next.select_themes(themes.clone())?;
                next
            }
            Operation::SetTheme { name } => {
                let mut next = self.clone();
                next.select_theme(name)?;
                next
            }
            Operation::SetTokenSource { source } => self.switch_source(source)?,
            Operation::SetTokens { library } => {
                if self.is_external()
                    || library.sources.is_some() && self.sources != library.sources
                {
                    return Err("cannot edit token providers".into());
                }
                let mut next = library.as_ref().clone();
                next.sources.clone_from(&self.sources);
                next
            }
            _ => return Ok(None),
        };
        let mut retained = std::mem::take(&mut next.retained);
        let values = next.declarations()?;
        let inactive = &values.1;
        next.reapplied.clear();
        // Свойства из архива остаются в слоях. Для всех копий одного токена достаточно одного имени.
        for token in saved {
            // Изменение в потребителе не применяет заново оформление на страницах поставщика.
            if self
                .sources
                .as_ref()
                .is_some_and(|sources| sources.qualified.contains(token))
            {
                continue;
            }
            if values.0.contains_key(token)
                || self.reapplied.contains(token) && inactive.contains_key(token)
            {
                next.reapplied.insert(token.clone());
            }
        }
        retained.retain(|name, _| inactive.contains_key(name));

        // Запоминаем значение один раз на имя, а не для каждого из тысяч слоёв.
        if !inactive.is_empty() {
            let previous = self.resolve()?;
            for (name, value) in previous.0.into_iter().chain(previous.2) {
                if inactive.contains_key(&name) {
                    retained.insert(name, value);
                }
            }
        }
        next.retained = retained;
        // Обычное переключение не требует копии библиотеки в журнале.
        if matches!(op, Operation::SetTheme { .. })
            && self.manual.is_none()
            && self.additional_active.is_empty()
            && next.additional_active.is_empty()
            && self.reapplied == next.reapplied
            && self.retained == next.retained
        {
            return Ok(None);
        }
        Ok(Some(vec![Operation::SetTokens {
            library: Arc::new(next),
        }]))
    }

    /// Проверяет сохранённые значения при открытии переносимого документа и чтении журнала.
    pub(super) fn restore_values(&self, values: &mut Resolved) -> Result<(), String> {
        for (name, value) in &self.retained {
            let Some(declared) = values.1.get(name) else {
                return Err(format!("retained token is not inactive: {name}"));
            };
            if std::mem::discriminant(declared) != std::mem::discriminant(value) || !value.valid() {
                return Err(format!("invalid retained value for token {name}"));
            }
        }
        for name in &self.reapplied {
            if !matches!(
                values.0.get(name).or_else(|| self.retained.get(name)),
                Some(Value::Color { .. } | Value::Family { .. })
            ) {
                return Err(format!("invalid reapplied token {name}"));
            }
        }
        values.2.clone_from(&self.retained);
        values.3.clone_from(&self.reapplied);
        Ok(())
    }
}

impl Document {
    /// Имена привязок с сохранённым видом зависят только от исходных слоёв.
    pub(crate) fn saved_token_names(&self) -> BTreeSet<String> {
        /// Одно имя учитывается один раз для всех экземпляров и страниц.
        fn collect(layers: &[Arc<Layer>], names: &mut BTreeSet<String>) {
            for layer in layers {
                for binding in layer.bindings.values() {
                    if let Binding::SavedPaint { token, .. } | Binding::SavedFamily { token, .. } =
                        binding
                        && !names.contains(token)
                    {
                        names.insert(token.clone());
                    }
                }
                collect(layer.children(), names);
            }
        }
        let mut names = BTreeSet::new();
        for page in &self.pages {
            collect(&page.layers, &mut names);
        }
        names
    }
}

impl Value {
    /// Проверяет результат вычисления токена независимо от того, прочитан он или вычислен.
    pub(super) fn valid(&self) -> bool {
        match self {
            Self::Color { value } => rgb(value).is_some(),
            Self::Number { value } => value.is_finite(),
            Self::Family { value } => valid_name(value),
            Self::Typography {
                family,
                size,
                weight,
                line_height,
                tracking,
            } => {
                valid_name(family)
                    && (1.0..=1024.).contains(size)
                    && (1..=1000).contains(weight)
                    && (0.1..=100.).contains(line_height)
                    && (-1024.0..=1024.).contains(tracking)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{document::Document, tokens::Token};
    use serde_json::json;

    /// Обе последовательности флажков дают одинаковый результат. Приоритет задаёт библиотека.
    #[test]
    fn manual_sets_always_apply_in_catalog_order() {
        let doc = Document::starter();
        let select = |names: &[&str]| {
            doc.apply(&[Operation::SetActiveSets {
                sets: names.iter().map(|name| (*name).to_owned()).collect(),
            }])
        };
        let forward = select(&["Ультрафиолет", "Коралл"]).expect("both").document;
        let reverse = select(&["Коралл", "Ультрафиолет"]).expect("both").document;
        assert_eq!(reverse, forward);
        assert_eq!(reverse.tokens.active_sets(), ["Ультрафиолет", "Коралл"]);
        assert_eq!(
            reverse.tokens.resolve().expect("resolve").0["Акцент"],
            Value::Color {
                value: "#FFB689".into()
            }
        );
        assert!(select(&["Коралл", "Коралл"]).is_err());
        assert!(select(&["Unknown"]).is_err());
        assert!(
            matches!(select(&["Ультрафиолет", "Коралл", "Unknown"]),Err(reason) if reason.contains("too many"))
        );
        let mut invalid = forward;
        Arc::make_mut(&mut invalid.tokens).manual =
            Some(vec!["Коралл".into(), "Ультрафиолет".into()]);
        assert!(invalid.validate().is_err());
    }

    /// Сохранённые в слое цвет и шрифт нужны до явного применения, а не при каждом возврате к теме.
    #[test]
    fn reactivating_a_saved_color_and_family_differs_from_undo() {
        let mut doc = Document::starter();
        let lib = Arc::make_mut(&mut doc.tokens);
        lib.sets[0].tokens.insert(
            "face".into(),
            Token::Family {
                value: "Inter".into(),
            },
        );
        let operations: Vec<Operation>=serde_json::from_value(json!([
            {"op":"set","id":"headline","fields":{"family":"Roboto","bindings":{"font_family":{"token":"face","when_family":"Inter"}}}},
            {"op":"set","id":"buy","fields":{"fill":"#FF1188","bindings":{"fill":{"token":"Акцент","when_color":"#DEFA70"}}}}
        ])).expect("fields");
        let initial = doc.apply(&operations).expect("bindings").document;
        let check = |doc: &Document, color: &str, expected: &str| {
            let values = doc.tokens.resolve().expect("resolve");
            let title = values
                .apply(&Arc::new(doc.layer("headline").expect("text").clone()))
                .expect("family");
            assert!(
                matches!(&title.kind,crate::document::Kind::Text{family,..} if family==expected)
            );
            assert_eq!(
                values
                    .apply(&Arc::new(doc.layer("buy").expect("button").clone()))
                    .expect("paint")
                    .fill,
                color
            );
        };
        check(&initial, "#FF1188", "Roboto");
        let off = initial
            .apply(&[Operation::SetActiveSets { sets: vec![] }])
            .expect("off");
        check(&off.document, "#FF1188", "Roboto");
        let on = off
            .document
            .apply(&[Operation::SetTheme {
                name: "Ультрафиолет".into(),
            }])
            .expect("on");
        check(&on.document, "#DEFA70", "Inter");
        let disabled = on
            .document
            .apply(&[Operation::SetActiveThemes { themes: vec![] }])
            .expect("off");
        check(&disabled.document, "#DEFA70", "Inter");
        let restored = on.document.revert(&on.inverse).expect("undo");
        assert_eq!(restored.document, off.document);
        check(&restored.document, "#FF1188", "Roboto");
        let same = initial
            .apply(&[Operation::SetTheme {
                name: "Ультрафиолет".into(),
            }])
            .expect("refresh");
        check(&same.document, "#DEFA70", "Inter");
        assert_eq!(
            same.document.revert(&same.inverse).expect("undo").document,
            initial
        );
    }

    /// Проверяет все границы типографики, в том числе внутри сохранённого состояния.
    #[test]
    fn disabled_typography_rejects_out_of_range_fields_even_when_unused() {
        let mut lib:Library = serde_json::from_value(json!({
            "sets":[{"name":"A","tokens":{"heading":{"type":"typography","family":"Inter","size":20,"weight":400,"line_height":1.1,"tracking":0}}}],
            "active":"","manual":[],"themes":[]
        })).expect("fixture");
        let text = |family: &str, size, weight, line_height, tracking| Value::Typography {
            family: family.into(),
            size,
            weight,
            line_height,
            tracking,
        };
        for valid in [
            text("Inter", 1., 1, 0.1, -1024.),
            text("Inter", 1024., 1000, 100., 1024.),
        ] {
            lib.retained.insert("heading".into(), valid);
            lib.resolve().expect("inclusive");
        }
        for invalid in [
            text("", 20., 400, 1., 0.),
            text("Inter", 0., 400, 1., 0.),
            text("Inter", 1025., 400, 1., 0.),
            text("Inter", 20., 0, 1., 0.),
            text("Inter", 20., 1001, 1., 0.),
            text("Inter", 20., 400, 0., 0.),
            text("Inter", 20., 400, 101., 0.),
            text("Inter", 20., 400, 1., -1025.),
            text("Inter", 20., 400, 1., 1025.),
        ] {
            lib.retained.insert("heading".into(), invalid);
            assert!(lib.resolve().is_err());
        }
    }

    /// У документа со старым набором полей не меняется сохранённый формат.
    #[test]
    fn old_libraries_and_manual_selection_have_unambiguous_serialization() {
        let legacy = json!({"active":"One","themes":[{"name":"One","sets":["A"]}],"sets":[{"name":"A","tokens":{}}]});
        let mut library: Library = serde_json::from_value(legacy.clone()).expect("old");
        assert_eq!(library.active_sets(), ["A"]);
        assert_eq!(serde_json::to_value(&library).expect("json"), legacy);
        library.manual = Some(Vec::new());
        assert!(library.resolve().is_err());
        library.active.clear();
        library.resolve().expect("off");
        assert_eq!(
            serde_json::to_value(&library).expect("json")["manual"],
            json!([])
        );
        library.manual = Some(vec!["unknown".into()]);
        assert!(library.resolve().is_err());
        library.manual = Some(vec!["A".into(), "B".into()]);
        assert!(library.resolve().is_err());
        library.manual = Some(Vec::new());
        library.sets.clear();
        library.themes.clear();
        assert!(library.resolve().is_err());
        let doc = Document::new(
            "design",
            "Palette",
            vec![crate::document::Page::new("p", "Page")],
        );
        assert!(
            doc.apply(&[Operation::SetActiveSets { sets: vec![] }])
                .is_err()
        );
        for name in ["", " ", "Unknown"] {
            assert!(
                Document::starter()
                    .apply(&[Operation::SetTheme { name: name.into() }])
                    .is_err()
            );
        }
    }

    /// Отвергает подмену типа, активные, неизвестные и недопустимые значения из файла.
    #[test]
    fn restored_inactive_values_are_checked_against_declarations_and_property_ranges() {
        let mut doc = Document::starter();
        let lib = Arc::make_mut(&mut doc.tokens);
        lib.sets[0]
            .tokens
            .insert("n".into(), Token::Number { value: 4. });
        lib.sets[0].tokens.insert(
            "family".into(),
            Token::Family {
                value: "Inter".into(),
            },
        );
        lib.retained.insert(
            "Акцент".into(),
            Value::Color {
                value: "#FFFFFF".into(),
            },
        );
        assert!(doc.validate().is_err());
        Arc::make_mut(&mut doc.tokens).retained.clear();
        let doc = doc
            .apply(&[Operation::SetActiveSets { sets: vec![] }])
            .expect("disable")
            .document;
        doc.validate().expect("restored");
        for (name, value) in [
            (
                "absent",
                Value::Color {
                    value: "#FFFFFF".into(),
                },
            ),
            (
                "Акцент",
                Value::Color {
                    value: "broken".into(),
                },
            ),
            ("Акцент", Value::Number { value: 42. }),
            ("family", Value::Family { value: " ".into() }),
            (
                "n",
                Value::Number {
                    value: f32::INFINITY,
                },
            ),
        ] {
            let mut corrupted = doc.clone();
            Arc::make_mut(&mut corrupted.tokens)
                .retained
                .insert(name.into(), value);
            assert!(corrupted.validate().is_err(), "{name}");
        }
    }

    /// Отключение по одному сохраняет предыдущие значения и убирает только вновь активные.
    #[test]
    fn partial_switches_preserve_prior_values_and_replay_both_directions() {
        let mut doc = Document::starter();
        let lib = Arc::make_mut(&mut doc.tokens);
        lib.sets[0]
            .tokens
            .insert("n".into(), Token::Number { value: 4. });
        let first = doc
            .apply(&[Operation::SetTheme {
                name: "Коралл".into(),
            }])
            .expect("other")
            .document;
        let switched = first
            .apply(&[Operation::SetActiveSets { sets: vec![] }])
            .expect("disable all");
        let off = switched.document;
        assert_eq!(off.tokens.retained["n"], Value::Number { value: 4. });
        assert_eq!(
            off.tokens.retained["Акцент"],
            Value::Color {
                value: "#FFB689".into()
            }
        );
        let recovered: Document =
            serde_json::from_slice(&serde_json::to_vec(&off).expect("json")).expect("file");
        recovered.validate().expect("reopen");
        let back = recovered.revert(&switched.inverse).expect("undo");
        assert_eq!(back.document, first);
        assert_eq!(
            back.document.revert(&back.inverse).expect("redo").document,
            off
        );
        let reset = off
            .apply(&[Operation::SetTheme {
                name: "Ультрафиолет".into(),
            }])
            .expect("original");
        assert_eq!(reset.document, doc);
    }
}
