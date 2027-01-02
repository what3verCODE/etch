//! Only data about selected subtrees crosses the clipboard boundary. Operations are local.
use super::images;
use crate::worker::View;
use etch_core::{
    document::{Bounds, Kind, Layer, Page, new_id, valid_id},
    edit::Operation,
    scene::{Item, Scene},
    transfer::Links,
    transform::Transform,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

pub(super) const MARKER: &str = "ETCH-LAYERS/";
const PREFIX: &str = "ETCH-LAYERS/1\n";
pub(super) const LIMIT: usize = 32 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Packet {
    document: String,
    page: String,
    roots: Vec<Root>,
    images: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Root {
    layer: Arc<Layer>,
    parent: String,
    world: Bounds,
    transform: Transform,
}

pub(super) struct Paste {
    pub operations: Vec<Operation>,
    pub ids: Vec<String>,
    pub detached: bool,
}

impl Packet {
    pub fn capture(view: &View, page: &Page, scene: &Scene, selected: &[String]) -> Self {
        let mut order: Vec<_> = selected
            .iter()
            .filter_map(|id| scene.index_of(id))
            .collect();
        order.sort_unstable();
        order.dedup();
        let roots = order
            .into_iter()
            .map(|pos| {
                let item = &scene.items[pos];
                Root {
                    parent: item
                        .parent
                        .map_or(&page.id, |i| &scene.items[i].layer.id)
                        .clone(),
                    world: item.bounds,
                    transform: item.transform,
                    layer: Arc::clone(&item.layer),
                }
            })
            .collect();
        Self {
            document: view.state.document.id.clone(),
            page: page.id.clone(),
            roots,
            images: BTreeMap::new(),
        }
    }

    pub fn encode(mut self, view: &View) -> Result<String, String> {
        let assets = images::assets(self.roots.iter().map(|root| root.layer.as_ref()));
        for id in assets {
            let image = view
                .state
                .document
                .images
                .get(id)
                .ok_or("Недостающее изображение")?;
            self.images
                .insert(id.to_owned(), image.encoded().to_owned());
        }
        let mut text = PREFIX.to_owned();
        text.push_str(&serde_json::to_string(&self).map_err(|why| why.to_string())?);
        if text.len() > LIMIT {
            return Err("Выделение превышает 32 МиБ".to_owned());
        }
        Ok(text)
    }

    pub fn decode(text: &str) -> Result<Self, String> {
        if text.len() > LIMIT {
            return Err("Выделение превышает 32 МиБ".to_owned());
        }
        let json = text
            .strip_prefix(PREFIX)
            .ok_or("Неизвестная версия данных Etch")?;
        let packet: Self =
            serde_json::from_str(json).map_err(|why| format!("Повреждены данные Etch: {why}"))?;
        if !valid_id(&packet.document)
            || !valid_id(&packet.page)
            || !(1..=4096).contains(&packet.roots.len())
            || packet.roots.iter().any(|root| {
                !valid_id(&root.parent)
                    || !root.world.valid()
                    || root.transform.rotation.abs() > 360_000.
            })
        {
            return Err("Повреждено выделение Etch".to_owned());
        }
        let mut seen = HashSet::from([packet.document.as_str(), packet.page.as_str()]);
        for root in &packet.roots {
            check_layer(&root.layer, &mut seen, 1)?;
        }
        let assets = images::assets(packet.roots.iter().map(|root| root.layer.as_ref()));
        if !assets
            .into_iter()
            .eq(packet.images.keys().map(String::as_str))
        {
            return Err("Список изображений не соответствует выделению".into());
        }
        Ok(packet)
    }

    pub fn place(
        mut self,
        view: &View,
        page: &Page,
        scene: &Scene,
        target: Target,
    ) -> Result<Paste, String> {
        let same = self.document == view.state.document.id;
        let mut operations = Vec::new();
        let images = images::restore(&self.images, &view.state.document, &mut operations)?;
        let placement = Placement::new(&self, view, page, scene, &target)?;
        let slot = placement.as_ref().and_then(|next| next.index);
        for root in &mut self.roots {
            if let Some(next) = &placement {
                next.place(root, page);
            } else {
                let layer = Arc::make_mut(&mut root.layer);
                layer.bounds.x += 16.;
                layer.bounds.y += 16.;
            }
        }
        let screens = self
            .roots
            .iter()
            .flat_map(|root| etch_core::prototype::boards(std::slice::from_ref(&root.layer)))
            .map(|board| (board.id.clone(), new_id()))
            .collect();
        let mut links = Links {
            document: &view.state.document,
            components: &view.components,
            tokens: &view.tokens,
            page: &page.id,
            same,
            screens,
            images,
            detached: false,
        };
        let mut ids = Vec::new();
        links.rewrite_all(self.roots.iter_mut().map(|root| &mut root.layer));
        for (offset, root) in self.roots.into_iter().enumerate() {
            ids.push(root.layer.id.clone());
            operations.push(Operation::Insert {
                parent: root.parent,
                index: slot.map(|index| index + offset),
                layer: root.layer,
            });
        }
        // Удаляем только выбранную в этом окне цель в той же операции, что и вставку.
        if let Target::Replace(id) = target {
            operations.push(Operation::Delete { id });
        }
        Ok(Paste {
            ids,
            operations,
            detached: links.detached,
        })
    }
}

fn check_layer<'a>(layer: &'a Layer, seen: &mut HashSet<&'a str>, depth: u8) -> Result<(), String> {
    if depth > 24
        || !valid_id(&layer.id)
        || !seen.insert(&layer.id)
        || !layer.bounds.valid()
        || !(-360_000.0..=360_000.).contains(&layer.transform.rotation)
    {
        return Err("Повреждён слой в буфере обмена".into());
    }
    for child in layer.children() {
        check_layer(child, seen, depth + 1)?;
    }
    Ok(())
}

pub(super) enum Target {
    At {
        selected: Option<String>,
        point: (f32, f32),
    },
    Replace(String),
}

struct Placement<'a> {
    board: Option<&'a Item>,
    offset: (f32, f32),
    index: Option<usize>,
}

