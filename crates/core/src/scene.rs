use std::{collections::HashMap, sync::Arc};

use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Rectangle},
};

use crate::document::{Bounds, Document, Kind, Layer, Page};
use crate::transform::Transform;

/// Page coordinates at the top left of the viewport, and pixels per design unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub x: f32,
    pub y: f32,
    pub zoom: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            zoom: 1.0,
        }
    }
}

impl Camera {
    #[must_use]
    pub fn world(self, x: f32, y: f32) -> (f32, f32) {
        (self.x + x / self.zoom, self.y + y / self.zoom)
    }

    pub fn pan(&mut self, dx: f32, dy: f32) {
        self.x -= dx / self.zoom;
        self.y -= dy / self.zoom;
    }

    pub fn zoom_at(&mut self, x: f32, y: f32, scale: f32) {
        let anchor = self.world(x, y);
        self.zoom = scale.clamp(0.01, 64.0);
        self.x = anchor.0 - x / self.zoom;
        self.y = anchor.1 - y / self.zoom;
    }
}

impl Bounds {
    fn envelope(self) -> AABB<[f32; 2]> {
        AABB::from_corners(
            [self.x, self.y],
            [self.x + self.width, self.y + self.height],
        )
    }

    #[must_use]
    pub fn intersect(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let w = (self.x + self.width).min(other.x + other.width) - x;
        let h = (self.y + self.height).min(other.y + other.height) - y;
        (w > 0.0 && h > 0.0).then_some(Self::new(x, y, w, h))
    }

    #[must_use]
    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self::new(
            x,
            y,
            (self.x + self.width).max(other.x + other.width) - x,
            (self.y + self.height).max(other.y + other.height) - y,
        )
    }
}

/// A layer's geometry in page space. Hidden layers remain addressable from the tree.
pub struct Item {
    pub layer: Arc<Layer>,
    pub parent: Option<usize>,
    pub clip_parent: Option<usize>,
    /// An enclosing filter composites this layer as part of its source.
    pub under_effect: bool,
    hidden: bool,
    pub bounds: Bounds,
    pub transform: Transform,
    pub visible_bounds: Option<Bounds>,
    pub locked: bool,
    pub opacity: f32,
    pub depth: u16,
    pub index: usize,
}

fn paint_extent(layer: &Layer, bounds: Bounds, transform: Transform) -> Bounds {
    transform.extent(transform.place(bounds, layer.paint_bounds(bounds)))
}

impl Item {
    /// Includes hidden ancestors and non-rendered combination inputs.
    /// A visible layer entirely outside a clipping board is still unhidden.
    #[must_use]
    pub const fn hidden(&self) -> bool {
        self.hidden
    }

    #[must_use]
    pub fn managed(&self, scene: &Scene) -> bool {
        !self.layer.item.absolute
            && self
                .parent
                .is_some_and(|p| !scene.items[p].layer.layout.is_free())
    }

    #[must_use]
    pub fn extent(&self) -> Bounds {
        self.transform.extent(self.bounds)
    }

    #[must_use]
    pub fn paint_extent(&self) -> Bounds {
        paint_extent(&self.layer, self.bounds, self.transform)
    }

    #[must_use]
    pub fn local(&self, world: (f32, f32)) -> (f32, f32) {
        let (x, y) = self.transform.inverse().point(self.bounds, world);
        (x - self.bounds.x, y - self.bounds.y)
    }

    #[must_use]
    pub fn world(&self, (dx, dy): (f32, f32)) -> (f32, f32) {
        self.transform
            .point(self.bounds, (self.bounds.x + dx, self.bounds.y + dy))
    }

    #[must_use]
    pub fn contains(&self, scene: &Scene, (x, y): (f32, f32)) -> bool {
        self.visible_bounds
            .is_some_and(|b| x >= b.x && x <= b.x + b.width && y >= b.y && y <= b.y + b.height)
            && self.paints(x, y, false)
            && self.inside_clips(scene, (x, y))
    }

    /// Test ancestor clipping without requiring the layer itself to paint the point.
    #[must_use]
    pub fn inside_clips(&self, scene: &Scene, (x, y): (f32, f32)) -> bool {
        scene
            .clips(self)
            .all(|board| board.paints(x, y, true) && scene.inside_mask(board, x, y))
    }

