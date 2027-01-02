use super::{
    Job,
    browser::{Field, Target},
};
use crate::Editor;
use eframe::egui::{self, Ui};
use etch_core::scene::Scene;
use etch_exchange::{Export, Format, Size};
use std::{path::PathBuf, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Combined,
    Zip,
    Pages,
    Presets,
}

struct PresetReport {
    revision: u64,
    entries: std::collections::HashMap<String, Vec<String>>,
    files: usize,
    issue: Option<String>,
}

impl PresetReport {
    fn build(form: &Form, scene: &Scene, revision: u64) -> Self {
        let mut names = etch_exchange::ArchiveNames::default();
        let mut entries = std::collections::HashMap::with_capacity(form.layers.len());
        let mut files = 0;
        let mut issue = None;
        for id in &form.layers {
            let Some(item) = scene.get(id) else {
                issue.get_or_insert_with(|| format!("Слой удалён · {id}"));
                continue;
            };
            let layer = &item.layer;
            entries.insert(
                id.clone(),
                layer
                    .exports
                    .iter()
                    .map(|preset| names.reserve(&layer.name, preset))
                    .collect(),
            );
            files += layer.exports.len();
            if issue.is_some() {
                continue;
            }
            if item.hidden() || layer.exports.is_empty() {
                issue = Some(format!("{} · Слой скрыт или настройки удалены", layer.name));
                continue;
            }
            for (index, preset) in layer.exports.iter().enumerate() {
                let export = Export {
                    page: &form.page,
                    layers: std::slice::from_ref(id),
                    size: preset.size,
                };
                if export.dimensions(scene).is_err() {
                    issue = Some(format!("{} · №{} · Проверь размер", layer.name, index + 1));
                    break;
                }
            }
        }
        Self {
            revision,
            entries,
            files,
            issue,
        }
    }
}

pub struct Form {
    document: String,
    page: String,
    choices: Vec<String>,
    layers: Vec<String>,
    path: Field,
    mode: Mode,
    report: Option<PresetReport>,
    suffix: String,
    format: Format,
    quality: u8,
    lossless: bool,
    size: Size,
    focus_path: bool,
    error: Option<String>,
}

impl Form {
    pub(super) fn new(editor: &Editor) -> Self {
        let doc = &editor.view.state.document;
        let selection = &editor.canvas.selection;
        Self {
            document: doc.id.clone(),
            page: doc.pages[editor.page].id.clone(),
            choices: selection.clone(),
            layers: selection.clone(),
            path: Field::empty(),
            report: None,
            mode: if selection.len() > 1 {
                Mode::Zip
            } else {
                Mode::Combined
            },
            suffix: String::new(),
            format: Format::Png,
            quality: Format::DEFAULT_JPEG_QUALITY,
            lossless: true,
            size: Size::Scale(1.),
            focus_path: true,
            error: None,
        }
    }

    pub(super) fn boards(editor: &Editor) -> Self {
        let current = &editor.view.state.document.pages[editor.page];
        let layers = etch_exchange::board_ids(current, &editor.canvas.selection);
        Self {
            mode: Mode::Pages,
            format: Format::Pdf,
            choices: layers.clone(),
            layers,
            ..Self::new(editor)
        }
    }

    pub(super) fn presets(editor: &Editor) -> Result<Self, String> {
        let scene = &editor.view.scenes[editor.page];
        let layers: Vec<_> = etch_exchange::preset_layers(scene, &editor.canvas.selection)?
            .into_iter()
            .map(|item| item.layer.id.clone())
            .collect();
        if layers.is_empty() {
            return Err("У видимых слоёв нет настроек экспорта. Выбери слой и добавь формат в панели «Дизайн».".into());
        }
        Ok(Self {
            mode: Mode::Presets,
            choices: layers.clone(),
            layers,
            ..Self::new(editor)
        })
    }

