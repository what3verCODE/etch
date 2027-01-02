//! The crop is a local selection in the source image until Apply.
use super::Dialog;
use crate::{After, Editor, style::ACCENT};
use eframe::egui::{
    self, Color32, CursorIcon, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
    emath::RectTransform, pos2, vec2,
};
use etch_core::{
    document::{Bounds, Layer},
    edit::{Operation, Properties},
    media::{Crop, Fit},
};

pub struct Form {
    document: String,
    layer: String,
    asset: String,
    original: Fit,
    layer_size: Vec2,
    source: Vec2,
    region: Rect,
    initial: Rect,
    drag: Option<Drag>,
    preserve: bool,
}

enum Drag {
    Move { start: Pos2, region: Rect },
    Resize { anchor: Pos2 },
}

const fn size(bounds: Bounds) -> Vec2 {
    vec2(bounds.width, bounds.height)
}

fn cover(layer: Vec2, source: Vec2) -> Rect {
    let fraction = layer / source;
    let extent = fraction / fraction.max_elem();
    Rect::from_center_size(pos2(0.5, 0.5), extent.max(Vec2::splat(Crop::MIN)))
}

fn corners(rect: Rect) -> [Pos2; 4] {
    [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ]
}

fn centered(center: Pos2, size: Vec2) -> Rect {
    let origin = (center - size / 2.).clamp(Pos2::ZERO, Pos2::ZERO + Vec2::ONE - size);
    Rect::from_min_size(origin, size)
}

impl Form {
    fn current(&self, editor: &Editor) -> bool {
        editor.actor.can_edit()
            && self.document == editor.view.state.document.id
            && editor.view.scenes[editor.page]
                .get(&self.layer)
                .is_some_and(|item| {
                    !item.locked
                        && size(item.bounds) == self.layer_size
                        && item.layer.fill_images().next()
                            == Some((self.asset.as_str(), self.original))
                })
    }

    fn zoom(&mut self, factor: f32) {
        let extent = self.region.size();
        let lower = Crop::MIN / extent.min_elem();
        let upper = 1. / extent.max_elem();
        let factor = factor.clamp(lower.min(upper), upper);
        self.region = centered(self.region.center(), (extent * factor).min(Vec2::ONE));
    }

    fn resize(&mut self, anchor: Pos2, pos: Pos2) {
        let delta = pos - anchor;
        let available = vec2(
            if delta.x < 0. {
                anchor.x
            } else {
                1. - anchor.x
            },
            if delta.y < 0. {
                anchor.y
            } else {
                1. - anchor.y
            },
        );
        if available.min_elem() < Crop::MIN {
            return;
        }
        let mut extent = delta.abs().max(Vec2::splat(Crop::MIN)).min(available);
        if self.preserve {
            let ratio = cover(self.layer_size, self.source).size();
            let min = Crop::MIN / ratio.min_elem();
            let max = (available / ratio).min_elem();
            if max < min {
                return;
            }
            let scale = (extent / ratio).max_elem().clamp(min, max);
            extent = (ratio * scale).min(available);
        }
        let offset = vec2(extent.x.copysign(delta.x), extent.y.copysign(delta.y));
        self.region = Rect::from_two_pos(anchor, anchor + offset);
    }

    fn pointer(&mut self, ui: &Ui, response: &egui::Response, image: Rect) {
        let unit = Rect::from_min_size(Pos2::ZERO, Vec2::ONE);
        let mapping = RectTransform::from_to(image, unit);
        let screen = mapping.inverse().transform_rect(self.region);
        let corner = |pos: Pos2| corners(screen).iter().position(|p| p.distance(pos) < 10.);
        if let Some(pos) = response.hover_pos() {
            let cursor = corner(pos).map_or_else(
                || {
                    if screen.contains(pos) {
                        CursorIcon::Grab
                    } else {
                        CursorIcon::Crosshair
                    }
                },
                |i| {
                    if i % 2 == 0 {
                        CursorIcon::ResizeNwSe
                    } else {
                        CursorIcon::ResizeNeSw
                    }
                },
            );
            ui.ctx().set_cursor_icon(cursor);
            let wheel = ui.input(|input| input.smooth_scroll_delta.y);
            if wheel != 0. {
                self.zoom((-wheel / 240.).exp());
            }
        }
        if response.drag_started()
            && let Some(start) = ui.input(|input| input.pointer.press_origin())
        {
            self.drag = Some(if let Some(index) = corner(start) {
                Drag::Resize {
                    anchor: corners(self.region)[(index + 2) % 4],
                }
            } else if screen.contains(start) {
                Drag::Move {
                    start: mapping * start,
                    region: self.region,
                }
            } else {
                Drag::Resize {
                    anchor: unit.clamp(mapping * start),
                }
            });
        }
        if let Some(pos) = response.interact_pointer_pos() {
            let point = mapping * pos;
            match &self.drag {
                Some(Drag::Move { start, region }) => {
                    self.region = centered(region.center() + (point - *start), region.size());
                }
                Some(Drag::Resize { anchor }) => self.resize(*anchor, unit.clamp(point)),
                None => (),
            }
        }
        if response.drag_stopped() {
            self.drag = None;
        }
    }

