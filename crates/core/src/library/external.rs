//! Происхождение данных из библиотек, отсутствовавших в момент импорта.
use crate::{component::Attribute, document::valid_id};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_FILES: usize = 128;

/// Исходные ссылки в момент импорта. Они не связывают слой с одноимённым локальным объектом.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExternalInstance {
    pub layer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_slot: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub overrides: BTreeSet<Attribute>,
}

/// Снимок зависимости из исходного архива. В старых файлах известны только ID.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExternalLibrary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    pub used_by: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub token_users: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub instances: BTreeMap<String, ExternalInstance>,
}

/// Проверяет метаданные отложенных ссылок, в том числе в переносимых копиях.
pub fn validate_external(libraries: &BTreeMap<String, ExternalLibrary>) -> Result<(), String> {
    if libraries.len() > MAX_FILES {
        return Err("too many external libraries".into());
    }
    for (id, library) in libraries {
        if !valid_id(id)
            || !(1..=MAX_FILES).contains(&library.used_by.len())
            || library
                .used_by
                .iter()
                .any(|file| !valid_id(file) || file == id)
            || !library.token_users.is_subset(&library.used_by)
            || library
                .name
                .iter()
                .chain(&library.slug)
                .any(|s| s.trim().is_empty() || s.len() > 512)
        {
            return Err("invalid external library metadata".into());
        }
        for (local, source) in &library.instances {
            if !valid_id(local)
                || !valid_id(&source.layer)
                || source
                    .component
                    .iter()
                    .chain(&source.swap_slot)
                    .any(|value| !valid_id(value))
            {
                return Err("invalid external instance reference".into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::Document,
        edit::{Operation, Properties},
        tokens::{Binding, Change, Slot, Token},
    };
    use std::sync::Arc;
    /// Проверяет границы внешних метаданных при обычном открытии документа.
    #[test]
    fn external_metadata_is_bounded_even_when_it_has_no_active_links() {
        let mut doc = Document::starter();
        let pending = ExternalLibrary {
            name: Some("a".repeat(512)),
            slug: Some("b".repeat(512)),
            used_by: (0..MAX_FILES).map(|i| format!("user-{i}")).collect(),
            token_users: ["user-0".into()].into(),
            instances: [(
                "a".into(),
                ExternalInstance {
                    layer: "original".into(),
                    component: Some("main".into()),
                    swap_slot: Some("child".into()),
                    overrides: BTreeSet::new(),
                },
            )]
            .into(),
        };
        doc.external_libraries = Arc::new(
            (0..MAX_FILES)
                .map(|i| (format!("lib-{i}"), pending.clone()))
                .collect(),
        );
        doc.validate().expect("exact limit");
        Arc::make_mut(&mut doc.external_libraries).insert("extra".into(), pending.clone());
        assert!(doc.validate().is_err());
        let check = |id: &str, lib: &ExternalLibrary| {
            let mut item = Document::starter();
            item.external_libraries = Arc::new([(id.to_owned(), lib.clone())].into());
            item.validate()
        };
        assert!(check("wrong/", &pending).is_err());
        assert!(check("user-0", &pending).is_err());
        for key in [
            "name",
            "slug",
            "used_by",
            "token_users",
            "layer",
            "component",
            "swap_slot",
            "local",
            "empty",
            "self",
            "invalid",
        ] {
            let mut invalid = pending.clone();
            match key {
                "name" => invalid.name = Some(" ".into()),
                "slug" => invalid.slug = Some("z".repeat(513)),
                "used_by" => {
                    invalid.used_by.insert("overflow".into());
                }
                "token_users" => {
                    invalid.token_users.insert("other".into());
                }
                "empty" => {
                    invalid.used_by.clear();
                    invalid.token_users.clear();
                }
                "self" => {
                    invalid.used_by = ["ext".into()].into();
                    invalid.token_users.clear();
                }
                "invalid" => {
                    invalid.used_by = ["not-an/id".into()].into();
                    invalid.token_users.clear();
                }
                "local" => {
                    let item = invalid.instances.remove("a").expect("item");
                    invalid.instances.insert(String::new(), item);
                }
                attr => {
                    let item = invalid.instances.get_mut("a").expect("item");
                    match attr {
                        "layer" => item.layer.clear(),
                        "component" => item.component = Some(" ".into()),
                        _ => item.swap_slot = Some("/".into()),
                    }
                }
            }
            assert!(check("ext", &invalid).is_err(), "{key}");
        }
    }

    /// Отложенная ссылка с совпадающим именем не участвует в локальной проекции и переименовании.
    #[test]
    fn unavailable_tokens_validate_their_ids_and_never_resolve_from_a_namesake_local_token() {
        let doc = Document::starter();
        let bind = |library: &str, token: &str| {
            Operation::set(
                "buy".into(),
                Properties {
                    bindings: Some(
                        [(
                            Slot::Width,
                            Binding::Unavailable {
                                library: library.into(),
                                token: token.into(),
                            },
                        )]
                        .into(),
                    ),
                    ..Properties::default()
                },
            )
        };
        assert!(doc.apply(&[bind("bad/id", "Акцент")]).is_err());
        assert!(doc.apply(&[bind("lib", "")]).is_err());
        let locked = Operation::set(
            "buy".into(),
            Properties {
                locked: Some(true),
                ..Properties::default()
            },
        );
        let mut local = doc.tokens.as_ref().clone();
        local.sets[0]
            .tokens
            .insert("local".into(), Token::Number { value: 117. });
        let doc = doc
            .apply(&[
                Operation::SetTokens {
                    library: Arc::new(local),
                },
                bind("lib", "local"),
                locked,
            ])
            .expect("unavailable")
            .document;
        let old = doc.layer("buy").expect("button");
        let mut view = old.clone();
        let reference = &old.bindings[&Slot::Width];
        doc.tokens
            .resolve()
            .expect("catalog")
            .bind(&mut view, Slot::Width, reference)
            .expect("unchanged");
        assert_eq!(&view, old);
        let edits = Change::Token {
            set: doc.tokens.sets[0].name.clone(),
            previous: Some("local".into()),
            name: "new".into(),
            value: Token::Number { value: 119. },
        }
        .operations(&doc)
        .expect("rename own declaration");
        let next = doc.apply(&edits).expect("rename").document;
        assert_eq!(next.layer("buy").expect("unrelated"), old);
    }
}