    fn preset_row(
        &self,
        ui: &mut Ui,
        scene: &Scene,
        item: &etch_core::scene::Item,
        selected: &mut bool,
    ) -> bool {
        let layer = &item.layer;
        let mut formats = layer
            .exports
            .iter()
            .take(3)
            .map(|p| p.format.extension().to_ascii_uppercase())
            .collect::<Vec<_>>()
            .join(", ");
        if layer.exports.len() > 3 {
            formats = format!("{formats} +{}", layer.exports.len() - 3);
        }
        ui.weak(formats);
        ui.checkbox(selected, &layer.name)
            .on_hover_ui(|ui| {
                ui.label(&layer.id);
                for (index, preset) in layer.exports.iter().enumerate() {
                    let export = Export {
                        page: &self.page,
                        layers: std::slice::from_ref(&layer.id),
                        size: preset.size,
                    };
                    let size = export.dimensions(scene).map_or_else(
                        |_| "Проверь размер".to_owned(),
                        |[w, h]| format!("{w} × {h} px"),
                    );
                    let name = self
                        .report
                        .as_ref()
                        .and_then(|report| report.entries.get(&layer.id))
                        .and_then(|names| names.get(index));
                    if let Some(name) = name {
                        ui.label(format!("{name} · {size}"));
                    } else {
                        ui.label(format!(
                            "{} · {size}",
                            preset.format.extension().to_ascii_uppercase()
                        ));
                    }
                }
            })
            .changed()
    }

    pub(super) fn is_current(&self, editor: &Editor) -> bool {
        let doc = &editor.view.state.document;
        self.document == doc.id && self.page == doc.pages[editor.page].id
    }

    fn dimensions(&self, scene: &Scene, layers: &[String]) -> Result<[u16; 2], String> {
        Export {
            page: &self.page,
            layers,
            size: self.size,
        }
        .dimensions(scene)
    }

    fn objects(&mut self, ui: &mut Ui, scene: &Scene) {
        ui.horizontal(|ui| {
            ui.label(format!(
                "Выбрано {} из {}",
                self.layers.len(),
                self.choices.len()
            ));
            if ui.button("Все").clicked() {
                self.layers.clone_from(&self.choices);
                self.report = None;
            }
            if ui.button("Снять выбор").clicked() {
                self.layers.clear();
                self.report = None;
            }
        });
        egui::ScrollArea::vertical().max_height(105.).show_rows(
            ui,
            21.,
            self.choices.len(),
            |ui, rows| {
                for index in rows {
                    let id = &self.choices[index];
                    let Some(item) = scene.get(id) else {
                        ui.label(format!("Слой удалён · {id}"));
                        continue;
                    };
                    let mut selected = self.layers.contains(id);
                    let changed = ui
                        .horizontal(|ui| {
                            if self.mode == Mode::Presets {
                                return self.preset_row(ui, scene, item, &mut selected);
                            }
                            let label = if self.mode == Mode::Combined {
                                item.layer.name.clone()
                            } else {
                                let size = self
                                    .dimensions(scene, std::slice::from_ref(id))
                                    .map_or_else(
                                        |_| "Проверь размер".to_owned(),
                                        |[w, h]| format!("{w} × {h} px"),
                                    );
                                ui.label(size);
                                format!("{}{}", item.layer.name, self.suffix)
                            };
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                            ui.checkbox(&mut selected, label)
                                .on_hover_text(id)
                                .changed()
                        })
                        .inner;
                    if changed {
                        self.report = None;
                        if selected {
                            self.layers.push(id.clone());
                            if matches!(self.mode, Mode::Pages | Mode::Presets) {
                                let chosen: std::collections::HashSet<_> =
                                    self.layers.iter().collect();
                                self.layers = self
                                    .choices
                                    .iter()
                                    .filter(|id| chosen.contains(id))
                                    .cloned()
                                    .collect();
                            }
                        } else {
                            self.layers.retain(|other| other != id);
                        }
                    }
                }
            },
        );
    }

