use crate::{
    Server, Store, now_ms, storage_error,
    team::{AgentAccess, Session, digest},
};
use etch_core::{
    document::new_id,
    protocol::{Action, Actor, Request},
    team::{DENIED, Identity, Member},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const LIFETIME: u64 = 30 * 24 * 60 * 60;
const DAY: i64 = 86_400_000;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Admin,
    Editor,
    Viewer,
}

#[derive(Clone, Serialize, Deserialize)]
struct User {
    hash: String,
    home: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Grant {
    login: String,
    project: Option<String>,
    role: Role,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Accounts {
    #[serde(default)]
    pub connections: Vec<Connection>,
    users: BTreeMap<String, User>,
    grants: BTreeMap<String, Grant>,
    pub projects: BTreeMap<String, String>,
    pub documents: BTreeMap<String, String>,
}

#[derive(Serialize)]
pub struct Space<'a> {
    id: &'a str,
    name: &'a str,
    role: Role,
    personal: bool,
}
#[derive(Serialize)]
pub struct Profile<'a> {
    login: &'a str,
    active: &'a str,
    spaces: Vec<Space<'a>>,
    members: BTreeMap<&'a str, Role>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Connection {
    pub login: String,
    pub client: String,
    pub issuer: String,
    pub access: [u8; 32],
    pub refresh: [u8; 32],
    pub issued: u64,
}

impl Accounts {
    pub fn home(&self, member: &str) -> Result<&str, String> {
        let grant = self.grants.get(member).ok_or(DENIED)?;
        self.users
            .get(&grant.login)
            .map(|user| user.home.as_str())
            .ok_or_else(|| DENIED.into())
    }

    fn application_login(&self, access: &AgentAccess) -> Result<&str, String> {
        match access {
            AgentAccess::OAuth(key) => self.oauth_login(key),
            AgentAccess::Personal(home) => self
                .grants
                .get(home)
                .map(|g| g.login.as_str())
                .ok_or_else(|| DENIED.into()),
        }
    }

    pub fn oauth_login(&self, key: &[u8; 32]) -> Result<&str, String> {
        self.connections
            .iter()
            .find(|c| {
                constant_time_eq::constant_time_eq(&c.access, key)
                    && now_ms() < c.issued.saturating_add(3_600_000)
            })
            .map(|c| c.login.as_str())
            .ok_or_else(|| DENIED.into())
    }

    pub fn application(
        &self,
        key: &AgentAccess,
        request: Option<&Request>,
    ) -> Result<Identity, String> {
        let login = self.application_login(key)?;
        let home = &self.users.get(login).ok_or(DENIED)?.home;
        let project = match request {
            Some(Request::Write(w) | Request::Check(w)) => match &w.action {
                Action::Create { project, .. } => project.as_ref(),
                _ => self.documents.get(&w.document),
            },
            Some(
                Request::Read { document, .. }
                | Request::Status { document, .. }
                | Request::Selections { document }
                | Request::Version { document, .. },
            ) => self.documents.get(document),
            Some(Request::Select(s)) => self.documents.get(&s.document),
            Some(Request::Presence(Some(p))) => self.documents.get(&p.document),
            _ => None,
        };
        let id = if let Some(project) = project.filter(|id| self.projects.contains_key(*id)) {
            self.grants
                .iter()
                .find(|(_, g)| g.login == login && g.project.as_ref() == Some(project))
                .map(|(id, _)| id)
                .ok_or(DENIED)?
        } else {
            home
        };
        let mut actor = self.identity(id)?;
        if actor.role.can_edit() {
            actor.role = Actor::Agent;
        }
        Ok(actor)
    }

    pub fn memberships(&self, key: &AgentAccess) -> Result<Vec<Identity>, String> {
        let login = self.application_login(key)?;
        self.grants
            .iter()
            .filter(|(_, g)| g.login == login)
            .map(|(id, _)| self.identity(id))
            .collect()
    }

    pub const fn first(&self) -> bool {
        self.users.is_empty()
    }

    pub fn login(&self, id: &str) -> Result<String, String> {
        Ok(self.grants.get(id).ok_or(DENIED)?.login.clone())
    }

    pub fn password(&self, login: &str) -> Option<String> {
        self.users.get(login).map(|u| u.hash.clone())
    }

    pub fn project(&self, id: &str) -> Option<&String> {
        self.grants.get(id)?.project.as_ref()
    }

