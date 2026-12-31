use super::{Drag, Editing, Input, NodeDrag, Phase, selection::Marquee};
use eframe::egui::{Key, Modifiers};
use etch_core::{
    scene::Item,
    vector::{Control, NodeId, Nodes, PathEdit},
};

pub(super) enum Command {
    Skip,
    Handled,
    Apply(PathEdit),
    Hint(&'static str),
}

impl Editing {
    fn hit(&self, nodes: &Nodes, input: &Input) -> Option<(NodeId, Option<Control>)> {
        let mut closest = input.tolerance;
        let mut result = None;
        for (part, contour) in nodes.0.iter().enumerate() {
            for (index, node) in contour.nodes.iter().enumerate() {
                let id = [part, index];
                let distance = node.point.distance(input.point);
                if distance < closest {
                    result = Some((id, None));
                    closest = distance;
                }
                if self.selected.contains(&id) {
                    for (handle, control) in [
                        (node.incoming, Control::Incoming),
                        (node.outgoing, Control::Outgoing),
                    ] {
                        if let Some(point) = handle
                            && point.distance(input.point) < closest
                        {
                            result = Some((id, Some(control)));
                            closest = point.distance(input.point);
                        }
                    }
                }
            }
        }
        result
    }

    pub(super) fn key(&self, key: Key, modifiers: Modifiers) -> Command {
        if !matches!(
            key,
            Key::Delete
                | Key::Backspace
                | Key::C
                | Key::X
                | Key::J
                | Key::K
                | Key::Plus
                | Key::Equals
                | Key::ArrowUp
                | Key::ArrowDown
                | Key::ArrowLeft
                | Key::ArrowRight
        ) {
            return Command::Skip;
        }
        let Some(&first) = self.selected.first() else {
            return Command::Handled;
        };
        let nodes: Vec<_> = self.selected.iter().copied().collect();
        let step = if modifiers.shift { 10. } else { 1. };
        let action = match key {
            Key::Delete | Key::Backspace => PathEdit::Delete { nodes },
            Key::C => PathEdit::Smooth { nodes },
            Key::X => PathEdit::Corner { nodes },
            Key::J => {
                let Ok(ends) = nodes.try_into() else {
                    return Command::Hint("Выбери два конца открытых контуров");
                };
                PathEdit::Join { nodes: ends }
            }
            Key::K => PathEdit::Separate { nodes },
            Key::Plus | Key::Equals => PathEdit::Insert {
                after: first,
                t: 0.5,
            },
            _ => {
                let delta = match key {
                    Key::ArrowUp => [0., -step],
                    Key::ArrowDown => [0., step],
                    Key::ArrowLeft => [-step, 0.],
                    _ => [step, 0.],
                };
                PathEdit::Move { nodes, delta }
            }
        };
        Command::Apply(action)
    }

    fn preview(&mut self, input: &Input, nodes: &Nodes, pixels: bool) {
        let Some(Drag::Node(drag)) = &mut self.drag else {
            return;
        };
        if input.point.distance(drag.start) < input.tolerance / 6. {
            drag.preview = None;
            return;
        }
        let mut delta = input.point - drag.start;
        if input.modifiers.shift {
            if delta.x.abs() > delta.y.abs() {
                delta.y = 0.;
            } else {
                delta.x = 0.;
            }
        }
        if pixels && !input.modifiers.alt {
            delta = delta.round();
        }
        let action = if let Some(control) = drag.control {
            let Some(node) = nodes.node(drag.node) else {
                return;
            };
            let (handle, opposite) = match control {
                Control::Incoming => (node.incoming, node.outgoing),
                Control::Outgoing => (node.outgoing, node.incoming),
            };
            let point = handle.unwrap_or(node.point) + delta;
            PathEdit::Handle {
                node: drag.node,
                control,
                point: [point.x, point.y],
                mirror: opposite.is_some() && !input.modifiers.alt,
            }
        } else {
            PathEdit::Move {
                nodes: self.selected.iter().copied().collect(),
                delta: [delta.x, delta.y],
            }
        };
        drag.preview = Some(action);
    }
}

impl Editing {
    fn press(&mut self, nodes: &Nodes, input: &Input) {
        let Some((id, control)) = self.hit(nodes, input) else {
            self.drag = Some(Drag::Area(Marquee::begin(self, nodes, input)));
            return;
        };
        if input.modifiers.shift && control.is_none() && self.selected.remove(&id) {
            return;
        }
        if !self.selected.contains(&id) {
            if !input.modifiers.shift {
                self.selected.clear();
            }
            self.selected.insert(id);
        }
        self.drag = Some(Drag::Node(NodeDrag {
            start: input.point,
            node: id,
            control,
            preview: None,
        }));
    }

    pub(super) fn node_input(
        &mut self,
        item: &Item,
        input: &Input,
        pixels: bool,
        zoom: f32,
    ) -> Option<PathEdit> {
        if input.phase == Phase::Hover {
            self.cancel_drag();
            return None;
        }
        let nodes = Nodes::for_layer(&item.layer)?;
        if input.phase == Phase::Press {
            self.press(&nodes, input);
        }
        match &mut self.drag {
            Some(Drag::Area(area)) => {
                area.update(input.world, zoom, item, &nodes, &mut self.selected);
            }
            Some(Drag::Node(_)) => self.preview(input, &nodes, pixels),
            None => (),
        }
        if input.phase != Phase::Release {
            return None;
        }
        match self.drag.take()? {
            Drag::Node(drag) => drag.preview,
            Drag::Area(area) => area.finish(),
        }
    }
}
