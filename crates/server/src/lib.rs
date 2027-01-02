//! Profile service, committed state and process ownership.
mod http;
pub use http::serve_web;
mod invitation;
mod local;
mod presence;
mod storage;
mod team;

pub use invitation::{invite, invite_at, join};
pub use local::{connect, host, serve};
pub use storage::backup::{BackupSummary, backup, restore_backup};

use etch_core::{
    document::{Document, new_id, valid_id},
    protocol::{
        Action, Actor, Anchor, Change, Comment, Event, Receipt, Reply, Request, Selection,
        Snapshot, Summary, Thread, Update, Version, Write,
    },
    team::{Identity, Member},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use storage::{
    Store,
    catalog::{Entry, Load},
};

#[derive(Serialize, Deserialize)]
struct Record {
    author: Actor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    member: Option<Member>,
    request: Write,
    update: Update,
}

impl Record {
    fn key_author(&self) -> String {
        key_author(self.author, self.member.as_ref())
    }
}
fn key_author(role: Actor, member: Option<&Member>) -> String {
    if let Some(user) = member {
        return format!("member:{}", user.id);
    }
    // Persistent identifiers used in existing journals, independent of display names.
    match role {
        Actor::Designer => "Designer",
        Actor::Agent => "Codex",
        Actor::Commenter => "Reviewer",
        Actor::Viewer => "Viewer",
        Actor::Spectator => "Spectator",
    }
    .to_owned()
}

struct Server {
    store: Store,
    capacity: storage::Capacity,
    validation: etch_core::document::ValidationCache,
    registry: team::Registry,
    cursor: u64,
    documents: BTreeMap<String, Entry>,
    readers: BTreeMap<u64, (Identity, String)>,
    selections: BTreeMap<u64, presence::Window>,
}

fn storage_error(err: impl std::fmt::Display) -> String {
    format!("Etch storage: {err}")
}

fn now_ms() -> u64 {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(ms).unwrap_or(u64::MAX)
}

impl Server {
    fn disconnect(&mut self, session: u64) {
        let now = Instant::now();
        if let Some((_, id)) = self.readers.remove(&session)
            && let Some(entry) = self.documents.get_mut(&id)
        {
            entry.touch(now);
        }
        if let Some(window) = self.selections.remove(&session)
            && let Some(entry) = self.documents.get_mut(&window.selection.document)
        {
            entry.touch(now);
        }
    }

    fn take_idle(&mut self, now: Instant) -> Vec<Arc<Snapshot>> {
        let active = self
            .readers
            .values()
            .map(|(_, doc)| doc)
            .chain(
                self.selections
                    .values()
                    .map(|window| &window.selection.document),
            )
            .collect::<BTreeSet<_>>();
        self.documents
            .iter_mut()
            .filter_map(|(id, entry)| entry.take_idle(now, active.contains(id)))
            .collect()
    }

    fn open(path: &Path, postgres: Option<&str>) -> Result<Self, String> {
        Self::load(
            Store::open(path, postgres).map_err(storage_error)?,
            Load::Open,
        )
    }

    fn load(mut store: Store, mode: Load) -> Result<Self, String> {
        let documents = store.load(mode).map_err(storage_error)?;
        let registry = store.registry().map_err(storage_error)?;
        let server = Self {
            registry,
            store,
            capacity: storage::Capacity::new(etch_core::transport::MAX_JSON as usize),
            validation: etch_core::document::ValidationCache::default(),
            documents,
            readers: BTreeMap::new(),
            selections: BTreeMap::new(),
            cursor: 0,
        };
        server.registry.check(&server)?;
        Ok(server)
    }

    fn snapshot(&mut self, id: &str) -> Result<Arc<Snapshot>, String> {
        self.documents
            .get_mut(id)
            .ok_or("missing document")?
            .read(&mut self.store, id)
            .map_err(storage_error)
    }

    fn handle(
        &mut self,
        user: impl Into<Identity>,
        session: u64,
        request: Request,
    ) -> Result<Reply, String> {
        let actor = user.into();
        self.registry.authorize(&actor, &request)?;
        match request {
            Request::Manage(operation) => self.manage(None, operation),
            Request::ManageAt { before, operation } => self.manage(Some(&before), operation),
            Request::Projects => Ok(Reply::Projects(self.registry.projects(&actor))),
            Request::Identity => Ok(Reply::Identity(actor)),
            Request::Watch { .. } => Ok(Reply::Cursor(self.cursor)),
            Request::List => Ok(Reply::Catalog(
                self.documents
                    .iter()
                    .filter(|(id, _)| self.registry.visible(&actor, id))
                    .map(|(id, entry)| {
                        let project = self.registry.visible_project(&actor, id);
                        Summary {
                            location: self.registry.location(&actor, id),
                            project: project.map(|(id, _)| id.clone()),
                            project_name: project.map(|(_, name)| name.clone()),
                            id: id.clone(),
                            name: entry.header.name.clone(),
                            revision: entry.header.revision,
                            pages: entry.header.pages,
                        }
                    })
                    .collect(),
            )),
            Request::Version { document, version } => {
                let current = self.snapshot(&document)?;
                let saved = self.version(&current, version)?;
                let location = self.registry.location(&actor, &document);
                Ok(Reply::Snapshot(Arc::new(saved), location))
            }
            Request::Read { document, after } => {
                let state = self.snapshot(&document)?;
                let location = self.registry.location(&actor, &document);
                let events = if let Some(seq) =
                    after.filter(|s| *s <= state.sequence && state.sequence - s <= 16)
                {
                    self.store
                        .updates(&document, seq, state.sequence, &self.capacity)
                        .map_err(storage_error)?
                } else {
                    None
                };
                // A Watch may use a second connection. Keep the last successful
                // Read on this one warm even when no events reach the window.
                self.readers.insert(session, (actor, document));
                Ok(match events {
                    Some(events) => Reply::Updates(events, location),
                    None => Reply::Snapshot(state, location),
                })
            }
            Request::Write(write) => self.write(actor, &write).map(Reply::Committed),
            Request::Check(write) => self.lookup(&actor, &write.document, &write.key, Some(&write)),
            Request::Status { document, key } => self.lookup(&actor, &document, &key, None),
            Request::Presence(pointer) => {
                self.presence(session, pointer, std::time::Instant::now())
            }
            Request::Select(selection) => {
                let snapshot = self.snapshot(&selection.document)?;
                if !valid_selection(&snapshot, &selection) {
                    return Err("invalid selection".into());
                }
                self.select(session, actor, selection);
                Ok(Reply::Selected)
            }
            Request::Selections { document } => {
                let state = self.snapshot(&document)?;
                let selections = self
                    .selections
                    .values()
                    .map(|window| &window.selection)
                    .filter(|s| s.document == document && valid_selection(&state, s));
                Ok(Reply::Selections(selections.cloned().collect()))
            }
        }
    }

    fn lookup(
        &mut self,
        actor: &Identity,
        document: &str,
        key: &str,
        request: Option<&Write>,
    ) -> Result<Reply, String> {
        let Some(record) = self
            .store
            .find(
                document,
                &key_author(actor.role, actor.member.as_ref()),
                key,
            )
            .map_err(storage_error)?
        else {
            return Ok(Reply::NotFound);
        };
        if request.is_some_and(|expected| *expected != record.request) {
            return Err("retry key used for a different request".into());
        }
        Ok(Reply::Committed(record.update.receipt))
    }

    fn write(&mut self, user: impl Into<Identity>, request: &Write) -> Result<Receipt, String> {
        let actor = user.into();
        if !request.action.permitted(actor.role) {
            return Err("forbidden: insufficient access".into());
        }
        if !valid_id(&request.document) || !valid_id(&request.key) {
            return Err("invalid document identifier or retry key".into());
        }
        if let Reply::Committed(previous) =
            self.lookup(&actor, &request.document, &request.key, Some(request))?
        {
            return Ok(previous);
        }
        let registry = self.registry.for_create(&actor, request)?;
        let (state, event) = self.prepare(&actor, request)?;
        self.check_libraries(&state.document)?;
        let thread = match &event {
            Event::Discussed(thread) => Some(thread.id.clone()),
            _ => None,
        };
        let receipt = Receipt {
            document: request.document.clone(),
            revision: state.revision,
            sequence: state.sequence,
            thread,
        };
        let record = Record {
            author: actor.role,
            member: actor.member.clone(),
            request: request.clone(),
            update: Update {
                receipt: receipt.clone(),
                event,
            },
        };
        self.store
            .commit(&record, &state, registry.as_ref(), &mut self.capacity)
            .map_err(storage_error)?;
        if let Some(new) = registry {
            self.registry = new;
        }
        if matches!(
            record.update.event,
            Event::Changed { .. } | Event::Restored { .. }
        ) {
            self.update_selections(&state.document);
        }
        self.documents
            .insert(request.document.clone(), Entry::loaded(state));
        self.cursor = self.cursor.wrapping_add(1);
        Ok(receipt)
    }

    fn version(&mut self, state: &Snapshot, id: u64) -> Result<Snapshot, String> {
        let version = state
            .versions
            .iter()
            .find(|v| v.id == id)
            .ok_or("missing saved version")?;
        let saved = self
            .store
            .at(&state.document.id, id)
            .map_err(storage_error)?;
        if saved.revision != version.revision || saved.versions.last() != Some(version) {
            return Err("inconsistent saved version".into());
        }
        Ok(saved)
    }

    // Apply this check to undo and restore too. Each can bring an old edge back into the graph.
    fn check_libraries(&mut self, document: &Document) -> Result<(), String> {
        let sources = |doc: &Document| {
            etch_core::library::linked(doc)
                .map(|link| link.source.clone())
                .collect::<Vec<_>>()
        };
        let mut pending = sources(document);
        let mut seen = std::collections::BTreeSet::new();
        while let Some(id) = pending.pop() {
            if id == document.id {
                return Err("circular library reference".into());
            }
            if seen.insert(id.clone()) {
                if !self.documents.contains_key(&id) {
                    return Err("missing source document".into());
                }
                let source = self.snapshot(&id)?;
                pending.extend(sources(&source.document));
            }
        }
        Ok(())
    }

    fn prepare(&mut self, actor: &Identity, request: &Write) -> Result<(Snapshot, Event), String> {
        let id = &request.document;
        if let Action::Create { document, .. } = &request.action {
            if &document.id != id || self.documents.contains_key(id) {
                return Err("document already exists or mismatched id".into());
            }
            if etch_core::library::linked(document).next().is_some() {
                return Err("library links require a library action".into());
            }
            document.validate()?;
            return Ok((Snapshot::new(document.clone()), Event::Created));
        }
        let mut state = (*self.snapshot(id)?).clone();
        if let Action::Edit { base, .. }
        | Action::Undo { base, .. }
        | Action::SyncLibrary { base, .. }
        | Action::UnlinkLibrary { base, .. }
        | Action::MoveThread { base, .. }
        | Action::SaveVersion { base, .. }
        | Action::RestoreVersion { base, .. } = &request.action
            && state.revision != *base
        {
            return Err(format!(
                "revision conflict: expected {base}, current {}",
                state.revision
            ));
        }
        let (applied, label) = match &request.action {
            Action::SyncLibrary {
                source,
                revision,
                mode,
                ..
            } => {
                if !self.registry.visible(actor, source) {
                    return Err("forbidden: library is not shared".into());
                }
                let other = self.snapshot(source)?;
                if other.revision != *revision {
                    return Err(format!(
                        "library revision conflict: expected {revision}, current {}",
                        other.revision
                    ));
                }
                let label = match mode {
                    etch_core::library::Mode::Link => "Подключить библиотеку",
                    etch_core::library::Mode::Update => "Обновить библиотеку",
                };
                (
                    etch_core::library::sync(&state.document, &other.document, *revision, *mode)?,
                    format!("{label} «{}»", other.document.name),
                )
            }
            Action::UnlinkLibrary { source, .. } => (
                etch_core::library::unlink(&state.document, source)?,
                "Отключить библиотеку".to_owned(),
            ),
            Action::SaveVersion { name, .. } => return save_version(state, actor, name),
            Action::RestoreVersion { version, .. } => {
                let saved = self.version(&state, *version)?;
                let label = format!("Восстановить версию #{}", saved.revision);
                return restore(state, saved, actor, label, None);
            }
            Action::Edit {
                label, operations, ..
            } => {
                if label.trim().is_empty() || label.len() > 512 {
                    return Err("invalid change label".into());
                }
                (
                    state
                        .document
                        .apply_with_cache(operations, &mut self.validation)?,
                    label.clone(),
                )
            }
            Action::Undo { revision, .. } => return self.undo(state, actor, *revision),
            Action::Comment { anchor, text } => {
                let thread = create_thread(&state, actor, anchor, text)?;
                state.threads.push(thread.clone());
                state.sequence += 1;
                return Ok((state, Event::Discussed(thread)));
            }
            Action::Reply { thread, .. }
            | Action::Resolve { thread, .. }
            | Action::EditComment { thread, .. }
            | Action::MoveThread { thread, .. } => {
                let target = state
                    .threads
                    .iter_mut()
                    .find(|t| t.id == *thread)
                    .ok_or("missing thread")?;
                update_thread(target, &state.document, actor, &request.action)?;
                let event = Event::Discussed(target.clone());
                state.sequence += 1;
                return Ok((state, event));
            }
            Action::Create { .. } => return Err("expected change".into()),
        };
        Ok(changed(state, actor, applied, label, None))
    }

    fn undo(
        &mut self,
        state: Snapshot,
        actor: &Identity,
        revision: u64,
    ) -> Result<(Snapshot, Event), String> {
        let (entry, kind) = state
            .changes()
            .find(|(change, _)| change.revision == revision)
            .ok_or("unknown revision")?;
        let label = if kind == etch_core::protocol::ChangeKind::Undo {
            "Повтор"
        } else {
            "Отмена"
        };
        let label = format!("{label} #{revision}");
        let record = self
            .store
            .get(&state.document.id, entry.sequence)
            .map_err(storage_error)?;
        let inverse = match record.update.event {
            Event::Changed { inverse, .. } => inverse,
            Event::Restored { previous, .. } => {
                if revision != state.revision {
                    return Err("cannot undo a restoration after later edits".into());
                }
                let saved = self
                    .store
                    .at(&state.document.id, previous)
                    .map_err(storage_error)?;
                return restore(state, saved, actor, label, Some(revision));
            }
            _ => return Err("no inverse for revision".into()),
        };
        let applied = state
            .document
            .revert_with_cache(&inverse, &mut self.validation)?;
        Ok(changed(state, actor, applied, label, Some(revision)))
    }
}
fn changed(
    mut state: Snapshot,
    actor: &Identity,
    applied: etch_core::edit::Applied,
    label: String,
    undo_of: Option<u64>,
) -> (Snapshot, Event) {
    state.document = applied.document;
    state.revision += 1;
    state.sequence += 1;
    let change = Change {
        author: actor.role,
        member: actor.member.clone(),
        label,
        revision: state.revision,
        sequence: state.sequence,
        timestamp_ms: now_ms(),
        undo_of,
    };
    state.history.push(change.clone());
    (
        state,
        Event::Changed {
            change,
            inverse: Arc::new(applied.inverse),
        },
    )
}

fn save_version(
    mut state: Snapshot,
    actor: &Identity,
    name: &str,
) -> Result<(Snapshot, Event), String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 512 {
        return Err("invalid version name".into());
    }
    state.sequence += 1;
    let version = Version {
        id: state.sequence,
        revision: state.revision,
        name: name.to_owned(),
        author: actor.role,
        member: actor.member.clone(),
        timestamp_ms: now_ms(),
    };
    state.versions.push(version.clone());
    Ok((state, Event::VersionSaved(version)))
}

