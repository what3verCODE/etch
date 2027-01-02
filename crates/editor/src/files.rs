pub mod browser;
mod choice;
mod crop;
mod export;
mod images;
pub use images::Batch;
mod portable;
mod remote;
mod replace;
mod svg;

use crate::{After, Editor, Zoom};
use eframe::egui::{self, Context, Key, Ui};
use etch_core::{
    document::{Document, Kind},
    edit::Operation,
    media::{self, Raster},
    protocol::Action,
};
use etch_exchange::penpot::{Preview, Report};
use std::{
    fs::File,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
};

pub enum Job {
    Cancelled,
    Imported(etch_client::Imported),
    #[cfg(target_arch = "wasm32")]
    Photo(PathBuf, Arc<Raster>),
    Images(Batch),
    Replacement {
        target: replace::Target,
        asset: String,
        operations: Vec<Operation>,
    },
    Preview(Box<Preview>),
    Portable(Box<etch_exchange::portable::Preview>),
    RetryCopy(Box<portable::Save>),
    Choose(Box<choice::Picker>),
    Svg(Box<svg::Review>),
    Saved(PathBuf),
    RetryExport(Box<export::Form>),
    Copy(String),
}

pub enum Dialog {
    Shortcuts(crate::panels::ShortcutHelp),
    Tokens(Box<crate::panels::TokenEditor>),
    Crop(Box<crop::Form>),
    Source(browser::Field),
    SaveCopy(Box<portable::Save>),
    Portable {
        preview: Box<etch_exchange::portable::Preview>,
        accepted: bool,
    },
    Choose(Box<choice::Picker>),
    Svg(Box<svg::Review>),
    Review {
        preview: Box<Preview>,
        accepted: bool,
    },
    Export(Box<export::Form>),
    Issues(Arc<Report>),
    Waiting {
        reply: Receiver<Result<Job, String>>,
        preview: bool,
    },
}

/// Ограничивает размер ещё при чтении файла и проверяет исходное изображение.
fn read_image(path: &std::path::Path) -> Result<Arc<Raster>, String> {
    use std::io::Read;
    let file = File::open(path).map_err(|e| format!("Не удалось открыть изображение. {e}"))?;
    let mut data = Vec::new();
    file.take(media::MAX_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| format!("Не удалось прочитать изображение. {e}"))?;
    Raster::from_bytes(&data).map(Arc::new)
}

impl Editor {
    fn work(
        &mut self,
        ctx: &Context,
        preview: bool,
        run: impl FnOnce() -> Result<Job, String> + Send + 'static,
    ) {
        let (sender, reply) = mpsc::channel();
        let ctx = ctx.clone();
        if let Err(why) = crate::background::run(move || {
            if sender.send(run()).is_ok() {
                ctx.request_repaint();
            }
        }) {
            self.error = Some(why.to_string());
            return;
        }
        self.dialog = Some(Dialog::Waiting { reply, preview });
    }

