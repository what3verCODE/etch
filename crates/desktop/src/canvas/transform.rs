use super::{Canvas, Frame, Handle, handles::rotation, local_preview};
use eframe::egui::{Modifiers, Pos2, Rect};
use etch_core::{
    document::{Bounds, Layer},
    edit::{Operation, Properties},
    scene::{Item, Scene},
    tokens::Slot,
    transform::Transform,
};
use std::{collections::HashMap, sync::Arc};

pub struct Drag {
    pub base: u64,
    pub handle: Handle,
    pub frame: Frame,
    initial: Frame,
    start: Pos2,
    center: Pos2,
    uniform: bool,
    multiple: bool,
    parts: Vec<Part>,
    by_id: HashMap<String, usize>,
    layouts: Vec<String>,
    flow_bounds: HashMap<String, Bounds>,
}

struct Part {
    id: String,
    world: Frame,
    local: Frame,
}

// Discover the independent Flex/Grid roots once per drag. Their nested layouts
// are resolved by Etch's layout engine in the same pass.
fn layout_roots(layer: &Layer, roots: &mut Vec<String>) {
    if layer.layout.is_free() {
        for child in layer
            .children()
            .iter()
            .filter(|l| !l.children().is_empty() && !l.locked)
        {
            layout_roots(child, roots);
        }
    } else {
        roots.push(layer.id.clone());
    }
}

fn record_layout(before: &Layer, after: &Layer, changes: &mut HashMap<String, Bounds>) {
    for (old, new) in before.children().iter().zip(after.children()) {
        if !Arc::ptr_eq(old, new) {
            if old.bounds != new.bounds {
                changes.insert(new.id.clone(), new.bounds);
            }
            record_layout(old, new, changes);
        }
    }
}

impl Drag {
    pub fn begin(
        canvas: &Canvas,
        scene: &Scene,
        area: Rect,
        start: Pos2,
        frame: Frame,
        handle: Handle,
        base: u64,
    ) -> Result<Self, &'static str> {
        let mut drag = Self {
            base,
            handle,
            frame,
            initial: frame,
            start,
            center: canvas.screen(area, frame.bounds).center(),
            uniform: false,
            multiple: canvas.selection.len() > 1,
            parts: Vec::new(),
            by_id: HashMap::new(),
            layouts: Vec::new(),
            flow_bounds: HashMap::new(),
        };
        for id in &canvas.selection {
            let item = scene.get(id).ok_or("Слой уже удалён")?;
            drag.include(item)?;
            if matches!(handle, Handle::Resize(_)) {
                layout_roots(&item.layer, &mut drag.layouts);
            }
        }
        if drag.parts.len() > 2 {
            drag.by_id = drag
                .parts
                .iter()
                .enumerate()
                .map(|(index, part)| (part.id.clone(), index))
                .collect();
        }
        Ok(drag)
    }

    fn include(&mut self, item: &Item) -> Result<(), &'static str> {
        let layer = &item.layer;
        if matches!(self.handle, Handle::Resize(_))
            && self.multiple
            && (layer.bindings.contains_key(&Slot::Width)
                || layer.bindings.contains_key(&Slot::Height))
        {
            return Err("Размеры связаны с токенами. Измени их отдельно.");
        }
        // Scaling across different axes would otherwise require shear.
        self.uniform |=
            layer.proportions.locked || (self.multiple && item.transform.rotation % 90. != 0.);
        self.parts.push(Part {
            id: layer.id.clone(),
            world: Frame::world(item),
            local: Frame::local(item),
        });
        Ok(())
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().map(|part| part.id.as_str())
    }

    fn part(&self, id: &str) -> Option<&Part> {
        if self.by_id.is_empty() {
            self.parts.iter().find(|part| part.id == id)
        } else {
            self.by_id.get(id).map(|&index| &self.parts[index])
        }
    }

    pub fn local(&self, item: &Item) -> Option<Frame> {
        self.part(&item.layer.id).map(|part| part.local)
    }

    pub fn world(&self, scene: &Scene, item: &Item) -> Frame {
        if let Some(part) = self.part(&item.layer.id) {
            return part.world;
        }
        let Some(index) = item.parent else {
            return Frame::world(item);
        };
        let parent = &scene.items[index];
        let frame = self.world(scene, parent);
        if frame == Frame::world(parent) {
            return Frame::world(item);
        }
        // Preview only the visible children. The document writes the actual
        // changes once for the whole subtree on release.
        let local = Frame {
            bounds: self
                .flow_bounds
                .get(&item.layer.id)
                .copied()
                .unwrap_or_else(|| {
                    item.layer
                        .within_resized_parent(&parent.layer, frame.bounds)
                }),
            transform: item.layer.transform,
        };
        frame.child(local)
    }

    pub fn motion(
        &mut self,
        scene: &Scene,
        point: Pos2,
        zoom: f32,
        mut keys: Modifiers,
        snap: bool,
    ) -> Result<(), String> {
        let frame = match self.handle {
            Handle::Rotate => {
                let angle = rotation(self.start - self.center, point - self.center, keys);
                let turn = Transform {
                    rotation: angle,
                    ..Transform::default()
                };
                Frame {
                    bounds: self.initial.bounds,
                    transform: turn.compose(self.initial.transform),
                }
            }
            Handle::Resize(side) => {
                keys.shift |= self.uniform;
                self.initial
                    .resized(side, (point - self.start) / zoom, keys, snap)
            }
        };
        if self.frame == frame {
            return Ok(());
        }
        self.frame = frame;
        self.flow_bounds.clear();
        for part in &mut self.parts {
            let Some(item) = scene.get(&part.id) else {
                continue;
            };
            if self.frame == self.initial {
                part.world = Frame::world(item);
                part.local = Frame::local(item);
            } else {
                part.update_root(scene, item, self.initial, self.frame, self.multiple);
            }
        }
        for id in &self.layouts {
            let item = scene
                .get(id)
                .ok_or_else(|| format!("Доска {id} уже удалена"))?;
            let bounds = self.world(scene, item).bounds;
            if bounds.width.to_bits() != item.bounds.width.to_bits()
                || bounds.height.to_bits() != item.bounds.height.to_bits()
            {
                let preview = item.layer.preview_resize(bounds.width, bounds.height)?;
                record_layout(&item.layer, &preview, &mut self.flow_bounds);
            }
        }
        Ok(())
    }

    pub fn operations(&self, scene: &Scene) -> Vec<Operation> {
        self.parts
            .iter()
            .filter_map(|part| {
                let item = scene.get(&part.id)?;
                let fields = part.fields(item);
                (fields != Properties::default()).then(|| Operation::set(part.id.clone(), fields))
            })
            .collect()
    }
}

