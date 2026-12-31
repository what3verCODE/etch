use crate::{
    After, Editor, Tool,
    canvas::{Gesture, Hint},
    style::color,
};
use eframe::egui::{Color32, CursorIcon, FontId, Pos2, Rect, Stroke, Ui, pos2, vec2};
use etch_core::{
    document::{Axis, Guide, Kind, Page},
    edit::Operation,
    scene::Scene,
};

pub(super) const fn cursor(axis: Axis) -> CursorIcon {
    match axis {
        Axis::X => CursorIcon::ResizeHorizontal,
        Axis::Y => CursorIcon::ResizeVertical,
    }
}

fn board(scene: &Scene, point: (f32, f32)) -> Option<&str> {
    let mut item = scene.hit(point)?;
    while !matches!(item.layer.kind, Kind::Board { .. }) {
        item = &scene.items[item.parent?];
    }
    Some(&item.layer.id)
}

impl Editor {
    pub(super) fn draw_snapping(&self, ui: &Ui, area: Rect) {
        let Some(Gesture::Move { feedback, .. }) = &self.canvas.gesture else {
            return;
        };
        let camera = self.canvas.camera;
        let ink = Stroke::new(1., Color32::from_rgb(241, 53, 134));
        let screen = |p: Pos2| area.min + (p - pos2(camera.x, camera.y)) * camera.zoom;
        for hint in feedback.iter().flatten() {
            match hint {
                Hint::Alignment(line) => {
                    let points = line.map(screen);
                    ui.painter().line_segment(points, ink);
                    for p in points {
                        for dir in [vec2(3., 3.), vec2(3., -3.)] {
                            ui.painter().line_segment([p - dir, p + dir], ink);
                        }
                    }
                }
                Hint::Spacing(gaps) => {
                    for line in gaps {
                        crate::inspect::distance_segment(
                            ui.painter(),
                            line.map(screen),
                            camera.zoom,
                        );
                    }
                }
            }
        }
    }

    pub(crate) fn ruler(&self, area: Rect, pos: Pos2) -> Option<Axis> {
        if self.preferences.panels && self.preferences.rulers {
            if pos.x < area.left() + 23. {
                return Some(Axis::X);
            }
            if pos.y < area.top() + 23. {
                return Some(Axis::Y);
            }
        }
        None
    }

    fn guide_segment(&self, guide: &Guide, scene: &Scene, area: Rect) -> Option<[Pos2; 2]> {
        let frame = if let Some(id) = &guide.board {
            let item = scene.get(id)?;
            item.visible_bounds?;
            self.canvas.screen(area, self.canvas.preview(scene, item))
        } else {
            area
        };
        let camera = self.canvas.camera;
        let pos = guide.position * camera.zoom;
        let local = guide.board.is_some();
        let line = match guide.axis {
            Axis::X => {
                let x = frame.left() + pos - if local { 0. } else { camera.x * camera.zoom };
                [pos2(x, frame.top()), pos2(x, frame.bottom())]
            }
            Axis::Y => {
                let y = frame.top() + pos - if local { 0. } else { camera.y * camera.zoom };
                [pos2(frame.left(), y), pos2(frame.right(), y)]
            }
        };
        area.intersects(Rect::from_two_pos(line[0], line[1]))
            .then_some(line)
    }

    pub(super) fn guide_at<'a>(
        &self,
        page: &'a Page,
        scene: &Scene,
        area: Rect,
        pos: Pos2,
    ) -> Option<(Axis, Option<&'a Guide>)> {
        if !self.actor.can_edit() || self.canvas.tool != Tool::Move || self.canvas.gesture.is_some()
        {
            return None;
        }
        if let Some(axis) = self.ruler(area, pos) {
            return Some((axis, None));
        }
        if !self.preferences.guides.visible
            || !self.preferences.rulers
            || page.guides.is_empty()
            || self.handle_at(scene, area, pos).is_some()
        {
            return None;
        }
        page.guides.iter().rev().find_map(|guide| {
            let [start, end] = self.guide_segment(guide, scene, area)?;
            Rect::from_two_pos(start, end)
                .expand(3.)
                .contains(pos)
                .then_some((guide.axis, Some(guide)))
        })
    }

    pub(super) fn drag_guide(
        &mut self,
        ui: &Ui,
        page: &Page,
        scene: &Scene,
        area: Rect,
        pos: Pos2,
    ) {
        let remove = !area.contains(pos) || self.ruler(area, pos).is_some();
        let point = self.canvas.world(area, pos);
        let Some(Gesture::Guide { base, guide, start }) = &mut self.canvas.gesture else {
            return;
        };
        ui.ctx().set_cursor_icon(if remove {
            CursorIcon::NotAllowed
        } else {
            cursor(guide.axis)
        });
        let id = board(scene, point);
        let frame = id
            .and_then(|id| scene.get(id))
            .map_or_else(Default::default, |item| item.bounds);
        guide.board = id.map(str::to_owned);
        guide.position = match guide.axis {
            Axis::X => point.0 - frame.x,
            Axis::Y => point.1 - frame.y,
        };
        if self.preferences.pixels.snap && !ui.input(|i| i.modifiers.alt) {
            guide.position = guide.position.round();
        }
        if ui.input(|i| i.pointer.primary_released()) && start.distance(pos) > 1. {
            let mut guides = page.guides.clone();
            if let Some(index) = guides.iter().position(|g| g.id == guide.id) {
                if remove {
                    guides.remove(index);
                } else {
                    guides[index] = guide.clone();
                }
            } else if !remove {
                guides.push(guide.clone());
            }
            let revision = *base;
            self.canvas.gesture = None;
            if guides != page.guides {
                self.edit_at(
                    revision,
                    "Направляющая",
                    vec![Operation::SetGuides {
                        page: page.id.clone(),
                        guides,
                    }],
                    After::Stay,
                );
            }
        } else if !ui.input(|i| i.pointer.primary_down()) {
            self.canvas.gesture = None;
        }
    }

    pub(super) fn draw_guides(&self, ui: &Ui, area: Rect, page: &Page, scene: &Scene) {
        if !self.preferences.guides.visible || !self.preferences.rulers {
            return;
        }
        let active = match &self.canvas.gesture {
            Some(Gesture::Guide { guide, .. }) => Some(guide),
            _ => None,
        };
        for guide in page
            .guides
            .iter()
            .filter(|g| active.is_none_or(|a| g.id != a.id))
            .chain(active)
        {
            let Some(line) = self.guide_segment(guide, scene, area) else {
                continue;
            };
            let ink = guide
                .color
                .as_deref()
                .map_or(Color32::from_rgb(50, 179, 248), color);
            ui.painter().line_segment(line, Stroke::new(1., ink));
            if active == Some(guide)
                && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
            {
                let label = format!("{:.1}", guide.position);
                let galley =
                    ui.painter()
                        .layout_no_wrap(label, FontId::proportional(12.), Color32::BLACK);
                let origin = pos + vec2(15., 14.);
                ui.painter().rect_filled(
                    Rect::from_min_size(origin, galley.size()).expand(4.),
                    3.,
                    ink,
                );
                ui.painter().galley(origin, galley, Color32::BLACK);
            }
        }
    }
}
