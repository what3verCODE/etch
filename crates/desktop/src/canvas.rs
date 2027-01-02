mod flex;
pub mod grid;
pub mod grid_edit;
mod handles;
mod picking;
mod placement;
mod preview;
mod relocation;
mod snapping;
pub mod spacing;
mod transform;

use eframe::egui::{Modifiers, Pos2, Rect, Vec2, vec2};
use etch_core::{
    document::{Bounds, Document, Guide, Kind},
    edit::Operation,
    scene::{Camera, Item, Scene},
};
pub use flex::FlexDrop;
pub use handles::{Frame, Handle};
pub use picking::{MAX_SELECTION, TOO_MANY, selectable};
pub use placement::LayoutDrop;
pub use relocation::{Relocation, protected, reparent};
pub use snapping::{Feedback, Hint, Snapping};
use std::collections::HashSet;
pub use transform::Drag;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    #[default]
    Move,
    Board,
    Rectangle,
    Ellipse,
    Line,
    Arrow,
    Pen,
    Pencil,
    Text,
    Comment,
    Pan,
}

impl Tool {
    pub const fn is_line(self) -> bool {
        matches!(self, Self::Line | Self::Arrow)
    }
}

#[derive(Default)]
pub struct Canvas {
    pub camera: Camera,
    pub selection: Vec<String>,
    pub scale_content: bool,
    pub tool: Tool,
    pub gesture: Option<Gesture>,
    pub pending: Option<Gesture>,
    pub path: Option<crate::pen::Mode>,
    pub grid: Option<Box<grid_edit::GridEditor>>,
}

pub enum Gesture {
    Guide {
        base: u64,
        guide: Guide,
        start: Pos2,
    },
    Move {
        start: Pos2,
        delta: Vec2,
        feedback: Feedback,
        base: u64,
        ids: Vec<String>,
        relocation: Option<Box<Relocation>>,
    },
    Pan {
        last: Pos2,
    },
    Draw {
        start: Pos2,
        rect: Rect,
        base: u64,
        parent: String,
    },
    Area {
        start: Pos2,
        current: Pos2,
    },
    Transform(Box<Drag>),
    Spacing(Box<spacing::Spacing>),
}

/// Выровненная рамка сохраняет точку нажатия в углу или в центре при Alt.
fn drawing_rect(start: Pos2, point: Pos2, keys: Modifiers) -> Rect {
    let end = if keys.shift {
        let delta = point - start;
        let side = delta.x.abs().max(delta.y.abs());
        // При движении строго по оси Penpot достраивает квадрат вверх или влево.
        let offset = |d: f32| if d > 0. { side } else { -side };
        start + vec2(offset(delta.x), offset(delta.y))
    } else {
        point
    };
    let corner = if keys.alt {
        start - (end - start)
    } else {
        start
    };
    Rect::from_two_pos(corner, end)
}

