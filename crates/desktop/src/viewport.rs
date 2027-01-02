mod component;
pub use component::ComponentDrag;
pub mod composite;
mod grid_edit;
mod grids;
mod guides;
mod layers;
pub use layers::Layers;
mod order;
pub use order::{Phase, inside, paint_order};
mod paint;
mod picker;
pub use picker::Picker;
mod picking;
mod presence;
pub use presence::Presence;
mod selection;
mod spacing;

use crate::{
    After, Editor, Rail, Tool, Zoom,
    canvas::{Gesture, Snapping, board_at},
    style::{Icon, slot},
};
use eframe::egui::{
    self, CursorIcon, Key, PointerButton, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, vec2,
};
use etch_core::{
    document::{Bounds, Kind, Layer, Page, new_id},
    edit::Operation,
    scene::{Camera, Scene},
};
use std::sync::Arc;

const SELECTION_PADDING: f32 = 40.;
const PAGE_PADDING: f32 = 160.;

pub struct Isolation {
    pub(super) selection: Vec<String>,
    pub(super) roots: Vec<String>,
    pub(super) scene: Arc<Scene>,
}

impl Isolation {
    /// Как в Penpot, вновь появившиеся объекты входят в изоляцию, удалённые из неё исчезают.
    pub(super) fn refresh(self, before: &Arc<Scene>, current: &Arc<Scene>) -> Option<Self> {
        if Arc::ptr_eq(before, current) {
            return Some(self);
        }
        let focused: std::collections::HashSet<_> = self.roots.iter().collect();
        let mut roots = Vec::new();
        let mut depth = None;
        for item in &current.items {
            // Потомки уже входят в выделенную ветвь и не должны повторяться в списке слоёв.
            if depth.is_some_and(|parent| item.depth > parent) {
                continue;
            }
            depth = None;
            let id = &item.layer.id;
            if focused.contains(id) || before.get(id).is_none() {
                roots.push(id.clone());
                depth = Some(item.depth);
            }
        }
        Self::new(current, roots, self.selection)
    }

    pub(super) fn new(
        scene: &Scene,
        mut roots: Vec<String>,
        selection: Vec<String>,
    ) -> Option<Self> {
        roots.retain(|id| scene.get(id).is_some());
        if roots.is_empty() {
            return None;
        }
        roots.sort_unstable_by_key(|id| scene.index_of(id));
        Some(Self {
            scene: Arc::new(scene.isolated(&roots)),
            selection,
            roots,
        })
    }
}

impl Editor {
    pub(super) fn active_scene(&self) -> Arc<Scene> {
        Arc::clone(
            self.isolation
                .as_ref()
                .map_or(&self.view.scenes[self.page], |mode| &mode.scene),
        )
    }

    pub(super) fn toggle_isolation(&mut self, scene: &Scene) {
        if let Some(mut mode) = self.isolation.take() {
            let page = &self.view.scenes[self.page];
            mode.selection.retain(|id| page.get(id).is_some());
            self.canvas.selection = mode.selection;
            self.restore_page();
        } else {
            let roots = self.canvas.roots(scene);
            if roots.is_empty() {
                return;
            }
            self.remember_page();
            let selection = std::mem::take(&mut self.canvas.selection);
            self.isolation = Isolation::new(scene, roots, selection);
            self.zoom = Some(Zoom::Isolation);
        }
        self.update_rows();
    }
}

pub const TOOLBAR_WIDTH: f32 = 460.;

fn toolbar_rect(area: Rect, rulers: bool) -> Rect {
    let y = if rulers { 28.0 } else { 8.0 };
    Rect::from_center_size(
        area.center_top() + vec2(0., y + 29.),
        vec2(TOOLBAR_WIDTH, 58.),
    )
}

fn corners(bounds: Rect) -> [Pos2; 4] {
    [
        bounds.left_top(),
        bounds.right_top(),
        bounds.right_bottom(),
        bounds.left_bottom(),
    ]
}

