//! The layer tree is in front-to-back order. Only visible rows are widgets.
mod drag;
mod replace;
mod search;

use super::rename::Rename;
use crate::{
    Editor, Library, Rail, Zoom,
    canvas::{MAX_SELECTION, TOO_MANY},
    section,
    style::{Icon, font, hit, row, slot},
};
use eframe::egui::{self, Align2, PointerButton, Rect, ScrollArea, Sense, Ui, vec2};
use etch_core::{
    document::{Kind, Layer, Page},
    edit::Properties,
    scene::{Item, Scene},
};
use num_traits::ToPrimitive as _;
use std::collections::HashSet;

const HEIGHT: f32 = 36.;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Search {
    #[default]
    Closed,
    Focus,
    Active,
}

#[derive(Default)]
pub struct Layers {
    pub(crate) expanded: HashSet<String>,
    rows: Vec<usize>,
    query: String,
    search: Search,
    scope: search::Scope,
    filters: Vec<search::LayerType>,
    replacement: Option<replace::Form>,
    index: search::Index,
    jump_top: bool,
    reveal: bool,
    offset: f32,
    rename: Option<Rename>,
    drag: Option<drag::Drag>,
}

impl Layers {
    pub(crate) fn cancel_drag(&mut self) {
        self.drag = None;
    }

    pub(crate) const fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    fn toggle(&mut self, layer: &Layer, modifiers: egui::Modifiers) {
        if self.expanded.remove(&layer.id) {
            if modifiers.shift {
                self.expanded.clear();
            }
        } else if modifiers.alt {
            let mut stack = vec![layer];
            while let Some(node) = stack.pop() {
                if !node.children().is_empty() {
                    self.expanded.insert(node.id.clone());
                    stack.extend(node.children().iter().map(AsRef::as_ref));
                }
            }
        } else {
            self.expanded.insert(layer.id.clone());
        }
    }

    fn row_index(&self, scene: &Scene, id: &str) -> Option<usize> {
        let index = scene.index_of(id)?;
        self.rows.iter().position(|i| *i == index)
    }

    pub(crate) fn follow(&mut self, scene: &Scene, selection: &[String]) -> bool {
        self.reveal = selection.len() == 1;
        let mut updated = false;
        for id in selection {
            let mut parent = scene.get(id).and_then(|item| item.parent);
            while let Some(index) = parent {
                let item = &scene.items[index];
                if !self.expanded.contains(&item.layer.id) {
                    self.expanded.insert(item.layer.id.clone());
                    updated = true;
                }
                parent = item.parent;
            }
        }
        updated && !self.filtering()
    }

    fn reveal_offset(
        &mut self,
        scene: &Scene,
        selection: &[String],
        top: f32,
        height: f32,
    ) -> Option<f32> {
        if std::mem::take(&mut self.jump_top) {
            return Some(0.);
        }
        if !std::mem::take(&mut self.reveal) {
            return None;
        }
        let [id] = selection else {
            return None;
        };
        let y = self.row_index(scene, id)?.to_f32()? * HEIGHT;
        if y >= top && y + HEIGHT <= top + height {
            return None;
        }
        let limit = self.rows.len().to_f32()?.mul_add(HEIGHT, -height).max(0.);
        Some((y + (HEIGHT - height) / 2.).clamp(0., limit))
    }

    pub(crate) const fn focus_search(&mut self) {
        self.search = Search::Focus;
    }
}

impl Editor {
    pub(crate) fn rename_selected(&mut self, scene: &Scene) {
        let Some(item) = self.selected(scene) else {
            return;
        };
        if !self.actor.can_edit()
            || item.locked
            || self.view.state.document.pages[self.page].library.is_some()
        {
            return;
        }
        self.preferences.panels = true;
        self.rail = Rail::Design;
        self.library = Library::Layers;
        self.layers.rename = Some(Rename::new(&item.layer.id, &item.layer.name));
        self.layers.stop_search();
        self.layers.follow(scene, &self.canvas.selection);
        self.update_rows();
    }

