use super::composite::{Paint, corners, outline};
use super::{Phase, paint_order};
use crate::{
    Editor, Tool,
    canvas::Gesture,
    style::{ACCENT, Fonts, color, slot, text_format},
};
use eframe::egui::{
    Align2, Color32 as Color, FontId, Painter, Rect, Shape, Stroke, StrokeKind, Ui,
    epaint::{EllipseShape, TextShape},
    vec2,
};
use etch_core::{
    document::{Bounds, Kind, Layer, Page},
    scene::{Item, Scene, raster_opacity},
    text::{Align, Direction, Growth, RunCursor},
};

/// Во время правки Flex геометрия строк берётся из предварительной раскладки.
fn paint_text(
    painter: &Paint,
    rect: Rect,
    zoom: f32,
    fill: Color,
    layer: &Layer,
    opacity: f32,
    fonts: &Fonts,
) {
    let Kind::Text {
        text,
        size,
        ranges,
        options,
        ..
    } = &layer.kind
    else {
        return;
    };
    // A continuous zoom would cache a new bitmap at every fractional height.
    // Snap only the glyph raster, then fit its quads to the exact design scale.
    let density = painter.painter.ctx().pixels_per_point();
    let Some(base) = layer.text_style() else {
        return;
    };
    let largest = ranges
        .iter()
        .filter_map(|r| r.style.size)
        .fold(*size, f32::max);
    let requested = largest * zoom;
    let raster = (requested * density).round().clamp(1., 512.) / density;
    let correction = requested / raster;
    let scale = raster / largest;
    let width = if options.growth == Growth::AutoWidth {
        f32::INFINITY
    } else {
        (rect.width() / correction).max(1.0)
    };
    let format = text_format(fonts, base, scale, fill);
    let (align, mut origin) = match options.align {
        Align::Left | Align::Justify => (eframe::egui::Align::Min, rect.min),
        Align::Center => (eframe::egui::Align::Center, rect.center_top()),
        Align::Right => (eframe::egui::Align::Max, rect.right_top()),
    };
    let mut cursor = RunCursor::default();
    let mut append = |job: &mut eframe::egui::text::LayoutJob, part: &str, direction: Direction| {
        if ranges.is_empty() && !direction.needs_reordering(part) {
            job.append(
                &base.case.render(part.trim_start_matches('\n')),
                0.,
                format.clone(),
            );
            return;
        }
        for run in cursor.visual_line(part, base, ranges, direction) {
            let style = run.style;
            let tint =
                color(style.fill).gamma_multiply(raster_opacity(opacity) * style.fill_opacity);
            crate::style::append_text(
                job,
                &run.displayed(),
                text_format(fonts, style, scale, tint),
            );
        }
    };
    if let Some(lines) = layer.positioned_lines() {
        // The stored baselines already include alignment. Only the live resize
        // can differ from the frame used by the typesetter.
        let shift = options
            .vertical_align
            .offset(rect.height(), layer.bounds.height * zoom);
        let mut paragraph = 0;
        for line in lines {
            let (_, direction) = options.line_options(line, &mut paragraph);
            let mut job = eframe::egui::text::LayoutJob::default();
            append(&mut job, &line.text, direction);
            let galley = painter.painter.layout_job(job);
            let Some(row) = galley.rows.first() else {
                continue;
            };
            let Some(glyph) = row.glyphs.first() else {
                continue;
            };
            let baseline =
                row.pos.y + glyph.pos.y + (glyph.font_face_height - glyph.font_face_ascent);
            let origin = rect.min
                + vec2(
                    line.bounds.x * zoom,
                    line.bounds
                        .y
                        .mul_add(zoom, baseline.mul_add(-correction, shift)),
                );
            let scale = line.bounds.width * zoom / galley.size().x.max(0.01);
            painter.text(origin, galley, fill, vec2(scale, correction));
        }
        return;
    }
    let mut job = eframe::egui::text::LayoutJob::default();
    job.wrap.max_width = width;
    job.halign = align;
    append(&mut job, text, options.direction);
    let galley = painter.painter.layout_job(job);
    origin.y += options
        .vertical_align
        .offset(rect.height(), galley.size().y * correction);
    painter.text(origin, galley, fill, vec2(correction, correction));
}

fn screen_radii(layer: &Layer, rect: Rect, zoom: f32, offset: f32) -> [f32; 4] {
    let bounds = Bounds::new(0., 0., rect.width() / zoom, rect.height() / zoom);
    layer.corner_radii(bounds, offset).map(|r| r * zoom)
}

