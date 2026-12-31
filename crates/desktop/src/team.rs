//! Local owner controls in the document catalog.
mod form;
mod task;

use crate::{Command, Editor, Worker};
use eframe::egui::{self, Ui};
use etch_core::{
    protocol::{Actor, ProjectLocation, Summary},
    team::{Member, Scope, Team},
};
use form::Form;
pub use form::role_name;
use std::{collections::HashMap, sync::Arc};
pub use task::{Change, Invite, Task, Update};

#[derive(Default)]
pub struct Projects {
    choices: std::collections::BTreeMap<String, String>,
    pub selected: Option<String>,
}

impl Projects {
    pub fn refresh(&mut self, choices: std::collections::BTreeMap<String, String>) {
        self.selected.take_if(|id| !choices.contains_key(id));
        self.choices = choices;
    }

    pub const fn available(&self) -> &std::collections::BTreeMap<String, String> {
        &self.choices
    }

    pub const fn new(choices: std::collections::BTreeMap<String, String>) -> Self {
        Self {
            choices,
            selected: None,
        }
    }
}

pub const fn owner(role: Actor, member: Option<&Member>) -> bool {
    matches!(role, Actor::Designer) && member.is_none()
}

impl Editor {
    pub(crate) fn project_choice(&mut self, ui: &mut Ui) {
        let Projects { choices, selected } = &mut self.projects;
        if !self.actor.can_edit() || choices.is_empty() {
            return;
        }
        let name = |id: &str, title: &str| format!("{title} · {id}");
        if self.member.is_some() {
            if let Some((id, title)) = choices.first_key_value() {
                let label = egui::RichText::new(format!("Проект · {title}")).color(self.colors.dim);
                ui.add(egui::Label::new(label).truncate())
                    .on_hover_text(name(id, title));
            }
            return;
        }
        let current = selected
            .as_ref()
            .and_then(|id| choices.get(id).map(|title| name(id, title)))
            .unwrap_or_else(|| "Черновики".into());
        ui.horizontal(|ui| {
            ui.label("Создать в");
            egui::containers::menu::MenuButton::from_button(egui::Button::new(&current).truncate())
                .ui(ui, |ui| {
                    ui.set_max_width(360.);
                    egui::ScrollArea::vertical()
                        .max_height(240.)
                        .show(ui, |ui| {
                            if ui
                                .selectable_label(selected.is_none(), "Черновики")
                                .clicked()
                            {
                                *selected = None;
                                ui.close();
                            }
                            for (id, title) in &*choices {
                                if ui
                                    .add(
                                        egui::Button::selectable(
                                            selected.as_ref() == Some(id),
                                            name(id, title),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(name(id, title))
                                    .clicked()
                                {
                                    *selected = Some(id.clone());
                                    ui.close();
                                }
                            }
                        });
                })
                .0
                .on_hover_text(current);
        });
        if selected.is_some() {
            ui.small("Новый документ будет доступен участникам проекта.");
        }
    }

    pub(super) fn team_pending(&self) -> bool {
        self.team.as_ref().is_some_and(Panel::busy)
    }

    pub(super) fn team_result(&mut self, response: Result<Update, String>, ctx: &egui::Context) {
        if response.is_err() {
            self.closing = false;
        }
        if let (Some(panel), Some(documents)) = (&mut self.team, &mut self.documents) {
            if let Ok(update) = &response {
                self.projects.refresh(update.team.projects.clone());
            }
            panel.receive(response, documents);
            self.catalog_changed();
        }
        if self.closing && self.pending.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

#[derive(Default, Debug, PartialEq, Eq, Clone, Copy, Hash)]
enum Section {
    #[default]
    Projects,
    Documents,
    Members,
}

#[derive(Default)]
pub struct Panel {
    directory: Option<Arc<Team>>,
    section: Section,
    form: Option<Form>,
    busy: bool,
    focus: bool,
    error: Option<String>,
    message: String,
}

impl Panel {
    pub fn open(worker: &Worker) -> Self {
        let mut panel = Self::default();
        panel.send(worker, Task::Load);
        panel
    }

    pub const fn busy(&self) -> bool {
        self.busy
    }

    fn send(&mut self, worker: &Worker, task: Task) {
        self.message.clear();
        self.error = worker.send(Command::Team(task)).err();
        self.busy = self.error.is_none();
    }

    pub fn receive(&mut self, response: Result<Update, String>, documents: &mut Vec<Summary>) {
        self.busy = false;
        match response {
            Ok(Update {
                team,
                message,
                catalog,
            }) => {
                if let Some(refreshed) = catalog {
                    *documents = refreshed;
                }
                for document in documents {
                    document.project = team.documents.get(&document.id).cloned();
                    document.project_name = document
                        .project
                        .as_ref()
                        .and_then(|id| team.projects.get(id))
                        .cloned();
                    document.location = document
                        .project_name
                        .clone()
                        .map_or(ProjectLocation::Drafts, ProjectLocation::Named);
                }
                self.form = team.name.is_empty().then(|| Form::Init(String::new()));
                self.focus = self.form.is_some();
                self.directory = Some(Arc::new(team));
                self.message = message;
                self.error = None;
            }
            Err(error) => {
                self.error = Some(match error.as_str() {
                    "start a persistent team host before inviting guests" =>
                        "Для приглашений нужен постоянный host. Закрой Etch и запусти etch host --port 4118 с тем же профилем.".into(),
                    "invitation destination already exists" =>
                        "Файл уже существует. Укажи новое имя для приглашения.".into(),
                    _ => error,
                });
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui, worker: &Worker, documents: &[Summary]) -> bool {
        ui.set_width(530.);
        let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
        if self.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Обновляю данные команды…");
            });
            return false;
        }
        let editing = self.form.is_some() && !matches!(self.form, Some(Form::Init(_)));
        if !editing {
            let mut back = escape;
            ui.horizontal(|ui| {
                back |= ui.button("К документам").clicked();
                if ui.button("Обновить список").clicked() {
                    self.send(worker, Task::Load);
                }
            });
            if back || self.busy {
                return back;
            }
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        let Some(team) = self.directory.as_ref().map(Arc::clone) else {
            return false;
        };
        if let Some(form) = &mut self.form {
            if editing && (escape || ui.button("Отмена").clicked()) {
                self.form = None;
                self.error = None;
            } else if let Some(change) =
                form.show(ui, &team, documents, std::mem::take(&mut self.focus))
            {
                self.send(
                    worker,
                    Task::Change {
                        before: team,
                        change,
                    },
                );
            }
        } else {
            self.form = self.browse(ui, &team, documents);
            if self.form.is_some() {
                self.focus = true;
                self.message.clear();
                self.error = None;
            }
        }
        false
    }

    fn browse(&mut self, ui: &mut Ui, team: &Team, documents: &[Summary]) -> Option<Form> {
        ui.heading(&team.name);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.section, Section::Projects, "Проекты");
            ui.selectable_value(&mut self.section, Section::Documents, "Назначения");
            ui.selectable_value(&mut self.section, Section::Members, "Участники");
        });
        ui.separator();
        let mut next = None;
        match self.section {
            Section::Projects => projects(ui, team, &mut next),
            Section::Documents => assignments(ui, team, documents, &mut next),
            Section::Members => members(ui, team, documents, &mut next),
        }
        next
    }
}

fn rows<T>(
    ui: &mut Ui,
    section: Section,
    items: impl ExactSizeIterator<Item = T>,
    mut show: impl FnMut(&mut Ui, T),
) {
    let height = ui.spacing().interact_size.y;
    egui::ScrollArea::vertical()
        .id_salt(section)
        .max_height(330.)
        .show_rows(ui, height, items.len(), |ui, range| {
            for item in items.skip(range.start).take(range.len()) {
                ui.horizontal(|ui| show(ui, item));
            }
        });
}

fn projects(ui: &mut Ui, team: &Team, next: &mut Option<Form>) {
    if ui.button("Новый проект").clicked() {
        *next = Some(Form::Project {
            name: String::new(),
            id: String::new(),
        });
    }
    if team.projects.is_empty() {
        ui.weak("Создай проект и выбери документы во вкладке «Назначения».");
    }
    rows(
        ui,
        Section::Projects,
        team.projects.iter(),
        |ui, (id, name)| {
            if ui.button("Пригласить в проект").clicked() {
                *next = Some(Form::invite(Scope::Project(id.clone())));
            }
            ui.add(egui::Label::new(format!("{name} · {id}")).truncate());
        },
    );
}

/// Keep the same identifying prefix visible in the picker and in access controls.
pub fn document_titles(documents: &[Summary]) -> impl Fn(&Summary) -> String + '_ {
    let mut titles = HashMap::with_capacity(documents.len());
    let mut prefixes = HashMap::with_capacity(documents.len());
    for doc in documents {
        titles
            .entry((doc.name.as_str(), doc.project_name.as_deref()))
            .and_modify(|unique| *unique = false)
            .or_insert(true);
        prefixes
            .entry(id_prefix(&doc.id))
            .and_modify(|unique| *unique = false)
            .or_insert(true);
    }
    move |doc| {
        if titles.get(&(doc.name.as_str(), doc.project_name.as_deref())) != Some(&false) {
            return doc.name.clone();
        }
        let prefix = id_prefix(&doc.id);
        let tag = if prefixes.get(prefix) == Some(&true) {
            prefix
        } else {
            &doc.id
        };
        format!("[{tag}] {}", doc.name)
    }
}

