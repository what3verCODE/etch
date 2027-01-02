//! Build reusable triangle buffers on the document worker, not during navigation.
pub mod fills;
use self::fills::Textures;
use eframe::egui::{
    Color32, Rect,
    epaint::{Mesh, Vertex},
    vec2,
};
use etch_core::{
    document::{Alignment, Kind, Layer, Pattern, Stroke},
    scene::Scene,
};
use kurbo::{BezPath, PathEl, Point, Shape as _};
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, LineCap, LineJoin,
    StrokeOptions, StrokeTessellator, StrokeVertex, VertexBuffers, math, path::Path,
};
use num_traits::ToPrimitive as _;
use std::{collections::HashMap, sync::Arc};

const MAX_SEGMENTS: usize = 262_144;
type Geometry = VertexBuffers<math::Point, u32>;
pub type Paths = HashMap<String, Arc<Triangles>>;

enum Mapping<'a> {
    Local,
    Gradient(&'a etch_core::gradient::Gradient),
    Image {
        origin: eframe::egui::Vec2,
        scale: eframe::egui::Vec2,
    },
}

impl Mapping<'_> {
    /// Градиент задаётся на фигуре, изображение обводки — на расширенной рамке.
    fn uv(&self, local: [f32; 2]) -> eframe::egui::Pos2 {
        match self {
            Self::Local => local.into(),
            Self::Gradient(gradient) => gradient.uv(local).into(),
            Self::Image { origin, scale } => {
                (*origin + *scale * eframe::egui::Vec2::from(local)).to_pos2()
            }
        }
    }
}

/// Один проход по геометрии фигуры. Каждый снимок имеет своё окно и свою текстуру.
struct PaintPass<'a> {
    frame: Rect,
    triangles: &'a Geometry,
    color: Color32,
    texture: Option<eframe::egui::TextureId>,
    axes: Mapping<'a>,
    alpha: f32,
    clip: Option<Rect>,
}

impl PaintPass<'_> {
    /// Кадрирует треугольники до применения преобразования слоя и маски его родителя.
    fn submit(
        self,
        paint: &crate::viewport::composite::Paint,
        rect: Rect,
        size: etch_core::document::Bounds,
    ) {
        let Self {
            frame,
            triangles,
            color,
            texture,
            axes,
            alpha,
            clip,
        } = self;
        if triangles.indices.is_empty() || !frame.is_positive() {
            return;
        }
        let scale = frame.size() / vec2(size.width, size.height);
        let vertices = triangles
            .vertices
            .iter()
            .map(|point| {
                let pos = frame.min + vec2(point.x, point.y) * scale;
                if texture.is_some() {
                    // Сужаем геометрию, сохраняя исходные оси градиента и изображения.
                    let local = if frame == rect {
                        [point.x / size.width, point.y / size.height]
                    } else {
                        ((pos - rect.min) / rect.size()).into()
                    };
                    Vertex {
                        pos,
                        uv: axes.uv(local),
                        color: Color32::WHITE.gamma_multiply(alpha),
                    }
                } else {
                    Vertex::untextured(pos, color)
                }
            })
            .collect();
        let mesh = Mesh {
            indices: triangles.indices.clone(),
            vertices,
            texture_id: texture.unwrap_or_default(),
        };
        if let Some(window) = clip.filter(|w| !w.contains_rect(rect)) {
            paint.windowed_mesh(mesh, window);
        } else {
            paint.mesh(mesh);
        }
    }
}

struct Line {
    mesh: Geometry,
    texture: Option<Arc<crate::worker::Picture>>,
}

pub struct Triangles {
    layer: Arc<Layer>,
    texture: Option<Arc<crate::worker::Picture>>,
    photo_ramps: Box<[Option<Arc<crate::worker::Picture>>]>,
    texture_side: u16,
    fill: Geometry,
    strokes: Vec<Line>,
    rasterize: bool,
}