impl<'a> Placement<'a> {
    /// При замене центр всей вставляемой группы совмещается с центром выбранного слоя.
    fn new(
        packet: &Packet,
        view: &View,
        page: &Page,
        scene: &'a Scene,
        target: &Target,
    ) -> Result<Option<Self>, String> {
        let (board, (x, y), index) = match target {
            Target::Replace(id) => {
                let item = scene
                    .get(id)
                    .filter(|item| !item.locked)
                    .ok_or("Выбранный слой нельзя заменить")?;
                let parent = item.parent.map(|i| &scene.items[i]);
                let siblings = parent.map_or(page.layers.as_slice(), |p| p.layer.children());
                let index = siblings
                    .iter()
                    .position(|layer| &layer.id == id)
                    .ok_or("Выбранный слой не найден в родительской группе")?;
                (parent, item.bounds.center(), Some(index))
            }
            Target::At { selected, point } => {
                let same = packet.document == view.state.document.id && packet.page == page.id;
                let selected = selected
                    .as_deref()
                    .and_then(|id| scene.get(id))
                    .filter(|item| {
                        !same
                            || !packet
                                .roots
                                .iter()
                                .any(|root| root.layer.id == item.layer.id)
                    });
                if selected.is_none()
                    && same
                    && packet.roots.iter().all(|root| {
                        root.parent == page.id
                            || scene.get(&root.parent).is_some_and(|item| {
                                !item.locked
                                    && matches!(
                                        item.layer.kind,
                                        Kind::Board { .. } | Kind::Group { .. }
                                    )
                            })
                    })
                {
                    return Ok(None);
                }
                let board = selected.or_else(|| {
                    let screens = packet.roots.iter().any(|root| {
                        root.parent == packet.page && matches!(root.layer.kind, Kind::Board { .. })
                    });
                    if screens {
                        None
                    } else {
                        crate::canvas::containing_board(scene, *point)
                    }
                });
                let center = selected.map_or(*point, |item| item.bounds.center());
                (board, center, None)
            }
        };
        let (cx, cy) = packet
            .roots
            .iter()
            .map(|root| root.transform.extent(root.world))
            .reduce(Bounds::union)
            .ok_or("В буфере обмена нет слоёв")?
            .center();
        Ok(Some(Self {
            board,
            offset: (x - cx, y - cy),
            index,
        }))
    }

    fn place(&self, root: &mut Root, page: &Page) {
        let (cx, cy) = root.world.center();
        let point = (cx + self.offset.0, cy + self.offset.1);
        let (x, y) = self.board.map_or(point, |board| board.local(point));
        let next = Arc::make_mut(&mut root.layer);
        next.bounds.x = x - root.world.width / 2.;
        next.bounds.y = y - root.world.height / 2.;
        next.transform = self.board.map_or(root.transform, |board| {
            board.transform.inverse().compose(root.transform)
        });
        root.parent
            .clone_from(self.board.map_or(&page.id, |board| &board.layer.id));
    }
}