    fn paints(&self, x: f32, y: f32, clip: bool) -> bool {
        let bounds = self.bounds;
        let (x, y) = self.transform.inverse().point(bounds, (x, y));
        if let Some(path) = self.layer.path() {
            let mask = clip || self.layer.combination.is_mask();
            return path.hit(
                self.layer.path_bounds(bounds),
                x,
                y,
                mask || self.layer.has_fill(),
                self.layer.visible_strokes().filter(|_| !mask),
            );
        }
        self.layer.hits_primitive(bounds, (x, y), clip)
    }
}

type Indexed = GeomWithData<Rectangle<[f32; 2]>, usize>;

#[derive(Default)]
pub struct Scene {
    pub items: Vec<Item>,
    by_id: HashMap<String, usize>,
    mask_images: HashMap<String, Arc<crate::media::Raster>>,
    index: RTree<Indexed>,
}

impl Scene {
    /// # Errors
    /// Rejects unresolved design tokens instead of silently showing stale styling.
    pub fn for_document(document: &Document, page: &Page) -> Result<Self, String> {
        let tokens = document.tokens.resolve()?;
        Self::resolved(
            page,
            &tokens,
            &crate::component::Components::collect(document)?,
            document,
        )
    }

    /// # Errors
    /// Propagates an invalid binding or layout from the page.
    pub fn resolved(
        page: &Page,
        tokens: &crate::tokens::Resolved,
        components: &crate::component::Components,
        document: &Document,
    ) -> Result<Self, String> {
        let layers = project(
            &page.layers,
            tokens,
            components,
            &document.typographies,
            Some(&mut crate::text::Typesetter::default()),
        )?;
        let mut scene = Self::from_layers(layers.as_deref().unwrap_or(&page.layers));
        if !document.images.is_empty() {
            for item in &scene.items {
                if let Some(mask) = item.layer.image_mask()
                    && let Kind::Image { asset, .. } = &mask.kind
                {
                    let image = document.images.get(asset).ok_or("missing mask image")?;
                    scene.mask_images.insert(asset.clone(), Arc::clone(image));
                }
            }
        }
        Ok(scene)
    }

    fn inside_mask(&self, board: &Item, x: f32, y: f32) -> bool {
        let Some(layer) = board.layer.image_mask() else {
            return true;
        };
        let Kind::Image { asset, fit } = &layer.kind else {
            return false;
        };
        let Some(mask) = self.get(&layer.id) else {
            return false;
        };
        let point = mask.transform.inverse().point(mask.bounds, (x, y));
        layer.opacity > 0.
            && layer.fill_opacity > 0.
            && self
                .mask_images
                .get(asset)
                .is_some_and(|image| image.contains(mask.bounds, *fit, point))
    }

    #[must_use]
    pub fn new(page: &Page) -> Self {
        Self::from_layers(&page.layers)
    }

    pub(crate) fn from_layers(layers: &[Arc<Layer>]) -> Self {
        let mut scene = Self::default();
        let mut index = Vec::new();
        scene.add_layers(layers, None, &mut index);
        scene.index = RTree::bulk_load(index);
        scene
    }