impl Editor {
    pub(super) fn surface(&mut self, ui: &mut Ui, page: &Page, scene: &Arc<Scene>) {
        let area = ui.max_rect();
        let editable = self.actor.can_edit() && page.library.is_none();
        let toolbar = if editable {
            toolbar_rect(area, self.preferences.rulers)
        } else {
            Rect::NOTHING
        };
        self.adjust_camera(area, scene, ui.ctx().pointer_hover_pos());
        if let Some(route) = &mut self.route
            && let Some(camera) = route.position(area.size())
        {
            self.canvas.camera = camera;
        }
        let response = ui.interact(
            area,
            ui.scope_id().with("viewport"),
            Sense::click_and_drag(),
        );
        let placing = self.assets.drag.is_some();
        let picking = self.picker.is_some();
        let editing_grid = !picking && self.grid_pointer(ui, &response, scene, page, toolbar);
        if !picking
            && !placing
            && !editing_grid
            && self.route.is_none()
            && !self.connection_pointer(ui, &response, page, scene, toolbar)
        {
            self.pointer(ui, &response, page, scene, toolbar);
        }
        self.paint(ui, scene, page);
        if editing_grid {
            self.grid_overlay(ui, &response, scene, page);
        } else if !picking {
            self.menu(&response, scene, page);
        }
        self.draw_guides(ui, area, page, scene);
        self.draw_snapping(ui, area);
        self.draw_path_editor(ui, area, scene);
        if !picking {
            self.draw_threads(ui, area, page, scene);
        }
        self.draw_connections(ui, page, scene, toolbar);
        self.show_participants(ui, page, &response, toolbar);
        if placing {
            self.drop_component(ui, page, scene, toolbar);
        } else if self.canvas.tool == Tool::Move
            && self.canvas.gesture.is_none()
            && self.connection.is_none()
            && self.inline.is_none()
            && !self.canvas.selection.is_empty()
            && ui.input(|i| i.modifiers.alt)
            && let Some(pos) = response.hover_pos()
            && (!self.preferences.panels || !toolbar.contains(pos))
        {
            let hovered = scene.hit(self.canvas.world(area, pos));
            crate::inspect::distances(ui.painter(), area, scene, &self.canvas, hovered);
        }
        self.inline_editor(ui, area, scene);
        if self.preferences.panels {
            if self.preferences.rulers {
                self.draw_rulers(ui, area);
            }
            if editing_grid {
                self.grid_actions(ui, toolbar, scene);
            } else if editable {
                self.toolbar(ui, toolbar);
            }
        }
        if picking {
            self.pick_color(ui, &response, scene, toolbar);
        }
    }

    fn adjust_camera(&mut self, area: Rect, scene: &Scene, pointer: Option<Pos2>) {
        if let Some(old) = self.viewport
            && old.size() != area.size()
        {
            let change = (area.size() - old.size()) / 2.0;
            self.canvas.camera.pan(change.x, change.y);
        }
        self.viewport = Some(area);
        match self.zoom.take() {
            Some(Zoom::Restore(position)) => self.canvas.camera = position.camera(area.size()),
            Some(Zoom::Center(x, y)) => {
                let camera = &mut self.canvas.camera;
                camera.x = x - area.width() / (2. * camera.zoom);
                camera.y = y - area.height() / (2. * camera.zoom);
            }
            Some(Zoom::Exact(scale)) => {
                self.canvas
                    .camera
                    .zoom_at(area.width() / 2.0, area.height() / 2.0, scale);
            }
            Some(Zoom::Step(factor)) => {
                let point = pointer
                    .filter(|p| area.contains(*p))
                    .unwrap_or_else(|| area.center())
                    - area.min;
                let camera = &mut self.canvas.camera;
                camera.zoom_at(point.x, point.y, camera.zoom * factor);
            }
            Some(mode @ (Zoom::Selected | Zoom::Isolation)) => {
                let ids = if matches!(mode, Zoom::Isolation)
                    && let Some(focus) = &self.isolation
                {
                    &focus.roots
                } else {
                    &self.canvas.selection
                };
                if let Some(bounds) = ids
                    .iter()
                    .filter_map(|id| scene.get(id))
                    .map(etch_core::scene::Item::extent)
                    .reduce(Bounds::union)
                {
                    self.canvas.fit_bounds(area, bounds, SELECTION_PADDING);
                }
            }
            Some(Zoom::All) => {
                if let Some(bounds) = scene
                    .items
                    .iter()
                    .filter(|item| {
                        item.parent
                            .is_none_or(|i| scene.get(&scene.items[i].layer.id).is_none())
                            && scene.get(&item.layer.id).is_some()
                    })
                    .map(etch_core::scene::Item::extent)
                    .reduce(Bounds::union)
                {
                    self.canvas.fit_bounds(area, bounds, PAGE_PADDING);
                }
            }
            Some(Zoom::Fit) => {
                let fallback = Bounds::new(0.0, 0.0, area.width(), area.height());
                let bounds = scene
                    .items
                    .iter()
                    .filter(|item| {
                        item.parent.is_none()
                            || self.isolation.is_some()
                                && item
                                    .parent
                                    .is_some_and(|i| scene.get(&scene.items[i].layer.id).is_none())
                    })
                    .filter_map(|item| item.visible_bounds)
                    .reduce(Bounds::union)
                    .unwrap_or(fallback);
                self.canvas.fit(area, bounds);
            }
            None => (),
        }
    }

