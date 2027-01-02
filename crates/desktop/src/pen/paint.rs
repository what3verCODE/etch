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

impl Drag {
    fn apply_preview(&self, nodes: &mut Nodes) -> bool {
        match self {
            Self::Node(drag) => drag
                .preview
                .as_ref()
                .is_none_or(|action| action.apply(nodes).is_ok()),
            Self::Bend(bend) => !bend.dragging() || bend.apply(nodes),
            Self::Segment(segment) => segment
                .preview
                .as_ref()
                .is_none_or(|action| action.apply(nodes).is_ok()),
            Self::Area(_) => true,
        }
    }
}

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
    segment: impl Fn(usize) -> bool,
    freehand: bool,
) {
    let edge = Stroke::new(1.5, ACCENT);
    for (index, node) in contour.nodes.iter().enumerate() {
        let stroke = if segment(index) {
            Stroke::new(2., ACCENT)
        } else {
            edge
        };
        match contour.segment(index) {
            Some(PathSeg::Line(line)) => {
                p.line_segment([screen(line.p0), screen(line.p1)], stroke);
            }
            Some(PathSeg::Cubic(curve)) => {
                p.add(CubicBezierShape::from_points_stroke(
                    [curve.p0, curve.p1, curve.p2, curve.p3].map(&screen),
                    false,
                    Color32::TRANSPARENT,
                    stroke,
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

/// Подсказывает, как добавлять и вычитать узлы из рамки выделения.
fn node_hint(ui: &Ui) -> String {
    let subtract = crate::style::keys(
        ui,
        eframe::egui::Modifiers::COMMAND.plus(eframe::egui::Modifiers::SHIFT),
    );
    format!(
        "Рамка  Выбрать     Shift  Добавить     {subtract}  Вычесть\nJ  Соединить концы     K  Разорвать в узлах\nK на соседних узлах  Удалить сегмент между ними\nC  Сгладить     X  Угол     +  Вставить узел     Esc  Готово"
    )
}

fn draw_marquee(p: &Painter, edit: &super::Editing, zoom: f32, world: impl Fn((f32, f32)) -> Pos2) {
    if let Some(Drag::Area(selection)) = &edit.drag
        && let Some(rect) = selection.rect(zoom)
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
                    .to_owned()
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
                    |_| false,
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
                    let (x, y) = self.canvas.world(area, next);
                    let pointer = Point::new(f64::from(x), f64::from(y));
                    let next = screen(self.pen_point(contour, pointer, ui.input(|i| i.modifiers)));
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
                "Shift  Шаг 15°     •     Enter  Завершить     •     Первый узел  Замкнуть     •     Esc  Отменить"
                    .to_owned()
            }
            Some(Mode::Edit(edit)) => {
                let Some(item) = scene.get(&edit.id) else {
                    return;
                };
                let mut nodes = Nodes::for_path(&edit.source, item.layer.bounds);
                if let Some(drag) = &edit.drag
                    && !drag.apply_preview(&mut nodes)
                {
                    return;
                }
                let screen = |pt: Point| world(item.world(point(pt)));
                for (part, contour) in nodes.0.iter().enumerate() {
                    outline(
                        p,
                        contour,
                        screen,
                        |index| edit.selected.nodes.contains(&[part, index]),
                        |index| {
                            edit.selected.segments.contains(&[
                                [part, index],
                                [part, (index + 1) % contour.nodes.len()],
                            ])
                        },
                        false,
                    );
                }
                if let Some(marker) = edit.marker {
                    p.circle(screen(marker), 4., Color32::WHITE, Stroke::new(1., ACCENT));
                }
                draw_marquee(p, edit, camera.zoom, world);
                node_hint(ui)
            }
            None if self.canvas.tool == Tool::Pen => {
                "Щелчок  Новый узел     •     Потяни, чтобы задать изгиб".to_owned()
            }
            None => return,
        };
        self.paint_path_hint(p, area, hint);
    }

    /// Размещает подсказку текущего инструмента у нижней границы холста.
    fn paint_path_hint(&self, p: &Painter, area: Rect, hint: String) {
        let galley = p.layout_no_wrap(hint, FontId::proportional(12.), self.colors.text);
        let rect = Rect::from_center_size(
            area.center_bottom() - vec2(0., 20. + galley.size().y / 2.),
            galley.size(),
        );
        p.rect_filled(rect.expand2(vec2(12., 8.)), 6., self.colors.panel);
        p.galley(rect.min, galley, self.colors.text);
    }
}
