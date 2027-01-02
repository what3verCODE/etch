//! Pointer-only changes of containing board. All geometry is previewed in page axes.
use super::{
    Canvas, FlexDrop, Frame, Gesture, LayoutDrop, enclosing_board, local_preview, move_by,
};
use eframe::egui::{Pos2, Rect, Vec2, vec2};
use etch_core::{
    document::{Bounds, Document, Kind, Page},
    edit::{Operation, Properties},
    scene::{Camera, Item, Scene},
};

#[derive(Default)]
enum Destination {
    #[default]
    Original,
    Transfer(String),
    Flow {
        parent: String,
        slot: LayoutDrop,
    },
    Forbidden,
}

struct Copies {
    page: String,
    items: Vec<Item>,
}

pub struct Relocation {
    roots: Vec<usize>,
    copies: Option<Copies>,
    destination: Destination,
    click: Option<String>,
    clipped: Option<Vec<usize>>,
    press: Option<(Camera, Pos2, Pos2)>,
}

pub(super) fn constrained(mut delta: Vec2, shift: bool) -> Vec2 {
    if shift {
        if delta.x.abs() > delta.y.abs() {
            delta.y = 0.;
        } else {
            delta.x = 0.;
        }
    }
    delta
}

/// Защищает структуру компонентов и составных фигур от локальной перестановки детей.
pub fn protected(scene: &Scene, item: &Item) -> bool {
    std::iter::successors(Some(item), |current| {
        current.parent.map(|p| &scene.items[p])
    })
    .any(|layer| !layer.layer.component.is_none() || !layer.layer.combination.is_plain())
}

impl Relocation {
    pub(super) fn new(scene: &Scene, ids: &[String], click: Option<String>) -> Option<Box<Self>> {
        let mut roots = ids
            .iter()
            .filter_map(|id| scene.index_of(id))
            .collect::<Vec<_>>();
        let source = scene.items[*roots.first()?].parent;
        if roots.iter().any(|&i| scene.items[i].managed(scene))
            && (source.is_none_or(|p| protected(scene, &scene.items[p]))
                || roots.iter().any(|&i| {
                    scene.items[i].parent != source || scene.items[i].layer.item.absolute
                }))
        {
            return None;
        }
        roots.sort_unstable();
        Some(Box::new(Self {
            roots,
            copies: None,
            destination: Destination::Original,
            click,
            clipped: None,
            press: None,
        }))
    }

    pub fn contains(&self, scene: &Scene, item: &Item) -> bool {
        std::iter::successors(scene.index_of(&item.layer.id), |&index| {
            scene.items[index].parent
        })
        .any(|index| self.roots.binary_search(&index).is_ok())
    }

    pub fn target(&self) -> Option<&str> {
        match &self.destination {
            Destination::Transfer(id) | Destination::Flow { parent: id, .. } => Some(id),
            _ => None,
        }
    }

    /// Показываем черту между соседями в потоке или рамку целевой ячейки.
    pub(crate) const fn slot(&self) -> Option<&LayoutDrop> {
        match &self.destination {
            Destination::Flow { slot, .. } => Some(slot),
            _ => None,
        }
    }

    pub(super) fn click(&self) -> Option<&str> {
        self.click.as_deref()
    }

    // Reproject from the first press so wheel zoom, panning and sidebar
    // resizing cannot shift the grabbed point or accumulate rounding errors.
    fn origin(&mut self, camera: Camera, offset: Pos2, start: Pos2) -> Pos2 {
        let (initial, origin, pointer) = *self.press.get_or_insert((camera, offset, start));
        if initial == camera && origin == offset {
            return pointer;
        }
        let local = pointer - origin;
        let (x, y) = initial.world(local.x, local.y);
        offset + vec2(x - camera.x, y - camera.y) * camera.zoom
    }

    // Completely clipped children are absent from the spatial index. Discover
    // these only once on crossing a board, and only inside the lifted subtrees.
    fn reveal_children(&mut self, scene: &Scene) {
        self.clipped.get_or_insert_with(|| {
            let mut clipped = Vec::new();
            for &root in &self.roots {
                let layer = &scene.items[root];
                if layer.clip_parent.is_none() {
                    continue;
                }
                for (offset, item) in scene.items[root + 1..].iter().enumerate() {
                    if item.depth <= layer.depth {
                        break;
                    }
                    if !item.hidden() && item.visible_bounds.is_none() {
                        clipped.push(root + 1 + offset);
                    }
                }
            }
            clipped
        });
    }

