use super::{Destination, Shared};
use crate::{Server, storage::Store, storage_error, team::Session};
use etch_core::protocol::Request;
use std::{
    path::Path,
    sync::{Mutex, MutexGuard},
};

pub(super) type Reader = Mutex<Box<dyn Fn() -> Result<Store, String> + Send>>;

pub(super) fn reader(
    profile: &Path,
    postgres: Option<&str>,
    database: Option<&Destination>,
) -> Option<Reader> {
    // A failover connection could resolve to an entirely different journal.
    if database.is_some_and(|db| db.hosts.len() > 1 || db.addresses.len() > 1 || db.ports.len() > 1)
    {
        return None;
    }
    let path = profile.to_owned();
    let url = postgres.map(str::to_owned);
    Some(Mutex::new(Box::new(move || {
        Store::reader(&path, url.as_deref()).map_err(storage_error)
    })))
}

// Check the live ticket and its scope before starting or publishing an uncached read.
// The reply itself still uses Server::handle, including its current project visibility.
fn cold<'a>(
    state: &mut Server,
    access: &Session,
    request: &'a Request,
) -> Result<Option<(&'a str, u64)>, String> {
    let (document, after) = match request {
        Request::Read { document, after } => (document, *after),
        Request::Select(selection) if matches!(state.page_index(selection), Ok(None)) => {
            (&selection.document, None)
        }
        _ => return Ok(None),
    };
    let Some(entry) = state
        .documents
        .get(document)
        .filter(|entry| entry.snapshot.is_none() && entry.delta_start(after).is_none())
    else {
        return Ok(None);
    };
    let sequence = entry.header.sequence;
    state.verify_session(access)?;
    let actor = if let Session::Application(key) = access {
        state.registry.accounts.application(key, Some(request))?
    } else {
        state.registry.identity(access)?
    };
    state.registry.authorize(&actor, request)?;
    Ok(Some((document, sequence)))
}

