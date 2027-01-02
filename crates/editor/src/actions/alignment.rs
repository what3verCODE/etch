use crate::{
    After, Editor,
    canvas::{local_preview, move_by},
};
use eframe::egui::Key;
use etch_core::{
    document::Bounds,
    edit::{Operation, Properties},
    scene::{Item, Scene},
    transform::Transform,
};

pub struct Targets<'a> {
    pub items: Vec<&'a Item>,
    pub restriction: Option<&'static str>,
    pub managed: bool,
}

impl<'a> Targets<'a> {
    pub fn new(editor: &Editor, scene: &'a Scene) -> Self {
        let selection = &editor.canvas.selection;
        let restriction = if !editor.actor.can_edit()
            || editor.view.state.document.pages[editor.page]
                .library
                .is_some()
        {
            Some("Только просмотр")
        } else if selection.len() > 4096 {
            Some("Выбери до 4096 слоёв для одной правки")
        } else if selection
            .iter()
            .any(|id| scene.get(id).is_none_or(|item| item.locked))
        {
            Some("Среди выбранных слоёв есть заблокированные")
        } else {
            None
        };
        let items: Vec<_> = if restriction.is_none() {
            editor.canvas.root_items(scene).collect()
        } else {
            Vec::new()
        };
        if restriction.is_none() && items.len() != selection.len() {
            return Self {
                items: Vec::new(),
                restriction: Some("Выдели родителя или его вложенные слои по отдельности"),
                managed: false,
            };
        }
        let managed = items.iter().any(|item| item.managed(scene));
        Self {
            items,
            restriction,
            managed,
        }
    }

    pub fn can_align(&self) -> bool {
        !self.managed
            && self
                .items
                .first()
                .is_some_and(|item| self.items.len() > 1 || item.parent.is_some())
    }

    pub const fn can_distribute(&self) -> bool {
        !self.managed && self.items.len() >= 3
    }
}

fn delta(area: Bounds, bounds: Bounds, key: Key) -> (f32, f32) {
    match key {
        Key::A => (area.x - bounds.x, 0.),
        Key::H => (area.center().0 - bounds.center().0, 0.),
        Key::D => (area.x + area.width - (bounds.x + bounds.width), 0.),
        Key::W => (0., area.y - bounds.y),
        Key::V => (0., area.center().1 - bounds.center().1),
        Key::S => (0., area.y + area.height - (bounds.y + bounds.height)),
        _ => (0., 0.),
    }
}

fn align_to_parent(scene: &Scene, item: &Item, key: Key) -> Option<Operation> {
    // The local extent includes the child's own transform only. A rotated
    // parent's left edge need not be the left edge of its page-space bounds.
    let parent = scene.items[item.parent?].bounds;
    let local = item.layer.transform.extent(item.layer.bounds);
    let area = Bounds::new(0., 0., parent.width, parent.height);
    let (dx, dy) = delta(area, local, key);
    (dx != 0. || dy != 0.).then(|| Operation::Move {
        id: item.layer.id.clone(),
        dx,
        dy,
    })
}

impl Editor {
    pub(crate) fn mirror(&mut self, scene: &Scene, horizontal: bool) {
        let targets = Targets::new(self, scene);
        if let Some(message) = targets.restriction {
            self.flash(message);
            return;
        }
        let multiple = targets.items.len() > 1;
        if targets.managed && multiple {
            self.flash("В раскладке отражай слои по одному или выбери всю доску");
            return;
        }
        let Some(area) = targets
            .items
            .iter()
            .map(|item| item.extent())
            .reduce(Bounds::union)
        else {
            return;
        };
        let flip = Transform {
            flip_x: horizontal,
            flip_y: !horizontal,
            ..Transform::default()
        };
        let operations = targets
            .items
            .into_iter()
            .map(|item| {
                let world = flip.compose(item.transform);
                let local = item.parent.map_or(world, |index| {
                    scene.items[index].transform.inverse().compose(world)
                });
                let original = item.layer.bounds;
                let frame = if multiple {
                    local_preview(item, scene, flip.place(area, item.bounds))
                } else {
                    original
                };
                Operation::set(
                    item.layer.id.clone(),
                    Properties {
                        transform: Some(local),
                        x: ((frame.x - original.x).abs() > f32::EPSILON).then_some(frame.x),
                        y: ((frame.y - original.y).abs() > f32::EPSILON).then_some(frame.y),
                        ..Properties::default()
                    },
                )
            })
            .collect();
        let label = if horizontal {
            "Отразить по горизонтали"
        } else {
            "Отразить по вертикали"
        };
        self.edit(label, operations, After::Stay);
    }

    pub(crate) fn align(&mut self, scene: &Scene, key: Key) {
        let targets = Targets::new(self, scene);
        if !targets.can_align() {
            return;
        }
        let operations = if let [item] = targets.items.as_slice() {
            align_to_parent(scene, item, key).into_iter().collect()
        } else {
            let Some(area) = targets
                .items
                .iter()
                .map(|item| item.extent())
                .reduce(Bounds::union)
            else {
                return;
            };
            targets
                .items
                .iter()
                .filter_map(|item| {
                    let (dx, dy) = delta(area, item.extent(), key);
                    (dx != 0. || dy != 0.).then(|| move_by(scene, item.layer.id.clone(), dx, dy))
                })
                .collect()
        };
        self.edit("Выровнять", operations, After::Stay);
    }

    pub(crate) fn distribute(&mut self, scene: &Scene, horizontal: bool) {
        let targets = Targets::new(self, scene);
        if !targets.can_distribute() {
            return;
        }
        let axis = |bounds: Bounds| {
            if horizontal {
                (bounds.x, bounds.width)
            } else {
                (bounds.y, bounds.height)
            }
        };
        let mut spans: Vec<_> = targets
            .items
            .iter()
            .map(|item| {
                let (start, width) = axis(item.extent());
                (&item.layer.id, start, width)
            })
            .collect();
        spans.sort_by(|(_, x, w), (_, y, h)| (x + w / 2.).total_cmp(&(y + h / 2.)));
        let mut start = f32::INFINITY;
        let mut end = f32::NEG_INFINITY;
        let mut total = 0.;
        for &(_, pos, width) in &spans {
            start = start.min(pos);
            end = end.max(pos + width);
            total += width;
        }
        let Ok(count) = u16::try_from(spans.len() - 1) else {
            return;
        };
        let gap = (end - start - total) / f32::from(count);
        let mut operations = Vec::new();
        for (id, pos, width) in spans {
            let offset = start - pos;
            if offset.abs() > 0.0001 {
                let (dx, dy) = if horizontal {
                    (offset, 0.)
                } else {
                    (0., offset)
                };
                operations.push(move_by(scene, id.clone(), dx, dy));
            }
            start += width + gap;
        }
        self.edit("Распределить интервалы", operations, After::Stay);
    }
}
