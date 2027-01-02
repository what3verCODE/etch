//! Freeze the source's active token values before assigning local identifiers.

use super::{BTreeMap, Document, Kind, Layer, Link, Operation, new_id};
use crate::{
    component::{Attribute, Components},
    text::Typography,
    tokens::Resolved,
};
use std::sync::Arc;

pub(super) struct Resources<'a> {
    source: &'a Document,
    consumer: &'a Document,
    previous: Option<&'a Link>,
    components: Components,
    tokens: Resolved,
    styles: BTreeMap<String, String>,
    colors: BTreeMap<String, String>,
    images: BTreeMap<String, String>,
    edits: Vec<Operation>,
}

impl<'a> Resources<'a> {
    pub(super) fn new(
        source: &'a Document,
        consumer: &'a Document,
        previous: Option<&'a Link>,
    ) -> Result<Self, String> {
        Ok(Self {
            source,
            consumer,
            previous,
            components: Components::collect(source)?,
            tokens: source.tokens.resolve()?,
            styles: BTreeMap::new(),
            colors: BTreeMap::new(),
            images: BTreeMap::new(),
            edits: Vec::new(),
        })
    }

    fn typography(&mut self, original: &str) -> Result<String, String> {
        if let Some(local) = self.styles.get(original) {
            return Ok(local.clone());
        }
        let mut style = self
            .source
            .typographies
            .get(original)
            .ok_or("missing source typography")?
            .as_ref()
            .clone();
        style.library = Some(self.source.id.clone());
        let id = self
            .previous
            .and_then(|link| link.typographies.get(original))
            .cloned()
            .unwrap_or_else(new_id);
        if self.consumer.typographies.get(&id).map(AsRef::as_ref) != Some(&style) {
            self.edits.push(Operation::SetTypography {
                id: id.clone(),
                style: Some(Arc::new(style)),
            });
        }
        self.styles.insert(original.to_owned(), id.clone());
        Ok(id)
    }

    fn color(&mut self, original: &str) -> Result<String, String> {
        if let Some(local) = self.colors.get(original) {
            return Ok(local.clone());
        }
        let value = self
            .source
            .colors
            .get(original)
            .ok_or("missing source color")?;
        let id = self
            .previous
            .and_then(|link| link.colors.get(original))
            .cloned()
            .unwrap_or_else(new_id);
        if self.consumer.colors.get(&id) != Some(value) {
            self.edits.push(Operation::SetColor {
                id: id.clone(),
                color: Some(value.clone()),
            });
        }
        self.colors.insert(original.to_owned(), id.clone());
        Ok(id)
    }

    fn image(&mut self, original: &str) -> Result<String, String> {
        if let Some(local) = self.images.get(original) {
            return Ok(local.clone());
        }
        let image = self
            .source
            .images
            .get(original)
            .ok_or("missing source image")?;
        let id = self
            .previous
            .and_then(|link| link.images.get(original))
            .filter(|id| self.consumer.images.get(*id) == Some(image))
            .cloned()
            .unwrap_or_else(|| {
                let id = new_id();
                self.edits.push(Operation::AddImage {
                    id: id.clone(),
                    image: Arc::clone(image),
                });
                id
            });
        self.images.insert(original.to_owned(), id.clone());
        Ok(id)
    }

    pub(super) fn resolve(&mut self, original: &Arc<Layer>) -> Result<Layer, String> {
        let mut linked = self.components.inherit(original)?;
        Typography::project(&mut linked, &self.source.typographies)?;
        let mut layer = Arc::unwrap_or_clone(self.tokens.apply(&linked)?);
        if !layer.fill_color_ref.is_empty() {
            if layer
                .bindings
                .keys()
                .any(|slot| Attribute::for_slot(*slot) == Attribute::Fill)
            {
                layer.fill_color_ref.clear();
            } else {
                layer.fill_color_ref = self.color(&layer.fill_color_ref)?;
            }
        }
        if let Kind::Text {
            options, ranges, ..
        } = &mut layer.kind
        {
            if layer
                .bindings
                .keys()
                .any(|slot| Attribute::for_slot(*slot) == Attribute::Typography)
            {
                options.style = None;
            } else if let Some(style) = &mut options.style {
                *style = self.typography(style)?;
            }
            for range in ranges {
                if let Some(style) = &mut range.style.typography {
                    *style = self.typography(style)?;
                }
            }
        }
        for asset in layer.image_assets_mut() {
            *asset = self.image(asset)?;
        }
        layer.bindings.clear();
        Ok(layer)
    }

