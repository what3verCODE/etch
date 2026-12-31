//! Token edits become ordinary document operations so the server owns validation and undo.
use super::{Binding, Library, Slot, Term, Theme, Token, TokenSet};
use crate::{
    document::{Document, Layer},
    edit::{Operation, Properties},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub enum Change {
    Token {
        set: String,
        previous: Option<String>,
        name: String,
        value: Token,
    },
    Set {
        previous: Option<String>,
        name: String,
        enabled: bool,
    },
    Theme {
        previous: Option<String>,
        theme: Theme,
        activate: bool,
    },
    DeleteToken {
        set: String,
        name: String,
    },
    DeleteSet {
        name: String,
    },
    DeleteTheme {
        name: String,
    },
}

impl Change {
    /// # Errors
    /// Rejects ambiguous names and unresolved references.
    pub fn operations(self, document: &Document) -> Result<Vec<Operation>, String> {
        let mut library = document.tokens.as_ref().clone();
        let mut operations = Vec::new();
        let mut rename = None;
        let removing = matches!(self, Self::DeleteToken { .. } | Self::DeleteSet { .. });
        match self {
            Self::DeleteToken { set, name } => {
                let selected = library
                    .sets
                    .iter_mut()
                    .find(|item| item.name == set)
                    .ok_or("Набор не найден")?;
                selected.tokens.remove(&name).ok_or("Токен не найден")?;
            }
            Self::DeleteSet { name } => {
                let index = library
                    .sets
                    .iter()
                    .position(|set| set.name == name)
                    .ok_or("Набор не найден")?;
                library.sets.remove(index);
                for theme in &mut library.themes {
                    theme.sets.retain(|set| set != &name);
                }
            }
            Self::DeleteTheme { name } => library.remove_theme(&name)?,
            Self::Set {
                previous,
                name,
                enabled,
            } => library.put_set(previous.as_deref(), name, enabled)?,
            Self::Theme {
                previous,
                theme,
                activate,
            } => library.put_theme(previous.as_deref(), theme, activate)?,
            Self::Token {
                set,
                previous,
                name,
                value,
            } => {
                if library.sets.is_empty() && previous.is_none() {
                    library.create_set(set.clone(), true)?;
                }
                library.put_token(&set, previous.as_deref(), &name, value)?;
                library.check_hidden_token(&set, &name)?;
                if let Some(old) = previous
                    && old != name
                {
                    for page in &document.pages {
                        rename_bindings(&page.layers, &old, &name, false, &mut operations)?;
                    }
                    rename = Some((old, Binding::Token(name)));
                }
            }
        }
        if library == *document.tokens {
            return Ok(Vec::new());
        }
        if removing {
            library.check_remaining_references(&document.tokens)?;
        }
        library.check_layers(document, rename.as_ref())?;
        operations.push(Operation::SetTokens {
            library: Arc::new(library),
        });
        Ok(operations)
    }
}

impl Library {
    // Theme resolution covers every visible declaration. A disabled or entirely
    // shadowed token still needs a type and cycle check before it can be saved.
    fn check_hidden_token(&self, set: &str, name: &str) -> Result<(), String> {
        let owners: BTreeSet<_> = self
            .sets
            .iter()
            .filter(|item| item.tokens.contains_key(name))
            .map(|set| set.name.as_str())
            .collect();
        if self.themes.iter().any(|theme| {
            theme
                .sets
                .iter()
                .rev()
                .map(String::as_str)
                .find(|candidate| owners.contains(candidate))
                == Some(set)
        }) {
            return Ok(());
        }
        let selected = self
            .sets
            .iter()
            .find(|item| item.name == set)
            .ok_or("Набор не найден")?;
        let entries = self
            .sets
            .iter()
            .chain(std::iter::once(selected))
            .flat_map(|item| {
                item.tokens
                    .iter()
                    .map(|(name, token)| (name.as_str(), token))
            })
            .collect();
        super::Resolved::default()
            .evaluate(name, &entries, 0)
            .map(drop)
    }

    fn check_remaining_references(&self, before: &Self) -> Result<(), String> {
        let mut removed: BTreeSet<_> = before
            .sets
            .iter()
            .flat_map(|item| item.tokens.keys().map(String::as_str))
            .collect();
        for set in &self.sets {
            for name in set.tokens.keys() {
                removed.remove(name.as_str());
            }
        }
        if removed.is_empty() {
            return Ok(());
        }
        for set in &self.sets {
            for (name, token) in &set.tokens {
                if let Some(target) = token
                    .targets()
                    .into_iter()
                    .flatten()
                    .find(|target| removed.contains(target))
                {
                    return Err(format!(
                        "Токен «{name}» в наборе «{}» ссылается на «{target}»",
                        set.name
                    ));
                }
            }
        }
        Ok(())
    }

    fn remove_theme(&mut self, name: &str) -> Result<(), String> {
        let index = self
            .themes
            .iter()
            .position(|theme| theme.name == name)
            .ok_or("Тема не найдена")?;
        self.themes.remove(index);
        if self.active == name {
            if let Some(first) = self.themes.first() {
                self.active.clone_from(&first.name);
            } else if self.sets.is_empty() {
                self.active.clear();
            } else {
                return Err("Создай другую тему перед удалением последней".into());
            }
        }
        Ok(())
    }

    // An imported theme may already be incomplete. Reject newly broken bindings
    // without preventing unrelated edits to the rest of the library.
    fn check_layers(
        &self,
        doc: &Document,
        rename: Option<&(String, Binding)>,
    ) -> Result<(), String> {
        type Uses<'a> = BTreeMap<(Slot, &'a str), (&'a Layer, &'a Binding)>;
        fn collect<'a>(layers: &'a [Arc<Layer>], used: &mut Uses<'a>) {
            for layer in layers {
                for (&slot, binding) in &layer.bindings {
                    if let crate::component::Component::Instance { overrides, .. } =
                        &layer.component
                        && !overrides.contains(&crate::component::Attribute::for_slot(slot))
                    {
                        continue;
                    }
                    used.entry((slot, binding.name()))
                        .or_insert((layer, binding));
                }
                collect(layer.children(), used);
            }
        }
        let mut used = Uses::new();
        for page in &doc.pages {
            collect(&page.layers, &mut used);
        }
        // The binding rules depend on the slot, so a single scratch layer per
        // slot is enough even when thousands of layers share the same tokens.
        let mut probes = BTreeMap::new();
        self.resolve_with(|theme, values| {
            let previous = std::cell::LazyCell::new(|| {
                doc.tokens
                    .themes
                    .iter()
                    .find(|old| old.name == theme.name)
                    .map(|old| {
                        old.resolve(
                            &doc.tokens
                                .sets
                                .iter()
                                .map(|set| (&set.name, &set.tokens))
                                .collect(),
                        )
                    })
                    .transpose()
            });
            for (&(slot, name), &(layer, old)) in &used {
                let binding = rename
                    .filter(|(before, _)| before == name)
                    .map_or(old, |(_, new)| new);
                let probe = probes.entry(slot).or_insert_with(|| layer.clone());
                if values.bind(probe, slot, binding).is_ok() {
                    continue;
                }
                if theme.name != self.active
                    && let Some(before) = previous.as_ref().map_err(Clone::clone)?
                    && before.bind(probe, slot, old).is_err()
                {
                    continue;
                }
                return Err(format!(
                    "В теме «{}» токен «{}» недоступен или не подходит слою «{}»",
                    theme.name,
                    binding.name(),
                    layer.name
                ));
            }
            Ok(())
        })
        .map(drop)
    }

    fn put_set(
        &mut self,
        previous: Option<&str>,
        name: String,
        enabled: bool,
    ) -> Result<(), String> {
        let Some(old) = previous else {
            return self.create_set(name, enabled);
        };
        if old != name && self.sets.iter().any(|set| set.name == name) {
            return Err(format!("Набор «{name}» уже существует"));
        }
        let set = self
            .sets
            .iter_mut()
            .find(|set| set.name == old)
            .ok_or("Набор не найден")?;
        set.name.clone_from(&name);
        for theme in &mut self.themes {
            if let Some(position) = theme.sets.iter().position(|set| set == old) {
                if theme.name == self.active && !enabled {
                    theme.sets.remove(position);
                } else {
                    theme.sets[position].clone_from(&name);
                }
            } else if theme.name == self.active && enabled {
                theme.sets.push(name.clone());
            }
        }
        Ok(())
    }

    fn put_theme(
        &mut self,
        previous: Option<&str>,
        theme: Theme,
        activate: bool,
    ) -> Result<(), String> {
        if previous != Some(theme.name.as_str())
            && self.themes.iter().any(|item| item.name == theme.name)
        {
            return Err(format!("Тема «{}» уже существует", theme.name));
        }
        if activate || self.themes.is_empty() || previous == Some(self.active.as_str()) {
            self.active.clone_from(&theme.name);
        }
        if let Some(old) = previous {
            let selected = self
                .themes
                .iter_mut()
                .find(|item| item.name == old)
                .ok_or("Тема не найдена")?;
            *selected = theme;
        } else {
            self.themes.push(theme);
        }
        Ok(())
    }

    fn put_token(
        &mut self,
        set: &str,
        previous: Option<&str>,
        name: &str,
        value: Token,
    ) -> Result<(), String> {
        let selected = self
            .sets
            .iter()
            .position(|item| item.name == set)
            .ok_or("Набор не найден")?;
        if let Some(old) = previous {
            if !self.sets[selected].tokens.contains_key(old) {
                return Err("Исходный токен не найден".into());
            }
            if old != name {
                if let Some(other) = self.sets.iter().find(|item| item.tokens.contains_key(name)) {
                    return Err(format!("В наборе «{}» уже есть токен «{name}»", other.name));
                }
                for item in &mut self.sets {
                    if let Some(entry) = item.tokens.remove(old) {
                        item.tokens.insert(name.to_owned(), entry);
                    }
                    for token in item.tokens.values_mut() {
                        token.map_references(|target| {
                            if target == old {
                                name.clone_into(target);
                            }
                        });
                    }
                }
            }
        } else if self.sets[selected].tokens.contains_key(name) {
            return Err(format!("В наборе «{set}» уже есть токен «{name}»"));
        }
        self.sets[selected].tokens.insert(name.to_owned(), value);
        Ok(())
    }

    fn create_set(&mut self, name: String, enabled: bool) -> Result<(), String> {
        if self.sets.iter().any(|set| set.name == name) {
            return Err(format!("Набор «{name}» уже существует"));
        }
        if self.themes.is_empty() {
            self.active = String::from("Основная");
            self.themes.push(Theme {
                name: self.active.clone(),
                sets: Vec::new(),
            });
        }
        if enabled
            && let Some(theme) = self
                .themes
                .iter_mut()
                .find(|theme| theme.name == self.active)
        {
            theme.sets.push(name.clone());
        }
        self.sets.push(TokenSet {
            name,
            tokens: BTreeMap::new(),
        });
        Ok(())
    }
}

