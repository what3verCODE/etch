//! Deployment-level membership. Document snapshots never contain access credentials.
use crate::protocol::Actor;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A guarded management request reached a directory different from the one shown to the owner.
pub const CONFLICT: &str = "team conflict: settings changed after confirmation";

/// The guest or document grant is no longer available.
pub const DENIED: &str = "forbidden: access revoked or document not shared";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Identity {
    pub role: Actor,
    pub member: Option<Member>,
}

impl From<Actor> for Identity {
    fn from(role: Actor) -> Self {
        Self { role, member: None }
    }
}

impl Identity {
    #[must_use]
    pub fn name(&self) -> &str {
        self.member
            .as_ref()
            .map_or_else(|| self.role.name(), |m| &m.name)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Scope {
    Project(String),
    Document(String),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Access {
    pub member: Member,
    pub role: Actor,
    pub scope: Scope,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Team {
    pub name: String,
    pub projects: BTreeMap<String, String>,
    pub documents: BTreeMap<String, String>,
    pub members: BTreeMap<String, Access>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Management {
    List,
    Init { name: String },
    Project { id: String, name: String },
    Move { document: String, project: String },
    Invite { access: Access, verifier: [u8; 32] },
    Role { id: String, role: Actor },
    Revoke { id: String },
}
