mod tree;

use super::{Phase, Player, Surface};
use crate::{
    Canvas, Editor,
    files::Dialog,
    inspect, section,
    style::{ACCENT, slot},
};
use eframe::egui::{self, Key, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui};
use etch_core::{
    document::{Bounds, Page},
    protocol::Anchor,
    scene::{Camera, Item, Scene},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Inspect,
    Comments,
}

pub(super) struct Inspection {
    pub(super) mode: Mode,
    paused: f64,
    selection: Vec<String>,
    tree: tree::Tree,
    pub(super) horizontal: f32,
    scroll: f32,
}

pub(super) enum Result {
    Message(&'static str),
    Svg(usize, Vec<String>),
}

impl Player {
    pub(super) fn inspected_screen(&self) -> &str {
        self.overlays
            .last()
            .map_or(&self.screen, |overlay| &overlay.target)
    }

    pub(super) fn mode(&self) -> Option<Mode> {
        self.inspection.as_ref().map(|state| state.mode)
    }

    pub(super) fn pause(&mut self, now: f64, mode: Mode, selection: Option<String>) {
        self.pressed.clear();
        self.inspection = Some(Inspection {
            mode,
            paused: now,
            selection: vec![selection.unwrap_or_else(|| self.inspected_screen().to_owned())],
            tree: tree::Tree::default(),
            horizontal: self
                .overlays
                .last()
                .map_or(self.horizontal, |overlay| overlay.horizontal),
            scroll: self
                .overlays
                .last()
                .map_or(self.scroll, |overlay| overlay.scroll),
        });
    }

    pub(super) fn resume(&mut self, now: f64) {
        let Some(state) = self.inspection.take() else {
            return;
        };
        self.resume_timers(now - state.paused);
    }

    pub(super) fn resume_timers(&mut self, duration: f64) {
        if let Some(start) = &mut self.start {
            *start += duration;
        }
        for overlay in &mut self.overlays {
            overlay.opened += duration;
            if let Phase::Closing { start, .. } = &mut overlay.phase {
                *start += duration;
            }
        }
    }

    pub(super) fn mode_button(
        &mut self,
        ui: &mut Ui,
        now: f64,
        menu_open: bool,
        colors: crate::style::Palette,
    ) -> Option<crate::Tool> {
        let area = ui.max_rect();
        let bounds = slot(area, area.width() - 444., 10., 114., 32.);
        let inspect = self.mode() == Some(Mode::Inspect);
        let (title, hint) = if inspect {
            ("Прототип", "G V")
        } else {
            ("Осмотр", "G I")
        };
        let command = ui.input(|input| {
            if menu_open || !input.focused || !input.modifiers.is_none() {
                return None;
            }
            if input.key_pressed(Key::G) {
                self.prefix = Some(now);
            }
            let key = [Key::I, Key::V, Key::C, Key::W]
                .into_iter()
                .find(|key| input.key_pressed(*key))?;
            self.prefix
                .take()
                .filter(|time| now - time < 1.2)
                .map(|_| key)
        });
        let comments = self.mode() == Some(Mode::Comments);
        if command == Some(Key::W) {
            return Some(if comments {
                crate::Tool::Comment
            } else {
                crate::Tool::Move
            });
        }
        let toggle = ui
            .put(bounds, egui::Button::new(title))
            .on_hover_text(hint)
            .clicked();
        let note = crate::style::Icon::Comment
            .button(
                ui,
                slot(area, area.width() - 482., 10., 32., 32.),
                "Обсуждения   G C",
                comments,
                colors,
            )
            .clicked();
        let next = match command {
            Some(Key::V) => None,
            Some(Key::I) => Some(Mode::Inspect),
            Some(Key::C) => Some(Mode::Comments),
            _ if toggle => (!inspect).then_some(Mode::Inspect),
            _ if note => (!comments).then_some(Mode::Comments),
            _ => self.mode(),
        };
        if let Some(mode) = next {
            if let Some(state) = &mut self.inspection {
                state.mode = mode;
            } else {
                self.pause(now, mode, None);
            }
        } else {
            self.resume(now);
        }
        None
    }
}

pub(super) fn split(area: Rect, mode: Mode) -> (Rect, Rect, Rect) {
    let width = (area.width() * 0.26).clamp(244., 318.);
    let (main, right) = area.split_left_right_at_x(area.right() - width);
    let left = if mode == Mode::Inspect { width } else { 0. };
    let (tree, canvas) = main.split_left_right_at_x(main.left() + left);
    (canvas, tree, right)
}

impl Inspection {
    fn select(&mut self, item: &Item, board: &Item, shift: bool) {
        if shift && let Some(index) = self.selection.iter().position(|id| id == &item.layer.id) {
            self.selection.remove(index);
            return;
        }
        if !shift || self.selection.as_slice() == [board.layer.id.as_str()] {
            self.selection.clear();
        }
        self.selection.push(item.layer.id.clone());
    }
}

impl Surface<'_> {
    pub(super) fn canvas(&self) -> Canvas {
        let board = &self.scene.items[self.index];
        Canvas {
            camera: Camera {
                x: board.bounds.x,
                y: board.bounds.y,
                zoom: self.zoom,
            },
            ..Canvas::default()
        }
    }