    pub(super) fn finish(mut self, link: &mut Link) -> Result<Vec<Operation>, String> {
        for (id, style) in self.source.typographies.iter() {
            if style.library.is_none() {
                self.typography(id)?;
            }
        }
        for id in self.source.colors.keys() {
            if !super::linked(self.source).any(|l| l.contains_color(id)) {
                self.color(id)?;
            }
        }
        if let Some(previous) = self.previous {
            self.release_removed(previous)?;
        }
        link.colors = self.colors;
        link.typographies = self.styles;
        link.images = self.images;
        Ok(self.edits)
    }

    fn release_removed(&mut self, old: &Link) -> Result<(), String> {
        let mut unused = std::collections::BTreeSet::new();
        for (remote, id) in &old.images {
            if self.images.get(remote) != Some(id) {
                unused.insert(id.as_str());
            }
        }
        for (remote, id) in &old.typographies {
            if !self.styles.contains_key(remote) {
                unused.insert(id.as_str());
            }
        }
        if unused.is_empty() {
            return Ok(());
        }
        for entry in self.consumer.deleted_components.values() {
            keep_referenced(std::slice::from_ref(&entry.layer), &mut unused);
        }
        for page in &self.consumer.pages {
            if page
                .library
                .as_ref()
                .is_none_or(|link| link.source != old.source)
            {
                keep_referenced(&page.layers, &mut unused);
            }
        }
        for (remote, id) in &old.typographies {
            if !self.styles.contains_key(remote) {
                self.edits.push(if unused.remove(id.as_str()) {
                    Operation::SetTypography {
                        id: id.clone(),
                        style: None,
                    }
                } else {
                    release_typography(self.consumer, id)?
                });
            }
        }
        self.edits.extend(
            unused
                .into_iter()
                .map(|id| Operation::RemoveImage { id: id.to_owned() }),
        );
        Ok(())
    }
}

// Keep resources referenced outside the snapshot, including explicit local overrides.
fn keep_referenced(layers: &[Arc<Layer>], unused: &mut std::collections::BTreeSet<&str>) {
    for layer in layers {
        if unused.is_empty() {
            return;
        }
        let local = |attribute| match &layer.component {
            super::Component::Instance { overrides, .. } => overrides.contains(&attribute),
            _ => true,
        };
        if local(Attribute::Stroke) {
            for image in layer.strokes().filter_map(|line| line.image.as_ref()) {
                unused.remove(image.asset.as_str());
            }
        }
        if local(Attribute::Image) || local(Attribute::Fill) {
            for (asset, _) in layer.fill_images() {
                unused.remove(asset);
            }
        }
        if let Kind::Text {
            options, ranges, ..
        } = &layer.kind
        {
            if local(Attribute::Typography)
                && let Some(id) = &options.style
            {
                unused.remove(id.as_str());
            }
            if local(Attribute::Ranges) {
                for range in ranges {
                    if let Some(id) = &range.style.typography {
                        unused.remove(id.as_str());
                    }
                }
            }
        }
        keep_referenced(layer.children(), unused);
    }
}

pub(super) fn release_typography(doc: &Document, id: &str) -> Result<Operation, String> {
    let mut style = doc
        .typographies
        .get(id)
        .ok_or("missing linked typography")?
        .as_ref()
        .clone();
    style.library = None;
    Ok(Operation::SetTypography {
        id: id.to_owned(),
        style: Some(Arc::new(style)),
    })
}
