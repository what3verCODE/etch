use super::{Destination, Trigger, links};
use crate::{
    Editor, Rail,
    style::{ACCENT, font},
};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Ui,
    epaint::CubicBezierShape, vec2,
};
use etch_core::{
    document::{Click, Page},
    scene::{Item, Scene},
};

impl Trigger {
    const fn label(self) -> &'static str {
        match self {
            Self::Click => "Переход по щелчку",
            Self::Enter => "Переход при наведении",
            Self::Leave => "Переход при уходе",
            Self::Press => "Переход на время нажатия",
            Self::Over => "Переход на время наведения",
            Self::Timer => "Переход после задержки",
        }
    }
}

impl super::Handle {
    fn draw(self, ui: &Ui, layer: &str, pos: Pos2, action: &Click) {
        let response = ui.interact(
            Rect::from_center_size(pos, vec2(20., 20.)),
            ui.make_persistent_id(("prototype-handle", layer, self)),
            egui::Sense::drag(),
        );
        let label = if self.repeat == 0 {
            self.event.label().to_owned()
        } else {
            format!("{} · {}", self.event.label(), self.repeat + 1)
        };
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        let symbol = match self.event {
            Trigger::Click if action.is_none() => "+",
            Trigger::Click => "→",
            Trigger::Enter => "Н",
            Trigger::Leave => "У",
            Trigger::Press => "З",
            Trigger::Over => "В",
            Trigger::Timer => "Т",
        };
        let radius = if response.hovered() { 10. } else { 9. };
        response
            .on_hover_cursor(CursorIcon::Crosshair)
            .on_hover_text(label);
        ui.painter()
            .circle(pos, radius, ACCENT, Stroke::new(1.5, Color32::WHITE));
        ui.painter().text(
            pos,
            Align2::CENTER_CENTER,
            symbol,
            font(12., true),
            Color32::WHITE,
        );
    }
}

fn curve(painter: &Painter, start: Pos2, end: Pos2, edge: Stroke) {
    let span = (end.x - start.x).abs().max((end.y - start.y).abs() * 0.6);
    let tangent = vec2((span * 0.5).clamp(34., 180.), 0.);
    let sign = if end.x < start.x { -1. } else { 1. };
    painter.add(CubicBezierShape::from_points_stroke(
        [start, start + tangent, end - tangent * sign, end],
        false,
        Color32::TRANSPARENT,
        edge,
    ));
    let base = end - vec2(sign * 8., 0.);
    painter.add(Shape::convex_polygon(
        vec![end, base + vec2(0., 4.), base - vec2(0., 4.)],
        edge.color,
        Stroke::NONE,
    ));
}

fn endpoint(start: Pos2, target: Rect) -> Pos2 {
    if target.center().x > start.x {
        target.left_center()
    } else {
        target.right_center()
    }
}

impl Editor {
    pub(crate) fn draw_connections(&self, ui: &Ui, page: &Page, scene: &Scene, toolbar: Rect) {
        if self.rail != Rail::Prototype || self.player.is_some() {
            return;
        }
        let area = ui.max_rect();
        let selected = self.selected(scene);
        for item in &scene.items {
            if item.visible_bounds.is_none()
                || (item.layer.click.is_none() && item.layer.interactions.is_empty())
            {
                continue;
            }
            let active = selected.is_some_and(|s| s.layer.id == item.layer.id);
            let bounds = self.canvas.screen(area, item.extent());
            for (trigger, action) in links(&item.layer) {
                if action.is_none()
                    || self.connection.as_ref().is_some_and(|drag| {
                        drag.moved() && drag.source == item.layer.id && drag.trigger == trigger
                    })
                {
                    continue;
                }
                let start = trigger.handle(bounds);
                if let Some(target) = action.target().and_then(|id| scene.get(id))
                    && target.visible_bounds.is_some()
                {
                    let end = endpoint(start, self.canvas.screen(area, target.extent()));
                    let edge = if active {
                        Stroke::new(2., ACCENT)
                    } else if selected.is_some_and(|s| s.layer.id == target.layer.id) {
                        Stroke::new(2., Color32::from_rgb(240, 151, 34))
                    } else {
                        Stroke::new(1.25, ACCENT.gamma_multiply(0.55))
                    };
                    curve(ui.painter(), start, end, edge);
                } else if active {
                    let caption = match action {
                        Click::Back => "Назад",
                        Click::OpenUrl { .. } => "Ссылка",
                        Click::CloseOverlay { .. } => "Закрыть оверлей",
                        Click::Navigate { target: None, .. }
                        | Click::OpenOverlay { target: None, .. } => "Цель не выбрана",
                        _ => "Другая доска",
                    };
                    let end = start + vec2(52., 0.);
                    curve(ui.painter(), start, end, Stroke::new(2., ACCENT));
                    ui.painter().text(
                        end + vec2(4., 0.),
                        Align2::LEFT_CENTER,
                        caption,
                        font(12., true),
                        ACCENT,
                    );
                }
            }
        }
        let Some((source, _)) = self.connection_source(page, scene) else {
            return;
        };
        self.draw_handles(ui, source, toolbar);
    }

    fn draw_handles(&self, ui: &Ui, item: &Item, toolbar: Rect) {
        let area = ui.max_rect();
        let bounds = self.canvas.screen(area, item.extent());
        if let Some(drag) = &self.connection
            && drag.moved()
        {
            let start = drag.trigger.handle(bounds);
            let end = match drag.target {
                Destination::Board { bounds: target, .. } => {
                    ui.painter().rect_stroke(
                        target,
                        0,
                        Stroke::new(3., ACCENT),
                        StrokeKind::Outside,
                    );
                    endpoint(start, target)
                }
                Destination::Empty if !drag.before.is_none() => {
                    ui.painter().text(
                        drag.current + vec2(0., 12.),
                        Align2::CENTER_TOP,
                        "Отпусти, чтобы удалить связь",
                        font(12., true),
                        self.colors.text,
                    );
                    drag.current
                }
                Destination::Invalid | Destination::Empty => drag.current,
            };
            curve(ui.painter(), start, end, Stroke::new(2., ACCENT));
        }
        for (trigger, action) in links(&item.layer) {
            let pos = trigger.handle(bounds);
            if self.on_canvas(area, toolbar, pos) {
                trigger.draw(ui, &item.layer.id, pos, action);
            }
        }
    }
}