    fn destination(&self, scene: &Scene, page: &Page, point: (f32, f32)) -> Destination {
        let mut blocked = false;
        let source = &scene.items[self.roots[0]];
        let flow = source.parent.filter(|_| source.managed(scene));
        let board = scene
            .visible(Bounds::new(point.0, point.1, 0., 0.))
            .into_iter()
            .rev()
            .find(|item| {
                if !matches!(item.layer.kind, Kind::Board { .. })
                    || self.contains(scene, item)
                    || flow.is_some_and(|p| item.parent == Some(p))
                    || !item.contains(scene, point)
                {
                    return false;
                }
                blocked |= item.locked;
                !item.locked
            });
        // Над чужим экземпляром копия остаётся на содержащей доске. Внутреннюю структуру экземпляра определяет оригинал.
        let board = if self.copying() {
            board.and_then(|candidate| {
                std::iter::successors(Some(candidate), |item| item.parent.map(|p| &scene.items[p]))
                    .find(|item| {
                        matches!(item.layer.kind, Kind::Board { .. })
                            && item.layer.component.source().is_none()
                    })
            })
        } else {
            board
        };
        if let Some(target) = board
            && !target.layer.layout.is_free()
            && self
                .roots
                .iter()
                .all(|&index| !scene.items[index].layer.item.absolute)
        {
            let parent = source.parent;
            if protected(scene, target)
                || parent.is_some_and(|p| protected(scene, &scene.items[p]))
                || self
                    .roots
                    .iter()
                    .any(|&index| scene.items[index].parent != parent)
            {
                return Destination::Forbidden;
            }
            let items = self.moving(scene);
            if let Some(slot) = LayoutDrop::at(target, point, &items) {
                return Destination::Flow {
                    parent: target.layer.id.clone(),
                    slot,
                };
            }
            return Destination::Forbidden;
        }
        let frame = board.map(|item| item.layer.id.as_str());
        if self
            .roots
            .iter()
            .all(|&index| enclosing_board(scene, &scene.items[index]) == frame)
        {
            return Destination::Original;
        }
        if board.map_or(blocked, |item| {
            !item.layer.layout.is_free() || protected(scene, item)
        }) || self.roots.iter().any(|&index| {
            let item = &scene.items[index];
            item.parent.is_some_and(|p| {
                !scene.items[p].layer.layout.is_free() || protected(scene, &scene.items[p])
            })
        }) {
            return Destination::Forbidden;
        }
        Destination::Transfer(frame.unwrap_or(&page.id).to_owned())
    }

    /// Индекс места дан до удаления выделенных слоёв. Обе части выделения сдвигаем к месту
    /// вставки, начиная с ближайшей, чтобы остальные исходные индексы оставались действительны.
    fn place_in_flex(
        &self,
        scene: &Scene,
        target: &str,
        slot: &FlexDrop,
        delta: Vec2,
    ) -> Vec<Operation> {
        let Some(parent) = scene.get(target) else {
            return Vec::new();
        };
        let mut items = self.moving(scene);
        items.sort_unstable_by_key(|item| item.index);
        let mut operations = Vec::with_capacity(items.len());
        if items[0].parent == scene.index_of(target) {
            let split = items.partition_point(|item| item.index < slot.index);
            // Копии вставлены сразу за оригиналами. Выбранные оригиналы сохраняют места перед зазором.
            let start = if self.copying() {
                slot.index
            } else {
                slot.index - split
            };
            for k in (0..split).rev().chain(split..items.len()) {
                let item = items[k];
                let index = start + k;
                let previous = if self.copying() {
                    item.index + k + 1
                } else {
                    item.index
                };
                if previous != index {
                    operations.push(Operation::Reorder {
                        id: item.layer.id.clone(),
                        index,
                    });
                }
            }
        } else {
            for (offset, item) in items.into_iter().enumerate() {
                let (x, y) = item.bounds.center();
                reparent(
                    &mut operations,
                    item,
                    Some(parent),
                    target,
                    Some(slot.index + offset),
                    (x + delta.x, y + delta.y),
                );
            }
        }
        operations
    }

    /// План копирования создаёт ID единожды. В раскладке это новые слои, поэтому исходные ячейки остаются занятыми.
    fn start_copy(&mut self, scene: &Scene, page: &Page) {
        let items = self
            .roots
            .iter()
            .map(|&index| {
                let mut item = scene.items[index].clone();
                std::sync::Arc::make_mut(&mut item.layer).id = etch_core::document::new_id();
                item
            })
            .collect();
        self.copies = Some(Copies {
            page: page.id.clone(),
            items,
        });
    }

