//! Structural edits are recorded as ordinary operations, including generated layer IDs.

use super::{Attribute, Component, Document, Layer, Operation, copy_template, new_id};
use crate::document::MAX_IDENTIFIERS;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

// A local layer or missing link must not shift a source index onto the wrong child.
fn position(parent: &Layer, copy: &Layer, index: Option<usize>, moving: Option<&str>) -> usize {
    let siblings = parent
        .children()
        .iter()
        .filter(|item| Some(item.id.as_str()) != moving);
    let copied = copy
        .children()
        .iter()
        .filter(|item| moving.is_none() || item.component.member() != moving);
    let index = index.unwrap_or_else(|| parent.children().len());
    let mut previous = None;
    for (i, sibling) in siblings.enumerate() {
        if i >= index {
            if let Some(at) = copied
                .clone()
                .position(|item| item.component.member() == Some(&sibling.id))
            {
                return at;
            }
            break;
        }
        previous = Some(sibling.id.as_str());
    }
    if let Some(id) = previous
        && let Some(at) = copied
            .clone()
            .position(|item| item.component.member() == Some(id))
    {
        return at + 1;
    }
    index.min(copied.count())
}

#[derive(Default)]
struct Links<'a> {
    copies: HashMap<&'a str, Vec<&'a Arc<Layer>>>,
    parents: HashMap<&'a str, &'a Arc<Layer>>,
    layers: usize,
}

impl<'a> Links<'a> {
    fn visit(
        &mut self,
        layers: &'a [Arc<Layer>],
        parent: Option<&'a Arc<Layer>>,
        in_main: bool,
        local: bool,
    ) {
        self.layers += layers.len();
        for layer in layers {
            // A linked snapshot already includes all nested copies from its source.
            if local && let Some(source) = layer.component.source() {
                self.copies.entry(source).or_default().push(layer);
            }
            if local
                && let Component::Instance {
                    swap_slot: Some(slot),
                    ..
                } = &layer.component
                && layer.component.source() != Some(slot)
            {
                self.copies.entry(slot).or_default().push(layer);
            }
            if (in_main || layer.component.source().is_some())
                && let Some(parent) = parent
            {
                self.parents.insert(&layer.id, parent);
            }
            self.visit(
                layer.children(),
                Some(layer),
                in_main || layer.component.definition().is_some(),
                local,
            );
        }
    }

