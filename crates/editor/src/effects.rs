//! Worker-prepared textures for composited layers.
use crate::{
    Canvas,
    canvas::Gesture,
    worker::{Picture, View},
};
use eframe::egui::{ColorImage, Rect, vec2};
use etch_core::{
    document::{Bounds, Document, Layer},
    scene::{Item, Scene},
};
use std::{collections::HashMap, sync::Arc};

fn needs_texture(layer: &Layer, paths: &crate::vectors::Paths) -> bool {
    layer
        .children()
        .iter()
        .any(|child| !child.effects.blend.normal() || child.effects.background_sigma() > 0.)
        || layer.effects.active()
        || layer.image_mask().is_some()
        || matches!(&layer.kind, etch_core::document::Kind::Text {ranges,..}
            if !layer.gradient.is_none() || ranges.iter().any(|r| !r.style.gradient.is_none()))
        || layer
            .visible_strokes()
            .any(|line| line.glyphs && line.opacity > 0.)
        || (layer.opacity < 1.
            && (!layer.children().is_empty()
                || layer.has_stroke()
                || (!layer.additional_fills.is_empty() && layer.fill_images().next().is_some())))
        || paths
            .get(&layer.id)
            .is_some_and(|mesh| mesh.needs_texture())
}

pub struct Texture {
    layer: Arc<Layer>,
    frame: Bounds,
    pub picture: Picture,
}

impl Texture {
    /// The preview includes any shadow outside the layer's own box. During a
    /// resize the cached texture follows the drag until the next scene arrives.
    pub fn rect(&self, layer: Rect) -> Rect {
        let scale = layer.size() / vec2(self.layer.bounds.width, self.layer.bounds.height);
        Rect::from_min_size(
            layer.min + scale * vec2(self.frame.x, self.frame.y),
            scale * vec2(self.frame.width, self.frame.height),
        )
    }
}

#[derive(Default)]
pub struct Textures {
    pub layers: HashMap<String, Arc<Texture>>,
    included: HashMap<String, Arc<Layer>>,
    budget: u32,
}

pub enum Display<'a> {
    Live,
    Composited(&'a Texture),
    Included,
}