    pub const fn copying(&self) -> bool {
        self.copies.is_some()
    }

    pub fn duplicate_selection(&self, scene: &Scene) -> Option<(String, Vec<String>)> {
        let copies = self.copies.as_ref()?;
        let source = scene.items[self.roots[0]].layer.id.clone();
        let ids = copies
            .items
            .iter()
            .map(|item| item.layer.id.clone())
            .collect();
        Some((source, ids))
    }

    fn moving<'a>(&'a self, scene: &'a Scene) -> Vec<&'a Item> {
        self.copies.as_ref().map_or_else(
            || self.roots.iter().map(|&i| &scene.items[i]).collect(),
            |copies| copies.items.iter().collect(),
        )
    }

    /// Совпадающие смещения в локальных осях всех родителей помещаются прямо в команду дублирования.
    pub(super) fn operations(
        &self,
        scene: &Scene,
        ids: &[String],
        delta: Vec2,
        document: &Document,
    ) -> Vec<Operation> {
        let Some(copies) = &self.copies else {
            return self.placements(scene, ids, delta, document);
        };
        if matches!(self.destination, Destination::Forbidden) {
            return Vec::new();
        }
        let first = &copies.items[0];
        let direct = matches!(self.destination, Destination::Original)
            && copies.items.iter().all(|item| item.parent == first.parent);
        let (dx, dy) = if direct {
            super::local_delta(scene, first.parent, delta.x, delta.y)
        } else {
            (0., 0.)
        };
        let links = self
            .roots
            .iter()
            .zip(&copies.items)
            .map(|(&i, copy)| (scene.items[i].layer.id.clone(), copy.layer.id.clone()))
            .collect();
        let mut operations = vec![Operation::DuplicateLayers {
            page: copies.page.clone(),
            copies: links,
            dx,
            dy,
        }];
        if !direct {
            operations.extend(self.placements(scene, ids, delta, document));
        }
        operations
    }

    fn placements(
        &self,
        scene: &Scene,
        ids: &[String],
        delta: Vec2,
        document: &Document,
    ) -> Vec<Operation> {
        let target = match &self.destination {
            Destination::Original => {
                if self.roots.iter().any(|&i| scene.items[i].managed(scene)) {
                    return Vec::new();
                }
                if let Some(copies) = &self.copies {
                    return copies
                        .items
                        .iter()
                        .map(|item| move_item(scene, item, delta))
                        .collect();
                }
                return ids
                    .iter()
                    .map(|id| move_by(scene, id.clone(), delta.x, delta.y))
                    .collect();
            }
            Destination::Forbidden => return Vec::new(),
            Destination::Transfer(target) => target,
            Destination::Flow { parent, slot } => {
                if let LayoutDrop::Flex(flex) = slot {
                    return self.place_in_flex(scene, parent, flex, delta);
                }
                let mut operations = Vec::new();
                for item in self.moving(scene) {
                    if item.parent != scene.index_of(parent) {
                        let (x, y) = item.bounds.center();
                        reparent(
                            &mut operations,
                            item,
                            scene.get(parent),
                            parent,
                            None,
                            (x + delta.x, y + delta.y),
                        );
                    }
                }
                if let LayoutDrop::Grid { shifts, .. } = slot {
                    shifts.apply(&mut operations, document);
                }
                return operations;
            }
        };
        let mut operations = Vec::with_capacity(ids.len());
        let parent = scene.get(target);
        for item in self.moving(scene) {
            if enclosing_board(scene, item) == parent.map(|board| board.layer.id.as_str()) {
                operations.push(move_item(scene, item, delta));
            } else {
                let (x, y) = item.bounds.center();
                reparent(
                    &mut operations,
                    item,
                    parent,
                    target,
                    None,
                    (x + delta.x, y + delta.y),
                );
            }
        }
        operations
    }
}

fn move_item(scene: &Scene, item: &Item, delta: Vec2) -> Operation {
    let (dx, dy) = super::local_delta(scene, item.parent, delta.x, delta.y);
    Operation::Move {
        id: item.layer.id.clone(),
        dx,
        dy,
    }
}

// Both the layer tree and the canvas preserve the two world axes, including
// reflection, by removing the new parent's transform exactly once.
fn placed(item: &Item, parent: Option<&Item>, center: (f32, f32)) -> Frame {
    let (x, y) = parent.map_or(center, |p| p.local(center));
    let mut bounds = item.bounds;
    bounds.x = x - bounds.width / 2.;
    bounds.y = y - bounds.height / 2.;
    Frame {
        bounds,
        transform: parent.map_or(item.transform, |p| {
            p.transform.inverse().compose(item.transform)
        }),
    }
}