impl Canvas {
    pub fn selected_board<'a>(&self, scene: &'a Scene) -> Option<&'a Item> {
        let [id] = self.selection.as_slice() else {
            return None;
        };
        scene
            .get(id)
            .filter(|item| !item.locked && matches!(item.layer.kind, Kind::Board { .. }))
    }

    pub fn select(&mut self, id: &str, add: bool) {
        if add && self.selection.iter().any(|s| s == id) {
            self.selection.retain(|s| s != id);
        } else {
            if !add {
                self.selection.clear();
            }
            self.selection.push(id.into());
        }
    }

    pub fn roots(&self, scene: &Scene) -> Vec<String> {
        self.root_items(scene)
            .map(|item| item.layer.id.clone())
            .collect()
    }

    pub fn root_items<'a>(&self, scene: &'a Scene) -> impl Iterator<Item = &'a Item> {
        let selected = membership(&self.selection);
        self.selection
            .iter()
            .filter_map(move |id| scene.get(id))
            .filter(move |item| !item.locked && !has_ancestor(scene, item, &selected))
    }

    pub fn select_area(&mut self, scene: &Scene, area: Bounds) {
        let mut selected: HashSet<_> = self
            .selection
            .iter()
            .filter_map(|id| scene.index_of(id))
            .collect();
        for item in scene.visible(area) {
            let bounds = item.extent();
            if item.locked
                || bounds.x < area.x
                || bounds.y < area.y
                || bounds.x + bounds.width > area.x + area.width
                || bounds.y + bounds.height > area.y + area.height
            {
                continue;
            }
            let mut parent = item.parent;
            while let Some(index) = parent {
                if selected.contains(&index) {
                    break;
                }
                parent = scene.items[index].parent;
            }
            if parent.is_none()
                && let Some(index) = scene.index_of(&item.layer.id)
                && selected.insert(index)
            {
                self.selection.push(item.layer.id.clone());
            }
        }
    }

    pub fn start_move(&mut self, scene: &Scene, id: &str, start: Pos2, add: bool, base: u64) {
        let selected = self.selection.iter().any(|s| s == id);
        if !selected {
            self.select(id, add);
        }
        let click = (selected && add).then(|| id.to_owned());
        let ids = self.roots(scene);
        if let Some(relocation) = Relocation::new(scene, &ids, click) {
            self.gesture = Some(Gesture::Move {
                start,
                delta: Vec2::ZERO,
                feedback: [None; 2],
                base,
                ids,
                relocation: Some(relocation),
            });
        } else if selected && add {
            self.select(id, add);
        }
    }

    pub fn motion(
        &mut self,
        scene: &Scene,
        point: Pos2,
        snapping: Snapping<'_>,
        keys: Modifiers,
    ) -> Result<(), String> {
        let Some(gesture) = &mut self.gesture else {
            return Ok(());
        };
        let keep_snap = matches!(gesture, Gesture::Move { .. })
            || self.scale_content && matches!(gesture, Gesture::Transform(_));
        let snapping = if keys.alt && !keep_snap {
            Snapping::default()
        } else {
            snapping
        };
        match gesture {
            Gesture::Guide { .. } => (),
            Gesture::Pan { last } => {
                let delta = point - *last;
                self.camera.pan(delta.x, delta.y);
                *last = point;
            }
            Gesture::Move {
                start,
                delta,
                ids,
                feedback,
                relocation,
                ..
            } => {
                let copying = relocation.as_deref().is_some_and(Relocation::copying);
                let offset = point - *start;
                let raw = if keys.alt && !copying && offset.length() <= 10. {
                    Vec2::ZERO
                } else {
                    relocation::constrained(offset, keys.shift) / self.camera.zoom
                };
                let target = relocation.as_deref().and_then(Relocation::target);
                (*delta, *feedback) =
                    snapping.translate(scene, ids, raw, self.camera.zoom, target, copying);
            }
            Gesture::Draw { start, rect, .. } => *rect = drawing_rect(*start, point, keys),
            Gesture::Area { current, .. } => *current = point,
            Gesture::Spacing(drag) => drag.motion(scene, point, self.camera.zoom, keys)?,
            Gesture::Transform(drag) => {
                drag.motion(scene, point, self.camera.zoom, keys, snapping.pixels)?;
            }
        }
        Ok(())
    }

    pub fn transform_drag(&self) -> Option<&Drag> {
        match self.gesture.as_ref().or(self.pending.as_ref()) {
            Some(Gesture::Transform(drag)) => Some(drag),
            _ => None,
        }
    }

    pub fn orientation(&self, scene: &Scene, item: &Item) -> etch_core::transform::Transform {
        self.transform_drag()
            .map_or(item.transform, |drag| drag.world(scene, item).transform)
    }

    /// Текст в пересчитанной ветви нужно рисовать со строками из того же кадра, что и рамку.
    pub fn preview_layer<'a>(&'a self, item: &'a Item) -> &'a etch_core::document::Layer {
        match self.gesture.as_ref().or(self.pending.as_ref()) {
            Some(Gesture::Transform(drag)) => drag.flow.layer(item),
            Some(Gesture::Spacing(drag)) => drag.flow.layer(item),
            _ => self
                .grid
                .as_ref()
                .map_or(&item.layer, |grid| grid.flow.layer(item)),
        }
    }

    pub fn preview(&self, scene: &Scene, item: &Item) -> Bounds {
        let mut bounds = self
            .grid
            .as_ref()
            .and_then(|grid| grid.flow.bounds(item))
            .unwrap_or(item.bounds);
        match self.gesture.as_ref().or(self.pending.as_ref()) {
            Some(Gesture::Move {
                ids,
                delta,
                relocation,
                ..
            }) if relocation.as_ref().map_or_else(
                || {
                    ids.contains(&item.layer.id)
                        || has_ancestor(scene, item, |id| ids.iter().any(|s| s == id))
                },
                |drag| drag.contains(scene, item),
            ) =>
            {
                bounds.x += delta.x;
                bounds.y += delta.y;
            }
            Some(Gesture::Spacing(drag)) => return drag.bounds(item),
            Some(Gesture::Transform(drag)) => return drag.world(scene, item).bounds,
            _ => (),
        }
        bounds
    }

    pub fn finish(&mut self, scene: &Scene, document: &Document) -> Option<(u64, Vec<Operation>)> {
        let gesture = self.gesture.take()?;
        let change = match &gesture {
            Gesture::Move {
                delta,
                base,
                ids,
                relocation: Some(drag),
                ..
            } => {
                if *delta == Vec2::ZERO && !drag.copying() {
                    if let Some(id) = drag.click() {
                        self.select(id, true);
                    }
                    return None;
                }
                (*base, drag.operations(scene, ids, *delta, document))
            }
            Gesture::Transform(drag) => (drag.base, drag.operations(scene)),
            _ => return None,
        };
        if change.1.is_empty() {
            return None;
        }
        self.pending = Some(gesture);
        Some(change)
    }

    pub fn cancel(&mut self) {
        self.path = None;
        self.grid = None;
        self.gesture = None;
        self.tool = Tool::Move;
    }

    /// У команд подгонки Penpot отступ задан в единицах страницы до масштабирования.
    pub fn fit_bounds(&mut self, viewport: Rect, area: Bounds, padding: f32) {
        let scale = (viewport.width() / padding.mul_add(2., area.width))
            .min(viewport.height() / padding.mul_add(2., area.height));
        let center = viewport.size() / 2.;
        self.camera.zoom_at(center.x, center.y, scale);
        // Для очень больших страниц точкой отсчёта служит левый верхний угол содержимого.
        let fraction = if scale < Camera::MIN_ZOOM { 0. } else { 0.5 };
        self.camera.x = area.width.mul_add(fraction, area.x) - center.x / self.camera.zoom;
        self.camera.y = area.height.mul_add(fraction, area.y) - center.y / self.camera.zoom;
    }

    pub fn fit(&mut self, viewport: Rect, area: Bounds) {
        let width = (viewport.width() - 96.0).max(80.0);
        let height = (viewport.height() - 144.0).max(80.0);
        let zoom = (width / area.width)
            .min(height / area.height)
            .clamp(0.01, 2.0);
        // Fit below the floating toolbar only when it would cover the board.
        // A permanent shift is magnified by a later reset to 100%.
        let top = area.height.mul_add(-zoom, viewport.height()) / 2.;
        let shift = (96. - top).clamp(0., 24.);
        self.camera = Camera {
            x: area.x + (area.width - viewport.width() / zoom) / 2.0,
            y: area.y - (top + shift) / zoom,
            zoom,
        };
    }

    pub fn screen(&self, viewport: Rect, b: Bounds) -> Rect {
        let camera = self.camera;
        let pos = viewport.min + vec2(b.x - camera.x, b.y - camera.y) * camera.zoom;
        Rect::from_min_size(pos, vec2(b.width, b.height) * camera.zoom)
    }

    pub fn world(&self, viewport: Rect, point: Pos2) -> (f32, f32) {
        let pos = point - viewport.min;
        self.camera.world(pos.x, pos.y)
    }
}

