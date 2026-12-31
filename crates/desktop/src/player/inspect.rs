use super::{Phase, Player, Surface};
use crate::{
    Canvas, Editor,
    files::Dialog,
    inspect, section,
    style::{ACCENT, slot},
};
use eframe::egui::{self, Key, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui};
use etch_core::{
    document::Page,
    scene::{Camera, Item, Scene},
};

pub(super) struct Inspection {
    paused: f64,
    selection: String,
    scroll: f32,
}

pub(super) enum Result {
    Message(&'static str),
    Svg(usize, String),
}

impl Player {
    pub(super) fn inspected_screen(&self) -> &str {
        self.overlays
            .last()
            .map_or(&self.screen, |overlay| &overlay.target)
    }

    pub(super) fn pause(&mut self, now: f64, selection: Option<String>) {
        self.pressed = etch_core::document::Click::None;
        self.inspection = Some(Inspection {
            paused: now,
            selection: selection.unwrap_or_else(|| self.inspected_screen().to_owned()),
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

    pub(super) fn mode_button(&mut self, ui: &mut Ui, now: f64) {
        let area = ui.max_rect();
        let bounds = slot(area, area.width() - 444., 10., 114., 32.);
        let inspect = self.inspection.is_some();
        let (title, hint) = if inspect {
            ("Прототип", "G V")
        } else {
            ("Осмотр", "G I")
        };
        let pressed = ui.input(|input| {
            if !input.modifiers.is_none() {
                return false;
            }
            if input.key_pressed(Key::G) {
                self.prefix = Some(now);
            }
            if input.key_pressed(Key::I) || input.key_pressed(Key::V) {
                return self.prefix.take().is_some_and(|time| now - time < 1.2)
                    && input.key_pressed(if inspect { Key::V } else { Key::I });
            }
            false
        });
        if ui
            .put(bounds, egui::Button::new(title))
            .on_hover_text(hint)
            .clicked()
            || pressed
        {
            if inspect {
                self.resume(now);
            } else {
                self.pause(now, None);
            }
        }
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

    fn pick(&mut self, editor: &Editor, ui: &Ui, viewport: Rect, state: &mut Inspection) {
        let response = ui.interact(viewport, ui.scope_id().with("measure"), Sense::click());
        if response.hovered() {
            state.scroll -= ui.input(|input| input.smooth_scroll_delta.y);
        }
        state.scroll = self.layout(viewport, state.scroll);
        let events = self.show(editor, ui, viewport, None, 0.);
        let canvas = self.canvas();
        let hovered = response
            .hover_pos()
            .and(events.hit)
            .map(|index| &self.scene.items[index]);
        if response.clicked()
            && let Some(item) = hovered
        {
            state.selection.clone_from(&item.layer.id);
        }
        let board = &self.scene.items[self.index];
        let selected = self
            .scene
            .get(&state.selection)
            .filter(|item| item.visible_bounds.is_some() && self.includes(item))
            .unwrap_or(board);
        state.selection.clone_from(&selected.layer.id);
        let painter = ui.painter().with_clip_rect(viewport);
        let extent = canvas.screen(self.area_for(selected), selected.extent());
        painter.rect_stroke(extent, 0, Stroke::new(1.5, ACCENT), StrokeKind::Outside);
        inspect::size_badge(&painter, extent, self.zoom);
        if response.hovered() && ui.input(|i| i.modifiers.alt) {
            if let Some(target) = hovered
                .filter(|item| item.layer.id != selected.layer.id)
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
            player.pause(now, self.canvas.selection.first().cloned());
        } else {
            self.rail = crate::Rail::Inspect;
            self.preferences.panels = true;
        }
    }

    pub(super) fn handoff(
        &self,
        ui: &mut Ui,
        area: Rect,
        surface: &mut Surface<'_>,
        state: &mut Inspection,
    ) -> Option<Result> {
        let width = (area.width() * 0.26).clamp(244., 318.);
        let (viewport, panel) = area.split_left_right_at_x(area.right() - width);
        surface.pick(self, ui, viewport, state);
        ui.painter().rect_filled(panel, 0, self.colors.panel);
        let item = surface.scene.get(&state.selection)?;
        let mut right = section(ui, panel.shrink(12.), "inspect");
        ScrollArea::vertical()
            .id_salt(&item.layer.id)
            .show(&mut right, |ui| {
                ui.set_min_width(ui.available_width());
                if matches!(self.dialog, Some(Dialog::Waiting { .. })) {
                    ui.spinner();
                } else if ui.button("Скопировать SVG").clicked() {
                    return Some(Result::Svg(surface.page, state.selection.clone()));
                }
                self.properties(ui, surface.scene, item)
                    .map(Result::Message)
            })
            .inner
    }
}
