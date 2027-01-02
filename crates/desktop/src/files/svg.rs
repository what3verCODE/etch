//! Insert a reviewed SVG into the original document and page in a single undo step.
use super::Job;
use crate::{After, Editor};
use eframe::egui::{self, Context, Ui};
use etch_core::{edit::Operation, protocol::Snapshot};
use etch_exchange::svg::{self, Report};
use std::{fs::File, io::BufReader, path::PathBuf, sync::Arc};

pub struct Review {
    report: Report,
    document: String,
    page: String,
    base: u64,
    operations: Vec<Operation>,
}

struct Destination {
    parent: String,
    page: String,
    center: (f32, f32),
}

impl Editor {
    pub(super) fn import_svg(&mut self, ctx: &Context, path: PathBuf, dropped: bool) {
        let Some(area) = self.viewport else {
            self.error = Some("Открой страницу для вставки SVG".into());
            return;
        };
        let page = &self.view.state.document.pages[self.page];
        let scene = &self.view.scenes[self.page];
        let selected = if dropped {
            None
        } else {
            self.canvas.selected_board(scene)
        };
        let pointer = ctx
            .input(|input| input.pointer.hover_pos())
            .filter(|pos| dropped && area.contains(*pos))
            .unwrap_or_else(|| area.center());
        let point = self.canvas.world(area, pointer);
        let (parent, center) = crate::canvas::insertion_point(scene, &page.id, point, selected);
        self.load_svg(ctx, parent, center, move || {
            let file = File::open(&path).map_err(|why| format!("Не удалось открыть SVG. {why}"))?;
            let name = path
                .file_stem()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or("SVG");
            svg::read(BufReader::new(file), name)
        });
    }

    /// Пропускает SVG из буфера через тот же разбор и проверку потерь, что и файл.
    pub(crate) fn paste_svg(
        &mut self,
        ctx: &Context,
        parent: String,
        center: (f32, f32),
        text: String,
    ) {
        self.load_svg(ctx, parent, center, move || {
            svg::read(text.trim_start().as_bytes(), "SVG")
        });
    }

    /// Обрабатывает источник в фоне и привязывает результат к исходной странице и ревизии.
    fn load_svg(
        &mut self,
        ctx: &Context,
        parent: String,
        center: (f32, f32),
        read: impl FnOnce() -> Result<svg::Preview, String> + Send + 'static,
    ) {
        let dest = Destination {
            parent,
            page: self.view.state.document.pages[self.page].id.clone(),
            center,
        };
        let state = Arc::clone(&self.view.state);
        self.work(ctx, true, move || {
            Review::prepare(read()?, &state, dest).map(|preview| Job::Svg(Box::new(preview)))
        });
    }
}

impl Review {
    fn prepare(preview: svg::Preview, state: &Snapshot, dest: Destination) -> Result<Self, String> {
        let (report, operations) = preview.into_insert(dest.parent, dest.center, None)?;
        state.document.apply(&operations)?;
        Ok(Self {
            report,
            document: state.document.id.clone(),
            page: dest.page,
            base: state.revision,
            operations,
        })
    }

    pub const fn clean(&self) -> bool {
        self.report.issues.is_empty()
    }

    fn current(&self, editor: &Editor) -> bool {
        let state = &editor.view.state;
        state.document.id == self.document
            && state.revision == self.base
            && state.document.pages[editor.page].id == self.page
            && editor.actor.can_edit()
    }

    pub fn insert(&mut self, editor: &mut Editor) {
        if self.current(editor) {
            editor.edit_at(
                self.base,
                "Вставить SVG",
                std::mem::take(&mut self.operations),
                After::Select(vec![self.report.root.clone()]),
            );
        } else {
            editor.error = Some("Страница изменилась. Выбери SVG заново.".into());
        }
    }

    pub fn show(&mut self, ui: &mut Ui, editor: &mut Editor) -> bool {
        if !self.current(editor) {
            editor.error = Some("Страница изменилась. Выбери SVG заново.".into());
            return true;
        }
        let report = &self.report;
        ui.heading(&report.name);
        ui.label(format!(
            "Доска {} × {}   ·   Слоёв {}   ·   Изображений {}",
            report.width, report.height, report.layers, report.images
        ));
        ui.separator();
        ui.label("Проверь, что изменится при вставке SVG");
        egui::ScrollArea::vertical()
            .max_height(240.)
            .show(ui, |ui| {
                for issue in &report.issues {
                    ui.label(format!("{}  ·  {}", issue.element, issue.reason));
                }
            });
        if ui
            .add_enabled(
                editor.pending.is_none(),
                egui::Button::new("Вставить с изменениями"),
            )
            .clicked()
        {
            self.insert(editor);
            return true;
        }
        false
    }
}