/// Сдвигает только подложку. Границы рамки и область выделения остаются исходными.
fn paint_rectangle(paint: &Paint, rect: Rect, layer: &Layer, zoom: f32, fill: Color) {
    let inset = if layer.inset_fill() {
        1. / paint.painter.ctx().pixels_per_point()
    } else {
        0.
    };
    let frame = rect.shrink(inset);
    if !frame.is_positive() {
        return;
    }
    if layer.radii.is_some() || layer.radius * zoom > 255. {
        let radii = screen_radii(layer, rect, zoom, -inset / zoom);
        paint.add(Shape::convex_polygon(
            outline(frame, radii),
            fill,
            Stroke::NONE,
        ));
    } else {
        paint.add(Shape::rect_filled(
            frame,
            layer.radius.mul_add(zoom, -inset).max(0.),
            fill,
        ));
    }
}

/// Одно и то же окно используется во время перетаскивания и после записи кадра.
fn paint_image(
    paint: &mut Paint,
    view: &crate::worker::View,
    canvas: &crate::Canvas,
    area: Rect,
    layer: &Layer,
    bounds: Bounds,
    alpha: f32,
) {
    let Kind::Image { asset, fit } = &layer.kind else {
        return;
    };
    let rect = canvas.screen(area, bounds);
    let Some(texture) = view
        .images
        .get(asset)
        .and_then(|picture| picture.texture(paint.painter.ctx()))
    else {
        paint.painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "Размер превышает лимит GPU",
            FontId::proportional(12.),
            Color::RED,
        );
        return;
    };
    let fit = canvas
        .transform_drag()
        .and_then(|drag| drag.image_fit(&layer.id, 0))
        .unwrap_or(*fit);
    let frame = view.state.document.images[asset].frame(bounds, fit);
    let image = canvas.screen(area, frame);
    let window = canvas.screen(area, fit.destination(bounds));
    let dest = image.intersect(window).intersect(rect);
    let zoom = canvas.camera.zoom;
    if !dest.is_positive() {
        return;
    }
    let uv = eframe::egui::emath::RectTransform::from_to(
        image,
        Rect::from_min_max(eframe::egui::Pos2::ZERO, eframe::egui::pos2(1., 1.)),
    )
    .transform_rect(dest);
    let tint = Color::WHITE.gamma_multiply(alpha);
    if layer.radii.is_some() || layer.radius * zoom > 255. || (layer.radius > 0. && dest != rect) {
        paint.cropped_image(
            rect,
            screen_radii(layer, rect, zoom, 0.),
            Shape::image(texture, dest, uv, tint),
        );
    } else {
        paint.add(
            eframe::egui::epaint::RectShape::filled(dest, layer.radius * zoom, tint)
                .with_texture(texture, uv),
        );
    }
}

fn stroke_layer(
    paint: &Paint,
    rect: Rect,
    layer: &Layer,
    opacity: f32,
    zoom: f32,
    style: &etch_core::document::Stroke,
) {
    let offset = (style.offset() * zoom).max(-rect.width().min(rect.height()) / 2.);
    let edge = rect.expand(offset);
    let ink = color(&style.color).gamma_multiply(style.opacity * opacity);
    let stroke = Stroke::new(style.width * zoom, ink);
    if matches!(layer.kind, Kind::Ellipse) {
        paint.add(EllipseShape::stroke(
            rect.center(),
            edge.size().max(vec2(0., 0.)) / 2.,
            stroke,
        ));
    } else if layer.radii.is_some() || layer.radius.mul_add(zoom, offset) > 255. {
        let radii = screen_radii(layer, rect, zoom, style.offset());
        paint.add(Shape::closed_line(outline(edge, radii), stroke));
    } else {
        let radius = if layer.radius == 0. {
            0.
        } else {
            layer.radius.mul_add(zoom, offset).max(0.)
        };
        paint.add(Shape::rect_stroke(edge, radius, stroke, StrokeKind::Middle));
    }
}

impl Editor {
    /// Переносимые поддеревья рисуются поверх целевой доски до подтверждения правки.
    fn paint_transfer(
        &self,
        ui: &Ui,
        scene: &Scene,
        viewport: Bounds,
        drag: &crate::canvas::Relocation,
    ) {
        let area = ui.max_rect();
        let p = ui.painter();
        if self.canvas.gesture.is_some()
            && let Some(target) = drag.target().and_then(|id| scene.get(id))
        {
            let rect = self.canvas.screen(area, target.bounds);
            p.add(Shape::closed_line(
                corners(rect, target.transform).to_vec(),
                Stroke::new(2., ACCENT),
            ));
        }
        let layers = self
            .canvas
            .lifted(scene, viewport, drag)
            .into_iter()
            .map(|item| (item, ()));
        for (item, (), phase) in paint_order(scene, layers) {
            self.paint_layer(&self.canvas, p, area, scene, item, phase);
        }
        if self.canvas.gesture.is_some()
            && let Some(slot) = drag.slot()
        {
            slot.draw(&self.canvas, p, area);
        }
    }

