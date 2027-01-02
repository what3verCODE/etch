use super::form::{Action, Entry, Form};
use super::input::Input;
use crate::{After, Editor};
use eframe::egui::{self, Ui};
use etch_core::{
    document::Document,
    tokens::{Library, Token},
};
use std::sync::Arc;

pub struct TokenEditor {
    document: String,
    original: Arc<Library>,
    tab: Tab,
    set: String,
    query: String,
    draft: Option<Form>,
    focus: bool,
    error: Option<String>,
    submitted: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Tokens,
    Sets,
    Themes,
}

impl TokenEditor {
    pub(super) fn new(doc: &Document) -> Self {
        let library = &doc.tokens;
        let set = library
            .active_sets()
            .last()
            .or_else(|| library.sets.first().map(|set| &set.name))
            .cloned()
            .unwrap_or_else(|| String::from("Базовые"));
        Self {
            document: doc.id.clone(),
            original: Arc::clone(library),
            set,
            query: String::new(),
            tab: Tab::Tokens,
            draft: None,
            focus: false,
            error: None,
            submitted: false,
        }
    }

    fn start(&mut self, form: Form) {
        self.draft = Some(form);
        self.focus = true;
        self.error = None;
    }

    fn browse(&mut self, ui: &mut Ui) {
        let library = Arc::clone(&self.original);
        let active = library.active_sets();
        ui.heading("Управление токенами");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Tokens, "Токены");
            ui.selectable_value(&mut self.tab, Tab::Sets, "Наборы");
            ui.selectable_value(&mut self.tab, Tab::Themes, "Темы");
        });
        ui.separator();
        match self.tab {
            Tab::Tokens => self.browse_tokens(ui, &library),
            Tab::Sets => {
                if ui.button("Новый набор").clicked() {
                    self.start(Form::new(None, Entry::Set { enabled: true }));
                }
                egui::ScrollArea::vertical()
                    .max_height(280.)
                    .show(ui, |ui| {
                        for set in &library.sets {
                            let enabled = active.contains(&set.name);
                            ui.horizontal(|ui| {
                                if ui.selectable_label(false, &set.name).clicked() {
                                    // Поле формы меняет состав первой темы, индикатор учитывает все группы.
                                    let member = library
                                        .themes
                                        .iter()
                                        .find(|theme| theme.name == library.active)
                                        .map_or(enabled, |theme| theme.sets.contains(&set.name));
                                    self.start(Form::new(
                                        Some(&set.name),
                                        Entry::Set { enabled: member },
                                    ));
                                }
                                ui.weak(format!("Токенов  {}", set.tokens.len()));
                                if enabled {
                                    ui.weak("Активен");
                                }
                            });
                        }
                    });
            }
            Tab::Themes => {
                if ui.button("Новая тема").clicked() {
                    let sets = active;
                    self.start(Form::new(
                        None,
                        Entry::Theme {
                            group: String::new(),
                            sets,
                            activate: false,
                        },
                    ));
                }
                egui::ScrollArea::vertical()
                    .max_height(280.)
                    .show(ui, |ui| {
                        for theme in &library.themes {
                            ui.horizontal(|ui| {
                                if ui
                                    .selectable_label(library.is_active(&theme.name), &theme.name)
                                    .clicked()
                                {
                                    self.start(Form::new(
                                        Some(&theme.name),
                                        Entry::Theme {
                                            group: theme.group.clone(),
                                            sets: theme.sets.clone(),
                                            activate: false,
                                        },
                                    ));
                                }
                                ui.weak(theme.sets.join(" · "));
                            });
                        }
                    });
            }
        }
    }

    fn browse_tokens(&mut self, ui: &mut Ui, library: &Library) {
        ui.horizontal(|ui| {
            if ui.button("Новый токен").clicked() {
                self.start(Form::new(
                    None,
                    Entry::Token(Input::Color("#3578F6".into())),
                ));
            }
            if library.sets.is_empty() {
                ui.weak("Первый набор и тема появятся вместе с токеном.");
                return;
            }
            egui::ComboBox::from_id_salt("token-set")
                .selected_text(&self.set)
                .show_ui(ui, |ui| {
                    for set in &library.sets {
                        if ui
                            .selectable_label(set.name == self.set, &set.name)
                            .clicked()
                        {
                            self.set.clone_from(&set.name);
                            self.query.clear();
                        }
                    }
                });
        });
        let Some(set) = library.sets.iter().find(|set| set.name == self.set) else {
            return;
        };
        if set.tokens.is_empty() {
            ui.weak("В наборе пока нет токенов.");
            return;
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .desired_width(f32::INFINITY)
                .hint_text("Фильтр по имени"),
        );
        let query = self.query.trim().to_lowercase();
        let matches: Vec<_> = set
            .tokens
            .iter()
            .filter(|(name, _)| query.is_empty() || name.to_lowercase().contains(&query))
            .collect();
        if matches.is_empty() {
            ui.weak("Ничего не найдено.");
            return;
        }
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_salt(("tokens", &self.set, &self.query))
            .max_height(280.)
            .show_rows(ui, height, matches.len(), |ui, range| {
                for &(name, token) in &matches[range] {
                    ui.horizontal(|ui| {
                        if ui.selectable_label(false, name).clicked() {
                            self.start(Form::new(
                                Some(name),
                                Entry::Token(Input::from_token(token)),
                            ));
                        }
                        let summary = match token {
                            Token::Number { value } => value.to_string(),
                            Token::Color { value } | Token::Family { value } => value.clone(),
                            Token::Ref { target, factor } => factor.map_or_else(
                                || format!("→ {target}"),
                                |factor| format!("→ {target} × {factor}"),
                            ),
                            Token::Typography { .. } => String::from("Типографика"),
                        };
                        ui.add(egui::Label::new(egui::RichText::new(summary).weak()).truncate());
                    });
                }
            });
    }

    pub fn show(&mut self, ui: &mut Ui, editor: &mut Editor) -> bool {
        let state = Arc::clone(&editor.view.state);
        let doc = &state.document;
        if doc.id != self.document || !editor.actor.can_edit() || doc.tokens.is_external() {
            return true;
        }
        if self.submitted && editor.pending.is_none() {
            self.error.clone_from(&editor.error);
            self.submitted = false;
            self.focus = true;
        }
        let changed = !Arc::ptr_eq(&self.original, &doc.tokens) && self.original != doc.tokens;
        let Some(form) = self.draft.as_mut() else {
            if changed {
                *self = Self::new(doc);
            }
            self.browse(ui);
            return false;
        };
        let can_submit = editor.pending.is_none() && !changed;
        ui.add_enabled_ui(!self.submitted, |ui| {
            form.show(
                ui,
                &self.original,
                &self.set,
                std::mem::take(&mut self.focus),
            );
        });
        if changed && !self.submitted {
            ui.label("Токены уже изменились. Обнови список перед сохранением.");
            if ui.button("Обновить список").clicked() {
                *self = Self::new(doc);
                return false;
            }
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let action = ui
            .add_enabled_ui(!self.submitted, |ui| form.actions(ui, can_submit))
            .inner;
        if matches!(action, Some(Action::Back)) {
            self.draft = None;
            self.error = None;
            return false;
        }
        if matches!(action, Some(Action::Save)) {
            let operations = form
                .change(&self.set)
                .and_then(|change| change.operations(doc));
            match operations {
                Ok(ops) if ops.is_empty() => return true,
                Ok(ops) => {
                    self.submitted = true;
                    self.error = None;
                    editor.edit_at(state.revision, "Изменить токены", ops, After::Tokens);
                }
                Err(error) => self.error = Some(error),
            }
        }
        false
    }
}
