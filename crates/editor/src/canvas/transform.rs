use super::{Canvas, Frame, Handle, handles::rotation, local_preview, preview::FlowPreview};
use eframe::egui::{Modifiers, Pos2, Rect};
use etch_core::{
    document::{Bounds, Layer},
    edit::{Operation, Properties},
    layout::Sizing,
    media::Fit,
    protocol::Snapshot,
    scene::{Item, Scene},
    tokens::Slot,
    transform::Transform,
};
use std::collections::HashMap;

pub struct Drag {
    pub base: u64,
    pub handle: Handle,
    pub frame: Frame,
    initial: Frame,
    start: Pos2,
    center: Pos2,
    uniform: bool,
    scale_content: bool,
    multiple: bool,
    images: Vec<ImageWindow>,
    parts: Vec<Part>,
    by_id: HashMap<String, usize>,
    layouts: Vec<String>,
    pub(super) flow: FlowPreview,
}

/// Положение картинки до начала изменения рамки, в неповёрнутых осях слоя.
struct ImageWindow {
    index: usize,
    fit: Option<Fit>,
    frame: Bounds,
    keep: bool,
}

impl ImageWindow {
    /// При заполнении сохраняется само окно, при вписывании — занятая пикселями часть.
    fn new(item: &Item, state: &Snapshot, index: usize, (asset, fit): (&str, Fit)) -> Option<Self> {
        let frame = match fit {
            Fit::Contain | Fit::Crop(_) => {
                state.document.images.get(asset)?.frame(item.bounds, fit)
            }
            Fit::Cover | Fit::Stretch | Fit::Window { .. } => fit.destination(item.bounds),
        };
        Some(Self {
            index,
            fit: None,
            frame,
            keep: matches!(
                fit,
                Fit::Cover
                    | Fit::Window {
                        keep_aspect_ratio: true,
                        ..
                    }
            ),
        })
    }

    /// Возвращает координаты исходного фото в новой рамке, в том числе после поворота или отражения.
    fn crop(&self, before: Frame, after: Frame) -> Result<Fit, String> {
        let (x, y) = before.bounds.center();
        let (cx, cy) = after.bounds.center();
        let (dx, dy) = before.transform.inverse().vector((cx - x, cy - y));
        let shift_x = (before.bounds.width - after.bounds.width).mul_add(0.5, dx);
        let shift_y = (before.bounds.height - after.bounds.height).mul_add(0.5, dy);
        let relative = Bounds::new(
            (self.frame.x - before.bounds.x - shift_x) / after.bounds.width,
            (self.frame.y - before.bounds.y - shift_y) / after.bounds.height,
            self.frame.width / after.bounds.width,
            self.frame.height / after.bounds.height,
        );
        Fit::window(relative, self.keep)
            .map_err(|_| "Слишком большая разница размеров изображения и рамки".into())
    }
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

impl Drag {
    pub fn begin(
        canvas: &Canvas,
        scene: &Scene,
        area: Rect,
        start: Pos2,
        frame: Frame,
        handle: Handle,
        state: &Snapshot,
    ) -> Result<Self, &'static str> {
        let mut drag = Self {
            base: state.revision,
            handle,
            frame,
            initial: frame,
            start,
            center: canvas.screen(area, frame.bounds).center(),
            uniform: false,
            scale_content: canvas.scale_content && matches!(handle, Handle::Resize(_)),
            multiple: canvas.selection.len() > 1,
            images: Vec::new(),
            parts: Vec::new(),
            by_id: HashMap::new(),
            layouts: Vec::new(),
            flow: FlowPreview::default(),
        };
        for item in canvas.root_items(scene) {
            drag.include(item)?;
            if matches!(handle, Handle::Resize(_)) {
                if !drag.multiple {
                    drag.images = item
                        .layer
                        .paint_images()
                        .enumerate()
                        .filter_map(|(index, paint)| ImageWindow::new(item, state, index, paint?))
                        .collect();
                }
                if !drag.scale_content {
                    layout_roots(&item.layer, &mut drag.layouts);
                }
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
        if let Some(bounds) = self.flow.bounds(item) {
            return Frame {
                bounds,
                transform: item.transform,
            };
        }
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
            bounds: item
                .layer
                .within_resized_parent(&parent.layer, frame.bounds),
            transform: item.layer.transform,
        };
        frame.child(local)
    }

