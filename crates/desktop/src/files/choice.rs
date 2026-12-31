//! Pick a file from a Penpot manifest before parsing its pages or dependencies.
use super::Job;
use eframe::egui::{self, Ui};
use etch_exchange::penpot::Package;
use std::{fs::File, io::BufReader};

pub struct Picker {
    source: Package<BufReader<File>>,
    query: String,
    matches: Vec<usize>,
}

pub(super) fn open(file: File) -> Result<Job, String> {
    let source = Package::open(BufReader::new(file))?;
    if let [entry] = source.files() {
        let id = entry.id.clone();
        let data = source.preview(Some(&id))?;
        return Ok(Job::Preview(Box::new(data)));
    }
    let matches = (0..source.files().len()).collect();
    Ok(Job::Choose(Box::new(Picker {
        source,
        query: String::new(),
        matches,
    })))
}

impl Picker {
    pub fn preview(self, id: &str) -> Result<Job, String> {
        self.source
            .preview(Some(id))
            .map(|data| Job::Preview(Box::new(data)))
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<String> {
        ui.heading("Выбери документ");
        ui.label("К нему добавятся связанные библиотеки из этого архива.");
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