    fn add_layers(
        &mut self,
        layers: &[Arc<Layer>],
        parent: Option<usize>,
        index: &mut Vec<Indexed>,
    ) {
        for (i, layer) in layers.iter().enumerate() {
            let mut bounds = layer.bounds;
            let mut transform = layer.transform;
            let mut locked = layer.locked;
            let mut depth = 0;
            let mut hidden =
                layer.hidden || (!layer.combination.is_plain() && layer.path().is_none());
            let mut opacity = layer.opacity;
            let mut under_effect = false;
            let clip_parent = if let Some(p) = parent {
                let board = &self.items[p];
                under_effect = board.under_effect || board.layer.effects.active();
                bounds.x += board.bounds.x;
                bounds.y += board.bounds.y;
                bounds = board.transform.place(board.bounds, bounds);
                transform = board.transform.compose(layer.transform);
                depth = board.depth + 1;
                locked |= board.locked;
                hidden |= board.hidden || board.layer.combination.conceals(i);
                opacity *= board.opacity;
                if board.layer.combination.is_mask()
                    || (matches!(board.layer.kind, Kind::Board { .. }) && !board.layer.show_content)
                {
                    Some(p)
                } else {
                    board.clip_parent
                }
            } else {
                None
            };
            let extent = paint_extent(layer, bounds, transform);
            let visible_bounds = if hidden {
                None
            } else if let Some(clip) = clip_parent {
                let board = &self.items[clip];
                let geometry = board.layer.path_bounds(board.bounds);
                let cut = board
                    .transform
                    .extent(board.transform.place(board.bounds, geometry));
                board
                    .visible_bounds
                    .and_then(|b| b.intersect(cut))
                    .and_then(|b| b.intersect(extent))
            } else {
                Some(extent)
            };
            let z = self.items.len();
            if let Some(clip) = visible_bounds {
                index.push(GeomWithData::new(Rectangle::from_aabb(clip.envelope()), z));
            }
            self.items.push(Item {
                layer: Arc::clone(layer),
                parent,
                clip_parent,
                under_effect,
                hidden,
                opacity,
                bounds,
                transform,
                visible_bounds,
                locked,
                depth,
                index: i,
            });
            self.by_id.insert(layer.id.clone(), z);
            self.add_layers(layer.children(), Some(z), index);
        }
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Item> {
        self.by_id.get(id).map(|&z| &self.items[z])
    }

    #[must_use]
    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }

    pub fn clips(&self, item: &Item) -> impl Iterator<Item = &Item> {
        std::iter::successors(item.clip_parent, |&i| self.items[i].clip_parent)
            .map(|i| &self.items[i])
    }

    /// Visible candidates in index order for spatial queries which do not need paint order.
    pub fn intersecting(&self, area: Bounds) -> impl Iterator<Item = &Item> {
        self.index
            .locate_in_envelope_intersecting(area.envelope())
            .map(|entry| &self.items[entry.data])
    }

    #[must_use]
    pub fn visible(&self, area: Bounds) -> Vec<&Item> {
        let mut indices: Vec<_> = self
            .index
            .locate_in_envelope_intersecting(area.envelope())
            .map(|entry| entry.data)
            .collect();
        indices.sort_unstable();
        indices.into_iter().map(|z| &self.items[z]).collect()
    }

    #[must_use]
    pub fn hit(&self, (x, y): (f32, f32)) -> Option<&Item> {
        self.index
            .locate_in_envelope_intersecting(AABB::from_point([x, y]))
            .map(|entry| entry.data)
            .filter(|&z| {
                !self.items[z].locked
                    && (self.items[z].layer.combination.is_boolean()
                        || !matches!(
                            self.items[z].layer.kind,
                            Kind::Group { .. } | Kind::SvgDefinitions
                        ))
                    && self.items[z].contains(self, (x, y))
            })
            .max()
            .map(|z| &self.items[z])
    }
}

