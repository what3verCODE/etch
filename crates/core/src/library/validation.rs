use super::{BTreeMap, Component, Document, Kind, Layer};
use crate::document::valid_id;
use std::collections::HashSet;

#[derive(Default)]
struct Members<'a> {
    layers: HashSet<&'a str>,
    definitions: HashSet<&'a str>,
    references: HashSet<&'a str>,
    styles: HashSet<&'a str>,
    images: HashSet<&'a str>,
    groups: HashSet<&'a str>,
}

impl<'a> Members<'a> {
    fn visit(&mut self, layer: &'a Layer, source: &str) -> Result<(), String> {
        self.layers.insert(&layer.id);
        self.references.extend(layer.click.target());
        self.references.extend(
            layer
                .interactions
                .iter()
                .filter_map(|event| event.action().target()),
        );
        if let Kind::Text {
            options, ranges, ..
        } = &layer.kind
        {
            self.styles.extend(options.style.as_deref());
            self.styles.extend(
                ranges
                    .iter()
                    .filter_map(|range| range.style.typography.as_deref()),
            );
        }
        self.images.extend(layer.image_assets());
        if let Component::Instance {
            source: target,
            swap_slot,
            ..
        } = &layer.component
        {
            self.references.insert(target);
            self.references.extend(swap_slot.as_deref());
        }
        if let Some(definition) = layer.component.definition() {
            if definition.library.as_deref() != Some(source) {
                return Err("unrelated main on a library page".into());
            }
            self.definitions.insert(&definition.id);
            self.groups.extend(definition.variant_group.as_deref());
        }
        for child in layer.children() {
            self.visit(child, source)?;
        }
        Ok(())
    }
}

fn matches_ids(map: &BTreeMap<String, String>, mut expected: HashSet<&str>) -> bool {
    map.iter()
        .all(|(original, local)| valid_id(original) && expected.remove(local.as_str()))
        && expected.is_empty()
}

fn covers_assets(map: &BTreeMap<String, String>, required: &HashSet<&str>) -> bool {
    let ids: HashSet<_> = map.values().map(String::as_str).collect();
    ids.len() == map.len() && map.keys().all(|id| valid_id(id)) && required.is_subset(&ids)
}

pub fn validate(document: &Document) -> Result<(), String> {
    let mut sources = HashSet::new();
    let mut colors = HashSet::new();
    for page in &document.pages {
        let Some(link) = &page.library else { continue };
        if !valid_id(&link.source)
            || link.source == document.id
            || !sources.insert(&link.source)
            || (page.layers.is_empty() && link.typographies.is_empty() && link.colors.is_empty())
            || page
                .layers
                .iter()
                .any(|root| root.component.definition().is_none())
        {
            return Err("invalid or duplicate library page".into());
        }
        let mut members = Members::default();
        for layer in &page.layers {
            members.visit(layer, &link.source)?;
        }
        if !members.references.is_subset(&members.layers)
            || !matches_ids(&link.layers, members.layers)
            || !covers_assets(&link.typographies, &members.styles)
            || link.colors.iter().any(|(remote, id)| {
                !valid_id(remote) || !document.colors.contains_key(id) || !colors.insert(id)
            })
            || !matches_ids(&link.images, members.images)
            || !matches_ids(&link.groups, members.groups)
            || link.typographies.values().any(|id| {
                document
                    .typographies
                    .get(id)
                    .and_then(|style| style.library.as_deref())
                    != Some(link.source.as_str())
            })
            || !matches_ids(&link.components, members.definitions)
        {
            return Err("inconsistent library layer or definition mapping".into());
        }
    }
    Ok(())
}
