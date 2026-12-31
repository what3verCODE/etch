use crate::{After, Editor};
use eframe::egui::{Color32, Key, PointerButton, Rect, Stroke, StrokeKind, Ui};
use etch_core::{
    document::{Kind, Page},
    edit::Operation,
    scene::{Item, Scene},
};

pub(super) struct Drag {
    roots: Vec<usize>,
    page: String,
    base: u64,
}

pub(super) struct Target {
    parent: Option<usize>,
    index: usize,
}

pub(super) fn target(
    ui: &Ui,
    rect: Rect,
    row: usize,
    item: &Item,
    y: f32,
    color: Color32,
) -> Target {
    let stroke = Stroke::new(2., color);
    if matches!(item.layer.kind, Kind::Board { .. } | Kind::Group { .. })
        && (y - rect.center().y).abs() <= rect.height() / 4.
    {
        ui.painter()
            .rect_stroke(rect.shrink(2.), 4, stroke, StrokeKind::Inside);
        return Target {
            parent: Some(row),
            index: item.layer.children().len(),
        };
    }
    // At the top edge of the row the dragged layer will paint after this sibling.
    let above = y < rect.center().y;
    let edge = if above { rect.top() } else { rect.bottom() };
    ui.painter().hline(rect.x_range(), edge, stroke);
    Target {
        parent: item.parent,
        index: item.index + usize::from(above),
    }
}

impl Target {
    fn allows(&self, scene: &Scene, roots: &[usize]) -> bool {
        let mut ancestor = self.parent;
        while let Some(index) = ancestor {
            if scene.items[index].locked || roots.binary_search(&index).is_ok() {
                return false;
            }
            ancestor = scene.items[index].parent;
        }
        true
    }

    fn operations(&self, scene: &Scene, page: &Page, roots: &[usize]) -> Vec<Operation> {
        let Some(&first) = roots.first() else {
            return Vec::new();
        };
        let start = scene.items[first].index;
        if (start..=start + roots.len()).contains(&self.index)
            && roots.iter().enumerate().all(|(i, &root)| {
                let item = &scene.items[root];
                item.parent == self.parent && item.index == start + i
            })
        {
            return Vec::new();
        }
        let mut ops = Vec::new();
        let mut slot = self.index;
        let mut removed = 0;
        for (inserted, &root) in roots.iter().enumerate() {
            let item = &scene.items[root];
            if item.parent == self.parent {
                // Roots are in paint order. All earlier siblings have been taken
                // out and the new block starts at the original boundary.
                let mut old = item.index - removed;
                if item.index < self.index {
                    slot -= 1;
                } else {
                    old += inserted;
                }
                removed += 1;
                if old != slot {
                    ops.push(Operation::Reorder {
                        id: item.layer.id.clone(),
                        index: slot,
                    });
                }
            } else {
                let parent = self.parent.map(|index| &scene.items[index]);
                crate::canvas::reparent(
                    &mut ops,
                    item,
                    parent,
                    &page.id,
                    Some(slot),
                    item.bounds.center(),
                );
            }
            slot += 1;
        }
        ops
    }
}

impl Editor {
    pub(super) fn begin_layer_drag(&mut self, item: &Item, scene: &Scene, page: &Page) {
        if item.locked || !self.actor.can_edit() || self.pending.is_some() || page.library.is_some()
        {
            return;
        }
        if !self.canvas.selection.contains(&item.layer.id) {
            self.canvas.select(&item.layer.id, false);
        }
        let mut roots: Vec<_> = self
            .canvas
            .root_items(scene)
            .filter_map(|root| scene.index_of(&root.layer.id))
            .collect();
        roots.sort_unstable();
        self.layers.drag = Some(Drag {
            roots,
            page: page.id.clone(),
            base: self.view.state.revision,
        });
    }

    pub(super) fn finish_layer_drag(
        &mut self,
        ui: &Ui,
        page: &Page,
        scene: &Scene,
        target: Option<Target>,
    ) {
        if ui.input(|i| !i.focused || i.key_pressed(Key::Escape)) || !self.actor.can_edit() {
            self.layers.drag = None;
            return;
        }
        if ui.input(|i| i.pointer.primary_down()) {
            return;
        }
        let (Some(drag), Some(target)) = (self.layers.drag.take(), target) else {
            return;
        };
        if !ui.input(|i| i.pointer.button_released(PointerButton::Primary)) {
            return;
        }
        if drag.page != page.id || self.view.state.revision != drag.base {
            self.flash("Слои изменились, повтори перемещение");
            return;
        }
        if !target.allows(scene, &drag.roots) {
            self.flash("Сюда нельзя перенести выделенные слои");
            return;
        }
        let operations = target.operations(scene, page, &drag.roots);
        if operations.is_empty() {
            return;
        }
        if let Some(index) = target.parent {
            self.layers
                .expanded
                .insert(scene.items[index].layer.id.clone());
        }
        let ids = drag
            .roots
            .iter()
            .map(|&i| scene.items[i].layer.id.clone())
            .collect();
        self.edit("Переместить слои", operations, After::Select(ids));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use etch_core::document::{Bounds, Document, Layer};
    use std::sync::Arc;

    #[test]
    fn dropping_any_subset_at_each_sibling_boundary_preserves_relative_order_and_undo() {
        let ids = ["one", "two", "three", "four", "five"];
        let mut page = Page::new("page", "Page");
        page.layers = ids
            .iter()
            .map(|id| {
                Arc::new(Layer::new(
                    id,
                    id,
                    Kind::Rectangle,
                    Bounds::new(0., 0., 10., 10.),
                    "#FFFFFF",
                ))
            })
            .collect();
        let scene = Scene::new(&page);
        let document = Document::new("doc", "Doc", vec![page]);
        let page = &document.pages[0];
        for mask in 1..1 << ids.len() {
            let selected = |i: &usize| mask & (1 << *i) != 0;
            let roots: Vec<_> = (0..ids.len()).filter(selected).collect();
            for index in 0..=ids.len() {
                let target = Target {
                    parent: None,
                    index,
                };
                let order: Vec<_> = (0..index)
                    .filter(|i| !selected(i))
                    .chain(roots.iter().copied())
                    .chain((index..ids.len()).filter(|i| !selected(i)))
                    .map(|i| ids[i])
                    .collect();
                let ops = target.operations(&scene, page, &roots);
                if order == ids {
                    assert_eq!(ops, Vec::new());
                    continue;
                }
                let change = document.apply(&ops).expect("one drop");
                assert_eq!(
                    change.document.pages[0]
                        .layers
                        .iter()
                        .map(|l| l.id.as_str())
                        .collect::<Vec<_>>(),
                    order
                );
                let undo = change.document.revert(&change.inverse).expect("undo");
                assert_eq!(undo.document, document);
            }
        }
    }
}
