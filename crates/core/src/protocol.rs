//! Versioned messages shared by the desktop and headless clients.
use crate::{
    document::Document,
    edit::{Operation, Step},
    team::{Identity, Management, Member, Team},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const VERSION: u16 = 17;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Actor {
    Designer,
    Agent,
    Commenter,
    Viewer,
    Spectator,
}

impl Actor {
    #[must_use]
    pub const fn can_edit(self) -> bool {
        matches!(self, Self::Designer | Self::Agent)
    }

    #[must_use]
    pub const fn can_comment(self) -> bool {
        !matches!(self, Self::Viewer | Self::Spectator)
    }

    #[must_use]
    pub const fn can_inspect(self) -> bool {
        !matches!(self, Self::Spectator)
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Designer => "Дизайнер",
            Self::Agent => "Codex",
            Self::Commenter => "Комментатор",
            Self::Viewer => "Наблюдатель",
            Self::Spectator => "Зритель",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Create {
        document: Document,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    Edit {
        base: u64,
        label: String,
        operations: Vec<Operation>,
    },
    Undo {
        base: u64,
        revision: u64,
    },
    SyncLibrary {
        base: u64,
        source: String,
        revision: u64,
        mode: crate::library::Mode,
    },
    UnlinkLibrary {
        base: u64,
        source: String,
    },
    SaveVersion {
        base: u64,
        name: String,
    },
    RestoreVersion {
        base: u64,
        version: u64,
    },
    Comment {
        anchor: Anchor,
        text: String,
    },
    Reply {
        thread: String,
        text: String,
    },
    EditComment {
        thread: String,
        /// Zero-based index in the append-only message list.
        message: usize,
        expected: String,
        text: String,
    },
    MoveThread {
        thread: String,
        /// Geometry revision used when locating the new target.
        base: u64,
        expected: Anchor,
        anchor: Anchor,
    },
    Resolve {
        thread: String,
        resolved: bool,
    },
}

impl Action {
    /// The server also enforces document access and ownership of edited messages.
    #[must_use]
    pub const fn permitted(&self, role: Actor) -> bool {
        match self {
            Self::Comment { .. }
            | Self::Reply { .. }
            | Self::EditComment { .. }
            | Self::MoveThread { .. }
            | Self::Resolve { .. } => role.can_comment(),
            _ => role.can_edit(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Anchor {
    Layer { id: String, dx: f32, dy: f32 },
    Point { page: String, x: f32, y: f32 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub author: Actor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<Member>,
    pub text: String,
    pub timestamp_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at_ms: Option<u64>,
}

impl Comment {
    #[must_use]
    pub fn authored_by(&self, role: Actor, member: Option<&Member>) -> bool {
        match (self.member.as_ref(), member) {
            (Some(owner), Some(user)) => owner.id == user.id,
            (None, None) => self.author == role,
            _ => false,
        }
    }

    #[must_use]
    pub fn can_edit(&self, role: Actor, member: Option<&Member>) -> bool {
        role.can_comment() && self.authored_by(role, member)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub page: String,
    pub anchor: Anchor,
    pub messages: Vec<Comment>,
    pub resolved: bool,
}

/// A durable address for a discussion. The page in the URL is the original page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadLink {
    document: String,
    page: String,
    thread: String,
}

impl std::str::FromStr for ThreadLink {
    type Err = String;

    fn from_str(link: &str) -> Result<Self, Self::Err> {
        let invalid = "expected etch://document/DOCUMENT/page/PAGE/thread/THREAD";
        if link.len() > 430 {
            return Err(invalid.into());
        }
        let path = link.strip_prefix("etch://document/").ok_or(invalid)?;
        let (document, path) = path.split_once("/page/").ok_or(invalid)?;
        let (page, thread) = path.split_once("/thread/").ok_or(invalid)?;
        if ![document, page, thread]
            .into_iter()
            .all(crate::document::valid_id)
        {
            return Err(invalid.into());
        }
        Ok(Self {
            document: document.into(),
            page: page.into(),
            thread: thread.into(),
        })
    }
}

impl ThreadLink {
    #[must_use]
    pub fn document(&self) -> &str {
        &self.document
    }

    /// # Errors
    /// Rejects links to unknown threads or to a different document or original page.
    pub fn lookup<'a>(&self, state: &'a Snapshot) -> Result<&'a Thread, String> {
        state
            .threads
            .iter()
            .find(|t| {
                state.document.id == self.document && t.id == self.thread && t.page == self.page
            })
            .ok_or_else(|| "missing discussion at this address".to_owned())
    }
}

impl Thread {
    /// Учитывает автора первого сообщения и всех ответов, даже после смены роли участника.
    #[must_use]
    pub fn includes_author(&self, role: Actor, member: Option<&Member>) -> bool {
        self.messages
            .iter()
            .any(|message| message.authored_by(role, member))
    }

    /// Index of the first matching message, including replies. An empty query selects the opening post.
    #[must_use]
    pub fn find_message(&self, lowercase_query: &str) -> Option<usize> {
        self.messages.iter().position(|message| {
            lowercase_query.is_empty() || message.text.to_lowercase().contains(lowercase_query)
        })
    }

    #[must_use]
    pub fn current_page<'a>(&self, document: &'a Document) -> Option<&'a crate::document::Page> {
        self.current_page_with(document, |id| document.page_for(id))
    }

    /// Resolve a live anchor using an index belonging to this document snapshot.
    pub fn current_page_with<'a>(
        &self,
        document: &'a Document,
        page_for: impl FnOnce(&str) -> Option<&'a crate::document::Page>,
    ) -> Option<&'a crate::document::Page> {
        let target = match &self.anchor {
            Anchor::Point { page, .. } => page,
            Anchor::Layer { id, .. } => {
                if let Some(page) = page_for(id) {
                    return Some(page);
                }
                &self.page
            }
        };
        document.pages.iter().find(|p| p.id == *target)
    }

    /// Returns None for an orphaned thread instead of retargeting it by name.
    #[must_use]
    pub fn position(&self, scene: &crate::scene::Scene) -> Option<(f32, f32)> {
        match &self.anchor {
            Anchor::Point { x, y, .. } => Some((*x, *y)),
            Anchor::Layer { id, dx, dy } => Some(scene.get(id)?.world((*dx, *dy))),
        }
    }

    #[must_use]
    pub fn link(&self, document: &str) -> String {
        format!(
            "etch://document/{document}/page/{}/thread/{}",
            self.page, self.id
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Write {
    pub document: String,
    pub key: String,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub document: String,
    pub sequence: u64,
    pub revision: u64,
    pub thread: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub author: Actor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<Member>,
    pub label: String,
    pub revision: u64,
    pub sequence: u64,
    pub timestamp_ms: u64,
    pub undo_of: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Edit,
    Undo,
    Redo,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    Created,
    VersionSaved(Version),
    Restored {
        change: Change,
        previous: u64,
    },
    Changed {
        change: Change,
        inverse: Arc<Vec<Step>>,
    },
    Discussed(Thread),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    /// Sequence at which the marker was committed. Independent of geometry revisions.
    pub id: u64,
    pub name: String,
    pub author: Actor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<Member>,
    pub revision: u64,
    pub timestamp_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Update {
    pub receipt: Receipt,
    pub event: Event,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub document: Document,
    pub revision: u64,
    /// Advances for every committed write, including discussions.
    pub sequence: u64,
    pub history: Vec<Change>,
    pub threads: Vec<Thread>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub versions: Vec<Version>,
}

impl Snapshot {
    /// An inverse can itself be reverted repeatedly. Classify the chain by
    /// revision, independently of translated labels and intervening comments.
    pub fn changes(&self) -> impl Iterator<Item = (&Change, ChangeKind)> {
        let mut undos = std::collections::HashSet::new();
        self.history.iter().map(move |change| {
            let kind = match change.undo_of {
                None => ChangeKind::Edit,
                Some(rev) if undos.contains(&rev) => ChangeKind::Redo,
                Some(_) => {
                    undos.insert(change.revision);
                    ChangeKind::Undo
                }
            };
            (change, kind)
        })
    }

    #[must_use]
    pub const fn new(document: Document) -> Self {
        Self {
            document,
            revision: 0,
            sequence: 1,
            history: Vec::new(),
            threads: Vec::new(),
            versions: Vec::new(),
        }
    }

    /// # Errors
    /// Gaps, mismatched documents and inconsistent patches require a fresh snapshot.
    pub fn receive(&mut self, update: &Update) -> Result<(), String> {
        self.receive_with_cache(update, &mut crate::document::ValidationCache::default())
    }

    /// Последовательно применяет событие с сохранением результатов проверки неизменённых ветвей.
    ///
    /// # Errors
    /// Пропуск, несогласованная правка или другая версия документа требуют свежего снимка.
    pub fn receive_with_cache(
        &mut self,
        update: &Update,
        cache: &mut crate::document::ValidationCache,
    ) -> Result<(), String> {
        let receipt = &update.receipt;
        if receipt.document != self.document.id {
            return Err("unexpected document".into());
        }
        if receipt.sequence <= self.sequence {
            return Ok(());
        }
        if receipt.sequence != self.sequence + 1 {
            return Err("event sequence gap".into());
        }
        match &update.event {
            Event::Created => return Err("unexpected creation event".into()),
            Event::Restored { .. } => {
                return Err("restored version requires a fresh snapshot".into());
            }
            Event::VersionSaved(marker) => {
                if (marker.id, marker.revision) != (receipt.sequence, self.revision)
                    || receipt.revision != self.revision
                {
                    return Err("invalid version marker".into());
                }
                self.versions.push(marker.clone());
            }
            Event::Discussed(thread) => {
                if receipt.revision != self.revision || receipt.thread.as_ref() != Some(&thread.id)
                {
                    return Err("invalid discussion event".into());
                }
                if let Some(target) = self.threads.iter_mut().find(|t| t.id == thread.id) {
                    target.clone_from(thread);
                } else {
                    self.threads.push(thread.clone());
                }
            }
            Event::Changed { change, inverse } => {
                if change.revision != self.revision + 1
                    || change.sequence != receipt.sequence
                    || receipt.revision != change.revision
                {
                    return Err("revision gap".into());
                }
                self.document = self.document.replay_with_cache(inverse, cache)?;
                self.history.push(change.clone());
            }
        }
        self.revision = receipt.revision;
        self.sequence = receipt.sequence;
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub version: u16,
    pub capability: String,
    pub guest: Option<(String, Actor)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub id: String,
    pub name: String,
    pub revision: u64,
    pub pages: usize,
    /// Do not label a document with a private project as a personal draft.
    #[serde(default)]
    pub location: ProjectLocation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub document: String,
    pub page: String,
    pub layers: Vec<String>,
}

/// Coordinates are relative to the document page, independent of the window's zoom.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pointer {
    pub document: String,
    pub page: String,
    pub position: Option<(f32, f32)>,
}

/// Excludes profile IDs, file data and unpublished changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Participant {
    pub session: u64,
    pub name: String,
    pub position: Option<(f32, f32)>,
    pub layers: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Request {
    List,
    Projects,
    Identity,
    Manage(Management),
    ManageAt {
        before: Arc<Team>,
        operation: Management,
    },
    Watch {
        observed: u64,
    },
    Read {
        document: String,
        after: Option<u64>,
    },
    Version {
        document: String,
        version: u64,
    },
    Write(Write),
    Check(Write),
    Status {
        document: String,
        key: String,
    },
    Select(Selection),
    /// None withdraws this window from the canvas without modifying its MCP selection.
    Presence(Option<Pointer>),
    Selections {
        document: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Cursor(u64),
    Identity(Identity),
    Team(Team),
    Catalog(Vec<Summary>),
    Projects(std::collections::BTreeMap<String, String>),
    Snapshot(Arc<Snapshot>, ProjectLocation),
    Updates(Vec<Update>, ProjectLocation),
    Committed(Receipt),
    NotFound,
    Selected,
    /// None requests re-registration of this window's selection after reconnecting.
    Presence(Option<Vec<Participant>>),
    Selections(Vec<Selection>),
}

/// Current membership context, deliberately outside persisted document history.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectLocation {
    Drafts,
    /// The document is readable, but the project name is private.
    #[default]
    Shared,
    Named(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_catalog_entries_without_location_do_not_imply_ownership() {
        let row: Summary =
            serde_json::from_str(r#"{"id":"other","name":"Shared","revision":2,"pages":1}"#)
                .expect("legacy catalog entry");
        assert_eq!(row.location, ProjectLocation::Shared);
        assert!(row.project.is_none() && row.project_name.is_none());
    }

    #[test]
    fn a_legacy_message_round_trips_without_claiming_an_edit_or_an_unrelated_identity() {
        let json = r#"{"author":"designer","text":"До обновления","timestamp_ms":123}"#;
        let comment: Comment = serde_json::from_str(json).expect("old message");
        assert_eq!(comment.edited_at_ms, None);
        assert_eq!(serde_json::to_string(&comment).expect("unchanged"), json);
        assert!(comment.can_edit(Actor::Designer, None));
        assert!(!comment.can_edit(Actor::Agent, None));
        let guest = Member {
            id: "guest".into(),
            name: "Designer".into(),
        };
        assert!(!comment.can_edit(Actor::Designer, Some(&guest)));
        let attributed = Comment {
            member: Some(guest.clone()),
            ..comment
        };
        assert!(!attributed.can_edit(Actor::Designer, None));
        assert!(attributed.can_edit(Actor::Commenter, Some(&guest)));
        assert!(attributed.authored_by(Actor::Viewer, Some(&guest)));
        assert!(!attributed.can_edit(Actor::Viewer, Some(&guest)));
    }
}
