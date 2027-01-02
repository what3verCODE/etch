//! Save a native copy separately from rendered graphics and server backups.
use super::{
    Dialog, Job,
    browser::{Field, Target},
};
use crate::Editor;
use eframe::egui::{self, Ui};
use etch_core::library;
use etch_exchange::portable::{self, Preview};
use std::{path::PathBuf, sync::Arc};

const MEDIA: &str = "В копию входят все страницы и изображения, включая неиспользуемые. История, комментарии и права доступа остаются в исходном профиле.";

pub struct Save {
    id: String,
    path: Field,
    focus: bool,
    error: Option<String>,
}

impl Editor {
    pub(crate) fn open_copy(&mut self) {
        if self.actor.can_inspect() {
            self.dialog = Some(Dialog::SaveCopy(Box::new(Save {
                id: self.view.state.document.id.clone(),
                path: Field::empty(),
                focus: true,
                error: None,
            })));
        }
    }

    pub(super) fn review_copy(
        &mut self,
        ui: &mut Ui,
        preview: &Preview,
        accepted: &mut bool,
    ) -> bool {
        let report = &preview.report;
        ui.heading(&report.name);
        ui.label(format!(
            "Страниц {}   ·   Слоёв {}   ·   Изображений {}",
            report.pages, report.layers, report.images
        ));
        ui.label(format!(
            "Стилей текста {}   ·   Тем {}",
            report.typographies, report.themes
        ));
        ui.label(MEDIA);
        if !report.issues.is_empty() {
            ui.separator();
            egui::ScrollArea::vertical().max_height(190.).show_rows(
                ui,
                29.,
                report.issues.len(),
                |ui, range| {
                    for index in range {
                        let issue = &report.issues[index];
                        ui.add(egui::Label::new(issue).truncate())
                            .on_hover_text(issue);
                    }
                },
            );
            ui.checkbox(accepted, "Принимаю отключение библиотек");
        }
        self.project_choice(ui);
        let enabled = self.actor.can_edit()
            && self.pending.is_none()
            && (report.issues.is_empty() || *accepted);
        if ui
            .add_enabled(enabled, egui::Button::new("Открыть как копию"))
            .clicked()
        {
            self.import_document(preview.document.clone());
            return true;
        }
        false
    }
}

impl Save {
    pub fn show(&mut self, ui: &mut Ui, editor: &mut Editor) -> bool {
        let state = &editor.view.state;
        let document = &state.document;
        if !editor.actor.can_inspect() || document.id != self.id {
            editor.error = Some("Документ или права доступа изменились".into());
            return true;
        }
        ui.heading("Сохранить копию .etch");
        ui.label(&document.name);
        ui.label(MEDIA);
        if library::linked(document).next().is_some() {
            ui.label("При открытии копии связанные библиотеки станут локальными страницами без автоматических обновлений.");
        }
        let field = self.path.show(ui, "Путь к файлу", Target::Save("etch"));
        if std::mem::take(&mut self.focus) {
            field.request_focus();
        }
        if field.changed() {
            self.error = None;
        }
        let input = self.path.input();
        let mut path = PathBuf::from(input);
        if path.extension().is_none() {
            path.set_extension("etch");
        }
        let valid = !input.ends_with(['/', '\\'])
            && path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("etch"));
        if !input.is_empty() && !valid {
            ui.colored_label(
                ui.visuals().error_fg_color,
                "Укажи новый файл с расширением .etch",
            );
        }
        if let Some(reason) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, reason);
        }
        let ready = valid && !input.is_empty() && !self.path.busy() && editor.pending.is_none();
        if ui
            .add_enabled(ready, egui::Button::new("Сохранить копию"))
            .clicked()
        {
            if let Some(service) = editor.service.clone() {
                editor.download(
                    ui.ctx(),
                    service,
                    path,
                    String::new(),
                    Vec::new(),
                    etch_client::Output::Portable,
                );
                return true;
            }
            let state = Arc::clone(state);
            editor.work(ui.ctx(), false, move || {
                Ok(match portable::save(&state.document, &path) {
                    Ok(_) => Job::Saved(path),
                    Err(reason) => Job::RetryCopy(Box::new(Self {
                        id: state.document.id.clone(),
                        path: path.to_string_lossy().into_owned().into(),
                        focus: true,
                        error: Some(reason),
                    })),
                })
            });
            return true;
        }
        false
    }
}