fn restore(
    mut state: Snapshot,
    saved: Snapshot,
    actor: &Identity,
    label: String,
    undo_of: Option<u64>,
) -> Result<(Snapshot, Event), String> {
    let previous = state.sequence;
    state.document = state.document.restore(saved.document)?;
    state.sequence += 1;
    state.revision += 1;
    let change = Change {
        author: actor.role,
        member: actor.member.clone(),
        label,
        revision: state.revision,
        sequence: state.sequence,
        timestamp_ms: now_ms(),
        undo_of,
    };
    state.history.push(change.clone());
    Ok((state, Event::Restored { change, previous }))
}

fn create_thread(
    state: &Snapshot,
    actor: &Identity,
    anchor: &Anchor,
    text: &str,
) -> Result<Thread, String> {
    Ok(Thread {
        id: new_id(),
        page: anchor_page(&state.document, anchor)?.to_owned(),
        anchor: anchor.clone(),
        messages: vec![message(actor, text)?],
        resolved: false,
    })
}

fn anchor_page<'a>(document: &'a Document, anchor: &Anchor) -> Result<&'a str, String> {
    let page = match anchor {
        Anchor::Layer { id, dx, dy } if valid_point(*dx, *dy) => document.page_for(id),
        Anchor::Point { page, x, y } if valid_point(*x, *y) => {
            document.pages.iter().find(|p| p.id == *page)
        }
        _ => None,
    };
    page.map(|page| page.id.as_str())
        .ok_or_else(|| "missing or invalid anchor".into())
}

fn update_thread(
    thread: &mut Thread,
    document: &Document,
    actor: &Identity,
    action: &Action,
) -> Result<(), String> {
    match action {
        Action::Reply { text, .. } => thread.messages.push(message(actor, text)?),
        Action::Resolve { resolved, .. } => thread.resolved = *resolved,
        Action::EditComment {
            message,
            expected,
            text,
            ..
        } => {
            let current = thread.messages.get_mut(*message).ok_or("missing comment")?;
            if !current.can_edit(actor.role, actor.member.as_ref()) {
                return Err("forbidden: only the author can edit a comment".into());
            }
            if current.text != *expected {
                return Err("comment conflict: the message has changed".into());
            }
            validate_message(text)?;
            current.text.clone_from(text);
            current.edited_at_ms = Some(now_ms());
        }
        Action::MoveThread {
            expected, anchor, ..
        } => {
            if thread.anchor != *expected {
                return Err("anchor conflict: the marker has moved".into());
            }
            anchor_page(document, anchor)?;
            // The original page remains part of the durable discussion URL.
            thread.anchor.clone_from(anchor);
        }
        _ => return Err("expected a discussion change".into()),
    }
    Ok(())
}

fn valid_selection(state: &Snapshot, selection: &Selection) -> bool {
    let Some(page) = state.document.pages.iter().find(|p| p.id == selection.page) else {
        return false;
    };
    if selection.layers.len() > 4096 {
        return false;
    }
    let mut ids = selection
        .layers
        .iter()
        .map(String::as_str)
        .collect::<std::collections::HashSet<_>>();
    if ids.len() != selection.layers.len() {
        return false;
    }
    if ids.is_empty() {
        return true;
    }
    let mut stack = page.layers.iter().collect::<Vec<_>>();
    while let Some(layer) = stack.pop() {
        ids.remove(layer.id.as_str());
        if ids.is_empty() {
            return true;
        }
        stack.extend(layer.children());
    }
    false
}

fn valid_point(x: f32, y: f32) -> bool {
    x.abs() <= 10_000_000.0 && y.abs() <= 10_000_000.0
}

fn validate_message(text: &str) -> Result<(), String> {
    if text.trim().is_empty() || text.len() > 16384 {
        return Err("invalid comment length".into());
    }
    Ok(())
}

fn message(author: &Identity, text: &str) -> Result<Comment, String> {
    validate_message(text)?;
    Ok(Comment {
        author: author.role,
        member: author.member.clone(),
        text: text.into(),
        timestamp_ms: now_ms(),
        edited_at_ms: None,
    })
}

#[cfg(test)]
fn studio() -> etch_core::document::Document {
    serde_json::from_str(include_str!("../../core/tests/fixtures/studio.json"))
        .expect("studio fixture")
}

#[cfg(test)]
mod tests {
    use super::*;
    use etch_core::{
        document::{Bounds, Document, Kind, Layer, Page},
        edit::{Operation, Properties},
    };
    use std::{path::Path, sync::Arc};

