use super::Group;
use crate::worker::View;
use etch_core::{library, scene::Scene, tokens::Value};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{Arc, Weak},
};

pub(super) struct Entry {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) folder: String,
    search: String,
}

impl Entry {
    fn new(id: &str, title: String, extra: &str) -> Self {
        Self {
            id: id.into(),
            folder: String::new(),
            search: format!("{title}\n{extra}").to_lowercase(),
            title,
        }
    }
}

#[derive(Default)]
pub(super) struct Index {
    view: Weak<View>,
    scene: Weak<Scene>,
    components: Vec<Entry>,
    styles: Vec<Entry>,
    tokens: Vec<Entry>,
    pub(super) libraries: Vec<usize>,
    pub(super) linked: HashSet<String>,
    pub(super) fills: Vec<String>,
}

fn token_value(token: &Value) -> String {
    match token {
        Value::Color { value } | Value::Family { value } => value.clone(),
        Value::Number { value } => value.to_string(),
        Value::Typography {
            family,
            size,
            weight,
            line_height,
            tracking,
        } => {
            format!("{family} {size} {weight} {line_height} {tracking}")
        }
    }
}

fn palette(scene: &Scene) -> Vec<String> {
    use crate::inspect::{fills, fragment_paints, outlines};
    use etch_core::document::rgb;
    let mut colors = BTreeSet::new();
    for item in &scene.items {
        if item.hidden() || item.opacity <= 0. {
            continue;
        }
        let layer = &item.layer;
        let lines = outlines(layer)
            .filter(|stroke| stroke.image.is_none())
            .map(|stroke| (stroke.color.as_str(), stroke.opacity, &stroke.gradient));
        for (color, _, gradient) in fills(layer).chain(fragment_paints(layer)).chain(lines) {
            colors.extend(rgb(color));
            if let Some(ramp) = gradient.ramp() {
                colors.extend(
                    ramp.stops
                        .iter()
                        .filter(|stop| stop.opacity > 0.)
                        .filter_map(|stop| rgb(&stop.color)),
                );
            }
        }
    }
    colors
        .into_iter()
        .map(|[red, green, blue]| format!("#{red:02X}{green:02X}{blue:02X}"))
        .collect()
}

impl Index {
    fn catalog(&mut self, view: &Arc<View>) {
        use crate::panels::{component, typography};
        self.view = Arc::downgrade(view);
        let document = &view.state.document;
        self.libraries.clear();
        let libraries: HashMap<_, _> = document
            .pages
            .iter()
            .enumerate()
            .filter_map(|(i, page)| {
                let link = page.library.as_ref()?;
                self.libraries.push(i);
                Some((link.source.as_str(), page.name.as_str()))
            })
            .collect();
        let qualified = |title: String, id: Option<&str>| {
            if let Some(id) = id {
                let name = libraries.get(id).copied().unwrap_or(id);
                format!("{name} / {title}")
            } else {
                title
            }
        };
        self.components = view
            .components
            .mains
            .iter()
            .filter_map(|(id, main)| {
                let definition = main.component.definition()?;
                let title = qualified(
                    component::title(main, definition),
                    definition.library.as_deref(),
                );
                let mut item = Entry::new(id, title, &definition.path);
                qualified(definition.path.clone(), definition.library.as_deref())
                    .trim_end_matches(" / ")
                    .clone_into(&mut item.folder);
                for name in definition.properties.keys() {
                    item.search.push('\n');
                    item.search.push_str(&name.to_lowercase());
                }
                Some(item)
            })
            .collect();
        self.components.sort_by(|a, b| a.search.cmp(&b.search));
        self.linked = library::linked(document)
            .flat_map(library::Link::typography_ids)
            .map(str::to_owned)
            .collect();
        self.styles = document
            .typographies
            .iter()
            .map(|(id, style)| {
                let title = qualified(typography::style_title(style), style.library.as_deref());
                Entry::new(
                    id,
                    title,
                    &format!("{} {} {}", style.family, style.size, style.weight),
                )
            })
            .collect();
        self.styles.sort_by(|a, b| a.search.cmp(&b.search));
        self.tokens = view
            .tokens
            .0
            .iter()
            .map(|(name, token)| Entry::new(name, name.clone(), &token_value(token)))
            .collect();
    }

    pub(super) fn refresh(&mut self, view: &Arc<View>, scene: Option<&Arc<Scene>>) -> bool {
        let catalog = self.view.as_ptr() != Arc::as_ptr(view);
        if catalog {
            self.catalog(view);
        }
        // Unrelated changes and selection updates can retain the resolved page.
        if let Some(scene) = scene
            && self.scene.as_ptr() != Arc::as_ptr(scene)
        {
            self.scene = Arc::downgrade(scene);
            self.fills = palette(scene);
            return true;
        }
        catalog
    }

    pub(super) fn entries(&self, group: Group) -> &[Entry] {
        match group {
            Group::Components => &self.components,
            Group::Typography => &self.styles,
            Group::Tokens => &self.tokens,
            Group::Colors => &[],
        }
    }

    pub(super) fn count(&self, group: Group) -> usize {
        if group == Group::Colors {
            self.fills.len()
        } else {
            self.entries(group).len()
        }
    }

    pub(super) fn matches(&self, group: Group, index: usize, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        if group == Group::Colors {
            self.fills[index]
                .as_bytes()
                .windows(query.len())
                .any(|part| part.eq_ignore_ascii_case(query.as_bytes()))
        } else {
            self.entries(group)[index].search.contains(query)
        }
    }
}