impl Token {
    const fn targets(&self) -> [Option<&str>; 5] {
        const fn reference<T>(term: &Term<T>) -> Option<&str> {
            if let Term::Ref { target } = term {
                Some(target.as_str())
            } else {
                None
            }
        }
        match self {
            Self::Ref { target, .. } => [Some(target.as_str()), None, None, None, None],
            Self::Typography {
                family,
                size,
                weight,
                line_height,
                tracking,
            } => [
                reference(family),
                reference(size),
                reference(weight),
                reference(line_height),
                reference(tracking),
            ],
            _ => [None; 5],
        }
    }

    /// Visit each alias, including references inside a typography token.
    pub fn map_references(&mut self, mut visit: impl FnMut(&mut String)) {
        match self {
            Self::Ref { target, .. } => visit(target),
            Self::Typography {
                family,
                size,
                weight,
                line_height,
                tracking,
            } => {
                if let Term::Ref { target } = family {
                    visit(target);
                }
                for term in [size, weight, line_height, tracking] {
                    if let Term::Ref { target } = term {
                        visit(target);
                    }
                }
            }
            _ => {}
        }
    }
}

fn rename_bindings(
    layers: &[Arc<Layer>],
    old: &str,
    name: &str,
    locked: bool,
    ops: &mut Vec<Operation>,
) -> Result<(), String> {
    for layer in layers {
        let locked = locked || layer.locked;
        if layer.bindings.values().any(|binding| binding.name() == old) {
            if locked {
                return Err(format!(
                    "Сначала разблокируй слой «{}» и его родителей",
                    layer.name
                ));
            }
            if ops.len() >= 4095 {
                return Err("Переименование затрагивает больше 4095 слоёв".into());
            }
            let mut bindings = layer.bindings.clone();
            for binding in bindings.values_mut() {
                let (Binding::Token(token)
                | Binding::SavedPaint { token, .. }
                | Binding::SavedFamily { token, .. }) = binding;
                if token == old {
                    name.clone_into(token);
                }
            }
            ops.push(Operation::set(
                layer.id.clone(),
                Properties {
                    bindings: Some(bindings),
                    // This renames a reference without turning inheritance into a local override.
                    component: layer.component.source().map(|_| layer.component.clone()),
                    ..Properties::default()
                },
            ));
        }
        rename_bindings(layer.children(), old, name, locked, ops)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Page;

    fn blank() -> Document {
        Document::new("design", "Palette", vec![Page::new("page", "Page")])
    }

    fn color(set: &str, previous: Option<&str>, name: &str, value: &str) -> Change {
        Change::Token {
            set: set.into(),
            previous: previous.map(str::to_owned),
            name: name.into(),
            value: Token::Color {
                value: value.into(),
            },
        }
    }

    #[test]
    fn inactive_sets_cannot_gain_broken_aliases_or_lose_their_last_referenced_definition() {
        let init=serde_json::from_value::<Operation>(serde_json::json!({"op":"set_tokens","library":{
            "sets":[{"name":"Base","tokens":{"unit":{"type":"number","value":12},"accent":{"type":"color","value":"#002255"}}},
                {"name":"Draft","tokens":{"double":{"type":"ref","target":"unit","factor":2}}}],
            "themes":[{"name":"Default","sets":["Base"]}],"active":"Default"
        }})).expect("fixture");
        let doc = blank().apply(&[init]).expect("init").document;
        let next = |target: &str, factor: Option<f32>| Change::Token {
            set: "Draft".into(),
            previous: Some("double".into()),
            name: "double".into(),
            value: Token::Ref {
                target: target.into(),
                factor,
            },
        };
        assert!(next("missing", None).operations(&doc).is_err());
        assert!(next("double", None).operations(&doc).is_err());
        assert!(next("accent", Some(3.)).operations(&doc).is_err());
        assert!(next("unit", Some(3.)).operations(&doc).is_ok());
        assert!(
            Change::DeleteToken {
                set: "Base".into(),
                name: "unit".into()
            }
            .operations(&doc)
            .is_err()
        );
    }

    #[test]
    fn renaming_typography_inputs_updates_compound_terms_and_keeps_alias_factors() {
        let init=serde_json::from_value::<Operation>(serde_json::json!({"op":"set_tokens","library":{
            "sets":[{"name":"Base","tokens":{
                "unit":{"type":"number","value":10},"face":{"type":"family","value":"Inter"},
                "size":{"type":"ref","target":"unit","factor":1.5},
                "title":{"type":"typography","family":{"target":"face"},"size":{"target":"size"},"weight":400,"line_height":1.4,"tracking":{"target":"unit"}}
            }}],"themes":[{"name":"Day","sets":["Base"]}],"active":"Day"
        }})).expect("fixture");
        let doc = blank().apply(&[init]).expect("init").document;
        let change = |old: &str, name: &str, value| Change::Token {
            set: "Base".into(),
            previous: Some(old.into()),
            name: name.into(),
            value,
        };
        let step = change("unit", "step", Token::Number { value: 12. });
        let family = change(
            "face",
            "font",
            Token::Family {
                value: "Lato".into(),
            },
        );
        let doc = doc
            .apply(&step.operations(&doc).expect("step"))
            .expect("rename unit")
            .document;
        let doc = doc
            .apply(&family.operations(&doc).expect("font"))
            .expect("rename family")
            .document;
        let value = &doc.tokens.resolve().expect("resolve").0["title"];
        assert!(
            matches!(value,crate::tokens::Value::Typography{family,size,tracking,..}
            if family=="Lato" && (*size-18.).abs()<f32::EPSILON && (*tracking-12.).abs()<f32::EPSILON)
        );
    }

    #[test]
    fn a_dormant_themes_bound_colors_cannot_be_replaced_with_numbers() {
        let mut doc = Document::starter();
        let replace = || Change::Token {
            set: "Коралл".into(),
            previous: Some("Акцент".into()),
            name: "Акцент".into(),
            value: Token::Number { value: 5. },
        };
        assert!(replace().operations(&doc).is_err());
        let lib = Arc::make_mut(&mut doc.tokens);
        lib.sets.push(super::TokenSet {
            name: "Base".into(),
            tokens: [("Акцент".into(), Token::Number { value: 8. })].into(),
        });
        lib.themes[1].sets.insert(0, "Base".into());
        let remove = Change::DeleteToken {
            set: "Коралл".into(),
            name: "Акцент".into(),
        };
        assert!(remove.operations(&doc).is_err());
        // An imported theme with an existing incompatible color stays editable.
        Arc::make_mut(&mut doc.tokens).sets[1]
            .tokens
            .remove("Акцент");
        assert!(
            color("Base", None, "draft", "#FFF111")
                .operations(&doc)
                .is_ok()
        );
        assert!(
            color("Base", Some("Акцент"), "Акцент", "#992299")
                .operations(&doc)
                .is_ok()
        );
    }

    #[test]
    fn deletion_respects_aliases_active_and_inactive_layer_bindings_and_set_fallbacks() {
        let doc = Document::starter();
        let remove = |set: &str, name: &str| Change::DeleteToken {
            set: set.into(),
            name: name.into(),
        };
        assert!(remove("Ультрафиолет", "Акцент").operations(&doc).is_err());
        assert!(remove("Коралл", "Акцент").operations(&doc).is_err());
        assert!(
            Change::DeleteSet {
                name: "Коралл".into()
            }
            .operations(&doc)
            .is_err()
        );
        let mut doc = doc;
        let lib = Arc::make_mut(&mut doc.tokens);
        lib.themes[1].sets.insert(0, String::from("Ультрафиолет"));
        let reduced = doc
            .apply(
                &remove("Коралл", "Акцент")
                    .operations(&doc)
                    .expect("fallback exists"),
            )
            .expect("remove override");
        assert_eq!(
            reduced
                .document
                .revert(&reduced.inverse)
                .expect("undo")
                .document,
            doc
        );
        let reduced = doc
            .apply(
                &Change::DeleteSet {
                    name: "Коралл".into(),
                }
                .operations(&doc)
                .expect("delete set"),
            )
            .expect("remove set")
            .document;
        assert_eq!(reduced.tokens.themes[1].sets, ["Ультрафиолет"]);
        let deleted = reduced
            .apply(
                &Change::DeleteTheme {
                    name: "Ультрафиолет".into(),
                }
                .operations(&reduced)
                .expect("delete theme"),
            )
            .expect("select another theme")
            .document;
        assert_eq!(deleted.tokens.active, "Коралл");
        assert!(
            Change::DeleteTheme {
                name: "Коралл".into()
            }
            .operations(&deleted)
            .is_err()
        );
        let base = blank();
        let mut palette = base
            .apply(
                &color("Base", None, "primary", "#3355FF")
                    .operations(&base)
                    .expect("new token"),
            )
            .expect("create")
            .document;
        Arc::make_mut(&mut palette.tokens).sets[0].tokens.insert(
            "button".into(),
            Token::Ref {
                target: "primary".into(),
                factor: None,
            },
        );
        assert!(remove("Base", "primary").operations(&palette).is_err());
        assert!(remove("Base", "button").operations(&palette).is_ok());
    }

    #[test]
    fn sets_and_themes_rename_in_place_preserving_explicit_override_order() {
        let changed = |doc: &Document, change: Change| {
            doc.apply(&change.operations(doc).expect("plan"))
                .expect("save")
                .document
        };
        let doc = changed(&blank(), color("Base", None, "brand", "#445566"));
        let set = |previous: Option<&str>, name: &str| Change::Set {
            previous: previous.map(str::to_owned),
            name: name.into(),
            enabled: true,
        };
        let doc = changed(&doc, set(None, "Accent"));
        let doc = changed(&doc, color("Accent", None, "brand", "#AABBCC"));
        assert_eq!(doc.tokens.themes[0].sets, ["Base", "Accent"]);
        let theme = |previous: Option<&str>, name: &str, sets: &[&str]| Change::Theme {
            previous: previous.map(str::to_owned),
            theme: Theme {
                name: name.into(),
                sets: sets.iter().map(|name| (*name).into()).collect(),
            },
            activate: previous.is_none(),
        };
        let doc = changed(&doc, theme(None, "Night", &["Accent", "Base"]));
        assert_eq!(doc.tokens.active, "Night");
        assert!(
            matches!(&doc.tokens.resolve().expect("resolve").0["brand"],crate::tokens::Value::Color{value} if value=="#445566")
        );
        let doc = changed(&doc, set(Some("Base"), "Day"));
        assert_eq!(doc.tokens.themes[0].sets, ["Day", "Accent"]);
        assert_eq!(doc.tokens.themes[1].sets, ["Accent", "Day"]);
        let doc = changed(&doc, theme(Some("Night"), "Evening", &["Day", "Accent"]));
        assert_eq!(doc.tokens.active, "Evening");
        assert!(
            matches!(&doc.tokens.resolve().expect("resolve").0["brand"],crate::tokens::Value::Color{value} if value=="#AABBCC")
        );
        assert!(set(Some("Day"), "Accent").operations(&doc).is_err());
        assert!(theme(None, "Evening", &["Day"]).operations(&doc).is_err());
        assert!(
            theme(None, "Duplicate", &["Day", "Day"])
                .operations(&doc)
                .is_err()
        );
    }

    #[test]
    fn rename_keeps_theme_overrides_aliases_and_imported_paint_bindings_in_one_undo() {
        use crate::tokens::{Slot, Value};
        let mut doc = Document::starter();
        for set in &mut Arc::make_mut(&mut doc.tokens).sets {
            set.tokens.insert(
                "Accent alias".into(),
                Token::Ref {
                    target: "Акцент".into(),
                    factor: None,
                },
            );
        }
        let bound =
            serde_json::from_value::<Operation>(serde_json::json!({"op":"set","id":"a","fields":{
                "bindings":{"fill":{"token":"Акцент","when_color":"#FFB689"}}
            }}))
            .expect("saved paint");
        let doc = doc.apply(&[bound]).expect("binding").document;
        let rename = color("Ультрафиолет", Some("Акцент"), "Brand", "#FF1144");
        let result = doc
            .apply(&rename.operations(&doc).expect("plan"))
            .expect("rename");
        let library = &result.document.tokens;
        assert!(
            library
                .sets
                .iter()
                .all(|set| !set.tokens.contains_key("Акцент"))
        );
        assert!(
            matches!(&library.resolve().expect("resolve").0["Accent alias"],Value::Color{value} if value=="#FF1144")
        );
        let other = result
            .document
            .apply(&[Operation::SetTheme {
                name: "Коралл".into(),
            }])
            .expect("switch")
            .document;
        assert!(
            matches!(&other.tokens.resolve().expect("resolve").0["Accent alias"],Value::Color{value} if value=="#FFB689")
        );
        assert_eq!(
            other.layer("echo-1").expect("nested").bindings[&Slot::Fill].name(),
            "Brand"
        );
        assert!(
            matches!(&other.layer("a").expect("saved").bindings[&Slot::Fill],Binding::SavedPaint{token,when_color} if token=="Brand" && when_color=="#FFB689")
        );
        assert_eq!(
            result
                .document
                .revert(&result.inverse)
                .expect("undo")
                .document,
            doc
        );
        assert_eq!(
            doc.replay(&result.inverse).expect("replay"),
            result.document
        );
        assert!(
            color("Ультрафиолет", Some("Акцент"), "Плакат", "#AA3344")
                .operations(&doc)
                .is_err()
        );
    }

    #[test]
    fn first_token_creates_an_active_set_and_undo_removes_all_three_objects() {
        let doc = blank();
        let ops = color("Base", None, "brand", "#44AAFF")
            .operations(&doc)
            .expect("plan");
        assert!(matches!(ops.as_slice(), [Operation::SetTokens { .. }]));
        let first = doc.apply(&ops).expect("first token");
        let lib = &first.document.tokens;
        assert_eq!(lib.themes.len(), 1);
        assert_eq!(lib.active, lib.themes[0].name);
        assert_eq!(lib.themes[0].sets, ["Base"]);
        assert!(
            matches!(&lib.resolve().expect("resolve").0["brand"],crate::tokens::Value::Color{value} if value=="#44AAFF")
        );
        let undo = first.document.revert(&first.inverse).expect("undo");
        assert_eq!(undo.document, doc);
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            first.document
        );
        assert!(
            color("Base", None, "brand", "#FFFFFF")
                .operations(&first.document)
                .is_err()
        );
    }
}