    /// Переиспользует неподвижную часть страницы независимо от текущего выделения.
    pub(super) fn paint(&mut self, ui: &Ui, scene: &std::sync::Arc<Scene>, page: &Page) {
        let area = ui.max_rect();
        let p = ui.painter();
        let cam = self.canvas.camera;
        p.rect_filled(area, 0, color(&page.background));
        let viewport = Bounds::new(
            cam.x,
            cam.y,
            area.width() / cam.zoom,
            area.height() / cam.zoom,
        );
        let visible = scene.visible(viewport);
        let moving = self.canvas.relocation();
        let original = crate::Canvas {
            camera: cam,
            ..crate::Canvas::default()
        };
        let copying = moving.is_some_and(crate::canvas::Relocation::copying);
        self.drawn_layers = super::Layers::paint(
            self.drawn_layers.take(),
            ui,
            self,
            scene,
            visible.len(),
            || {
                let mut grids = Vec::new();
                let layers = visible.iter().map(|&item| (item, ()));
                for (item, (), phase) in paint_order(scene, layers) {
                    if copying {
                        self.paint_layer(&original, p, area, scene, item, phase);
                    } else if moving.is_none_or(|drag| !drag.contains(scene, item)) {
                        self.paint_layer(&self.canvas, p, area, scene, item, phase);
                    }
                    if phase != Phase::Border
                        && self.preferences.guides.visible
                        && !item.layer.grids.is_empty()
                    {
                        grids.push(item);
                    }
                }
                self.draw_grids(p, area, viewport, scene, &grids);
            },
        );
        if let Some(drag) = moving {
            self.paint_transfer(ui, scene, viewport, drag);
        }
        self.participant_frames(p, area, page, scene);
        if self.assets.drag.is_none()
            && self.picker.is_none()
            && self.canvas.grid.is_none()
            && self.canvas.tool == Tool::Move
            && self.canvas.path.is_none()
            && self.canvas.gesture.is_none()
            && self.canvas.pending.is_none()
            && !eframe::egui::Popup::is_any_open(ui.ctx())
            && let Some(pos) = ui
                .input(|i| i.pointer.hover_pos())
                .filter(|pos| area.contains(*pos))
            && let Some(item) = self.canvas.pick(
                scene,
                self.canvas.world(area, pos),
                ui.input(|i| i.modifiers.command),
            )
            && (item.parent.is_some()
                || !item.layer.component.is_none()
                || !matches!(item.layer.kind, Kind::Board { .. }))
        {
            p.add(Shape::closed_line(
                corners(self.canvas.screen(area, item.bounds), item.transform).to_vec(),
                Stroke::new(1., ACCENT),
            ));
        }
        if self.canvas.path.is_none() && self.canvas.grid.is_none() {
            self.outline(p, area, scene);
            self.paint_spacing(ui, scene);
        }
        self.draw_gesture(p);
        if self.preferences.panels {
            for item in visible {
                if item.parent.is_none() && matches!(item.layer.kind, Kind::Board { .. }) {
                    let rect = self.canvas.screen(area, self.canvas.preview(scene, item));
                    p.text(
                        rect.min - vec2(0., 6.),
                        Align2::LEFT_BOTTOM,
                        &item.layer.name,
                        FontId::proportional(12.),
                        Color::from_rgb(103, 121, 134),
                    );
                }
            }
        }
    }

    pub(crate) fn paint_layer(
        &self,
        canvas: &crate::Canvas,
        p: &Painter,
        area: Rect,
        scene: &Scene,
        item: &Item,
        phase: Phase,
    ) {
        if self
            .inline
            .as_ref()
            .is_some_and(|draft| draft.id == item.layer.id)
        {
            return;
        }
        let inline = self.inline.as_ref().map(|draft| draft.id.as_str());
        self.view
            .paint_preview(canvas, p, area, scene, (item, phase), inline);
    }
}

impl crate::worker::View {
    pub(crate) fn paint_layer(
        &self,
        canvas: &crate::Canvas,
        p: &Painter,
        area: Rect,
        scene: &Scene,
        item: &Item,
        phase: Phase,
    ) {
        self.paint_preview(canvas, p, area, scene, (item, phase), None);
    }

