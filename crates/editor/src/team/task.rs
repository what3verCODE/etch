use etch_core::{
    protocol::{Actor, Reply, Request, Summary},
    team::{CONFLICT, Identity, Management, Scope, Team},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// The executable owns the local profile and saves invitations without exposing their secrets.
pub type Invite = dyn Fn(Arc<Team>, Scope, Actor, String, &Path) -> Result<Team, String> + Send;

pub enum Task {
    Load,
    Change { before: Arc<Team>, change: Change },
}

pub enum Change {
    Manage(Management),
    Invite {
        scope: Scope,
        role: Actor,
        name: String,
        path: PathBuf,
    },
}

pub struct Update {
    pub team: Team,
    pub catalog: Option<Vec<Summary>>,
    pub message: String,
}

fn directory(reply: Reply) -> Result<Team, String> {
    match reply {
        Reply::Team(team) => Ok(team),
        _ => Err("Не удалось получить состав команды".into()),
    }
}

fn reload(
    request: &mut impl FnMut(Request) -> Result<Reply, String>,
    message: &str,
) -> Result<Update, String> {
    let Reply::Catalog(catalog) = request(Request::List)? else {
        return Err("Не удалось получить список документов".into());
    };
    Ok(Update {
        team: directory(request(Request::Manage(Management::List))?)?,
        catalog: Some(catalog),
        message: message.into(),
    })
}

impl Task {
    pub fn execute(
        self,
        identity: &Identity,
        mut request: impl FnMut(Request) -> Result<Reply, String>,
        invite: &Invite,
    ) -> Result<Update, String> {
        if !super::owner(identity.role, identity.member.as_ref()) {
            return Err("Управлять командой может только локальный владелец".into());
        }
        let Self::Change { before, change } = self else {
            return reload(&mut request, "");
        };
        let result = match change {
            Change::Manage(operation) => request(Request::ManageAt { before, operation })
                .and_then(directory)
                .map(|team| Update {
                    team,
                    catalog: None,
                    message: "Изменения сохранены".into(),
                }),
            Change::Invite {
                scope,
                role,
                name,
                path,
            } => invite(before, scope, role, name, &path).map(|team| Update {
                team,
                catalog: None,
                message: format!("Приглашение сохранено в файле {}", path.display()),
            }),
        };
        match result {
            Err(error) if error == CONFLICT => reload(
                &mut request,
                "Состав команды или проекты изменились. Проверь данные и повтори действие.",
            ),
            outcome => outcome,
        }
    }
}
