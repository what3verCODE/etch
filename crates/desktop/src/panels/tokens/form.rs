use super::input::Input;
use eframe::egui::{self, Ui};
use etch_core::tokens::{Change, Library, Theme};

pub(super) enum Entry {
    Token(Input),
    Set {
        enabled: bool,
    },
    Theme {
        group: String,
        sets: Vec<String>,
        activate: bool,
    },
}

pub(super) struct Form {
    previous: Option<String>,
    name: String,
    entry: Entry,
    deleting: bool,
}

pub(super) enum Action {
    Save,
    Back,
}

impl Form {
    pub(super) fn new(previous: Option<&str>, entry: Entry) -> Self {
        Self {
            previous: previous.map(str::to_owned),
            name: previous.unwrap_or_default().into(),
            entry,
            deleting: false,
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, library: &Library, set: &str, focus: bool) {
        let title = match self.entry {
            Entry::Token(_) => "Токен",
            Entry::Set { .. } => "Набор токенов",
            Entry::Theme { .. } => "Тема",
        };
        ui.heading(title);
        if self.deleting {
            ui.label(format!(
                "Удалить «{}» из документа?",
                self.previous.as_deref().unwrap_or_default()
            ));
            return;
        }
        if let Entry::Token(input) = &mut self.entry {
            input.select_type(ui);
        }
        let label = ui.label("Название");
        let name = ui
            .add(egui::TextEdit::singleline(&mut self.name).desired_width(f32::INFINITY))
            .labelled_by(label.id);
        if focus {
            name.request_focus();
        }
        match &mut self.entry {
            Entry::Token(input) => {
                input.show(ui, library);
                ui.weak(format!("Набор «{set}»"));
                if self.previous.as_ref().is_some_and(|old| old != &self.name) {
                    ui.label("Новое имя применится ко всем наборам, ссылкам и привязкам слоёв.");
                }
            }
            Entry::Set { enabled } => {
                let label = if library.is_empty() {
                    String::from("Включить в первую тему")
                } else if library.manual.is_some() {
                    String::from("Включить в текущий выбор")
                } else {
                    format!("Включить в тему «{}»", library.active)
                };
                ui.checkbox(enabled, label);
            }
            Entry::Theme {
                group,
                sets,
                activate,
            } => {
                let label = ui.label("Группа");
                ui.add(
                    egui::TextEdit::singleline(group)
                        .hint_text("Без группы")
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(label.id);
                if !library.is_empty()
                    && !self
                        .previous
                        .as_deref()
                        .is_some_and(|old| library.is_active(old))
                {
                    ui.checkbox(activate, "Сделать активной");
                }
                choose_sets(ui, library, sets);
            }
        }
    }

    pub(super) fn actions(&mut self, ui: &mut Ui, enabled: bool) -> Option<Action> {
        ui.horizontal(|ui| {
            if self.deleting {
                if ui
                    .add_enabled(enabled, egui::Button::new("Подтвердить удаление"))
                    .clicked()
                {
                    return Some(Action::Save);
                }
                if ui.button("Отмена").clicked() {
                    self.deleting = false;
                }
                return None;
            }
            if ui
                .add_enabled(enabled, egui::Button::new("Сохранить"))
                .on_hover_text(crate::style::shortcut(
                    ui,
                    egui::Modifiers::COMMAND,
                    egui::Key::Enter,
                ))
                .clicked()
                || (enabled
                    && ui.input_mut(|input| {
                        input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)
                    }))
            {
                return Some(Action::Save);
            }
            if ui.button("Назад").clicked() {
                return Some(Action::Back);
            }
            if self.previous.is_some()
                && ui
                    .add_enabled(enabled, egui::Button::new("Удалить…"))
                    .clicked()
            {
                self.deleting = true;
            }
            None
        })
        .inner
    }

    pub(super) fn change(&self, set: &str) -> Result<Change, String> {
        if self.deleting {
            let name = self.previous.clone().ok_or("Сначала выбери объект")?;
            return Ok(match self.entry {
                Entry::Token(_) => Change::DeleteToken {
                    set: set.into(),
                    name,
                },
                Entry::Set { .. } => Change::DeleteSet { name },
                Entry::Theme { .. } => Change::DeleteTheme { name },
            });
        }
        let name = if self.previous.as_ref() == Some(&self.name) {
            self.name.clone()
        } else {
            self.name.trim().to_owned()
        };
        if name.trim().is_empty() {
            return Err("Введи название".into());
        }
        if name.len() > 256 || name.chars().any(char::is_control) {
            return Err("Сократи название и убери управляющие символы".into());
        }
        let previous = self.previous.clone();
        Ok(match &self.entry {
            Entry::Token(input) => Change::Token {
                set: set.to_owned(),
                previous,
                name,
                value: input.token()?,
            },
            Entry::Set { enabled } => Change::Set {
                previous,
                name,
                enabled: *enabled,
            },
            Entry::Theme {
                group,
                sets,
                activate,
            } => Change::Theme {
                previous,
                theme: Theme {
                    group: group.trim().to_owned(),
                    name,
                    sets: sets.clone(),
                },
                activate: *activate,
            },
        })
    }
}

fn choose_sets(ui: &mut Ui, library: &Library, sets: &mut Vec<String>) {
    if library.sets.is_empty() {
        ui.weak("Наборы можно добавить позже.");
        return;
    }
    ui.weak("При совпадении имён используется токен из последнего набора.");
    let mut remove = None;
    let mut swap = None;
    let mut add = None;
    egui::ScrollArea::vertical()
        .max_height(240.)
        .show(ui, |ui| {
            for (i, name) in sets.iter().enumerate() {
                ui.push_id(name, |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(i > 0, egui::Button::new("↑").small())
                            .on_hover_text("Выше")
                            .clicked()
                        {
                            swap = Some((i, i - 1));
                        }
                        if ui
                            .add_enabled(i + 1 < sets.len(), egui::Button::new("↓").small())
                            .on_hover_text("Ниже")
                            .clicked()
                        {
                            swap = Some((i, i + 1));
                        }
                        let mut active = true;
                        if ui.checkbox(&mut active, name).changed() {
                            remove = Some(i);
                        }
                    });
                });
            }
            for set in &library.sets {
                if !sets.contains(&set.name) {
                    let mut active = false;
                    if ui.checkbox(&mut active, &set.name).changed() {
                        add = Some(set.name.clone());
                    }
                }
            }
        });
    if let Some(i) = remove {
        sets.remove(i);
    }
    if let Some((a, b)) = swap {
        sets.swap(a, b);
    }
    if let Some(name) = add {
        sets.push(name);
    }
}
