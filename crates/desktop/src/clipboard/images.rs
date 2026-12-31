//! Images are embedded once per referenced asset. Never open external paths or URLs.
use etch_core::{
    document::{Document, Kind, Layer, new_id, valid_id},
    edit::Operation,
    media::{MAX_BYTES, MAX_PIXELS, Raster},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

fn referenced<'a>(layer: &'a Layer, ids: &mut BTreeSet<&'a str>) {
    if let Kind::Image { asset, .. } = &layer.kind {
        ids.insert(asset);
    }
    for child in layer.children() {
        referenced(child, ids);
    }
}

pub(super) fn assets<'a>(layers: impl Iterator<Item = &'a Layer>) -> BTreeSet<&'a str> {
    let mut ids = BTreeSet::new();
    for layer in layers {
        referenced(layer, &mut ids);
    }
    ids
}

pub(super) fn restore(
    images: &BTreeMap<String, String>,
    document: &Document,
    operations: &mut Vec<Operation>,
) -> Result<HashMap<String, String>, String> {
    let mut replacements = HashMap::new();
    if images.is_empty() {
        return Ok(replacements);
    }
    let mut bytes = 0;
    let mut pixels = 0;
    let mut existing = HashMap::new();
    for (id, image) in &document.images {
        bytes += image.encoded().len();
        pixels += image.pixels();
        existing.insert(image.encoded(), id.clone());
    }
    for (old, data) in images {
        if !valid_id(old) {
            return Err("Повреждён идентификатор изображения".into());
        }
        if document
            .images
            .get(old)
            .is_some_and(|image| image.encoded() == data)
        {
            replacements.insert(old.clone(), old.clone());
            continue;
        }
        if let Some(id) = existing.get(data.as_str()) {
            replacements.insert(old.clone(), id.clone());
            continue;
        }
        bytes += data.len();
        if bytes > MAX_BYTES * 4 / 3 {
            return Err("Изображения документа превышают 12 МиБ".into());
        }
        let image = Arc::new(Raster::try_from(data.clone())?);
        pixels += image.pixels();
        if pixels > MAX_PIXELS {
            return Err("Изображения документа превышают 32 Мп".into());
        }
        let id = new_id();
        existing.insert(data.as_str(), id.clone());
        replacements.insert(old.clone(), id.clone());
        operations.push(Operation::AddImage { id, image });
    }
    Ok(replacements)
}