    pub fn identity(&self, id: &str) -> Result<Identity, String> {
        let grant = self.grants.get(id).ok_or(DENIED)?;
        if grant.project.is_none() {
            return Ok(Actor::Designer.into());
        }
        let role = if grant.role == Role::Viewer {
            Actor::Viewer
        } else {
            Actor::Designer
        };
        Ok(Identity {
            role,
            member: Some(Member {
                id: id.into(),
                name: grant.login.clone(),
            }),
        })
    }

    pub fn check(&self, server: &Server) -> Result<(), String> {
        if self
            .documents
            .iter()
            .any(|(doc, id)| !self.projects.contains_key(id) || !server.documents.contains_key(doc))
            || self.grants.iter().any(|(id, g)| {
                !self.users.contains_key(&g.login)
                    || g.project
                        .as_ref()
                        .is_some_and(|p| !self.projects.contains_key(p))
                    || server.registry.team.members.contains_key(id)
            })
            || self
                .users
                .iter()
                .any(|(name, u)| self.grants.get(&u.home).is_none_or(|g| g.login != *name))
            || self.grants.values().filter(|g| g.project.is_none()).count()
                != usize::from(!self.first())
        {
            return Err("invalid account directory".into());
        }
        Ok(())
    }

    pub fn profile<'a>(&'a self, id: &'a str) -> Result<Profile<'a>, String> {
        let grant = self.grants.get(id).ok_or(DENIED)?;
        let home = &self.users.get(&grant.login).ok_or(DENIED)?.home;
        let mut spaces = Vec::new();
        let mut members = BTreeMap::new();
        for (key, g) in &self.grants {
            if g.login == grant.login {
                let name = g
                    .project
                    .as_ref()
                    .and_then(|p| self.projects.get(p))
                    .map_or("Личное пространство", String::as_str);
                spaces.push(Space {
                    id: key,
                    name,
                    role: g.role,
                    personal: home == key,
                });
            }
            if home != id && g.project == grant.project {
                members.insert(g.login.as_str(), g.role);
            }
        }
        spaces.sort_by_key(|s| !s.personal);
        Ok(Profile {
            login: &grant.login,
            active: id,
            spaces,
            members,
        })
    }

    fn add(&mut self, login: &str, project: Option<String>, role: Role) -> String {
        let id = new_id();
        self.grants.insert(
            id.clone(),
            Grant {
                login: login.into(),
                project,
                role,
            },
        );
        id
    }

    fn create(&mut self, login: &str, name: &str) -> String {
        let project = new_id();
        self.projects.insert(project.clone(), name.into());
        self.add(login, Some(project), Role::Owner)
    }

    pub fn register(&mut self, login: &str, hash: String, setup: bool) -> Result<(), String> {
        if setup != self.first() || self.users.contains_key(login) {
            return Err("Логин занят или настройка уже завершена".into());
        }
        let home = if setup {
            self.add(login, None, Role::Owner)
        } else {
            self.create(login, "Личное пространство")
        };
        self.users.insert(login.into(), User { hash, home });
        Ok(())
    }

    pub fn team(&mut self, id: &str, name: &str) -> Result<String, String> {
        let login = self.grants.get(id).ok_or(DENIED)?.login.clone();
        let name = name.trim();
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err("Проверь название команды".into());
        }
        Ok(self.create(&login, name))
    }

    pub fn set_member(&mut self, id: &str, login: &str, role: Option<Role>) -> Result<(), String> {
        let current = self.grants.get(id).ok_or(DENIED)?;
        let project = current.project.clone().ok_or(DENIED)?;
        if !matches!(current.role, Role::Owner | Role::Admin)
            || self
                .users
                .get(&current.login)
                .is_none_or(|user| user.home == id)
            || role == Some(Role::Owner)
            || (role == Some(Role::Admin) && current.role != Role::Owner)
        {
            return Err(DENIED.into());
        }
        if !self.users.contains_key(login) {
            return Err("Пользователь не найден".into());
        }
        if let Some((key, existing)) = self
            .grants
            .iter()
            .find(|(_, g)| g.login == login && g.project.as_ref() == Some(&project))
        {
            if existing.role == Role::Owner
                || (existing.role == Role::Admin && current.role != Role::Owner)
            {
                return Err(DENIED.into());
            }
            let key = key.clone();
            if let Some(next) = role {
                self.grants.get_mut(&key).ok_or(DENIED)?.role = next;
            } else {
                self.grants.remove(&key);
            }
        } else if let Some(next) = role {
            self.add(login, Some(project), next);
        }
        Ok(())
    }
}

