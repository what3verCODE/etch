//! Reconcile by persistent identifiers, even when layers move between containers.

use super::{Component, Kind, Layer, Operation, Page};
use crate::edit::Properties;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Default)]
struct Changes<'a> {
    originals: HashMap<&'a str, (&'a str, &'a Layer)>,
    order: HashMap<&'a str, Vec<&'a str>>,
    edits: Vec<Operation>,
    locks: Vec<Operation>,
}

fn lock(layer: &Layer, locked: bool) -> Operation {
    Operation::set(
        layer.id.clone(),
        Properties {
            component: Some(layer.component.clone()),
            locked: Some(locked),
            ..Properties::default()
        },
    )
}

// Moving one layer down shifts the whole interval up. Keep those siblings
// untouched, both to respect their locks and to avoid quadratic undo records.
fn moved_down(order: &[&str], desired: &[Arc<Layer>], index: usize) -> Option<usize> {
    let displaced = *order.get(index)?;
    let mut end = index;
    while let Some(&next) = order.get(end + 1) {
        if desired.get(end)?.id != next {
            break;
        }
        end += 1;
    }
    (end > index && desired.get(end)?.id == displaced).then_some(end)
}

pub(super) fn localize(layer: &Layer, ops: &mut Vec<Operation>) {
    if layer.locked {
        ops.push(lock(layer, false));
    }
    for child in layer.children() {
        localize(child, ops);
    }
    if let Component::Main(definition) = &layer.component {
        let mut local = definition.clone();
        local.library = None;
        ops.push(Operation::set(
            layer.id.clone(),
            Properties {
                component: Some(Component::Main(local)),
                locked: layer.locked.then_some(true),
                ..Properties::default()
            },
        ));
    } else if layer.locked {
        ops.push(lock(layer, true));
    }
}

impl<'a> Changes<'a> {
    fn index(&mut self, parent: &'a str, children: &'a [Arc<Layer>], retained: &HashSet<&str>) {
        fn survives(layer: &Layer, retained: &HashSet<&str>) -> bool {
            retained.contains(layer.id.as_str())
                || layer
                    .children()
                    .iter()
                    .any(|child| survives(child, retained))
        }
        let mut order = Vec::with_capacity(children.len());
        for layer in children {
            if layer.locked {
                self.edits.push(lock(layer, false));
            }
            // Removing a sibling must not generate a reorder of every layer after it.
            if !survives(layer, retained) {
                self.edits.push(Operation::Delete {
                    id: layer.id.clone(),
                });
                continue;
            }
            self.originals.insert(&layer.id, (parent, layer));
            order.push(layer.id.as_str());
            self.index(&layer.id, layer.children(), retained);
        }
        self.order.insert(parent, order);
    }

    fn fresh(&self, layer: &Layer) -> bool {
        !self.originals.contains_key(layer.id.as_str())
            && layer.children().iter().all(|child| self.fresh(child))
    }

    fn position(
        &mut self,
        old: &str,
        parent: &'a str,
        index: usize,
        desired: &'a [Arc<Layer>],
    ) -> Result<(), String> {
        let layer = &desired[index];
        let siblings = self
            .order
            .get_mut(old)
            .ok_or("missing previous library parent")?;
        if parent == old && siblings.get(index) == Some(&layer.id.as_str()) {
            return Ok(());
        }
        if parent == old
            && let Some(end) = moved_down(siblings, desired, index)
            && self
                .originals
                .get(siblings[index])
                .is_some_and(|(_, head)| !head.locked)
        {
            let id = siblings.remove(index);
            siblings.insert(end, id);
            self.edits.push(Operation::Reorder {
                id: id.to_owned(),
                index: end,
            });
            return Ok(());
        }
        let previous = siblings
            .iter()
            .position(|&id| id == layer.id)
            .ok_or("missing previous library layer")?;
        siblings.remove(previous);
        self.edits.push(if parent == old {
            Operation::Reorder {
                id: layer.id.clone(),
                index,
            }
        } else {
            Operation::Reparent {
                id: layer.id.clone(),
                parent: parent.to_owned(),
                index: Some(index),
                x: layer.bounds.x,
                y: layer.bounds.y,
            }
        });
        self.order
            .get_mut(parent)
            .ok_or("missing library parent")?
            .insert(index, &layer.id);
        Ok(())
    }

    fn properties(&mut self, old: &Layer, layer: &Layer) -> Result<(), String> {
        if std::mem::discriminant(&old.kind) != std::mem::discriminant(&layer.kind) {
            return Err(format!("incompatible library layer {}", layer.id));
        }
        let mut fields = Properties::frozen(old, layer);
        fields.component = None;
        fields.locked = None;
        if fields == Properties::default() && layer.component == old.component {
            return Ok(());
        }
        if fields.width.is_some() || fields.height.is_some() {
            fields.item = Some(layer.item);
        }
        fields.component = Some(layer.component.clone());
        self.edits.push(Operation::set(layer.id.clone(), fields));
        Ok(())
    }

    fn place(&mut self, parent: &'a str, children: &'a [Arc<Layer>]) -> Result<(), String> {
        for (index, layer) in children.iter().enumerate() {
            if let Some(&(old, original)) = self.originals.get(layer.id.as_str()) {
                self.position(old, parent, index, children)?;
                self.properties(original, layer)?;
            } else {
                let fresh = self.fresh(layer);
                let mut inserted = Arc::clone(layer);
                if !fresh {
                    // New wrapper around surviving children. Move them after the wrapper exists.
                    let shell = Arc::make_mut(&mut inserted);
                    shell.locked = false;
                    if let Kind::Group { children } | Kind::Board { children } = &mut shell.kind {
                        children.clear();
                    }
                    self.order.insert(&layer.id, Vec::new());
                }
                self.order
                    .get_mut(parent)
                    .ok_or("missing library parent")?
                    .insert(index, &layer.id);
                self.edits.push(Operation::Insert {
                    parent: parent.to_owned(),
                    index: Some(index),
                    layer: inserted,
                });
                if fresh {
                    continue;
                }
            }
            self.place(&layer.id, layer.children())?;
            if layer.locked {
                self.locks.push(lock(layer, true));
            }
        }
        Ok(())
    }

    // Only now are all retained descendants safe outside any removed containers.
    fn trim(&mut self, parent: &str, children: &[Arc<Layer>]) {
        let Some(order) = self.order.get(parent) else {
            return;
        };
        for id in order.iter().skip(children.len()) {
            self.edits.push(Operation::Delete {
                id: (*id).to_owned(),
            });
        }
        for child in children {
            self.trim(&child.id, child.children());
        }
    }
}

pub(super) fn between(previous: &Page, next: &Page) -> Result<Vec<Operation>, String> {
    let mut changes = Changes::default();
    let link = next.library.as_ref().ok_or("missing library snapshot")?;
    let retained = link.layers.values().map(String::as_str).collect();
    changes.index(&previous.id, &previous.layers, &retained);
    changes.place(&next.id, &next.layers)?;
    changes.trim(&next.id, &next.layers);
    changes.edits.extend(changes.locks);
    if previous.name != next.name {
        changes.edits.push(Operation::RenamePage {
            id: next.id.clone(),
            name: next.name.clone(),
        });
    }
    changes.edits.push(Operation::SetLibrary {
        page: next.id.clone(),
        link: next.library.clone(),
    });
    Ok(changes.edits)
}
