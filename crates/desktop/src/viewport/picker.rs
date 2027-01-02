//! Пипетка читает только рисунок открытой страницы до рамок выделения, направляющих и указателей.
use crate::{After, Editor, worker::View};
use eframe::egui::{
    Color32, ColorImage, Context, CursorIcon, Key, Pos2, Rect, Response, Role, Sense, Stroke,
    TextureOptions, Ui, WidgetInfo, pos2, vec2,
};
use etch_core::{
    document::{Bounds, Kind, Layer, Page},
    edit::{Operation, Properties},
    gradient::Gradient,
    media::ImageChange,
    scene::{Camera, Scene},
};
use num_traits::ToPrimitive as _;
use std::sync::{
    Arc, Weak,
    mpsc::{self, Receiver, TryRecvError},
};

enum Image {
    Preparing(Receiver<Result<ColorImage, String>>),
    Ready(ColorImage),
}

enum Sample {
    Hover,
    Pressed(Pos2),
    Taken,
}

pub struct Picker {
    owner: Weak<View>,
    scene: Weak<Scene>,
    targets: Vec<String>,
    area: Rect,
    camera: Camera,
    density: f32,
    image: Image,
    sample: Sample,
}

impl Picker {
    fn new(ctx: &Context, editor: &Editor, page: &Page, area: Rect) -> Result<Self, String> {
        let scene = editor.active_scene();
        let camera = editor.canvas.camera;
        let density = ctx.pixels_per_point();
        let scale = density * camera.zoom;
        let frame = Bounds::new(
            camera.x,
            camera.y,
            area.width() / camera.zoom,
            area.height() / camera.zoom,
        );
        let state = Arc::clone(&editor.view.state);
        let region = etch_exchange::Region {
            document: state.document.id.clone(),
            page: page.id.clone(),
            layer: None,
            bounds: Some(frame),
            scale: Some(scale),
        };
        let (sender, ready) = mpsc::channel();
        let owner = Arc::downgrade(&editor.view);
        let projection = Arc::downgrade(&scene);
        let ctx = ctx.clone();
        // Готовим один кадр на весь жест. При движении нужна только небольшая область лупы.
        std::thread::Builder::new()
            .spawn(move || {
                let result = region
                    .rgba_with_scene(&state.document, |_| Ok(scene))
                    .map(|(size, rgba)| ColorImage::from_rgba_unmultiplied(size, &rgba));
                // После Escape или смены страницы получателя больше нет.
                if sender.send(result).is_ok() {
                    ctx.request_repaint();
                }
            })
            .map_err(|why| format!("Не удалось открыть пипетку. {why}"))?;
        Ok(Self {
            owner,
            scene: projection,
            targets: editor.canvas.selection.clone(),
            area,
            camera,
            density,
            image: Image::Preparing(ready),
            sample: Sample::Hover,
        })
    }

    fn current(&self, editor: &Editor, scene: &Arc<Scene>, ui: &Ui) -> bool {
        self.owner.as_ptr() == Arc::as_ptr(&editor.view)
            && self.scene.as_ptr() == Arc::as_ptr(scene)
            && self.targets == editor.canvas.selection
            && self.area == ui.max_rect()
            && self.camera == editor.canvas.camera
            && self.density.to_bits() == ui.ctx().pixels_per_point().to_bits()
            && editor.actor.can_edit()
            && editor.dialog.is_none()
            && editor.documents.is_none()
            && editor.inline.is_none()
            && (editor.pending.is_none() || matches!(self.sample, Sample::Taken))
    }

    fn show(&mut self, ui: &Ui, point: Pos2) -> Result<Option<Color32>, String> {
        if let Image::Preparing(reply) = &self.image {
            match reply.try_recv() {
                Ok(image) => self.image = Image::Ready(image?),
                Err(TryRecvError::Empty) => {
                    if ui.rect_contains_pointer(self.area) {
                        ui.ctx().set_cursor_icon(CursorIcon::Wait);
                    }
                    return Ok(None);
                }
                Err(TryRecvError::Disconnected) => {
                    return Err("Пипетка не получила изображение холста".into());
                }
            }
        }
        let Image::Ready(pixels) = &self.image else {
            return Ok(None);
        };
        let offset = point - self.area.min;
        // В Penpot сначала выбирается целый пиксель окна, затем учитывается плотность экрана.
        let x = (offset.x.floor() * self.density).floor();
        let y = (offset.y.floor() * self.density).floor();
        let sample = pos2(x + 0.5, y + 0.5);
        let frame = Rect::from_min_size(Pos2::ZERO, pixels.source_size());
        if !frame.contains(sample) {
            if matches!(self.sample, Sample::Pressed(_)) {
                self.sample = Sample::Taken;
            }
            return Ok(None);
        }
        loupe(ui, self.area, pixels, sample);
        if matches!(self.sample, Sample::Pressed(_)) {
            let x = x.to_usize().ok_or("Координата X вне холста")?;
            let y = y.to_usize().ok_or("Координата Y вне холста")?;
            self.sample = Sample::Taken;
            return Ok(Some(pixels[(x, y)]));
        }
        Ok(None)
    }
}

