use super::Player;
use eframe::egui::{self, Key, Ui};

pub(super) struct Preview {
    url: String,
    pub(super) opened: f64,
    copied: bool,
}

impl Preview {
    pub(super) const fn new(url: String, opened: f64) -> Self {
        Self {
            url,
            opened,
            copied: false,
        }
    }

    fn prompt(&mut self, ui: &Ui, can_copy: bool) -> bool {
        let area = ui.max_rect();
        let width = (area.width() - 64.).clamp(120., 480.);
        let height = (area.height() - 192.).clamp(64., 300.);
        let modal = egui::Modal::new(egui::Id::unique("prototype-address")).show(ui.ctx(), |ui| {
            ui.set_width(width);
            ui.heading("Ссылка прототипа");
            ui.weak("Предпросмотр адреса без перехода на сайт");
            ui.add_space(8.);
            egui::ScrollArea::vertical()
                .id_salt("address")
                .max_height(height)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(self.url.as_str()).selectable(false).wrap());
                });
            ui.add_space(8.);
            ui.horizontal_wrapped(|ui| {
                if can_copy && ui.button("Скопировать адрес").clicked() {
                    ui.ctx().copy_text(self.url.clone());
                    self.copied = true;
                }
                let close = ui.button("Закрыть ссылку").clicked();
                if self.copied {
                    ui.weak("Скопировано");
                }
                close
            })
            .inner
        });
        modal.inner || ui.input(|input| input.key_pressed(Key::Escape))
    }
}

impl Player {
    pub(super) fn show_link(&mut self, ui: &Ui, can_copy: bool, now: f64) {
        if let Some(preview) = &mut self.link
            && preview.prompt(ui, can_copy)
        {
            let duration = now - preview.opened;
            self.link = None;
            self.resume_timers(duration);
            ui.ctx().request_repaint();
        }
    }
}