    fn document() -> Document {
        let mut page = Page::new("one", "Home");
        let card = |id: &str, x| {
            Arc::new(Layer::new(
                id,
                "Card",
                Kind::Rectangle,
                Bounds::new(x, 12.0, 120.0, 44.0),
                "#FFFFFF",
            ))
        };
        page.layers.push(Arc::new(Layer::new(
            "board",
            "Board",
            Kind::Board {
                children: vec![card("a", 8.0), card("b", 180.0)],
            },
            Bounds::new(0.0, 0.0, 400.0, 300.0),
            "#EEEEEE",
        )));
        Document::new("demo", "Cards", vec![page])
    }

    fn write(key: &str, action: Action) -> Write {
        Write {
            document: "demo".into(),
            key: key.into(),
            action,
        }
    }

    fn create(path: &Path) -> Server {
        let mut server = Server::open(path, None).expect("start");
        server
            .write(
                Actor::Designer,
                &write(
                    "create",
                    Action::Create {
                        document: document(),
                        project: None,
                    },
                ),
            )
            .expect("create");
        server
    }

    fn movement() -> Write {
        write(
            "move",
            Action::Edit {
                base: 0,
                label: "Move 24".into(),
                operations: vec![Operation::Move {
                    id: "a".into(),
                    dx: 24.0,
                    dy: 0.0,
                }],
            },
        )
    }

    mod idle {
        use super::*;
        use etch_core::{
            protocol::ProjectLocation,
            team::{Access, Management, Scope},
        };
        use std::{
            sync::Weak,
            time::{Duration, Instant},
        };

        fn read(id: &str, after: Option<u64>) -> Request {
            Request::Read {
                document: id.into(),
                after,
            }
        }

        fn observe(server: &mut Server, session: u64, id: &str) -> Weak<Snapshot> {
            let Reply::Snapshot(state, _) = server
                .handle(Actor::Viewer, session, read(id, None))
                .expect("read")
            else {
                panic!("expected full document")
            };
            Arc::downgrade(&state)
        }

        #[test]
        fn idle_snapshots_are_released_without_losing_the_directory_undo_or_retry_receipts() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            let receipt = server.write(Actor::Agent, &movement()).expect("edit");
            let document = observe(&mut server, 1, "demo");
            let now = Instant::now();
            let cursor = server.cursor;
            server.disconnect(1);
            drop(server.take_idle(now + Duration::from_secs(30)));
            assert!(
                document.upgrade().is_some(),
                "a short disconnect stays warm"
            );
            assert!(matches!(
                server.handle(Actor::Viewer, 2, read("demo", Some(2))),
                Ok(Reply::Updates(events, _)) if events.is_empty()
            ));
            drop(server.take_idle(now + Duration::from_secs(180)));
            assert!(document.upgrade().is_some(), "resumed subscription");
            server.disconnect(2);
            drop(server.take_idle(now + Duration::from_secs(360)));
            assert!(
                document.upgrade().is_none(),
                "no sessions hold this document"
            );
            assert!(matches!(
                server.handle(Actor::Viewer, 3, Request::Watch { observed: cursor }),
                Ok(Reply::Cursor(value)) if value == cursor
            ));
            let Reply::Catalog(items) = server
                .handle(Actor::Viewer, 3, Request::List)
                .expect("catalog")
            else {
                panic!("expected catalog")
            };
            assert_eq!((items[0].name.as_str(), items[0].revision), ("Cards", 1));
            assert_eq!(
                server.write(Actor::Agent, &movement()).expect("retry"),
                receipt
            );
            assert!(matches!(
                server.handle(Actor::Viewer, 3, read("demo", Some(1))),
                Ok(Reply::Updates(events, _)) if events.len() == 1 && events[0].receipt == receipt
            ));
            server
                .write(
                    Actor::Agent,
                    &write(
                        "undo",
                        Action::Undo {
                            base: 1,
                            revision: 1,
                        },
                    ),
                )
                .expect("undo reloaded edit");
            let Reply::Snapshot(state, _) = server
                .handle(Actor::Viewer, 3, read("demo", None))
                .expect("current")
            else {
                panic!("expected document")
            };
            assert_eq!(
                state.document.layer("a").expect("card").bounds.x.to_bits(),
                8_f32.to_bits()
            );
        }