    fn paint_preview(
        &self,
        canvas: &crate::Canvas,
        p: &Painter,
        area: Rect,
        scene: &Scene,
        (item, phase): (&Item, Phase),
        inline: Option<&str>,
    ) {
        use crate::effects::Display;
        let zoom = canvas.camera.zoom;
        let bounds = canvas.preview(scene, item);
        let rect = canvas.screen(area, bounds);
        let layer = canvas.preview_layer(item);
        let texture = match self.effects.display(&layer.id, scene, canvas, inline) {
            Display::Composited(_) if phase == Phase::Border => return,
            Display::Composited(texture) => Some(texture),
            Display::Live if !layer.combination.is_mask() => None,
            Display::Included | Display::Live => return,
        };
        // Прозрачная рамка всё ещё отсекает потомков. Они рисуются своими проходами.
        if texture.is_none()
            && matches!(
                layer.kind,
                Kind::Board { .. } | Kind::Rectangle | Kind::Ellipse | Kind::Path { .. }
            )
            && layer.fill_opacity == 0.
            && layer.additional_fills.is_empty()
            && !layer.has_stroke()
        {
            return;
        }
        let Some(mut paint) = Paint::new(self, canvas, p, area, scene, item, rect) else {
            return;
        };
        let opacity = raster_opacity(item.opacity);
        if let Some(texture) = texture {
            if let Some(id) = texture.picture.texture(p.ctx()) {
                let uv = Rect::from_min_max(eframe::egui::Pos2::ZERO, eframe::egui::pos2(1., 1.));
                paint.add(Shape::image(
                    id,
                    texture.rect(rect),
                    uv,
                    Color::WHITE.gamma_multiply(opacity),
                ));
            } else {
                paint.painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Размер превышает лимит GPU",
                    FontId::proportional(12.),
                    Color::RED,
                );
            }
            return;
        }
        if phase != Phase::Border {
            let alpha = layer.fill_opacity * opacity;
            let fill = crate::vectors::fills::solid(layer, opacity);
            match &layer.kind {
                Kind::Group { .. } | Kind::SvgDefinitions { .. } | Kind::Path { .. } => (),
                _ if crate::vectors::fills::textured(layer) => (),
                Kind::Board { .. } | Kind::Rectangle => {
                    paint_rectangle(&paint, rect, layer, zoom, fill);
                }
                Kind::Image { .. } => {
                    paint_image(&mut paint, self, canvas, area, layer, bounds, alpha);
                }
                Kind::Ellipse => {
                    paint.add(Shape::Ellipse(EllipseShape::filled(
                        rect.center(),
                        rect.size() / 2.0,
                        fill,
                    )));
                }
                Kind::Text { .. } => {
                    if layer.text_overflow(bounds).is_none() {
                        paint.crop_text(rect.expand(0.5));
                    }
                    paint_text(&paint, rect, zoom, fill, layer, item.opacity, &self.fonts);
                }
            }
        }
        if let Some(mesh) = self.paths.get(&layer.id) {
            mesh.paint(&paint, self, rect, phase, opacity, canvas.transform_drag());
        } else if phase != Phase::Body {
            for line in crate::vectors::outlines(layer) {
                stroke_layer(&paint, rect, layer, opacity, zoom, line);
            }
        }
    }
}

impl Editor {
    fn outline(&self, p: &Painter, area: Rect, scene: &Scene) {
        if self.inline.is_some() {
            return;
        }
        let mut union: Option<Rect> = None;
        for id in &self.canvas.selection {
            let Some(item) = scene.get(id) else {
                continue;
            };
            if item.visible_bounds.is_none() {
                continue;
            }
            let bounds = self.canvas.preview(scene, item);
            let rect = self.canvas.screen(area, bounds);
            let points = corners(rect, self.canvas.orientation(scene, item));
            p.add(Shape::closed_line(
                points.to_vec(),
                Stroke::new(1.3, ACCENT),
            ));
            let rect = Rect::from_points(&points);
            union = Some(union.map_or(rect, |other| other.union(rect)));
        }
        let Some(rect) = union else {
            return;
        };
        if !self.draw_transform_handles(p, area, scene) && self.canvas.selection.len() > 1 {
            p.rect_stroke(rect, 0, Stroke::new(1., ACCENT), StrokeKind::Outside);
        }
        crate::inspect::size_badge(p, rect, self.canvas.camera.zoom);
    }

    fn draw_gesture(&self, p: &Painter) {
        let rect = match &self.canvas.gesture {
            Some(Gesture::Area { start, current }) => Rect::from_two_pos(*start, *current),
            Some(Gesture::Draw { rect, .. }) => *rect,
            _ => return,
        };
        let fill = Color::from_rgba_unmultiplied(0, 122, 235, 32);
        let stroke = Stroke::new(1.0, ACCENT);
        if self.canvas.tool == Tool::Ellipse {
            p.add(EllipseShape::filled(rect.center(), rect.size() / 2.0, fill));
            p.add(EllipseShape::stroke(
                rect.center(),
                rect.size() / 2.0,
                stroke,
            ));
        } else {
            p.rect(rect, 0, fill, stroke, StrokeKind::Inside);
        }
    }