fn id_prefix(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn assignments(ui: &mut Ui, team: &Team, documents: &[Summary], next: &mut Option<Form>) {
    if team.projects.is_empty() {
        ui.weak("Сначала создай проект.");
    }
    let title = document_titles(documents);
    rows(ui, Section::Documents, documents.iter(), |ui, document| {
        let assigned = team.documents.get(&document.id);
        let can_move = team.projects.len() > usize::from(assigned.is_some());
        let target = assigned
            .and_then(|id| team.projects.get(id))
            .map_or("Без проекта", String::as_str);
        if ui
            .add_enabled(can_move, egui::Button::new("Переместить…"))
            .clicked()
        {
            *next = Some(Form::Move {
                document: document.id.clone(),
                project: String::new(),
            });
        }
        if assigned.is_some() && ui.button("Дать доступ…").clicked() {
            *next = Some(Form::invite(Scope::Document(document.id.clone())));
        }
        ui.add(egui::Label::new(format!("{}  ·  {target}", title(document))).truncate())
            .on_hover_text(format!("{} / {} · {}", target, document.name, document.id));
    });
}

fn members(ui: &mut Ui, team: &Team, documents: &[Summary], next: &mut Option<Form>) {
    if team.members.is_empty() {
        ui.weak("Пригласи участника в проект или к отдельному документу.");
    }
    rows(ui, Section::Members, team.members.values(), |ui, access| {
        if ui.button("Изменить роль…").clicked() {
            *next = Some(Form::Role {
                access: access.clone(),
                role: access.role,
            });
        }
        if ui.button("Отозвать…").clicked() {
            *next = Some(Form::Revoke(access.clone()));
        }
        let label = format!(
            "{} · {} · {}",
            access.member.name,
            role_name(access.role),
            scope_name(&access.scope, team, documents)
        );
        ui.add(egui::Label::new(label).truncate())
            .on_hover_text(&access.member.id);
    });
}

fn scope_name(scope: &Scope, team: &Team, documents: &[Summary]) -> String {
    match scope {
        Scope::Project(id) => format!("Проект «{}» · {id}", team.projects.get(id).unwrap_or(id)),
        Scope::Document(id) => {
            let name = documents
                .iter()
                .find(|doc| &doc.id == id)
                .map_or(id.as_str(), |doc| doc.name.as_str());
            format!("Документ «{name}» · {id}")
        }
    }
}
