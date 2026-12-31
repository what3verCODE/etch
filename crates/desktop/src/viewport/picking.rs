//! Explicitly choose a painted layer or its container in a stack of overlaps.
use super::composite::corners;
use crate::{Editor, canvas::selectable, style::ACCENT};
use eframe::egui::{self, Popup, Response, Shape, Stroke, Ui};
use etch_core::{
    document::{Bounds, Kind},
    scene::Scene,
};
use std::collections::{HashMap, HashSet};

fn stack(scene: &Scene, point: (f32, f32)) -> Vec<usize> {
    let mut hits = HashSet::new();
    for item in scene.intersecting(Bounds::new(point.0, point.1, 0., 0.)) {
        if !selectable(item)
            || (matches!(item.layer.kind, Kind::Group { .. })
                && !item.layer.combination.is_boolean())
            || !item.contains(scene, point)
        {
            continue;
        }
        // Empty group boxes aren't hits. Offer a group only over a visible child.
        let mut current = scene.index_of(&item.layer.id);
        while let Some(i) = current {
            let layer = &scene.items[i];
            if !selectable(layer) || !hits.insert(i) {
                break;
            }
            current = layer.parent;
        }
    }
    let mut ordered: Vec<_> = hits.into_iter().collect();
    ordered.sort_unstable_by(|a, b| b.cmp(a));
    ordered
}

impl Editor {
    pub(super) fn pick_menu(&mut self, ui: &mut Ui, response: &Response, scene: &Scene) {
        if self.viewport != Some(response.rect)
            || self.canvas.path.is_some()
            || self.inline.is_some()
        {
            return;
        }
        let Some(anchor) = Popup::context_menu(response).get_anchor_rect() else {
            return;
        };
        let point = self.canvas.world(response.rect, anchor.center());
        let layers = stack(scene, point);
        if layers.len() < 2 {
            return;
        }
        ui.menu_button("Выбрать слой", |ui| {
            let width = 220.;
            ui.set_width(width);
            let height = ui.spacing().interact_size.y.max(24.);
            let mut counts = HashMap::new();
            for &i in &layers {
                *counts
                    .entry(scene.items[i].layer.name.as_str())
                    .or_insert(0_usize) += 1;
            }
            egui::ScrollArea::vertical().max_height(310.).show_rows(
                ui,
                height,
                layers.len(),
                |ui, range| {
                    for rank in range {
                        let item = &scene.items[layers[rank]];
                        let layer = &item.layer;
                        let label = if counts[layer.name.as_str()] > 1 {
                            format!("{}. {}", rank + 1, layer.name)
                        } else {
                            layer.name.clone()
                        };
                        let selected = self.canvas.selection.contains(&layer.id);
                        let row = ui
                            .push_id(&layer.id, |ui| {
                                ui.add_sized(
                                    [width, height],
                                    egui::Button::selectable(selected, label).truncate(),
                                )
                            })
                            .inner;
                        if row.hovered() {
                            let frame = self.canvas.screen(response.rect, item.bounds);
                            response
                                .ctx
                                .layer_painter(response.layer_id)
                                .with_clip_rect(response.rect)
                                .add(Shape::closed_line(
                                    corners(frame, item.transform).to_vec(),
                                    Stroke::new(2., ACCENT),
                                ));
                        }
                        if row.clicked() {
                            self.canvas.select(&layer.id, false);
                            ui.close();
                        }
                    }
                },
            );
        });
        ui.separator();
    }
}