impl Textures {
    /// An edited child must follow the pointer or text caret before a new
    /// composite is available. Keep unrelated filtered groups cached.
    pub fn display(
        &self,
        id: &str,
        scene: &Scene,
        canvas: &Canvas,
        inline: Option<&str>,
    ) -> Display<'_> {
        let texture = self.layers.get(id);
        let Some(root) = texture.map(|t| &t.layer).or_else(|| self.included.get(id)) else {
            return Display::Live;
        };
        // В изоляции текстура родителя может остаться за пределами выбранной ветви.
        if texture.is_none() && scene.get(&root.id).is_none() {
            return Display::Live;
        }
        let included = |target: &str| {
            self.included
                .get(target)
                .is_some_and(|owner| Arc::ptr_eq(owner, root))
        };
        let dragging = match canvas.gesture.as_ref().or(canvas.pending.as_ref()) {
            Some(Gesture::Move { ids, .. }) => ids.iter().any(|target| included(target)),
            Some(Gesture::Transform(drag)) => drag.ids().any(included),
            Some(Gesture::Spacing(drag)) => included(&drag.next.id),
            _ => false,
        };
        if dragging || inline.is_some_and(included) {
            return Display::Live;
        }
        texture.map_or(Display::Included, |t| Display::Composited(t))
    }

    pub fn prepare(
        document: &Document,
        scenes: &[Arc<Scene>],
        paths: &crate::vectors::Paths,
        previous: Option<&View>,
    ) -> Result<Self, String> {
        let mut textures = Self::default();
        let mut roots = Vec::new();
        for scene in scenes {
            let mut root: Option<&Item> = None;
            for item in &scene.items {
                if let Some(parent) = root.filter(|parent| item.depth > parent.depth) {
                    if item.visible_bounds.is_some() {
                        textures
                            .included
                            .insert(item.layer.id.clone(), Arc::clone(&parent.layer));
                    }
                    continue;
                }
                root = None;
                if item.visible_bounds.is_some() && needs_texture(&item.layer, paths) {
                    roots.push(&item.layer);
                    root = Some(item);
                }
            }
        }
        if roots.is_empty() {
            return Ok(textures);
        }
        // Reserve at most 64 MiB of RGBA pixels across the entire document.
        let count = u32::try_from(roots.len()).map_err(|_| "too many composited layers")?;
        textures.budget = (16_777_216 / count).min(1_048_576);
        let previous = previous.filter(|old| {
            old.effects.budget == textures.budget
                && old.state.document.images.len() == document.images.len()
                && document.images.iter().all(|(id, image)| {
                    old.state
                        .document
                        .images
                        .get(id)
                        .is_some_and(|last| Arc::ptr_eq(image, last))
                })
        });
        roots.retain(|layer| {
            if let Some(old) = previous.and_then(|view| view.effects.layers.get(&layer.id))
                && Arc::ptr_eq(layer, &old.layer)
            {
                textures.layers.insert(layer.id.clone(), Arc::clone(old));
                return false;
            }
            true
        });
        textures.render(document, &roots)?;
        Ok(textures)
    }

    /// Независимые поддеревья делят один бюджет пикселей. Уже готовые текстуры сюда не попадают.
    fn render(&mut self, document: &Document, layers: &[&Arc<Layer>]) -> Result<(), String> {
        const MAX_WORKERS: usize = 4;
        let budget = self.budget;
        let render = |layer: &&Arc<Layer>| {
            let preview = etch_exchange::effect_preview(document, layer, budget)
                .map_err(|error| format!("Эффекты слоя «{}». {error}", layer.name))?;
            let pixels = ColorImage::from_rgba_unmultiplied(preview.size, &preview.rgba);
            let texture = Texture {
                layer: Arc::clone(layer),
                frame: preview.frame,
                picture: Picture::from_pixels(pixels),
            };
            Ok::<_, String>((layer.id.clone(), Arc::new(texture)))
        };
        // Не создаём потоки для одиночных правок и маленьких документов.
        if cfg!(target_arch = "wasm32") || layers.len() < MAX_WORKERS {
            for layer in layers {
                let (id, texture) = render(layer)?;
                self.layers.insert(id, texture);
            }
            return Ok(());
        }
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(MAX_WORKERS));
        std::thread::scope(|scope| {
            let mut jobs = Vec::new();
            // Соседние слои одной страницы часто имеют одинаковую стоимость. Делим их между потоками.
            for start in 0..workers {
                let job = std::thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        layers
                            .iter()
                            .skip(start)
                            .step_by(workers)
                            .map(render)
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .map_err(|why| format!("Не удалось запустить подготовку эффектов. {why}"))?;
                jobs.push(job);
            }
            for job in jobs {
                let textures = job
                    .join()
                    .map_err(|_| "Поток подготовки эффектов завершился аварийно")??;
                self.layers.extend(textures);
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{Canvas, worker::View};
    use eframe::egui::{self, Rect, TextureId, epaint::Primitive, pos2};
    use etch_core::{
        document::{Bounds, Document, Kind, Layer, Page},
        effects::Shadow,
        protocol::Snapshot,
    };
    use std::sync::Arc;

    fn sample() -> Arc<Snapshot> {
        let bounds = Bounds::new(0., 0., 10., 10.);
        let child = Layer::new("child", "Box", Kind::Rectangle, bounds, "#0000FF");
        let mut group = Layer::new(
            "layer",
            "Group",
            Kind::Group {
                children: vec![Arc::new(child)],
            },
            bounds,
            "#000000",
        );
        group.effects.shadows.push(Shadow {
            x: 20.,
            y: 0.,
            opacity: 1.,
            blur: 0.,
            ..Shadow::default()
        });
        let mut page = Page::new("p", "Page");
        page.layers.push(Arc::new(group));
        Arc::new(Snapshot::new(Document::new("doc", "Document", vec![page])))
    }

    #[test]
    fn translucent_board_with_two_lines_and_a_child_reaches_the_gpu_as_one_layer() {
        use etch_core::document::{Alignment, Stroke};
        let bounds = Bounds::new(0., 0., 100., 40.);
        let child = Layer::new("child", "Photo", Kind::Rectangle, bounds, "#FFFF00");
        let mut board = Layer::new(
            "frame",
            "Frame",
            Kind::Board {
                children: vec![Arc::new(child)],
            },
            bounds,
            "#FFFFFF",
        );
        board.opacity = 0.5;
        let ink = |width, color: &str| Stroke {
            width,
            color: color.to_owned(),
            alignment: Alignment::Inner,
            ..Stroke::default()
        };
        board.stroke = ink(4., "#00FF00");
        board.additional_strokes = vec![ink(12., "#0000FF")];
        let mut page = Page::new("p", "Page");
        page.layers.push(Arc::new(board));
        let view = View::build(
            Arc::new(Snapshot::new(Document::new("doc", "Document", vec![page]))),
            None,
        )
        .expect("prepared");
        let ctx = egui::Context::default();
        let area = Rect::from_min_max(pos2(0., 0.), pos2(100., 40.));
        let canvas = Canvas::default();
        let scene = &view.scenes[0];
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let layers = scene.visible(bounds).into_iter().map(|item| (item, ()));
            for (item, (), phase) in crate::viewport::paint_order(scene, layers) {
                view.paint_layer(&canvas, ui.painter(), area, scene, item, phase);
            }
        });
        let updates = std::mem::take(&mut out.textures_delta.set);
        out.textures_delta.clear();
        let meshes = ctx.tessellate(out.shapes, out.pixels_per_point);
        assert_eq!(meshes.len(), 1);
        let Primitive::Mesh(mesh) = &meshes[0].primitive else {
            panic!("no mesh")
        };
        assert_ne!(mesh.texture_id, TextureId::default());
        assert!(
            mesh.vertices
                .iter()
                .all(|v| (127..=128).contains(&v.color.a()))
        );
        let delta = updates.get(&mesh.texture_id).expect("texture uploaded");
        let egui::ImageData::Color(image) = &delta[0].image;
        let [w, h] = image.resolution();
        for (x, color) in [
            (2, egui::Color32::GREEN),
            (8, egui::Color32::BLUE),
            (16, egui::Color32::YELLOW),
        ] {
            assert_eq!(image[(x * w / 100, h / 2)], color);
        }
    }

    #[test]
    fn isolating_a_child_of_a_composited_group_paints_it_without_the_parent() {
        let view = View::build(sample(), None).expect("prepare effects");
        let ctx = egui::Context::default();
        let canvas = Canvas::default();
        let scene = view.scenes[0].isolated(&["child".into()]);
        let area = Rect::from_min_max(pos2(0., 0.), pos2(40., 20.));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for item in scene.visible(Bounds::new(0., 0., 40., 20.)) {
                view.paint_layer(
                    &canvas,
                    ui.painter(),
                    area,
                    &scene,
                    item,
                    crate::viewport::Phase::Whole,
                );
            }
        });
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(|clip| {
            matches!(&clip.shape,egui::Shape::Rect(rect) if rect.fill == egui::Color32::BLUE)
        }));
    }

    #[test]
    fn dragging_a_child_shows_its_moved_shape_before_the_filtered_group_is_rebuilt() {
        let view = View::build(sample(), None).expect("prepare effects");
        let ctx = egui::Context::default();
        let canvas = Canvas {
            gesture: Some(crate::canvas::Gesture::Move {
                relocation: None,
                ids: vec!["child".into()],
                feedback: [None; 2],
                base: 0,
                start: pos2(0., 0.),
                delta: egui::vec2(16., 0.),
            }),
            ..Canvas::default()
        };
        let scene = &view.scenes[0];
        let area = Rect::from_min_max(pos2(0., 0.), pos2(40., 20.));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for item in scene.visible(Bounds::new(0., 0., 40., 20.)) {
                view.paint_layer(
                    &canvas,
                    ui.painter(),
                    area,
                    scene,
                    item,
                    crate::viewport::Phase::Whole,
                );
            }
        });
        out.textures_delta.clear();
        let meshes = ctx.tessellate(out.shapes, out.pixels_per_point);
        assert!(
            meshes.iter().any(|clip| {
                matches!(&clip.primitive, Primitive::Mesh(mesh) if mesh.vertices.iter().any(|v| {
                    v.pos.x > 20. && v.color.b() > v.color.r()
                }))
            }),
            "the child should follow the pointer during a drag"
        );
    }

    #[test]
    fn preparing_multiple_effects_preserves_every_layer_and_its_own_pixels() {
        // Больше 16 слоёв делят общий бюджет. Последний поток получает неполную порцию.
        const COUNT: u16 = 19;
        let mut state = (*sample()).clone();
        let page = &mut state.document.pages[0];
        let first = Arc::clone(&page.layers[0]);
        for i in 1..COUNT {
            let mut layer = (*first).clone();
            layer.id = format!("shadow-{i}");
            layer.kind = Kind::Rectangle;
            layer.effects.shadows[0].x = f32::from(i);
            page.layers.push(Arc::new(layer));
        }
        let view = View::build(Arc::new(state), None).expect("effects");
        let ctx = egui::Context::default();
        for layer in &view.state.document.pages[0].layers {
            let expected = etch_exchange::effect_preview(
                &view.state.document,
                layer,
                16_777_216 / u32::from(COUNT),
            )
            .expect("individual preview");
            let texture = &view.effects.layers[&layer.id];
            assert_eq!(texture.frame, expected.frame);
            let mut id = None;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                id = texture.picture.texture(ui.ctx());
            });
            let delta = output
                .textures_delta
                .set
                .get(&id.expect("texture"))
                .and_then(|changes| changes.first())
                .expect("uploaded");
            let egui::ImageData::Color(pixels) = &delta.image;
            let pixels = Arc::clone(pixels);
            output.textures_delta.clear();
            assert_eq!(
                pixels.as_ref(),
                &egui::ColorImage::from_rgba_unmultiplied(expected.size, &expected.rgba)
            );
        }
    }

    #[test]
    fn a_shadow_is_visible_when_its_source_is_offscreen_and_the_texture_is_reused() {
        let state = sample();
        let view = View::build(Arc::clone(&state), None).expect("prepare effects");
        let ctx = egui::Context::default();
        let texture = |view: &View, x: f32| {
            let mut canvas = Canvas::default();
            canvas.camera.x = x;
            let area = Rect::from_min_max(pos2(0., 0.), pos2(12., 10.));
            let scene = &view.scenes[0];
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                for item in scene.visible(Bounds::new(x, 0., 12., 10.)) {
                    view.paint_layer(
                        &canvas,
                        ui.painter(),
                        area,
                        scene,
                        item,
                        crate::viewport::Phase::Whole,
                    );
                }
            });
            out.textures_delta.clear();
            ctx.tessellate(out.shapes, out.pixels_per_point)
                .iter()
                .filter_map(|clip| {
                    if let Primitive::Mesh(mesh) = &clip.primitive {
                        Some(mesh.texture_id)
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
        };
        let on_screen = texture(&view, 0.);
        assert_eq!(on_screen.len(), 1);
        assert_ne!(on_screen[0], TextureId::default());
        let next = View::build(state, Some(&view)).expect("rebuild after unrelated update");
        assert_eq!(texture(&next, 15.), on_screen);
    }
}
