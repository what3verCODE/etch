use super::{
    Target,
    clusters::{OFFSET, Pin},
    pin_button,
};
use crate::{After, Editor, Rail, Tool};
use eframe::egui::{self, Align2, FontId, Key, PointerButton, Rect, Stroke, Ui, Vec2, vec2};
use etch_core::{
    document::{Bounds, Page},
    protocol::{Action, Anchor, Thread},
    scene::Scene,
};

pub(super) struct Relocation {
    thread: String,
    base: u64,
    expected: Anchor,
}

impl Relocation {
    fn new(thread: &Thread, base: u64) -> Self {
        Self {
            thread: thread.id.clone(),
            expected: thread.anchor.clone(),
            base,
        }
    }
}

pub(super) struct Drag {
    move_pin: Relocation,
    page: String,
    offset: Vec2,
}

fn anchor(page: &Page, scene: &Scene, point: (f32, f32)) -> Anchor {
    scene.hit(point).map_or_else(
        || Anchor::Point {
            page: page.id.clone(),
            x: point.0,
            y: point.1,
        },
        |item| {
            let (dx, dy) = item.local(point);
            Anchor::Layer {
                id: item.layer.id.clone(),
                dx,
                dy,
            }
        },
    )
}

impl Editor {
    pub(crate) fn comment_at(&mut self, page: &Page, scene: &Scene, point: (f32, f32)) {
        if self.discussion.spread.take().is_some() || !self.actor.can_comment() {
            return;
        }
        let target = anchor(page, scene, point);
        self.rail = Rail::Comments;
        self.preferences.panels = true;
        if let Some(relocation) = self.discussion.placement.take() {
            self.place_marker(page, relocation, target);
        } else {
            self.discussion.show(&page.id, Target::New(target), true);
        }
    }

    fn place_marker(&mut self, page: &Page, relocation: Relocation, anchor: Anchor) {
        if self.pending.is_some() || !self.actor.can_comment() {
            return;
        }
        let state = &self.view.state;
        if state.revision != relocation.base
            || !state.threads.iter().any(|thread| {
                thread.id == relocation.thread && thread.anchor == relocation.expected
            })
        {
            self.flash("Макет или метка изменились. Выбери место заново.");
            return;
        }
        self.discussion
            .show(&page.id, Target::Existing(relocation.thread.clone()), false);
        if anchor != relocation.expected {
            self.submit(
                Action::MoveThread {
                    thread: relocation.thread,
                    base: relocation.base,
                    expected: relocation.expected,
                    anchor,
                },
                After::Stay,
            );
        }
    }

    pub(super) fn placement_prompt(&mut self, ui: &mut Ui) -> bool {
        if self.discussion.placement.is_none() {
            return false;
        }
        ui.label("Выбери новое место для метки. Можно перейти на другую страницу.");
        if ui.button("Отмена").clicked() {
            self.discussion.placement = None;
        }
        true
    }

    pub(super) fn relocate_button(&mut self, ui: &mut Ui, thread: &Thread) {
        if self.actor.can_comment()
            && ui
                .add_enabled(
                    self.pending.is_none(),
                    egui::Button::new("Переместить метку"),
                )
                .clicked()
        {
            self.choose(Tool::Comment);
            self.discussion.spread = None;
            self.discussion.placement = Some(Relocation::new(thread, self.view.state.revision));
        }
    }

    pub(crate) fn draw_threads(&mut self, ui: &Ui, area: Rect, page: &Page, scene: &Scene) {
        let visible = self.rail == Rail::Comments && self.preferences.panels;
        if !visible || !self.actor.can_comment() || ui.input(|i| i.key_pressed(Key::Escape)) {
            self.discussion.cancel_placement();
        }
        if !visible {
            self.discussion.spread = None;
            return;
        }
        let view = std::sync::Arc::clone(&self.view);
        self.discussion
            .list
            .refresh(&view, self.page, self.actor, self.member.as_ref());
        for pin in self.pins(ui, page, scene) {
            self.pin(ui, page, scene, &view.state.threads[pin.index], pin);
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.discussion.drag = None;
        }
        if let Some(Target::New(anchor)) = self.discussion.pages.get(&page.id).map(|d| &d.target) {
            let point = match anchor {
                Anchor::Point { x, y, .. } => Some((*x, *y)),
                Anchor::Layer { id, dx, dy } => scene.get(id).map(|item| item.world((*dx, *dy))),
            };
            if let Some((x, y)) = point {
                let pos = self.canvas.screen(area, Bounds::new(x, y, 0., 0.)).min;
                ui.painter().circle(
                    pos,
                    10.,
                    self.colors.accent,
                    Stroke::new(2., self.colors.well),
                );
            }
        }
    }

    fn pin(&mut self, ui: &Ui, page: &Page, scene: &Scene, thread: &Thread, pin: Pin) {
        let area = ui.max_rect();
        let index = pin.index;
        let rect = Rect::from_center_size(pin.center, vec2(30., 30.));
        if !area.intersects(rect) {
            return;
        }
        let movable = self.pending.is_none() && self.actor.can_comment();
        let mut center = rect.center();
        let mut highlight = self
            .discussion
            .pages
            .get(&page.id)
            .is_some_and(|d| matches!(&d.target,Target::Existing(id) if *id==thread.id));
        if self.discussion.placement.is_none() {
            let label;
            let name = if pin.expanded {
                label = format!("Открыть обсуждение №{}", index + 1);
                &label
            } else {
                "Открыть обсуждение"
            };
            let response = pin_button(ui, rect, ("thread", &thread.id), name);
            highlight |= response.hovered();
            if response.clicked() {
                self.discussion
                    .show(&page.id, Target::Existing(thread.id.clone()), false);
            }
            if movable
                && response.is_pointer_button_down_on()
                && let Some(start) = ui.input(|i| {
                    i.pointer
                        .press_origin()
                        .filter(|_| i.pointer.primary_pressed())
                })
            {
                self.discussion.drag = Some(Drag {
                    move_pin: Relocation::new(thread, self.view.state.revision),
                    page: page.id.clone(),
                    offset: pin.center - OFFSET - start,
                });
            }
            if let Some(drag) = &self.discussion.drag
                && drag.move_pin.thread == thread.id
                && drag.page == page.id
                && let Some(cursor) = response.interact_pointer_pos()
            {
                let tip = cursor + drag.offset;
                if response.dragged_by(PointerButton::Primary) {
                    center = tip + OFFSET;
                    highlight = true;
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                if response.drag_stopped_by(PointerButton::Primary)
                    && area.contains(cursor)
                    && area.contains(tip)
                    && let Some(drag) = self.discussion.drag.take()
                {
                    let target = anchor(page, scene, self.canvas.world(area, tip));
                    self.place_marker(page, drag.move_pin, target);
                }
            }
        }
        let fill = if highlight {
            self.colors.accent
        } else {
            self.colors.text
        };
        ui.painter()
            .circle(center, 14., fill, Stroke::new(1.5, self.colors.well));
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            (index + 1).to_string(),
            FontId::proportional(13.),
            self.colors.well,
        );
    }
}
