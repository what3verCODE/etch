//! Canvas picking uses the hit layer's tree path, never a group's empty box.
use super::Canvas;
use etch_core::{
    document::{Kind, Page},
    scene::{Item, Scene},
};
use std::collections::HashSet;

pub const MAX_SELECTION: usize = 4096;
pub const TOO_MANY: &str = "Можно выделить до 4096 слоёв";

fn parents(scene: &Scene, from: Option<usize>) -> impl Iterator<Item = usize> + '_ {
    std::iter::successors(from, |&i| scene.items[i].parent)
}

pub fn selectable(item: &Item) -> bool {
    !item.locked
        && item.visible_bounds.is_some()
        && !matches!(item.layer.kind, Kind::SvgDefinitions { .. })
}

impl Canvas {
    pub fn select_level(&mut self, scene: &Scene, up: bool) -> Result<(), &'static str> {
        let mut selected = Vec::new();
        let mut seen = HashSet::new();
        let mut include = |id: &str| {
            if let Some(i) = scene.index_of(id)
                && selectable(&scene.items[i])
                && seen.insert(i)
            {
                if selected.len() == MAX_SELECTION {
                    return Err(TOO_MANY);
                }
                selected.push(id.to_owned());
            }
            Ok(())
        };
        for id in &self.selection {
            let Some(item) = scene.get(id) else {
                continue;
            };
            if up {
                include(item.parent.map_or(id, |p| &scene.items[p].layer.id))?;
            } else if item.layer.children().is_empty() {
                include(id)?;
            } else {
                for child in item.layer.children() {
                    include(&child.id)?;
                }
            }
        }
        if !selected.is_empty() {
            self.selection = selected;
        }
        Ok(())
    }

    pub fn cycle(&mut self, scene: &Scene, page: &Page, backward: bool) {
        if self.selection.len() > 1
            && let Some(item) = self
                .selection
                .iter()
                .filter_map(|id| scene.get(id))
                .find(|item| selectable(item))
        {
            self.select(&item.layer.id, false);
            return;
        }
        let current = self.selection.first().and_then(|id| scene.get(id));
        let layers = current
            .and_then(|item| item.parent)
            .map_or(page.layers.as_slice(), |i| scene.items[i].layer.children());
        let count = layers.len();
        for step in 1..=count {
            let index = match (current, backward) {
                (Some(item), false) => (item.index + count - step) % count,
                (Some(item), true) => (item.index + step) % count,
                (None, false) => step - 1,
                (None, true) => count - step,
            };
            let id = &layers[index].id;
            if scene.get(id).is_some_and(selectable) {
                self.select(id, false);
                break;
            }
        }
    }

    pub fn pick<'a>(&self, scene: &'a Scene, point: (f32, f32), deep: bool) -> Option<&'a Item> {
        let leaf = scene.hit(point)?;
        if deep || leaf.parent.is_none() {
            return Some(leaf);
        }
        let mut containers = parents(scene, leaf.parent)
            .filter(|&i| {
                let item = &scene.items[i];
                scene.get(&item.layer.id).is_some()
                    && selectable(item)
                    && match item.layer.kind {
                        Kind::Group { .. } => true,
                        Kind::Board { .. } => {
                            item.parent.is_some() || !item.layer.component.is_none()
                        }
                        _ => false,
                    }
            })
            .peekable();
        if containers.peek().is_none() {
            return Some(leaf);
        }
        // Parents of the current selection are open for picking siblings at
        // their own level. The selected container itself still takes the click.
        let open = self
            .selection
            .iter()
            .filter_map(|id| scene.get(id))
            .flat_map(|item| parents(scene, item.parent))
            .collect::<HashSet<_>>();
        let mut picked = leaf;
        for i in containers {
            if open.contains(&i) {
                break;
            }
            picked = &scene.items[i];
        }
        Some(picked)
    }

    pub fn child_at<'a>(&self, scene: &'a Scene, point: (f32, f32)) -> Option<&'a Item> {
        let [id] = self.selection.as_slice() else {
            return None;
        };
        let selected = scene.index_of(id)?;
        let mut item = scene.hit(point)?;
        while let Some(parent) = item.parent {
            if parent == selected {
                return selectable(item).then_some(item);
            }
            item = &scene.items[parent];
        }
        None
    }
}
