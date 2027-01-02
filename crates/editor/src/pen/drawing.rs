use super::{Drawing, Input, Mode, Phase};
use crate::{After, Editor, Tool};
use eframe::egui::Modifiers;
use etch_core::{
    document::{Kind, Layer, Stroke, new_id},
    edit::Operation,
    scene::Scene,
    vector::{Contour, Control, Node, Nodes, Vector},
};
use kurbo::{Point, Vec2};
use std::sync::Arc;

pub(super) fn line_stroke(tool: Tool) -> Stroke {
    Stroke {
        width: 1.,
        cap_end: (tool == Tool::Arrow).then_some(etch_core::stroke::Cap::TriangleArrow),
        ..Stroke::default()
    }
}

/// Для линий, сегментов пера и ручек Shift сохраняет длину и округляет угол до 15°.
pub(super) fn constrained(previous: Point, next: Point) -> Point {
    const STEP: f64 = 15_f64.to_radians();
    let delta = next - previous;
    previous + Vec2::from_angle((delta.atan2() / STEP).round() * STEP) * delta.hypot()
}

/// На каждой оси учитываем ближайший узел в пределах десяти экранных пикселей.
fn align_nodes(contour: &Contour, point: Point, zoom: f64) -> Point {
    const DISTANCE: f64 = 10.;
    let mut result = point;
    let mut dx = DISTANCE / zoom;
    let mut dy = dx;
    for node in &contour.nodes {
        let x = (node.point.x - point.x).abs();
        if x <= dx {
            dx = x;
            result.x = node.point.x;
        }
        let y = (node.point.y - point.y).abs();
        if y <= dy {
            dy = y;
            result.y = node.point.y;
        }
    }
    result
}

/// Выше 300% Penpot разрешает ставить узел или изгиб на половину пикселя.
pub(super) fn snap_pixel(point: Point, zoom: f64) -> Point {
    let step = if zoom > 3. { 0.5 } else { 1. };
    let snap = |v: f64| (v / step + 0.5).floor() * step;
    Point::new(snap(point.x), snap(point.y))
}

impl Editor {
    /// Предпросмотр и щелчок используют одну и ту же точку следующего узла.
    pub(super) fn pen_point(&self, contour: &Contour, mut point: Point, keys: Modifiers) -> Point {
        let zoom = f64::from(self.canvas.camera.zoom);
        if self.preferences.pixels.snap {
            point = snap_pixel(point, zoom);
        }
        if self.preferences.dynamic {
            point = align_nodes(contour, point, zoom);
        }
        if keys.shift
            && let Some(last) = contour.nodes.last()
        {
            point = constrained(last.point, point);
        }
        point
    }

    fn line_input(&mut self, mut draft: Drawing, input: &Input, scene: &Scene) {
        if draft.base != self.view.state.revision
            || self.pending.is_some()
            || input.phase == Phase::Hover
        {
            self.canvas.cancel();
            return;
        }
        if input.phase == Phase::Press {
            draft.start = Some(input.point);
            draft.contour.nodes = vec![Node::corner(input.point)];
        } else if let Some(start) = draft.start {
            draft.contour.nodes.truncate(1);
            if start.distance(input.point) * f64::from(self.canvas.camera.zoom) > 10. {
                let end = if input.modifiers.shift {
                    constrained(start, input.point)
                } else {
                    input.point
                };
                draft.contour.nodes.push(Node::corner(end));
            }
        }
        self.canvas.path = Some(Mode::Draw(draft));
        if input.phase == Phase::Release {
            self.finish_drawing(scene);
        }
    }

    pub(super) fn pen_input(&mut self, mut draft: Drawing, input: &Input, scene: &Scene) {
        if self.canvas.tool.is_line() {
            self.line_input(draft, input, scene);
            return;
        }
        let pencil = self.canvas.tool == Tool::Pencil;
        let mut point = input.point;
        let mut finish = false;
        if input.phase == Phase::Press {
            if !pencil
                && draft.contour.nodes.len() > 2
                && draft.contour.nodes[0].point.distance(point) < input.tolerance
            {
                draft.contour.closed = true;
                finish = true;
            } else {
                if !pencil {
                    point = self.pen_point(&draft.contour, point, input.modifiers);
                }
                if draft.contour.nodes.len() < 16383
                    && draft
                        .contour
                        .nodes
                        .last()
                        .is_none_or(|node| node.point != point)
                {
                    draft.contour.nodes.push(Node::corner(point));
                    draft.redo.clear();
                    // Смещение узла из-за привязки не считается движением мыши за ручку.
                    draft.start = Some(input.point);
                }
            }
        } else if let Some(start) = draft.start
            && matches!(input.phase, Phase::Motion | Phase::Release)
        {
            if pencil {
                if draft.contour.nodes.len() < 8192
                    && draft
                        .contour
                        .nodes
                        .last()
                        .is_some_and(|last| last.point.distance(point) > input.tolerance / 3.)
                {
                    draft.contour.nodes.push(Node::corner(point));
                }
                finish = input.phase == Phase::Release;
            } else if start.distance(point) > input.tolerance / 3.
                && let Some(node) = draft.contour.nodes.last_mut()
            {
                if input.modifiers.shift {
                    point = constrained(node.point, point);
                }
                node.handle(Control::Outgoing, point, !input.modifiers.alt);
            }
            if input.phase == Phase::Release {
                draft.start = None;
            }
        }
        self.canvas.path = Some(Mode::Draw(draft));
        if finish {
            self.finish_drawing(scene);
        }
    }

    pub(super) fn finish_drawing(&mut self, scene: &Scene) {
        let Some(Mode::Draw(draft)) = self.canvas.path.take() else {
            return;
        };
        let tool = self.canvas.tool;
        self.canvas.cancel();
        if draft.contour.nodes.len() < 2 {
            return;
        }
        let mut outline = Nodes(vec![draft.contour]).outline();
        if tool == Tool::Pencil {
            outline = kurbo::simplify::simplify_bezpath(
                outline,
                1. / f64::from(self.canvas.camera.zoom),
                &kurbo::simplify::SimplifyOptions::default(),
            );
        }
        let path = match Vector::fitted(&outline, false) {
            Ok(path) => path,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        let mut bounds = path.view_box();
        let transform = scene
            .get(&draft.parent)
            .map_or_else(Default::default, |item| {
                let (x, y) = item.local(bounds.center());
                bounds.x = x - bounds.width / 2.;
                bounds.y = y - bounds.height / 2.;
                item.transform.inverse()
            });
        let id = new_id();
        let mut layer = Layer::new(
            &id,
            match tool {
                Tool::Arrow => "Стрелка",
                Tool::Pencil | Tool::Line => "Линия",
                _ => "Контур",
            },
            Kind::Path {
                path: Arc::new(path),
            },
            bounds,
            "#B1B2B5",
        );
        layer.transform = transform;
        layer.fill_opacity = 0.;
        layer.stroke = if tool.is_line() {
            line_stroke(tool)
        } else {
            Stroke {
                color: "#25272B".into(),
                width: 2.,
                round: true,
                ..Stroke::default()
            }
        };
        self.edit_at(
            draft.base,
            "Нарисовать контур",
            vec![Operation::Insert {
                parent: draft.parent,
                index: None,
                layer: Arc::new(layer),
            }],
            After::Select(vec![id]),
        );
    }
}
