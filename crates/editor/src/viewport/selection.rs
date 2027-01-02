use crate::{
    Editor, Rail, Tool,
    actions::alignment::Targets,
    canvas::{Drag, Frame, Gesture, Handle},
    style::ACCENT,
};
use eframe::egui::{Color32, CursorIcon, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, vec2};
use etch_core::{document::Bounds, scene::Scene, transform::Transform};

impl Editor {
    pub(super) fn selection_frame(&self, scene: &Scene) -> Option<Frame> {
        if self.rail != Rail::Design
            || self.canvas.tool != Tool::Move
            || self.canvas.path.is_some()
            || self.canvas.selection.is_empty()
            || self.pending.is_some()
            || !self.actor.can_edit()
            || self.view.state.document.pages[self.page].library.is_some()
        {
            return None;
        }
        if let Some(drag) = self.canvas.transform_drag() {
            return Some(drag.frame);
        }
        if let Some(item) = self.selected(scene) {
            return (!item.locked && item.visible_bounds.is_some()).then(|| Frame {
                bounds: self.canvas.preview(scene, item),
                transform: item.transform,
            });
        }
        let targets = Targets::new(self, scene);
        if targets.managed
            || targets
                .items
                .iter()
                .any(|item| item.visible_bounds.is_none())
        {
            return None;
        }
        let bounds = targets
            .items
            .iter()
            .map(|item| item.transform.extent(self.canvas.preview(scene, item)))
            .reduce(Bounds::union)?;
        Some(Frame {
            bounds,
            transform: Transform::default(),
        })
    }

    pub(super) fn handle_at(
        &self,
        scene: &Scene,
        area: Rect,
        pos: Pos2,
    ) -> Option<(Frame, Handle)> {
        let frame = self.selection_frame(scene)?;
        let rect = self.canvas.screen(area, frame.bounds);
        Some((frame, Handle::hit(rect, frame.transform, pos)?))
    }

    pub(super) fn handle_cursor(&self, scene: &Scene, area: Rect, pos: Pos2) -> CursorIcon {
        if let Some(drag) = self.canvas.transform_drag() {
            return drag.handle.cursor(drag.frame.transform);
        }
        if let Some(Gesture::Spacing(drag)) = &self.canvas.gesture {
            return drag.target.cursor();
        }
        if let Some((frame, handle)) = self.handle_at(scene, area, pos) {
            return handle.cursor(frame.transform);
        }
        self.spacing_cursor(scene, area, pos)
    }

    pub(super) fn begin_transform(&mut self, scene: &Scene, area: Rect, pos: Pos2) -> bool {
        let Some((frame, handle)) = self.handle_at(scene, area, pos) else {
            return false;
        };
        match Drag::begin(
            &self.canvas,
            scene,
            area,
            pos,
            frame,
            handle,
            &self.view.state,
        ) {
            Ok(drag) => self.canvas.gesture = Some(Gesture::Transform(Box::new(drag))),
            Err(error) => self.flash(error),
        }
        true
    }

    pub(super) fn transform_interrupted(&mut self, ui: &Ui) -> bool {
        let (base, active) = match &self.canvas.gesture {
            Some(Gesture::Transform(drag)) => (drag.base, self.rail == Rail::Design),
            Some(Gesture::Spacing(drag)) => (drag.base, self.rail == Rail::Design),
            Some(Gesture::Move { base, .. }) => (*base, true),
            _ => return false,
        };
        let stale = base != self.view.state.revision;
        if stale
            || !active
            || self.dialog.is_some()
            || self.documents.is_some()
            || self.pending.is_some()
            || ui.input(|input| !input.focused || input.pointer.interact_pos().is_none())
        {
            self.canvas.gesture = None;
            if stale {
                self.flash("Макет изменился, повтори преобразование");
            }
            return true;
        }
        false
    }

    pub(super) fn draw_transform_handles(
        &self,
        painter: &Painter,
        area: Rect,
        scene: &Scene,
    ) -> bool {
        let Some(frame) = self.selection_frame(scene) else {
            return false;
        };
        let rect = self.canvas.screen(area, frame.bounds);
        let points = super::composite::corners(rect, frame.transform);
        if self.canvas.selection.len() > 1 {
            painter.add(Shape::closed_line(
                points.to_vec(),
                Stroke::new(1.3, ACCENT),
            ));
        }
        let marker = |position| {
            painter.rect(
                Rect::from_center_size(position, vec2(7., 7.)),
                1,
                Color32::WHITE,
                Stroke::new(1.4, ACCENT),
                StrokeKind::Inside,
            );
        };
        for (index, corner) in points.into_iter().enumerate() {
            marker(corner);
            let next = points[(index + 1) % 4];
            if corner.distance(next) > 25. {
                marker(corner.lerp(next, 0.5));
            }
        }
        true
    }
}