    fn formats(&mut self, ui: &mut Ui) {
        if self.mode == Mode::Pages {
            ui.label("Каждая доска займёт отдельную страницу в порядке списка.");
            return;
        }
        let old_format = self.format;
        let old_mode = self.mode;
        if self.choices.len() > 1 {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.mode, Mode::Zip, "Отдельные файлы в ZIP");
                ui.selectable_value(&mut self.mode, Mode::Combined, "Одно изображение");
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Формат");
            for (format, text) in [
                (Format::Png, "PNG"),
                (Format::Jpeg, "JPG"),
                (Format::Webp, "WEBP"),
                (Format::Svg, "SVG"),
                (Format::Pdf, "PDF"),
            ] {
                ui.selectable_value(&mut self.format, format, text);
            }
        });
        if old_mode != self.mode || old_format != self.format {
            let mut path = self.destination();
            if path.extension().is_some() && path.set_extension(self.extension()) {
                self.path.text = path.to_string_lossy().into_owned();
            }
        }
        if self.format == Format::Webp {
            ui.checkbox(&mut self.lossless, "Без потерь");
        }
        if self.quality().is_some() {
            ui.add(egui::Slider::new(&mut self.quality, 1..=100).text("Качество"));
        }
        if self.mode == Mode::Zip {
            ui.horizontal(|ui| {
                ui.label("Суффикс");
                ui.add(egui::TextEdit::singleline(&mut self.suffix).hint_text("Например, @2x"));
            });
        }
    }

    const fn quality(&self) -> Option<u8> {
        match self.format {
            Format::Webp if self.lossless => None,
            Format::Jpeg | Format::Webp => Some(self.quality),
            _ => None,
        }
    }

    fn sizing(&mut self, ui: &mut Ui, scene: &Scene) {
        ui.horizontal(|ui| {
            ui.label("Размер");
            let layers = if self.mode == Mode::Combined {
                &self.layers
            } else {
                self.layers.get(..1).unwrap_or_default()
            };
            let [w, h] = self.dimensions(scene, layers).unwrap_or([256, 256]);
            for (active, name, size) in [
                (
                    matches!(self.size, Size::Scale(_)),
                    "Масштаб",
                    Size::Scale(1.),
                ),
                (
                    matches!(self.size, Size::Width(_)),
                    "Ширина",
                    Size::Width(w),
                ),
                (
                    matches!(self.size, Size::Height(_)),
                    "Высота",
                    Size::Height(h),
                ),
                (
                    matches!(self.size, Size::Exact(..)),
                    "Ш × В",
                    Size::Exact(w, h),
                ),
            ] {
                if ui.selectable_label(active, name).clicked() && !active {
                    self.size = size;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            let pixel = |n| egui::DragValue::new(n).range(1..=8192).suffix(" px");
            match &mut self.size {
                Size::Scale(scale) => {
                    for n in [0.5, 0.75, 1., 1.5, 2., 4., 6.] {
                        ui.selectable_value(scale, n, format!("{n}×"));
                    }
                    ui.add(
                        egui::DragValue::new(scale)
                            .speed(0.05)
                            .range(0.001..=8192.)
                            .suffix("×"),
                    );
                }
                Size::Width(n) | Size::Height(n) => {
                    ui.add(pixel(n));
                    ui.label("С сохранением пропорций");
                }
                Size::Exact(w, h) => {
                    ui.add(pixel(w));
                    ui.label("×");
                    ui.add(pixel(h));
                }
            }
        });
    }

    const fn extension(&self) -> &'static str {
        match self.mode {
            Mode::Zip | Mode::Presets => "zip",
            Mode::Combined | Mode::Pages => self.format.extension(),
        }
    }

    fn destination(&self) -> PathBuf {
        PathBuf::from(self.path.input())
    }

    pub(super) fn show(&mut self, ui: &mut Ui, scene: &Scene, revision: u64) -> Option<PathBuf> {
        ui.heading(match self.choices.len() {
            _ if self.mode == Mode::Pages => "Доски в PDF",
            _ if self.mode == Mode::Presets => "По настройкам слоёв",
            0 => "Экспорт страницы",
            1 => "Экспорт слоя",
            _ => "Экспорт выделения",
        });
        if self.mode == Mode::Presets {
            ui.label(
                "Наведи курсор на слой, чтобы увидеть размеры. При совпадении имён перед суффиксом добавится (2), (3) и т. д.",
            );
        } else {
            self.formats(ui);
            self.sizing(ui, scene);
        }
        if self.choices.len() > 1 || matches!(self.mode, Mode::Pages | Mode::Presets) {
            self.objects(ui, scene);
        }
        ui.separator();
        ui.label(format!("Новый файл .{} · Без перезаписи", self.extension()));
        let field = self
            .path
            .show(ui, "Путь к файлу", Target::Save(self.extension()));
        if std::mem::take(&mut self.focus_path) {
            field.request_focus();
        }
        if field.changed() {
            self.error = None;
        }
        let path = self.output_path(field.changed());
        let action = self.error.as_ref().map_or("Сохранить", |error| {
            ui.colored_label(ui.visuals().error_fg_color, error);
            "Повторить"
        });
        let mut valid = self.choices.is_empty() || !self.layers.is_empty();
        let label = if self.mode == Mode::Presets {
            if self
                .report
                .as_ref()
                .is_none_or(|report| report.revision != revision)
            {
                self.report = Some(PresetReport::build(self, scene, revision));
            }
            let report = self.report.as_ref()?;
            if let Some(reason) = &report.issue {
                ui.colored_label(ui.visuals().error_fg_color, reason);
                valid = false;
            }
            valid &= report.files > 0;
            format!("{action} ZIP · {}", report.files)
        } else if self.mode != Mode::Combined {
            valid &= self
                .layers
                .iter()
                .all(|id| self.dimensions(scene, std::slice::from_ref(id)).is_ok());
            let kind = if self.mode == Mode::Pages {
                "PDF"
            } else {
                "ZIP"
            };
            format!("{action} {kind} · {}", self.layers.len())
        } else if let Ok([w, h]) = self.dimensions(scene, &self.layers)
            && valid
        {
            format!("{action} · {w} × {h} px")
        } else {
            valid = false;
            action.to_owned()
        };
        if !valid && (self.choices.is_empty() || !self.layers.is_empty()) {
            ui.label("Проверь видимость слоёв и размер. Максимум 8192 px на сторону и 16 Мп.");
        }
        let save = ui.add_enabled(
            valid && path.is_some() && !self.path.busy(),
            egui::Button::new(label),
        );
        path.filter(|_| save.clicked())
    }

    fn output_path(&mut self, changed: bool) -> Option<PathBuf> {
        if self.path.input().ends_with(['/', '\\']) {
            return None;
        }
        let mut path = self.destination();
        if path.extension().is_none() {
            return path.set_extension(self.extension()).then_some(path);
        }
        if matches!(self.mode, Mode::Pages | Mode::Presets) {
            return path
                .extension()?
                .eq_ignore_ascii_case(self.extension())
                .then_some(path);
        }
        if self.choices.len() > 1 && path.extension()?.eq_ignore_ascii_case("zip") {
            if changed {
                self.mode = Mode::Zip;
            }
            return (self.mode == Mode::Zip).then_some(path);
        }
        let Ok(format) = Format::from_path(&path) else {
            return None;
        };
        if changed {
            self.format = format;
            self.mode = Mode::Combined;
        }
        (self.mode == Mode::Combined && format == self.format).then_some(path)
    }
}