fn scaled(frame: Frame, initial: Bounds, target: Bounds) -> Bounds {
    let sx = target.width / initial.width;
    let sy = target.height / initial.height;
    let bounds = frame.bounds;
    let (x, y) = bounds.center();
    let (width, height) = if frame.transform.rotation % 180. == 0. {
        (bounds.width * sx, bounds.height * sy)
    } else {
        (bounds.width * sy, bounds.height * sx)
    };
    Bounds::new(
        (x - initial.x).mul_add(sx, width.mul_add(-0.5, target.x)),
        (y - initial.y).mul_add(sy, height.mul_add(-0.5, target.y)),
        width,
        height,
    )
}

impl Part {
    fn update_root(
        &mut self,
        scene: &Scene,
        item: &Item,
        initial: Frame,
        target: Frame,
        multiple: bool,
    ) {
        let parent = item.parent.map(|index| Frame::world(&scene.items[index]));
        self.world = Frame::world(item);
        self.local = Frame::local(item);
        if target.transform != initial.transform {
            let turn = target.transform.compose(initial.transform.inverse());
            self.world.transform = turn.compose(item.transform);
            self.local.transform = parent.map_or(self.world.transform, |frame| {
                frame.transform.inverse().compose(self.world.transform)
            });
            if multiple {
                let (x, y) = turn.point(initial.bounds, item.bounds.center());
                self.world.bounds.x = x - item.bounds.width / 2.;
                self.world.bounds.y = y - item.bounds.height / 2.;
            }
        } else if multiple {
            self.world.bounds = scaled(self.world, initial.bounds, target.bounds);
        } else {
            self.world.bounds = target.bounds;
        }
        let mut local = local_preview(item, scene, self.world.bounds);
        if item.managed(scene)
            && let Some(parent) = parent
        {
            local.x = item.layer.bounds.x;
            local.y = item.layer.bounds.y;
            self.local.bounds = local;
            self.world = parent.child(self.local);
        } else {
            self.local.bounds = local;
        }
    }

    fn fields(&self, item: &Item) -> Properties {
        let old = item.layer.bounds;
        let new = self.local.bounds;
        let changed =
            |before: f32, after: f32| (before.to_bits() != after.to_bits()).then_some(after);
        Properties {
            x: changed(old.x, new.x),
            y: changed(old.y, new.y),
            width: changed(old.width, new.width),
            height: changed(old.height, new.height),
            transform: (self.local.transform != item.layer.transform)
                .then_some(self.local.transform),
            ..Properties::default()
        }
    }
}