    fn toolbar(&mut self, ui: &Ui, rect: Rect) {
        let p = ui.painter();
        let colors = self.colors;
        p.rect(
            rect,
            8,
            colors.panel,
            Stroke::new(1.5, colors.highlight),
            StrokeKind::Inside,
        );
        let tools = [
            (Tool::Move, Icon::Cursor, "Переместить  V"),
            (Tool::Board, Icon::Board, "Доска  B"),
            (Tool::Rectangle, Icon::Rect, "Прямоугольник  R"),
            (Tool::Ellipse, Icon::Circle, "Эллипс  E"),
            (Tool::Line, Icon::Line, "Линия  L"),
            (Tool::Arrow, Icon::Arrow, "Стрелка  Shift+L"),
            (Tool::Pen, Icon::Path, "Перо  P"),
            (Tool::Pencil, Icon::Pencil, "Карандаш  Shift+C"),
            (Tool::Text, Icon::Text, "Текст  T"),
            (Tool::Pan, Icon::Hand, "Панорама  H  /  Пробел"),
            (Tool::Comment, Icon::Comment, "Комментарии  C"),
        ];
        let mut x = 13.0;
        for (tool, icon, title) in tools {
            if tool == Tool::Pan {
                p.line_segment(
                    [rect.min + vec2(x + 2., 12.), rect.min + vec2(x + 2., 42.)],
                    Stroke::new(1., colors.highlight),
                );
                x += 10.;
            }
            if icon
                .button(
                    ui,
                    slot(rect, x, 10., 34., 34.),
                    title,
                    self.canvas.tool == tool,
                    colors,
                )
                .clicked()
            {
                self.choose(tool);
            }
            x += 39.;
        }
        p.rect_filled(
            Rect::from_center_size(rect.center_bottom() - vec2(0., 6.), vec2(62., 4.)),
            2,
            colors.highlight,
        );
    }

