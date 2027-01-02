//! Explicit snapshots of components from another document.

mod changes;
mod external;
mod resources;
mod validation;

pub(crate) use external::validate_external;
pub use external::{ExternalInstance, ExternalLibrary};
pub(crate) use validation::validate;

use crate::{
    component::Component,
    document::{Document, Kind, Layer, Page, new_id},
    edit::{Applied, Operation},
    prototype::Click,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Link,
    Update,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub source: String,
    pub revision: u64,
    layers: BTreeMap<String, String>,
    components: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    typographies: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    colors: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    images: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    groups: BTreeMap<String, String>,
}

impl Link {
    /// Returns the local ID accepted by the instantiate and swap operations.
    #[must_use]
    pub fn component_id(&self, original: &str) -> Option<&str> {
        self.components.get(original).map(String::as_str)
    }

    /// Идентификатор компонента в документе, из которого сделан снимок.
    #[must_use]
    pub fn original_component(&self, local: &str) -> Option<&str> {
        self.components
            .iter()
            .find_map(|(id, copy)| (copy == local).then_some(id.as_str()))
    }

    #[must_use]
    pub fn contains_color(&self, id: &str) -> bool {
        self.colors.values().any(|local| local == id)
    }

    pub fn color_ids(&self) -> impl Iterator<Item = &str> {
        self.colors.values().map(String::as_str)
    }

    pub fn typography_ids(&self) -> impl Iterator<Item = &str> {
        self.typographies.values().map(String::as_str)
    }
}

pub fn linked(document: &Document) -> impl Iterator<Item = &Link> {
    document
        .pages
        .iter()
        .filter_map(|page| page.library.as_deref())
}

pub(crate) fn protect(before: &Document, after: &Document) -> Result<(), String> {
    for page in &before.pages {
        let Some(link) = &page.library else { continue };
        if link
            .colors
            .values()
            .any(|id| before.colors.get(id) != after.colors.get(id))
        {
            return Err("linked library color is read-only until unlinked".into());
        }
        if link
            .typographies
            .values()
            .any(|id| before.typographies.get(id) != after.typographies.get(id))
        {
            return Err("linked library typography is read-only until unlinked".into());
        }
        let current = after.pages.iter().find(|other| other.id == page.id);
        if !current.is_some_and(|other| {
            page.name == other.name
                && page.background == other.background
                && page.guides == other.guides
                && page.flows == other.flows
                && page.layers.len() == other.layers.len()
                && page
                    .layers
                    .iter()
                    .zip(&other.layers)
                    .all(|(a, b)| Arc::ptr_eq(a, b))
        }) {
            return Err("linked library pages are read-only until unlinked".into());
        }
    }
    Ok(())
}

fn roots<'a>(layers: &'a [Arc<Layer>], out: &mut Vec<&'a Arc<Layer>>) {
    for layer in layers {
        if let Some(definition) = layer.component.definition() {
            if definition.library.is_none() {
                out.push(layer);
            }
        } else {
            roots(layer.children(), out);
        }
    }
}

impl Link {
    fn identify(&mut self, layer: &Layer, old: Option<&Self>) -> Result<(), String> {
        let local = old
            .and_then(|link| link.layers.get(&layer.id))
            .cloned()
            .unwrap_or_else(new_id);
        self.layers.insert(layer.id.clone(), local);
        if let Some(main) = layer.component.definition() {
            if main.library.is_some() {
                return Err("component contains an external main".into());
            }
            let id = old
                .and_then(|link| link.components.get(&main.id))
                .cloned()
                .unwrap_or_else(new_id);
            self.components.insert(main.id.clone(), id);
            if let Some(group) = &main.variant_group {
                self.groups.entry(group.clone()).or_insert_with(|| {
                    old.and_then(|link| link.groups.get(group))
                        .cloned()
                        .unwrap_or_else(new_id)
                });
            }
        }
        for child in layer.children() {
            self.identify(child, old)?;
        }
        Ok(())
    }

    fn member(&self, remote: &str) -> Result<String, String> {
        self.layers
            .get(remote)
            .cloned()
            .ok_or_else(|| format!("unavailable external component layer {remote}"))
    }

    fn action(&self, action: &mut Click, library: &str) -> Result<(), String> {
        if let Click::OpenOverlay {
            relative_to: Some(anchor),
            ..
        } = action
        {
            *anchor = self.member(anchor)?;
        }
        match action {
            Click::Navigate {
                target: Some(target),
                page,
                ..
            }
            | Click::OpenOverlay {
                target: Some(target),
                page,
                ..
            } => {
                *target = self.member(target)?;
                *page = Some(library.to_owned());
            }
            Click::CloseOverlay {
                target: Some(target),
                ..
            } => *target = self.member(target)?,
            Click::Back
            | Click::None
            | Click::OpenUrl { .. }
            | Click::Navigate { target: None, .. }
            | Click::OpenOverlay { target: None, .. }
            | Click::CloseOverlay { target: None, .. } => {}
        }
        Ok(())
    }

