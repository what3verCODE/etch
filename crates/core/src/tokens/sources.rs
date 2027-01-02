//! Снимки подключённых справочников и выбор источника токенов документа.
use super::{Library, MAX_SETS, MAX_TOKENS, Resolved, Theme, TokenSet, valid_name};
use crate::document::valid_id;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const MAX_PROVIDERS: usize = 127;

/// Вложенный справочник не содержит ссылок на другие справочники.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Catalog {
    sets: Vec<TokenSet>,
    themes: Vec<Theme>,
    active: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    additional_active: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manual: Option<Vec<String>>,
}

impl Catalog {
    /// Отделяет исходные наборы от временного выбора файла-потребителя.
    fn capture(library: Library) -> Self {
        Self {
            sets: library.sets,
            themes: library.themes,
            active: library.active,
            additional_active: library.additional_active,
            manual: library.manual,
        }
    }

    /// Возвращает независимую копию без состояния других источников.
    fn library(&self) -> Library {
        Library {
            sets: self.sets.clone(),
            themes: self.themes.clone(),
            active: self.active.clone(),
            additional_active: self.additional_active.clone(),
            manual: self.manual.clone(),
            ..Library::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub name: String,
    catalog: Catalog,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct External {
    id: String,
    saved: Catalog,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sources {
    pub local: String,
    pub providers: BTreeMap<String, Provider>,
    /// Имена привязок на собственных страницах библиотек не зависят от выбора потребителя.
    pub(super) qualified: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    external: Option<External>,
}

impl Sources {
    /// ID активного источника в исходном архиве.
    #[must_use]
    pub fn current(&self) -> &str {
        self.external
            .as_ref()
            .map_or(&self.local, |selected| &selected.id)
    }

    /// Проверяет доступные снимки и оставляет отключённые имена доступными для существующих привязок.
    pub(super) fn extend(&self, current: &Library, values: &mut Resolved) -> Result<(), String> {
        if !valid_id(&self.local)
            || !(1..=MAX_PROVIDERS).contains(&self.providers.len())
            || self.qualified.len() > MAX_TOKENS
            || self.qualified.iter().any(|name| !valid_name(name))
        {
            return Err("invalid token sources".into());
        }
        let mut sets = 0;
        let mut tokens = 0;
        if let Some(selected) = &self.external {
            let provider = self
                .providers
                .get(&selected.id)
                .ok_or("unknown token source")?;
            if provider.catalog.sets != current.sets {
                return Err("external token sets are read-only".into());
            }
            let saved = selected.saved.library().declarations()?;
            for (name, value) in saved.0 {
                if self.qualified.contains(&name) {
                    if values.0.insert(name.clone(), value).is_some()
                        || values.1.contains_key(&name)
                    {
                        return Err("ambiguous token source".into());
                    }
                } else if !values.0.contains_key(&name) {
                    values.1.entry(name).or_insert(value);
                }
            }
            include_inactive(values, saved.1);
        }
        for (id, provider) in &self.providers {
            if id == &self.local
                || !valid_id(id)
                || provider.name.trim().is_empty()
                || provider.name.len() > 512
                || provider.catalog.sets.is_empty()
            {
                return Err("invalid token provider".into());
            }
            sets += provider.catalog.sets.len();
            tokens += provider
                .catalog
                .sets
                .iter()
                .map(|set| set.tokens.len())
                .sum::<usize>();
            if sets > MAX_SETS || tokens > MAX_TOKENS {
                return Err("token providers exceed document limits".into());
            }
            let declared = provider.catalog.library().declarations()?;
            include_inactive(values, declared.0);
            include_inactive(values, declared.1);
        }
        Ok(())
    }
}

/// Недоступное в текущем источнике имя сохраняет последнее значение, пока источник не вернётся.
fn include_inactive(values: &mut Resolved, other: BTreeMap<String, super::Value>) {
    for (name, value) in other {
        if !values.0.contains_key(&name) {
            values.1.entry(name).or_insert(value);
        }
    }
}

impl Library {
    /// Связывает локальную палитру с независимыми снимками из того же архива.
    ///
    /// # Errors
    /// Возвращает ошибку для повторяющихся ID, неизвестного источника или повреждённых наборов.
    pub fn with_sources(
        self,
        file: &str,
        choices: Vec<(String, String, Self)>,
        qualified: BTreeSet<String>,
        selected: Option<(String, Self)>,
    ) -> Result<Self, String> {
        let mut providers = BTreeMap::new();
        for (id, name, library) in choices {
            if library.sources.is_some()
                || !library.retained.is_empty()
                || providers
                    .insert(
                        id,
                        Provider {
                            name,
                            catalog: Catalog::capture(library),
                        },
                    )
                    .is_some()
            {
                return Err("invalid or duplicate token provider".into());
            }
        }
        if self.sources.is_some() || !self.retained.is_empty() {
            return Err("expected a local token catalog".into());
        }
        let (mut current, external) = if let Some((id, active)) = selected {
            if active.sources.is_some() || !active.retained.is_empty() {
                return Err("expected an independent source selection".into());
            }
            (
                active,
                Some(External {
                    id,
                    saved: Catalog::capture(self),
                }),
            )
        } else {
            (self, None)
        };
        current.sources = Some(Arc::new(Sources {
            local: file.into(),
            providers,
            qualified,
            external,
        }));
        current.resolve()?;
        Ok(current)
    }

    /// При внешнем источнике разрешены выбор темы и наборов, но не правка самого справочника.
    #[must_use]
    pub fn is_external(&self) -> bool {
        self.sources
            .as_ref()
            .is_some_and(|sources| sources.external.is_some())
    }

    /// Первое переключение запоминает локальный выбор. Повторный вход берёт исходную тему поставщика.
    pub(super) fn switch_source(&self, id: &str) -> Result<Self, String> {
        let sources = self.sources.as_ref().ok_or("no connected token sources")?;
        if id == sources.current() {
            return Ok(self.clone());
        }
        let mut next = sources.as_ref().clone();
        let saved = next.external.take().map_or_else(
            || Catalog::capture(self.clone()),
            |selection| selection.saved,
        );
        let mut library = if id == sources.local {
            saved.library()
        } else {
            let provider = sources.providers.get(id).ok_or("unknown token source")?;
            next.external = Some(External {
                id: id.into(),
                saved,
            });
            provider.catalog.library()
        };
        library.sources = Some(Arc::new(next));
        Ok(library)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::Document,
        edit::Operation,
        tokens::{Binding, Slot, Token, Value},
    };

    /// Исходная палитра и библиотека используют разные имена и одно общее.
    fn example() -> (Library, Library) {
        let mut local = Document::starter().tokens.as_ref().clone();
        local.sets[0]
            .tokens
            .insert("local".into(), Token::Number { value: 111. });
        local.sets[0]
            .tokens
            .insert("fixed".into(), Token::Number { value: 12. });
        let mut external = Document::starter().tokens.as_ref().clone();
        external.sets[1]
            .tokens
            .insert("wide".into(), Token::Number { value: 36. });
        external.active.clear();
        external.manual = Some(vec!["Коралл".into()]);
        (local, external)
    }

    /// Проверяет привязки, видимые только в одном справочнике, и независимость темы страницы библиотеки.
    #[test]
    fn switching_between_manual_sources_preserves_unavailable_bindings_and_local_selection() {
        let (mut local, external) = example();
        local.active.clear();
        local.manual = Some(vec!["Ультрафиолет".into()]);
        let mut doc = Document::starter();
        doc.tokens = Arc::new(
            local
                .with_sources(
                    "owner",
                    vec![("lib".into(), "Palette".into(), external)],
                    ["fixed".into()].into(),
                    None,
                )
                .expect("catalogs"),
        );
        let select = |source: &str| Operation::SetTokenSource {
            source: source.into(),
        };
        assert_eq!(
            doc.tokens.sources.as_ref().expect("book").current(),
            "owner"
        );
        assert!(!doc.tokens.is_external());
        assert!(doc.apply(&[select("missing")]).is_err());
        let attached = doc.apply(&[select("lib")]).expect("external");
        let next = &attached.document;
        assert!(next.tokens.is_external());
        assert_eq!(next.tokens.sources.as_ref().expect("book").current(), "lib");
        assert_eq!(next.tokens.active_sets(), ["Коралл"]);
        let values = next.tokens.resolve().expect("active");
        assert_eq!(values.0["fixed"], Value::Number { value: 12. });
        assert_eq!(values.0["wide"], Value::Number { value: 36. });
        assert_eq!(next.tokens.retained["local"], Value::Number { value: 111. });
        assert!(!next.tokens.retained.contains_key("Акцент"));
        assert!(!next.tokens.retained.contains_key("fixed"));
        assert_eq!(next.revert(&attached.inverse).expect("undo").document, doc);
        assert!(
            next.apply(&[Operation::SetTokens {
                library: Arc::clone(&next.tokens)
            }])
            .is_err()
        );
        let same = next.apply(&[select("lib")]).expect("same");
        assert_eq!(&same.document, next);
        let back = next.apply(&[select("owner")]).expect("return").document;
        assert_eq!(back.tokens.active_sets(), ["Ультрафиолет"]);
        assert_eq!(back.tokens.retained.len(), 1);
        let mut layer = back.layer("buy").expect("button").clone();
        back.tokens
            .resolve()
            .expect("resolve")
            .bind(&mut layer, Slot::Width, &Binding::Token("wide".into()))
            .expect("disabled");
        assert_eq!(layer.bounds.width, 36.);
        let again = back.apply(&[select("lib")]).expect("again").document;
        assert_eq!(&again, next);
    }

    /// Неактивная привязка поставщика не мешает редактировать собственные наборы.
    #[test]
    fn local_edits_keep_layers_bound_only_to_a_disconnected_provider() {
        let (local, external) = example();
        let mut doc = Document::starter();
        doc.tokens = Arc::new(
            local
                .with_sources(
                    "owner",
                    vec![("lib".into(), "Palette".into(), external)],
                    BTreeSet::new(),
                    None,
                )
                .expect("catalogs"),
        );
        let switch = |source: &str| Operation::SetTokenSource {
            source: source.into(),
        };
        let mut bindings = doc.layer("buy").expect("button").bindings.clone();
        bindings.insert(Slot::Width, Binding::Token("wide".into()));
        let bound = doc
            .apply(&[
                switch("lib"),
                Operation::set(
                    "buy".into(),
                    crate::edit::Properties {
                        bindings: Some(bindings),
                        ..crate::edit::Properties::default()
                    },
                ),
                switch("owner"),
            ])
            .expect("bind")
            .document;
        let change = crate::tokens::Change::Token {
            set: bound.tokens.sets[0].name.clone(),
            previous: Some("local".into()),
            name: "local".into(),
            value: Token::Number { value: 222. },
        };
        let wrong_type = crate::tokens::Change::Token {
            set: bound.tokens.sets[0].name.clone(),
            previous: None,
            name: "wide".into(),
            value: Token::Color {
                value: "#000000".into(),
            },
        };
        assert!(wrong_type.operations(&bound).is_err());
        let edited = bound
            .apply(&change.operations(&bound).expect("local edit"))
            .expect("apply")
            .document;
        assert_eq!(edited.tokens.sources, bound.tokens.sources);
        assert_eq!(
            edited.tokens.resolve().expect("resolve").0["local"],
            Value::Number { value: 222. }
        );
        assert_eq!(edited.tokens.retained["wide"], Value::Number { value: 36. });
        let mut without_sources = edited.tokens.as_ref().clone();
        without_sources.sources = None;
        let next = edited
            .apply(&[Operation::SetTokens {
                library: Arc::new(without_sources),
            }])
            .expect("local update")
            .document;
        assert_eq!(next.tokens, edited.tokens);
        let connected = next.apply(&[switch("lib")]).expect("reconnect").document;
        assert_eq!(
            connected.tokens.resolve().expect("resolve").0["wide"],
            Value::Number { value: 36. }
        );
    }

    /// Недействительные ID, подменённый справочник и неоднозначное имя не должны сохраняться.
    #[test]
    fn missing_duplicate_and_forged_source_definitions_are_rejected() {
        let (local, other) = example();
        let choice = || ("lib".into(), "Palette".into(), other.clone());
        let add = |choices| {
            local
                .clone()
                .with_sources("app", choices, BTreeSet::new(), None)
        };
        assert!(add(vec![]).is_err());
        assert!(add(vec![choice(), choice()]).is_err());
        for (id, name) in [
            ("app", "ok"),
            ("bad/id", "ok"),
            ("good", " "),
            ("good", &"z".repeat(513)),
        ] {
            assert!(add(vec![(id.into(), name.into(), other.clone())]).is_err());
        }
        let empty = Library::default();
        assert!(add(vec![("OK".into(), "A".into(), empty)]).is_err());
        let plain = add(vec![choice()]).expect("valid");
        assert!(add(vec![("nested".into(), "B".into(), plain.clone())]).is_err());
        assert!(
            plain
                .clone()
                .with_sources("app", vec![choice()], BTreeSet::new(), None)
                .is_err()
        );
        let mut invalid = local.clone();
        invalid
            .retained
            .insert("x".into(), Value::Number { value: 1. });
        assert!(add(vec![("bad".into(), "B".into(), invalid.clone())]).is_err());
        assert!(
            invalid
                .with_sources("app", vec![choice()], BTreeSet::new(), None)
                .is_err()
        );
        assert!(
            local
                .clone()
                .with_sources("bad/", vec![choice()], BTreeSet::new(), None)
                .is_err()
        );
        assert!(
            local
                .clone()
                .with_sources("app", vec![choice()], [String::new()].into(), None)
                .is_err()
        );
        let activate = |id: &str, source: Library, names| {
            local
                .clone()
                .with_sources("app", vec![choice()], names, Some((id.into(), source)))
        };
        assert!(activate("unknown", other.clone(), BTreeSet::new()).is_err());
        let nested = other
            .clone()
            .with_sources("b", vec![choice()], BTreeSet::new(), None)
            .expect("nested");
        assert!(activate("lib", nested, BTreeSet::new()).is_err());
        let mut stale = other.clone();
        stale
            .retained
            .insert("x".into(), Value::Number { value: 1. });
        assert!(activate("lib", stale, BTreeSet::new()).is_err());
        assert!(activate("lib", local.clone(), BTreeSet::new()).is_err());
        assert!(activate("lib", other.clone(), ["Акцент".into()].into()).is_err());
        assert!(activate("lib", other.clone(), ["fixed".into()].into()).is_ok());
        let doc = Document::starter();
        assert!(
            doc.apply(&[Operation::SetTokens {
                library: Arc::new(plain)
            }])
            .is_err()
        );
        assert!(
            doc.apply(&[Operation::SetTokenSource {
                source: "app".into()
            }])
            .is_err()
        );
    }

    /// Лимиты относятся к сумме всех источников, в том числе выключенных.
    #[test]
    fn provider_budgets_are_shared_and_include_the_exact_limits() {
        let catalog = |count: usize, total: usize| {
            let mut library = Library {
                manual: Some(Vec::new()),
                ..Library::default()
            };
            library.sets = (0..count)
                .map(|i| TokenSet {
                    name: format!("set-{i}"),
                    tokens: BTreeMap::new(),
                })
                .collect();
            library.sets[0].tokens = (0..total)
                .map(|i| (format!("n-{i}"), Token::Number { value: 1. }))
                .collect();
            library
        };
        let add = |provider: Library, limit: usize| {
            let first = catalog(1, 1);
            first.clone().with_sources(
                "app",
                vec![
                    ("a".into(), "a".repeat(512), first),
                    ("b".into(), "B".into(), provider),
                ],
                (0..limit).map(|n| format!("scoped-{n}")).collect(),
                None,
            )
        };
        assert!(add(catalog(MAX_SETS - 1, MAX_TOKENS - 1), MAX_TOKENS).is_ok());
        assert!(matches!(add(catalog(1,MAX_TOKENS),0),Err(error) if error.contains("exceed")));
        assert!(matches!(add(catalog(MAX_SETS,1),0),Err(error) if error.contains("exceed")));
        assert!(add(catalog(1, 1), MAX_TOKENS + 1).is_err());
    }
}