    fn preview(&mut self, ui: &mut Ui, texture: egui::TextureId) {
        let (area, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 274.), Sense::drag());
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Область кадрирования"));
        let scale = (area.shrink(7.).size() / self.source).min_elem();
        let image = Rect::from_center_size(area.center(), self.source * scale);
        self.pointer(ui, &response, image);
        let unit = Rect::from_min_size(Pos2::ZERO, Vec2::ONE);
        let frame = RectTransform::from_to(unit, image).transform_rect(self.region);
        let painter = ui.painter();
        painter.rect_filled(area, 5, Color32::from_gray(32));
        painter.image(texture, image, unit, Color32::WHITE);
        for outside in [
            Rect::from_min_max(image.min, pos2(image.right(), frame.top())),
            Rect::from_min_max(pos2(image.left(), frame.bottom()), image.max),
            Rect::from_min_max(pos2(image.left(), frame.top()), frame.left_bottom()),
            Rect::from_min_max(frame.right_top(), pos2(image.right(), frame.bottom())),
        ] {
            painter.rect_filled(outside, 0, Color32::from_black_alpha(157));
        }
        painter.rect_stroke(
            frame,
            0,
            Stroke::new(1.5, Color32::WHITE),
            StrokeKind::Inside,
        );
        for point in corners(frame) {
            painter.circle(point, 4., Color32::WHITE, Stroke::new(1.5, ACCENT));
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, editor: &mut Editor) -> bool {
        if !self.current(editor) {
            editor.flash("Изображение или доступ изменились. Кадрирование отменено");
            return true;
        }
        ui.heading("Кадрирование");
        ui.label("Тяни рамку и углы. Колесо меняет масштаб.");
        let Some(texture) = editor.view.images[&self.asset].texture(ui.ctx()) else {
            ui.label("Изображение слишком велико для предпросмотра на этом устройстве");
            return false;
        };
        self.preview(ui, texture);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Уменьшить").clicked() {
                self.zoom(1.25);
            }
            if ui.button("Увеличить").clicked() {
                self.zoom(0.8);
            }
            if ui.button("По центру").clicked() {
                self.region = cover(self.layer_size, self.source);
            }
            if ui.checkbox(&mut self.preserve, "Пропорции слоя").changed() && self.preserve
            {
                self.resize(self.region.min, self.region.max);
            }
        });
        let pixels = self.region.size() * self.source;
        ui.horizontal(|ui| {
            let target = self.layer_size * (68. / self.layer_size.max_elem());
            let (dest, _) = ui.allocate_exact_size(target, Sense::hover());
            ui.painter()
                .image(texture, dest, self.region, Color32::WHITE);
            ui.label(format!("{:.1} × {:.1} px исходника", pixels.x, pixels.y));
        });
        let source = Bounds::new(
            self.region.left(),
            self.region.top(),
            self.region.width(),
            self.region.height(),
        );
        let Ok(crop) = Crop::try_from(source) else {
            ui.colored_label(editor.colors.dim, "Увеличь выделенную область");
            return false;
        };
        if ui
            .add_enabled(
                editor.pending.is_none(),
                egui::Button::new("Применить кадр"),
            )
            .clicked()
        {
            if self.region != self.initial && self.original != Fit::Crop(crop) {
                editor.image_fit(&self.layer, Fit::Crop(crop));
            }
            return true;
        }
        false
    }
}

impl Editor {
    pub(crate) fn open_crop(&mut self, layer: &Layer, asset: &str, fit: Fit) {
        let photo = &self.view.state.document.images[asset];
        let [width, height] = photo.dimensions();
        let source = vec2(width, height);
        let layer_size = size(layer.bounds);
        let bounds = Bounds::new(0., 0., layer_size.x, layer_size.y);
        let region = match fit {
            Fit::Crop(crop) => {
                let area = crop.bounds();
                Rect::from_min_size(pos2(area.x, area.y), size(area))
            }
            Fit::Cover => cover(layer_size, source),
            Fit::Window { .. } => {
                let image = photo.frame(bounds, fit);
                let unit = Rect::from_min_size(Pos2::ZERO, Vec2::ONE);
                fit.destination(bounds)
                    .intersect(bounds)
                    .map_or(unit, |area| {
                        let picture = Rect::from_min_size(pos2(image.x, image.y), size(image));
                        let visible = Rect::from_min_size(pos2(area.x, area.y), size(area));
                        RectTransform::from_to(picture, unit)
                            .transform_rect(visible)
                            .intersect(unit)
                    })
            }
            Fit::Contain | Fit::Stretch => Rect::from_min_size(Pos2::ZERO, Vec2::ONE),
        };
        let scale = region.size() * source / layer_size;
        let preserve = (scale.x / scale.y - 1.).abs() < 0.0001;
        self.dialog = Some(Dialog::Crop(Box::new(Form {
            document: self.view.state.document.id.clone(),
            layer: layer.id.clone(),
            asset: asset.into(),
            original: fit,
            layer_size,
            source,
            region,
            initial: region,
            drag: None,
            preserve,
        })));
    }

    pub(crate) fn image_fit(&mut self, id: &str, fit: Fit) {
        let fields = Properties {
            fit: Some(fit),
            ..Properties::default()
        };
        self.edit(
            "Кадрирование изображения",
            vec![Operation::set(id.into(), fields)],
            After::Stay,
        );
    }
}
