use super::{Drag, Mode, point};
use crate::{Editor, Tool, style::ACCENT};
use eframe::egui::{
    Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, Ui, epaint::CubicBezierShape, vec2,
};
use etch_core::{
    scene::Scene,
    vector::{Contour, Nodes},
};
use kurbo::{PathSeg, Point};

fn line_preview(
    p: &Painter,
    tool: Tool,
    contour: &Contour,
    screen: impl Fn(Point) -> Pos2,
    zoom: f32,
) {
    let [start, end] = contour.nodes.as_slice() else {
        return;
    };
    let line = super::drawing::line_stroke(tool);
    let color = crate::style::color(&line.color);
    p.line_segment(
        [screen(start.point), screen(end.point)],
        Stroke::new(line.width * zoom, color),
    );
    if tool == Tool::Arrow {
        let mut path = kurbo::BezPath::new();
        path.move_to(start.point);
        path.line_to(end.point);
        let points = line
            .markers(&path)
            .iter()
            .filter_map(|element| match element {
                kurbo::PathEl::MoveTo(pt) | kurbo::PathEl::LineTo(pt) => Some(screen(pt)),
                _ => None,
            })
            .collect();
        p.add(eframe::egui::Shape::convex_polygon(
            points,
            color,
            Stroke::NONE,
        ));
    }
}

fn outline(
    p: &Painter,
    contour: &Contour,
    screen: impl Fn(Point) -> Pos2,
    selected: impl Fn(usize) -> bool,
    freehand: bool,
) {
    let edge = Stroke::new(1.5, ACCENT);
    for (index, node) in contour.nodes.iter().enumerate() {
        match contour.segment(index) {
            Some(PathSeg::Line(line)) => {
                p.line_segment([screen(line.p0), screen(line.p1)], edge);
            }
            Some(PathSeg::Cubic(curve)) => {
                p.add(CubicBezierShape::from_points_stroke(
                    [curve.p0, curve.p1, curve.p2, curve.p3].map(&screen),
                    false,
                    Color32::TRANSPARENT,
                    edge,
                ));
            }
            _ => (),
        }
        if freehand {
            continue;
        }
        let anchor = screen(node.point);
        let active = selected(index);
        if active {
            for handle in [node.incoming, node.outgoing].into_iter().flatten() {
                let control = screen(handle);
                p.line_segment([anchor, control], Stroke::new(1., ACCENT));
                p.circle(control, 4., Color32::WHITE, edge);
            }
        }
        let fill = if active { ACCENT } else { Color32::WHITE };
        p.rect(
            Rect::from_center_size(anchor, vec2(8., 8.)),
            1,
            fill,
            edge,
            StrokeKind::Middle,
        );
    }
}

impl Editor {
    pub(crate) fn draw_path_editor(&self, ui: &Ui, area: Rect, scene: &Scene) {
        let p = ui.painter();
        let camera = self.canvas.camera;
        let world = |(x, y): (f32, f32)| area.min + vec2(x - camera.x, y - camera.y) * camera.zoom;
        let hint = match &self.canvas.path {
            mode if self.canvas.tool.is_line() => {
                if let Some(Mode::Draw(drawing)) = mode {
                    line_preview(
                        p,
                        self.canvas.tool,
                        &drawing.contour,
                        |pt| world(point(pt)),
                        camera.zoom,
                    );
                }
                "Потяни, чтобы провести линию     •     Shift  Шаг 15°     •     Esc  Отменить"
            }
            Some(Mode::Draw(drawing)) => {
                let freehand = self.canvas.tool == Tool::Pencil;
                let screen = |pt: Point| world(point(pt));
                let contour = &drawing.contour;
                outline(
                    p,
                    contour,
                    screen,
                    |i| i + 1 == contour.nodes.len(),
                    freehand,
                );
                if !freehand
                    && drawing.start.is_none()
                    && let Some(last) = contour.nodes.last()
                    && let Some(next) = ui
                        .input(|i| i.pointer.hover_pos())
                        .filter(|p| area.contains(*p))
                {
                    let start = screen(last.point);
                    let handle = screen(last.outgoing.unwrap_or(last.point));
                    p.add(CubicBezierShape::from_points_stroke(
                        [start, handle, next, next],
                        false,
                        Color32::TRANSPARENT,
                        Stroke::new(1., ACCENT),
                    ));
                }
                if freehand {
                    return;
                }
                "Enter  Завершить     •     Первый узел  Замкнуть     •     Esc  Отменить"
            }
            Some(Mode::Edit(edit)) => {
                let Some(item) = scene.get(&edit.id) else {
                    return;
                };
                let Some(mut nodes) = Nodes::for_layer(&item.layer) else {
                    return;
                };
                if let Some(Drag::Node(drag)) = &edit.drag
                    && let Some(action) = &drag.preview
                    && action.apply(&mut nodes).is_err()
                {
                    return;
                }
                let screen = |pt: Point| world(item.world(point(pt)));
                for (part, contour) in nodes.0.iter().enumerate() {
                    outline(
                        p,
                        contour,
                        screen,
                        |index| edit.selected.contains(&[part, index]),
                        false,
                    );
                }
                if let Some(Drag::Area(selection)) = &edit.drag
                    && let Some(rect) = selection.rect(camera.zoom)
                {
                    let rect = Rect::from_min_max(
                        world((rect.min.x, rect.min.y)),
                        world((rect.max.x, rect.max.y)),
                    );
                    p.rect(
                        rect,
                        0,
                        ACCENT.gamma_multiply(0.12),
                        Stroke::new(1., ACCENT),
                        StrokeKind::Inside,
                    );
                }
                "Рамка  Выбрать     Shift  Добавить     Ctrl+Shift  Вычесть\nJ  Соединить концы     K  Разорвать в узлах\nK на соседних узлах  Удалить сегмент между ними\nC  Сгладить     X  Угол     +  Вставить узел     Esc  Готово"
            }
            None if self.canvas.tool == Tool::Pen => {
                "Щелчок  Новый узел     •     Потяни, чтобы задать изгиб"
            }
            None => return,
        };
        let galley = p.layout_no_wrap(hint.into(), FontId::proportional(12.), self.colors.text);
        let rect = Rect::from_center_size(
            area.center_bottom() - vec2(0., 20. + galley.size().y / 2.),
            galley.size(),
        );
        p.rect_filled(rect.expand2(vec2(12., 8.)), 6., self.colors.panel);
        p.galley(rect.min, galley, self.colors.text);
    }
}