pub fn move_by(scene: &Scene, id: String, dx: f32, dy: f32) -> Operation {
    let (dx, dy) = local_delta(scene, scene.get(&id).and_then(|item| item.parent), dx, dy);
    Operation::Move { id, dx, dy }
}

fn local_delta(scene: &Scene, parent: Option<usize>, dx: f32, dy: f32) -> (f32, f32) {
    parent.map_or((dx, dy), |p| {
        scene.items[p].transform.inverse().vector((dx, dy))
    })
}

pub fn enclosing_board<'a>(scene: &'a Scene, item: &Item) -> Option<&'a str> {
    std::iter::successors(item.parent, |&i| scene.items[i].parent)
        .map(|index| &scene.items[index])
        .find(|parent| matches!(parent.layer.kind, Kind::Board { .. }))
        .map(|parent| parent.layer.id.as_str())
}

pub fn local_preview(item: &Item, scene: &Scene, frame: Bounds) -> Bounds {
    if frame == item.bounds {
        return item.layer.bounds;
    }
    let parent = item.parent.map(|p| &scene.items[p]);
    let (cx, cy) = frame.center();
    let (prev_x, prev_y) = item.bounds.center();
    let delta = (cx - prev_x, cy - prev_y);
    let (dx, dy) = parent.map_or(delta, |p| p.transform.inverse().vector(delta));
    let mut bounds = item.layer.bounds;
    bounds.x += dx + (bounds.width - frame.width) / 2.;
    bounds.y += dy + (bounds.height - frame.height) / 2.;
    bounds.width = frame.width;
    bounds.height = frame.height;
    bounds
}

