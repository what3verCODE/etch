use crate::{
    panels::branch_rows,
    section,
    style::{self, Icon, Palette, slot},
};
use eframe::egui::{self, Rect, ScrollArea, Ui};
use etch_core::scene::Scene;
use num_traits::ToPrimitive as _;
use std::{
    collections::HashSet,
    sync::{Arc, Weak},
};

const HEIGHT: f32 = 30.;

#[derive(Default)]
pub(super) struct Tree {
    scene: Weak<Scene>,
    expanded: HashSet<String>,
    rows: Vec<usize>,
    pub(super) reveal: bool,
}

impl Tree {
    /// Индексы строк действительны только для той версии сцены, по которой они построены.
    fn refresh(&mut self, scene: &Arc<Scene>, root: usize, selection: &[String]) -> Option<f32> {
        let changed = self.scene.as_ptr() != Arc::as_ptr(scene);
        if self.rows.is_empty() && self.expanded.is_empty() {
            self.expanded.insert(scene.items[root].layer.id.clone());
            self.reveal = true;
        }
        let reveal = std::mem::take(&mut self.reveal);
        if !changed && !reveal {
            return None;
        }
        self.scene = Arc::downgrade(scene);
        let selected = selection.first().and_then(|id| scene.index_of(id));
        if reveal && let Some(mut item) = selected {
            while item != root
                && let Some(parent) = scene.items[item].parent
            {
                self.expanded.insert(scene.items[parent].layer.id.clone());
                item = parent;
            }
        }
        self.rows.clear();
        branch_rows(scene, vec![root], &self.expanded, &mut self.rows);
        self.rows
            .retain(|&i| scene.items[i].visible_bounds.is_some());
        if reveal {
            let item = selected?;
            let index = self.rows.iter().position(|&i| i == item)?;
            return Some(index.to_f32()? * HEIGHT);
        }
        None
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        panel: Rect,
        scene: &Arc<Scene>,
        root: usize,
        selection: &[String],
        colors: Palette,
    ) -> Option<usize> {
        ui.painter().rect_filled(panel, 0., colors.panel);
        let mut left = section(ui, panel.shrink(10.), "viewer-tree");
        left.strong("Слои");
        left.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::vertical().id_salt(&scene.items[root].layer.id);
        if let Some(y) = self.refresh(scene, root, selection) {
            scroll = scroll.vertical_scroll_offset((y - left.available_height() / 2.).max(0.));
        }
        let mut selected = None;
        scroll.show_rows(&mut left, HEIGHT, self.rows.len(), |ui, range| {
            for &index in &self.rows[range] {
                let item = &scene.items[index];
                let layer = &item.layer;
                let row = style::row(ui, HEIGHT);
                let indent =
                    (f32::from(item.depth - scene.items[root].depth) * 14.).min(row.width() * 0.6);
                if !layer.children().is_empty() {
                    let expanded = self.expanded.contains(&layer.id);
                    let icon = if expanded { Icon::Down } else { Icon::Right };
                    let line = section(ui, row, &layer.id);
                    let bounds = slot(row, indent, 3., 24., 24.);
                    if icon
                        .button(&line, bounds, "Раскрыть слой", false, colors)
                        .clicked()
                    {
                        if expanded {
                            self.expanded.remove(&layer.id);
                        } else {
                            self.expanded.insert(layer.id.clone());
                        }
                        self.scene = Weak::new();
                    }
                }
                let rect = slot(row, indent + 26., 0., row.width() - indent - 26., HEIGHT);
                let label =
                    egui::Button::selectable(selection.contains(&layer.id), &layer.name).truncate();
                if ui.put(rect, label).clicked() {
                    selected = Some(index);
                }
            }
        });
        selected
    }
}