// Older Etch files can carry a frame around a text box. Plain groups, masks
// and definitions have no outline of their own, regardless of dash style.
pub fn outlines(layer: &Layer) -> impl Iterator<Item = &Stroke> {
    let painted = match layer.kind {
        Kind::SvgDefinitions { .. } => false,
        Kind::Group { .. } => layer.path().is_some() && layer.combination.is_boolean(),
        _ => true,
    };
    layer
        .visible_strokes()
        .rev()
        .filter(move |s| painted && !s.glyphs && s.opacity > 0.)
}

pub fn prepare(scenes: &[Arc<Scene>], previous: Option<&Paths>) -> Result<Paths, String> {
    let mut paths = HashMap::new();
    let mut textures = Textures::for_scenes(scenes);
    for item in scenes.iter().flat_map(|scene| &scene.items) {
        let layer = &item.layer;
        if layer.path().is_none()
            && !fills::textured(layer)
            && layer.visible_strokes().all(|s| {
                s.pattern == Pattern::Solid
                    && s.solid_color()
                    && !s.uneven()
                    && !s.clip_primitive(layer.bounds)
            })
        {
            continue;
        }
        let geometry = if let Some(old) = previous.and_then(|cache| cache.get(&layer.id))
            && Arc::ptr_eq(layer, &old.layer)
            && (old.texture_side == textures.side
                || (old.texture.is_none()
                    && old.photo_ramps.iter().all(Option::is_none)
                    && old.strokes.iter().all(|line| line.texture.is_none())))
        {
            Arc::clone(old)
        } else {
            Arc::new(Triangles::new(layer, &mut textures)?)
        };
        paths.insert(layer.id.clone(), geometry);
    }
    Ok(paths)
}

fn outline(layer: &Layer, offset: f32) -> BezPath {
    let bounds = layer.bounds;
    if let Some(path) = layer.path() {
        return path.placed(layer.path_bounds(etch_core::document::Bounds::new(
            0.,
            0.,
            bounds.width,
            bounds.height,
        )));
    }
    let offset = offset.max(-bounds.width.min(bounds.height) / 2.);
    let rect = kurbo::Rect::new(
        -f64::from(offset),
        -f64::from(offset),
        f64::from(bounds.width + offset),
        f64::from(bounds.height + offset),
    );
    if matches!(layer.kind, Kind::Ellipse) {
        kurbo::Ellipse::from_rect(rect).to_path(0.055)
    } else if layer.radius > 0. || layer.radii.is_some() {
        layer.corner_path(
            etch_core::document::Bounds::new(0., 0., bounds.width, bounds.height),
            offset,
        )
    } else {
        rect.to_path(0.055)
    }
}

fn geometry(commands: impl Iterator<Item = PathEl>) -> Result<Path, String> {
    let project = |p: Point| {
        math::point(
            p.x.to_f32().unwrap_or_default(),
            p.y.to_f32().unwrap_or_default(),
        )
    };
    let mut segments = Path::builder();
    let mut open = false;
    let mut start = None;
    for (index, command) in commands.enumerate() {
        if index >= MAX_SEGMENTS {
            return Err("excessive number of stroke segments".into());
        }
        // After Z the current SVG point is the start of the closed subpath.
        // kurbo can emit a final line to that point for an unbroken dash.
        // Lyon requires a fresh begin before any subsequent edge.
        if !open && !matches!(command, PathEl::MoveTo(_) | PathEl::ClosePath) {
            let origin = start.ok_or("path starts without a move")?;
            if matches!(command,PathEl::LineTo(p) if p==origin) {
                continue;
            }
            segments.begin(project(origin));
            open = true;
        }
        match command {
            PathEl::MoveTo(p) => {
                start = Some(p);
                if open {
                    segments.end(false);
                }
                segments.begin(project(p));
                open = true;
            }
            PathEl::LineTo(p) => {
                segments.line_to(project(p));
            }
            PathEl::QuadTo(a, p) => {
                segments.quadratic_bezier_to(project(a), project(p));
            }
            PathEl::CurveTo(a, b, p) => {
                segments.cubic_bezier_to(project(a), project(b), project(p));
            }
            PathEl::ClosePath => {
                if open {
                    segments.close();
                    open = false;
                }
            }
        }
    }
    if open {
        segments.end(false);
    }
    Ok(segments.build())
}

