use crate::{Server, storage_error};
use etch_core::{
    document::valid_id,
    protocol::{Action, Actor, ProjectLocation, Reply, Request, Write},
    team::{DENIED, Identity, Management, Scope, Team},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const MAX_NAME_BYTES: usize = 256;

#[derive(Clone)]
pub enum AgentAccess {
    OAuth([u8; 32]),
    Personal(String),
}

#[derive(Clone)]
pub enum Session {
    Application(AgentAccess),
    Account {
        key: [u8; 32],
        member: String,
    },
    Local(Actor),
    Guest {
        id: String,
        verifier: [u8; 32],
        ceiling: Actor,
    },
}

pub fn digest(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    pub team: Team,
    #[serde(default)]
    pub accounts: crate::accounts::Accounts,
    verifiers: BTreeMap<String, [u8; 32]>,
}

fn valid_name(name: &str) -> bool {
    name.trim() == name
        && !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && !name.chars().any(char::is_control)
}

impl Registry {
    pub fn identity(&self, session: &Session) -> Result<Identity, String> {
        let (id, verifier, ceiling) = match session {
            Session::Application(key) => return self.accounts.application(key, None),
            Session::Account { member, .. } => return self.accounts.identity(member),
            Session::Local(actor) => return Ok((*actor).into()),
            Session::Guest {
                id,
                verifier,
                ceiling,
            } => (id, verifier, ceiling),
        };
        let access = self.team.members.get(id).ok_or(DENIED)?;
        let key = self.verifiers.get(id).ok_or(DENIED)?;
        if !constant_time_eq::constant_time_eq(key, verifier) {
            return Err(DENIED.into());
        }
        let role = if !ceiling.can_inspect() || !access.role.can_inspect() {
            Actor::Spectator
        } else if !ceiling.can_comment() {
            Actor::Viewer
        } else if !ceiling.can_edit() && access.role.can_comment() {
            Actor::Commenter
        } else {
            access.role
        };
        Ok(Identity {
            role,
            member: Some(access.member.clone()),
        })
    }

    pub fn visible(&self, user: &Identity, doc: &str) -> bool {
        let project = user
            .member
            .as_ref()
            .and_then(|m| self.accounts.project(&m.id));
        if project.is_some() || self.accounts.documents.contains_key(doc) {
            return project == self.accounts.documents.get(doc);
        }
        let Some(member) = &user.member else {
            return true;
        };
        self.team
            .members
            .get(&member.id)
            .is_some_and(|access| match &access.scope {
                Scope::Project(project) => self.team.documents.get(doc) == Some(project),
                Scope::Document(id) => id == doc,
            })
    }

    pub fn authorize(&self, user: &Identity, request: &Request) -> Result<(), String> {
        if let Request::Presence(Some(pointer)) = request
            && self.visible_project(user, &pointer.document).is_none()
        {
            return Err(DENIED.into());
        }
        if !user.role.can_inspect()
            && !matches!(
                request,
                Request::Identity | Request::Watch { .. } | Request::List | Request::Read { .. }
            )
        {
            return Err("forbidden: presentation only".into());
        }
        let project = user
            .member
            .as_ref()
            .and_then(|member| self.project_for(member));
        let document = match request {
            Request::Presence(None) if user.member.is_some() && project.is_none() => {
                return Err(DENIED.into());
            }
            Request::Watch { .. }
            | Request::List
            | Request::Projects
            | Request::Identity
            | Request::Presence(None) => {
                return Ok(());
            }
            Request::Manage(_) | Request::ManageAt { .. } => {
                return if user.member.is_none() && user.role == Actor::Designer {
                    Ok(())
                } else {
                    Err(DENIED.into())
                };
            }
            Request::Read { document, .. }
            | Request::Version { document, .. }
            | Request::Selections { document }
            | Request::Status { document, .. } => document,
            Request::Select(s) => &s.document,
            Request::Presence(Some(pointer)) => &pointer.document,
            Request::Write(w) | Request::Check(w) => {
                if matches!(w.action, Action::Create { .. })
                    && !self.team.documents.contains_key(&w.document)
                    && !self.accounts.documents.contains_key(&w.document)
                    && project.is_some()
                    && user.role.can_edit()
                {
                    return Ok(());
                }
                &w.document
            }
        };
        if !self.visible(user, document) {
            return Err(DENIED.into());
        }
        Ok(())
    }

    fn project_for<'a>(&'a self, member: &etch_core::team::Member) -> Option<&'a String> {
        if let Some(id) = self.accounts.project(&member.id) {
            return Some(id);
        }
        match &self.team.members.get(&member.id)?.scope {
            Scope::Project(id) => Some(id),
            Scope::Document(_) => None,
        }
    }

    pub fn projects(&self, user: &Identity) -> BTreeMap<String, String> {
        if !user.role.can_edit() {
            return BTreeMap::new();
        }
        let Some(member) = &user.member else {
            return self.team.projects.clone();
        };
        self.project_for(member)
            .and_then(|id| {
                self.team
                    .projects
                    .get_key_value(id)
                    .or_else(|| self.accounts.projects.get_key_value(id))
            })
            .map(|(id, name)| (id.clone(), name.clone()))
            .into_iter()
            .collect()
    }

    pub fn visible_project(&self, user: &Identity, document: &str) -> Option<(&String, &String)> {
        if let Some(id) = self.accounts.documents.get(document) {
            return self
                .visible(user, document)
                .then(|| self.accounts.projects.get_key_value(id))
                .flatten();
        }
        let project = self.team.documents.get(document)?;
        let allowed = user.member.as_ref().map_or_else(
            || user.role.can_edit(),
            |member| user.role.can_inspect() && self.project_for(member) == Some(project),
        );
        if allowed {
            self.team.projects.get_key_value(project)
        } else {
            None
        }
    }

    pub fn location(&self, user: &Identity, document: &str) -> ProjectLocation {
        if !self.team.documents.contains_key(document)
            && !self.accounts.documents.contains_key(document)
        {
            return ProjectLocation::Drafts;
        }
        self.visible_project(user, document)
            .map_or(ProjectLocation::Shared, |(_, name)| {
                ProjectLocation::Named(name.clone())
            })
    }

    pub fn for_create(&self, user: &Identity, request: &Write) -> Result<Option<Self>, String> {
        let Action::Create { project, .. } = &request.action else {
            return Ok(None);
        };
        let project = if let Some(member) = &user.member {
            let allowed = self.project_for(member).ok_or(DENIED)?;
            if project.as_ref().is_some_and(|id| id != allowed) {
                return Err(DENIED.into());
            }
            allowed
        } else if let Some(id) = project {
            if !self.team.projects.contains_key(id) {
                return Err("unknown destination project".into());
            }
            id
        } else {
            return Ok(None);
        };
        let mut next = self.clone();
        if self.accounts.projects.contains_key(project) {
            next.accounts
                .documents
                .insert(request.document.clone(), project.clone());
            return Ok(Some(next));
        }
        next.team
            .documents
            .insert(request.document.clone(), project.clone());
        Ok(Some(next))
    }

    pub fn check(&self, server: &Server) -> Result<(), String> {
        self.accounts.check(server)?;
        let team = &self.team;
        if team.name.is_empty() {
            if *team == Team::default() && self.verifiers.is_empty() {
                return Ok(());
            }
            return Err("uninitialized team".into());
        }
        if !valid_name(&team.name)
            || team.projects.len() > 4096
            || team.members.len() > 10000
            || team
                .projects
                .iter()
                .any(|(id, name)| !valid_id(id) || !valid_name(name))
            || team.documents.iter().any(|(id, project)| {
                !server.documents.contains_key(id) || !team.projects.contains_key(project)
            })
            || !team.members.keys().eq(self.verifiers.keys())
        {
            return Err("invalid team, project or membership".into());
        }
        for (id, access) in &team.members {
            if !valid_id(id) || id != &access.member.id || !valid_name(&access.member.name) {
                return Err("invalid member".into());
            }
            match &access.scope {
                Scope::Project(id) if team.projects.contains_key(id) => {}
                Scope::Document(id)
                    if team.documents.contains_key(id) && !access.role.can_edit() => {}
                _ => return Err("unknown project or invalid document grant".into()),
            }
        }
        Ok(())
    }

    fn change(&mut self, operation: Management) -> Result<(), String> {
        if self.team.name.is_empty() && !matches!(operation, Management::Init { .. }) {
            return Err("initialize the team first".into());
        }
        match operation {
            Management::Init { name } => {
                if !self.team.name.is_empty() || !valid_name(&name) {
                    return Err("invalid or existing team".into());
                }
                self.team.name = name;
            }
            Management::Project { id, name } => {
                if self.team.projects.insert(id, name).is_some() {
                    return Err("project already exists".into());
                }
            }
            Management::Move { document, project } => {
                if self.accounts.documents.contains_key(&document) {
                    return Err(DENIED.into());
                }
                if self.team.documents.get(&document) != Some(&project) {
                    self.team.members.retain(
                        |_, access| !matches!(&access.scope,Scope::Document(id) if id==&document),
                    );
                    self.verifiers
                        .retain(|id, _| self.team.members.contains_key(id));
                    self.team.documents.insert(document, project);
                }
            }
            Management::Invite { access, verifier } => {
                let id = access.member.id.clone();
                if self.verifiers.insert(id.clone(), verifier).is_some() {
                    return Err("member already exists".into());
                }
                self.team.members.insert(id, access);
            }
            Management::Role { id, role } => {
                self.team.members.get_mut(&id).ok_or("missing member")?.role = role;
            }
            Management::Revoke { id } => {
                self.team.members.remove(&id).ok_or("missing member")?;
                self.verifiers.remove(&id);
            }
            Management::List => (),
        }
        Ok(())
    }
}

impl Server {
    pub fn manage(
        &mut self,
        before: Option<&Team>,
        operation: Management,
    ) -> Result<Reply, String> {
        if before.is_some_and(|team| team != &self.registry.team) {
            return Err(etch_core::team::CONFLICT.into());
        }
        if !matches!(operation, Management::List) {
            let mut registry = self.registry.clone();
            registry.change(operation)?;
            registry.check(self)?;
            self.store.set_registry(&registry).map_err(storage_error)?;
            self.registry = registry;
            self.cursor = self.cursor.wrapping_add(1);
            self.update_access();
        }
        Ok(Reply::Team(self.registry.team.clone()))
    }
}