fn membership(ids: &[String]) -> impl Fn(&str) -> bool + '_ {
    let indexed = (ids.len() > 2).then(|| ids.iter().map(String::as_str).collect::<HashSet<_>>());
    move |id| {
        indexed
            .as_ref()
            .map_or_else(|| ids.iter().any(|s| s == id), |set| set.contains(id))
    }
}

fn has_ancestor(scene: &Scene, item: &Item, selected: impl Fn(&str) -> bool) -> bool {
    let mut parent = item.parent;
    while let Some(index) = parent {
        let board = &scene.items[index];
        if selected(&board.layer.id) {
            return true;
        }
        parent = board.parent;
    }
    false
}

pub fn containing_board(scene: &Scene, point: (f32, f32)) -> Option<&Item> {
    std::iter::successors(scene.hit(point), |item| {
        item.parent.map(|p| &scene.items[p])
    })
    .find(|item| !item.locked && matches!(item.layer.kind, Kind::Board { .. }))
}

/// A selection takes precedence over the nearest editable board under the pointer.
pub fn insertion_point(
    scene: &Scene,
    page: &str,
    point: (f32, f32),
    selected: Option<&Item>,
) -> (String, (f32, f32)) {
    let board = selected.or_else(|| containing_board(scene, point));
    let center = selected.map_or(point, |item| item.bounds.center());
    board.map_or_else(
        || (page.to_owned(), center),
        |item| (item.layer.id.clone(), item.local(center)),
    )
}