    fn includes(&self, item: &Item) -> bool {
        let board = &self.scene.items[self.index];
        std::ptr::eq(item, board) || crate::viewport::inside(self.scene, item, board)
    }

    fn anchor(&self, hit: Option<usize>, pos: egui::Pos2) -> Anchor {
        let item = &self.scene.items[hit.unwrap_or(self.index)];
        let (dx, dy) = item.local(self.canvas().world(self.area_for(item), pos));
        Anchor::Layer {
            id: item.layer.id.clone(),
            dx,
            dy,
        }
    }

    fn project(&self, page: &Page, anchor: &Anchor) -> Option<egui::Pos2> {
        let (area, (x, y)) = match anchor {
            Anchor::Point { page: id, x, y } if *id == page.id => (self.rect, (*x, *y)),
            Anchor::Point { .. } => return None,
            Anchor::Layer { id, dx, dy } => {
                let item = self.scene.get(id)?;
                if !self.includes(item) || item.visible_bounds.is_none() {
                    return None;
                }
                (self.area_for(item), item.world((*dx, *dy)))
            }
        };
        let pos = self.canvas().screen(area, Bounds::new(x, y, 0., 0.)).min;
        area.contains(pos).then_some(pos)
    }

    fn review(
        &mut self,
        editor: &Editor,
        ui: &Ui,
        viewport: Rect,
        state: &mut Inspection,
    ) -> (egui::Response, Option<usize>) {
        let response = ui.interact(viewport, ui.scope_id().with("measure"), Sense::click());
        if response.hovered() {
            let wheel = ui.input(|input| input.smooth_scroll_delta);
            state.scroll -= wheel.y;
            let limit = ((self.rect.width().mul_add(self.zoom, -viewport.width())) / 2.).max(0.);
            state.horizontal = (state.horizontal + wheel.x).clamp(-limit, limit);
        }
        state.scroll = self.layout(viewport, state.scroll, state.horizontal);
        let events = self.show(editor, ui, viewport, None, 0.);
        (response, events.hit)
    }

