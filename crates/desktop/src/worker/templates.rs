//! Sizes an instance will have outside the layout hosting its original.
use etch_core::{
    component::Components,
    document::{Bounds, Document, Layer, Page},
    layout::Sizing,
    scene::Scene,
    tokens::Resolved,
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

pub(super) type Sizes = HashMap<String, Bounds>;

pub(super) fn measure(
    document: &Document,
    components: &Components,
    tokens: &Resolved,
    scenes: &[Arc<Scene>],
) -> Result<Sizes, String> {
    let mut sizes = Sizes::with_capacity(components.mains.len());
    let mut detached = BTreeMap::new();
    for main in components.mains.values() {
        let mut bounds = tokens.apply(main)?.bounds;
        if !main.layout.is_free()
            && let Some(source) = scenes.iter().find_map(|scene| scene.get(&main.id))
        {
            let hug_width = main.item.width == Sizing::Hug;
            let hug_height = main.item.height == Sizing::Hug;
            // A row can wrap differently once it stops filling its parent.
            let reflow = if hug_width {
                !hug_height && source.bounds.height.to_bits() != bounds.height.to_bits()
            } else {
                hug_height && source.bounds.width.to_bits() != bounds.width.to_bits()
            };
            if source.parent.is_some() && reflow {
                // A main may contain another main. Equal-depth trees never
                // overlap, so their ids are unique within each temporary page.
                detached
                    .entry(source.depth)
                    .or_insert_with(|| Page::new("templates", "Templates"))
                    .layers
                    .push(Arc::clone(main));
                continue;
            }
            if source.parent.is_none() || hug_width || hug_height {
                bounds = source.bounds;
            }
        }
        sizes.insert(main.id.clone(), bounds);
    }
    for page in detached.values() {
        let projection = Scene::resolved(page, tokens, components, document)?;
        for main in &page.layers {
            if let Some(item) = projection.get(&main.id) {
                sizes.insert(main.id.clone(), item.bounds);
            }
        }
    }
    Ok(sizes)
}

impl super::View {
    pub fn template_bounds(&self, main: &Layer) -> Bounds {
        self.templates.get(&main.id).copied().unwrap_or(main.bounds)
    }
}
