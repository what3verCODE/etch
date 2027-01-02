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
        if document.tokens.is_external() {
            return Err("Для редактирования выбери локальные токены".into());
        }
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
                if let Some(manual) = &mut library.manual {
                    manual.retain(|set| set != &name);
                    // После удаления последнего набора выбираем первую оставшуюся пустую тему.
                    if library.sets.is_empty() {
                        library.manual = None;
                        if let Some(first) = library.themes.first() {
                            library.active.clone_from(&first.name);
                        }
                    }
                }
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
            library
                .retained
                .retain(|name, _| library.sets.iter().any(|set| set.tokens.contains_key(name)));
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
        if self.is_active(name) && !self.additional_active.is_empty() {
            let selected = self
                .active_themes()
                .into_iter()
                .filter(|&other| other != name)
                .map(str::to_owned)
                .collect();
            return self.select_themes(selected);
        }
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
                    if matches!(binding, Binding::Unavailable { .. }) {
                        continue;
                    }
                    if let crate::component::Component::Instance { overrides, .. } =
                        &layer.component
                        && !crate::component::Attribute::for_slot(slot).marked(overrides)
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
        // Привязка только ко внешнему справочнику остаётся выключенной во всех локальных темах.
        // Включаем в проверку и старые имена, чтобы удаление локального токена не прошло незаметно.
        if self.sources.is_some() {
            let local: BTreeSet<_> = doc
                .tokens
                .sets
                .iter()
                .chain(&self.sets)
                .flat_map(|set| set.tokens.keys().map(String::as_str))
                .collect();
            used.retain(|(_, name), _| local.contains(*name));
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
                        doc.tokens.with_theme(old).resolve(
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
                // Уже выключенная привязка не мешает редактировать другие наборы.
                if (theme.name != self.active || !values.0.contains_key(binding.name()))
                    && self
                        .sets
                        .iter()
                        .any(|set| set.tokens.contains_key(binding.name()))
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
            let switch = (theme.name == self.active).then_some(enabled);
            rename_set(&mut theme.sets, old, &name, switch);
        }
        if let Some(manual) = &mut self.manual {
            rename_set(manual, old, &name, Some(enabled));
            let selected = std::mem::take(manual);
            self.manual = Some(self.manual_order(&selected)?);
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
        let select = activate
            || (self.themes.is_empty() && self.manual.is_none())
            || previous.is_some_and(|name| self.is_active(name));
        let name = theme.name.clone();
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
        if select {
            self.select_theme(&name)?;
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
                if let Some(retained) = self.retained.remove(old) {
                    self.retained.insert(name.to_owned(), retained);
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
        if self.themes.is_empty() && self.manual.is_none() {
            self.active = String::from("Основная");
            self.themes.push(Theme {
                group: String::new(),
                name: self.active.clone(),
                sets: Vec::new(),
            });
        }
        if enabled {
            if let Some(manual) = &mut self.manual {
                manual.push(name.clone());
            } else if let Some(theme) = self
                .themes
                .iter_mut()
                .find(|theme| theme.name == self.active)
            {
                theme.sets.push(name.clone());
            }
        }
        self.sets.push(TokenSet {
            name,
            tokens: BTreeMap::new(),
        });
        Ok(())
    }
}

/// При переименовании сохраняет приоритет набора. Меняет состав только текущего выбора.
fn rename_set(sets: &mut Vec<String>, old: &str, name: &str, enabled: Option<bool>) {
    if let Some(position) = sets.iter().position(|set| set == old) {
        if enabled == Some(false) {
            sets.remove(position);
        } else {
            name.clone_into(&mut sets[position]);
        }
    } else if enabled == Some(true) {
        sets.push(name.to_owned());
    }
}

impl Token {
    pub(super) const fn targets(&self) -> [Option<&str>; 5] {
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
        if layer
            .bindings
            .values()
            .any(|binding| !matches!(binding, Binding::Unavailable { .. }) && binding.name() == old)
        {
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
                | Binding::SavedFamily { token, .. }) = binding
                else {
                    // Одноимённый токен другой библиотеки не участвует в локальном переименовании.
                    continue;
                };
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

    /// Изменения отключённого токена и переименования сохраняют выбор и вид документа.
    #[test]
    fn manual_sets_follow_renames_and_keep_inactive_values_until_reenabled() {
        let doc = Document::starter()
            .apply(&[
                Operation::SetTheme {
                    name: "Коралл".into(),
                },
                Operation::SetActiveSets { sets: vec![] },
            ])
            .expect("manual")
            .document;
        let change = |doc: &Document, change: Change| {
            doc.apply(&change.operations(doc).expect("operations"))
                .expect("change")
                .document
        };
        let doc = change(&doc, color("Коралл", Some("Акцент"), "Brand", "#001122"));
        let scene = crate::scene::Scene::for_document(&doc, &doc.pages[0]).expect("off");
        assert_eq!(scene.get("buy").expect("button").layer.fill, "#FFB689");
        assert!(!doc.tokens.retained.contains_key("Акцент"));
        assert!(doc.tokens.retained.contains_key("Brand"));
        let doc = change(
            &doc,
            Change::Set {
                previous: Some("Коралл".into()),
                name: "Day".into(),
                enabled: true,
            },
        );
        assert_eq!(doc.tokens.active_sets(), ["Day"]);
        assert_eq!(doc.tokens.themes[1].sets, ["Day"]);
        assert!(!doc.tokens.retained.contains_key("Brand"));
        let scene = crate::scene::Scene::for_document(&doc, &doc.pages[0]).expect("on");
        assert_eq!(scene.get("buy").expect("button").layer.fill, "#001122");
        let doc = change(
            &doc,
            Change::Set {
                previous: None,
                name: "Neutral".into(),
                enabled: true,
            },
        );
        assert_eq!(doc.tokens.active_sets(), ["Day", "Neutral"]);
        let doc = change(
            &doc,
            Change::Set {
                previous: Some("Day".into()),
                name: "Sun".into(),
                enabled: true,
            },
        );
        assert_eq!(doc.tokens.active_sets(), ["Sun", "Neutral"]);
        let doc = change(
            &doc,
            Change::Set {
                previous: Some("Sun".into()),
                name: "Night".into(),
                enabled: false,
            },
        );
        assert_eq!(doc.tokens.active_sets(), ["Neutral"]);
        assert_eq!(doc.tokens.themes[1].sets, ["Night"]);
        let doc = change(
            &doc,
            Change::DeleteSet {
                name: "Neutral".into(),
            },
        );
        assert_eq!(doc.tokens.active_sets().len(), 0);
        let doc = change(
            &doc,
            Change::Theme {
                previous: None,
                theme: Theme {
                    group: String::new(),
                    name: "Dark".into(),
                    sets: vec!["Night".into()],
                },
                activate: true,
            },
        );
        assert_eq!(doc.tokens.active, "Dark");
        assert!(doc.tokens.manual.is_none());
        assert_eq!(doc.tokens.active_sets(), ["Night"]);
    }

    /// Проверяет ручной выбор без именованных тем и удаление последнего набора.
    #[test]
    fn manual_libraries_support_a_first_theme_and_a_last_removed_set() {
        let mut doc = blank();
        doc.tokens = Arc::new(
            serde_json::from_value(serde_json::json!({
                "sets":[{"name":"Base","tokens":{}}],"themes":[],"active":"","manual":["Base"]
            }))
            .expect("manual"),
        );
        doc.validate().expect("valid");
        let change = |change: Change| {
            doc.apply(&change.operations(&doc).expect("operations"))
                .expect("edit")
                .document
        };
        let next = change(Change::Theme {
            previous: None,
            theme: Theme {
                group: String::new(),
                name: "Default".into(),
                sets: vec![],
            },
            activate: false,
        });
        assert_eq!(next.tokens.active, "");
        assert_eq!(next.tokens.active_sets(), ["Base"]);
        let next = change(Change::Set {
            previous: None,
            name: "Draft".into(),
            enabled: false,
        });
        assert_eq!(next.tokens.themes.len(), 0);
        assert_eq!(next.tokens.active_sets(), ["Base"]);
        let next = change(Change::DeleteSet {
            name: "Base".into(),
        });
        assert!(next.tokens.is_empty());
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
    fn explicit_dimensions_and_colors_detach_only_the_edited_bindings() {
        let doc = Document::starter();
        let mut library = doc.tokens.as_ref().clone();
        for set in &mut library.sets {
            set.tokens
                .insert("unit".into(), Token::Number { value: 36. });
        }
        let fields = serde_json::from_value(serde_json::json!({
            "stroke":{"width":1,"color":"#010101"},
            "bindings":{"stroke_color":"Акцент","stroke_width":"unit","width":"unit"}
        }))
        .expect("bindings");
        let initial = doc
            .apply(&[
                Operation::SetTokens {
                    library: Arc::new(library),
                },
                Operation::set("a".into(), fields),
            ])
            .expect("apply")
            .document;
        for (fields, slot) in [
            (serde_json::json!({"width":37}), Slot::Width),
            (
                serde_json::json!({"stroke":{"width":1,"color":"#F11222"}}),
                Slot::StrokeColor,
            ),
            (
                serde_json::json!({"stroke":{"width":4,"color":"#010101"}}),
                Slot::StrokeWidth,
            ),
        ] {
            let change = initial
                .apply(&[Operation::set(
                    "a".into(),
                    serde_json::from_value(fields).expect("fields"),
                )])
                .expect("edit");
            let edited = change.document.layer("a").expect("card");
            assert_eq!(edited.bindings.len(), 2);
            assert!(!edited.bindings.contains_key(&slot));
            assert_eq!(
                change
                    .document
                    .revert(&change.inverse)
                    .expect("undo")
                    .document,
                initial
            );
        }
    }

    #[test]
    fn disabled_bindings_resolve_each_theme_without_cross_theme_alias_cycles() {
        let library:Library=serde_json::from_value(serde_json::json!({
            "sets":[
                {"name":"B.Base","tokens":{"x":{"type":"number","value":6}}},
                {"name":"A.Base","tokens":{"y":{"type":"number","value":5}}},
                {"name":"A.Alias","tokens":{"x":{"type":"ref","target":"y"}}},
                {"name":"B.Alias","tokens":{"y":{"type":"ref","target":"x"}}},
                {"name":"Draft","tokens":{"other":{"type":"ref","target":"x"}}}
            ],
            "themes":[{"name":"Off","sets":[]},{"name":"A","sets":["A.Base","A.Alias"]},{"name":"B","sets":["B.Base","B.Alias"]}],
            "active":"Off"
        })).expect("library");
        let mut layer = Layer::new(
            "card",
            "Card",
            crate::document::Kind::Rectangle,
            crate::document::Bounds::new(1., 1., 96., 85.),
            "#445566",
        );
        let resolved = library.resolve().expect("independent themes");
        assert!(resolved.0.is_empty());
        for token in ["x", "y", "other"] {
            resolved
                .bind(&mut layer, Slot::Width, &Binding::Token(token.into()))
                .expect("disabled");
            assert_eq!(layer.bounds.width, 96.);
        }
        for (theme, expected) in [("A", 5.), ("B", 6.)] {
            let mut active = library.clone();
            active.active = theme.into();
            active
                .resolve()
                .expect("theme")
                .bind(&mut layer, Slot::Width, &Binding::Token("x".into()))
                .expect("active");
            assert_eq!(layer.bounds.width, expected);
        }
    }

    #[test]
    fn a_disabled_set_preserves_raw_values_and_rejects_missing_or_incompatible_bindings() {
        let mut doc = blank();
        let mut rect = Layer::new(
            "card",
            "Card",
            crate::document::Kind::Rectangle,
            crate::document::Bounds::new(1., 1., 96., 85.),
            "#445566",
        );
        rect.bindings
            .insert(Slot::Width, Binding::Token("width".into()));
        doc.pages[0].layers.push(Arc::new(rect));
        doc.tokens = Arc::new(
            serde_json::from_value(serde_json::json!({
                "sets":[{"name":"Sizes","tokens":{"width":{"type":"ref","target":"unit","factor":2},
                  "unit":{"type":"number","value":85}}}],
                "themes":[{"name":"Manual","sets":[]}],"active":"Manual"
            }))
            .expect("library"),
        );
        doc.validate().expect("disabled");
        let resolved = doc.tokens.resolve().expect("resolve");
        assert_eq!(
            serde_json::to_value(&resolved).expect("json"),
            serde_json::json!({})
        );
        let layer = &doc.pages[0].layers[0];
        assert_eq!(resolved.apply(layer).expect("inactive").bounds.width, 96.);
        assert!(
            resolved
                .bind(
                    &mut layer.as_ref().clone(),
                    Slot::Fill,
                    &Binding::Token("width".into())
                )
                .is_err()
        );
        assert!(
            resolved
                .bind(
                    &mut layer.as_ref().clone(),
                    Slot::Width,
                    &Binding::Token("missing".into())
                )
                .is_err()
        );
        assert!(
            Change::DeleteToken {
                set: "Sizes".into(),
                name: "width".into()
            }
            .operations(&doc)
            .is_err()
        );
        let rename = Change::Token {
            set: "Sizes".into(),
            previous: Some("width".into()),
            name: "wide".into(),
            value: Token::Ref {
                target: "unit".into(),
                factor: Some(2.),
            },
        };
        let renamed = doc
            .apply(&rename.operations(&doc).expect("plan"))
            .expect("rename")
            .document;
        assert_eq!(
            renamed.pages[0].layers[0].bindings[&Slot::Width].name(),
            "wide"
        );
        let activate = Change::Theme {
            activate: true,
            previous: Some("Manual".into()),
            theme: Theme {
                group: String::new(),
                name: "Manual".into(),
                sets: vec!["Sizes".into()],
            },
        };
        let next = renamed
            .apply(&activate.operations(&renamed).expect("plan"))
            .expect("activate");
        assert_eq!(
            next.document
                .tokens
                .resolve()
                .expect("tokens")
                .apply(&next.document.pages[0].layers[0])
                .expect("layer")
                .bounds
                .width,
            170.
        );
        assert_eq!(
            next.document.revert(&next.inverse).expect("undo").document,
            renamed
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
                group: String::new(),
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