    fn tree_header(&mut self, ui: &mut Ui, page: &Page, scene: &Scene, split: f32) -> f32 {
        let area = ui.max_rect();
        let colors = self.colors;
        let title = slot(area, 0., split, area.width(), 46.);
        ui.painter().line_segment(
            [title.left_top(), title.right_top()],
            egui::Stroke::new(1.5, colors.highlight),
        );
        let button = slot(title, title.width() - 44., 9., 28., 28.);
        let (icon, label) = if self.layers.search == Search::Closed {
            (
                Icon::Search,
                format!(
                    "Поиск слоёв  {}",
                    crate::style::shortcut(ui, egui::Modifiers::COMMAND, egui::Key::F)
                ),
            )
        } else {
            (Icon::Close, "Закрыть поиск".into())
        };
        if icon.button(ui, button, &label, false, colors).clicked() && !self.close_layer_search() {
            self.layers.focus_search();
        }
        let name = slot(title, 18., 8., title.width() - 70., 30.);
        if self.layers.search == Search::Closed {
            if self.isolation.is_some() {
                if ui
                    .put(name, egui::Button::new("Выйти из изоляции  F"))
                    .clicked()
                {
                    self.toggle_isolation(scene);
                }
                return 0.;
            }
            ui.painter().with_clip_rect(name).text(
                name.left_center(),
                Align2::LEFT_CENTER,
                page.name.to_uppercase(),
                font(12., false),
                colors.dim,
            );
            0.
        } else {
            self.layer_search(ui, page, scene, name)
        }
    }

    pub(super) fn layer_tree(&mut self, ui: &mut Ui, page: &Page, scene: &Scene, split: f32) {
        if self.layers.rename.as_ref().is_some_and(|draft| {
            !self.actor.can_edit()
                || page.library.is_some()
                || scene.get(&draft.id).is_none_or(|item| item.locked)
        }) {
            self.layers.rename = None;
        }
        let split = split + self.tree_header(ui, page, scene, split);
        let area = ui.max_rect();
        let mut tree = section(
            ui,
            slot(
                area,
                0.,
                split + 48.,
                area.width(),
                area.height() - split - 48.,
            ),
            "tree",
        );
        tree.spacing_mut().item_spacing.y = 0.0;
        let salt = (&self.view.state.document.id, &page.id);
        let mut scroll = ScrollArea::vertical().id_salt(salt);
        let panel = tree.max_rect();
        let offset = if self.layers.drag.is_some() {
            self.layers.reveal = false;
            super::edge_scroll(
                ui,
                panel,
                self.layers.offset,
                self.layers.rows.len(),
                HEIGHT,
            )
        } else {
            self.layers.reveal_offset(
                scene,
                &self.canvas.selection,
                self.layers.offset,
                panel.height(),
            )
        };
        if let Some(y) = offset {
            scroll = scroll.vertical_scroll_offset(y);
        }
        let mut drop_at = None;
        let output = scroll.show_rows(&mut tree, HEIGHT, self.layers.rows.len(), |ui, range| {
            for n in range {
                let Some(&index) = self.layers.rows.get(n) else {
                    continue;
                };
                let item = &scene.items[index];
                let rect = row(ui, HEIGHT);
                self.tree_row(ui, rect, item, scene, page);
                if self.layers.drag.is_some()
                    && let Some(point) = ui.input(|input| input.pointer.latest_pos())
                    && rect.intersect(panel).contains(point)
                {
                    drop_at = Some(drag::target(
                        ui,
                        rect,
                        index,
                        item,
                        point.y,
                        self.colors.accent,
                    ));
                }
            }
        });
        self.layers.offset = output.state.clamped_offset().y;
        self.finish_layer_drag(ui, page, scene, drop_at);
    }