    fn magnify(&mut self, ui: &Ui, response: &Response, offset: egui::Vec2) -> bool {
        if self.canvas.gesture.is_none()
            && !ui.ctx().egui_wants_keyboard_input()
            && ui.input(|input| {
                input.focused
                    && input.key_down(Key::Z)
                    && !input.modifiers.command
                    && !input.modifiers.ctrl
            })
        {
            let decrease = ui.input(|input| input.modifiers.alt);
            ui.ctx().set_cursor_icon(if decrease {
                CursorIcon::ZoomOut
            } else {
                CursorIcon::ZoomIn
            });
            if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
                let camera = &mut self.canvas.camera;
                camera.zoom_at(
                    offset.x,
                    offset.y,
                    if decrease {
                        camera.zoom / Camera::STEP
                    } else {
                        camera.zoom * Camera::STEP
                    },
                );
            }
            return true;
        }
        false
    }

    /// Во время ввода текста остаются доступны только масштаб и прокрутка холста.
    fn navigate_canvas(&mut self, ui: &Ui, offset: egui::Vec2) {
        let (zoom, scroll) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta));
        if (zoom - 1.).abs() > f32::EPSILON {
            self.canvas
                .camera
                .zoom_at(offset.x, offset.y, self.canvas.camera.zoom * zoom);
        } else if scroll != egui::Vec2::ZERO {
            self.canvas.camera.pan(scroll.x, scroll.y);
        }
    }

    fn pointer(&mut self, ui: &Ui, response: &Response, page: &Page, scene: &Scene, toolbar: Rect) {
        if self.transform_interrupted(ui) {
            return;
        }
        if self.documents.is_some() || self.dialog.is_some() || response.context_menu_opened() {
            return;
        }
        let Some(pos) = ui.input(|i| i.pointer.interact_pos()) else {
            return;
        };
        let area = response.rect;
        let over = response.contains_pointer()
            && (!self.preferences.panels || !toolbar.contains(pos))
            && !self
                .expand_sidebar_button(area)
                .is_some_and(|rect| rect.contains(pos));
        let offset = pos - area.min;
        if self.inline.is_some() {
            if over && !egui::Popup::is_any_open(ui.ctx()) {
                self.navigate_canvas(ui, offset);
            }
            return;
        }
        let pan = ui.input(|i| i.key_down(Key::Space)) || self.canvas.tool == Tool::Pan;
        if matches!(self.canvas.gesture, Some(Gesture::Guide { .. })) {
            self.drag_guide(ui, page, scene, area, pos);
            return;
        }
        if over && !pan && self.magnify(ui, response, offset) {
            return;
        }
        if over {
            self.navigate_canvas(ui, offset);
            let cursor = if pan {
                CursorIcon::Grab
            } else if let Some((axis, _)) = self.guide_at(page, scene, area, pos) {
                guides::cursor(axis)
            } else if self.canvas.tool == Tool::Move {
                self.handle_cursor(scene, area, pos)
            } else {
                CursorIcon::Crosshair
            };
            ui.ctx().set_cursor_icon(cursor);
            let (middle, primary) = ui.input(|i| {
                (
                    i.pointer.button_pressed(PointerButton::Middle),
                    i.pointer.primary_pressed(),
                )
            });
            if middle || (pan && primary) {
                self.canvas.gesture = Some(Gesture::Pan { last: pos });
            }
        }
        if self.canvas.gesture.is_none()
            && !pan
            && self.path_pointer(ui, response, scene, page, over)
        {
            return;
        }
        if over && !pan {
            let (primary, keys) = ui.input(|i| (i.pointer.primary_pressed(), i.modifiers));
            if primary && self.canvas.gesture.is_none() && response.is_pointer_button_down_on() {
                self.press(scene, page, area, pos, keys);
            }
            if response.double_clicked()
                && self.canvas.tool == Tool::Move
                && self.canvas.transform_drag().is_none()
            {
                self.canvas.gesture = None;
                if let Some(child) = self.canvas.child_at(scene, self.canvas.world(area, pos)) {
                    self.canvas.select(&child.layer.id, false);
                } else if page.library.is_none()
                    && self.selected(scene).is_some_and(crate::canvas::selectable)
                {
                    self.edit_content(scene);
                }
            }
            if response.secondary_clicked()
                && let Some(item) =
                    self.canvas
                        .pick(scene, self.canvas.world(area, pos), keys.command)
                && !self.canvas.selection.contains(&item.layer.id)
            {
                self.canvas.select(&item.layer.id, false);
            }
        }
        if self.canvas.gesture.is_some() {
            self.drag_pointer(ui, page, scene, area, pos);
        }
    }

    fn drag_pointer(&mut self, ui: &Ui, page: &Page, scene: &Scene, area: Rect, pos: Pos2) {
        let camera = self.canvas.camera;
        let guides = if self.preferences.guides.visible
            && self.preferences.rulers
            && self.preferences.guides.snap
        {
            page.guides.as_slice()
        } else {
            &[]
        };
        let previous = self.canvas.transform_drag().map(|drag| drag.frame);
        let snapping = Snapping {
            pixels: self.preferences.pixels.snap,
            objects: self.preferences.dynamic,
            grids: self.preferences.guides.visible && self.preferences.guides.grids,
            guides,
            viewport: Bounds::new(
                camera.x,
                camera.y,
                area.width() / camera.zoom,
                area.height() / camera.zoom,
            ),
        };
        let keys = ui.input(|input| input.modifiers);
        if self.rail == Rail::Design && matches!(self.canvas.gesture, Some(Gesture::Move { .. })) {
            let inside = area.contains(pos)
                && self.ruler(area, pos).is_none()
                && (!self.preferences.panels
                    || !toolbar_rect(area, self.preferences.rulers).contains(pos));
            self.canvas.retarget(scene, page, area, pos, keys, inside);
            if self.canvas.drop_forbidden() {
                ui.ctx().set_cursor_icon(CursorIcon::NotAllowed);
            }
        }
        if let Err(error) = self.canvas.motion(scene, pos, snapping, keys) {
            self.canvas.cancel();
            self.error = Some(error);
            return;
        }
        if previous != self.canvas.transform_drag().map(|drag| drag.frame) {
            ui.ctx().request_repaint();
        }
        if ui.input(|i| {
            i.pointer.primary_released() || i.pointer.button_released(PointerButton::Middle)
        }) {
            self.release(scene, area);
        } else if !ui.input(|i| i.pointer.any_down()) {
            self.canvas.cancel();
        }
    }

    fn press(&mut self, scene: &Scene, page: &Page, area: Rect, pos: Pos2, keys: egui::Modifiers) {
        let point = self.canvas.world(area, pos);
        let base = self.view.state.revision;
        if let Some((axis, existing)) = self.guide_at(page, scene, area, pos) {
            self.canvas.gesture = Some(Gesture::Guide {
                base,
                guide: existing
                    .cloned()
                    .unwrap_or_else(|| etch_core::document::Guide {
                        id: new_id(),
                        axis,
                        position: match axis {
                            etch_core::document::Axis::X => point.0,
                            etch_core::document::Axis::Y => point.1,
                        },
                        board: None,
                        color: None,
                    }),
                start: pos,
            });
            self.preferences.guides.visible = true;
            return;
        }
        if self.canvas.tool == Tool::Comment {
            self.comment_at(page, scene, point);
            return;
        }
        if self.canvas.tool == Tool::Move {
            if self.begin_transform(scene, area, pos) || self.begin_spacing(scene, area, pos) {
                return;
            }
            if let Some(item) = self.canvas.pick(scene, point, keys.command) {
                if keys.alt && keys.shift && self.canvas.selection.contains(&item.layer.id) {
                    self.canvas.select(&item.layer.id, true);
                    return;
                }
                if self.actor.can_edit() && page.library.is_none() && self.pending.is_none() {
                    self.canvas
                        .start_move(scene, &item.layer.id, pos, keys.shift, base);
                } else {
                    self.canvas.select(&item.layer.id, keys.shift);
                    if self.rail != Rail::Prototype {
                        self.rail = Rail::Inspect;
                    }
                }
            } else {
                if !keys.shift {
                    self.canvas.selection.clear();
                }
                self.canvas.gesture = Some(Gesture::Area {
                    start: pos,
                    current: pos,
                });
            }
        } else if self.actor.can_edit() {
            let parent = board_at(scene, point, &page.id).to_owned();
            self.canvas.gesture = Some(Gesture::Draw {
                start: pos,
                rect: Rect::from_two_pos(pos, pos),
                base,
                parent,
            });
        }
    }

    fn release(&mut self, scene: &Scene, area: Rect) {
        match self.canvas.gesture.as_ref() {
            Some(Gesture::Spacing(_)) => self.finish_spacing(scene),
            Some(Gesture::Draw {
                rect, base, parent, ..
            }) => {
                self.create(scene, area, *rect, *base, parent.clone());
                self.canvas.cancel();
            }
            Some(Gesture::Area { start, current }) => {
                let rect = Rect::from_two_pos(*start, *current);
                let (x, y) = self.canvas.world(area, rect.min);
                let zoom = self.canvas.camera.zoom;
                let bounds = Bounds::new(x, y, rect.width() / zoom, rect.height() / zoom);
                self.canvas.select_area(scene, bounds);
                self.canvas.gesture = None;
            }
            _ => self.finish_move(scene, true),
        }
    }

    /// Отпускание указателя выбирает копию, Escape после отпускания Alt только подтверждает её положение.
    pub(super) fn finish_move(&mut self, scene: &Scene, select_copy: bool) {
        if self.canvas.drop_forbidden() {
            self.canvas.gesture = None;
            self.flash("Сюда нельзя перенести выделенные слои");
            return;
        }
        if let Some((base, ops)) = self.canvas.finish(scene, &self.view.state.document) {
            let (label, after) = self
                .canvas
                .relocation()
                .and_then(|drag| drag.duplicate_selection(scene))
                .map_or(
                    ("Изменить геометрию", After::Stay),
                    |(source, ids)| {
                        (
                            "Дублировать слои",
                            After::Duplicate {
                                source,
                                ids,
                                select: select_copy,
                            },
                        )
                    },
                );
            self.edit_at(base, label, ops, after);
        }
    }

    fn create(&mut self, scene: &Scene, area: Rect, rect: Rect, base: u64, parent: String) {
        let (x, y) = self.canvas.world(area, rect.min);
        let tool = self.canvas.tool;
        let point = rect.width() < 3.0 && rect.height() < 3.0;
        let (kind, name, fill, size) = match tool {
            Tool::Board => (
                Kind::Board { children: vec![] },
                "Доска",
                "#FFFFFF",
                vec2(360., 640.),
            ),
            Tool::Rectangle => (
                Kind::Rectangle,
                "Прямоугольник",
                "#B1B2B5",
                vec2(100., 100.),
            ),
            Tool::Ellipse => (Kind::Ellipse, "Эллипс", "#B1B2B5", vec2(100., 100.)),
            Tool::Text => (
                Kind::Text {
                    ranges: Vec::new(),
                    options: etch_core::text::TextOptions {
                        growth: if point {
                            etch_core::text::Growth::AutoWidth
                        } else {
                            etch_core::text::Growth::AutoHeight
                        },
                        ..etch_core::text::TextOptions::default()
                    },
                    text: "Текст".into(),
                    size: 18.,
                    weight: 400,
                    line_height: 1.25,
                    tracking: 0.,
                    family: String::new(),
                },
                "Текст",
                "#141416",
                vec2(180., 30.),
            ),
            _ => return,
        };
        let size = if point {
            size
        } else {
            rect.size() / self.canvas.camera.zoom
        };
        let (width, height) = (size.x.round().max(1.), size.y.round().max(1.));
        let mut bounds = Bounds::new(x.round(), y.round(), width, height);
        let transform =
            scene
                .get(&parent)
                .map_or_else(etch_core::transform::Transform::default, |item| {
                    let (cx, cy) = item.local(bounds.center());
                    bounds.x = cx - width / 2.;
                    bounds.y = cy - height / 2.;
                    item.transform.inverse()
                });
        let id = new_id();
        let pointer = if point {
            (x, y)
        } else {
            self.canvas.world(area, rect.center())
        };
        let slot = if let Some(board) = scene
            .get(&parent)
            .filter(|item| !item.layer.layout.is_free())
        {
            let Some(target) = crate::canvas::LayoutDrop::at(board, pointer, &[]) else {
                self.flash("В сетке нет доступной ячейки");
                return;
            };
            Some(target)
        } else {
            None
        };
        let mut layer = Layer::new(&id, name, kind, bounds, fill);
        layer.transform = transform;
        let item = layer.item;
        let mut operations = vec![Operation::Insert {
            parent,
            index: slot.as_ref().and_then(crate::canvas::LayoutDrop::index),
            layer: Arc::new(layer),
        }];
        if let Some(slot) = slot {
            slot.assign(&mut operations, &id, item, &self.view.state.document);
        }
        let after = if tool == Tool::Text {
            After::EditText(id)
        } else {
            After::Select(vec![id])
        };
        self.edit_at(base, "Новый слой", operations, after);
    }

    /// Предлагает раскладки, доступные для редактируемого выделения.
    fn layout_choices(&mut self, ui: &mut Ui, scene: &Scene, page: &Page) {
        let grid = crate::style::shortcut(
            ui,
            egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
            Key::A,
        );
        if ui.button("Flex    Shift+A").clicked() {
            self.toggle_layout(scene, page, false);
            ui.close();
        }
        if ui.button(format!("Grid    {grid}")).clicked() {
            self.toggle_layout(scene, page, true);
            ui.close();
        }
    }

    pub(crate) fn menu(&mut self, response: &Response, scene: &Scene, page: &Page) {
        response.context_menu(|ui| {
            let command = crate::style::keys(ui, egui::Modifiers::COMMAND);
            self.pick_menu(ui, response, scene);
            self.clipboard_menu(ui, scene, page);
            if self.actor.can_edit() && page.library.is_none() && !self.canvas.selection.is_empty()
            {
                if self.selected(scene).is_some_and(|item| !item.locked)
                    && ui
                        .button(format!(
                            "Переименовать    {}",
                            crate::style::shortcut(ui, egui::Modifiers::ALT, Key::N)
                        ))
                        .clicked()
                {
                    self.rename_selected(scene);
                    ui.close();
                }
                if self
                    .selected(scene)
                    .is_some_and(|item| item.layer.can_edit_nodes() && !item.locked)
                    && ui.button("Редактировать    Enter").clicked()
                {
                    self.edit_content(scene);
                    ui.close();
                }
                self.flatten_button(ui, scene, true);
                if ui
                    .button(format!("Сгруппировать     {command}+G"))
                    .clicked()
                {
                    self.group(scene, page);
                    ui.close();
                }
                self.combination_menu(ui, scene, page);
                self.multi_component_menu(ui, scene, page);
                if ui
                    .button(format!("Компонент или вариант    {command}+K"))
                    .clicked()
                {
                    self.component_action(scene, page, false);
                    ui.close();
                }
                if let Some(item) = self.selected(scene) {
                    self.component_commands(ui, item, scene, page);
                }
                self.layout_choices(ui, scene, page);
                if self
                    .selected(scene)
                    .is_some_and(|item| matches!(item.layer.kind, Kind::Group { .. }))
                    && ui.button("Разгруппировать   Shift+G").clicked()
                {
                    self.ungroup(scene, page);
                    ui.close();
                }
                if ui.button("На передний план").clicked() {
                    self.reorder(scene, page, true, true);
                    ui.close();
                }
                if ui.button("На задний план").clicked() {
                    self.reorder(scene, page, false, true);
                    ui.close();
                }
                if ui.button("Удалить                 Del").clicked() {
                    self.delete(scene);
                    ui.close();
                }
                ui.separator();
            }
            if ui
                .button(format!("Отменить              {command}+Z"))
                .clicked()
            {
                self.undo(false);
                ui.close();
            }
            if ui
                .button(format!("Повторить             {command}+Y"))
                .clicked()
            {
                self.undo(true);
                ui.close();
            }
            if ui.button("Показать всё       Shift+1").clicked() {
                self.zoom = Some(Zoom::All);
                ui.close();
            }
            if ui.button("Комментарии       C").clicked() {
                self.choose(Tool::Comment);
                ui.close();
            }
        });
    }
}
