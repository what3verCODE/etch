use crate::{After, Canvas, Command, Editor, Rail, View, style::color};
use eframe::egui::{self, Context, Key, Rect, Sense, Ui};
use etch_core::{document::Bounds, protocol::Action};
use std::sync::Arc;

#[derive(Default)]
pub struct Versions {
    pub name: String,
    pub preview: Option<Preview>,
}

pub struct Preview {
    view: Arc<View>,
    page: usize,
    canvas: Canvas,
    fit: bool,
    confirm: Option<u64>,
}

impl Editor {
    pub(super) fn version_panel(&mut self, ui: &mut Ui) {
        let view = Arc::clone(&self.view);
        ui.label("ВЕРСИИ");
        if self.actor.can_edit() {
            ui.add(
                egui::TextEdit::singleline(&mut self.versions.name)
                    .hint_text("Название версии")
                    .desired_width(f32::INFINITY)
                    .char_limit(120),
            );
            let ready = self.pending.is_none() && !self.versions.name.trim().is_empty();
            if ui
                .add_enabled(ready, egui::Button::new("Сохранить версию"))
                .clicked()
            {
                self.submit(
                    Action::SaveVersion {
                        base: view.state.revision,
                        name: self.versions.name.clone(),
                    },
                    After::SavedVersion,
                );
            }
        }
        for version in view.state.versions.iter().rev() {
            if ui
                .button(format!("{}   ·   #{}", version.name, version.revision))
                .on_hover_text("Открыть для просмотра")
                .clicked()
            {
                self.send(Command::Preview {
                    document: view.state.document.id.clone(),
                    version: version.id,
                });
            }
        }
        ui.separator();
    }

    pub(super) fn view_version(&mut self, ctx: &Context, view: Arc<View>) {
        if view.state.document.id != self.view.state.document.id || self.rail != Rail::History {
            return;
        }
        let selected = &self.view.state.document.pages[self.page].id;
        let page = view
            .state
            .document
            .pages
            .iter()
            .position(|p| &p.id == selected)
            .unwrap_or_default();
        ctx.set_fonts(view.fonts.definitions.clone());
        self.versions.preview = Some(Preview {
            view,
            page,
            canvas: Canvas::default(),
            fit: true,
            confirm: None,
        });
    }

    pub(super) fn close_preview(&mut self, ctx: &Context) {
        self.versions.preview = None;
        ctx.set_fonts(self.view.fonts.definitions.clone());
    }

    pub(super) fn preview_workspace(&mut self, ui: &mut Ui) {
        let Some(mut preview) = self.versions.preview.take() else {
            return;
        };
        let mut close = ui.input(|i| i.key_pressed(Key::Escape));
        let state = &preview.view.state;
        let pages = &state.document.pages;
        let active = preview.page;
        let revision = self.view.state.revision;
        ui.horizontal_wrapped(|ui| {
            if ui.button("К макету").clicked() {
                close = true;
            }
            if let Some(version) = state.versions.last() {
                ui.strong(&version.name);
            }
            ui.label(format!("Ревизия #{} · Просмотр", state.revision));
            egui::ComboBox::from_id_salt("preview-page")
                .selected_text(&pages[active].name)
                .show_ui(ui, |ui| {
                    for (i, page) in pages.iter().enumerate() {
                        ui.selectable_value(&mut preview.page, i, &page.name);
                    }
                });
            if active != preview.page || ui.button("Показать целиком").clicked() {
                preview.fit = true;
            }
            if self.actor.can_edit()
                && self.pending.is_none()
                && ui.button("Восстановить версию").clicked()
            {
                preview.confirm = Some(revision);
            }
        });
        if let Some(base) = preview.confirm {
            close = false;
            egui::Modal::new(egui::Id::unique("restore")).show(ui.ctx(),|ui|{
                ui.set_width(400.);
                ui.heading("Вернуть сохранённый макет?");
                if base==revision {
                    ui.label(format!("Версия заменит текущую ревизию #{base}. Комментарии и история останутся. Действие можно отменить."));
                    if ui.button("Восстановить").clicked(){
                        self.submit(Action::RestoreVersion{base,version:state.sequence},After::Restored);
                        preview.confirm=None;
                    }
                } else {
                    ui.label("За время просмотра макет изменился. Проверь последнюю ревизию.");
                }
                if ui.button("Отмена").clicked() || ui.input(|i|i.key_pressed(Key::Escape)) {
                    preview.confirm=None;
                }
            });
        }
        if close {
            self.close_preview(ui.ctx());
        } else {
            preview.draw(ui);
            self.versions.preview = Some(preview);
        }
    }
}

impl Preview {
    fn draw(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(area, Sense::drag());
        let scene = &self.view.scenes[self.page];
        if self.fit {
            if let Some(all) = scene
                .items
                .iter()
                .filter(|i| i.parent.is_none())
                .filter_map(|i| i.visible_bounds)
                .reduce(Bounds::union)
            {
                self.canvas.fit(area, all);
            }
            self.fit = false;
        }
        if self.confirm.is_none() {
            if response.dragged() {
                let delta = response.drag_delta();
                self.canvas.camera.pan(delta.x, delta.y);
            }
            if response.hovered() {
                pan_and_zoom(&mut self.canvas, ui, area);
            }
        }
        let camera = self.canvas.camera;
        let page = &self.view.state.document.pages[self.page];
        let painter = ui.painter().with_clip_rect(area);
        painter.rect_filled(area, 0, color(&page.background));
        let region = Bounds::new(
            camera.x,
            camera.y,
            area.width() / camera.zoom,
            area.height() / camera.zoom,
        );
        let layers = scene.visible(region).into_iter().map(|item| (item, ()));
        for (item, (), phase) in crate::viewport::paint_order(scene, layers) {
            self.view
                .paint_layer(&self.canvas, &painter, area, scene, item, phase);
        }
    }
}

fn pan_and_zoom(canvas: &mut Canvas, ui: &Ui, area: Rect) {
    let (zoom, scroll, position) =
        ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta, i.pointer.hover_pos()));
    let offset = position.unwrap_or_else(|| area.center()) - area.min;
    if (zoom - 1.).abs() > f32::EPSILON {
        canvas
            .camera
            .zoom_at(offset.x, offset.y, canvas.camera.zoom * zoom);
    } else {
        canvas.camera.pan(scroll.x, scroll.y);
    }
}