    pub(crate) fn update_rows(&mut self) {
        let active = self.active_scene();
        let scene = &active;
        self.layers.rows.clear();
        if self.layers.filtering() {
            self.layers.index.filter(
                scene,
                self.layers.scope,
                &self.layers.query,
                &mut self.layers.rows,
            );
            let filters = &self.layers.filters;
            if !filters.is_empty() {
                self.layers.rows.retain(|&i| {
                    filters
                        .iter()
                        .any(|kind| kind.matches(&scene.items[i].layer, &self.view.components))
                });
            }
            if self.isolation.is_some() {
                self.layers
                    .rows
                    .retain(|&i| scene.index_of(&scene.items[i].layer.id).is_some());
            }
            return;
        }
        let stack: Vec<_> = if let Some(mode) = &self.isolation {
            mode.roots
                .iter()
                .filter_map(|id| scene.index_of(id))
                .collect()
        } else {
            self.view.state.document.pages[self.page]
                .layers
                .iter()
                .filter_map(|layer| scene.index_of(&layer.id))
                .collect()
        };
        branch_rows(scene, stack, &self.layers.expanded, &mut self.layers.rows);
    }
}

/// Обходит ветви от переднего плана к заднему для дерева редактора и осмотра.
pub fn branch_rows(
    scene: &Scene,
    mut stack: Vec<usize>,
    expanded: &HashSet<String>,
    rows: &mut Vec<usize>,
) {
    while let Some(index) = stack.pop() {
        let item = &scene.items[index];
        rows.push(index);
        if !item.layer.children().is_empty() && expanded.contains(&item.layer.id) {
            for layer in item.layer.children() {
                if let Some(child) = scene.index_of(&layer.id) {
                    stack.push(child);
                }
            }
        }
    }
}

impl Editor {
    fn tree_row(&mut self, ui: &mut Ui, rect: Rect, item: &Item, scene: &Scene, page: &Page) {
        let layer = &item.layer;
        let colors = self.colors;
        let indent = (f32::from(item.depth) * 16.).min((rect.width() - 162.).max(0.));
        let line = section(ui, rect, &layer.id);
        let selected = self.canvas.selection.contains(&layer.id);
        let hover = ui.rect_contains_pointer(rect);
        let p = line.painter();
        if selected || hover {
            p.rect_filled(
                rect.shrink2(vec2(0., 2.)),
                0,
                if selected {
                    colors.highlight
                } else {
                    colors.field
                },
            );
        }
        let icon = match layer.kind {
            Kind::Board { .. } => Icon::Board,
            Kind::Group { .. } => Icon::Layers,
            Kind::Path { .. } | Kind::SvgDefinitions { .. } => Icon::Path,
            Kind::Rectangle => Icon::Rect,
            Kind::Ellipse => Icon::Circle,
            Kind::Image { .. } => Icon::Image,
            Kind::Text { .. } => Icon::Text,
        };
        let ink = if selected || !layer.component.is_none() {
            colors.accent
        } else {
            colors.dim
        };
        if !self.layers.filtering() && !layer.children().is_empty() {
            let toggle = if self.layers.expanded.contains(&layer.id) {
                Icon::Down
            } else {
                Icon::Right
            };
            let disclosure = slot(rect, 5. + indent, 7., 22., 22.);
            toggle.draw(p, disclosure.shrink(5.), ink);
            if hit(&line, disclosure, "expand", "Раскрыть слой").clicked() {
                self.layers.toggle(layer, ui.input(|input| input.modifiers));
                self.update_rows();
            }
        }
        icon.draw(p, slot(rect, 32. + indent, 11., 14., 14.), ink);
        let label = slot(
            rect,
            26. + indent,
            2.,
            (rect.width() - 84. - indent).max(10.),
            32.,
        );
        if self
            .layers
            .rename
            .as_ref()
            .is_some_and(|draft| draft.id == layer.id)
        {
            self.rename_layer_input(ui, label, layer);
            return;
        }
        let text = if layer.hidden {
            ink.gamma_multiply(0.52)
        } else {
            ink
        };
        p.with_clip_rect(label.intersect(line.clip_rect())).text(
            rect.left_center() + vec2(indent + 54., 0.),
            Align2::LEFT_CENTER,
            &layer.name,
            font(12., false),
            text,
        );
        self.layer_label(&line, label, item, scene, page);
        if self.actor.can_edit() && page.library.is_none() {
            self.layer_flags(&line, rect, layer, hover);
        }
    }