pub fn reparent(
    ops: &mut Vec<Operation>,
    item: &Item,
    parent: Option<&Item>,
    fallback: &str,
    index: Option<usize>,
    center: (f32, f32),
) {
    let Frame { bounds, transform } = placed(item, parent, center);
    ops.push(Operation::Reparent {
        id: item.layer.id.clone(),
        parent: parent.map_or(fallback, |p| &p.layer.id).to_owned(),
        index,
        x: bounds.x,
        y: bounds.y,
    });
    if transform != item.layer.transform {
        ops.push(Operation::set(
            item.layer.id.clone(),
            Properties {
                transform: Some(transform),
                ..Properties::default()
            },
        ));
    }
}

impl Canvas {
    // Pointer moves cache scene indices. Once a new scene arrives, keeping the
    // old preview until the write receipt would move an unrelated sibling.
    pub fn discard_move_preview(&mut self) {
        if matches!(
            self.pending,
            Some(Gesture::Move {
                relocation: Some(_),
                ..
            })
        ) {
            self.pending = None;
        }
    }

    // Query the original space covered by the translated viewport. A group can
    // bring children into view which were offscreen at the start of the drag.
    pub fn lifted<'a>(
        &self,
        scene: &'a Scene,
        mut area: Bounds,
        drag: &Relocation,
    ) -> Vec<&'a Item> {
        let roots = drag.roots.iter().filter_map(|&i| scene.items.get(i));
        if roots.clone().all(|item| item.layer.children().is_empty()) {
            return roots.filter(|item| !item.hidden()).collect();
        }
        let Some(Gesture::Move { delta, .. }) = self.gesture.as_ref().or(self.pending.as_ref())
        else {
            return Vec::new();
        };
        area.x -= delta.x;
        area.y -= delta.y;
        let mut layers = scene
            .intersecting(area)
            .filter(|item| drag.contains(scene, item))
            .collect::<Vec<_>>();
        if let Some(extra) = &drag.clipped {
            layers.extend(
                extra
                    .iter()
                    .filter_map(|&index| scene.items.get(index))
                    .filter(|item| item.paint_extent().intersect(area).is_some()),
            );
        }
        layers.sort_unstable_by_key(|item| scene.index_of(&item.layer.id));
        layers
    }

    pub fn local_frame(&self, scene: &Scene, item: &Item) -> Frame {
        let bounds = self.preview(scene, item);
        if let Some(drag) = self.relocation()
            && let Some(id) = drag.target()
            && scene
                .index_of(&item.layer.id)
                .is_some_and(|i| drag.roots.binary_search(&i).is_ok())
        {
            return placed(item, scene.get(id), bounds.center());
        }
        Frame {
            bounds: local_preview(item, scene, bounds),
            transform: self
                .transform_drag()
                .and_then(|d| d.local(item))
                .map_or(item.layer.transform, |frame| frame.transform),
        }
    }

    pub fn relocation(&self) -> Option<&Relocation> {
        let Gesture::Move {
            relocation: Some(drag),
            ..
        } = self.gesture.as_ref().or(self.pending.as_ref())?
        else {
            return None;
        };
        (drag.copying() || drag.target().is_some()).then_some(drag.as_ref())
    }

    pub fn drop_forbidden(&self) -> bool {
        matches!(&self.gesture,Some(Gesture::Move{relocation:Some(drag),..}) if matches!(drag.destination,Destination::Forbidden))
    }

    pub fn retarget(
        &mut self,
        scene: &Scene,
        page: &Page,
        area: Rect,
        pos: Pos2,
        keys: eframe::egui::Modifiers,
        inside: bool,
    ) {
        let Some(Gesture::Move {
            start,
            relocation: Some(drag),
            ..
        }) = &mut self.gesture
        else {
            return;
        };
        *start = drag.origin(self.camera, area.min, *start);
        let offset = pos - *start;
        if keys.alt && !drag.copying() && offset.length() > 10. {
            drag.start_copy(scene, page);
        }
        let displacement = constrained(offset, keys.shift);
        if displacement.length() > 4. {
            drag.click = None;
        }
        drag.destination = if !inside {
            Destination::Forbidden
        } else if !drag.copying() && displacement.length() <= 10. {
            Destination::Original
        } else {
            let offset = (*start - area.min) + displacement;
            drag.destination(scene, page, self.camera.world(offset.x, offset.y))
        };
        if drag.target().is_some() || drag.copying() {
            drag.reveal_children(scene);
        }
    }
}
