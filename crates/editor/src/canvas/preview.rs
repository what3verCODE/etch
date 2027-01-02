//! Положение соседей и вложенных слоёв в предварительной раскладке.
use super::Frame;
use etch_core::{
    document::{Bounds, Kind, Layer},
    scene::{Item, Scene},
};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(super) struct FlowPreview {
    frames: HashMap<String, (Bounds, Arc<Layer>)>,
}

impl FlowPreview {
    /// Каждое движение указателя вычисляется от исходной геометрии.
    pub fn clear(&mut self) {
        self.frames.clear();
    }

    /// Неизменившиеся слои за пределами пересчитанной ветви сохраняют исходную геометрию.
    pub fn bounds(&self, item: &Item) -> Option<Bounds> {
        self.frames.get(&item.layer.id).map(|(bounds, _)| *bounds)
    }

    /// Разрывы строк и базовые линии принадлежат расчётному слою и обновляются вместе с рамкой.
    pub fn layer<'a>(&'a self, item: &'a Item) -> &'a Layer {
        self.frames
            .get(&item.layer.id)
            .map_or(&item.layer, |(_, layer)| layer)
    }

    /// Поднимается от изменённого слоя к корню потока, учитывая новую ширину или высоту Hug.
    pub fn arrange<'a>(
        &mut self,
        scene: &'a Scene,
        mut item: &'a Item,
        mut layer: Layer,
    ) -> Result<Arc<Layer>, String> {
        let requested = &item.layer.id;
        while item.managed(scene) {
            let Some(parent) = item.parent.map(|index| &scene.items[index]) else {
                break;
            };
            let mut board = (*parent.layer).clone();
            let Kind::Board { children } = &mut board.kind else {
                return Err("Для автораскладки требуется доска".into());
            };
            let slot = children
                .get_mut(item.index)
                .ok_or("Изменился порядок слоёв")?;
            *slot = Arc::new(layer);
            layer = board.preview_layout()?;
            item = parent;
        }
        let local = Frame {
            bounds: layer.bounds,
            transform: layer.transform,
        };
        let frame = item.parent.map_or(local, |index| {
            Frame::world(&scene.items[index]).child(local)
        });
        self.record(frame, &Arc::new(layer));
        self.frames
            .get(requested)
            .map(|(_, layer)| Arc::clone(layer))
            .ok_or_else(|| "Изменился порядок слоёв".into())
    }

    /// После расчёта родителя дочерние координаты переводятся в оси страницы ровно один раз.
    pub fn record(&mut self, frame: Frame, layer: &Arc<Layer>) {
        self.frames
            .insert(layer.id.clone(), (frame.bounds, Arc::clone(layer)));
        for child in layer.children() {
            let local = Frame {
                bounds: child.bounds,
                transform: child.transform,
            };
            self.record(frame.child(local), child);
        }
    }
}
