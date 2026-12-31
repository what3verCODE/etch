//! A preview only includes changes on this page. Inherited edits stay linked
//! when the main changes too. A main cannot silently alter an excluded copy.
use super::{Scope, mapping::Change};
use crate::{Editor, worker::View};
use etch_core::{
    component::{Attribute, Component, Components},
    document::{Kind, Layer, Page},
    edit::{Operation, Properties},
    scene::{Item, Scene},
    text::{self, TextRange},
};
use std::{borrow::Cow, collections::HashSet};

pub(super) struct Plan {
    pub base: u64,
    pub page: String,
    pub selected: Option<String>,
    pub changes: usize,
    pub layers: usize,
    pub skipped: usize,
    pub operations: Vec<Operation>,
}

impl Plan {
    pub(super) fn build(
        editor: &Editor,
        page: &Page,
        scene: &Scene,
        replacement: &str,
        all: bool,
    ) -> Result<Self, String> {
        let search = &editor.layers;
        let rows = if all {
            &search.rows[..]
        } else {
            let current = search
                .current(scene, &editor.canvas.selection)
                .ok_or("Сначала выбери найденный слой")?;
            std::slice::from_ref(&search.rows[current])
        };
        let mut plan = Self {
            base: editor.view.state.revision,
            page: page.id.clone(),
            selected: (!all).then(|| scene.items[rows[0]].layer.id.clone()),
            changes: 0,
            layers: 0,
            skipped: 0,
            operations: vec![],
        };
        let scope = search.scope;
        let query = search.query.to_lowercase();
        let components = &editor.view.components;
        let eligible = eligible(&editor.view, scene, rows, scope.attribute());
        let mut local_styles = vec![];
        for &index in rows {
            let item = &scene.items[index];
            if !eligible.contains(item.layer.id.as_str()) {
                plan.skipped += 1;
                continue;
            }
            let raw = stored_layer(page, scene, item);
            let value = scope.value(&item.layer).ok_or("Изменился тип слоя")?;
            let ranges = scope.ranges(components, raw, value);
            let change = Change::new(value, &query, replacement, &ranges, scope.limit())?;
            if change.count == 0 {
                continue;
            }
            plan.changes += change.count;
            plan.layers += 1;
            let source = parent(components, raw, scope.attribute());
            let follows = source.is_some_and(|s| eligible.contains(s.id.as_str()));
            let own_style = scope == Scope::Text
                && !ranges.is_empty()
                && parent(components, raw, Attribute::Ranges).is_none();
            if follows && !own_style {
                continue;
            }
            let fields = scope.fields(change, !ranges.is_empty(), follows)?;
            // Resolve a copy's local ranges against the updated main text.
            let target = if follows {
                &mut local_styles
            } else {
                &mut plan.operations
            };
            target.push(Operation::set(raw.id.clone(), fields));
            if plan.operations.len() + local_styles.len() > 4096 {
                return Err("За раз можно изменить до 4096 слоёв. Уточни поиск.".into());
            }
        }
        plan.operations.extend(local_styles);
        if plan.operations.is_empty() {
            return Err(if plan.skipped == 0 {
                "Нет изменений"
            } else {
                "Нет доступных слоёв. Проверь блокировки и связи компонентов."
            }
            .into());
        }
        Ok(plan)
    }
}

impl Scope {
    const fn attribute(self) -> Attribute {
        match self {
            Self::Names => Attribute::Name,
            Self::Text => Attribute::Text,
        }
    }

    const fn limit(self) -> usize {
        match self {
            Self::Names => 512,
            Self::Text => 65_536,
        }
    }

    fn ranges<'a>(
        self,
        components: &'a Components,
        raw: &'a Layer,
        value: &str,
    ) -> Cow<'a, [TextRange]> {
        if self == Self::Text
            && let Kind::Text {
                text: original,
                ranges,
                ..
            } = &components.origin(raw, Attribute::Ranges).kind
        {
            if value != original {
                return Cow::Owned(text::remap(original, value, ranges));
            }
            return Cow::Borrowed(ranges);
        }
        Cow::Borrowed(&[])
    }

    fn fields(self, change: Change, styled: bool, follows: bool) -> Result<Properties, String> {
        let mut fields = Properties::default();
        match self {
            Self::Names => {
                if change.value.trim().is_empty() {
                    return Err("После замены останется слой без имени".into());
                }
                fields.name = Some(change.value);
            }
            Self::Text => {
                fields.text = (!follows).then_some(change.value);
                fields.ranges = styled.then_some(change.ranges);
            }
        }
        Ok(fields)
    }
}

// Use the original sparse text ranges, before typography and token projection.
// Scene sibling indices follow the stored tree even inside Flex and Grid.
fn stored_layer<'a>(page: &'a Page, scene: &Scene, item: &Item) -> &'a Layer {
    let siblings = item.parent.map_or(page.layers.as_slice(), |i| {
        stored_layer(page, scene, &scene.items[i]).children()
    });
    &siblings[item.index]
}

fn parent<'a>(
    components: &'a Components,
    layer: &Layer,
    attribute: Attribute,
) -> Option<&'a Layer> {
    if let Component::Instance {
        source, overrides, ..
    } = &layer.component
        && !overrides.contains(&attribute)
    {
        return components.source(source).map(AsRef::as_ref);
    }
    None
}

fn eligible<'a>(
    view: &View,
    scene: &'a Scene,
    rows: &[usize],
    attribute: Attribute,
) -> HashSet<&'a str> {
    let mut ids: HashSet<_> =
        rows.iter()
            .filter_map(|&index| {
                let item = &scene.items[index];
                let foreign =
                    std::iter::successors(Some(item), |item| item.parent.map(|p| &scene.items[p]))
                        .any(|p| {
                            p.layer
                                .component
                                .definition()
                                .is_some_and(|d| d.library.is_some())
                        });
                (!item.locked && !foreign).then_some(item.layer.id.as_str())
            })
            .collect();
    let components = &view.components;
    if ids.iter().any(|id| components.source(id).is_some()) {
        for item in view.scenes.iter().flat_map(|scene| &scene.items) {
            if item.layer.component.source().is_some() && !ids.contains(item.layer.id.as_str()) {
                protect_sources(components, &item.layer, attribute, &mut ids);
            }
        }
    }
    ids
}

fn protect_sources(
    components: &Components,
    layer: &Layer,
    attribute: Attribute,
    ids: &mut HashSet<&str>,
) {
    // Text and ranges are inherited independently. Even a local caption may
    // lose its formatting when a main's styled words change length.
    let styled = attribute == Attribute::Text
        && matches!(
            &components.origin(layer, Attribute::Ranges).kind,
            Kind::Text { ranges, .. } if !ranges.is_empty()
        );
    for property in std::iter::once(attribute).chain(styled.then_some(Attribute::Ranges)) {
        if let Some(source) = parent(components, layer, property)
            && ids.remove(source.id.as_str())
        {
            protect_sources(components, source, attribute, ids);
        }
    }
}
