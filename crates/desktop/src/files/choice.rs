//! Pick a file from a Penpot manifest before parsing its pages or dependencies.
use super::{
    Job,
    browser::{Field, Target},
};
use eframe::egui::{self, Ui};
use etch_exchange::penpot::Package;
use std::{fs::File, io::BufReader};

pub struct Picker {
    source: Package<BufReader<File>>,
    query: String,
    matches: Vec<usize>,
    libraries: Vec<Field>,
}

pub(super) fn open(file: File) -> Result<Job, String> {
    let source = Package::open(BufReader::new(file))?;
    let needs_libraries = source.needs_libraries();
    if let [entry] = source.files()
        && !needs_libraries
    {
        let id = entry.id.clone();
        let data = source.preview(Some(&id))?;
        return Ok(Job::Preview(Box::new(data)));
    }
    let matches = (0..source.files().len()).collect();
    Ok(Job::Choose(Box::new(Picker {
        source,
        query: String::new(),
        matches,
        libraries: if needs_libraries {
            vec![Field::empty()]
        } else {
            Vec::new()
        },
    })))
}

impl Picker {
    pub fn preview(self, id: &str) -> Result<Job, String> {
        let readers = self
            .libraries
            .iter()
            .map(Field::input)
            .filter(|path| !path.is_empty())
            .map(|path| {
                File::open(path)
                    .map(BufReader::new)
                    .map_err(|why| format!("Не удалось открыть библиотеку. {why}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.source
            .preview_with_libraries(Some(id), readers)
            .map(|data| Job::Preview(Box::new(data)))
    }

    /// Даёт приложить один или несколько экспортов до разбора выбранного документа.
    fn library_files(&mut self, ui: &mut Ui) {
        ui.label("Можно приложить библиотеки Penpot или оставить поля пустыми и проверить макет без них.");
        let external = self.source.external_libraries();
        if !external.is_empty() {
            ui.collapsing("Ссылки из архива", |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("pending")
                    .max_height(90.)
                    .show(ui, |ui| {
                        for entry in external {
                            ui.label(format!(
                                "{} · {}",
                                entry.name.as_deref().unwrap_or("Библиотека"),
                                entry.id
                            ));
                        }
                    });
            });
        }
        egui::ScrollArea::vertical()
            .id_salt("archives")
            .max_height(106.)
            .show(ui, |ui| {
                for (index, path) in self.libraries.iter_mut().enumerate() {
                    path.show(
                        ui,
                        &format!("Архив библиотеки {}", index + 1),
                        Target::Library,
                    );
                }
                if self.libraries.len() < etch_exchange::penpot::MAX_LIBRARIES
                    && self.libraries.iter().all(|field| !field.input().is_empty())
                    && ui.small_button("Ещё библиотека").clicked()
                {
                    self.libraries.push(Field::empty());
                    ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                }
            });
        ui.separator();
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<String> {
        ui.heading("Выбери документ");
        if self.libraries.is_empty() {
            ui.label("К нему добавятся связанные библиотеки из этого архива.");
        } else {
            self.library_files(ui);
        }
        let busy = self.libraries.iter().any(Field::busy);
        let files = self.source.files();
        if files.len() > 8
            && ui
                .add(
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text("Найти по названию или ID")
                        .desired_width(f32::INFINITY),
                )
                .changed()
        {
            let query = self.query.trim().to_lowercase();
            self.matches = files
                .iter()
                .enumerate()
                .filter(|(_, file)| {
                    file.name.to_lowercase().contains(&query)
                        || file.id.to_lowercase().contains(&query)
                })
                .map(|(index, _)| index)
                .collect();
        }
        if self.matches.is_empty() {
            ui.label("Ничего не найдено");
        }
        let mut selected = None;
        egui::ScrollArea::vertical().max_height(280.).show_rows(
            ui,
            30.,
            self.matches.len(),
            |ui, rows| {
                if busy {
                    ui.disable();
                }
                for row in rows {
                    let file = &files[self.matches[row]];
                    let category = if file.library {
                        "Библиотека · "
                    } else {
                        ""
                    };
                    let title = format!("{category}{} · {}", file.name, file.id);
                    if ui
                        .add_sized(
                            [ui.available_width(), 30.],
                            egui::Button::new(&title).truncate(),
                        )
                        .on_hover_text(&title)
                        .clicked()
                    {
                        selected = Some(file.id.clone());
                    }
                }
            },
        );
        selected
    }
}