    fn layer_label(&mut self, ui: &Ui, label: Rect, item: &Item, scene: &Scene, page: &Page) {
        let layer = &item.layer;
        if let Some(route) = &mut self.route
            && ui.clip_rect().contains(label.center())
        {
            route.layer(&layer.id, label.center());
        }
        let response = ui.interact(
            label,
            ui.make_persistent_id("layer"),
            Sense::click_and_drag(),
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &layer.name));
        if self.filtering_layers()
            && self.layers.scope == search::Scope::Text
            && let Kind::Text { text, .. } = &layer.kind
        {
            response.clone().on_hover_ui(|ui| {
                ui.label(text);
            });
        }
        if response.drag_started_by(PointerButton::Primary) {
            self.begin_layer_drag(item, scene, page);
        }
        if response.clicked() || response.double_clicked() {
            let modifiers = ui.input(|i| i.modifiers);
            if modifiers.shift {
                self.select_range(scene, &layer.id);
            } else if modifiers.command
                && !self.canvas.selection.contains(&layer.id)
                && self.canvas.selection.len() >= MAX_SELECTION
            {
                self.flash(TOO_MANY);
            } else {
                self.canvas.select(&layer.id, modifiers.command);
            }
            self.rail = Rail::Design;
            if response.double_clicked() {
                if response
                    .interact_pointer_pos()
                    .is_some_and(|p| p.x < label.left() + 26.)
                {
                    self.zoom = Some(Zoom::Selected);
                } else {
                    self.rename_selected(scene);
                }
            }
        }
        if response.secondary_clicked() && !self.canvas.selection.contains(&layer.id) {
            self.canvas.select(&layer.id, false);
        }
        self.menu(&response, scene, page);
    }

    fn select_range(&mut self, scene: &Scene, id: &str) {
        let selected = &mut self.canvas.selection;
        let start = selected
            .last()
            .and_then(|last| self.layers.row_index(scene, last));
        let Some(end) = self.layers.row_index(scene, id) else {
            return;
        };
        let start = start.unwrap_or(end);
        let seen: HashSet<_> = selected.iter().map(String::as_str).collect();
        let mut more: Vec<_> = self.layers.rows[start.min(end)..=start.max(end)]
            .iter()
            .map(|&i| scene.items[i].layer.id.as_str())
            .filter(|&layer| layer != id && !seen.contains(layer))
            .take(MAX_SELECTION + 1)
            .collect();
        if seen.len() + more.len() + usize::from(!seen.contains(id)) > MAX_SELECTION {
            self.flash(TOO_MANY);
            return;
        }
        if start > end {
            more.reverse();
        }
        selected.retain(|layer| layer != id);
        selected.extend(more.into_iter().map(str::to_owned));
        selected.push(id.to_owned());
    }

    fn rename_layer_input(&mut self, ui: &mut Ui, label: Rect, layer: &Layer) {
        match Rename::edit(&mut self.layers.rename, ui, label, "Имя слоя", &layer.name) {
            Ok(Some(name)) => self.set(
                &layer.id,
                Properties {
                    name: Some(name),
                    ..Properties::default()
                },
            ),
            Err(error) => self.error = Some(error),
            Ok(None) => (),
        }
    }

    fn layer_flags(&mut self, line: &Ui, rect: Rect, layer: &Layer, hover: bool) {
        let eye = if layer.hidden {
            Icon::Hidden
        } else {
            Icon::Eye
        };
        let lock = if layer.locked {
            Icon::Lock
        } else {
            Icon::Unlock
        };
        if (hover || layer.hidden)
            && eye
                .button(
                    line,
                    slot(rect, rect.width() - 54., 6., 24., 24.),
                    "Видимость",
                    layer.hidden,
                    self.colors,
                )
                .clicked()
        {
            self.set(
                &layer.id,
                Properties {
                    hidden: Some(!layer.hidden),
                    ..Properties::default()
                },
            );
        }
        if (hover || layer.locked)
            && lock
                .button(
                    line,
                    slot(rect, rect.width() - 28., 6., 24., 24.),
                    "Заблокировать",
                    layer.locked,
                    self.colors,
                )
                .clicked()
        {
            self.set(
                &layer.id,
                Properties {
                    locked: Some(!layer.locked),
                    ..Properties::default()
                },
            );
        }
    }
}