pub fn board_at<'a>(scene: &'a Scene, pos: (f32, f32), fallback: &'a str) -> &'a str {
    let Some(item) = scene.hit(pos) else {
        return fallback;
    };
    if matches!(item.layer.kind, Kind::Board { .. }) {
        &item.layer.id
    } else {
        item.parent.map_or(fallback, |i| &scene.items[i].layer.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;
    use etch_core::document::{Axis, Document, Layer, Page};
    use std::sync::Arc;

    #[test]
    fn snapping_keeps_fractional_guide_positions_and_can_be_bypassed() {
        let doc = Document::starter();
        let scene = Scene::new(&doc.pages[1]);
        let guide = Guide {
            id: "g".into(),
            board: Some("board".into()),
            position: 204.5,
            axis: Axis::X,
            color: None,
        };
        let mut canvas = Canvas::default();
        canvas.camera.zoom = 0.75;
        canvas.start_move(&scene, "a", pos2(90., 90.), false, 0);
        let item = scene.get("a").expect("rectangle");
        let snapping = Snapping {
            pixels: true,
            objects: true,
            grids: true,
            guides: std::slice::from_ref(&guide),
            viewport: Bounds::new(0., 0., 640., 360.),
        };
        canvas
            .motion(&scene, pos2(109., 90.), snapping, Modifiers::NONE)
            .expect("snap");
        assert_eq!(canvas.preview(&scene, item).x, 104.5);
        canvas
            .motion(&scene, pos2(109., 90.), snapping, Modifiers::ALT)
            .expect("copy keeps guides");
        assert_eq!(canvas.preview(&scene, item).x, 104.5);
        canvas
            .motion(
                &scene,
                pos2(109., 90.),
                Snapping::default(),
                Modifiers::NONE,
            )
            .expect("guides off");
        assert!((canvas.preview(&scene, item).x - 105.3333).abs() < 0.001);
    }

    #[test]
    fn dragging_in_a_turned_board_follows_the_pointer_instead_of_the_local_axes() {
        let doc = etch_core::document::Document::starter();
        let data =
            serde_json::json!([{"op":"set","id":"board","fields":{"transform":{"rotation":90}}}]);
        let ops = serde_json::from_value::<Vec<Operation>>(data).expect("angle");
        let initial = doc.apply(&ops).expect("turn").document;
        let scene = Scene::new(&initial.pages[1]);
        let mut canvas = Canvas::default();
        canvas.camera.zoom = 0.75;
        canvas.start_move(&scene, "a", pos2(240., 30.), false, 0);
        canvas
            .motion(
                &scene,
                pos2(258., 36.),
                Snapping::default(),
                Modifiers::NONE,
            )
            .expect("move");
        let preview = canvas.preview(&scene, scene.get("a").expect("visible"));
        let (_, move_ops) = canvas.finish(&scene, &initial).expect("move");
        let result = initial.apply(&move_ops).expect("commit");
        let scene = Scene::new(&result.document.pages[1]);
        let item = scene.get("a").expect("visible");
        assert_eq!(item.bounds, preview);
        assert_eq!(item.world((100., 90.)), (344., 48.));
        assert_eq!(item.local((344., 48.)), (100., 90.));
        assert_eq!(item.layer.bounds.x, 88.);
        assert_eq!(item.layer.bounds.y, 66.);
    }

    fn shape(id: &str, x: f32, y: f32) -> Layer {
        Layer::new(
            id,
            id,
            Kind::Rectangle,
            Bounds::new(x, y, 20., 20.),
            "#123456",
        )
    }

    fn moved(page: &Page, delta: Vec2) -> Bounds {
        let scene = Scene::new(page);
        let mut canvas = Canvas::default();
        let options = Snapping {
            pixels: false,
            objects: true,
            grids: true,
            guides: &page.guides,
            viewport: Bounds::new(0., 0., 500., 500.),
        };
        canvas.start_move(&scene, "source", Pos2::ZERO, false, 0);
        canvas
            .motion(&scene, Pos2::ZERO + delta, options, Modifiers::NONE)
            .expect("motion");
        canvas.preview(&scene, scene.get("source").expect("source"))
    }

    #[test]
    fn equally_close_targets_are_stable_across_z_order_and_guides_win_ties() {
        let mut page = Page::new("p", "Page");
        page.layers = vec![
            Arc::new(shape("source", 10., 10.)),
            Arc::new(shape("low", 100., 89.)),
            Arc::new(shape("high", 220., 93.)),
        ];
        let delta = vec2(30., 81.);
        assert_eq!(moved(&page, delta).y, 89.);
        page.layers.reverse();
        assert_eq!(moved(&page, delta).y, 89.);
        page.guides.push(Guide {
            id: "guide".into(),
            board: None,
            position: 93.,
            axis: Axis::Y,
            color: None,
        });
        assert_eq!(moved(&page, delta).y, 93.);
    }

    #[test]
    fn snapping_ignores_locked_hidden_transparent_service_offscreen_and_unrelated_layers() {
        let mut page = Page::new("p", "Page");
        let mut locked = shape("locked", 100., 91.);
        locked.locked = true;
        let mut hidden = shape("hidden", 130., 91.);
        hidden.hidden = true;
        let mut transparent = shape("transparent", 160., 91.);
        transparent.opacity = 0.;
        let mut defs = shape("defs", 190., 91.);
        defs.kind = Kind::SvgDefinitions { stylesheet: None };
        let board = Layer::new(
            "other",
            "Other",
            Kind::Board {
                children: vec![Arc::new(shape("child", 30., 91.))],
            },
            Bounds::new(250., 0., 200., 350.),
            "#FFFFFF",
        );
        page.layers = vec![
            Arc::new(shape("source", 10., 10.)),
            Arc::new(locked),
            Arc::new(hidden),
            Arc::new(transparent),
            Arc::new(defs),
            Arc::new(board),
            Arc::new(shape("outside", 550., 91.)),
            Arc::new(shape("visible", 220., 93.)),
        ];
        assert_eq!(moved(&page, vec2(30., 81.)).y, 93.);
        page.layers.pop();
        assert_eq!(moved(&page, vec2(30., 80.75)).y, 90.75);
    }

    #[test]
    fn clipping_never_turns_a_cut_edge_into_a_snap_target() {
        let mut page = Page::new("p", "Page");
        let mut source = shape("source", 10., 20.);
        source.bounds.height = 10.;
        let mut clipped = shape("clipped", 120., -22.);
        clipped.bounds.height = 30.;
        let frame = Layer::new(
            "board",
            "Board",
            Kind::Board {
                children: vec![Arc::new(source), Arc::new(clipped)],
            },
            Bounds::new(10., 80., 300., 200.),
            "#FFFFFF",
        );
        page.layers.push(Arc::new(frame));
        assert_eq!(moved(&page, vec2(30., -41.)).y, 59.);
        Arc::make_mut(&mut page.layers[0]).show_content = true;
        assert_eq!(moved(&page, vec2(30., -41.)).y, 58.);
    }

    #[test]
    fn opposite_edge_spacing_continues_to_the_left_and_can_be_bypassed() {
        let mut page = Page::new("p", "Page");
        page.layers = vec![
            Arc::new(shape("source", 250., 10.)),
            Arc::new(shape("near", 100., 90.)),
            Arc::new(shape("far", 160.5, 90.)),
        ];
        assert_eq!(moved(&page, vec2(-209., 80.)).x, 39.5);
        assert_eq!(moved(&page, vec2(-206., 80.)).x, 44.);
    }

    #[test]
    fn the_empty_corners_of_a_rotated_clip_do_not_offer_invisible_targets() {
        let mut page = Page::new("p", "Page");
        let mut frame = Layer::new(
            "board",
            "Board",
            Kind::Board {
                children: vec![
                    Arc::new(shape("source", 60., 120.)),
                    Arc::new(shape("above", 95., -35.)),
                ],
            },
            Bounds::new(150., 150., 200., 200.),
            "#FFFFFF",
        );
        frame.transform.rotation = 45.;
        page.layers.push(Arc::new(frame));
        let scene = Scene::new(&page);
        let source = scene.get("source").expect("visible");
        let above = scene.get("above").expect("outside the board");
        let delta = vec2(15., above.bounds.y - source.bounds.y + 1.25);
        assert_eq!(moved(&page, delta).y, source.bounds.y + delta.y);
        Arc::make_mut(&mut page.layers[0]).show_content = true;
        assert!((moved(&page, delta).y - above.bounds.y).abs() < 0.001);
    }

    #[test]
    fn snapping_can_target_an_oblique_siblings_actual_corner() {
        let mut page = Page::new("p", "Page");
        let mut angled = shape("angled", 180., 130.);
        angled.bounds.width = 80.;
        angled.bounds.height = 40.;
        angled.transform.rotation = 30.;
        page.layers = vec![Arc::new(shape("source", 10., 10.)), Arc::new(angled)];
        let scene = Scene::new(&page);
        let corner = scene.get("angled").expect("angled").world((80., 40.));
        let delta = vec2(corner.0 - 30. + 1.25, 12.);
        let next = moved(&page, delta);
        assert!(
            (next.x + 20. - corner.0).abs() < 0.001,
            "{corner:?} vs {next:?}"
        );
    }

    #[test]
    fn marquee_selects_whole_boards_only_once_and_independent_children_inside() {
        let doc = Document::benchmark();
        let scene = Scene::new(&doc.pages[0]);
        let mut canvas = Canvas::default();
        for _ in 0..2 {
            canvas.select_area(&scene, Bounds::new(-1., -1., 8400., 5200.));
        }
        assert_eq!(canvas.selection.len(), 100);
        assert!(
            canvas
                .selection
                .iter()
                .all(|id| scene.get(id).expect("selection").parent.is_none())
        );
        canvas.selection.clear();
        canvas.select_area(&scene, Bounds::new(19., 19., 145., 25.));
        assert_eq!(canvas.selection, ["b1-1", "b1-2"]);
    }

    #[test]
    fn a_mixed_selection_moves_roots_once_in_selection_order() {
        let doc = Document::benchmark();
        let scene = Scene::new(&doc.pages[0]);
        let mut canvas = Canvas::default();
        for id in ["b9-1", "b3-2", "b5", "b9", "b5-1", "b3-1"] {
            canvas.select(id, true);
        }
        canvas.start_move(&scene, "b3-2", pos2(30., 80.), false, 0);
        canvas
            .motion(
                &scene,
                pos2(42., 100.),
                Snapping::default(),
                Modifiers::NONE,
            )
            .expect("move");
        let (_, edits) = canvas.finish(&scene, &doc).expect("one drag");
        let moved = edits
            .iter()
            .map(|edit| {
                let Operation::Move { id, .. } = edit else {
                    panic!("expected a translation")
                };
                id.as_str()
            })
            .collect::<Vec<_>>();
        assert_eq!(moved, ["b3-2", "b5", "b9", "b3-1"]);
        canvas.selection = vec!["b9-1".into(), "b9".into()];
        assert_eq!(canvas.roots(&scene), ["b9"]);
        canvas.selection.pop();
        assert_eq!(canvas.roots(&scene), ["b9-1"]);
    }

    #[test]
    fn drag_is_a_local_preview_until_release_and_escape_discards_it() {
        let doc = Document::starter();
        let scene = Scene::new(&doc.pages[1]);
        let mut canvas = Canvas::default();
        canvas.camera.zoom = 0.75;
        canvas.start_move(&scene, "a", pos2(90.0, 90.0), false, 3);
        canvas
            .motion(
                &scene,
                pos2(108.0, 90.0),
                Snapping::default(),
                Modifiers::NONE,
            )
            .expect("preview");
        assert_eq!(canvas.preview(&scene, scene.get("a").expect("a")).x, 104.0);
        assert_eq!(doc.layer("a").expect("original").bounds.x, 80.0);
        canvas.cancel();
        assert!(canvas.finish(&scene, &doc).is_none());
        assert_eq!(canvas.preview(&scene, scene.get("a").expect("a")).x, 80.0);
        canvas.start_move(&scene, "a", pos2(90.0, 90.0), false, 3);
        canvas
            .motion(
                &scene,
                pos2(96.0, 90.0),
                Snapping::default(),
                Modifiers::NONE,
            )
            .expect("preview");
        canvas
            .motion(
                &scene,
                pos2(108.0, 90.0),
                Snapping::default(),
                Modifiers::NONE,
            )
            .expect("move");
        let (base, ops) = canvas.finish(&scene, &doc).expect("commit");
        assert_eq!(base, 3);
        assert_eq!(ops.len(), 1);
        assert_eq!(
            doc.apply(&ops)
                .expect("apply")
                .document
                .layer("a")
                .expect("a")
                .bounds
                .x,
            104.0
        );
    }
}