impl Editor {
    pub(super) fn save_export(&mut self, ctx: &egui::Context, mut form: Box<Form>, dest: PathBuf) {
        if let Some(service) = self.service.clone() {
            use etch_client::Output;
            let output = match form.mode {
                Mode::Zip | Mode::Combined => Output::Image {
                    format: form.format,
                    size: form.size,
                    quality: form.quality(),
                    suffix: (form.mode == Mode::Zip).then_some(form.suffix),
                },
                Mode::Presets => Output::Presets,
                Mode::Pages => Output::Pages,
            };
            self.download(ctx, service, dest, form.page, form.layers, output);
            return;
        }
        let snapshot = Arc::clone(&self.view.state);
        self.work(ctx, false, move || {
            let export = Export {
                page: &form.page,
                layers: &form.layers,
                size: form.size,
            };
            let saved = match form.mode {
                Mode::Zip => export.save_zip(
                    &snapshot.document,
                    &dest,
                    form.format,
                    form.quality(),
                    &form.suffix,
                ),
                Mode::Presets => {
                    etch_exchange::save_presets(&snapshot.document, &form.page, &form.layers, &dest)
                }
                Mode::Pages => export.save_multipage(&snapshot.document, &dest),
                Mode::Combined => export.save(&snapshot.document, &dest, form.quality()),
            };
            if let Err(message) = saved {
                form.focus_path = true;
                form.error = Some(format!("Не удалось сохранить файл. {message}"));
                return Ok(Job::RetryExport(form));
            }
            Ok(Job::Saved(dest))
        });
    }
}
