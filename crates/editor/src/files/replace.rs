//! Выбор файла заливки не меняет рамку, связи и положение слоя.
use super::Job;
#[cfg(not(target_arch = "wasm32"))]
use super::{browser, read_image};
use crate::{After, Editor};
use eframe::egui::{self, Context, Ui};
use etch_core::{
    document::{Bounds, new_id},
    edit::{Operation, Properties},
    media::{Fit, Image, ImageChange},
};
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;
use std::sync::Arc;

pub struct Target {
    document: String,
    base: u64,
    layer: String,
    index: usize,
}

impl Editor {
    /// Отдельный выбор типа в палитре не записывает пустое изображение в документ.
    pub(crate) fn picture_palette(
        &mut self,
        ui: &mut Ui,
        layer: &str,
        index: usize,
        photo: Option<&mut Image>,
    ) {
        let size = egui::vec2(ui.available_width(), 140.);
        let (_, area) = ui.allocate_space(size);
        egui::color_picker::show_color_at(ui.painter(), egui::Color32::TRANSPARENT, area);
        if let Some(photo) = photo {
            let asset = &photo.asset;
            let source = &self.view.state.document.images[asset];
            if let Some(texture) = self.view.images[asset].texture(ui.ctx()) {
                let [w, h] = source.dimensions();
                let scale = 1_f32.min(area.width() / w).min(area.height() / h);
                let frame = egui::Rect::from_center_size(area.center(), egui::vec2(w, h) * scale);
                let uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.));
                ui.painter().image(texture, frame, uv, egui::Color32::WHITE);
            }
            let mut keep = matches!(
                photo.fit,
                Fit::Cover
                    | Fit::Contain
                    | Fit::Window {
                        keep_aspect_ratio: true,
                        ..
                    }
            );
            if ui
                .checkbox(&mut keep, "Сохранять соотношение сторон")
                .changed()
            {
                let unit = Bounds::new(0., 0., 1., 1.);
                let window = match photo.fit {
                    Fit::Crop(_) => source.frame(unit, photo.fit),
                    fit => fit.destination(unit),
                };
                match Fit::window(window, keep) {
                    Ok(next) => photo.fit = next,
                    Err(_) => self.flash("Не удалось сохранить границы изображения"),
                }
            }
        }
        if ui
            .add_sized([size.x, 32.], egui::Button::new("Выбрать изображение"))
            .clicked()
        {
            ui.close();
            #[cfg(not(target_arch = "wasm32"))]
            self.replace_image(ui.ctx(), layer, index, || browser::Target::Image.choose(""));
            #[cfg(target_arch = "wasm32")]
            self.replace_image(ui.ctx(), layer, index);
        }
    }

    /// Открывает системный выбор файла и декодирует изображение вне потока интерфейса.
    pub(crate) fn replace_image(
        &mut self,
        ctx: &Context,
        layer: &str,
        index: usize,
        #[cfg(not(target_arch = "wasm32"))] choose: impl FnOnce() -> Option<PathBuf> + Send + 'static,
    ) {
        let state = Arc::clone(&self.view.state);
        let target = Target {
            document: state.document.id.clone(),
            base: state.revision,
            layer: layer.into(),
            index,
        };
        let replace = move |image: Arc<etch_core::media::Raster>| {
            let images = &state.document.images;
            let mut operations = Vec::new();
            let asset = if let Some((id, _)) = images
                .iter()
                .find(|(_, candidate)| candidate.encoded() == image.encoded())
            {
                id.clone()
            } else {
                let id = new_id();
                operations.push(Operation::AddImage {
                    id: id.clone(),
                    image,
                });
                id
            };
            Job::Replacement {
                target,
                asset,
                operations,
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        self.work(ctx, true, move || {
            let Some(path) = choose() else {
                return Ok(Job::Cancelled);
            };
            read_image(&path).map(replace)
        });
        #[cfg(target_arch = "wasm32")]
        self.browser_job(ctx, async move {
            let Some(file) = super::remote::choose(true).await? else {
                return Ok(Job::Cancelled);
            };
            super::remote::photo(&file).await.map(replace)
        });
    }
}

impl Target {
    /// Проверяем выбор и ревизию повторно после чтения файла в фоне.
    fn current(&self, editor: &Editor) -> bool {
        editor.actor.can_edit()
            && editor.view.state.document.id == self.document
            && editor.view.state.revision == self.base
            && editor.canvas.selection.as_slice() == [self.layer.as_str()]
            && editor.pending.is_none()
            && editor.view.scenes[editor.page]
                .get(&self.layer)
                .is_some_and(|item| !item.locked)
    }

    /// Обе операции попадают в одну запись журнала, старый ресурс остаётся доступен.
    pub(super) fn apply(&self, editor: &mut Editor, asset: String, mut operations: Vec<Operation>) {
        if !self.current(editor) {
            editor.flash("Документ или доступ изменились. Замена отменена");
            return;
        }
        let Some(item) = editor.view.scenes[editor.page].get(&self.layer) else {
            return;
        };
        let layer = &item.layer;
        if layer.paint_images().nth(self.index).flatten() == Some((asset.as_str(), Fit::Cover)) {
            editor.flash("Это изображение уже используется в слое");
            return;
        }
        let photo = Some(Box::new(Image {
            asset,
            fit: Fit::Cover,
        }));
        let mut fields = Properties::default();
        if self.index == 0 {
            fields.fill_image = Some(ImageChange(photo));
            fields.gradient = Some(etch_core::gradient::Gradient::None);
            fields.fill = Some("#FFFFFF".into());
        } else {
            let mut lower = layer.additional_fills.clone();
            let Some(paint) = lower.get_mut(self.index - 1) else {
                editor.flash("Заливка уже удалена");
                return;
            };
            paint.image = photo;
            paint.gradient = etch_core::gradient::Gradient::None;
            paint.color = "#FFFFFF".into();
            fields.additional_fills = Some(lower);
        }
        operations.push(Operation::set(self.layer.clone(), fields));
        editor.edit_at(self.base, "Заменить изображение", operations, After::Stay);
    }
}