impl Server {
    pub fn change_accounts<T>(
        &mut self,
        change: impl FnOnce(&mut Accounts) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut registry = self.registry.clone();
        let result = change(&mut registry.accounts)?;
        registry.check(self)?;
        self.store.set_registry(&registry).map_err(storage_error)?;
        self.registry = registry;
        self.cursor = self.cursor.wrapping_add(1);
        self.update_access();
        Ok(result)
    }

    pub fn issue(&mut self, login: &str, hash: &str) -> Result<String, String> {
        let user = self
            .registry
            .accounts
            .users
            .get(login)
            .filter(|user| user.hash == hash)
            .ok_or(DENIED)?;
        let id = user.home.clone();
        let value = format!("{}{}", new_id(), new_id());
        let key = digest(&value);
        let now = timestamp()?;
        let purge = "DELETE FROM etch_sessions WHERE expires <= $1";
        match &mut self.store {
            Store::Postgres(c) => {
                c.execute(purge, &[&now]).map_err(storage_error)?;
            }
            Store::Local(c) => {
                c.execute(purge, [now]).map_err(storage_error)?;
            }
        }
        self.save_session(&key, &id, expiry(now)?)?;
        Ok(value)
    }

    pub fn resume(&mut self, key: [u8; 32]) -> Result<Session, String> {
        let sql = "SELECT member,expires FROM etch_sessions WHERE digest=$1";
        let row: Option<(String, i64)> = match &mut self.store {
            Store::Postgres(c) => c
                .query_opt(sql, &[&&key[..]])
                .map_err(storage_error)?
                .map(|r| (r.get(0), r.get(1))),
            Store::Local(c) => {
                use rusqlite::OptionalExtension;
                c.query_row(sql, [&key[..]], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()
                    .map_err(storage_error)?
            }
        };
        let now = timestamp()?;
        let (member, expires) = row.filter(|(_, t)| *t > now).ok_or(DENIED)?;
        self.registry.accounts.identity(&member)?;
        if expires < expiry(now)? - DAY {
            self.save_session(&key, &member, expiry(now)?)?;
        }
        Ok(Session::Account { key, member })
    }

    pub fn verify_session(&mut self, session: &Session) -> Result<(), String> {
        if let Session::Account { key, member } = session
            && !matches!(self.resume(*key)?,Session::Account{member:current,..} if current==*member)
        {
            return Err(DENIED.into());
        }
        Ok(())
    }

    pub fn switch(&mut self, key: &[u8; 32], from: &str, to: &str) -> Result<(), String> {
        let grants = &self.registry.accounts.grants;
        if grants.get(from).ok_or(DENIED)?.login != grants.get(to).ok_or(DENIED)?.login {
            return Err(DENIED.into());
        }
        self.save_session(key, to, expiry(timestamp()?)?)
    }

    pub fn logout(&mut self, key: &[u8; 32]) -> Result<(), String> {
        let sql = "DELETE FROM etch_sessions WHERE digest=$1";
        match &mut self.store {
            Store::Postgres(c) => {
                c.execute(sql, &[&&key[..]]).map_err(storage_error)?;
            }
            Store::Local(c) => {
                c.execute(sql, [&key[..]]).map_err(storage_error)?;
            }
        }
        Ok(())
    }

    fn save_session(&mut self, key: &[u8], member: &str, expires: i64) -> Result<(), String> {
        let sql = "INSERT INTO etch_sessions(digest,member,expires) VALUES ($1,$2,$3)
        ON CONFLICT(digest) DO UPDATE SET member=excluded.member,expires=excluded.expires";
        match &mut self.store {
            Store::Postgres(c) => {
                c.execute(sql, &[&key, &member, &expires])
                    .map_err(storage_error)?;
            }
            Store::Local(c) => {
                c.execute(sql, rusqlite::params![key, member, expires])
                    .map_err(storage_error)?;
            }
        }
        Ok(())
    }
}

fn timestamp() -> Result<i64, String> {
    i64::try_from(now_ms()).map_err(|e| e.to_string())
}

fn expiry(now: i64) -> Result<i64, String> {
    Ok(now + i64::try_from(LIFETIME).map_err(|e| e.to_string())? * 1000)
}