    fn project(
        &self,
        original: &Arc<Layer>,
        page: &str,
        resources: &mut resources::Resources<'_>,
    ) -> Result<Arc<Layer>, String> {
        let mut layer = resources.resolve(original)?;
        layer.id = self.member(&original.id)?;
        self.action(&mut layer.click, page)?;
        for interaction in &mut layer.interactions {
            self.action(interaction.action_mut(), page)?;
        }
        match &mut layer.component {
            Component::Main(definition) => {
                let local = self
                    .components
                    .get(&definition.id)
                    .ok_or("missing library definition")?;
                definition.id.clone_from(local);
                definition.library = Some(self.source.clone());
                if let Some(group) = &mut definition.variant_group {
                    group.clone_from(self.groups.get(group).ok_or("missing variant group")?);
                }
            }
            Component::Instance {
                source, swap_slot, ..
            } => {
                *source = self.member(source)?;
                if let Some(slot) = swap_slot {
                    *slot = self.member(slot)?;
                }
            }
            Component::None => {}
        }
        if let Kind::Board { children } | Kind::Group { children } = &mut layer.kind {
            for child in children {
                *child = self.project(child, page, resources)?;
            }
        }
        Ok(Arc::new(layer))
    }
}

/// Links or refreshes an authorized source snapshot without mutating its document.
///
/// # Errors
/// Rejects an invalid source, a circular reference or a conflicting link state.
pub fn sync(
    consumer: &Document,
    source: &Document,
    revision: u64,
    mode: Mode,
) -> Result<Applied, String> {
    if source.id == consumer.id || linked(source).any(|lib| lib.source == consumer.id) {
        return Err("circular library reference".into());
    }
    let existing = consumer.pages.iter().find(|page| {
        page.library
            .as_ref()
            .is_some_and(|link| link.source == source.id)
    });
    let old = existing.and_then(|page| page.library.as_deref());
    match (mode, old) {
        (Mode::Link, Some(_)) => return Err("library already linked".into()),
        (Mode::Update, None) => return Err("library is not linked".into()),
        (Mode::Update, Some(previous)) if revision <= previous.revision => {
            return Err("no newer library revision".into());
        }
        _ => {}
    }
    source.validate()?;
    let mut mains = Vec::new();
    for page in &source.pages {
        if page.library.is_none() {
            roots(&page.layers, &mut mains);
        }
    }
    if mains.is_empty() && source.typographies.is_empty() && source.colors.is_empty() {
        return Err("library has no local components".into());
    }
    let mut link = Link {
        source: source.id.clone(),
        revision,
        layers: BTreeMap::new(),
        components: BTreeMap::new(),
        typographies: BTreeMap::new(),
        colors: BTreeMap::new(),
        images: BTreeMap::new(),
        groups: BTreeMap::new(),
    };
    for main in &mains {
        link.identify(main, old)?;
    }
    let id = existing.map_or_else(new_id, |page| page.id.clone());
    let mut page = Page::new(&id, &source.name);
    let mut resources = resources::Resources::new(source, consumer, old)?;
    for main in mains {
        page.layers.push(link.project(main, &id, &mut resources)?);
    }
    let mut ops = resources.finish(&mut link)?;
    page.library = Some(Arc::new(link));
    if let Some(previous) = existing {
        ops.extend(changes::between(previous, &page)?);
    } else {
        ops.push(Operation::AddPage { page, index: None });
    }
    consumer.apply_library(&ops)
}