    /// Предпросмотр картинки должен совпадать с единственной операцией при отпускании.
    pub fn image_fit(&self, id: &str, index: usize) -> Option<Fit> {
        self.part(id)?;
        self.images.iter().find(|image| image.index == index)?.fit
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
                keys.shift |= self.uniform || self.scale_content;
                let mut delta = (point - self.start) / zoom;
                // В режиме K Alt меняет начало отсчёта на центр, но не удваивает приращение.
                if self.scale_content && keys.alt {
                    delta *= 0.5;
                }
                let mut next = self.initial.resized(side, delta, keys, snap);
                if self.scale_content
                    && keys.alt
                    && snap
                    && next != self.initial
                    && next.transform.is_identity()
                {
                    next.bounds.x = next.bounds.x.round();
                    next.bounds.y = next.bounds.y.round();
                }
                next
            }
        };
        let cropping = keys.command && !self.images.is_empty() && self.initial != frame;
        if self.frame == frame
            && self.images.first().is_some_and(|image| image.fit.is_some()) == cropping
        {
            return Ok(());
        }
        self.frame = frame;
        for image in &mut self.images {
            image.fit = None;
        }
        self.flow.clear();
        for part in &mut self.parts {
            let Some(item) = scene.get(&part.id) else {
                continue;
            };
            if self.frame == self.initial {
                part.world = Frame::world(item);
                part.local = Frame::local(item);
            } else {
                part.update_root(scene, item, self.initial, self.frame, self.multiple);
                if cropping {
                    for image in &mut self.images {
                        image.fit = Some(image.crop(self.initial, part.world)?);
                    }
                }
            }
        }
        if self.scale_content {
            return self.preview_scale(scene);
        }
        if !self.multiple
            && matches!(self.handle, Handle::Resize(_))
            && let Some(part) = self.parts.first()
            && let Some(item) = scene.get(&part.id)
            && item.managed(scene)
        {
            let resized = resize_preview(item, part.local.bounds)?;
            self.flow.arrange(scene, item, resized)?;
            if let Some(bounds) = self.flow.bounds(item) {
                self.frame.bounds = bounds;
            }
            return Ok(());
        }
        for id in &self.layouts {
            let item = scene
                .get(id)
                .ok_or_else(|| format!("Доска {id} уже удалена"))?;
            let frame = self.world(scene, item);
            let bounds = frame.bounds;
            if bounds.width.to_bits() != item.bounds.width.to_bits()
                || bounds.height.to_bits() != item.bounds.height.to_bits()
            {
                let preview = resize_preview(item, bounds)?;
                self.flow.record(frame, &std::sync::Arc::new(preview));
            }
        }
        Ok(())
    }

    fn preview_scale(&mut self, scene: &Scene) -> Result<(), String> {
        if self.frame == self.initial {
            return Ok(());
        }
        for part in &self.parts {
            let item = scene.get(&part.id).ok_or("Слой уже удалён")?;
            let factor = part.local.bounds.width / item.layer.bounds.width;
            let mut scaled = item.layer.preview_scale(factor)?;
            scaled.bounds = part.local.bounds;
            if item.managed(scene) {
                self.flow.arrange(scene, item, scaled)?;
                if let Some(bounds) = self.flow.bounds(item) {
                    self.frame.bounds = bounds;
                }
            } else {
                self.flow.record(part.world, &std::sync::Arc::new(scaled));
            }
        }
        Ok(())
    }

    /// Фиксирует окна всех фотографий при изменении рамки или пропорциональном масштабе.
    fn apply_crops(&self, layer: &Layer, fields: &mut Properties) {
        for image in &self.images {
            if let Some(fit) = image.fit {
                if image.index == 0 {
                    fields.fit = Some(fit);
                } else if let Some(photo) = fields
                    .additional_fills
                    .get_or_insert_with(|| layer.additional_fills.clone())
                    .get_mut(image.index - 1)
                    .and_then(|fill| fill.image.as_mut())
                {
                    photo.fit = fit;
                }
            }
        }
    }

    fn scale_operations(&self, scene: &Scene) -> Vec<Operation> {
        let mut operations = Vec::new();
        for part in &self.parts {
            let Some(item) = scene.get(&part.id) else {
                return Vec::new();
            };
            let fields = part.fields(item);
            if fields.width.is_none() && fields.height.is_none() {
                continue;
            }
            operations.push(Operation::Scale {
                id: part.id.clone(),
                factor: part.local.bounds.width / item.layer.bounds.width,
                x: fields.x,
                y: fields.y,
            });
            let mut crops = Properties::default();
            self.apply_crops(&item.layer, &mut crops);
            if crops.fit.is_some() || crops.additional_fills.is_some() {
                operations.push(Operation::set(part.id.clone(), crops));
            }
        }
        operations
    }

    pub fn operations(&self, scene: &Scene) -> Vec<Operation> {
        if self.scale_content {
            return self.scale_operations(scene);
        }
        self.parts
            .iter()
            .filter_map(|part| {
                let item = scene.get(&part.id)?;
                let mut fields = part.fields(item);
                self.apply_crops(&item.layer, &mut fields);
                (fields != Properties::default()).then(|| Operation::set(part.id.clone(), fields))
            })
            .collect()
    }
}

/// Редактирование рамки фиксирует только действительно изменённые оси.
fn resize_preview(item: &Item, bounds: Bounds) -> Result<Layer, String> {
    let mut layer = (*item.layer).clone();
    if item.bounds.width.to_bits() != bounds.width.to_bits() {
        layer.item.width = Sizing::Fixed;
    }
    if item.bounds.height.to_bits() != bounds.height.to_bits() {
        layer.item.height = Sizing::Fixed;
    }
    layer.preview_resize(bounds.width, bounds.height)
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