        #[test]
        fn a_response_still_being_sent_gets_a_full_idle_window_before_release() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            let Reply::Snapshot(reply, _) = server
                .handle(Actor::Viewer, 1, read("demo", None))
                .expect("read")
            else {
                panic!("expected document")
            };
            let snapshot = Arc::downgrade(&reply);
            server.disconnect(1);
            let sent = Instant::now() + Duration::from_secs(180);
            drop(server.take_idle(sent));
            drop(reply);
            drop(server.take_idle(sent + Duration::from_secs(119)));
            assert!(snapshot.upgrade().is_some());
            drop(server.take_idle(sent + Duration::from_secs(120)));
            assert!(snapshot.upgrade().is_none());
        }

        #[test]
        fn switching_the_read_subscription_keeps_another_windows_selected_document_warm() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            let mut second = document();
            second.id = "other".into();
            let create = Write {
                key: "create".into(),
                document: second.id.clone(),
                action: Action::Create {
                    document: second,
                    project: None,
                },
            };
            server.write(Actor::Designer, &create).expect("other");
            let first = observe(&mut server, 1, "demo");
            let selection = Selection {
                document: "demo".into(),
                page: "one".into(),
                layers: vec!["a".into()],
            };
            server
                .handle(Actor::Designer, 2, Request::Select(selection))
                .expect("selected");
            let other = observe(&mut server, 1, "other");
            server
                .handle(Actor::Viewer, 1, Request::Watch { observed: 0 })
                .expect("watch");
            let now = Instant::now();
            drop(server.take_idle(now + Duration::from_secs(180)));
            assert!(first.upgrade().is_some() && other.upgrade().is_some());
            server.disconnect(2);
            drop(server.take_idle(now + Duration::from_secs(360)));
            assert!(first.upgrade().is_none() && other.upgrade().is_some());
        }

        #[test]
        fn a_revoked_reader_cannot_pin_or_inspect_a_shared_files_project() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            let guest = Member {
                id: "guest".into(),
                name: "Guest".into(),
            };
            let reader = Identity {
                role: Actor::Viewer,
                member: Some(guest.clone()),
            };
            for operation in [
                Management::Init {
                    name: "Studio".into(),
                },
                Management::Project {
                    id: "secret".into(),
                    name: "Private".into(),
                },
                Management::Move {
                    document: "demo".into(),
                    project: "secret".into(),
                },
                Management::Invite {
                    access: Access {
                        member: guest.clone(),
                        role: Actor::Viewer,
                        scope: Scope::Document("demo".into()),
                    },
                    verifier: [7; 32],
                },
            ] {
                server.manage(None, operation).expect("share");
            }
            let Reply::Snapshot(snapshot, location) = server
                .handle(reader.clone(), 2, read("demo", None))
                .expect("shared")
            else {
                panic!("snapshot")
            };
            assert_eq!(location, ProjectLocation::Shared);
            let retained = Arc::downgrade(&snapshot);
            drop(snapshot);
            let Reply::Catalog(items) = server
                .handle(reader.clone(), 2, Request::List)
                .expect("direct")
            else {
                panic!("catalog")
            };
            assert_eq!(items[0].location, ProjectLocation::Shared);
            assert!(items[0].project.is_none() && items[0].project_name.is_none());
            server
                .manage(None, Management::Revoke { id: guest.id })
                .expect("revoke");
            drop(server.take_idle(Instant::now() + Duration::from_secs(180)));
            assert!(retained.upgrade().is_none());
            assert!(server.handle(reader, 2, read("demo", Some(1))).is_err());
            assert!(matches!(
                server.handle(Actor::Designer, 3, read("demo", None)),
                Ok(Reply::Snapshot(_, ProjectLocation::Named(name))) if name == "Private"
            ));
        }
    }

    #[test]
    fn one_damaged_document_does_not_prevent_opening_another_or_pass_backup_verification() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        server.write(Actor::Designer, &movement()).expect("edit");
        let mut other = document();
        other.id = "other".into();
        other.name = "Other".into();
        let other = Write {
            document: other.id.clone(),
            key: "create".into(),
            action: Action::Create {
                document: other,
                project: None,
            },
        };
        server.write(Actor::Designer, &other).expect("other");
        drop(server);

        let db = rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("database");
        db.execute(
            "UPDATE etch_events SET record='malformed' WHERE document='demo' AND seq=2",
            [],
        )
        .expect("damage one tail");
        drop(db);

        let mut server = Server::open(dir.path(), None).expect("open healthy documents");
        let Reply::Catalog(entries) = server
            .handle(Actor::Designer, 1, Request::List)
            .expect("list")
        else {
            panic!("expected catalog")
        };
        assert_eq!(entries.len(), 2);
        assert_eq!(
            (entries[0].name.as_str(), entries[0].revision),
            ("Cards", 1)
        );
        assert_eq!(entries[1].name, "Other");
        let unchanged = Request::Read {
            document: "demo".into(),
            after: Some(2),
        };
        assert!(server.handle(Actor::Viewer, 2, unchanged).is_err());
        assert!(server.snapshot("demo").is_err());
        let mut change = movement();
        change.document = "other".into();
        server
            .write(Actor::Designer, &change)
            .expect("unrelated edit");
        let changed = server.snapshot("other").expect("healthy");
        assert_eq!(
            changed
                .document
                .layer("a")
                .expect("layer")
                .bounds
                .x
                .to_bits(),
            32_f32.to_bits()
        );
        let archive = dir.path().join("damaged.etchbackup");
        assert!(backup(dir.path(), None, &archive).is_err());
        assert!(!archive.exists());
    }

    #[test]
    fn catalog_follows_the_journal_after_an_older_writer_or_a_restore() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        let database = dir.path().join("etch.sqlite3");
        let original: String = rusqlite::Connection::open(&database)
            .expect("database")
            .query_row(
                "SELECT info FROM etch_catalog WHERE document='demo'",
                [],
                |row| row.get(0),
            )
            .expect("catalog entry");
        let edit = write(
            "rename",
            Action::Edit {
                base: 0,
                label: "New page".into(),
                operations: vec![
                    Operation::Rename {
                        name: "Новый макет".into(),
                    },
                    Operation::AddPage {
                        page: Page::new("second", "Page Two"),
                        index: None,
                    },
                ],
            },
        );
        let receipt = server.write(Actor::Designer, &edit).expect("rename");
        let state = server.snapshot("demo").expect("state");
        drop(server);

        let check = |path: &Path| {
            let mut server = Server::open(path, None).expect("open existing journal");
            let Reply::Catalog(entries) = server
                .handle(Actor::Viewer, 1, Request::List)
                .expect("catalog")
            else {
                panic!("expected catalog")
            };
            assert_eq!(entries.len(), 1);
            let item = &entries[0];
            assert_eq!(
                (&*item.name, item.revision, item.pages),
                ("Новый макет", 1, 2)
            );
            assert_eq!(server.snapshot("demo").expect("reopen"), state);
            assert_eq!(
                server.write(Actor::Designer, &edit).expect("retry"),
                receipt
            );
        };
        check(dir.path());
        for old in [original.as_str(), "malformed"] {
            rusqlite::Connection::open(&database)
                .expect("database")
                .execute("UPDATE etch_catalog SET info=?1", [old])
                .expect("emulate a missing index update");
            check(dir.path());
        }
        let drop_index = |path: &Path| {
            rusqlite::Connection::open(path)
                .expect("database")
                .execute_batch("DROP TABLE etch_catalog")
                .expect("old format");
        };
        drop_index(&database);
        check(dir.path());
        let archive = dir.path().join("original.etchbackup");
        backup(dir.path(), None, &archive).expect("backup");
        drop_index(&archive);
        let fresh = dir.path().join("restored");
        restore_backup(&fresh, None, &archive).expect("old backup");
        check(&fresh);
    }

    #[test]
    fn failed_catalog_write_does_not_commit_a_revision_or_consume_the_retry_key() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        let database =
            rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("database");
        database
            .execute_batch(
                "CREATE TRIGGER reject_update BEFORE UPDATE ON etch_catalog
            BEGIN SELECT RAISE(FAIL,'directory unavailable'); END;",
            )
            .expect("fault");
        let error = server
            .write(Actor::Designer, &movement())
            .expect_err("no receipt");
        assert!(error.contains("directory unavailable"), "{error}");
        assert_eq!(server.snapshot("demo").expect("state").revision, 0);
        drop(server);
        database
            .execute_batch("DROP TRIGGER reject_update")
            .expect("remove fault");
        let mut server = Server::open(dir.path(), None).expect("restart");
        assert_eq!(server.snapshot("demo").expect("unchanged").revision, 0);
        let receipt = server.write(Actor::Designer, &movement()).expect("retry");
        assert_eq!((receipt.revision, receipt.sequence), (1, 2));
        assert_eq!(
            server
                .snapshot("demo")
                .expect("state")
                .document
                .layer("a")
                .expect("layer")
                .bounds
                .x
                .to_bits(),
            32_f32.to_bits()
        );
    }

    mod capacity {
        use super::*;
        use etch_core::protocol::ProjectLocation;

        fn wire_size(state: &Arc<Snapshot>) -> usize {
            let longest = ProjectLocation::Named("\\".repeat(256));
            let reply = Ok::<_, String>(Reply::Snapshot(Arc::clone(state), longest));
            serde_json::to_vec(&reply).expect("reply").len()
        }

        fn comment(key: &str, chars: usize) -> Write {
            write(
                key,
                Action::Comment {
                    anchor: Anchor::Point {
                        page: "one".into(),
                        x: 5.,
                        y: 1.,
                    },
                    text: "a".repeat(chars),
                },
            )
        }

        fn save(key: &str, base: u64) -> Write {
            write(
                key,
                Action::SaveVersion {
                    base,
                    name: "Макет".into(),
                },
            )
        }

        #[test]
        fn history_is_counted_even_if_edits_keep_the_same_geometry_and_names() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            let start = server.snapshot("demo").expect("state");
            let limit = wire_size(&start) + 1650;
            server.capacity = storage::Capacity::new(limit);
            let change = |base| {
                write(
                    &format!("edit-{base}"),
                    Action::Edit {
                        base,
                        label: "И".repeat(240),
                        operations: vec![Operation::Move {
                            id: "a".into(),
                            dx: if base == 1 { -1. } else { 1. },
                            dy: 0.,
                        }],
                    },
                )
            };
            for base in 0..2 {
                server.write(Actor::Agent, &change(base)).expect("fits");
            }
            let before = server.snapshot("demo").expect("two changes");
            assert_eq!(before.document, start.document);
            let failure = server
                .write(Actor::Agent, &change(2))
                .expect_err("history too long");
            assert!(failure.contains("snapshot"), "{failure}");
            assert_eq!(server.snapshot("demo").expect("unchanged"), before);
            drop(server);
            let mut server = Server::open(dir.path(), None).expect("restart");
            assert_eq!(server.snapshot("demo").expect("reopen"), before);
        }

        #[test]
        fn a_single_large_inverse_cannot_damage_a_smaller_document() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            let before = server.snapshot("demo").expect("initial");
            let limit = wire_size(&before) + 2500;
            server.capacity = storage::Capacity::new(limit);
            let command = |count| {
                write(
                    "rename",
                    Action::Edit {
                        base: 0,
                        label: "Rename".into(),
                        operations: (0..count)
                            .map(|i| Operation::Rename {
                                name: format!("{}-{i}", "x".repeat(400)),
                            })
                            .collect(),
                    },
                )
            };
            let batch = command(4);
            assert!(serde_json::to_vec(&batch).expect("request").len() < limit);
            let error = server
                .write(Actor::Designer, &batch)
                .expect_err("large inverse");
            assert!(error.contains("record"), "{error}");
            assert_eq!(server.snapshot("demo").expect("unchanged"), before);
            server
                .write(Actor::Designer, &command(1))
                .expect("retry with one rename");
            let changed = server.snapshot("demo").expect("new name");
            assert_eq!(changed.revision, 1);
            assert!(wire_size(&changed) < limit);
        }

        #[test]
        fn a_draft_reserves_exactly_the_largest_future_project_envelope() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = Server::open(dir.path(), None).expect("start");
            let draft = document();
            let edge = wire_size(&Arc::new(Snapshot::new(draft.clone())));
            let create = write(
                "first",
                Action::Create {
                    document: draft,
                    project: None,
                },
            );
            server.capacity = storage::Capacity::new(edge - 1);
            assert!(server.write(Actor::Designer, &create).is_err());
            assert!(server.snapshot("demo").is_err());
            server.capacity = storage::Capacity::new(edge);
            server
                .write(Actor::Designer, &create)
                .expect("exact boundary");
            assert_eq!(wire_size(&server.snapshot("demo").expect("state")), edge);
        }

        #[test]
        fn undo_and_restore_preserve_discussions_if_restoring_layers_would_exceed_capacity() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = Server::open(dir.path(), None).expect("start");
            let mut original = document();
            let kind = Kind::Text {
                text: "z".repeat(4096),
                ranges: Vec::new(),
                options: etch_core::text::TextOptions::default(),
                size: 14.,
                family: String::new(),
                weight: 400,
                line_height: 1.2,
                tracking: 0.,
            };
            original.pages[0].layers.push(Arc::new(Layer::new(
                "note",
                "Note",
                kind,
                Bounds::new(0., 0., 40., 25.),
                "#ffffff",
            )));
            let limit = wire_size(&Arc::new(Snapshot::new(original.clone()))) + 550;
            server.capacity = storage::Capacity::new(limit);
            let draft = write(
                "create",
                Action::Create {
                    document: original,
                    project: None,
                },
            );
            server.write(Actor::Designer, &draft).expect("draft");
            let version = server
                .write(Actor::Designer, &save("save", 0))
                .expect("save")
                .sequence;
            let delete = write(
                "shrink",
                Action::Edit {
                    base: 0,
                    label: "Remove".into(),
                    operations: vec![Operation::Delete { id: "note".into() }],
                },
            );
            server.write(Actor::Designer, &delete).expect("make space");
            server
                .write(Actor::Commenter, &comment("discussion", 1700))
                .expect("discussion");
            let before = server.snapshot("demo").expect("small copy");
            for action in [
                Action::Undo {
                    base: 1,
                    revision: 1,
                },
                Action::RestoreVersion { base: 1, version },
            ] {
                let error = server
                    .write(Actor::Designer, &write("large", action))
                    .expect_err("size conflict");
                assert!(error.contains("snapshot"), "{error}");
                assert_eq!(server.snapshot("demo").expect("unchanged"), before);
            }
            drop(server);
            let mut server = Server::open(dir.path(), None).expect("restart");
            assert_eq!(server.snapshot("demo").expect("current"), before);
            let request = Request::Version {
                document: "demo".into(),
                version,
            };
            assert!(
                matches!(server.handle(Actor::Designer, 1, request), Ok(Reply::Snapshot(state, _))
                if wire_size(&state) <= limit && state.document.layer("note").is_some())
            );
        }

        #[test]
        fn a_compressed_checkpoint_counts_decoded_bytes_and_preserves_every_previous_event() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            let limit = 76_800;
            server.capacity = storage::Capacity::new(limit);
            for n in 2..=31 {
                let key = format!("entry-{n}");
                let command = if n <= 6 {
                    comment(&key, 13_500)
                } else {
                    save(&key, 0)
                };
                server.write(Actor::Designer, &command).expect("fits");
            }
            let before = server.snapshot("demo").expect("before");
            assert!(wire_size(&before) > 65_536);
            let overflow = server
                .write(Actor::Designer, &comment("checkpoint", 13_500))
                .expect_err("too large");
            assert!(overflow.contains("snapshot"), "{overflow}");
            assert_eq!(server.snapshot("demo").expect("same"), before);
            server
                .write(Actor::Designer, &save("checkpoint", 0))
                .expect("checkpoint");
            let current = server.snapshot("demo").expect("current");
            assert_eq!(current.sequence, 32);
            assert!(wire_size(&current) <= limit);
            drop(server);
            let mut server = Server::open(dir.path(), None).expect("restart");
            assert_eq!(server.snapshot("demo").expect("reopen"), current);
        }

        #[test]
        fn a_series_of_valid_comments_cannot_make_the_next_snapshot_unreadable() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            let base = server.snapshot("demo").expect("initial");
            let limit = wire_size(&base) + 3600;
            server.capacity = storage::Capacity::new(limit);
            server
                .write(Actor::Designer, &comment("first", 1800))
                .expect("fits");
            let before = server.snapshot("demo").expect("first");
            assert!(wire_size(&before) < limit);
            let cursor = server.cursor;
            let larger = comment("next", 1800);
            assert!(serde_json::to_vec(&larger).expect("request").len() < limit);
            let failure = server
                .write(Actor::Designer, &larger)
                .expect_err("oversized snapshot");
            assert!(failure.contains("snapshot"), "{failure}");
            assert_eq!(server.cursor, cursor);
            assert_eq!(server.snapshot("demo").expect("unchanged"), before);
            drop(server);
            let mut server = Server::open(dir.path(), None).expect("restart");
            assert_eq!(server.snapshot("demo").expect("reopen"), before);
            server.capacity = storage::Capacity::new(limit);
            server
                .write(Actor::Designer, &comment("next", 1))
                .expect("reuse rejected key");
        }

        #[test]
        fn a_batch_of_growing_discussion_threads_falls_back_to_one_readable_snapshot() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            let limit = wire_size(&server.snapshot("demo").expect("initial")) + 5200;
            server.capacity = storage::Capacity::new(limit);
            let receipt = server
                .write(Actor::Designer, &comment("first", 850))
                .expect("comment");
            let thread = receipt.thread.expect("thread");
            for i in 1..=4 {
                let reply = Action::Reply {
                    thread: thread.clone(),
                    text: "b".repeat(850),
                };
                server
                    .write(Actor::Designer, &write(&format!("message{i}"), reply))
                    .expect("reply");
            }
            let latest = server.snapshot("demo").expect("all comments");
            let request = |after| Request::Read {
                document: "demo".into(),
                after: Some(after),
            };
            let reply = server.handle(Actor::Designer, 1, request(1)).expect("sync");
            assert!(matches!(reply, Reply::Snapshot(state, _) if state == latest));
            assert!(wire_size(&latest) <= limit);
            let recent = server
                .handle(Actor::Designer, 1, request(latest.sequence - 1))
                .expect("recent");
            assert!(matches!(recent, Reply::Updates(events, _) if events.len() == 1));
        }
    }

    #[test]
    fn undo_redo_undo_alternates_the_history_labels_for_the_same_movement() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        server.write(Actor::Agent, &movement()).expect("move");
        for revision in 1..=3 {
            server
                .write(
                    Actor::Designer,
                    &write(
                        &format!("inverse-{revision}"),
                        Action::Undo {
                            base: revision,
                            revision,
                        },
                    ),
                )
                .expect("inverse");
        }
        let state = server.snapshot("demo").expect("history");
        assert_eq!(state.document.pages, document().pages);
        assert_eq!(
            state
                .history
                .iter()
                .map(|c| c.label.as_str())
                .collect::<Vec<_>>(),
            ["Move 24", "Отмена #1", "Повтор #2", "Отмена #3"]
        );
    }

    #[test]
    fn version_restore_across_checkpoints_retires_new_ids_and_survives_restart() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        let mark = server
            .write(
                Actor::Designer,
                &write(
                    "before",
                    Action::SaveVersion {
                        base: 0,
                        name: "Начало".into(),
                    },
                ),
            )
            .expect("name");
        assert!(
            server
                .write(
                    Actor::Designer,
                    &write(
                        "empty",
                        Action::SaveVersion {
                            base: 0,
                            name: " ".into()
                        }
                    )
                )
                .is_err()
        );
        let insert = add_and_move_past_checkpoint(&mut server);
        let current = server.snapshot("demo").expect("latest");
        let restore = write(
            "restore",
            Action::RestoreVersion {
                base: 35,
                version: mark.sequence,
            },
        );
        let restored = server.write(Actor::Designer, &restore).expect("restore");
        drop(server);
        let mut server = Server::open(dir.path(), None).expect("restart");
        assert_eq!(
            server.write(Actor::Designer, &restore).expect("retry"),
            restored
        );
        let state = server.snapshot("demo").expect("restored");
        assert_eq!(state.document.pages, document().pages);
        assert!(
            state.document.apply(&[insert]).is_err(),
            "an old ID cannot be reused"
        );
        assert_eq!(state.history.len(), 36);
        let back = write(
            "back",
            Action::Undo {
                base: 36,
                revision: 36,
            },
        );
        server.write(Actor::Designer, &back).expect("undo");
        assert_eq!(
            server.snapshot("demo").expect("after undo").document,
            current.document
        );
        server
            .write(
                Actor::Designer,
                &write(
                    "again",
                    Action::Undo {
                        base: 37,
                        revision: 37,
                    },
                ),
            )
            .expect("redo");
        assert_eq!(
            server.snapshot("demo").expect("redo").document,
            state.document
        );
        assert!(
            server
                .write(
                    Actor::Agent,
                    &write(
                        "stale",
                        Action::Undo {
                            base: 38,
                            revision: 36
                        }
                    )
                )
                .is_err()
        );
        let original = server.snapshot("demo").expect("state after redo");
        check_version_backup(dir.path(), &original, &current.document);
    }

    /// Проверяем отмену в новом профиле после восстановления полной истории.
    fn check_version_backup(dir: &Path, original: &Snapshot, previous: &Document) {
        let archive = dir.join("versions.etchbackup");
        backup(dir, None, &archive).expect("verify both restorations");
        let copy = tempfile::tempdir().expect("copy");
        restore_backup(copy.path(), None, &archive).expect("restore history");
        let mut copy = Server::open(copy.path(), None).expect("open restored profile");
        assert_eq!(copy.snapshot("demo").expect("copy").as_ref(), original);
        copy.write(
            Actor::Designer,
            &write(
                "undo-again",
                Action::Undo {
                    base: 38,
                    revision: 38,
                },
            ),
        )
        .expect("undo restored version on new host");
        assert_eq!(
            &copy.snapshot("demo").expect("after undo").document,
            previous
        );
    }

    fn add_and_move_past_checkpoint(server: &mut Server) -> Operation {
        let insert = Operation::Insert {
            parent: "board".into(),
            index: None,
            layer: Arc::new(Layer::new(
                "third",
                "Extra",
                Kind::Rectangle,
                Bounds::new(0., 0., 20., 20.),
                "#FFFFFF",
            )),
        };
        let later = write(
            "later",
            Action::Edit {
                base: 0,
                label: "Add".into(),
                operations: vec![insert.clone(), Operation::Delete { id: "a".into() }],
            },
        );
        server.write(Actor::Agent, &later).expect("add");
        for i in 1..=34 {
            server
                .write(
                    Actor::Agent,
                    &write(
                        &format!("move{i}"),
                        Action::Edit {
                            base: i,
                            label: "Move".into(),
                            operations: vec![Operation::Move {
                                id: "b".into(),
                                dx: 1.,
                                dy: 0.,
                            }],
                        },
                    ),
                )
                .expect("move");
        }

        insert
    }

    mod discussion_changes {
        use super::*;
        use etch_core::protocol::ThreadLink;

        fn start(server: &mut Server) -> String {
            let action = Action::Comment {
                anchor: Anchor::Layer {
                    id: "a".into(),
                    dx: 2.,
                    dy: 8.,
                },
                text: "Первое".into(),
            };
            server
                .write(Actor::Designer, &write("post", action))
                .expect("post")
                .thread
                .expect("id")
        }

        #[test]
        fn edits_check_the_author_and_original_text_and_keep_the_original_timestamp() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            let thread = start(&mut server);
            let reply = Action::Reply {
                thread: thread.clone(),
                text: "Неточно".into(),
            };
            server
                .write(Actor::Commenter, &write("reply", reply))
                .expect("reply");
            let before = server.snapshot("demo").expect("state");
            let update = |key, message, text: &str| {
                write(
                    key,
                    Action::EditComment {
                        thread: thread.clone(),
                        message,
                        expected: "Неточно".into(),
                        text: text.into(),
                    },
                )
            };
            let edit = update("fix", 1, "Точно");
            for role in [
                Actor::Designer,
                Actor::Agent,
                Actor::Viewer,
                Actor::Spectator,
            ] {
                let denied = server.write(role, &edit).expect_err("not the author");
                assert!(denied.contains("forbidden"), "{denied}");
            }
            for invalid in [
                update("empty", 1, "  "),
                update("unknown", 2, "text"),
                update("large", 1, &"a".repeat(16_385)),
            ] {
                assert!(server.write(Actor::Commenter, &invalid).is_err());
            }
            assert_eq!(server.snapshot("demo").expect("unchanged"), before);
            let receipt = server.write(Actor::Commenter, &edit).expect("correction");
            assert_eq!(
                server.write(Actor::Commenter, &edit).expect("retry"),
                receipt
            );
            assert_eq!(receipt.thread.as_deref(), Some(thread.as_str()));
            let stale = server
                .write(Actor::Commenter, &update("other", 1, "Позже"))
                .expect_err("conflict");
            assert!(
                stale.contains("conflict")
                    && !stale.contains("Точно")
                    && !stale.contains("Неточно")
            );
            let after = server.snapshot("demo").expect("corrected");
            let original = &before.threads[0].messages;
            let messages = &after.threads[0].messages;
            assert_eq!(after.revision, before.revision);
            assert_eq!(after.sequence, before.sequence + 1);
            assert_eq!(messages.len(), 2);
            assert_eq!(messages[0], original[0]);
            assert_eq!(messages[1].timestamp_ms, original[1].timestamp_ms);
            assert_eq!(messages[1].text, "Точно");
            assert!(messages[1].edited_at_ms.is_some());
            drop(server);
            let mut server = Server::open(dir.path(), None).expect("restart");
            assert_eq!(server.snapshot("demo").expect("replay"), after);
            assert_eq!(
                server
                    .write(Actor::Commenter, &edit)
                    .expect("persisted retry"),
                receipt
            );
        }

        #[test]
        fn an_anchor_can_move_between_pages_without_retargeting_its_original_link() {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            let thread = start(&mut server);
            let add = Action::Edit {
                base: 0,
                label: "Page".into(),
                operations: vec![Operation::AddPage {
                    page: Page::new("two", "Other"),
                    index: None,
                }],
            };
            server
                .write(Actor::Designer, &write("page", add))
                .expect("add page");
            let original = server.snapshot("demo").expect("before");
            let link = original.threads[0].link("demo");
            let point = |page: &str| Anchor::Point {
                page: page.into(),
                x: 25.,
                y: 17.,
            };
            let move_to = |key, base, anchor| {
                write(
                    key,
                    Action::MoveThread {
                        thread: thread.clone(),
                        base,
                        expected: original.threads[0].anchor.clone(),
                        anchor,
                    },
                )
            };
            let good = move_to("move", 1, point("two"));
            for role in [Actor::Viewer, Actor::Spectator] {
                assert!(server.write(role, &good).is_err());
            }
            let missing = Anchor::Layer {
                id: "gone".into(),
                dx: 1.,
                dy: 0.,
            };
            let invalid = Anchor::Point {
                page: "one".into(),
                x: f32::NAN,
                y: 1.,
            };
            for request in [
                move_to("old", 0, point("one")),
                move_to("missing", 1, missing),
                move_to("bad", 1, invalid),
                move_to("gone", 1, point("gone")),
            ] {
                assert!(server.write(Actor::Commenter, &request).is_err());
            }
            let receipt = server
                .write(Actor::Commenter, &good)
                .expect("move another author's pin");
            assert_eq!(receipt.revision, original.revision);
            assert_eq!(receipt.sequence, original.sequence + 1);
            assert_eq!(
                server.write(Actor::Commenter, &good).expect("retry"),
                receipt
            );
            let error = server
                .write(Actor::Designer, &move_to("racing", 1, point("one")))
                .expect_err("moved");
            assert!(error.contains("conflict"));
            drop(server);
            let mut server = Server::open(dir.path(), None).expect("restart");
            let state = server.snapshot("demo").expect("replay");
            let moved = link
                .parse::<ThreadLink>()
                .expect("link")
                .lookup(&state)
                .expect("thread");
            assert_eq!(moved.link("demo"), link);
            assert_eq!(
                moved.current_page(&state.document).expect("destination").id,
                "two"
            );
            assert_eq!(moved.anchor, point("two"));
            assert_eq!(moved.messages, original.threads[0].messages);
            assert_eq!(state.history, original.history);
        }
    }

    #[test]
    fn discussions_follow_the_layer_and_survive_replies_undo_retries_and_restart() {
        use etch_core::{protocol::Anchor, scene::Scene};
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        let note = write(
            "note",
            Action::Comment {
                anchor: Anchor::Layer {
                    id: "a".into(),
                    dx: 1.0,
                    dy: 3.0,
                },
                text: "Выровняй цену".into(),
            },
        );
        assert!(server.write(Actor::Viewer, &note).is_err());
        assert!(server.write(Actor::Commenter, &movement()).is_err());
        let start = server.write(Actor::Commenter, &note).expect("comment");
        assert_eq!(start.revision, 0);
        let id = start.thread.expect("thread");
        let result = server.write(Actor::Agent, &movement()).expect("edit");
        let reply = write(
            "reply",
            Action::Reply {
                thread: id.clone(),
                text: "Готово".into(),
            },
        );
        let ack = server.write(Actor::Agent, &reply).expect("reply");
        assert_eq!(ack.revision, result.revision);
        server
            .write(
                Actor::Designer,
                &write(
                    "close",
                    Action::Resolve {
                        thread: id,
                        resolved: true,
                    },
                ),
            )
            .expect("close");
        drop(server);
        let mut server = Server::open(dir.path(), None).expect("reopen");
        assert_eq!(server.write(Actor::Agent, &reply).expect("retry"), ack);
        let state = server.snapshot("demo").expect("state");
        let thread = &state.threads[0];
        assert_eq!(thread.messages.len(), 2);
        assert!(thread.resolved);
        assert_eq!(thread.messages[1].author, Actor::Agent);
        assert_eq!(
            thread.position(&Scene::new(&state.document.pages[0])),
            Some((33.0, 15.0))
        );
        assert_eq!(state.history.len(), 1);
        server
            .write(
                Actor::Designer,
                &write(
                    "undo",
                    Action::Undo {
                        base: 1,
                        revision: 1,
                    },
                ),
            )
            .expect("undo");
        let restored = server.snapshot("demo").expect("updated");
        assert_eq!(
            restored.threads[0].position(&Scene::new(&restored.document.pages[0])),
            Some((9.0, 15.0))
        );
        assert_eq!(restored.threads[0].messages.len(), 2);
    }

    #[test]
    fn two_sessions_sync_revisions_and_recover_missing_ranges_without_replaying_duplicates() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        let mut copy = server.snapshot("demo").expect("read").as_ref().clone();
        server.write(Actor::Agent, &movement()).expect("move");
        server
            .write(
                Actor::Designer,
                &write(
                    "undo",
                    Action::Undo {
                        base: 1,
                        revision: 1,
                    },
                ),
            )
            .expect("undo");
        let request = Request::Read {
            document: "demo".into(),
            after: Some(copy.sequence),
        };
        let Reply::Updates(events, _) = server.handle(Actor::Viewer, 3, request).expect("sync")
        else {
            panic!("expected events")
        };
        assert_eq!(events.len(), 2);
        assert!(copy.receive(&events[1]).is_err());
        assert_eq!(copy.revision, 0);
        copy.receive(&events[0]).expect("first");
        copy.receive(&events[0]).expect("duplicate");
        assert_eq!(copy.document.layer("a").expect("a").bounds.x, 32.0);
        copy.receive(&events[1]).expect("last");
        assert_eq!(&copy, server.snapshot("demo").expect("server").as_ref());
        let unknown = Request::Read {
            document: "demo".into(),
            after: Some(42),
        };
        assert!(matches!(
            server.handle(Actor::Agent, 2, unknown),
            Ok(Reply::Snapshot(_, _))
        ));
    }

    /// При чтении старого профиля сервис может обнаружить последнюю разрешённую длину хвоста.
    #[test]
    fn first_write_after_restart_accepts_the_last_valid_tail_and_seals_it() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        for seq in 2..=32 {
            let mark = write(
                &format!("v{seq}"),
                Action::SaveVersion {
                    base: 0,
                    name: format!("V{seq}"),
                },
            );
            server.write(Actor::Designer, &mark).expect("append");
        }
        drop(server);
        let db = rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("database");
        db.execute("UPDATE etch_events SET checkpoint=NULL WHERE seq=32", [])
            .expect("leave 31 events");
        let mut server = Server::open(dir.path(), None).expect("restart");
        let receipt = server
            .write(Actor::Designer, &movement())
            .expect("last valid tail");
        assert_eq!(receipt.sequence, 33);
        let last: i64 = db
            .query_row(
                "SELECT MAX(seq) FROM etch_events WHERE checkpoint IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .expect("new checkpoint");
        assert_eq!(last, 33);
        assert!(server.checkpoint_candidate("demo").is_none());
        assert!(server.idle_checkpoint().is_none());
    }

    /// Повреждение индекса между загрузкой и первой записью не должно скрываться новым снимком.
    #[test]
    fn an_inconsistent_checkpoint_index_prevents_the_first_append_after_restart() {
        for damage in [
            "UPDATE etch_events SET checkpoint=NULL WHERE seq=32; UPDATE etch_events SET seq=0 WHERE seq=1",
            "UPDATE etch_events SET seq=40 WHERE seq=32",
            "UPDATE etch_events SET checkpoint=NULL WHERE seq=32",
        ] {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            for seq in 2..=33 {
                let key = format!("v{seq}");
                server
                    .write(
                        Actor::Designer,
                        &write(
                            &key,
                            Action::SaveVersion {
                                base: 0,
                                name: key.clone(),
                            },
                        ),
                    )
                    .expect("save");
            }
            drop(server);
            let mut server = Server::open(dir.path(), None).expect("reopen");
            let previous = server.snapshot("demo").expect("warm");
            let db = rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("database");
            db.execute_batch(damage).expect("damage checkpoint index");
            let error = server
                .write(Actor::Designer, &movement())
                .expect_err("unsafe snapshot position");
            assert!(error.contains("invalid journal tail"), "{error}");
            assert_eq!(server.snapshot("demo").expect("unchanged"), previous);
            let events: i64 = db
                .query_row("SELECT COUNT(*) FROM etch_events", [], |row| row.get(0))
                .expect("event count");
            assert_eq!(events, 33);
        }
    }

    /// Документ среднего размера продолжает использовать фиксированный шаг без дополнительной записи в паузе.
    #[test]
    fn medium_files_keep_the_synchronous_schedule_and_do_not_queue_idle_snapshots() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = Server::open(dir.path(), None).expect("profile");
        let start = write(
            "create",
            Action::Create {
                document: checkpoint_document(1),
                project: None,
            },
        );
        server.write(Actor::Designer, &start).expect("create");
        for seq in 2..=32 {
            let mark = write(
                &format!("v{seq}"),
                Action::SaveVersion {
                    base: 0,
                    name: format!("V{seq}"),
                },
            );
            server.write(Actor::Designer, &mark).expect("save");
            assert!(server.checkpoint_candidate("demo").is_none());
            assert!(server.idle_checkpoint().is_none());
        }
        let db = rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("database");
        let last: i64 = db
            .query_row(
                "SELECT MAX(seq) FROM etch_events WHERE checkpoint IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .expect("synchronous checkpoint");
        assert_eq!(last, 32);
    }

    /// Число досок задаёт размер документа выше или ниже порога фоновой записи.
    fn checkpoint_document(boards: usize) -> Document {
        let mut data = Document::benchmark();
        data.id = "demo".into();
        data.pages[0].layers.truncate(boards);
        for board in &mut data.pages[0].layers {
            let Kind::Board { children } = &mut Arc::make_mut(board).kind else {
                panic!("board");
            };
            for layer in children {
                if let Kind::Text { text, .. } = &mut Arc::make_mut(layer).kind {
                    *text = "a".repeat(45_000);
                }
            }
        }
        data
    }

    /// Проверяем запись готового снимка поверх раннего события и резервный путь без фонового потока.
    #[test]
    fn deferred_snapshots_keep_the_tail_readable_before_and_after_a_late_result() {
        use super::storage::checkpoint::Prepared;
        let dir = tempfile::tempdir().expect("profile");
        let mut server = Server::open(dir.path(), None).expect("start");
        let create = write(
            "first",
            Action::Create {
                document: checkpoint_document(4),
                project: None,
            },
        );
        server
            .write(Actor::Designer, &create)
            .expect("large document");
        let save = |server: &mut Server, seq| {
            let key = format!("version-{seq}");
            let request = write(
                &key,
                Action::SaveVersion {
                    base: 0,
                    name: key.clone(),
                },
            );
            let receipt = server.write(Actor::Designer, &request).expect("save");
            assert_eq!(receipt.sequence, seq);
        };
        for seq in 2..=30 {
            save(&mut server, seq);
            if seq == 8 {
                assert!(server.idle_checkpoint().is_none());
            }
            if seq == 9 {
                let pending = server.idle_checkpoint().expect("after eight edits");
                assert_eq!(pending.sequence, 9);
            }
        }
        assert!(server.checkpoint_candidate("demo").is_none());
        save(&mut server, 31);
        let earlier = server
            .checkpoint_candidate("demo")
            .expect("background snapshot");
        save(&mut server, 32);
        let first = server.snapshot("demo").expect("after write");
        assert_eq!(
            server.store.at("demo", 32).expect("before compression"),
            *first
        );
        let ready = Prepared::new(&earlier).expect("prepare");
        ready.install(&mut server).expect("save earlier snapshot");
        assert_eq!(server.store.at("demo", 31).expect("snapshot"), *earlier);
        assert_eq!(
            server.store.at("demo", 32).expect("newer edit survives"),
            *first
        );
        drop(server);

        let mut server = Server::open(dir.path(), None).expect("restart");
        for seq in 33..=61 {
            save(&mut server, seq);
        }
        let late = server.checkpoint_candidate("demo").expect("next snapshot");
        save(&mut server, 62);
        save(&mut server, 63);
        let delayed = Prepared::new(&late).expect("late result");
        delayed.install(&mut server).expect("already covered");
        let expected = server.snapshot("demo").expect("latest");
        let db = rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("database");
        let sequences: String = db.query_row(
            "SELECT group_concat(seq,',' ORDER BY seq) FROM etch_events WHERE checkpoint IS NOT NULL", [],
            |row| row.get(0),
        ).expect("checkpoints");
        assert_eq!(sequences, "1,31,63");
        assert!(server.idle_checkpoint().is_none());
        drop(server);
        let mut server = Server::open(dir.path(), None).expect("reopen");
        assert_eq!(server.snapshot("demo").expect("all 63 events"), expected);
        for seq in 64..=82 {
            save(&mut server, seq);
        }
        let last = server.idle_checkpoint().expect("session with a tail of 19");
        Prepared::new(&last)
            .expect("snapshot")
            .install(&mut server)
            .expect("save");
        assert!(server.idle_checkpoint().is_none());
        assert_eq!(server.store.at("demo", 82).expect("latest session"), *last);
        let archive = dir.path().join("copy.etchbackup");
        assert_eq!(
            backup(dir.path(), None, &archive)
                .expect("readable history")
                .events,
            82
        );
    }

    /// На открытии нельзя достраивать документ поверх повреждённого снимка.
    #[test]
    fn reopening_rejects_lost_checkpoints_and_mismatched_identity_or_sequence() {
        for damage in [
            "UPDATE etch_events SET checkpoint=NULL WHERE seq=64",
            "UPDATE etch_events SET checkpoint=json_set(checkpoint,'$.document.id','other') WHERE seq=64",
            "UPDATE etch_events SET checkpoint=json_set(checkpoint,'$.sequence',63) WHERE seq=64",
        ] {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            let final_seq = if damage.contains("NULL") { 65 } else { 64 };
            for n in 2..=final_seq {
                let key = format!("version-{n}");
                let version = write(
                    &key,
                    Action::SaveVersion {
                        base: 0,
                        name: key.clone(),
                    },
                );
                server.write(Actor::Designer, &version).expect("version");
            }
            drop(server);
            let db = rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("database");
            assert_eq!(db.execute(damage, []).expect("damage"), 1);
            let mut server = Server::open(dir.path(), None).expect("catalog");
            assert!(server.snapshot("demo").is_err(), "{damage}");
            assert!(backup(dir.path(), None, &dir.path().join("copy.etchbackup")).is_err());
        }
    }

    /// Проверяем ссылки на сохранённые версии и на отменённые восстановления, даже если макеты равны.
    #[test]
    fn a_backup_rejects_rewrites_of_a_version_restore_and_its_undo() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        let mark = Action::SaveVersion {
            base: 0,
            name: "One".into(),
        };
        server
            .write(Actor::Designer, &write("mark", mark))
            .expect("version");
        let restore = Action::RestoreVersion {
            base: 0,
            version: 2,
        };
        server
            .write(Actor::Designer, &write("restore", restore))
            .expect("restore");
        let undo = Action::Undo {
            base: 1,
            revision: 1,
        };
        server
            .write(Actor::Designer, &write("undo", undo))
            .expect("undo");
        drop(server);
        let db = rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("database");
        for (seq, field) in [
            (3, "$.request.action.version"),
            (3, "$.update.event.Restored.previous"),
            (3, "$.update.event.Restored.change.sequence"),
            (4, "$.update.receipt.revision"),
            (4, "$.update.event.Restored.change.revision"),
            (4, "$.request.action.revision"),
        ] {
            let original: String = db
                .query_row("SELECT record FROM etch_events WHERE seq=?1", [seq], |r| {
                    r.get(0)
                })
                .expect("original");
            db.execute(
                "UPDATE etch_events SET record=json_set(record,?1,?2) WHERE seq=?3",
                rusqlite::params![field, i32::from(seq == 3), seq],
            )
            .expect("damage");
            let archive = dir.path().join("invalid.etchbackup");
            assert!(backup(dir.path(), None, &archive).is_err(), "{field}");
            assert!(!archive.exists());
            db.execute(
                "UPDATE etch_events SET record=?1 WHERE seq=?2",
                rusqlite::params![original, seq],
            )
            .expect("repair");
        }
        backup(dir.path(), None, &dir.path().join("valid.etchbackup")).expect("clean backup");
        // Согласованные между собой событие и снимок не могут перепрыгнуть ревизию.
        db.execute(
            "UPDATE etch_events SET record=json_set(record,
                '$.update.event.Restored.change.revision', 3, '$.update.receipt.revision', 3),
                checkpoint=json_set(checkpoint, '$.revision', 3, '$.history[1].revision', 3)
                WHERE seq=4",
            [],
        )
        .expect("revision gap");
        assert!(backup(dir.path(), None, &dir.path().join("gap.etchbackup")).is_err());
    }

    /// Чтение по ключу запроса должно сверить номер даже без попытки применить событие.
    #[test]
    fn status_rejects_an_acknowledgement_for_another_sequence() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        server.write(Actor::Agent, &movement()).expect("edit");
        let db = rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("database");
        db.execute("UPDATE etch_events SET record=json_set(record, '$.update.receipt.sequence', 1) WHERE seq=2", [])
            .expect("damage");
        let status = Request::Status {
            document: "demo".into(),
            key: "move".into(),
        };
        assert!(server.handle(Actor::Agent, 1, status).is_err());
    }

    /// По повреждённому индексу статус чужой операции не возвращается.
    #[test]
    fn a_mismatched_retry_index_never_acknowledges_someone_elses_edit() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        server.write(Actor::Agent, &movement()).expect("edit");
        let db = rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("database");
        db.execute("UPDATE etch_events SET author='Designer' WHERE seq=2", [])
            .expect("damage");
        assert!(server.write(Actor::Designer, &movement()).is_err());
        assert!(server.store.get("demo", 2).is_err());
        let status = Request::Status {
            document: "demo".into(),
            key: "move".into(),
        };
        assert!(server.handle(Actor::Designer, 1, status).is_err());
    }

    /// Пропущенная запись в конце диапазона так же опасна, как разрыв внутри него.
    #[test]
    fn replay_and_incremental_reads_require_the_complete_requested_journal_range() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        server.write(Actor::Agent, &movement()).expect("first");
        let before = server.snapshot("demo").expect("state");
        let save = Action::SaveVersion {
            base: 1,
            name: "One".into(),
        };
        server
            .write(Actor::Designer, &write("save", save))
            .expect("second");
        let last = server.snapshot("demo").expect("last");
        let capacity = &server.capacity;
        let store = &mut server.store;
        assert_eq!(store.at("demo", 2).expect("earlier"), *before);
        assert_eq!(store.at("demo", 3).expect("latest"), *last);
        let updates = store
            .updates("demo", 1, 3, capacity)
            .expect("read")
            .expect("updates");
        assert_eq!(
            updates
                .iter()
                .map(|u| u.receipt.sequence)
                .collect::<Vec<_>>(),
            [2, 3]
        );
        assert!(
            store
                .updates("demo", 3, 3, capacity)
                .expect("no changes")
                .expect("empty")
                .is_empty()
        );
        assert!(store.at("demo", 4).is_err());
        assert!(store.updates("demo", 1, 4, capacity).is_err());

        let db = rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("database");
        db.execute("UPDATE etch_events SET retry_key='other' WHERE seq=2", [])
            .expect("damage");
        assert!(store.at("demo", 3).is_err());
        assert!(store.updates("demo", 1, 3, capacity).is_err());
        db.execute("DELETE FROM etch_events WHERE seq=2", [])
            .expect("gap");
        assert!(store.at("demo", 3).is_err());
        assert!(store.updates("demo", 1, 3, capacity).is_err());
    }

    /// Повреждение старых записей блокирует новый архив, предыдущая копия остаётся доступной.
    #[test]
    fn damaged_history_before_the_last_checkpoint_cannot_be_sealed_as_a_valid_backup() {
        for damage in [
            "UPDATE etch_events SET record='{' WHERE seq=2",
            "UPDATE etch_events SET record=json_set(record, '$.update.receipt.sequence', 0) WHERE seq=2",
            "UPDATE etch_events SET record=json_set(record, '$.request.document', 'other') WHERE seq=2",
            "UPDATE etch_events SET record=json_set(record, '$.update.receipt.document', 'other') WHERE seq=2",
            "UPDATE etch_events SET record=json_set(record, '$.update.receipt.revision', 1) WHERE seq=1",
            "UPDATE etch_events SET record=json_set(record, '$.update.event', 'Created') WHERE seq=2",
            "UPDATE etch_events SET record=json_set(record, '$.update.event', 'Invalid') WHERE seq=1",
            "UPDATE etch_events SET checkpoint=(SELECT checkpoint FROM etch_events WHERE seq=1) WHERE seq=32",
            "UPDATE etch_events SET checkpoint=json_set(checkpoint, '$.document.name', 'Other') WHERE seq=32",
            "UPDATE etch_events SET checkpoint=NULL WHERE seq=32",
            "UPDATE etch_events SET checkpoint='{' WHERE seq=1",
            "UPDATE etch_events SET retry_key='other' WHERE seq=2",
            "UPDATE etch_events SET author='other' WHERE seq=2",
            "UPDATE etch_events SET record=(SELECT record FROM etch_events WHERE seq=3) WHERE seq=2",
            "UPDATE etch_events SET checkpoint=(SELECT checkpoint FROM etch_events WHERE seq=32) WHERE seq=1",
        ] {
            let dir = tempfile::tempdir().expect("profile");
            let mut server = create(dir.path());
            add_and_move_past_checkpoint(&mut server);
            drop(server);
            let db = rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("open");
            let original = dir.path().join("valid.etchbackup");
            backup(dir.path(), None, &original).expect("valid backup");
            assert_eq!(db.execute(damage, []).expect("damage old history"), 1);
            let archive = dir.path().join("invalid.etchbackup");
            assert!(backup(dir.path(), None, &archive).is_err(), "{damage}");
            assert!(!archive.exists());
            let clean = tempfile::tempdir().expect("clean profile");
            restore_backup(clean.path(), None, &original).expect("restore previous backup");
        }
    }

    #[test]
    fn reopens_a_checkpoint_and_its_tail_and_can_undo_an_older_edit() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        server
            .write(Actor::Agent, &movement())
            .expect("first movement");
        for base in 1..36 {
            let input = write(
                &format!("step-{base}"),
                Action::Edit {
                    base,
                    label: "Move neighbor".into(),
                    operations: vec![Operation::Move {
                        id: "b".into(),
                        dx: 1.,
                        dy: 0.,
                    }],
                },
            );
            server
                .write(Actor::Designer, &input)
                .expect("advance history");
        }
        let expected = server.snapshot("demo").expect("state");
        drop(server);
        let mut server = Server::open(dir.path(), None).expect("restart");
        assert_eq!(server.snapshot("demo").expect("recovered"), expected);
        assert_eq!(
            server
                .write(Actor::Agent, &movement())
                .expect("retry")
                .revision,
            1
        );
        server
            .write(
                Actor::Designer,
                &write(
                    "undo-old",
                    Action::Undo {
                        base: 36,
                        revision: 1,
                    },
                ),
            )
            .expect("undo");
        let state = server.snapshot("demo").expect("after");
        assert_eq!(state.document.layer("a").expect("a").bounds.x, 8.);
        assert_eq!(state.document.layer("b").expect("b").bounds.x, 215.);
    }

    #[test]
    fn presence_expires_does_not_notify_document_watchers_and_never_retargets_undone_deletions() {
        use etch_core::{
            protocol::{Participant, Pointer},
            team::Management,
        };
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        let pointer = || {
            Some(Pointer {
                document: "demo".into(),
                page: "one".into(),
                position: Some((-5., 8.)),
            })
        };
        assert!(
            server
                .handle(Actor::Designer, 1, Request::Presence(pointer()))
                .is_err()
        );
        for operation in [
            Management::Init {
                name: "Team".into(),
            },
            Management::Project {
                id: "cards".into(),
                name: "Cards".into(),
            },
            Management::Move {
                document: "demo".into(),
                project: "cards".into(),
            },
        ] {
            server
                .handle(Actor::Designer, 1, Request::Manage(operation))
                .expect("setup");
        }
        let watched = server.cursor;
        let now = Instant::now();
        assert!(matches!(
            server.presence(1, pointer(), now),
            Ok(Reply::Presence(None))
        ));
        for (session, layers) in [(1, vec!["a".into(), "b".into()]), (2, Vec::new())] {
            let selection = Selection {
                document: "demo".into(),
                page: "one".into(),
                layers,
            };
            server
                .handle(Actor::Designer, session, Request::Select(selection))
                .expect("select");
            server
                .presence(session, pointer(), now)
                .expect("participate");
        }
        let peers = |server: &mut Server, at| -> Vec<Participant> {
            let Reply::Presence(Some(others)) = server.presence(2, pointer(), at).expect("pulse")
            else {
                panic!("joined window");
            };
            others
        };
        assert_eq!(peers(&mut server, now)[0].layers, ["a", "b"]);
        let mut invalid = pointer().expect("pointer");
        invalid.position = Some((f32::NAN, 1.));
        assert!(server.presence(1, Some(invalid), now).is_err());
        assert_eq!(server.cursor, watched);
        let remove = write(
            "remove",
            Action::Edit {
                base: 0,
                label: "Delete".into(),
                operations: vec![Operation::Delete { id: "a".into() }],
            },
        );
        server.write(Actor::Designer, &remove).expect("delete");
        assert_eq!(peers(&mut server, now)[0].layers, ["b"]);
        server
            .write(
                Actor::Designer,
                &write(
                    "undo",
                    Action::Undo {
                        base: 1,
                        revision: 1,
                    },
                ),
            )
            .expect("restore");
        assert_eq!(peers(&mut server, now)[0].layers, ["b"]);
        assert_eq!(peers(&mut server, now + Duration::from_secs(3)).len(), 0);
    }

    #[test]
    fn selections_belong_to_an_open_page_and_cannot_retarget_deleted_layers() {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        let select = |id: &str| {
            Request::Select(Selection {
                document: "demo".into(),
                page: "one".into(),
                layers: vec![id.into()],
            })
        };
        assert!(
            server
                .handle(Actor::Designer, 1, select("unknown"))
                .is_err()
        );
        assert!(server.handle(Actor::Designer, 1, select("a")).is_ok());
        let remove = write(
            "remove",
            Action::Edit {
                base: 0,
                label: "Delete".into(),
                operations: vec![Operation::Delete { id: "a".into() }],
            },
        );
        server.write(Actor::Designer, &remove).expect("delete");
        let query = Request::Selections {
            document: "demo".into(),
        };
        let Reply::Selections(items) = server.handle(Actor::Agent, 2, query).expect("selection")
        else {
            panic!("missing selections");
        };
        assert!(items.iter().all(|s| s.layers.is_empty()));
        assert!(
            server
                .write(Actor::Agent, &movement())
                .expect_err("stale edit")
                .contains("conflict")
        );
        let mut retry = movement();
        let Action::Edit { base, .. } = &mut retry.action else {
            panic!("edit");
        };
        *base = 1;
        assert!(server.write(Actor::Agent, &retry).is_err());
        let snapshot = server.snapshot("demo").expect("state");
        assert_eq!(snapshot.revision, 1);
        assert_eq!(
            snapshot
                .document
                .layer("b")
                .expect("unrelated namesake")
                .bounds
                .x,
            180.
        );
    }

    #[test]
    fn unrecognized_database_version_rejects_opening_without_creating_an_event_log() {
        let dir = tempfile::tempdir().expect("profile");
        let path = dir.path().join("etch.sqlite3");
        let conn = rusqlite::Connection::open(&path).expect("create");
        conn.execute_batch("CREATE TABLE etch_schema(version INTEGER PRIMARY KEY); INSERT INTO etch_schema VALUES(99);").expect("version");
        assert!(
            matches!(Server::open(dir.path(),None),Err(message) if message.contains("unsupported"))
        );
        assert!(!conn.table_exists(None, "etch_events").expect("inspect"));
        assert_eq!(
            conn.query_row("SELECT version FROM etch_schema", [], |row| row
                .get::<_, i64>(0))
                .expect("read"),
            99
        );
    }

    #[test]
    fn commits_once_per_author_and_key_even_after_reopening_and_rejects_stale_or_unauthorized_writes()
     {
        let dir = tempfile::tempdir().expect("profile");
        let mut server = create(dir.path());
        let request = movement();
        let receipt = server.write(Actor::Agent, &request).expect("move");
        assert_eq!(receipt.revision, 1);
        drop(server);
        let mut server = Server::open(dir.path(), None).expect("reopen");
        assert_eq!(
            server.write(Actor::Agent, &request).expect("retry"),
            receipt
        );
        assert!(
            server
                .write(Actor::Designer, &request)
                .expect_err("stale")
                .contains("conflict")
        );
        let recolor = write(
            "move",
            Action::Edit {
                base: 1,
                label: "Color".into(),
                operations: vec![Operation::set(
                    "b".into(),
                    Properties {
                        fill: Some("#123456".into()),
                        ..Properties::default()
                    },
                )],
            },
        );
        assert!(
            server
                .write(Actor::Agent, &recolor)
                .expect_err("different intent")
                .contains("key")
        );
        assert!(
            server
                .write(Actor::Viewer, &recolor)
                .expect_err("no access")
                .contains("forbidden")
        );
        let state = server.snapshot("demo").expect("state");
        assert_eq!(state.history.len(), 1);
        assert_eq!(state.document.layer("a").expect("a").bounds.x, 32.0);
        server
            .write(Actor::Designer, &recolor)
            .expect("independent property");
        server
            .write(
                Actor::Designer,
                &write(
                    "undo",
                    Action::Undo {
                        base: 2,
                        revision: 1,
                    },
                ),
            )
            .expect("undo agent");
        drop(server);
        let state = Server::open(dir.path(), None)
            .expect("restart")
            .snapshot("demo")
            .expect("read");
        assert_eq!(state.revision, 3);
        assert_eq!(state.history.len(), 3);
        assert_eq!(state.document.layer("a").expect("a").bounds.x, 8.0);
        assert_eq!(state.document.layer("b").expect("b").fill, "#123456");
    }
}