const TOLERANCE: f32 = 0.075;

fn filled(outline: &BezPath, rule: FillRule) -> Result<Geometry, String> {
    let options = FillOptions::default()
        .with_fill_rule(rule)
        .with_tolerance(TOLERANCE);
    let mut ink = Geometry::new();
    FillTessellator::new()
        .tessellate_path(
            &geometry(outline.iter())?,
            &options,
            &mut BuffersBuilder::new(&mut ink, |vertex: FillVertex<'_>| vertex.position()),
        )
        .map_err(|e| format!("fill: {e}"))?;
    Ok(ink)
}

fn rule(layer: &Layer) -> FillRule {
    if layer
        .path()
        .is_some_and(etch_core::vector::Vector::even_odd)
    {
        FillRule::EvenOdd
    } else {
        FillRule::NonZero
    }
}

fn dash(border: &BezPath, stroke: &Stroke) -> Result<BezPath, String> {
    let lengths: Vec<_> = stroke
        .pattern
        .lengths(stroke.width)
        .into_iter()
        .map(f64::from)
        .collect();
    if lengths.is_empty() {
        return Ok(border.clone());
    }
    let dashed: BezPath = kurbo::dash(border.iter(), 0., &lengths)
        .take(MAX_SEGMENTS + 1)
        .collect();
    if dashed.elements().len() > MAX_SEGMENTS {
        return Err("excessive number of stroke segments".into());
    }
    Ok(dashed)
}

// Resolve markers together with the shaft so translucent tips never double
// the opacity. Inner and outer edges are cut out of a double-width outline.
fn stroke_shape(
    border: &BezPath,
    line: &Stroke,
    side: Alignment,
    mut markers: BezPath,
) -> Result<BezPath, String> {
    let cap = match line.line_cap() {
        etch_core::stroke::Cap::Round => kurbo::Cap::Round,
        etch_core::stroke::Cap::Square => kurbo::Cap::Square,
        _ => kurbo::Cap::Butt,
    };
    let width = f64::from(line.width) * if side == Alignment::Center { 1. } else { 2. };
    let style = kurbo::Stroke::new(width)
        .with_caps(cap)
        .with_join(kurbo::Join::Round);
    let shaft = kurbo::stroke(
        dash(border, line)?.iter(),
        &style,
        &kurbo::StrokeOpts::default(),
        f64::from(TOLERANCE),
    );
    if markers.is_empty() {
        return Ok(shaft);
    }
    if shaft.area() < 0. {
        markers.extend(shaft.reverse_subpaths().iter());
    } else {
        markers.extend(shaft.iter());
    }
    Ok(markers)
}

fn stroke_mesh(layer: &Layer, line: &Stroke) -> Result<Geometry, String> {
    let frame = etch_core::document::Bounds::new(0., 0., layer.bounds.width, layer.bounds.height);
    if let Some(band) = line.band(layer, frame) {
        return filled(&band, FillRule::EvenOdd);
    }
    let (side, offset) = layer.path().map_or_else(
        || {
            if line.clip_primitive(layer.bounds) {
                (line.alignment, 0.)
            } else {
                (Alignment::Center, line.offset())
            }
        },
        |path| (line.path_alignment(path), 0.),
    );
    let border = outline(layer, offset);
    let markers = line.markers(&border);
    if side != Alignment::Center || !markers.is_empty() {
        let path = stroke_shape(&border, line, side, markers)?;
        let clipped = etch_core::combination::clip_stroke(
            path,
            &border,
            rule(layer) == FillRule::EvenOdd,
            side,
        )?;
        return filled(&clipped, FillRule::NonZero);
    }

    let shape = if line.pattern == Pattern::Solid {
        geometry(border.iter())?
    } else {
        geometry(dash(&border, line)?.iter())?
    };
    let cap = match line.line_cap() {
        etch_core::stroke::Cap::Round => LineCap::Round,
        etch_core::stroke::Cap::Square => LineCap::Square,
        _ => LineCap::Butt,
    };
    let options = StrokeOptions::default()
        .with_line_cap(cap)
        .with_line_join(LineJoin::Round)
        .with_line_width(line.width)
        .with_tolerance(TOLERANCE);
    let mut ink = Geometry::new();
    StrokeTessellator::new()
        .tessellate_path(
            &shape,
            &options,
            &mut BuffersBuilder::new(&mut ink, |vertex: StrokeVertex<'_, '_>| vertex.position()),
        )
        .map_err(|e| format!("stroke: {e}"))?;
    Ok(ink)
}

impl Triangles {
    fn new(layer: &Arc<Layer>, textures: &mut Textures) -> Result<Self, String> {
        // У сложной заливки кадр меняется во время перетаскивания. Храним только палитры градиентов.
        let (texture, photo_ramps) = if fills::photo_stack(layer) {
            (
                None,
                layer
                    .fills()
                    .map(|(_, _, gradient)| textures.single(layer, gradient))
                    .collect::<Box<[_]>>(),
            )
        } else {
            (textures.get(layer), Box::default())
        };
        let fill = if layer.combination.is_mask()
            || ((layer.path().is_some() || texture.is_some() || !photo_ramps.is_empty())
                && layer.has_fill())
        {
            filled(&outline(layer, 0.), rule(layer))
                .map_err(|e| format!("path {} {e}", layer.id))?
        } else {
            Geometry::new()
        };
        let mut strokes = Vec::new();
        let mut rasterize = false;
        for line in outlines(layer) {
            let Ok(mesh) = stroke_mesh(layer, line) else {
                // A very complex outline can exceed the boolean budget.
                // Keep the layer editable and draw the original SVG on the worker.
                rasterize = true;
                break;
            };
            strokes.push(Line {
                mesh,
                texture: textures.single(layer, &line.gradient),
            });
        }
        Ok(Self {
            layer: Arc::clone(layer),
            texture,
            photo_ramps,
            texture_side: textures.side,
            fill,
            strokes,
            rasterize,
        })
    }

    pub const fn needs_texture(&self) -> bool {
        self.rasterize
    }

    pub fn mask(&self, rect: Rect) -> impl Iterator<Item = [eframe::egui::Pos2; 3]> {
        let frame = self.layer.bounds;
        let scale = vec2(rect.width() / frame.width, rect.height() / frame.height);
        self.fill
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(move |indices| {
                indices.map(|index| {
                    let point = self.fill.vertices[index as usize];
                    rect.min + vec2(point.x, point.y) * scale
                })
            })
    }

    /// Слои с фотографиями требуют отдельных проходов, чтобы тон и изображение можно было поменять местами.
    fn photo_passes(
        &self,
        ctx: &eframe::egui::Context,
        view: &crate::worker::View,
        rect: Rect,
        frame: Rect,
        opacity: f32,
        drag: Option<&crate::canvas::Drag>,
    ) -> impl Iterator<Item = PaintPass<'_>> {
        self.photo_ramps
            .iter()
            .enumerate()
            .rev()
            .zip(
                self.layer
                    .fills()
                    .rev()
                    .zip(self.layer.paint_images().rev()),
            )
            .filter_map(move |((index, ramp), ((hex, amount, gradient), source))| {
                let alpha = amount * opacity;
                let color = crate::style::color(hex).gamma_multiply(alpha);
                let Some((asset, fit)) = source else {
                    let texture = ramp.as_ref().and_then(|image| image.texture(ctx));
                    return Some(PaintPass {
                        frame,
                        triangles: &self.fill,
                        color,
                        texture,
                        axes: Mapping::Gradient(gradient),
                        alpha,
                        clip: None,
                    });
                };
                let fit = drag
                    .and_then(|gesture| gesture.image_fit(&self.layer.id, index))
                    .unwrap_or(fit);
                let photo = view.state.document.images.get(asset)?;
                let texture = view.images.get(asset)?.texture(ctx)?;
                let window = etch_core::document::Bounds::new(0., 0., rect.width(), rect.height());
                let image = photo.frame(window, fit);
                let span = vec2(image.width, image.height);
                let axes = Mapping::Image {
                    origin: -vec2(image.x, image.y) / span,
                    scale: rect.size() / span,
                };
                let clip = |b: etch_core::document::Bounds| {
                    Rect::from_min_size(rect.min + vec2(b.x, b.y), vec2(b.width, b.height))
                };
                let region = clip(image)
                    .intersect(clip(fit.destination(window)))
                    .intersect(rect);
                Some(PaintPass {
                    frame,
                    triangles: &self.fill,
                    color,
                    texture: Some(texture),
                    axes,
                    alpha,
                    clip: Some(region),
                })
            })
    }

    /// Рисует заливку и обводку в порядке, заданном фазой отрисовки.
    pub fn paint(
        &self,
        paint: &crate::viewport::composite::Paint,
        view: &crate::worker::View,
        rect: Rect,
        phase: crate::viewport::Phase,
        opacity: f32,
        drag: Option<&crate::canvas::Drag>,
    ) {
        use crate::viewport::Phase;
        let size = self.layer.bounds;
        let visible = phase != Phase::Border && !self.fill.indices.is_empty();
        let frame = if self.layer.inset_fill() {
            rect.shrink(1. / paint.painter.ctx().pixels_per_point())
        } else {
            rect
        };
        let fill = (visible && self.photo_ramps.is_empty()).then(|| {
            let texture = self
                .texture
                .as_ref()
                .and_then(|picture| picture.texture(paint.painter.ctx()));
            let (axes, alpha) = if self.layer.additional_fills.is_empty() {
                (
                    Mapping::Gradient(&self.layer.gradient),
                    opacity * self.layer.fill_opacity,
                )
            } else {
                (Mapping::Local, opacity)
            };
            PaintPass {
                frame,
                triangles: &self.fill,
                color: fills::solid(&self.layer, opacity),
                texture,
                axes,
                alpha,
                clip: None,
            }
        });
        let photos = self
            .photo_passes(paint.painter.ctx(), view, rect, frame, opacity, drag)
            .take(if visible { self.photo_ramps.len() } else { 0 });
        let lines = outlines(&self.layer);
        let strokes = self.strokes.iter().zip(lines).filter_map(|(line, stroke)| {
            let alpha = opacity * stroke.opacity;
            let ink = crate::style::color(&stroke.color).gamma_multiply(alpha);
            let ctx = paint.painter.ctx();
            let (texture, axes) = if let Some(image) = &stroke.image {
                let resource = view.state.document.images.get(&image.asset)?;
                let texture = view.images.get(&image.asset)?.texture(ctx)?;
                let [u, v, w, h] = image.source(resource, size);
                let dest = stroke.image_bounds(size);
                let factor = vec2(w / dest.width, h / dest.height);
                let origin = vec2(u, v) + vec2(size.x - dest.x, size.y - dest.y) * factor;
                let scale = vec2(size.width, size.height) * factor;
                (Some(texture), Mapping::Image { origin, scale })
            } else {
                let texture = line
                    .texture
                    .as_ref()
                    .and_then(|picture| picture.texture(ctx));
                (texture, Mapping::Gradient(&stroke.gradient))
            };
            Some(PaintPass {
                frame: rect,
                triangles: &line.mesh,
                color: ink,
                texture,
                axes,
                alpha,
                clip: None,
            })
        });
        for pass in fill
            .into_iter()
            .chain(photos)
            .chain(strokes.take(if phase == Phase::Body {
                0
            } else {
                self.strokes.len()
            }))
        {
            pass.submit(paint, rect, size);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Два обрезанных изображения кругового аватара используют разные координаты в одном силуэте.
    #[test]
    fn the_avatar_uses_two_ordered_textures_and_both_crop_windows_on_the_same_ellipse() {
        use eframe::egui;
        use etch_core::{
            document::{Document, Page},
            media::Raster,
            protocol::Snapshot,
        };
        let shape: Layer = serde_json::from_value(serde_json::json!({
            "id":"a","name":"Avatar","kind":{"type":"ellipse"},
            "bounds":{"x":24,"y":32,"width":60,"height":96},
            "fill":"#FFFFFF","fill_opacity":0.35,
            "fill_image":{"asset":"front","fit":{"window":{
                "bounds":{"x":-0.2,"y":0,"width":1.2,"height":1},"keep_aspect_ratio":true
            }}},
            "additional_fills":[{"color":"#000000","image":{"asset":"back","fit":{
                "crop":{"x":0.375,"y":0,"width":0.625,"height":1}
            }}}]
        }))
        .expect("shape");
        let bounds = shape.bounds;
        let mut page = Page::new("one", "Test");
        page.layers.push(Arc::new(shape));
        let mut doc = Document::new("doc", "Document", vec![page]);
        let top = Raster::from_rgba([3, 4], [[16, 85, 157, 255]; 12].into_iter()).expect("front");
        let bottom =
            Raster::from_rgba([4, 4], [[100, 200, 50, 255]; 16].into_iter()).expect("back");
        doc.images.insert("front".into(), Arc::new(top));
        doc.images.insert("back".into(), Arc::new(bottom));
        let view =
            crate::worker::View::build(Arc::new(Snapshot::new(doc)), None).expect("prepared");
        let canvas = crate::Canvas::default();
        let scene = &view.scenes[0];
        let ctx = egui::Context::default();
        let area = Rect::from_min_size(egui::Pos2::ZERO, vec2(200., 200.));
        let frame = canvas.screen(area, bounds);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            view.paint_layer(
                &canvas,
                ui.painter(),
                area,
                scene,
                scene.get("a").expect("avatar"),
                crate::viewport::Phase::Whole,
            );
        });
        out.textures_delta.clear();
        let mut meshes = out.shapes.into_iter().filter_map(|clip| match clip.shape {
            egui::Shape::Mesh(mesh) => Some(mesh),
            _ => None,
        });
        for (asset, offset, width, alpha) in [("back", 0.6, 1.6, 255), ("front", 0.2, 1.2, 89)] {
            let mesh = meshes.next().expect("texture");
            assert_eq!(
                mesh.texture_id,
                view.images[asset].texture(&ctx).expect("texture")
            );
            assert!(mesh.indices.len() > 6);
            for vertex in &mesh.vertices {
                let unit = (vertex.pos - frame.min) / frame.size();
                assert!(
                    (unit - vec2(0.5, 0.5)).length() < 0.502,
                    "corners must stay outside the photo"
                );
                assert!((vertex.uv.x - (unit.x + offset) / width).abs() < 0.001);
                assert!((vertex.uv.y - unit.y).abs() < 0.001);
                assert_eq!(vertex.color.a(), alpha);
            }
        }
        assert!(meshes.next().is_none());
    }

    #[test]
    fn side_strokes_inset_solid_and_textured_fills_by_one_screen_pixel_only() {
        use eframe::egui;
        use etch_core::{
            document::{Document, Page},
            protocol::Snapshot,
        };
        for textured in [false, true] {
            let mut raw = serde_json::json!({
                "id":"a","name":"Panel","kind":{"type":"rectangle"},
                "bounds":{"x":12,"y":12,"width":80,"height":40},"fill":"#FF0000",
                "stroke":{"width":5,"alignment":"inner","sides":{"right":12,"bottom":16,"left":3},"opacity":0.5}
            });
            if textured {
                raw["gradient"] = serde_json::json!({"type":"linear","start":[0,0],"end":[1,0],
                    "stops":[{"offset":0,"color":"#FF0000"},{"offset":1,"color":"#0000FF"}]});
            }
            let layer: Layer = serde_json::from_value(raw).expect("layer");
            let bounds = layer.bounds;
            let mut page = Page::new("one", "Test");
            page.layers.push(Arc::new(layer));
            let doc = Document::new("doc", "Document", vec![page]);
            let view =
                crate::worker::View::build(Arc::new(Snapshot::new(doc)), None).expect("view");
            let scene = &view.scenes[0];
            for (zoom, density) in [(1., 1.), (1.25, 2.), (2., 1.)] {
                let mut canvas = crate::Canvas::default();
                canvas.camera.zoom = zoom;
                let area = Rect::from_min_size(egui::Pos2::ZERO, vec2(260., 200.));
                let frame = canvas.screen(area, bounds);
                let ctx = egui::Context::default();
                ctx.set_pixels_per_point(density);
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    view.paint_layer(
                        &canvas,
                        ui.painter(),
                        area,
                        scene,
                        scene.get("a").expect("shape"),
                        crate::viewport::Phase::Whole,
                    );
                });
                output.textures_delta.clear();
                let mut fill = Rect::NOTHING;
                let mut stroke = Rect::NOTHING;
                for clip in output.shapes {
                    match clip.shape {
                        egui::Shape::Rect(shape) => fill = shape.rect,
                        egui::Shape::Mesh(mesh)
                            if mesh.texture_id == egui::TextureId::default() =>
                        {
                            stroke = mesh.calc_bounds();
                        }
                        egui::Shape::Mesh(mesh) => {
                            fill = mesh.calc_bounds();
                            for vertex in &mesh.vertices {
                                let x = (vertex.pos.x - frame.min.x) / frame.width();
                                assert!((vertex.uv.x - x).abs() < 0.001);
                            }
                        }
                        _ => {}
                    }
                }
                assert_eq!(stroke, frame);
                assert_eq!(fill, frame.shrink(1. / density));
            }
        }
    }

    #[test]
    fn canvas_uses_independent_coordinates_for_a_cropped_photo_and_a_vertical_gradient() {
        use eframe::egui;
        use etch_core::{
            document::{Document, Page},
            media::Raster,
            protocol::Snapshot,
        };
        let shape: Layer = serde_json::from_value(serde_json::json!({
            "id":"a","name":"Overprint","kind":{"type":"rectangle"},
            "bounds":{"x":24,"y":32,"width":100,"height":100},
            "fill":"#FFFFFF","fill_opacity":0,
            "stroke":{"image":{"asset":"photo","keep_aspect_ratio":true},"width":8,"alignment":"inner"},
            "additional_strokes":[{"width":6,"alignment":"outer","opacity":0.5,
                "gradient":{"type":"linear","start":[0,1],"end":[0,0],
                    "stops":[{"offset":0,"color":"#FF0000"},{"offset":1,"color":"#0000FF"}]}}]
        })).expect("shape");
        let bounds = shape.bounds;
        let mut page = Page::new("one", "Test");
        page.layers.push(Arc::new(shape));
        let mut doc = Document::new("doc", "Document", vec![page]);
        let image =
            Raster::from_rgba([4, 1], [[100, 200, 50, 255]; 4].into_iter()).expect("raster");
        doc.images.insert("photo".into(), Arc::new(image));
        let view =
            crate::worker::View::build(Arc::new(Snapshot::new(doc)), None).expect("prepared");
        let canvas = crate::Canvas::default();
        let scene = &view.scenes[0];
        let ctx = egui::Context::default();
        let area = Rect::from_min_size(egui::Pos2::ZERO, vec2(200., 200.));
        let frame = canvas.screen(area, bounds);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            view.paint_layer(
                &canvas,
                ui.painter(),
                area,
                scene,
                scene.get("a").expect("shape"),
                crate::viewport::Phase::Whole,
            );
        });
        let photo = view.images["photo"].texture(&ctx).expect("photo texture");
        out.textures_delta.clear();
        let mut checked = [0; 2];
        for clip in out.shapes {
            let egui::Shape::Mesh(mesh) = clip.shape else {
                continue;
            };
            if mesh.texture_id == egui::TextureId::default() {
                continue;
            }
            for vertex in &mesh.vertices {
                let [x, y] = ((vertex.pos - frame.min) / frame.size()).into();
                if mesh.texture_id == photo {
                    assert!((vertex.uv.x - x.mul_add(0.25, 0.375)).abs() < 0.001);
                    assert!((vertex.uv.y - y).abs() < 0.001);
                    assert_eq!(vertex.color.a(), 255);
                    checked[0] += 1;
                } else {
                    assert!((vertex.uv.x - (1. - y)).abs() < 0.001);
                    assert!((vertex.uv.y - 0.5).abs() < 0.001);
                    assert!((127..=128).contains(&vertex.color.a()));
                    checked[1] += 1;
                }
            }
        }
        assert!(checked.into_iter().all(|count| count >= 4), "{checked:?}");
    }

    #[test]
    fn paint_below_a_solid_keeps_its_own_gradient_axes_and_is_blended_once() {
        use eframe::egui;
        let layer:Layer=serde_json::from_value(serde_json::json!({
            "id":"a","name":"Overprint","kind":{"type":"rectangle"},
            "bounds":{"x":20,"y":20,"width":200,"height":120},
            "fill":"#FF0000","fill_opacity":0.5,"opacity":0.25,
            "additional_fills":[
                {"color":"#FFFFFF","opacity":0.5,"gradient":{"type":"linear","start":[0,0],"end":[0,1],
                    "stops":[{"offset":0,"color":"#00FF00"},{"offset":1,"color":"#000000"}]}},
                {"color":"#FFFFFF","gradient":{"type":"linear","start":[1,0],"end":[0,0],
                    "stops":[{"offset":0,"color":"#000000"},{"offset":1,"color":"#0000FF"}]}}
            ]
        })).expect("layer");
        let ctx = egui::Context::default();
        let geometry =
            Triangles::new(&Arc::new(layer), &mut Textures::for_scenes(&[])).expect("mesh");
        let area: f32 = geometry
            .fill
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|triangle| {
                let [a, b, c] = triangle.map(|index| geometry.fill.vertices[index as usize]);
                (b - a).cross(c - a).abs() / 2.
            })
            .sum();
        assert!((area - 24_000.).abs() < 0.001);
        let picture = geometry.texture.expect("paint");
        let mut actual = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            actual = picture.texture(ui.ctx());
        });
        let delta = output
            .textures_delta
            .set
            .get(&actual.expect("valid"))
            .expect("uploaded");
        let egui::ImageData::Color(image) = &delta[0].image;
        let [w, h] = image.resolution();
        for (x, y, green, blue) in [
            (0, 0, 64, 64),
            (w - 1, 0, 64, 0),
            (0, h - 1, 0, 64),
            (w - 1, h - 1, 0, 0),
        ] {
            let value = image[(x, y)];
            assert_eq!(value.a(), 255);
            assert!(
                value.r().abs_diff(128) <= 1
                    && value.g().abs_diff(green) <= 1
                    && value.b().abs_diff(blue) <= 1,
                "{value:?}"
            );
        }
        output.textures_delta.clear();
    }

    #[test]
    fn a_translucent_arrow_paints_its_shaft_and_markers_once() {
        let layer:Layer=serde_json::from_value(serde_json::json!({
            "id":"edge","name":"Arrow","kind":{"type":"path","path":{"d":"M0 10 H100","view_box":{"x":0,"y":0,"width":100,"height":20}}},
            "bounds":{"x":20,"y":20,"width":100,"height":20},"fill":"#778899","fill_opacity":0,
            "stroke":{"width":2,"opacity":0.5,"cap_start":"circle_marker","cap_end":"triangle_arrow"}
        })).expect("arrow");
        let arrow =
            Triangles::new(&Arc::new(layer), &mut Textures::for_scenes(&[])).expect("tessellated");
        let [Line { mesh: stroke, .. }] = &arrow.strokes[..] else {
            panic!("one arrow expected")
        };
        for x in [-1.25, 1.38, 50.7, 98.32, 101.91] {
            let point = math::point(x, 10.36);
            let painted = stroke
                .indices
                .as_chunks::<3>()
                .0
                .iter()
                .filter(|indices| {
                    let [a, b, c] = indices.map(|i| stroke.vertices[i as usize]);
                    let same_side = |a: math::Point, b: math::Point| (b - a).cross(point - a) > 0.;
                    same_side(a, b) == same_side(b, c) && same_side(a, b) == same_side(c, a)
                })
                .count();
            assert_eq!(painted, 1, "overlap at {point:?}");
        }
    }
}