/// Converts the accepted snapshot into local components without reading its source.
///
/// # Errors
/// Rejects an unknown or inconsistent link.
pub fn unlink(consumer: &Document, source: &str) -> Result<Applied, String> {
    let page = consumer
        .pages
        .iter()
        .find(|page| {
            page.library
                .as_ref()
                .is_some_and(|link| link.source == source)
        })
        .ok_or("library is not linked")?;
    let mut ops = Vec::new();
    if let Some(link) = &page.library {
        for id in link.typographies.values() {
            ops.push(resources::release_typography(consumer, id)?);
        }
    }
    for layer in &page.layers {
        changes::localize(layer, &mut ops);
    }
    ops.push(Operation::SetLibrary {
        page: page.id.clone(),
        link: None,
    });
    consumer.apply_library(&ops)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn source() -> Document {
        let doc = Document::new("source", "Buttons", vec![Page::new("assets", "Components")]);
        let ops = serde_json::from_value::<Vec<Operation>>(json!([
            {"op":"insert","parent":"assets","layer":{"id":"button","name":"Button","component":{"type":"main","id":"standard"},
                "kind":{"type":"board","children":[{"id":"caption","name":"Caption","kind":{"type":"text","text":"Send","size":14},
                "bounds":{"x":4,"y":2,"width":72,"height":24},"fill":"#F9FAFB"}]},
                "bounds":{"x":0,"y":0,"width":96,"height":36},"fill":"#114466"}},
            {"op":"insert","parent":"assets","layer":{"id":"private","name":"Notes","kind":{"type":"rectangle"},
                "bounds":{"x":200,"y":200,"width":8,"height":8},"fill":"#DD1111"}}
        ])).expect("fixture");
        doc.apply(&ops).expect("source").document
    }

    #[test]
    fn library_colors_update_only_their_own_links_even_without_components() {
        let color = |hex: &str| Operation::SetColor {
            id: "blue".into(),
            color: Some(crate::document::NamedColor {
                name: "Brand".into(),
                color: hex.into(),
                opacity: 1.,
            }),
        };
        let source = Document::new("source", "Colors", vec![Page::new("p", "Page")])
            .apply(&[color("#001122")])
            .expect("palette")
            .document;
        let local = Document::starter()
            .apply(&[color("#001122")])
            .expect("local")
            .document;
        let linked = sync(&local, &source, 1, Mode::Link).expect("link").document;
        let key = super::linked(&linked).next().expect("library").colors["blue"].clone();
        assert_ne!(key, "blue");
        let applied = linked
            .apply(&[Operation::set(
                "a".into(),
                crate::edit::Properties {
                    fill_color_ref: Some(key.clone()),
                    ..Default::default()
                },
            )])
            .expect("apply")
            .document;
        let changed = source.apply(&[color("#445566")]).expect("edit").document;
        let updated = sync(&applied, &changed, 2, Mode::Update)
            .expect("update")
            .document;
        assert_eq!(updated.colors["blue"].color, "#001122");
        let page = updated
            .pages
            .iter()
            .find(|p| p.id == "sample")
            .expect("page");
        let scene = crate::scene::Scene::for_document(&updated, page).expect("projection");
        assert_eq!(scene.get("a").expect("linked shape").layer.fill, "#445566");
        assert!(
            updated
                .apply(&[Operation::SetColor {
                    id: key,
                    color: None
                }])
                .is_err()
        );
    }

    #[test]
    fn deleting_or_reordering_a_sibling_leaves_untouched_locked_copies_in_place() {
        let icon = |id: &str| {
            serde_json::from_value::<Operation>(json!({"op":"insert","parent":"button","layer":{
                "id":id,"name":"Icon","kind":{"type":"rectangle"},"locked":true,
                "bounds":{"x":2,"y":1,"width":20,"height":18},"fill":"#FFFFFF"
            }}))
            .expect("icon")
        };
        let source = source()
            .apply(&[icon("left"), icon("right")])
            .expect("locked icons")
            .document;
        let doc = sync(&Document::starter(), &source, 2, Mode::Link)
            .expect("link")
            .document;
        let component = linked(&doc)
            .next()
            .expect("link")
            .component_id("standard")
            .expect("main");
        let local = doc
            .apply(&[Operation::Instantiate {
                component: component.into(),
                id: "copy".into(),
                parent: "posters".into(),
                index: None,
                x: 3.,
                y: 4.,
            }])
            .expect("instance")
            .document;
        let children = local.layer("copy").expect("copy").children();
        assert!(children[1..].iter().all(|icon| icon.locked));
        let reduced = source
            .apply(&[Operation::Delete {
                id: "caption".into(),
            }])
            .expect("remove caption")
            .document;
        let updated = sync(&local, &reduced, 3, Mode::Update).expect("remove only caption");
        let copy = updated.document.layer("copy").expect("copy");
        assert_eq!(copy.children(), &children[1..]);
        assert_eq!(
            updated
                .document
                .revert(&updated.inverse)
                .expect("undo")
                .document
                .pages,
            local.pages
        );
        let reordered = source
            .apply(&[Operation::Reorder {
                id: "caption".into(),
                index: 2,
            }])
            .expect("move caption")
            .document;
        let updated = sync(&local, &reordered, 3, Mode::Update).expect("reorder only caption");
        let copy = updated.document.layer("copy").expect("copy");
        assert_eq!(&copy.children()[..2], &children[1..]);
        assert_eq!(copy.children()[2], children[0]);
        assert_eq!(
            updated
                .document
                .revert(&updated.inverse)
                .expect("undo reorder")
                .document,
            local
        );
    }

    #[test]
    fn unlink_does_not_merge_variant_families_that_started_with_the_same_id() {
        let variant = |value: &str| {
            serde_json::from_value::<Operation>(json!({"op":"set","id":"button","fields":{
            "component":{"type":"main","id":"standard","variant_group":"buttons","properties":{"State":value}}
        }})).expect("variant")
        };
        let second=serde_json::from_value::<Operation>(json!({"op":"insert","parent":"assets","layer":{
            "id":"busy","name":"Busy","kind":{"type":"board","children":[]},
            "component":{"type":"main","id":"progress","variant_group":"buttons","properties":{"State":"Busy"}},
            "bounds":{"x":200,"y":0,"width":72,"height":24},"fill":"#225566"
        }})).expect("busy");
        let mut consumer = source()
            .apply(&[variant("Local")])
            .expect("local group")
            .document;
        consumer.id = String::from("consumer");
        let source = source()
            .apply(&[variant("Ready"), second])
            .expect("source group")
            .document;
        let doc = sync(&consumer, &source, 2, Mode::Link)
            .expect("link")
            .document;
        let main = doc.pages.last().expect("library").layers[0]
            .component
            .definition()
            .expect("remapped main");
        let updated = sync(&doc, &source, 3, Mode::Update)
            .expect("refresh")
            .document;
        let local = unlink(&updated, "source").expect("unlink").document;
        let components = crate::component::Components::collect(&local).expect("components");
        let imported = components.mains[&main.id]
            .component
            .definition()
            .expect("local main");
        assert_eq!(imported.variant_group, main.variant_group);
        assert_eq!(
            components
                .variant_options(imported, "State")
                .into_keys()
                .collect::<Vec<_>>(),
            ["Busy", "Ready"]
        );
        let original = components.mains["standard"]
            .component
            .definition()
            .expect("original");
        assert_eq!(
            components
                .variant_options(original, "State")
                .into_keys()
                .collect::<Vec<_>>(),
            ["Local"]
        );
    }

    #[test]
    fn prototype_actions_target_the_local_snapshot_even_when_instantiated_on_another_page() {
        let action=serde_json::from_value::<Operation>(json!({"op":"set","id":"caption","fields":{
            "click":{"action":"navigate","target":"button"},
            "interactions":[
                {"event":"mouse_enter","action":{"action":"open_overlay","target":"button","page":"assets"}},
                {"event":"mouse_leave","action":{"action":"close_overlay","target":"button"}}
            ]
        }})).expect("actions");
        let source = source().apply(&[action]).expect("prototype").document;
        let doc = sync(&Document::starter(), &source, 4, Mode::Link)
            .expect("link")
            .document;
        let library = doc.pages.last().expect("library");
        let main = &library.layers[0];
        let caption = &main.children()[0];
        assert!(
            matches!(&caption.click,crate::prototype::Click::Navigate{target:Some(target),page,..} if target==&main.id && page.as_ref()==Some(&library.id))
        );
        for event in &caption.interactions {
            assert_eq!(event.action().target(), Some(main.id.as_str()));
        }
        let doc = doc
            .apply(&[Operation::Instantiate {
                component: main.component.definition().expect("definition").id.clone(),
                id: "copy".into(),
                parent: "posters".into(),
                index: None,
                x: 3.,
                y: 4.,
            }])
            .expect("instance on a different page")
            .document;
        assert_eq!(
            doc.layer("copy").expect("copy").children()[0].click,
            caption.click
        );
    }

    #[test]
    fn stroke_images_are_validated_and_remapped_alongside_library_media() {
        let photo = Arc::new(
            crate::media::Raster::from_rgba([1, 1], [[0, 0, 255, 255]].into_iter())
                .expect("raster"),
        );
        let add = Operation::AddImage {
            id: "ink".into(),
            image: photo,
        };
        let stroke = |image: &str| {
            serde_json::from_value::<Operation>(json!({
            "op":"set", "id":"button","fields":{
                "stroke":{"image":{"asset":image},"width":3},
                "additional_strokes":[{"image":{"asset":"ink","keep_aspect_ratio":true},"width":1,"hidden":true}]
            }
        })).expect("stroke")
        };
        let origin = source().apply(&[add]).expect("image").document;
        assert!(origin.apply(&[stroke("missing")]).is_err());
        let source = origin
            .apply(&[stroke("ink")])
            .expect("stroke image")
            .document;
        assert!(
            source
                .apply(&[Operation::RemoveImage { id: "ink".into() }])
                .is_err()
        );
        let link = sync(&Document::starter(), &source, 1, Mode::Link).expect("link");
        let doc = &link.document;
        let board = &doc.pages.last().expect("library").layers[0];
        let image = doc.images.keys().next().expect("local media");
        assert_ne!(image, "ink");
        assert_eq!(doc.images.len(), 1);
        assert_eq!(doc.images[image], source.images["ink"]);
        for stroke in board.strokes() {
            assert_eq!(
                serde_json::to_value(stroke).expect("stroke")["image"]["asset"],
                image.as_str()
            );
        }
    }

    #[test]
    fn two_layers_share_one_local_image_without_copying_unrelated_source_images() {
        let add = |id: &str| {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(4, 3)
                .write_to(&mut png, image::ImageFormat::Png)
                .expect("png");
            let image = Arc::new(crate::media::Raster::from_bytes(png.get_ref()).expect("raster"));
            Operation::AddImage {
                id: id.into(),
                image,
            }
        };
        let icon = |id: &str| {
            serde_json::from_value::<Operation>(json!({"op":"insert","parent":"button","layer":{
                "id":id,"name":"Icon","kind":{"type":"image","asset":"photo"},
                "bounds":{"x":2,"y":1,"width":20,"height":18},"fill":"#FFFFFF"
            }}))
            .expect("icon")
        };
        let source = source()
            .apply(&[add("photo"), add("other"), icon("left"), icon("right")])
            .expect("images")
            .document;
        let consumer = Document::starter()
            .apply(&[add("photo")])
            .expect("local photo")
            .document;
        let link = sync(&consumer, &source, 1, Mode::Link).expect("link");
        let doc = &link.document;
        assert_eq!(doc.images.len(), consumer.images.len() + 1);
        let main = &doc.pages.last().expect("library").layers[0];
        let Kind::Image { asset, .. } = &main.children()[1].kind else {
            panic!("image")
        };
        assert_ne!(asset, "photo");
        assert_eq!(main.children()[1].kind, main.children()[2].kind);
        assert_eq!(doc.images[asset], source.images["photo"]);
        let refreshed = sync(doc, &source, 2, Mode::Update).expect("no artwork change");
        assert_eq!(refreshed.document.images, doc.images);
        let reduced = source
            .apply(&[
                Operation::Delete { id: "left".into() },
                Operation::Delete { id: "right".into() },
                Operation::RemoveImage { id: "photo".into() },
            ])
            .expect("remove original")
            .document;
        let cleaned = sync(doc, &reduced, 3, Mode::Update).expect("retire unused image");
        assert_eq!(cleaned.document.images, consumer.images);
        assert_eq!(
            cleaned
                .document
                .revert(&cleaned.inverse)
                .expect("restore image")
                .document
                .images,
            doc.images
        );
        let reused =
            serde_json::from_value::<Operation>(json!({"op":"insert","parent":"posters","layer":{
                "id":"placed","name":"Placed","kind":{"type":"image","asset":asset},
                "bounds":{"x":2,"y":1,"width":20,"height":18},"fill":"#FFFFFF"
            }}))
            .expect("local image");
        let with_reference = doc.apply(&[reused]).expect("new use").document;
        let kept = sync(&with_reference, &reduced, 3, Mode::Update)
            .expect("keep image in use")
            .document;
        assert_eq!(kept.images, doc.images);
        let local = unlink(doc, "source").expect("unlink");
        assert_eq!(local.document.images, doc.images);
        assert_eq!(
            doc.revert(&link.inverse).expect("undo").document.images,
            consumer.images
        );
    }

    #[test]
    fn inline_typography_maps_to_the_right_library_and_survives_local_reuse() {
        let style = |weight: u16| -> Operation {
            serde_json::from_value(json!({
                "op":"set_typography","id":"same","style":{"name":"Button","family":"Inter",
                    "size":18,"weight":weight,"line_height":1.25,"tracking":0}
            }))
            .expect("style")
        };
        let apply = |id: &str, typography: &str| -> Operation {
            serde_json::from_value(json!({
            "op":"set","id":id,"fields":{"ranges":[{"start":0,"end":2,"style":{"typography":typography}}]}
        })).expect("span")
        };
        let library = source()
            .apply(&[style(650), apply("caption", "same")])
            .expect("source")
            .document;
        let local = Document::starter()
            .apply(&[style(300)])
            .expect("existing style")
            .document;
        let linked = sync(&local, &library, 1, Mode::Link)
            .expect("link")
            .document;
        let main = &linked.pages.last().expect("library").layers[0];
        let Kind::Text { ranges, .. } = &main.children()[0].kind else {
            panic!("text")
        };
        let id = ranges[0].style.typography.as_deref().expect("inline link");
        assert_ne!(id, "same");
        assert_eq!(linked.typographies[id].weight, 650);
        assert_eq!(linked.typographies["same"].weight, 300);
        let consumer = linked
            .apply(&[apply("print-a", id)])
            .expect("use on local layer")
            .document;
        let refresh = sync(&consumer, &source(), 2, Mode::Update).expect("remove source style");
        let retained = &refresh.document.typographies[id];
        assert_eq!(retained.weight, 650);
        assert!(retained.library.is_none());
        assert_eq!(
            refresh
                .document
                .revert(&refresh.inverse)
                .expect("undo")
                .document,
            consumer
        );
    }

    #[test]
    fn shared_typography_is_imported_protected_updated_and_released_even_without_a_component_reference()
     {
        let style = |id: &str, weight: u16| -> Operation {
            serde_json::from_value(json!({"op":"set_typography","id":id,"style":{"name":"Button","family":"Inter","size":16,
                "weight":weight,"line_height":1.25,"tracking":0}})).expect("style")
        };
        let text = serde_json::from_value::<Operation>(
            json!({"op":"set","id":"caption","fields":{"text_options":{"style":"body"}}}),
        )
        .expect("text style");
        let source = source()
            .apply(&[style("body", 600), style("private-style", 500), text])
            .expect("style main")
            .document;
        let consumer = Document::starter()
            .apply(&[style("body", 350)])
            .expect("existing style")
            .document;
        let linked = sync(&consumer, &source, 3, Mode::Link)
            .expect("link")
            .document;
        let main = &linked.pages.last().expect("library").layers[0];
        let Kind::Text { options, .. } = &main.children()[0].kind else {
            panic!("text layer")
        };
        let id = options.style.as_ref().expect("remapped typography");
        assert_ne!(id, "body");
        assert_eq!(linked.typographies.len(), consumer.typographies.len() + 2);
        assert!(
            linked
                .typographies
                .values()
                .any(|style| style.weight == 500 && style.library.as_deref() == Some("source"))
        );
        assert_eq!(linked.typographies["body"].weight, 350);
        assert_eq!(linked.typographies[id].weight, 600);
        assert_eq!(linked.typographies[id].library.as_deref(), Some("source"));
        assert!(linked.apply(&[style(id, 100)]).is_err());
        let changed = source
            .apply(&[style("body", 700)])
            .expect("change style")
            .document;
        let update = sync(&linked, &changed, 4, Mode::Update).expect("update");
        assert_eq!(update.document.typographies[id].weight, 700);
        let removed = serde_json::from_value::<Operation>(
            json!({"op":"set","id":"caption","fields":{"text_options":{}}}),
        )
        .expect("unlink style");
        let unstyled = source
            .apply(&[
                removed,
                Operation::SetTypography {
                    id: "body".into(),
                    style: None,
                },
                Operation::SetTypography {
                    id: "private-style".into(),
                    style: None,
                },
            ])
            .expect("remove styles")
            .document;
        let cleaned = sync(&linked, &unstyled, 4, Mode::Update)
            .expect("release style")
            .document;
        assert_eq!(cleaned.typographies, consumer.typographies);
        let local = unlink(&update.document, "source").expect("unlink");
        assert!(local.document.typographies[id].library.is_none());
        assert!(local.document.apply(&[style(id, 800)]).is_ok());
        assert_eq!(
            update
                .document
                .revert(&update.inverse)
                .expect("undo")
                .document,
            linked
        );
    }

    #[test]
    fn a_library_keeps_its_theme_values_without_replacing_the_consumers_theme() {
        let themed = |doc: &Document, color: &str| {
            let ops=serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set_tokens","library":{"sets":[{"name":"colors","tokens":{"brand":{"type":"color","value":color}}}],"themes":[{"name":"default","sets":["colors"]}],"active":"default"}}
            ])).expect("tokens");
            doc.apply(&ops).expect("set theme").document
        };
        let binding = serde_json::from_value::<Operation>(
            json!({"op":"set","id":"button","fields":{"bindings":{"fill":"brand"}}}),
        )
        .expect("binding");
        let source = themed(&source(), "#5544FF")
            .apply(&[binding])
            .expect("bind")
            .document;
        let consumer = themed(
            &Document::new("consumer", "Brand", vec![Page::new("home", "Home")]),
            "#1122AA",
        );
        let doc = sync(&consumer, &source, 2, Mode::Link)
            .expect("link")
            .document;
        let main = &doc.pages.last().expect("library").layers[0];
        assert_eq!(main.fill, "#5544FF");
        assert!(main.bindings.is_empty());
        assert_eq!(consumer.tokens, doc.tokens);
        let recolored = themed(&source, "#00A077");
        let next = sync(&doc, &recolored, 3, Mode::Update)
            .expect("update")
            .document;
        assert_eq!(next.layer(&main.id).expect("updated main").fill, "#00A077");
        assert_eq!(next.tokens, consumer.tokens);
    }

    #[test]
    fn offline_unlink_preserves_an_authors_locked_main_and_children() {
        let locked = source()
            .apply(&[Operation::set(
                String::from("button"),
                crate::edit::Properties {
                    locked: Some(true),
                    ..crate::edit::Properties::default()
                },
            )])
            .expect("lock")
            .document;
        let linked = sync(&Document::starter(), &locked, 7, Mode::Link)
            .expect("link")
            .document;
        let detached = unlink(&linked, "source").expect("unlink");
        let page = detached.document.pages.last().expect("local page");
        assert!(page.library.is_none());
        assert!(page.layers[0].locked);
        assert_eq!(page.layers[0].children().len(), 1);
        assert_eq!(
            detached
                .document
                .revert(&detached.inverse)
                .expect("undo")
                .document,
            linked
        );
    }

    #[test]
    fn a_reopened_snapshot_cannot_claim_unrelated_local_layers_or_definitions() {
        let doc = sync(&Document::starter(), &source(), 0, Mode::Link)
            .expect("link")
            .document;
        let json = serde_json::to_string(&doc).expect("save");
        let restored: Document = serde_json::from_str(&json).expect("reopen");
        restored.validate().expect("valid link");
        assert_eq!(doc, restored);
        for key in ["layers", "components", "source"] {
            let mut corrupted = restored.clone();
            let page = corrupted.pages.last_mut().expect("library");
            let link = Arc::make_mut(page.library.as_mut().expect("link"));
            match key {
                "layers" => {
                    link.layers.insert("caption".into(), "posters".into());
                }
                "components" => {
                    link.components.insert("standard".into(), "local".into());
                }
                _ => link.source = String::from("bad / id"),
            }
            assert!(corrupted.validate().is_err(), "{key}");
        }
    }

    #[test]
    fn a_nested_instance_receives_one_copy_of_each_new_child_and_follows_deletions() {
        let wrapper=serde_json::from_value::<Vec<Operation>>(json!([
            {"op":"insert","parent":"assets","layer":{"id":"wrapper","name":"Toolbar","component":{"type":"main","id":"toolbar"},
                "kind":{"type":"board","children":[]},"bounds":{"x":200,"y":0,"width":200,"height":46},"fill":"#225566"}},
            {"op":"instantiate","component":"standard","id":"nested","parent":"wrapper","x":10,"y":3}
        ])).expect("nested component");
        let source = source().apply(&wrapper).expect("wrapper").document;
        let doc = sync(&Document::starter(), &source, 4, Mode::Link)
            .expect("link")
            .document;
        let toolbar = linked(&doc)
            .next()
            .expect("link")
            .component_id("toolbar")
            .expect("toolbar");
        let local = doc
            .apply(&[Operation::Instantiate {
                component: toolbar.into(),
                id: "copy".into(),
                parent: "posters".into(),
                index: None,
                x: 3.,
                y: 4.,
            }])
            .expect("local instance")
            .document;
        let ops=serde_json::from_value::<Vec<Operation>>(json!([
            {"op":"insert","parent":"button","layer":{"id":"icon","name":"Icon","kind":{"type":"rectangle"},"bounds":{"x":2,"y":2,"width":16,"height":16},"fill":"#554411"}},
            {"op":"delete","id":"caption"}
        ])).expect("source changes");
        let next = source.apply(&ops).expect("next").document;
        let update = sync(&local, &next, 5, Mode::Update).expect("update");
        let nested = &update.document.layer("copy").expect("copy").children()[0];
        assert_eq!(nested.children().len(), 1);
        assert_eq!(nested.children()[0].name, "Icon");
        assert_eq!(
            update
                .document
                .revert(&update.inverse)
                .expect("undo")
                .document
                .pages,
            local.pages
        );
    }

    #[test]
    fn refreshing_preserves_overrides_across_new_groups_and_resets_to_the_new_source() {
        let before = source();
        let linked = sync(&Document::starter(), &before, 1, Mode::Link)
            .expect("link")
            .document;
        let library = linked.pages.last().expect("library");
        let main = &library.layers[0];
        let doc = linked
            .apply(&[Operation::Instantiate {
                component: main.component.definition().expect("definition").id.clone(),
                id: "copy".into(),
                parent: "posters".into(),
                index: None,
                x: 3.,
                y: 4.,
            }])
            .expect("instance")
            .document;
        let label = &doc.layer("copy").expect("copy").children()[0];
        let edited = doc
            .apply(&[Operation::set(
                label.id.clone(),
                crate::edit::Properties {
                    text: Some("Keep this".into()),
                    ..crate::edit::Properties::default()
                },
            )])
            .expect("override")
            .document;
        let ops = serde_json::from_value::<Vec<Operation>>(json!([
            {"op":"insert","parent":"button","index":0,"layer":{"id":"body","name":"Body","kind":{"type":"group","children":[]},"bounds":{"x":5,"y":0,"width":72,"height":24},"fill":"#114466"}},
            {"op":"reparent","id":"caption","parent":"body","x":1,"y":2},
            {"op":"set","id":"caption","fields":{"text":"Save","size":20}},
            {"op":"set","id":"button","fields":{"fill":"#446688"}}
        ])).expect("source changes");
        let after = before.apply(&ops).expect("upstream").document;
        let update = sync(&edited, &after, 2, Mode::Update).expect("update");
        let next = &update.document;
        assert_eq!(next.pages.len(), edited.pages.len());
        assert_eq!(next.pages.last().expect("same library").id, library.id);
        assert_eq!(
            next.layer(&main.id).expect("same main").children()[0].name,
            "Body"
        );
        let copy = next.layer("copy").expect("copy");
        assert_eq!(copy.children().len(), 1);
        assert_eq!(copy.children()[0].children()[0].id, label.id);
        let scene = crate::scene::Scene::for_document(next, &next.pages[0]).expect("scene");
        assert_eq!(scene.get("copy").expect("copy").layer.fill, "#446688");
        assert!(
            matches!(&scene.get(&label.id).expect("label").layer.kind, Kind::Text{text,size,..} if text=="Keep this" && (*size-20.).abs()<f32::EPSILON)
        );
        let reset = next
            .apply(&[Operation::ResetOverrides { id: "copy".into() }])
            .expect("reset")
            .document;
        let scene = crate::scene::Scene::for_document(&reset, &reset.pages[0]).expect("scene");
        assert!(
            matches!(&scene.get(&label.id).expect("label").layer.kind, Kind::Text{text,..} if text=="Save")
        );
        assert_eq!(edited.replay(&update.inverse).expect("replay"), *next);
        let undo = next.revert(&update.inverse).expect("undo");
        assert_eq!(undo.document.pages, edited.pages);
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            *next
        );
    }

    #[test]
    fn consumers_cannot_edit_or_remove_a_linked_main() {
        let doc = sync(&Document::starter(), &source(), 0, Mode::Link)
            .expect("link")
            .document;
        let page = doc.pages.last().expect("library");
        let child = &page.layers[0].children()[0];
        for edit in [
            Operation::set(
                child.id.clone(),
                crate::edit::Properties {
                    text: Some("Overwrite".into()),
                    ..crate::edit::Properties::default()
                },
            ),
            Operation::DeletePage {
                id: page.id.clone(),
            },
            Operation::Reparent {
                id: child.id.clone(),
                parent: "posters".into(),
                index: None,
                x: 1.,
                y: 1.,
            },
        ] {
            assert!(doc.apply(&[edit]).is_err());
        }
    }

    #[test]
    fn unlinking_offline_preserves_instances_and_makes_their_main_editable() {
        let doc = sync(&Document::starter(), &source(), 1, Mode::Link)
            .expect("link")
            .document;
        let page = doc.pages.last().expect("library");
        let main = &page.layers[0];
        let definition = main.component.definition().expect("definition");
        let placed = doc
            .apply(&[Operation::Instantiate {
                component: definition.id.clone(),
                id: "copy".into(),
                parent: "posters".into(),
                index: None,
                x: 3.,
                y: 4.,
            }])
            .expect("instance")
            .document;
        let local = unlink(&placed, "source").expect("unlink");
        assert!(linked(&local.document).next().is_none());
        assert_eq!(
            local
                .document
                .layer("copy")
                .expect("instance")
                .component
                .source(),
            Some(main.id.as_str())
        );
        assert!(
            local
                .document
                .layer(&main.id)
                .expect("local main")
                .component
                .definition()
                .expect("definition")
                .library
                .is_none()
        );
        let edit = Operation::set(
            main.id.clone(),
            crate::edit::Properties {
                fill: Some("#123456".into()),
                ..crate::edit::Properties::default()
            },
        );
        let edited = local.document.apply(&[edit]).expect("update local main");
        let scene = crate::scene::Scene::for_document(&edited.document, &edited.document.pages[0])
            .expect("scene");
        assert_eq!(scene.get("copy").expect("copy").layer.fill, "#123456");
        assert_eq!(
            placed.replay(&local.inverse).expect("replay"),
            local.document
        );
        assert_eq!(
            local
                .document
                .revert(&local.inverse)
                .expect("undo")
                .document,
            placed
        );
    }

    #[test]
    fn linking_publishes_only_component_roots_and_their_children_in_one_undoable_change() {
        let consumer = Document::starter();
        let source = source();
        let linked_doc = sync(&consumer, &source, 7, Mode::Link).expect("link");
        let doc = &linked_doc.document;
        let library = linked(doc).next().expect("link metadata");
        assert_eq!((&library.source[..], library.revision), ("source", 7));
        let page = doc.pages.last().expect("library page");
        assert_eq!(page.layers.len(), 1);
        assert_eq!(page.layers[0].name, "Button");
        assert_eq!(page.layers[0].children()[0].name, "Caption");
        let main = page.layers[0].component.definition().expect("definition");
        assert_eq!(main.library.as_deref(), Some("source"));
        assert_eq!(library.component_id("standard"), Some(main.id.as_str()));
        assert_eq!(consumer.replay(&linked_doc.inverse).expect("replay"), *doc);
        let back = doc.revert(&linked_doc.inverse).expect("undo");
        assert_eq!(back.document.pages, consumer.pages);
        assert_eq!(
            back.document.revert(&back.inverse).expect("redo").document,
            *doc
        );
        assert!(source.layer("private").is_some());
        assert!(
            source
                .layer("button")
                .expect("main")
                .component
                .definition()
                .expect("source")
                .library
                .is_none()
        );
    }
}
