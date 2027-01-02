//! Независимый выбор одной темы в каждой группе.
use super::{Library, Theme, valid_name};
use std::collections::BTreeSet;

impl Library {
    /// Возвращает выбранные темы в порядке каталога. У старых документов активна только одна.
    #[must_use]
    pub fn active_themes(&self) -> Vec<&str> {
        std::iter::once(self.active.as_str())
            .filter(|name| !name.is_empty())
            .chain(self.additional_active.iter().map(String::as_str))
            .collect()
    }

    /// Проверяет, входит ли тема в действующий выбор.
    #[must_use]
    pub fn is_active(&self, name: &str) -> bool {
        !name.is_empty()
            && (self.active == name || self.additional_active.iter().any(|other| other == name))
    }

    /// Сохраняет явный порядок одной темы. Наборы нескольких групп накладываются в порядке каталога.
    #[must_use]
    pub fn active_sets(&self) -> Vec<String> {
        if let Some(sets) = &self.manual {
            return sets.clone();
        }
        self.merged_sets(
            self.themes
                .iter()
                .filter(|theme| self.is_active(&theme.name)),
        )
    }

    /// Сохраняет общий набор ровно один раз независимо от порядка включения групп.
    fn merged_sets<'a>(&self, mut themes: impl Iterator<Item = &'a Theme>) -> Vec<String> {
        let Some(first) = themes.next() else {
            return Vec::new();
        };
        let Some(second) = themes.next() else {
            return first.sets.clone();
        };
        let selected: BTreeSet<_> = [first, second]
            .into_iter()
            .chain(themes)
            .flat_map(|theme| &theme.sets)
            .collect();
        self.sets
            .iter()
            .filter(|set| selected.contains(&set.name))
            .map(|set| set.name.clone())
            .collect()
    }

    /// Выбирает темы в порядке каталога, заменяя только группу нового варианта.
    fn replacing<'a>(&'a self, next: &'a Theme) -> impl Iterator<Item = &'a Theme> {
        self.themes.iter().filter(move |theme| {
            theme.name == next.name || (theme.group != next.group && self.is_active(&theme.name))
        })
    }

    /// Подставляет один вариант в текущий выбор, оставляя соседние группы без изменений.
    pub(super) fn with_theme(&self, next: &Theme) -> Theme {
        let sets = self.merged_sets(self.replacing(next));
        Theme {
            name: next.name.clone(),
            group: next.group.clone(),
            sets,
        }
    }

    /// Выбор одного варианта заменяет только тему его группы.
    pub(super) fn select_theme(&mut self, name: &str) -> Result<(), String> {
        let next = self
            .themes
            .iter()
            .find(|theme| theme.name == name)
            .ok_or_else(|| format!("unknown theme {name}"))?;
        let names = self
            .replacing(next)
            .map(|theme| theme.name.clone())
            .collect();
        self.select_themes(names)
    }

    /// Приводит выбор к порядку каталога до записи в историю.
    pub(super) fn select_themes(&mut self, names: Vec<String>) -> Result<(), String> {
        if names.len() > self.themes.len() {
            return Err("too many active themes".into());
        }
        let count = names.len();
        let requested: BTreeSet<_> = names.into_iter().collect();
        let ordered: Vec<_> = self
            .themes
            .iter()
            .filter(|theme| requested.contains(&theme.name))
            .map(|theme| theme.name.clone())
            .collect();
        if ordered.len() != count {
            return Err("unknown or duplicate active theme".into());
        }
        let mut ordered = ordered.into_iter();
        self.active = ordered.next().unwrap_or_default();
        self.additional_active = ordered.collect();
        self.manual = self.active.is_empty().then(Vec::new);
        Ok(())
    }

    /// Отвергает неоднозначный выбор до разрешения ссылок и наложения общих наборов.
    pub(super) fn validate_themes(&self) -> Result<(), String> {
        let mut names = BTreeSet::new();
        let mut groups = BTreeSet::new();
        let mut active = Vec::new();
        for theme in &self.themes {
            if !valid_name(&theme.name) || !names.insert(&theme.name) {
                return Err(format!("invalid or duplicate theme {}", theme.name));
            }
            if !theme.group.is_empty() && !valid_name(&theme.group) {
                return Err("invalid theme group".into());
            }
            self.manual_order(&theme.sets)?;
            if self.is_active(&theme.name) {
                if !groups.insert(&theme.group) {
                    return Err(format!("multiple active themes in group {}", theme.group));
                }
                active.push(theme.name.as_str());
            }
        }
        if active != self.active_themes()
            || self.active.is_empty() && !self.additional_active.is_empty()
        {
            return Err("unknown or unordered active themes".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::Document,
        edit::Operation,
        tokens::{Change, Token, Value},
    };
    use serde_json::json;
    use std::sync::Arc;

    /// Две группы задают ссылку и её источник. Один набор включён в обе темы.
    fn grouped() -> Library {
        serde_json::from_value(json!({
            "sets":[
                {"name":"base","tokens":{"gap":{"type":"number","value":4}}},
                {"name":"small","tokens":{"step":{"type":"number","value":6}}},
                {"name":"large","tokens":{"step":{"type":"number","value":9}}},
                {"name":"text","tokens":{
                    "font":{"type":"ref","target":"step","factor":2},
                    "heading":{"type":"typography","family":"Inter","size":{"target":"font"},"weight":400,"line_height":1.1,"tracking":0},
                    "alias":{"type":"ref","target":"heading"}
                }}
            ],
            "themes":[
                {"name":"S","group":"Size","sets":["small","base"]},
                {"name":"L","group":"Size","sets":["large","base"]},
                {"name":"Body","group":"Style","sets":["text","base"]}
            ],
            "active":"S","additional_active":["Body"]
        })).expect("catalog")
    }

    /// Имя и список групп должны проверяться до применения и сериализации.
    #[test]
    fn malformed_catalog_fields_never_disappear_during_a_round_trip() {
        let doc = Document::new(
            "design",
            "Palette",
            vec![crate::document::Page::new("p", "Page")],
        );
        let mut base = serde_json::to_value(doc).expect("document");
        assert!(base.get("tokens").is_none());
        for (field, value) in [
            ("active", json!("Ghost")),
            ("additional_active", json!(["Ghost"])),
            ("themes", json!([{"name":"Blank","sets":[]}])),
            ("manual", json!([])),
            ("retained", json!({"unknown":{"type":"number","value":4.0}})),
            ("reapplied", json!(["Ghost"])),
        ] {
            base["tokens"] = json!({"sets":[],"themes":[],"active":""});
            base["tokens"][field] = value;
            let stored: Document = serde_json::from_value(base.clone()).expect("read");
            assert!(stored.validate().is_err(), "{field}");
            assert_eq!(
                serde_json::to_value(stored).expect("write"),
                base,
                "{field}"
            );
        }
        let mut broken = grouped();
        broken.themes[1].name = "S".into();
        assert!(broken.resolve().is_err());
        for invalid in ["", " ", "malformed\n"] {
            broken.themes[1].name = invalid.into();
            assert!(broken.resolve().is_err());
        }
        let mut wrong = grouped();
        wrong.reapplied.insert("step".into());
        assert!(wrong.resolve().is_err());
    }

    /// Проверяет тип ссылки и доступность всех её производных независимо от порядка ключей.
    #[test]
    fn disabled_dependencies_keep_whole_typography_chains_until_the_group_returns() {
        let mut doc = Document::new(
            "design",
            "Palette",
            vec![crate::document::Page::new("p", "Page")],
        );
        doc.tokens = Arc::new(grouped());
        let visible = doc.tokens.resolve().expect("enabled");
        assert_eq!(doc.tokens.active_sets(), ["base", "small", "text"]);
        assert_eq!(visible.0["font"], Value::Number { value: 12. });
        assert_eq!(visible.0["alias"], visible.0["heading"]);
        let selected = doc
            .apply(&[Operation::SetActiveThemes {
                themes: vec!["Body".into()],
            }])
            .expect("deactivate");
        let off = &selected.document;
        let values = off.tokens.resolve().expect("partial");
        assert_eq!(values.0.keys().collect::<Vec<_>>(), ["gap"]);
        assert_eq!(off.tokens.active_sets(), ["text", "base"]);
        for name in ["step", "font", "heading", "alias"] {
            assert_eq!(off.tokens.retained[name], visible.0[name]);
        }
        let restored = off
            .apply(&[Operation::SetTheme { name: "L".into() }])
            .expect("reconnect");
        assert_eq!(restored.document.tokens.retained.len(), 0);
        let on = restored.document.tokens.resolve().expect("reactivated");
        assert!(
            matches!(on.0["alias"], Value::Typography{size,..} if (size-18.).abs()<f32::EPSILON)
        );
        assert_eq!(
            restored
                .document
                .revert(&restored.inverse)
                .expect("undo")
                .document,
            *off
        );
        assert_eq!(off.revert(&selected.inverse).expect("undo").document, doc);
        let manual = doc
            .apply(&[Operation::SetActiveSets {
                sets: vec!["text".into()],
            }])
            .expect("manual");
        assert_eq!(manual.document.tokens.active_themes().len(), 0);
        assert_eq!(
            manual.document.tokens.resolve().expect("partial").0.len(),
            0
        );
        assert_eq!(manual.document.tokens.retained, visible.0);
    }

    /// Пустой и ошибочный выбор не обозначает произвольную комбинацию.
    #[test]
    fn ambiguous_groups_and_corrupt_saved_selections_are_rejected() {
        let lib = grouped();
        for (primary, extra) in [
            ("", "Body"),
            ("S", "S"),
            ("S", "L"),
            ("Body", "S"),
            ("S", "Missing"),
        ] {
            let mut bad = lib.clone();
            bad.active = primary.into();
            bad.additional_active = vec![extra.into()];
            assert!(bad.resolve().is_err(), "{primary} {extra}");
        }
        for group in [" ".into(), "Size\n".into(), "ю".repeat(129)] {
            let mut bad = lib.clone();
            bad.themes[1].group = group;
            assert!(bad.resolve().is_err());
        }
        let mut valid = lib.clone();
        valid.themes[1].group = "ю".repeat(128);
        valid.resolve().expect("256 bytes");
        for set in ["small", "missing"] {
            let mut bad = lib.clone();
            bad.themes[0].sets.push(set.into());
            assert!(bad.resolve().is_err());
        }
        let mut bad = lib;
        bad.manual = Some(vec![]);
        assert!(bad.resolve().is_err());
    }

    /// Локальное отсутствие объявления допустимо только при корректном источнике в другом наборе.
    #[test]
    fn references_into_disabled_groups_still_reject_unknown_cycles_and_type_errors() {
        let mut lib = grouped();
        lib.active = "Body".into();
        lib.additional_active.clear();
        lib.resolve().expect("valid detached group");
        for value in [
            Token::Ref {
                target: "missing".into(),
                factor: None,
            },
            Token::Ref {
                target: "font".into(),
                factor: None,
            },
            Token::Color {
                value: "#000000".into(),
            },
            Token::Number { value: 0. },
        ] {
            let mut bad = lib.clone();
            for index in [1, 2] {
                bad.sets[index].tokens.insert("step".into(), value.clone());
            }
            assert!(bad.resolve().is_err());
        }
        for set in &mut lib.sets {
            set.tokens.remove("step");
        }
        assert!(lib.resolve().is_err());
    }

    /// Удаление активной темы сохраняет другие группы. Переименование не снимает выбор.
    #[test]
    fn theme_changes_preserve_the_other_groups_and_replay_both_directions() {
        let mut doc = Document::new(
            "design",
            "Palette",
            vec![crate::document::Page::new("p", "Page")],
        );
        doc.tokens = Arc::new(grouped());
        let edit = |current: &Document, change: Change| {
            let next = current
                .apply(&change.operations(current).expect("plan"))
                .expect("apply");
            assert_eq!(
                next.document.revert(&next.inverse).expect("undo").document,
                *current
            );
            next.document
        };
        let mut body = doc.tokens.themes[2].clone();
        body.name = "Article".into();
        let renamed = edit(
            &doc,
            Change::Theme {
                previous: Some("Body".into()),
                theme: body,
                activate: false,
            },
        );
        assert_eq!(renamed.tokens.active_themes(), ["S", "Article"]);
        let other = edit(
            &renamed,
            Change::Theme {
                previous: Some("L".into()),
                theme: renamed.tokens.themes[1].clone(),
                activate: true,
            },
        );
        assert_eq!(other.tokens.active_themes(), ["L", "Article"]);
        for (remove, remain) in [("L", "Article"), ("Article", "L")] {
            let deleted = edit(
                &other,
                Change::DeleteTheme {
                    name: remove.into(),
                },
            );
            assert_eq!(deleted.tokens.active_themes(), [remain]);
        }
    }
}