    fn containers(&self, id: &str) -> impl Iterator<Item = &'a Arc<Layer>> {
        self.copies
            .get(id)
            .into_iter()
            .flatten()
            .copied()
            .filter(move |copy| copy.component.source() == Some(id))
    }

    // A main nested in another component can also have independent instances.
    // Only the members of copies of its parent follow deletion and reparenting.
    fn members(&self, id: &str) -> impl Iterator<Item = &'a Arc<Layer>> {
        let parent = self.parent(id);
        self.copies
            .get(id)
            .into_iter()
            .flatten()
            .copied()
            .filter(move |copy| {
                copy.component.member() == Some(id)
                    && parent.is_some_and(|owner| {
                        self.parent(&copy.id)
                            .is_some_and(|root| root.component.source() == Some(&owner.id))
                    })
            })
    }

    fn recipient_count(&self, id: &str, depth: u8) -> Result<usize, String> {
        if depth > 24 {
            return Err("cyclic component link".into());
        }
        let mut count = 1;
        for copy in self.containers(id) {
            count += self.recipient_count(&copy.id, depth + 1)?;
        }
        Ok(count)
    }

    // Reject amplification before allocating a subtree and generating IDs for each recipient.
    fn check_capacity(layer: &Layer, count: usize, available: usize) -> Result<(), String> {
        let mut ids = HashSet::new();
        layer.validate(&mut ids, 1)?;
        if count > available / ids.len() {
            return Err("component copies exceed document layer limit".into());
        }
        Ok(())
    }

    fn delete(&self, id: &str, depth: u8, out: &mut Vec<Operation>) -> Result<(), String> {
        if depth > 24 {
            return Err("cyclic component link".into());
        }
        for copy in self.members(id) {
            self.delete(&copy.id, depth + 1, out)?;
            out.push(Operation::Delete {
                id: copy.id.clone(),
            });
        }
        Ok(())
    }

    fn insert(
        &self,
        parent: &Layer,
        index: Option<usize>,
        layer: &Arc<Layer>,
        depth: u8,
        out: &mut Vec<Operation>,
    ) -> Result<(), String> {
        if depth > 24 {
            return Err("cyclic component link".into());
        }
        for copy in self.containers(&parent.id) {
            let inserted = copy_template(layer, new_id());
            let position = Some(position(parent, copy, index, None));
            self.insert(copy, position, &inserted, depth + 1, out)?;
            out.push(Operation::Insert {
                parent: copy.id.clone(),
                index: position,
                layer: inserted,
            });
        }
        Ok(())
    }

    fn reorder(
        &self,
        id: &str,
        index: usize,
        depth: u8,
        out: &mut Vec<Operation>,
    ) -> Result<(), String> {
        let Some(parent) = self.parents.get(id) else {
            return Ok(());
        };
        if depth > 24 {
            return Err("cyclic component link".into());
        }
        for copy in self.containers(&parent.id) {
            if let Some(child) = copy
                .children()
                .iter()
                .find(|item| item.component.member() == Some(id))
            {
                let at = position(parent, copy, Some(index), Some(id));
                self.reorder(&child.id, at, depth + 1, out)?;
                out.push(Operation::Reorder {
                    id: child.id.clone(),
                    index: at,
                });
            }
        }
        Ok(())
    }

    fn parent(&self, id: &str) -> Option<&'a Layer> {
        self.parents.get(id).copied().map(AsRef::as_ref)
    }

    // Walk to the shared ancestor in this particular instance, then follow the
    // destination's source links. Two copies of the same main can sit side by side.
    fn destination(&self, id: &str, copy: &Layer, target: &Layer) -> Option<&'a Layer> {
        let path: Vec<_> = std::iter::successors(Some(target), |layer| self.parent(&layer.id))
            .map(|layer| layer.id.as_str())
            .collect();
        let mut candidate = self.parent(&copy.id)?;
        let mut source = self.parent(id)?;
        while candidate.component.source() == Some(&source.id) {
            if let Some(depth) = path.iter().position(|&id| id == source.id) {
                for &child in path[..depth].iter().rev() {
                    candidate = candidate
                        .children()
                        .iter()
                        .find(|item| item.component.source() == Some(child))?;
                }
                return Some(candidate);
            }
            candidate = self.parent(&candidate.id)?;
            source = self.parent(&source.id)?;
        }
        None
    }

    fn reparent(
        &self,
        source: &Layer,
        target: Option<&Layer>,
        index: Option<usize>,
        origin: (f32, f32),
        depth: u8,
        out: &mut Vec<Operation>,
    ) -> Result<(), String> {
        if depth >= 24 {
            return Err("cyclic component link".into());
        }
        let id = &source.id;
        let mut reached = HashSet::new();
        for copy in self.members(id) {
            let Some((parent, dest)) =
                target.and_then(|parent| Some((parent, self.destination(id, copy, parent)?)))
            else {
                self.delete(&copy.id, depth + 1, out)?;
                out.push(Operation::Delete {
                    id: copy.id.clone(),
                });
                continue;
            };
            reached.insert(dest.id.as_str());
            let Component::Instance { overrides, .. } = &copy.component else {
                continue;
            };
            let x = if overrides.contains(&Attribute::X) {
                copy.bounds.x
            } else {
                origin.0
            };
            let y = if overrides.contains(&Attribute::Y) {
                copy.bounds.y
            } else {
                origin.1
            };
            let at = Some(position(parent, dest, index, Some(id)));
            self.reparent(copy, Some(dest), at, (x, y), depth + 1, out)?;
            out.push(Operation::Reparent {
                id: copy.id.clone(),
                parent: dest.id.clone(),
                index: at,
                x,
                y,
            });
        }
        if let Some(parent) = target {
            let missing: Vec<_> = self
                .containers(&parent.id)
                .filter(|dest| !reached.contains(dest.id.as_str()))
                .collect();
            if !missing.is_empty() {
                let mut count = 0;
                for dest in &missing {
                    count += self.recipient_count(&dest.id, 0)?;
                }
                Self::check_capacity(source, count, MAX_IDENTIFIERS)?;
            }
            for dest in missing {
                let mut new_layer = copy_template(source, new_id());
                let bounds = &mut Arc::make_mut(&mut new_layer).bounds;
                (bounds.x, bounds.y) = origin;
                let at = Some(position(parent, dest, index, None));
                self.insert(dest, at, &new_layer, depth + 1, out)?;
                out.push(Operation::Insert {
                    parent: dest.id.clone(),
                    index: at,
                    layer: new_layer,
                });
            }
        }
        Ok(())
    }
}

/// Для локальных изменений вне оригиналов не нужно собирать ссылки со всех страниц.
pub fn propagate(
    document: &Document,
    operation: &Operation,
    in_main: impl Fn(&str) -> bool,
) -> Result<Vec<Operation>, String> {
    let mut out = Vec::new();
    let affects_copies = match operation {
        Operation::Insert { parent, .. } => in_main(parent),
        Operation::Delete { id } | Operation::Reorder { id, .. } => in_main(id),
        Operation::Reparent { id, parent, .. } => in_main(id) || in_main(parent),
        _ => false,
    };
    if !affects_copies {
        return Ok(out);
    }
    let mut links = Links::default();
    for page in &document.pages {
        links.visit(&page.layers, None, false, page.library.is_none());
    }
    match operation {
        Operation::Insert {
            parent,
            index,
            layer,
        } if links.copies.contains_key(parent.as_str()) => {
            let container = document.layer(parent).ok_or("missing source parent")?;
            Links::check_capacity(
                layer,
                links.recipient_count(parent, 0)?,
                MAX_IDENTIFIERS.saturating_sub(links.layers),
            )?;
            links.insert(container, *index, layer, 0, &mut out)?;
        }
        Operation::Reorder { id, index } => links.reorder(id, *index, 0, &mut out)?,
        Operation::Reparent {
            id,
            parent,
            index,
            x,
            y,
        } if links.copies.contains_key(id.as_str())
            || links.copies.contains_key(parent.as_str()) =>
        {
            let source = document.layer(id).ok_or("missing source layer")?;
            links.reparent(
                source,
                document.layer(parent),
                *index,
                (*x, *y),
                0,
                &mut out,
            )?;
        }
        Operation::Delete { id } if links.parents.contains_key(id.as_str()) => {
            links.delete(id, 0, &mut out)?;
        }
        _ => {}
    }
    Ok(out)
}
