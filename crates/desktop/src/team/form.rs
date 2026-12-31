use super::{Change, scope_name};
use crate::files::browser::{Field, Target};
use eframe::egui::{self, Ui};
use etch_core::{
    document::{new_id, valid_id},
    protocol::{Actor, Summary},
    team::{Access, Management, Scope, Team},
};

pub(super) enum Form {
    Init(String),
    Project {
        name: String,
        id: String,
    },
    Move {
        document: String,
        project: String,
    },
    Role {
        access: Access,
        role: Actor,
    },
    Revoke(Access),
    Invite {
        scope: Scope,
        role: Actor,
        name: String,
        path: Field,
    },
}

impl Form {
    pub(super) const fn invite(scope: Scope) -> Self {
        Self::Invite {
            scope,
            role: Actor::Viewer,
            name: String::new(),
            path: Field::empty(),
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        team: &Team,
        documents: &[Summary],
        focus: bool,
    ) -> Option<Change> {
        ui.separator();
        let operation = match self {
            Self::Init(name) => {
                ui.heading("Создать команду");
                ui.weak("В одной установке Etch может быть одна команда.");
                field(ui, "Название команды", name, focus);
                submit(ui, "Создать команду", valid_name(name)).then(|| Management::Init {
                    name: name.trim().into(),
                })
            }
            Self::Project { name, id } => {
                ui.heading("Новый проект");
                field(ui, "Название проекта", name, focus);
                field(ui, "Идентификатор проекта", id, false);
                let key = id.trim();
                let available =
                    key.is_empty() || (valid_id(key) && !team.projects.contains_key(key));
                if available {
                    ui.weak("Оставь идентификатор пустым, чтобы создать его автоматически.");
                } else if team.projects.contains_key(key) {
                    ui.colored_label(ui.visuals().error_fg_color, "Этот идентификатор уже занят.");
                } else {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        "Допустимы латинские буквы, цифры, дефис и подчёркивание. До 128 знаков.",
                    );
                }
                submit(ui, "Создать проект", valid_name(name) && available).then(|| {
                    Management::Project {
                        id: if key.is_empty() { new_id() } else { key.into() },
                        name: name.trim().into(),
                    }
                })
            }
            Self::Move { document, project } => {
                move_document(ui, team, documents, document, project)
            }
            Self::Role { access, role } => {
                participant(ui, access, team, documents);
                ui.label("Выбери новую роль");
                roles(ui, &access.scope, role);
                ui.weak("Новые права начнут действовать и в открытых сеансах.");
                submit(ui, "Подтвердить смену роли", *role != access.role).then(|| {
                    Management::Role {
                        id: access.member.id.clone(),
                        role: *role,
                    }
                })
            }
            Self::Revoke(access) => {
                participant(ui, access, team, documents);
                ui.label("Все копии приглашения перестанут действовать. Участник потеряет доступ и в открытых сеансах.");
                submit(ui, "Подтвердить отзыв доступа", true).then(|| Management::Revoke {
                    id: access.member.id.clone(),
                })
            }
            Self::Invite {
                scope,
                role,
                name,
                path,
            } => {
                ui.heading("Сохранить приглашение");
                ui.label(scope_name(scope, team, documents));
                field(ui, "Имя участника", name, focus);
                roles(ui, scope, role);
                ui.label("Путь к новому файлу");
                path.show(ui, "Путь к новому файлу", Target::Save("etchinvite"));
                ui.weak("Укажи новый файл .etchinvite. Любая копия даёт доступ до отзыва. Передай файл участнику по защищённому каналу.");
                ui.weak("Для приглашений запусти etch host --port 4118 с тем же профилем.");
                return submit(
                    ui,
                    "Сохранить приглашение",
                    valid_name(name)
                        && !path.busy()
                        && !path.input().is_empty()
                        && !path.input().ends_with(['/', '\\']),
                )
                .then(|| Change::Invite {
                    scope: scope.clone(),
                    role: *role,
                    name: name.trim().into(),
                    path: path.input().into(),
                });
            }
        };
        operation.map(Change::Manage)
    }
}

fn valid_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

fn field(ui: &mut Ui, label: &str, value: &mut String, focus: bool) {
    ui.label(label);
    let response = ui.add(
        egui::TextEdit::singleline(value)
            .id_salt(label)
            .desired_width(f32::INFINITY),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::TextInput, response.enabled(), label)
    });
    if focus {
        response.request_focus();
    }
}

fn submit(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    ui.add_space(6.);
    ui.add_enabled(enabled, egui::Button::new(label)).clicked()
}

fn participant(ui: &mut Ui, access: &Access, team: &Team, documents: &[Summary]) {
    ui.heading(format!(
        "{} · {}",
        access.member.name,
        role_name(access.role)
    ));
    ui.weak(&access.member.id);
    ui.label(scope_name(&access.scope, team, documents));
}

fn roles(ui: &mut Ui, scope: &Scope, role: &mut Actor) {
    ui.horizontal_wrapped(|ui| {
        for option in [
            Actor::Spectator,
            Actor::Viewer,
            Actor::Commenter,
            Actor::Designer,
            Actor::Agent,
        ] {
            if !option.can_edit() || matches!(scope, Scope::Project(_)) {
                ui.selectable_value(role, option, role_name(option));
            }
        }
    });
    ui.weak(match role {
        Actor::Spectator => "Только показ. Клиент получает модель целиком.",
        Actor::Viewer => "Просмотр, осмотр и экспорт.",
        Actor::Commenter => "Просмотр, экспорт, комментарии и ответы.",
        Actor::Designer | Actor::Agent => {
            "Редактирование всего проекта, история, комментарии, осмотр и экспорт."
        }
    });
}

pub const fn role_name(role: Actor) -> &'static str {
    match role {
        Actor::Designer => "Дизайнер",
        Actor::Agent => "Агент",
        Actor::Commenter => "Комментатор",
        Actor::Viewer => "Просмотр",
        Actor::Spectator => "Показ",
    }
}

fn move_document(
    ui: &mut Ui,
    team: &Team,
    documents: &[Summary],
    document: &str,
    project: &mut String,
) -> Option<Management> {
    ui.heading("Переместить документ");
    ui.label(scope_name(
        &Scope::Document(document.into()),
        team,
        documents,
    ));
    let current = team.documents.get(document);
    if let Some(id) = current {
        ui.weak(format!(
            "Сейчас в проекте «{}» · {id}",
            team.projects.get(id).unwrap_or(id)
        ));
    }
    ui.label("Новый проект");
    egui::ScrollArea::vertical()
        .max_height(150.)
        .show(ui, |ui| {
            for (id, name) in &team.projects {
                if Some(id) != current {
                    ui.selectable_value(project, id.clone(), format!("{name} · {id}"));
                }
            }
        });
    let count = team
        .members
        .values()
        .filter(|access| matches!(&access.scope, Scope::Document(id) if id == document))
        .count();
    ui.label(format!("Перенос отзовёт все прямые приглашения к документу ({count}). Участники нового проекта получат доступ к нему."));
    submit(ui, "Подтвердить перенос", !project.is_empty()).then(|| Management::Move {
        document: document.into(),
        project: project.clone(),
    })
}