    fn pick(&mut self, editor: &Editor, ui: &Ui, viewport: Rect, state: &mut Inspection) {
        let (response, hit) = self.review(editor, ui, viewport, state);
        let canvas = self.canvas();
        let hovered = response
            .hover_pos()
            .and(hit)
            .map(|index| &self.scene.items[index]);
        let board = &self.scene.items[self.index];
        if ui.input(|i| i.focused && i.modifiers.command && i.key_pressed(Key::A))
            && !egui::Popup::is_any_open(ui.ctx())
        {
            state.selection = self
                .layers()
                .map(|(index, _, _)| &self.scene.items[index])
                .filter(|item| {
                    std::ptr::eq(*item, board)
                        || crate::canvas::enclosing_board(self.scene, item)
                            == Some(board.layer.id.as_str())
                })
                .map(|item| item.layer.id.clone())
                .collect();
        } else if response.clicked()
            && let Some(item) = hovered
        {
            state.select(item, board, ui.input(|i| i.modifiers.shift));
            state.tree.reveal = true;
        }
        state.selection.retain(|id| {
            self.scene
                .get(id)
                .is_some_and(|item| item.visible_bounds.is_some() && self.includes(item))
        });
        if state.selection.is_empty() {
            state.selection.push(board.layer.id.clone());
        }
        let painter = ui.painter().with_clip_rect(viewport);
        let mut selected_items = state.selection.iter().filter_map(|id| self.scene.get(id));
        let Some(selected) = selected_items.next() else {
            return;
        };
        let mut extent = canvas.screen(self.area_for(selected), selected.extent());
        if state.selection.len() > 1 {
            painter.rect_stroke(extent, 0, Stroke::new(1., ACCENT), StrokeKind::Inside);
        }
        for item in selected_items {
            let rect = canvas.screen(self.area_for(item), item.extent());
            painter.rect_stroke(rect, 0, Stroke::new(1., ACCENT), StrokeKind::Inside);
            extent = extent.union(rect);
        }
        painter.rect_stroke(extent, 0, Stroke::new(1.5, ACCENT), StrokeKind::Outside);
        inspect::size_badge(&painter, extent, self.zoom);
        if response.hovered() && ui.input(|i| i.modifiers.alt) {
            if let Some(target) = hovered
                .filter(|item| !state.selection.contains(&item.layer.id))
                .or_else(|| selected.parent.map(|i| &self.scene.items[i]))
            {
                let target = canvas.screen(self.area_for(target), target.extent());
                inspect::measured_rects(&painter, extent, target, self.zoom);
            }
        } else if let Some(item) = hovered {
            let bounds = canvas.screen(self.area_for(item), item.extent());
            painter.rect_stroke(bounds, 0, Stroke::new(1., ACCENT), StrokeKind::Inside);
        }
    }
}

impl Editor {
    pub(crate) fn inspect_player(&mut self, page: &Page, scene: &Scene, now: f64) {
        self.play(page, scene);
        if let Some(player) = &mut self.player {
            player.pause(now, Mode::Inspect, self.canvas.selection.first().cloned());
        } else {
            self.rail = crate::Rail::Inspect;
            self.preferences.panels = true;
        }
    }

    pub(super) fn handoff(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        surface: &mut Surface<'_>,
        state: &mut Inspection,
    ) -> Option<Result> {
        let (viewport, tree, panel) = split(area, state.mode);
        if state.mode == Mode::Comments {
            let (response, hit) = surface.review(self, ui, viewport, state);
            let page = std::sync::Arc::clone(&self.view);
            let page = &page.state.document.pages[surface.page];
            let new = response
                .interact_pointer_pos()
                .filter(|pos| response.clicked() && surface.rect.contains(*pos))
                .map(|pos| surface.anchor(hit, pos));
            self.board_discussions(
                ui,
                viewport,
                panel,
                page,
                |anchor| surface.project(page, anchor),
                new,
            );
            return None;
        }
        if let Some(item) = state.tree.show(
            ui,
            tree,
            &self.view.scenes[surface.page],
            surface.index,
            &state.selection,
            self.colors,
        ) {
            state.select(
                &surface.scene.items[item],
                &surface.scene.items[surface.index],
                ui.input(|input| input.modifiers.shift),
            );
        }
        surface.pick(self, ui, viewport, state);
        ui.painter().rect_filled(panel, 0, self.colors.panel);
        let item = surface.scene.get(state.selection.first()?)?;
        let mut right = section(ui, panel.shrink(12.), "inspect");
        if matches!(self.dialog, Some(Dialog::Waiting { .. })) {
            right.spinner();
        } else if right.button("Скопировать SVG").clicked() {
            return Some(Result::Svg(surface.page, state.selection.clone()));
        }
        if state.selection.len() > 1 {
            right.strong(format!("Выбрано слоёв · {}", state.selection.len()));
            let height = right.text_style_height(&egui::TextStyle::Body);
            ScrollArea::vertical().id_salt("selected").show_rows(
                &mut right,
                height,
                state.selection.len(),
                |ui, rows| {
                    for id in &state.selection[rows] {
                        if let Some(layer) = surface.scene.get(id) {
                            ui.add(egui::Label::new(&layer.layer.name).truncate());
                        }
                    }
                },
            );
            return None;
        }
        ScrollArea::vertical()
            .id_salt(&item.layer.id)
            .show(&mut right, |ui| {
                ui.set_min_width(ui.available_width());
                self.properties(ui, surface.scene, item)
                    .map(Result::Message)
            })
            .inner
    }
}