    pub(super) fn draw_rulers(&self, ui: &Ui, area: Rect) {
        let p = ui.painter();
        let palette = self.colors;
        let camera = self.canvas.camera;
        let step = [
            1., 2., 5., 10., 20., 25., 50., 100., 200., 500., 1000., 2000., 5000., 10000.,
        ]
        .into_iter()
        .find(|step| step * camera.zoom >= 48.)
        .unwrap_or(10000.);
        for vertical in [false, true] {
            let rect = if vertical {
                slot(area, 0., 0., 23., area.height())
            } else {
                slot(area, 0., 0., area.width(), 23.)
            };
            p.rect_filled(rect, 0, palette.panel);
            let mut value = ((if vertical { camera.y } else { camera.x }) / step)
                .ceil()
                .mul_add(step, 0.0);
            for _ in 0..256 {
                let pos = if vertical {
                    (value - camera.y) * camera.zoom
                } else {
                    (value - camera.x) * camera.zoom
                };
                if pos > rect.width().max(rect.height()) {
                    break;
                }
                let (point, dir) = if vertical {
                    (rect.left_top() + vec2(10., pos), vec2(1., 0.))
                } else {
                    (rect.left_top() + vec2(pos, 10.), vec2(0., 1.))
                };
                p.line_segment(
                    [point + dir * 7., point + dir * 11.],
                    Stroke::new(1., palette.dim),
                );
                let label = p.layout_no_wrap(
                    format!("{value:.0}"),
                    FontId::proportional(11.),
                    palette.dim,
                );
                let mut shape = TextShape::new(point - label.size() / 2., label, palette.dim);
                if vertical {
                    shape = shape
                        .with_angle_and_anchor(-std::f32::consts::FRAC_PI_2, Align2::CENTER_CENTER);
                }
                p.add(shape);
                value += step;
            }
        }
        p.rect_filled(slot(area, 0., 0., 23., 23.), 0, palette.panel);
    }
}
#[cfg(test)]
mod tests {
    use crate::{Canvas, worker::View};
    use eframe::egui::{Context, RawInput, Rect, TextureId, epaint::Primitive, pos2, vec2};
    use etch_core::{document::Document, protocol::Snapshot};
    use std::sync::Arc;

    fn heading() -> (View, Context, Rect, Canvas) {
        let view =
            View::build(Arc::new(Snapshot::new(Document::starter())), None).expect("starter");
        let ctx = Context::default();
        ctx.set_fonts(view.fonts.definitions.clone());
        let scene = &view.scenes[0];
        let word = scene.get("print-a").expect("heading");
        let area = Rect::from_min_size(pos2(0., 0.), vec2(400., 160.));
        let mut canvas = Canvas::default();
        canvas.camera.x = word.bounds.x - 20.;
        canvas.camera.y = word.bounds.y - 20.;
        (view, ctx, area, canvas)
    }

