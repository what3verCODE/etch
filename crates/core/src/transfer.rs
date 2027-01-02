//! Preserve or materialize references when transferring projected layers to a new location.
use crate::{
    component::{Attribute, Component, Components},
    document::{Document, Kind, Layer, new_id},
    prototype::Click,
    tokens::Resolved,
};
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

/// Shared context for all roots in one transfer. Assign screen IDs before visiting links.
pub struct Links<'a> {
    pub document: &'a Document,
    pub components: &'a Components,
    pub tokens: &'a Resolved,
    pub page: &'a str,
    pub same: bool,
    pub screens: HashMap<String, String>,
    pub images: HashMap<String, String>,
    pub detached: bool,
}

impl Links<'_> {
    fn destination(&self, id: &str) -> Option<&str> {
        if !self.same {
            return None;
        }
        self.document
            .pages
            .iter()
            .find(|p| p.is_screen(id))
            .map(|p| p.id.as_str())
    }

    fn click(&mut self, action: &mut Click) -> bool {
        let mut changed = false;
        if let Click::OpenOverlay {
            relative_to: anchor @ Some(_),
            ..
        } = action
        {
            if let Some(copy) = anchor.as_ref().and_then(|id| self.screens.get(id)) {
                *anchor = Some(copy.clone());
                changed = true;
            } else if !self.same {
                *anchor = None;
                self.detached = true;
                changed = true;
            }
        }
        let Some(id) = action.target() else {
            return changed;
        };
        let mut destination = None;
        let replacement = if let Some(copy) = self.screens.get(id) {
            changed = true;
            Some(copy.clone())
        } else if let Some(page) = self.destination(id) {
            if page != self.page {
                destination = Some(page.to_owned());
            }
            None
        } else {
            *action = Click::None;
            self.detached = true;
            return true;
        };
        match action {
            Click::Navigate { target, page, .. } | Click::OpenOverlay { target, page, .. } => {
                if let Some(copy) = replacement {
                    *target = Some(copy);
                }
                changed |= *page != destination;
                *page = destination;
            }
            Click::CloseOverlay { target, .. } if replacement.is_some() => *target = replacement,
            _ => {}
        }
        changed
    }

    fn prototype(&mut self, layer: &mut Layer) {
        let mut changed = self.click(&mut layer.click);
        layer.interactions.retain_mut(|interaction| {
            let action = interaction.action_mut();
            changed |= self.click(action);
            !action.is_none()
        });
        if changed && let Component::Instance { overrides, .. } = &mut layer.component {
            overrides.insert(Attribute::Click);
        }
    }

    fn styles(&mut self, layer: &mut Layer) {
        if !layer.fill_color_ref.is_empty()
            && (!self.same || !self.document.colors.contains_key(&layer.fill_color_ref))
        {
            layer.fill_color_ref.clear();
            self.detached = true;
        }
        if !self.same {
            self.detached |= !layer.component.is_none() || !layer.bindings.is_empty();
            layer.component = Component::None;
            layer.bindings.clear();
        } else if !layer.bindings.is_empty() {
            let mut bindings = std::mem::take(&mut layer.bindings);
            // Проверяем совместимость на копии, чтобы тема не заменила сохранённые значения слоя.
            let mut styled = layer.clone();
            bindings.retain(|slot, binding| {
                let found = self.tokens.bind(&mut styled, *slot, binding).is_ok();
                self.detached |= !found;
                found
            });
            layer.bindings = bindings;
        }
        if let Kind::Text {
            options, ranges, ..
        } = &mut layer.kind
        {
            let styles = std::iter::once(&mut options.style)
                .chain(ranges.iter_mut().map(|range| &mut range.style.typography));
            for style in styles {
                if let Some(id) = style
                    && (!self.same || !self.document.typographies.contains_key(id.as_str()))
                {
                    *style = None;
                    self.detached = true;
                }
            }
        }
    }

    fn component(
        &mut self,
        layer: &mut Layer,
        member: bool,
        root: bool,
        restored: &HashMap<String, String>,
    ) -> bool {
        if !self.same {
            return false;
        }
        let template = member
            || layer.component.definition().is_some_and(|definition| {
                self.components
                    .mains
                    .get(&definition.id)
                    .is_some_and(|main| main.id == layer.id)
            });
        if template && self.components.source(&layer.id).is_some() {
            layer.component = Component::Instance {
                source: layer.id.clone(),
                swap_slot: None,
                overrides: BTreeSet::new(),
            };
        }
        match &mut layer.component {
            Component::Main(definition) => {
                // A cut may have removed the former definition from this document.
                definition.id = new_id();
                definition.library = None;
            }
            Component::Instance {
                source,
                swap_slot,
                overrides,
            } => {
                if let Some(target) = restored.get(source) {
                    source.clone_from(target);
                    if let Some(slot) = swap_slot
                        && let Some(copy) = restored.get(slot)
                    {
                        slot.clone_from(copy);
                    }
                    return false;
                }
                let Some(origin) = self.components.source(source) else {
                    layer.component = Component::None;
                    self.detached = true;
                    return false;
                };
                if root
                    || swap_slot
                        .as_ref()
                        .is_some_and(|slot| self.components.source(slot).is_none())
                {
                    *swap_slot = None;
                }
                if root && origin.component.definition().is_none() {
                    overrides.extend([Attribute::X, Attribute::Y]);
                }
                if root && origin.transform != layer.transform {
                    overrides.insert(Attribute::Transform);
                }
            }
            Component::None => {}
        }
        template
    }

    /// Assign fresh IDs recursively. Leave source layers and existing assets untouched.
    pub fn rewrite(&mut self, layer: &mut Arc<Layer>) {
        self.visit(layer, false, true, &HashMap::new());
    }

    /// Restore links within a set of roots even if the original component was cut together
    /// with its instances. Every definition and member needs a fresh ID before relinking.
    pub fn rewrite_all<'a>(&mut self, roots: impl Iterator<Item = &'a mut Arc<Layer>>) {
        let roots: Vec<_> = roots.collect();
        let mut restored = HashMap::new();
        if self.same {
            for root in &roots {
                self.assign_members(root, false, &mut restored);
            }
        }
        for root in roots {
            self.visit(root, false, true, &restored);
        }
    }

    fn assign_members(&self, layer: &Layer, member: bool, restored: &mut HashMap<String, String>) {
        let restoring = member
            || layer
                .component
                .definition()
                .is_some_and(|definition| !self.components.mains.contains_key(&definition.id));
        if restoring {
            restored.insert(
                layer.id.clone(),
                self.screens.get(&layer.id).cloned().unwrap_or_else(new_id),
            );
        }
        for child in layer.children() {
            self.assign_members(child, restoring, restored);
        }
    }

    fn visit(
        &mut self,
        layer: &mut Arc<Layer>,
        member: bool,
        root: bool,
        restored: &HashMap<String, String>,
    ) {
        let next = Arc::make_mut(layer);
        let template = self.component(next, member, root, restored);
        next.id = restored
            .get(&next.id)
            .or_else(|| self.screens.get(&next.id))
            .cloned()
            .unwrap_or_else(new_id);
        for asset in next.image_assets_mut() {
            if let Some(id) = self.images.get(asset) {
                asset.clone_from(id);
            }
        }
        self.styles(next);
        self.prototype(next);
        if let Kind::Board { children } | Kind::Group { children } = &mut next.kind {
            for child in children {
                self.visit(child, template, false, restored);
            }
        }
    }
}