impl Shared {
    pub(super) fn lock(&self) -> Result<MutexGuard<'_, Server>, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "service unavailable".to_owned())?;
        // После обрыва неизвестно, дошёл ли COMMIT. Заново захватываем блокировку
        // владельца и читаем журнал до проверки квитанции и прав текущего сеанса.
        if let Store::Postgres(client) = &state.store
            && client.is_closed()
            && let Some((profile, url)) = &self.reconnect
            && self.reader.is_some()
        {
            let mut restored = Server::open(profile, Some(url))?;
            if !state.documents.keys().all(|id| {
                restored.documents.get(id).is_some_and(|entry| {
                    entry.header.sequence >= state.documents[id].header.sequence
                })
            }) {
                return Err("PostgreSQL journal is missing confirmed writes".into());
            }
            restored.cursor = state.cursor.wrapping_add(1);
            *state = restored;
            self.changed.notify_all();
        }
        Ok(state)
    }

    pub(super) fn ready(
        &self,
        access: &Session,
        request: &Request,
    ) -> Result<MutexGuard<'_, Server>, String> {
        let mut state = self.lock()?;
        let Some(reader) = &self.reader else {
            return Ok(state);
        };
        if cold(&mut state, access, request)?.is_none() {
            return Ok(state);
        }
        drop(state);

        // Only one replay can allocate a large temporary tree. Never wait for
        // this gate while holding state, even for two readers of the same file.
        let open = reader.lock().map_err(|_| "recovery unavailable")?;
        let mut state = self.lock()?;
        let Some((id, sequence)) = cold(&mut state, access, request)? else {
            return Ok(state);
        };
        // Keep the last working document available if replay fails.
        let expired = state.take_idle(std::time::Instant::now());
        drop(state);
        drop(expired);

        let snapshot = match open() {
            Ok(mut journal) => journal.at(id, sequence).map_err(storage_error),
            Err(error) => {
                // A database can have only one available connection. Preserve
                // the normal read on the writer and surface its errors to the client.
                eprintln!("Etch: using the primary connection for recovery: {error}");
                return self.lock();
            }
        };
        let mut state = self.lock()?;
        if cold(&mut state, access, request)? != Some((id, sequence)) {
            // A writer may have installed a newer version while we replayed.
            drop(state);
            drop(snapshot);
            return self.lock();
        }
        let Server {
            store, documents, ..
        } = &mut *state;
        documents
            .get_mut(id)
            .ok_or("missing document")?
            .install(store, snapshot?)
            .map_err(storage_error)?;
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use etch_core::{
        edit::Operation,
        protocol::{Action, Actor, ProjectLocation, Reply, Write},
        team::{Access, Management, Member, Scope},
    };
    use std::{
        sync::{Condvar, mpsc},
        thread,
        time::Duration,
    };

    const OWNER: Session = Session::Local(Actor::Designer);
    const WAIT: Duration = Duration::from_secs(3);

    fn read(id: &str) -> Request {
        Request::Read {
            document: id.into(),
            after: None,
        }
    }

    fn rename(id: &str) -> Request {
        Request::Write(Write {
            document: id.into(),
            key: "rename".into(),
            action: Action::Edit {
                base: 0,
                label: "Rename".into(),
                operations: vec![Operation::Rename {
                    name: "New title".into(),
                }],
            },
        })
    }

    // Pause a genuine read transaction after it sees the committed database,
    // before replay. A concurrent write must work despite this open transaction.
    fn paused(path: &Path) -> (Shared, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let mut server = Server::open(path, None).expect("start");
        for id in ["large", "hot"] {
            let mut document = crate::studio();
            document.id = id.into();
            let request = Write {
                document: id.into(),
                key: "create".into(),
                action: Action::Create {
                    document,
                    project: None,
                },
            };
            server.write(Actor::Designer, &request).expect("create");
        }
        drop(server);
        let mut server = Server::open(path, None).expect("existing catalog");
        server
            .handle(Actor::Designer, 2, read("hot"))
            .expect("open second document");
        let (ready, started) = mpsc::channel();
        let (release, finish) = mpsc::channel();
        let open = reader(path, None, None)
            .expect("secondary connection")
            .into_inner()
            .unwrap_or_else(|_| panic!("reader poisoned"));
        let reader: Reader = Mutex::new(Box::new(move || {
            let journal = open()?;
            ready.send(()).expect("observer");
            finish
                .recv_timeout(WAIT)
                .expect("another request could not finish while loading");
            Ok(journal)
        }));
        let service = Shared {
            state: std::sync::Arc::new(Mutex::new(server)),
            checkpoints: None,
            changed: Condvar::new(),
            reader: Some(reader),
            reconnect: None,
            replies: etch_core::transport::LocalReplies::default(),
        };
        (service, started, release)
    }

    #[test]
    fn opening_the_same_document_twice_allows_other_clients_to_list_and_write() {
        let dir = tempfile::tempdir().expect("profile");
        let (service, started, release) = paused(dir.path());
        thread::scope(|scope| {
            let first = scope.spawn(|| service.handle(&OWNER, 1, read("large")));
            started.recv_timeout(WAIT).expect("cold read began");
            let second = scope.spawn(|| service.handle(&OWNER, 3, read("large")));
            let catalog = service.handle(&OWNER, 2, Request::List);
            assert!(matches!(catalog, Ok(Reply::Catalog(rows)) if rows.len() == 2));
            let changed = service.handle(&OWNER, 2, rename("hot"));
            assert!(matches!(changed, Ok(Reply::Committed(receipt)) if receipt.revision == 1));
            release.send(()).expect("resume replay");
            for response in [first, second] {
                assert!(matches!(
                    response.join().expect("open"),
                    Ok(Reply::Snapshot(snapshot, _)) if snapshot.revision == 0
                ));
            }
            assert!(matches!(started.try_recv(), Err(mpsc::TryRecvError::Empty)));
        });
        drop(service);
        let mut reopened = Server::open(dir.path(), None).expect("restart");
        assert!(matches!(
            reopened.handle(Actor::Designer, 2, read("hot")),
            Ok(Reply::Snapshot(state, _)) if state.revision == 1 && state.document.name == "New title"
        ));
    }

    #[test]
    fn a_newer_commit_wins_over_the_snapshot_in_an_older_read_transaction() {
        let dir = tempfile::tempdir().expect("profile");
        let (service, started, release) = paused(dir.path());
        thread::scope(|scope| {
            let pending = scope.spawn(|| service.handle(&OWNER, 1, read("large")));
            started.recv_timeout(WAIT).expect("cold read began");
            assert!(matches!(
                service.handle(&OWNER, 2, rename("large")),
                Ok(Reply::Committed(_))
            ));
            release.send(()).expect("resume outstanding read");
            let result = pending.join().expect("read");
            assert!(matches!(
                result,
                Ok(Reply::Snapshot(state, _)) if state.revision == 1 && state.document.name == "New title"
            ));
            assert!(matches!(
                service.handle(&OWNER, 2, Request::List),
                Ok(Reply::Catalog(rows)) if rows.iter().any(|entry| {
                    entry.id == "large" && entry.name == "New title" && entry.revision == 1
                })
            ));
        });
    }

    #[test]
    fn a_connection_limit_keeps_the_primary_read_available() {
        let dir = tempfile::tempdir().expect("profile");
        let (mut service, _, _) = paused(dir.path());
        service.reader = Some(Mutex::new(Box::new(|| Err("connection limit".into()))));
        assert!(matches!(
            service.handle(&OWNER, 1, read("large")),
            Ok(Reply::Snapshot(state, _)) if state.document.id == "large"
        ));
    }

    #[test]
    fn damaged_data_is_reported_without_caching_an_error_or_blocking_another_document() {
        let dir = tempfile::tempdir().expect("profile");
        let (service, started, release) = paused(dir.path());
        let db = rusqlite::Connection::open(dir.path().join("etch.sqlite3")).expect("database");
        let saved: String = db
            .query_row(
                "SELECT checkpoint FROM etch_events WHERE document='large' AND seq=1",
                [],
                |row| row.get(0),
            )
            .expect("saved checkpoint");
        let update = "UPDATE etch_events SET checkpoint=?1 WHERE document='large' AND seq=1";
        db.execute(update, ["not a checkpoint"]).expect("damage");
        release.send(()).expect("allow replay");
        assert!(matches!(
            service.handle(&OWNER, 1, read("large")),
            Err(error) if error.contains("Etch storage")
        ));
        started.try_recv().expect("first recovery");
        assert!(matches!(
            service.handle(&OWNER, 2, read("hot")),
            Ok(Reply::Snapshot(_, _))
        ));
        db.execute(update, [saved]).expect("repair");
        release.send(()).expect("allow retry");
        assert!(matches!(
            service.handle(&OWNER, 1, read("large")),
            Ok(Reply::Snapshot(state, _)) if state.document.id == "large"
        ));
        started
            .try_recv()
            .expect("retried with a fresh transaction");
    }

    fn invite(service: &Shared, scope: Scope) -> Session {
        let guest = Session::Guest {
            id: "viewer".into(),
            ceiling: Actor::Viewer,
            verifier: [7; 32],
        };
        for change in [
            Management::Init {
                name: "Studio".into(),
            },
            Management::Project {
                id: "project".into(),
                name: "Project".into(),
            },
            Management::Move {
                document: "large".into(),
                project: "project".into(),
            },
            Management::Invite {
                access: Access {
                    member: Member {
                        id: "viewer".into(),
                        name: "Viewer".into(),
                    },
                    role: Actor::Viewer,
                    scope,
                },
                verifier: [7; 32],
            },
        ] {
            service
                .handle(&OWNER, 1, Request::Manage(change))
                .expect("grant access");
        }
        guest
    }

    #[test]
    fn losing_inspection_rights_during_replay_hides_the_project_name() {
        let dir = tempfile::tempdir().expect("profile");
        let (service, started, release) = paused(dir.path());
        let guest = invite(&service, Scope::Project("project".into()));
        thread::scope(|scope| {
            let pending = scope.spawn(|| service.handle(&guest, 2, read("large")));
            started.recv_timeout(WAIT).expect("cold read began");
            let role = Management::Role {
                id: "viewer".into(),
                role: Actor::Spectator,
            };
            service
                .handle(&OWNER, 1, Request::Manage(role))
                .expect("restrict");
            release.send(()).expect("resume");
            assert!(matches!(
                pending.join().expect("read"),
                Ok(Reply::Snapshot(_, ProjectLocation::Shared))
            ));
        });
    }

    #[test]
    fn revocation_during_replay_prevents_the_response_and_any_later_open() {
        let dir = tempfile::tempdir().expect("profile");
        let (service, started, release) = paused(dir.path());
        let guest = invite(&service, Scope::Document("large".into()));
        thread::scope(|scope| {
            let pending = scope.spawn(|| service.handle(&guest, 2, read("large")));
            started.recv_timeout(WAIT).expect("cold read began");
            service
                .handle(
                    &OWNER,
                    1,
                    Request::Manage(Management::Revoke {
                        id: "viewer".into(),
                    }),
                )
                .expect("revoke");
            release.send(()).expect("resume");
            let result = pending.join().expect("read");
            assert!(matches!(result, Err(error) if error.contains("forbidden")));
        });
        assert!(matches!(
            service.handle(&guest, 2, read("large")),
            Err(error) if error.contains("forbidden")
        ));
        assert!(matches!(started.try_recv(), Err(mpsc::TryRecvError::Empty)));
    }
}