    #[test]
    fn vertical_alignment_follows_an_uncommitted_resize_and_an_unmeasured_canvas() {
        use eframe::egui::{Color32, Shape};
        use etch_core::{
            document::{Bounds, Layer, Page},
            scene::Scene,
        };
        let kind = serde_json::from_value(serde_json::json!({"type":"text","text":"АБ","size":20,
            "line_height":1.5,"options":{"vertical_align":"bottom"}
        }))
        .expect("caption");
        let layer = Layer::new(
            "caption",
            "Caption",
            kind,
            Bounds::new(0., 0., 240., 80.),
            "#223344",
        );
        let mut page = Page::new("one", "Caption");
        page.layers.push(Arc::new(layer));
        let raw = Scene::new(&page);
        let doc = Document::new("doc", "Title", vec![page]);
        let view = View::build(Arc::new(Snapshot::new(doc)), None).expect("projection");
        let ctx = Context::default();
        ctx.set_fonts(view.fonts.definitions.clone());
        let area = Rect::from_min_size(pos2(0., 0.), vec2(320., 200.));
        let canvas = Canvas::default();
        let painted = |scene: &Scene, height: f32| {
            let item = scene.get("caption").expect("label");
            let rect = Rect::from_min_size(pos2(0., 0.), vec2(240., height));
            let mut output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(area),
                    ..RawInput::default()
                },
                |ui| {
                    let paint =
                        super::Paint::new(&view, &canvas, ui.painter(), area, scene, item, rect)
                            .expect("visible");
                    super::paint_text(
                        &paint,
                        rect,
                        1.,
                        Color32::BLACK,
                        &item.layer,
                        item.opacity,
                        &view.fonts,
                    );
                },
            );
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == "АБ" => {
                        Some(t.pos.y + t.galley.mesh_bounds.top())
                    }
                    _ => None,
                })
                .expect("painted")
        };
        for scene in [&raw, view.scenes[0].as_ref()] {
            let small = painted(scene, 80.);
            let tall = painted(scene, 160.);
            assert!((tall - small - 80.).abs() < 1., "{small} {tall}");
        }
    }

    #[test]
    fn one_text_layer_draws_inherited_and_local_inks_with_their_own_face_and_opacity() {
        use etch_core::edit::Operation;
        let change: Operation =
            serde_json::from_value(serde_json::json!({"op":"set","id":"print-a",
            "fields":{"text":"АБВГ","weight":400,"fill":"#FF0000","opacity":0.5,
                "fill_opacity":0.5,"ranges":[{"start":2,"end":4,
                "style":{"family":"Missing heading face","weight":700,"size":21,
                "fill":"#0000FF","fill_opacity":1.0}}]}}))
            .expect("mixed text");
        let doc = Document::starter()
            .apply(&[change])
            .expect("formatted")
            .document;
        let view = View::build(Arc::new(Snapshot::new(doc)), None).expect("projection");
        let ctx = Context::default();
        ctx.set_fonts(view.fonts.definitions.clone());
        let scene = &view.scenes[0];
        let word = scene.get("print-a").expect("heading");
        let area = Rect::from_min_size(pos2(0., 0.), vec2(400., 160.));
        let mut canvas = Canvas::default();
        canvas.camera.x = word.bounds.x - 20.;
        canvas.camera.y = word.bounds.y - 20.;
        let mut output = ctx.run_ui(
            RawInput {
                screen_rect: Some(area),
                ..RawInput::default()
            },
            |ui| {
                view.paint_layer(
                    &canvas,
                    ui.painter(),
                    area,
                    scene,
                    word,
                    super::Phase::Whole,
                );
            },
        );
        output.textures_delta.clear();
        let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
        let mut pixels = meshes
            .iter()
            .filter_map(|clip| match &clip.primitive {
                Primitive::Mesh(mesh) => Some(&mesh.vertices),
                _ => None,
            })
            .flatten();
        let red = pixels
            .clone()
            .find(|v| v.color.r() > 50 && v.color.b() == 0)
            .expect("inherited red");
        let blue = pixels
            .find(|v| v.color.b() > 110 && v.color.r() == 0)
            .expect("local blue");
        assert!(red.pos.x < blue.pos.x);
        assert!(red.color.a().abs_diff(64) <= 1);
        assert!(blue.color.a().abs_diff(128) <= 1);
    }

    #[test]
    fn text_keeps_its_letters_if_a_later_heading_grows_the_atlas() {
        let (view, ctx, area, mut canvas) = heading();
        let scene = &view.scenes[0];
        let word = scene.get("print-a").expect("heading");
        canvas.camera.zoom = 1.008;
        let draw = || {
            let input = RawInput {
                screen_rect: Some(area),
                ..RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                view.paint_layer(
                    &canvas,
                    ui.painter(),
                    area,
                    scene,
                    word,
                    super::Phase::Whole,
                );
                let heading = ui.painter().layout_no_wrap(
                    "БОЛЬШАЯ АФИША".to_owned(),
                    eframe::egui::FontId::proportional(184.),
                    eframe::egui::Color32::WHITE,
                );
                assert!(heading.size().x > 300.);
            });
            output.textures_delta.clear();
            let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
            meshes
                .iter()
                .filter_map(|clip| match &clip.primitive {
                    Primitive::Mesh(mesh) => {
                        Some(mesh.vertices.iter().map(|v| v.uv.y).fold(0., f32::max))
                    }
                    _ => None,
                })
                .reduce(f32::max)
                .expect("glyphs")
        };
        let first = draw();
        let second = draw();
        assert_eq!(
            first, second,
            "glyphs pointed at the wrong texture row in the first frame"
        );
    }

    #[test]
    fn small_zoom_steps_resize_a_word_without_uploading_the_same_letters_every_frame() {
        let (view, ctx, area, mut canvas) = heading();
        let scene = &view.scenes[0];
        let word = scene.get("print-a").expect("heading");
        let mut uploads = 0;
        let mut widths = Vec::new();
        for step in 0..=20_u16 {
            canvas.camera.zoom = 1. + f32::from(step) / 2000.;
            let input = RawInput {
                screen_rect: Some(area),
                ..RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                view.paint_layer(
                    &canvas,
                    ui.painter(),
                    area,
                    scene,
                    word,
                    super::Phase::Whole,
                );
            });
            if step > 0
                && output
                    .textures_delta
                    .set
                    .iter()
                    .any(|(id, _)| *id == TextureId::default())
            {
                uploads += 1;
            }
            output.textures_delta.clear();
            let ink = ctx
                .tessellate(output.shapes, output.pixels_per_point)
                .into_iter()
                .filter_map(|clip| match clip.primitive {
                    Primitive::Mesh(mesh) => Some(mesh.calc_bounds()),
                    Primitive::Callback(_) | Primitive::Clear(_) => None,
                })
                .reduce(Rect::union)
                .expect("visible glyphs");
            assert!(ink.width() > 20. && area.contains_rect(ink));
            widths.push(ink.width());
        }
        assert!(
            uploads <= 1,
            "uploaded the font texture in {uploads} of 20 nearly identical frames"
        );
        let expected = widths[0] * 1.01;
        assert!(
            (widths[20] - expected).abs() < 0.1,
            "glyph geometry stopped following the camera"
        );
    }
}
#[cfg(test)]
mod borders {
    use crate::{Canvas, worker::View};
    use eframe::egui::{
        self, Color32 as Color, Rect,
        epaint::{ClippedPrimitive, Primitive},
        pos2, vec2,
    };
    use etch_core::{
        document::{Alignment, Bounds, Document, Kind, Layer, Page, Pattern, Stroke},
        protocol::Snapshot,
        vector::Vector,
    };
    use std::sync::Arc;