    pub(super) fn import_file(&mut self, ctx: &Context, path: PathBuf, dropped: bool) {
        if !self.actor.can_edit() {
            self.error = Some("Нет прав на создание документа".into());
            return;
        }
        let ext = path
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if self.view.catalog_only && !matches!(ext.as_str(), "etch" | "penpot") {
            self.error = Some("Открой документ, чтобы добавить изображение или SVG".into());
            return;
        }
        if matches!(ext.as_str(), "png" | "webp" | "jpg" | "jpeg") {
            self.place_images(ctx, vec![path], dropped);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(service) = self.service.clone() {
            self.upload(service, ctx, path, ext);
            return;
        }
        if ext == "svg" {
            self.import_svg(ctx, path, dropped);
            return;
        }
        self.projects = crate::team::Projects::default();
        self.send(crate::Command::Projects);
        self.work(ctx, true, move || {
            let file = File::open(&path).map_err(|e| format!("Не удалось открыть файл. {e}"))?;
            if ext == "etch" {
                etch_exchange::portable::read(file).map(|p| Job::Portable(Box::new(p)))
            } else {
                choice::open(file)
            }
        });
    }

    pub(super) fn open_import(&mut self) {
        if self.actor.can_edit() {
            self.dialog = Some(Dialog::Source(browser::Field::empty()));
        }
    }

    pub(super) fn open_export(&mut self) {
        self.dialog = Some(Dialog::Export(Box::new(export::Form::new(self))));
    }

    pub(super) fn export_controls(&mut self, ui: &mut Ui) {
        ui.separator();
        if matches!(self.dialog, Some(Dialog::Waiting { preview: false, .. })) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Экспортирую…");
            });
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Экспорт…")
                .on_hover_text(crate::style::shortcut(
                    ui,
                    egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
                    Key::E,
                ))
                .clicked()
            {
                self.open_export();
            }
            if ui.button("Скопировать SVG").clicked() {
                self.copy_svg(ui.ctx(), self.page, self.canvas.selection.clone());
            }
            if self.actor.can_inspect()
                && self.view.state.document.pages[self.page]
                    .layers
                    .iter()
                    .any(|layer| !layer.hidden && matches!(layer.kind, Kind::Board { .. }))
                && ui.button("Доски в PDF…").clicked()
            {
                self.dialog = Some(Dialog::Export(Box::new(export::Form::boards(self))));
            }
            if self.actor.can_inspect()
                && ui
                    .button("Сохранить копию .etch…")
                    .on_hover_text(crate::style::shortcut(
                        ui,
                        egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
                        Key::S,
                    ))
                    .clicked()
            {
                self.open_copy();
            }
            if self.actor.can_inspect()
                && ui
                    .button("По настройкам слоёв…")
                    .on_hover_text(
                        "Собрать ZIP для выделения или всей страницы, если ничего не выбрано",
                    )
                    .clicked()
            {
                match export::Form::presets(self) {
                    Ok(form) => self.dialog = Some(Dialog::Export(Box::new(form))),
                    Err(message) => self.error = Some(message),
                }
            }
        });
    }

    pub(super) fn copy_svg(&mut self, ctx: &Context, page: usize, layers: Vec<String>) {
        let snapshot = Arc::clone(&self.view.state);
        self.work(ctx, false, move || {
            let export = etch_exchange::Export {
                page: &snapshot.document.pages[page].id,
                layers: &layers,
                size: etch_exchange::Size::Scale(1.),
            };
            export.svg(&snapshot.document).map(Job::Copy)
        });
    }

    fn completed_file(&mut self, ctx: &Context, job: Job) -> Option<Dialog> {
        match job {
            Job::Cancelled => {}
            Job::Imported(result) => {
                self.send(crate::Command::Open(result.document));
                let issues = result.report["issues"].as_array().map_or(0, Vec::len);
                self.flash(&format!("Импорт завершён. Замечаний: {issues}"));
            }
            #[cfg(target_arch = "wasm32")]
            Job::Photo(path, image) => {
                self.place(ctx, vec![path], false, move |_| Ok(Arc::clone(&image)));
            }
            Job::Images(batch) => batch.insert(self),
            Job::Replacement {
                target,
                asset,
                operations,
            } => target.apply(self, asset, operations),
            Job::Choose(form) => return Some(Dialog::Choose(form)),
            Job::Portable(preview) => {
                return Some(Dialog::Portable {
                    preview,
                    accepted: false,
                });
            }
            Job::RetryCopy(form) => return Some(Dialog::SaveCopy(form)),
            Job::Svg(mut form) if form.clean() => form.insert(self),
            Job::Svg(form) => return Some(Dialog::Svg(form)),
            Job::Preview(data) => {
                return Some(Dialog::Review {
                    preview: data,
                    accepted: false,
                });
            }
            Job::Copy(svg) => {
                ctx.copy_text(svg);
                self.flash("SVG скопирован");
            }
            Job::Saved(path) => self.flash(&format!("Сохранено в {}", path.display())),
            Job::RetryExport(form) => return Some(Dialog::Export(form)),
        }
        None
    }

    fn drop_files(&mut self, ctx: &Context) {
        if self.dialog.is_none() {
            let files = ctx.input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
            if !files.is_empty() {
                if self.documents.is_some() && !self.view.catalog_only {
                    self.dismiss_catalog();
                }
                #[cfg(target_arch = "wasm32")]
                if let [file] = files.as_slice()
                    && let Some(file) = file.web_file()
                {
                    self.pick(ctx, Some(file.clone()));
                } else {
                    self.error = Some("Перенеси один файл".into());
                }
                #[cfg(not(target_arch = "wasm32"))]
                if let [file] = files.as_slice() {
                    self.import_file(ctx, file.path().to_path_buf(), true);
                } else if self.view.catalog_only {
                    self.error = Some("Открой документ, чтобы добавить изображения".into());
                } else {
                    let paths = files.iter().map(|file| file.path().to_path_buf()).collect();
                    self.place_images(ctx, paths, true);
                }
            }
        }
    }

    pub(super) fn files(&mut self, ctx: &Context) {
        self.drop_files(ctx);
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        if let Dialog::Waiting { reply, preview } = &dialog {
            match reply.try_recv() {
                Ok(Ok(job)) => {
                    let Some(ready) = self.completed_file(ctx, job) else {
                        return;
                    };
                    dialog = ready;
                }
                Ok(Err(message)) => {
                    self.error = Some(message);
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.error = Some("Операция прервалась".into());
                    return;
                }
                Err(TryRecvError::Empty) if !preview => {
                    self.dialog = Some(dialog);
                    return;
                }
                Err(TryRecvError::Empty) => (),
            }
        }
        if let Dialog::Export(form) = &dialog
            && !form.is_current(self)
        {
            self.error = Some("Страница изменилась. Выбери слои заново.".into());
            return;
        }
        let mut destination = None;
        let mut selected = None;
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        egui::Modal::new(egui::Id::unique("files")).show(ctx, |ui| {
            ui.set_width(470.);
            close |= match &mut dialog {
                Dialog::Shortcuts(form) => {
                    form.show(ui);
                    false
                }
                Dialog::Tokens(form) => form.show(ui, self),
                Dialog::Crop(form) => form.show(ui, self),
                Dialog::Source(path) => self.source_form(ui, path),
                Dialog::SaveCopy(form) => form.show(ui, self),
                Dialog::Portable { preview, accepted } => self.review_copy(ui, preview, accepted),
                Dialog::Choose(form) => {
                    selected = form.show(ui);
                    selected.is_some()
                }
                Dialog::Svg(form) => form.show(ui, self),
                Dialog::Review { preview, accepted } => self.review(ui, preview, accepted),
                Dialog::Export(form) => {
                    destination =
                        form.show(ui, &self.view.scenes[self.page], self.view.state.revision);
                    destination.is_some()
                }
                Dialog::Issues(report) => self.issues(ui, report),
                Dialog::Waiting { .. } => {
                    ui.spinner();
                    ui.label("Читаю файл…");
                    false
                }
            };
            ui.add_space(6.);
            close |= ui.button("Закрыть   Esc").clicked();
        });
        if !close {
            self.dialog = Some(dialog);
            return;
        }
        match (dialog, selected, destination) {
            (Dialog::Choose(form), Some(id), _) => self.work(ctx, true, move || form.preview(&id)),
            (Dialog::Export(form), _, Some(path)) => self.save_export(ctx, form, path),
            _ => {}
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn source_form(&mut self, ui: &mut Ui, _path: &mut browser::Field) -> bool {
        ui.heading("Импорт документа");
        ui.label("Открой .etch, .penpot или .svg в черновиках либо добавь изображение на холст");
        if !ui.button("Выбрать файл…").clicked() {
            return false;
        }
        self.pick(ui.ctx(), None);
        true
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn source_form(&mut self, ui: &mut Ui, path: &mut browser::Field) -> bool {
        if !self.actor.can_edit() {
            self.error = Some("Нет прав на импорт".into());
            return true;
        }
        ui.heading("Импорт");
        if self.view.catalog_only {
            ui.label("Укажи путь к документу .etch или архиву .penpot.");
        } else {
            ui.label(
                "Перетащи .etch, .penpot, SVG, PNG, JPEG или WebP на холст или укажи путь к файлу.",
            );
            ui.label("SVG добавится на текущую страницу как редактируемая доска.");
        }
        let target = if self.view.catalog_only {
            browser::Target::Documents
        } else {
            browser::Target::Import
        };
        path.show(ui, "Путь к файлу", target);
        if ui
            .add_enabled(
                !path.busy() && !path.input().is_empty(),
                egui::Button::new("Проверить файл"),
            )
            .clicked()
        {
            self.import_file(ui.ctx(), path.input().into(), false);
            return true;
        }
        false
    }

    pub(crate) fn import_document(&mut self, document: Document) {
        let project = self.projects.selected.take();
        self.submit(Action::Create { document, project }, After::Stay);
    }

    fn review(&mut self, ui: &mut Ui, preview: &Preview, accepted: &mut bool) -> bool {
        let report = &preview.report;
        ui.heading(&report.name);
        ui.label(format!(
            "Страниц   {}      Слоёв   {}      Изображений   {}",
            report.pages, report.layers, report.images
        ));
        if report.exports > 0 {
            ui.label(format!("Настроек экспорта   {}", report.exports));
        }
        if report.interactions > 0 || report.flows > 0 || report.guides > 0 || report.grids > 0 {
            ui.label(format!(
                "Потоков   {}      Взаимодействий   {}      Направляющих   {}      Сеток   {}",
                report.flows, report.interactions, report.guides, report.grids
            ));
        }
        if report.typographies > 0 || report.gradients > 0 || report.svg_definitions > 0 {
            ui.label(format!(
                "Стилей текста   {}      Градиентов   {}      SVG defs   {}",
                report.typographies, report.gradients, report.svg_definitions
            ));
        }
        if report.shadows > 0 || report.blurs > 0 {
            ui.label(format!(
                "Теней   {}      Размытий   {}",
                report.shadows, report.blurs
            ));
        }
        if report.components > 0 {
            ui.label(format!(
                "Компонентов   {}      Экземпляров   {}",
                report.components, report.instances
            ));
        }
        if !report.libraries.is_empty() {
            ui.label(format!("Библиотеки на отдельных страницах   {}. Изменения в исходном Penpot не синхронизируются.",report.libraries.len()));
        }
        if !report.remapped_ids.is_empty() {
            let count: usize = report
                .remapped_ids
                .values()
                .map(std::collections::BTreeMap::len)
                .sum();
            ui.label(format!(
                "Совпадающих ID из разных файлов разделено   {count}"
            ));
        }
        if report.themes > 0 {
            ui.label(format!(
                "Тем   {}      Токенов   {}      Связанных слоёв   {}",
                report.themes, report.tokens, report.bound_layers
            ));
        }
        if report.saved_paints > 0 {
            ui.label(format!(
                "Цветов, отличающихся от токена, оставлено как в макете   {}",
                report.saved_paints
            ));
        }
        if report.saved_families > 0 {
            ui.label(format!(
                "Шрифтов, отличающихся от токена, оставлено как в макете   {}",
                report.saved_families
            ));
        }
        ui.label("Etch создаст отдельный документ. Исходный файл сохранится.");
        if report.plugin_data != 0 {
            ui.label(format!(
                "Объектов с данными плагинов   {}. Etch сохранит строки без запуска плагинов.",
                report.plugin_data
            ));
        }
        self.project_choice(ui);
        if !report.issues.is_empty() {
            ui.separator();
            ui.colored_label(
                self.colors.accent,
                format!("Предупреждений   {}", report.issues.len()),
            );
            issue_rows(ui, report, false);
            ui.checkbox(accepted, "Принимаю перечисленные изменения");
        }
        let enabled = self.actor.can_edit()
            && self.pending.is_none()
            && (report.issues.is_empty() || *accepted);
        if ui
            .add_enabled(enabled, egui::Button::new("Импортировать"))
            .clicked()
        {
            self.import_document(preview.document.clone());
            self.imported = Some((preview.document.id.clone(), Arc::new(report.clone())));
            return true;
        }
        false
    }

    fn issues(&mut self, ui: &mut Ui, report: &Report) -> bool {
        ui.heading("Отчёт об импорте");
        if let Some(n) = issue_rows(ui, report, true)
            && let Some(issue) = report.issues.get(n)
            && let Some(page) = &issue.page
        {
            self.go_to(page);
            if let Some(id) = &issue.layer
                && self.view.scenes[self.page].get(id).is_some()
            {
                self.canvas.select(id, false);
                self.zoom = Some(Zoom::Selected);
            }
            return true;
        }
        false
    }
}

fn issue_rows(ui: &mut Ui, report: &Report, links: bool) -> Option<usize> {
    let mut clicked = None;
    egui::ScrollArea::vertical().max_height(280.).show_rows(
        ui,
        30.,
        report.issues.len(),
        |ui, range| {
            for n in range {
                let issue = &report.issues[n];
                let message = issue.layer.as_ref().map_or_else(
                    || issue.reason.clone(),
                    |id| format!("{}  ·  {id}", issue.reason),
                );
                let line = egui::Button::new(&message).frame(false).truncate();
                if ui.add(line).on_hover_text(&message).clicked() && links {
                    clicked = Some(n);
                }
            }
        },
    );
    clicked
}
