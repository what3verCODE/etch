//! A component drag remains a preview until the pointer is released on a valid target.
use super::composite::corners;
use crate::{After, Editor, Library, View, canvas::Frame, inspect, style::ACCENT};
use eframe::egui::{self, Color32, CursorIcon, Key, Pos2, Rect, Shape, Stroke, Ui, vec2};
use etch_core::{
    document::{Bounds, Kind, Layer, Page, new_id},
    edit::Operation,
    scene::{Item, Scene},
};

pub struct ComponentDrag {
    pub moving: bool,
    base: u64,
    page: String,
    component: String,
    frame: Frame,
    absolute: bool,
}

impl ComponentDrag {
    pub fn can_open(press: Option<&Self>, ui: &Ui, view: &View, id: &str) -> bool {
        ui.input(|input| {
            // A click can also come from the keyboard or arrive in one frame.
            !input.key_pressed(Key::Escape)
                && (!input.pointer.primary_released()
                    || input.pointer.primary_pressed()
                    || press.is_some_and(|drag| {
                        !drag.moving && drag.base == view.state.revision && drag.component == id
                    }))
        })
    }

    pub fn new(view: &View, page: &Page, id: &str, main: &Layer) -> Self {
        Self {
            moving: false,
            base: view.state.revision,
            page: page.id.clone(),
            component: id.into(),
            frame: Frame {
                bounds: view.template_bounds(main),
                transform: main.transform,
            },
            absolute: main.item.absolute,
        }
    }

    fn destination<'a>(
        &self,
        scene: &'a Scene,
        point: (f32, f32),
    ) -> Result<Option<&'a Item>, &'static str> {
        // A locked frame is a real target. Looking through it to a lower board
        // or to the page would silently place the new component somewhere else.
        let board = scene
            .intersecting(Bounds::new(point.0, point.1, 0., 0.))
            .filter(|item| {
                matches!(item.layer.kind, Kind::Board { .. }) && item.contains(scene, point)
            })
            .max_by_key(|item| scene.index_of(&item.layer.id));
        let Some(board) = board else { return Ok(None) };
        if board.locked {
            return Err("Доска заблокирована");
        }
        for item in std::iter::successors(Some(board), |item| item.parent.map(|n| &scene.items[n]))
        {
            if !item.layer.component.is_none() {
                return Err("Внутрь компонента вставить нельзя");
            }
            if !item.layer.combination.is_plain() {
                return Err("Доска внутри маски или объединения");
            }
        }
        if !self.absolute && !board.layer.layout.is_free() {
            return Err("Выбери доску без автораскладки");
        }
        Ok(Some(board))
    }

    fn draw(&self, ui: &Ui, editor: &Editor, pos: Pos2, parent: Option<&Item>) {
        let painter = ui.painter();
        if let Some(item) = parent {
            let frame = editor.canvas.screen(ui.max_rect(), item.bounds);
            painter.add(Shape::closed_line(
                corners(frame, item.transform).to_vec(),
                Stroke::new(2., ACCENT),
            ));
        }
        let transform = parent.map_or(self.frame.transform, |p| {
            p.transform.compose(self.frame.transform)
        });
        let zoom = editor.canvas.camera.zoom;
        let size = vec2(self.frame.bounds.width, self.frame.bounds.height) * zoom;
        let rect = Rect::from_center_size(pos, size);
        let mut outline = corners(rect, transform);
        if transform.flip_x != transform.flip_y {
            outline.reverse();
        }
        painter.add(Shape::convex_polygon(
            outline.to_vec(),
            ACCENT.gamma_multiply(0.14),
            Stroke::new(1.5, ACCENT),
        ));
        let anchor = Rect::from_points(&outline).center_bottom() + vec2(0., 18.);
        let label = format!(
            "{} × {}",
            crate::panels::decimal(self.frame.bounds.width),
            crate::panels::decimal(self.frame.bounds.height)
        );
        inspect::badge(painter, anchor, label, ACCENT);
    }
}

fn forbidden(ui: &Ui, pos: Pos2, reason: &str) {
    ui.ctx().set_cursor_icon(CursorIcon::NotAllowed);
    inspect::badge(
        ui.painter(),
        pos + vec2(0., 27.),
        reason.into(),
        Color32::from_rgb(161, 46, 61),
    );
}

fn drag_position(input: &egui::InputState) -> Option<(Pos2, bool)> {
    if !input.focused || input.key_pressed(Key::Escape) {
        return None;
    }
    // A later move in the same frame must not change the drop target.
    for event in &input.events {
        match event {
            egui::Event::PointerGone => return None,
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                ..
            } => return Some((*pos, true)),
            _ => {}
        }
    }
    input.pointer.interact_pos().map(|pos| (pos, false))
}

impl Editor {
    pub(crate) fn place_component(
        &mut self,
        base: u64,
        component: &str,
        parent: &str,
        (x, y): (f32, f32),
    ) {
        let id = new_id();
        let op = Operation::Instantiate {
            id: id.clone(),
            component: component.into(),
            parent: parent.into(),
            index: None,
            x,
            y,
        };
        self.edit_at(
            base,
            "Вставить экземпляр",
            vec![op],
            After::Select(vec![id]),
        );
    }

    pub(super) fn drop_component(&mut self, ui: &Ui, page: &Page, scene: &Scene, toolbar: Rect) {
        let Some(drag) = self.assets.drag.take() else {
            return;
        };
        let Some((pos, released)) = ui.input(drag_position) else {
            return;
        };
        if self.library != Library::Assets
            || !self.preferences.panels
            || self.pending.is_some()
            || self.dialog.is_some()
            || self.documents.is_some()
            || !self.actor.can_edit()
            || page.library.is_some()
            || drag.page != page.id
            || self.inline.is_some()
            || self.canvas.path.is_some()
        {
            return;
        }
        if drag.base != self.view.state.revision {
            self.flash("Макет изменился, повтори вставку");
            return;
        }
        let area = ui.max_rect();
        if area.contains(pos) {
            let point = self.canvas.world(area, pos);
            let target = if toolbar.contains(pos) || self.ruler(area, pos).is_some() {
                Err("Перетащи на холст")
            } else {
                drag.destination(scene, point)
            };
            match target {
                Ok(parent) => {
                    ui.ctx().set_cursor_icon(CursorIcon::Copy);
                    if released {
                        let (x, y) = parent.map_or(point, |p| p.local(point));
                        let origin = (
                            x - drag.frame.bounds.width / 2.,
                            y - drag.frame.bounds.height / 2.,
                        );
                        let parent = parent.map_or(&page.id, |p| &p.layer.id);
                        self.place_component(drag.base, &drag.component, parent, origin);
                        return;
                    }
                    drag.draw(ui, self, pos, parent);
                }
                Err(reason) => {
                    forbidden(ui, pos, reason);
                    if released {
                        self.flash(reason);
                    }
                }
            }
        } else if drag.moving {
            forbidden(ui, pos, "Перетащи на холст");
        }
        if !released && ui.input(|input| input.pointer.primary_down()) {
            self.assets.drag = Some(drag);
        }
    }
}