pub(crate) fn project(
    layers: &[Arc<Layer>],
    tokens: &crate::tokens::Resolved,
    components: &crate::component::Components,
    styles: &crate::text::Styles,
    mut typesetter: Option<&mut crate::text::Typesetter>,
) -> Result<Option<Vec<Arc<Layer>>>, String> {
    let mut projected = None;
    for (index, layer) in layers.iter().enumerate() {
        let nested = project(
            layer.children(),
            tokens,
            components,
            styles,
            typesetter.as_deref_mut(),
        )?;
        let mut linked = components.inherit(layer)?;
        crate::text::Typography::project(&mut linked, styles)?;
        if nested.is_none()
            && linked.bindings.is_empty()
            && linked.layout.is_free()
            && linked.combination.is_plain()
            && (typesetter.is_none()
                || !matches!(linked.kind, Kind::Text { .. })
                || linked.positioned_lines().is_some())
            && Arc::ptr_eq(layer, &linked)
        {
            continue;
        }
        let mut result = tokens.apply(&linked)?;
        if let Some(typesetter) = typesetter.as_deref_mut() {
            typesetter.reflow(&mut result)?;
        }
        if let Some(children) = nested
            && let Kind::Board { children: current } | Kind::Group { children: current } =
                &mut Arc::make_mut(&mut result).kind
        {
            *current = children;
        }
        if !result.layout.is_free() {
            crate::layout::arrange(Arc::make_mut(&mut result), typesetter.as_deref_mut())?;
        }
        crate::combination::compose(&mut result)?;
        projected.get_or_insert_with(|| layers.to_vec())[index] = result;
    }
    Ok(projected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;

    #[test]
    fn click_through_uses_image_alpha_layer_opacity_and_fill_opacity_together() {
        use crate::combination::Combination;
        use crate::media::{Fit, Raster};
        let pixels = [[0, 0, 0, 0], [255, 0, 0, 128], [0, 0, 0, 255]];
        let image = Arc::new(Raster::from_rgba([3, 1], pixels.into_iter()).expect("mask"));
        let rect = Bounds::new(0., 0., 120., 40.);
        for (opacity, fill_opacity, visible) in [(0.8, 0.5, true), (0., 1., false), (1., 0., false)]
        {
            let mut page = Page::new("one", "Shapes");
            let mut mask = Layer::new(
                "mask",
                "Mask",
                Kind::Image {
                    asset: "pixels".into(),
                    fit: Fit::Stretch,
                },
                rect,
                "#FFFF00",
            );
            mask.opacity = opacity;
            mask.fill_opacity = fill_opacity;
            let inside = Layer::new("ink", "Ink", Kind::Rectangle, rect, "#ABCDEF");
            let mut group = Layer::new(
                "g",
                "Group",
                Kind::Group {
                    children: vec![Arc::new(mask), Arc::new(inside)],
                },
                rect,
                "#555555",
            );
            group.combination = Combination::Mask;
            let background = Layer::new("background", "Below", Kind::Rectangle, rect, "#111111");
            page.layers = vec![Arc::new(background), Arc::new(group)];
            let mut doc = Document::new("file", "Example", vec![page]);
            doc.images.insert("pixels".into(), Arc::clone(&image));
            let scene = Scene::for_document(&doc, &doc.pages[0]).expect("mask scene");
            for (x, painted) in [(20., false), (60., visible), (100., visible)] {
                let hit = scene.hit((x, 20.)).expect("ink or background");
                assert_eq!(hit.layer.id, if painted { "ink" } else { "background" });
            }
        }
    }

    #[test]
    fn nested_effects_composite_descendants_once_and_multiply_opacity() {
        let doc = Document::starter();
        let change = serde_json::from_value::<Vec<crate::edit::Operation>>(serde_json::json!([
            {"op":"set","id":"board","fields":{"effects":{"blur":{"radius":3}},"opacity":0.5}},
            {"op":"insert","parent":"board","layer":{"id":"g","name":"Group","kind":{"type":"group","children":[]},
                 "bounds":{"x":0,"y":0,"width":200,"height":200},"opacity":0.5,"fill":"#778899"}},
            {"op":"reparent","id":"a","parent":"g","x":0,"y":0},
            {"op":"set","id":"a","fields":{"opacity":0.25}}
        ])).expect("effects");
        let applied = doc.apply(&change).expect("nested group");
        let scene =
            Scene::for_document(&applied.document, &applied.document.pages[1]).expect("scene");
        assert!(!scene.get("board").expect("root").under_effect);
        assert!(scene.get("g").expect("nested").under_effect);
        let ink = scene.get("a").expect("ink");
        assert!(ink.under_effect);
        assert_eq!(ink.opacity.to_bits(), 0.0625_f32.to_bits());
    }

    #[test]
    fn a_plain_board_reuses_the_document_layers_when_opened_and_after_an_unrelated_edit() {
        let doc = Document::starter();
        let page = &doc.pages[1];
        let first = Scene::for_document(&doc, page).expect("sample");
        let board = &first.get("board").expect("board").layer;
        assert!(Arc::ptr_eq(board, &page.layers[0]));
        let op = serde_json::from_value::<crate::edit::Operation>(serde_json::json!({
            "op":"set","id":"price1","fields":{"text":"Цена изменена"}
        }))
        .expect("price");
        let next = doc.apply(&[op]).expect("change");
        let scene = Scene::for_document(&next.document, &next.document.pages[1]).expect("after");
        assert!(Arc::ptr_eq(
            board,
            &scene.get("board").expect("same board").layer
        ));
    }

    #[test]
    fn layout_controls_only_non_absolute_children_of_a_managed_parent() {
        let doc = Document::starter();
        let change = serde_json::from_value::<Vec<crate::edit::Operation>>(serde_json::json!([
            {"op":"set","id":"board","fields":{"layout":{"type":"flex"}}},
            {"op":"set","id":"b","fields":{"item":{"absolute":true}}}
        ]))
        .expect("operations");
        let applied = doc.apply(&change).expect("arrange");
        let scene =
            Scene::for_document(&applied.document, &applied.document.pages[1]).expect("scene");
        assert!(!scene.get("board").expect("root").managed(&scene));
        assert!(scene.get("a").expect("flex child").managed(&scene));
        assert!(!scene.get("b").expect("pinned").managed(&scene));
        let free = Scene::new(&doc.pages[1]);
        assert!(!free.get("a").expect("free child").managed(&free));
    }

    #[test]
    fn prototype_hotspots_cannot_extend_past_the_indexed_window_of_a_path() {
        use crate::vector::Vector;
        let mut page = Page::new("paths", "Paths");
        let bounds = Bounds::new(0., 0., 20., 10.);
        let path = Vector::new("M-2 -2 H22 V12 H-2 Z".into(), bounds, false).expect("overscan");
        let item = Layer::new(
            "hotspot",
            "Hotspot",
            Kind::Path {
                path: Arc::new(path),
            },
            Bounds::new(40., 60., 20., 10.),
            "#112233",
        );
        page.layers.push(Arc::new(item));
        let scene = Scene::new(&page);
        let target = scene.get("hotspot").expect("hotspot");
        for point in [(40., 60.), (60., 70.), (50., 65.)] {
            assert!(target.contains(&scene, point));
            assert!(scene.hit(point).is_some());
        }
        for point in [(39., 65.), (61., 65.), (50., 59.), (50., 71.)] {
            assert!(scene.hit(point).is_none());
            assert!(!target.contains(&scene, point));
        }
    }

    #[test]
    fn a_stroked_path_with_zero_fill_does_not_capture_clicks_in_its_interior() {
        let mut page = Page::new("shapes", "Shapes");
        let bounds = Bounds::new(10., 20., 80., 25.);
        let path = crate::vector::Vector::new("M10 20 H90 V45 H10 Z".into(), bounds, false)
            .expect("outline");
        let mut layer = Layer::new(
            "outline",
            "Outline",
            Kind::Path {
                path: Arc::new(path),
            },
            bounds,
            "#112233",
        );
        layer.fill_opacity = 0.;
        layer.stroke.width = 4.;
        page.layers.push(Arc::new(layer));
        let scene = Scene::new(&page);
        assert!(scene.hit((50., 30.)).is_none());
        assert_eq!(
            scene.hit((50., 21.)).expect("visible edge").layer.id,
            "outline"
        );
        assert_eq!(
            scene.hit((50., 19.)).expect("outside edge").layer.id,
            "outline"
        );
        assert!(scene.hit((50., 17.)).is_none());
        let outline = Arc::make_mut(page.layers.last_mut().expect("outline"));
        outline.additional_fills.push(crate::gradient::Fill {
            color: "#112233".into(),
            opacity: 0.1,
            gradient: crate::gradient::Gradient::None,
        });
        let scene = Scene::new(&page);
        assert_eq!(
            scene.hit((50., 30.)).expect("lower fill").layer.id,
            "outline"
        );
        Arc::make_mut(page.layers.last_mut().expect("outline")).additional_fills[0].opacity = 0.;
        assert!(Scene::new(&page).hit((50., 30.)).is_none());
    }

    #[test]
    fn rotated_and_reflected_boards_transform_their_contents_and_clip_at_the_actual_edges() {
        let doc = Document::starter();
        let change = |angle: f32, mirror: bool| {
            let ops = serde_json::from_value::<Vec<crate::edit::Operation>>(serde_json::json!([
                {"op":"set","id":"board","fields":{"transform":{"rotation":angle,"flip_x":mirror}}},
            ]))
            .expect("transform");
            doc.apply(&ops).expect("edit")
        };
        let turned = change(90., false);
        let sample = &turned.document.pages[1];
        let scene = Scene::for_document(&turned.document, sample).expect("project");
        assert_eq!(
            scene.get("board").expect("board").visible_bounds,
            Some(Bounds::new(140., -140., 360., 640.))
        );
        let hit = |s: &Scene, point| s.hit(point).map(|item| item.layer.id.clone());
        assert_eq!(hit(&scene, (320., 40.)).as_deref(), Some("a"));
        let item = scene.get("a").expect("turned layer");
        let anchor = item.world((23.5, 31.25));
        assert_eq!(anchor, (378.75, -36.5));
        assert_eq!(item.local(anchor), (23.5, 31.25));
        assert_eq!(hit(&scene, (320., 320.)).as_deref(), Some("b"));
        assert!(hit(&scene, (80., 150.)).is_none());
        let mirrored = change(90., true);
        let scene = Scene::new(&mirrored.document.pages[1]);
        assert_eq!(hit(&scene, (320., 40.)).as_deref(), Some("b"));
        let diagonal = change(45., false);
        let scene = Scene::new(&diagonal.document.pages[1]);
        assert!(hit(&scene, (-20., 500.)).is_none());
        assert_eq!(hit(&scene, (221., 81.)).as_deref(), Some("a"));
        assert_eq!(
            turned
                .document
                .revert(&turned.inverse)
                .expect("undo")
                .document,
            doc
        );
    }

    #[test]
    fn panning_uses_pixels_even_after_zooming_and_does_not_drift() {
        let mut camera = Camera::default();
        camera.zoom_at(100.0, 80.0, 0.5);
        assert_eq!(camera.world(0.0, 0.0), (-100.0, -80.0));
        camera.pan(20.0, -10.0);
        assert_eq!(camera.world(120.0, 70.0), (100.0, 80.0));
        camera.zoom_at(120.0, 70.0, 2.0);
        assert_eq!(camera.world(100.0, 80.0), (90.0, 85.0));
    }

    #[test]
    fn selection_includes_both_bounds_and_clipping_requires_positive_area() {
        let first = Bounds::new(4.0, 12.0, 24.0, 32.0);
        let second = Bounds::new(10.0, 8.0, 30.0, 20.0);
        for (one, two) in [(first, second), (second, first)] {
            assert_eq!(one.union(two), Bounds::new(4.0, 8.0, 36.0, 36.0));
            assert_eq!(
                one.intersect(two),
                Some(Bounds::new(10.0, 12.0, 18.0, 16.0))
            );
        }
        assert!(
            first
                .intersect(Bounds::new(28.0, 15.0, 20.0, 20.0))
                .is_none()
        );
        assert!(
            first
                .intersect(Bounds::new(6.0, 44.0, 20.0, 20.0))
                .is_none()
        );
    }

    #[test]
    fn a_square_corner_is_clickable_exactly_at_each_edge() {
        let doc = Document::starter();
        let scene = Scene::new(&doc.pages[1]);
        for point in [(80., 90.), (280., 90.), (280., 270.), (80., 270.)] {
            assert_eq!(scene.hit(point).expect("edge").layer.id, "a");
        }
        for point in [(79.99, 90.), (280.01, 90.), (80., 89.99), (80., 270.01)] {
            assert_eq!(scene.hit(point).expect("outside").layer.id, "board");
        }
    }

    #[test]
    fn curved_edges_exclude_empty_corners_but_include_their_boundaries() {
        let mut page = Page::new("one", "Shapes");
        let mut rectangle = Layer::new(
            "round",
            "Rounded",
            Kind::Rectangle,
            Bounds::new(10.0, 20.0, 60.0, 40.0),
            "#FEDCBA",
        );
        rectangle.radius = 10.0;
        page.layers.push(Arc::new(rectangle));
        page.layers.push(Arc::new(Layer::new(
            "ellipse",
            "Ellipse",
            Kind::Ellipse,
            Bounds::new(100.0, 80.0, 60.0, 40.0),
            "#000000",
        )));
        let scene = Scene::new(&page);
        for point in [(10.5, 20.5), (69.0, 59.0), (102.0, 82.0), (158.0, 118.0)] {
            assert!(scene.hit(point).is_none(), "{point:?}");
        }
        for point in [(14.0, 22.0), (66.0, 58.0), (40.0, 21.0), (12.0, 40.0)] {
            assert_eq!(
                scene.hit(point).expect("filled corner or edge").layer.id,
                "round"
            );
        }
        for point in [
            (100.0, 100.0),
            (130.0, 120.0),
            (110.0, 89.0),
            (143.0, 114.0),
        ] {
            assert_eq!(
                scene.hit(point).expect("filled ellipse").layer.id,
                "ellipse"
            );
        }
    }

    #[test]
    fn nested_boards_clip_children_and_only_painted_unlocked_shapes_win() {
        let mut page = Page::new("page", "Nested");
        let layer = |id: &str, kind, bounds| Arc::new(Layer::new(id, id, kind, bounds, "#334455"));
        let ellipse = layer("circle", Kind::Ellipse, Bounds::new(0.0, 0.0, 40.0, 40.0));
        let mut locked = layer("locked", Kind::Rectangle, Bounds::new(0.0, 0.0, 40.0, 40.0));
        Arc::make_mut(&mut locked).locked = true;
        let mut hidden = layer("hidden", Kind::Rectangle, Bounds::new(0.0, 0.0, 40.0, 40.0));
        Arc::make_mut(&mut hidden).hidden = true;
        let clipped = layer("clipped", Kind::Rectangle, Bounds::new(80., 0., 12., 16.));
        let inner = layer(
            "inner",
            Kind::Board {
                children: vec![ellipse, locked, hidden, clipped],
            },
            Bounds::new(10.0, 10.0, 35.0, 40.0),
        );
        page.layers.push(layer(
            "outer",
            Kind::Board {
                children: vec![inner],
            },
            Bounds::new(20.0, 20.0, 40.0, 40.0),
        ));
        let scene = Scene::new(&page);
        let circle = scene.get("circle").expect("nested");
        let clipped = scene.get("clipped").expect("outside the board");
        let hidden = scene.get("hidden").expect("hidden by the author");
        assert!(hidden.visible_bounds.is_none() && clipped.visible_bounds.is_none());
        assert!(hidden.hidden());
        assert!(!circle.hidden() && !clipped.hidden());
        assert_eq!(scene.index_of("circle"), Some(2));
        assert_eq!(scene.index_of("missing"), None);
        assert_eq!(circle.depth, 2);
        assert_eq!(
            circle.visible_bounds,
            Some(Bounds::new(30.0, 30.0, 30.0, 30.0))
        );
        assert_eq!(scene.hit((50.0, 50.0)).expect("middle").layer.id, "circle");
        assert_eq!(scene.hit((31.0, 31.0)).expect("corner").layer.id, "inner");
        assert!(scene.hit((61.0, 50.0)).is_none());
        assert!(circle.inside_clips(&scene, (31., 31.)));
        assert!(!circle.inside_clips(&scene, (61., 50.)));
        assert!(!circle.inside_clips(&scene, (29., 50.)));
        let mut row = scene
            .intersecting(Bounds::new(25., 40., 50., 0.))
            .map(|item| item.layer.id.as_str())
            .collect::<Vec<_>>();
        row.sort_unstable();
        assert_eq!(row, ["circle", "inner", "locked", "outer"]);
        assert!(
            scene
                .intersecting(Bounds::new(61., 30., 0., 20.))
                .next()
                .is_none()
        );
        assert_eq!(scene.visible(Bounds::new(40.0, 40.0, 5.0, 5.0)).len(), 4);
    }

    #[test]
    fn cursor_keeps_its_target_across_pan_and_fractional_zoom() {
        let doc = Document::benchmark();
        let scene = Scene::new(&doc.pages[0]);
        let mut camera = Camera::default();
        camera.pan(-811.5, -504.0);
        camera.zoom_at(50.0, 37.0, 0.675);
        let point = camera.world(50.0, 37.0);
        assert_eq!(point, (861.5, 541.0));
        assert_eq!(scene.hit(point).expect("hit").layer.id, "b12-1");
        assert_eq!(
            scene
                .hit(camera.world(48.0, 37.0))
                .expect("outside")
                .layer
                .id,
            "b12"
        );
        let visible = scene.visible(Bounds::new(860.0, 540.0, 63.0, 23.0));
        assert_eq!(
            visible
                .iter()
                .map(|item| item.layer.id.as_str())
                .collect::<Vec<_>>(),
            ["b12", "b12-1"]
        );
    }
}