    fn line(color: &str, width: f32, alignment: Alignment) -> Stroke {
        Stroke {
            color: color.to_owned(),
            width,
            alignment,
            ..Stroke::default()
        }
    }

    fn frame(layer: Layer) -> Vec<ClippedPrimitive> {
        let mut page = Page::new("page", "Page");
        page.layers.push(Arc::new(layer));
        let view = View::build(
            Arc::new(Snapshot::new(Document::new("doc", "Document", vec![page]))),
            None,
        )
        .expect("prepared");
        let ctx = egui::Context::default();
        let area = Rect::from_min_size(pos2(0., 0.), vec2(180., 140.));
        let canvas = Canvas::default();
        let scene = &view.scenes[0];
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(area),
                ..egui::RawInput::default()
            },
            |ui| {
                let visible = scene.visible(Bounds::new(0., 0., 180., 140.));
                for (item, (), phase) in
                    super::paint_order(scene, visible.into_iter().map(|item| (item, ())))
                {
                    view.paint_layer(&canvas, ui.painter(), area, scene, item, phase);
                }
            },
        );
        out.textures_delta.clear();
        ctx.tessellate(out.shapes, out.pixels_per_point)
    }

    // Sample the top solid triangle away from antialiased edges.
    fn ink_at(shapes: &[ClippedPrimitive], x: f32) -> Option<Color> {
        let at = pos2(x, 50.31);
        for clip in shapes
            .iter()
            .rev()
            .filter(|clip| clip.clip_rect.contains(at))
        {
            let Primitive::Mesh(mesh) = &clip.primitive else {
                continue;
            };
            for indices in mesh.indices.as_chunks::<3>().0.iter().rev() {
                let [a, b, c] = indices.map(|i| mesh.vertices[i as usize]);
                let side =
                    |from: egui::Pos2, to: egui::Pos2| (to - from).rot90().dot(at - from) > 0.;
                if side(a.pos, b.pos) == side(b.pos, c.pos)
                    && side(a.pos, b.pos) == side(c.pos, a.pos)
                    && a.color == b.color
                    && b.color == c.color
                    && a.color.a() > 0
                {
                    return Some(a.color);
                }
            }
        }
        None
    }

    /// Перед умножением цвета на прозрачность переводим альфу слоя в восемь бит.
    #[test]
    fn canvas_premultiplies_the_color_with_the_same_layer_alpha_as_raster_exports() {
        let mut layer = Layer::new(
            "plate",
            "Plate",
            Kind::Rectangle,
            Bounds::new(0., 0., 100., 80.),
            "#7F8081",
        );
        for (opacity, expected) in [
            (0.01, [1, 2, 2, 3]),
            (0.5, [64, 64, 65, 128]),
            (1., [127, 128, 129, 255]),
        ] {
            layer.opacity = opacity;
            let pixels = frame(layer.clone());
            assert_eq!(ink_at(&pixels, 35.).expect("ink").to_array(), expected);
        }
    }

    #[test]
    fn native_board_borders_cover_children_in_reverse_paint_order_including_dashes() {
        for dashed in [false, true] {
            let child = Layer::new(
                "photo",
                "Photo",
                Kind::Rectangle,
                Bounds::new(0., 0., 100., 60.),
                "#FFFF00",
            );
            let mut board = Layer::new(
                "board",
                "Board",
                Kind::Board {
                    children: vec![Arc::new(child)],
                },
                Bounds::new(20., 20., 100., 60.),
                "#FFFFFF",
            );
            board.stroke = line("#00FF00", 4., Alignment::Inner);
            if dashed {
                board.stroke.pattern = Pattern::Dashed {
                    dash: Some(500.),
                    gap: Some(5.),
                };
            }
            let mut hidden = line("#FF0000", 20., Alignment::Inner);
            hidden.hidden = true;
            board.additional_strokes = vec![hidden, line("#0000FF", 12., Alignment::Inner)];
            let result = frame(board);
            for (x, color) in [
                (22.1, Color::GREEN),
                (28.1, Color::BLUE),
                (36.1, Color::YELLOW),
            ] {
                assert_eq!(ink_at(&result, x), Some(color), "dashed={dashed} at {x}");
            }
        }
    }

    #[test]
    fn legacy_text_frames_and_unpainted_groups_agree_for_solid_and_dashed_borders() {
        for pattern in [
            Pattern::Solid,
            Pattern::Dashed {
                dash: Some(500.),
                gap: Some(5.),
            },
        ] {
            let bounds = Bounds::new(20., 20., 100., 60.);
            let text: Kind =
                serde_json::from_value(serde_json::json!({"type":"text","text":"","size":14}))
                    .expect("text");
            let mut item = Layer::new("text", "Legacy", text, bounds, "#000000");
            item.stroke = line("#00FF00", 4., Alignment::Inner);
            item.stroke.pattern = pattern;
            assert_eq!(ink_at(&frame(item.clone()), 22.1), Some(Color::GREEN));
            item.kind = Kind::Group { children: vec![] };
            assert_eq!(ink_at(&frame(item), 22.1), None);
        }
    }

    #[test]
    fn an_outer_outline_remains_visible_when_its_shape_is_outside_the_viewport() {
        let mut item = Layer::new(
            "plate",
            "Outside",
            Kind::Rectangle,
            Bounds::new(184., 20., 100., 60.),
            "#FF0000",
        );
        item.stroke = line("#00FF00", 12., Alignment::Outer);
        assert_eq!(ink_at(&frame(item), 176.1), Some(Color::GREEN));
    }

    #[test]
    fn dots_follow_the_unshifted_edge_and_do_not_fill_the_gaps() {
        for side in [Alignment::Center, Alignment::Inner, Alignment::Outer] {
            let top = if side == Alignment::Outer { 51. } else { 49. };
            let mut plate = Layer::new(
                "plate",
                "Sample",
                Kind::Rectangle,
                Bounds::new(20., top, 100., 60.),
                "#FF0000",
            );
            plate.fill_opacity = 0.;
            plate.stroke = line("#00FF00", 4., side);
            plate.stroke.pattern = Pattern::Dotted;
            let result = frame(plate);
            assert_eq!(ink_at(&result, 38.2), Some(Color::GREEN), "dot {side:?}");
            assert_eq!(ink_at(&result, 42.5), None, "gap {side:?}");
        }
    }

    #[test]
    fn native_inner_and_outer_lines_follow_both_edges_of_an_even_odd_hole() {
        let path = Vector::new(
            "M0 0 H100 V60 H0 Z M30 12 H70 V48 H30 Z".into(),
            Bounds::new(0., 0., 100., 60.),
            true,
        )
        .expect("ring");
        let mut plate = Layer::new(
            "plate",
            "Sample",
            Kind::Path {
                path: Arc::new(path),
            },
            Bounds::new(20., 20., 100., 60.),
            "#FF0000",
        );
        plate.stroke = line("#00FF00", 4., Alignment::Inner);
        plate.additional_strokes = vec![
            line("#FFFF00", 6., Alignment::Outer),
            line("#0000FF", 4., Alignment::Center),
        ];
        let result = frame(plate);
        for (x, color) in [
            (15.2, Some(Color::YELLOW)),
            (23.1, Some(Color::GREEN)),
            (28.1, Some(Color::RED)),
            (46.3, Some(Color::GREEN)),
            (54.1, Some(Color::YELLOW)),
            (60.2, None),
        ] {
            assert_eq!(ink_at(&result, x), color, "at {x}");
        }
    }
}