/// Лупа Penpot увеличивает 65 × 35 пикселей холста в четыре раза без сглаживания.
fn loupe(ui: &Ui, area: Rect, pixels: &ColorImage, center: Pos2) {
    let source = Rect::from_center_size(center, vec2(65., 35.));
    let crop = source.intersect(Rect::from_min_size(Pos2::ZERO, pixels.source_size()));
    let tile = pixels.region(&crop, None);
    let handle = ui
        .ctx()
        .load_texture("picker", tile, TextureOptions::NEAREST);
    let frame = Rect::from_min_size(
        pos2(area.right() - 268., area.top() + 164.),
        vec2(256., 140.),
    );
    let target = Rect::from_min_size(frame.center() + (crop.min - center) * 4., crop.size() * 4.);
    let p = ui.painter().with_clip_rect(frame);
    p.rect_filled(frame, 0, Color32::DARK_GRAY);
    p.image(
        handle.id(),
        target,
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE,
    );
    p.circle_stroke(frame.center(), 8., Stroke::new(2., Color32::BLACK));
    p.circle_stroke(frame.center(), 7., Stroke::new(1., Color32::WHITE));
    ui.interact(frame, ui.scope_id().with("picker"), Sense::hover())
        .widget_info(|| WidgetInfo::labeled(Role::Image, true, "Выбор цвета"));
}

fn fill(layer: &Layer, color: &str) -> Result<Properties, String> {
    let mut fields = Properties {
        fill: Some(color.to_owned()),
        fill_image: layer.primary_image().map(|_| ImageChange(None)),
        gradient: (!layer.gradient.is_none()).then_some(Gradient::None),
        fill_opacity: (layer.fill_opacity < 1.).then_some(1.),
        ..Properties::default()
    };
    if let Kind::Text { text, ranges, .. } = &layer.kind
        && !ranges.is_empty()
    {
        let next = etch_core::text::format_range(text, ranges, 0..text.chars().count(), |local| {
            local.fill = None;
            local.gradient = Gradient::None;
            local.fill_opacity = None;
        })?;
        fields.ranges = (next != *ranges).then_some(next);
    }
    Ok(fields)
}

impl Editor {
    pub(crate) fn begin_picker(&mut self, ctx: &Context, page: &Page) {
        if !self.actor.can_edit()
            || page.library.is_some()
            || self.pending.is_some()
            || self.picker.is_some()
            || self.canvas.gesture.is_some()
        {
            return;
        }
        let Some(area) = self.viewport else {
            return;
        };
        match Picker::new(ctx, self, page, area) {
            Ok(picker) => self.picker = Some(picker),
            Err(message) => self.error = Some(message),
        }
    }

    pub(crate) fn picker_shortcuts(&mut self, ctx: &Context) -> bool {
        if self.picker.is_none() {
            return false;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape) || !i.focused) {
            self.picker = None;
        }
        true
    }

    fn use_pixel(&mut self, scene: &Scene, pixel: Color32) -> Result<(), String> {
        let [r, g, b, _] = pixel.to_srgba_unmultiplied();
        let color = format!("#{r:02X}{g:02X}{b:02X}");
        let mut operations = Vec::new();
        for item in self.canvas.root_items(scene) {
            let fields = fill(&item.layer, &color)?;
            if !item.layer.fill.eq_ignore_ascii_case(&color)
                || fields.fill_image.is_some()
                || fields.gradient.is_some()
                || fields.fill_opacity.is_some()
                || fields.ranges.is_some()
            {
                operations.push(Operation::set(item.layer.id.clone(), fields));
            }
        }
        self.edit("Выбор цвета", operations, After::Stay);
        Ok(())
    }

    pub(super) fn pick_color(
        &mut self,
        ui: &Ui,
        response: &Response,
        scene: &Arc<Scene>,
        toolbar: Rect,
    ) {
        let Some(mut picker) = self.picker.take() else {
            return;
        };
        if !picker.current(self, scene, ui) {
            return;
        }
        let (pointer, pressed, down) = ui.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
            )
        });
        let over = pointer.filter(|&pos| {
            response.contains_pointer()
                && (!self.preferences.panels || !toolbar.contains(pos))
                && self.ruler(response.rect, pos).is_none()
                && !self
                    .expand_sidebar_button(response.rect)
                    .is_some_and(|handle| handle.contains(pos))
        });
        if pressed && matches!(picker.sample, Sample::Hover) {
            let Some(point) = over else { return };
            picker.sample = Sample::Pressed(point);
        }
        if over.is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }
        let point = match picker.sample {
            Sample::Pressed(point) => point,
            _ => over.unwrap_or_else(|| picker.area.center()),
        };
        match picker.show(ui, point).and_then(|sample| {
            if let Some(pixel) = sample {
                self.use_pixel(scene, pixel)?;
            }
            Ok(())
        }) {
            Err(message) => self.error = Some(message),
            Ok(()) if down || !matches!(picker.sample, Sample::Taken) => {
                self.picker = Some(picker);
            }
            Ok(()) => (),
        }
    }
}
