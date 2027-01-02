//! A team host and guest profiles are separate processes, including on one machine.
#[path = "support/profile.rs"]
mod profile;
use etch_core::{
    edit::{Operation, Properties},
    protocol::{Action, Actor, Write},
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Host {
    home: PathBuf,
    child: Child,
    port: u16,
}

fn etch(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_etch"));
    command
        .env_remove("ETCH_DATABASE_URL")
        .arg("--profile")
        .arg(home);
    command
}

impl Host {
    fn new(home: PathBuf) -> Self {
        profile::prepare(&home);
        Self::start(home, 0)
    }

    fn start(home: PathBuf, port: u16) -> Self {
        let mut child = etch(&home)
            .args(["host", "--port", &port.to_string()])
            .stdout(Stdio::null())
            .spawn()
            .expect("start host");
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(
                child.try_wait().expect("status").is_none(),
                "host exited before listening"
            );
            if let Some(port) = std::fs::read(home.join("service.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .and_then(|v| v["port"].as_u64())
                .and_then(|n| u16::try_from(n).ok())
                && std::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).is_ok()
            {
                return Self { home, child, port };
            }
            assert!(Instant::now() < until, "timed out waiting for Etch");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn team(&self, args: &[&str]) -> Value {
        let result = etch(&self.home)
            .arg("team")
            .args(args)
            .output()
            .expect("team command");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice(&result.stdout).expect("team response")
    }

    fn invite(&self, fixtures: &Path, name: &str, role: &str) -> (PathBuf, String) {
        let home = fixtures.join(name);
        let file = fixtures.join(format!("{name}.invitation"));
        let account = self.team(&[
            "invite",
            "design",
            role,
            name,
            file.to_str().expect("guest file"),
        ]);
        let result = etch(&home).arg("join").arg(&file).output().expect("join");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        (home, account["id"].as_str().expect("member ID").to_owned())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if self.child.try_wait().expect("host status").is_none() {
            self.child.kill().expect("stop disposable host");
        }
        self.child.wait().expect("reap");
    }
}

#[test]
fn parallel_auto_start_replaces_a_stale_endpoint_and_preserves_both_writers() {
    use std::{
        fs,
        net::{Ipv4Addr, TcpListener},
    };
    let dir = tempfile::tempdir().expect("profile");
    let profile = dir.path();
    let host = Host::new(profile.to_owned());
    host.team(&["init", "Studio"]);
    drop(host);
    let path = profile.join("service.json");
    let mut stale: Value =
        serde_json::from_slice(&fs::read(&path).expect("crash marker")).expect("endpoint");
    let old = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("unused old port");
    old.set_nonblocking(true).expect("nonblocking probe");
    stale["version"] = (etch_core::protocol::VERSION - 1).into();
    stale["port"] = old.local_addr().expect("loopback").port().into();
    fs::write(&path, serde_json::to_vec(&stale).expect("stale endpoint")).expect("old profile");

    let children = ["alpha", "beta"].map(|project| {
        etch(profile)
            .args(["team", "project", project, project])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("launch client")
    });
    let teams = children.map(|child| {
        let response = child.wait_with_output().expect("client");
        assert!(
            response.status.success(),
            "{}",
            String::from_utf8_lossy(&response.stderr)
        );
        serde_json::from_slice::<Value>(&response.stdout).expect("team")
    });
    assert!(teams.iter().any(|team| {
        team["projects"]["alpha"] == "alpha" && team["projects"]["beta"] == "beta"
    }));
    assert!(matches!(
        old.accept(),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
    ));
    let until = Instant::now() + Duration::from_secs(10);
    while path.exists() {
        assert!(
            Instant::now() < until,
            "auto service should stop when both clients leave"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let fresh = Host::start(profile.to_owned(), 0);
    let current = fresh.team(&["list"]);
    assert_eq!(
        current["projects"],
        serde_json::json!({"alpha":"alpha","beta":"beta"})
    );
}

#[test]
fn an_incompatible_running_server_is_not_replaced_and_a_failed_launch_reports_its_exit() {
    use std::fs;
    let dir = tempfile::tempdir().expect("profile");
    let host = Host::new(dir.path().join("live"));
    let path = host.home.join("service.json");
    let original = fs::read(&path).expect("endpoint");
    let mut old: Value = serde_json::from_slice(&original).expect("description");
    old["version"] = (etch_core::protocol::VERSION - 1).into();
    fs::write(&path, serde_json::to_vec(&old).expect("older service")).expect("publish");
    let reply = etch(&host.home)
        .args(["team", "list"])
        .output()
        .expect("client");
    assert!(!reply.status.success());
    assert!(String::from_utf8_lossy(&reply.stderr).contains("incompatible Etch service"));
    fs::write(path, original).expect("restore test endpoint");
    host.team(&["init", "Original"]);
    let broken = dir.path().join("broken");
    fs::create_dir_all(broken.join("etch.sqlite3")).expect("unopenable database");
    let reply = etch(&broken)
        .args(["team", "list"])
        .output()
        .expect("client");
    assert!(!reply.status.success());
    let error = String::from_utf8_lossy(&reply.stderr);
    assert!(error.contains("stopped during startup"), "{error}");
}

fn edit(base: u64, id: &str) -> Write {
    Write {
        key: "same-key".into(),
        document: "studio".into(),
        action: Action::Edit {
            base,
            label: "Nudge".into(),
            operations: vec![Operation::Move {
                id: id.into(),
                dx: 5.,
                dy: 0.,
            }],
        },
    }
}

#[test]
fn a_project_move_reaches_an_idle_client_without_changing_the_document_or_its_versions() {
    use etch_core::protocol::{ProjectLocation, Reply, Request};
    use std::sync::Arc;

    let dir = tempfile::tempdir().expect("profile");
    let host = Host::new(dir.path().join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Витрина"]);
    host.team(&["project", "archive", "Архив"]);
    let mut owner = etch_server::connect(host.home.clone(), Actor::Designer).expect("owner");
    let (mut current, location) = owner.read_with_location("studio").expect("draft");
    assert_eq!(location, ProjectLocation::Drafts);
    let catalog_location = |client: &mut etch_client::Client| {
        let rows = client.list().expect("catalog");
        let row = rows.iter().find(|row| row.id == "studio").expect("studio");
        serde_json::to_value(row).expect("summary")["location"].clone()
    };
    assert_eq!(catalog_location(&mut owner), "drafts");
    let initial = Arc::clone(&current);
    host.team(&["move", "studio", "design"]);
    assert_eq!(
        catalog_location(&mut owner),
        serde_json::json!({"named":"Витрина"})
    );
    assert_eq!(
        owner
            .sync_with_location(&mut current)
            .expect("project move"),
        (false, ProjectLocation::Named("Витрина".into()))
    );
    assert!(Arc::ptr_eq(&current, &initial));
    let write = |key: &str, action| Write {
        key: key.into(),
        document: "studio".into(),
        action,
    };
    let saved = owner
        .write(write(
            "version",
            Action::SaveVersion {
                base: current.revision,
                name: "First".into(),
            },
        ))
        .expect("saved");
    owner
        .write(edit(saved.revision, "a"))
        .expect("later change");
    assert_eq!(
        owner.sync_with_location(&mut current).expect("updates"),
        (true, ProjectLocation::Named("Витрина".into()))
    );
    host.team(&["move", "studio", "archive"]);
    let version = saved.sequence;
    assert_eq!(
        catalog_location(&mut owner),
        serde_json::json!({"named":"Архив"})
    );
    let request = Request::Version {
        document: "studio".into(),
        version,
    };
    let archive = ProjectLocation::Named("Архив".into());
    assert!(
        matches!(owner.request(request), Ok(Reply::Snapshot(_, location)) if location == archive)
    );
    owner
        .write(write(
            "restore",
            Action::RestoreVersion {
                base: current.revision,
                version,
            },
        ))
        .expect("restore");
    assert_eq!(
        owner
            .sync_with_location(&mut current)
            .expect("restored snapshot"),
        (true, archive.clone())
    );
    assert_eq!(current.document, initial.document);
    let reopened = etch_server::connect(host.home.clone(), Actor::Designer)
        .expect("reconnect")
        .read_with_location("studio")
        .expect("reopen");
    assert_eq!(reopened, (current, archive));
}

#[test]
fn presence_is_local_to_a_project_page_and_uses_the_connected_identity() {
    use etch_client::Client;
    use etch_core::protocol::{Participant, Pointer, Reply, Request, Selection};

    fn select(client: &mut Client, page: &str, ids: &[&str]) {
        let selection = Selection {
            document: "studio".into(),
            page: page.into(),
            layers: ids.iter().map(|id| (*id).into()).collect(),
        };
        assert!(matches!(
            client.request(Request::Select(selection)),
            Ok(Reply::Selected)
        ));
    }

    fn poll(client: &mut Client, page: &str) -> Vec<Participant> {
        let request = Request::Presence(Some(Pointer {
            document: "studio".into(),
            page: page.into(),
            position: Some((85.25, -12.)),
        }));
        let Reply::Presence(Some(others)) = client.request(request).expect("presence") else {
            panic!("expected a registered window");
        };
        others
    }

    let dir = tempfile::tempdir().expect("profile");
    let path = dir.path();
    let host = Host::new(path.join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Design"]);
    host.team(&["move", "studio", "design"]);
    let mut owner = etch_server::connect(host.home.clone(), Actor::Designer).expect("owner");
    let (anna, id) = host.invite(path, "Anna", "designer");
    let mut peer = etch_server::connect(anna, Actor::Designer).expect("editor");
    let initial = owner.read("studio").expect("state");
    let first = &initial.document.pages[0].id;
    select(&mut owner, "sample", &["b"]);
    assert_eq!(poll(&mut owner, "sample").len(), 0);
    select(&mut peer, first, &[]);
    assert_eq!(poll(&mut peer, first).len(), 0);
    assert_eq!(poll(&mut owner, "sample").len(), 0);
    select(&mut peer, "sample", &["a"]);
    let others = poll(&mut peer, "sample");
    assert_eq!(others.len(), 1);
    assert_eq!(others[0].name, "Дизайнер");
    assert_eq!(others[0].layers, ["b"]);
    let others = poll(&mut owner, "sample");
    assert_eq!(others.len(), 1);
    assert_eq!(others[0].name, "Anna");
    assert_eq!(others[0].layers, ["a"]);
    assert_eq!(others[0].position, Some((85.25, -12.)));
    assert_eq!(owner.read("studio").expect("no edits"), initial);
    let Reply::Selections(legacy) = owner
        .request(Request::Selections {
            document: "studio".into(),
        })
        .expect("MCP")
    else {
        panic!("selections");
    };
    assert_eq!(legacy.len(), 2);
    assert!(
        !serde_json::to_string(&legacy)
            .expect("MCP JSON")
            .contains("Anna")
    );
    peer.request(Request::Presence(None)).expect("preview");
    assert_eq!(poll(&mut owner, "sample").len(), 0);
    assert_eq!(poll(&mut peer, "sample").len(), 1);
    host.team(&["role", &id, "spectator"]);
    assert_eq!(poll(&mut owner, "sample").len(), 0);
    host.team(&["revoke", &id]);
    assert!(
        peer.request(Request::Presence(Some(Pointer {
            document: "studio".into(),
            page: "sample".into(),
            position: None,
        })))
        .is_err()
    );
}

#[test]
fn cursor_packets_bound_large_selections_and_a_restarted_host_requires_a_fresh_registration() {
    use etch_core::{
        document::{Bounds, Document, Kind, Layer, Page},
        protocol::{Pointer, Reply, Request, Selection},
    };
    use std::sync::Arc;

    let dir = tempfile::tempdir().expect("profile");
    let host = Host::new(dir.path().join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Design"]);
    let mut owner = etch_server::connect(host.home.clone(), Actor::Designer).expect("owner");
    let mut other = owner.fork().expect("other window");
    let mut page = Page::new("canvas", "Canvas");
    let layers: Vec<_> = (0..80).map(|i| format!("shape{i}")).collect();
    for id in &layers {
        page.layers.push(Arc::new(Layer::new(
            id,
            id,
            Kind::Rectangle,
            Bounds::new(0., 0., 20., 20.),
            "#446688",
        )));
    }
    let document = Document::new("art", "Layout", vec![page]);
    owner
        .write(Write {
            key: "create".into(),
            document: document.id.clone(),
            action: Action::Create {
                document,
                project: Some("design".into()),
            },
        })
        .expect("fixture");
    let select = |layers| {
        Request::Select(Selection {
            document: "art".into(),
            page: "canvas".into(),
            layers,
        })
    };
    let pulse = || {
        Request::Presence(Some(Pointer {
            document: "art".into(),
            page: "canvas".into(),
            position: None,
        }))
    };
    owner.request(select(layers.clone())).expect("select");
    owner.request(pulse()).expect("enter");
    other.request(select(Vec::new())).expect("second window");
    let Reply::Presence(Some(users)) = other.request(pulse()).expect("other window") else {
        panic!("same account, different sessions");
    };
    assert_eq!(users.len(), 1);
    assert_eq!(users[0].layers, layers[..64]);
    let Reply::Selections(all) = other
        .request(Request::Selections {
            document: "art".into(),
        })
        .expect("MCP")
    else {
        panic!("full MCP selections");
    };
    assert!(all.iter().any(|s| s.layers == layers));
    let port = host.port;
    drop(host);
    let _host = Host::start(dir.path().join("host"), port);
    assert!(matches!(owner.request(pulse()), Ok(Reply::Presence(None))));
    owner.request(select(layers)).expect("re-register");
    assert!(
        matches!(owner.request(pulse()), Ok(Reply::Presence(Some(others))) if others.is_empty())
    );
}

#[test]
fn an_empty_project_omits_drafts_and_sees_only_its_own_newly_assigned_documents() {
    use etch_core::protocol::ProjectLocation;
    let dir = tempfile::tempdir().expect("profile");
    let host = Host::new(dir.path().join("host"));
    host.team(&["init", "Studio"]);
    let file = dir.path().join("draft.etchinvite");
    let denied = etch(&host.home)
        .args([
            "team",
            "share",
            "studio",
            "viewer",
            "Анна",
            file.to_str().expect("path"),
        ])
        .output()
        .expect("share draft");
    assert!(!denied.status.success());
    assert!(!file.exists());
    host.team(&["project", "design", "Витрина"]);
    host.team(&["project", "other", "Закрытый проект"]);
    let (guest, _) = host.invite(dir.path(), "Anna", "designer");
    let mut reader = etch_server::connect(guest, Actor::Designer).expect("guest");
    let mut owner = etch_server::connect(host.home.clone(), Actor::Designer).expect("owner");
    assert_eq!(
        owner.list().expect("owner")[0].location,
        ProjectLocation::Drafts
    );
    assert_eq!(reader.list().expect("no drafts"), []);
    assert_eq!(
        reader.projects().expect("only assigned project"),
        [("design".into(), "Витрина".into())].into()
    );
    host.team(&["move", "studio", "design"]);
    let location = ProjectLocation::Named("Витрина".into());
    assert_eq!(reader.list().expect("assigned")[0].location, location);
    assert_eq!(
        reader.read_with_location("studio").expect("header").1,
        location
    );
    host.team(&["move", "studio", "other"]);
    assert_eq!(reader.list().expect("no longer assigned"), []);
}

#[test]
fn a_project_title_is_shared_with_its_members_but_not_with_single_document_guests() {
    use etch_core::protocol::{ProjectLocation, Reply, Request};

    let dir = tempfile::tempdir().expect("profile");
    let path = dir.path();
    let host = Host::new(path.join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Дизайн"]);
    host.team(&["project", "archive", "Закрытые макеты"]);
    host.team(&["move", "studio", "design"]);
    let (home, member) = host.invite(path, "Anna", "viewer");
    let mut reader = etch_server::connect(home.clone(), Actor::Viewer).expect("team viewer");
    let rows = reader.list().expect("project catalog");
    assert_eq!(rows[0].project.as_deref(), Some("design"));
    assert_eq!(rows[0].project_name.as_deref(), Some("Дизайн"));
    let row = serde_json::to_value(&rows[0]).expect("summary");
    assert_eq!(row["location"], serde_json::json!({"named":"Дизайн"}));
    let (mut doc, location) = reader.read_with_location("studio").expect("readable");
    assert_eq!(location, ProjectLocation::Named("Дизайн".into()));
    host.team(&["role", &member, "spectator"]);
    let hidden = reader.list().expect("reduced role");
    assert_eq!(hidden[0].location, ProjectLocation::Shared);
    assert!(hidden[0].project.is_none() && hidden[0].project_name.is_none());
    host.team(&["role", &member, "viewer"]);
    assert_eq!(reader.list().expect("restored role")[0].location, location);
    let mut presentation = etch_server::connect(home, Actor::Spectator).expect("presentation");
    assert_eq!(
        presentation.read_with_location("studio").expect("play").1,
        ProjectLocation::Shared
    );
    let file = path.join("link.etchinvite");
    host.team(&[
        "share",
        "studio",
        "viewer",
        "Client",
        file.to_str().expect("file"),
    ]);
    let guest = path.join("guest");
    etch_server::join(&guest, &file, None).expect("join");
    let mut direct = etch_server::connect(guest, Actor::Viewer).expect("direct");
    for client in [&mut direct, &mut presentation] {
        let visible = serde_json::to_value(client.list().expect("catalog")).expect("summary");
        assert_eq!(visible[0]["location"], "shared");
        assert!(visible[0].get("project").is_none());
        assert!(visible[0].get("project_name").is_none());
        assert!(!visible.to_string().contains("Дизайн"));
        let request = Request::Presence(Some(etch_core::protocol::Pointer {
            document: "studio".into(),
            page: "sample".into(),
            position: None,
        }));
        assert!(matches!(client.request(request), Err(error) if error.contains("forbidden")));
        assert!(matches!(
            client.request(Request::Presence(None)),
            Err(error) if error.contains("forbidden")
        ));
    }
    let rows = direct.list().expect("private catalog");
    assert!(rows[0].project.is_none() && rows[0].project_name.is_none());
    let (mut snapshot, location) = direct.read_with_location("studio").expect("direct read");
    assert_eq!(location, ProjectLocation::Shared);
    assert_eq!(
        direct
            .sync_with_location(&mut snapshot)
            .expect("direct sync"),
        (false, ProjectLocation::Shared)
    );
    let mut owner = etch_server::connect(host.home.clone(), Actor::Designer).expect("owner");
    let saved = owner
        .write(Write {
            key: "version".into(),
            document: "studio".into(),
            action: Action::SaveVersion {
                base: 0,
                name: "First".into(),
            },
        })
        .expect("version");
    assert!(matches!(
        direct.request(Request::Version {
            document: "studio".into(),
            version: saved.sequence
        }),
        Ok(Reply::Snapshot(_, ProjectLocation::Shared))
    ));
    host.team(&["move", "studio", "archive"]);
    for (client, state) in [(&mut direct, &mut snapshot), (&mut reader, &mut doc)] {
        let reason = client.sync_with_location(state).expect_err("lost access");
        assert!(reason.contains("forbidden"), "{reason}");
        assert!(!reason.contains("Закрытые макеты"));
    }
}

#[test]
fn a_delayed_team_confirmation_cannot_revoke_a_new_direct_grant_or_change_a_newer_role() {
    use etch_core::{
        protocol::{Reply, Request},
        team::{CONFLICT, Management, Team},
    };
    use std::sync::Arc;
    let dir = tempfile::tempdir().expect("fixture");
    let path = dir.path();
    let host = Host::new(path.join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Design"]);
    host.team(&["project", "archive", "Archive"]);
    host.team(&["move", "studio", "design"]);
    let mut owner = etch_server::connect(host.home.clone(), Actor::Designer).expect("owner");
    let current = || serde_json::from_value::<Team>(host.team(&["list"])).expect("directory");
    let move_to_archive = |before: Team| Request::ManageAt {
        before: Arc::new(before),
        operation: Management::Move {
            document: "studio".into(),
            project: "archive".into(),
        },
    };
    let delayed = move_to_archive(current());
    let file = path.join("reader.etchinvite");
    let access = host.team(&[
        "share",
        "studio",
        "viewer",
        "Reader",
        file.to_str().expect("path"),
    ]);
    let id = access["id"].as_str().expect("member ID");
    let visible = current();
    assert!(matches!(owner.request(delayed), Err(reason) if reason == CONFLICT));
    assert_eq!(current(), visible);
    let guest = path.join("guest");
    etch_server::join(&guest, &file, None).expect("join");
    let mut review = etch_server::connect(guest, Actor::Designer).expect("review");
    assert!(review.read("studio").is_ok());
    host.team(&["role", id, "commenter"]);
    let changed = current();
    for operation in [
        Management::Revoke { id: id.into() },
        Management::Role {
            id: id.into(),
            role: Actor::Spectator,
        },
    ] {
        let delayed = Request::ManageAt {
            before: Arc::new(visible.clone()),
            operation,
        };
        assert!(matches!(owner.request(delayed), Err(reason) if reason == CONFLICT));
    }
    assert_eq!(
        review.identity().expect("still connected").role,
        Actor::Commenter
    );
    assert_eq!(current(), changed);
    let apply = move_to_archive(changed);
    assert!(
        matches!(owner.request(apply),Ok(Reply::Team(next)) if next.members.is_empty() && next.documents["studio"]=="archive")
    );
    assert!(review.read("studio").is_err());
}

#[test]
fn guarded_invitations_leave_no_file_or_grant_when_the_project_list_changed() {
    use etch_core::{
        protocol::Request,
        team::{CONFLICT, Management, Scope, Team},
    };
    use std::sync::Arc;

    let dir = tempfile::tempdir().expect("fixture");
    let path = dir.path();
    let host = Host::new(path.join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Design"]);
    host.team(&["move", "studio", "design"]);
    let current = || serde_json::from_value::<Team>(host.team(&["list"])).expect("directory");
    let confirmed = current();
    let destination = path.join("designer.etchinvite");
    let save = |before: Team| {
        etch_server::invite_at(
            &host.home,
            Arc::new(before),
            Scope::Project("design".into()),
            Actor::Designer,
            "Designer".into(),
            &destination,
        )
    };
    host.team(&["project", "archive", "Archive"]);
    let actual = current();
    assert!(matches!(save(confirmed), Err(reason) if reason == CONFLICT));
    assert!(!destination.try_exists().expect("after conflict"));
    assert_eq!(current(), actual);
    let directory = save(actual).expect("fresh confirmation");
    assert_eq!(directory, current());
    assert_eq!(directory.members.len(), 1);
    let guest = path.join("guest");
    etch_server::join(&guest, &destination, None).expect("join");
    assert!(save(directory.clone()).is_err());
    assert_eq!(directory, current());
    let mut designer = etch_server::connect(guest, Actor::Designer).expect("guest editor");
    assert!(designer.read("studio").is_ok());
    let mut viewer = etch_server::connect(host.home.clone(), Actor::Viewer).expect("local viewer");
    for client in [&mut designer, &mut viewer] {
        for before in [Team::default(), directory.clone()] {
            let request = Request::ManageAt {
                before: Arc::new(before),
                operation: Management::List,
            };
            assert!(
                matches!(client.request(request), Err(reason) if reason.starts_with("forbidden:"))
            );
        }
    }
}

#[test]
fn competing_members_keep_one_revision_and_retry_only_the_losing_edit_after_restart() {
    let dir = tempfile::tempdir().expect("profile");
    let home = dir.path().join("host");
    let host = Host::new(home.clone());
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Design"]);
    host.team(&["move", "studio", "design"]);
    let (anna, _) = host.invite(dir.path(), "Anna", "designer");
    let (max, _) = host.invite(dir.path(), "Max", "designer");
    let mut left = etch_server::connect(anna, Actor::Designer).expect("left");
    let mut right = etch_server::connect(max, Actor::Designer).expect("right");
    let mut from_left = left.read("studio").expect("left snapshot");
    let mut from_right = right.read("studio").expect("right snapshot");
    let start = std::sync::Barrier::new(2);
    let (a, b) = thread::scope(|scope| {
        let a = scope.spawn(|| {
            start.wait();
            left.write(edit(0, "a"))
        });
        start.wait();
        let b = right.write(edit(0, "b"));
        (a.join().expect("first client"), b)
    });
    let (winner, first, receipt, loser, second, conflict) = match (a, b) {
        (Ok(receipt), Err(error)) => (&mut left, "a", receipt, &mut right, "b", error),
        (Err(error), Ok(receipt)) => (&mut right, "b", receipt, &mut left, "a", error),
        result => panic!("expected exactly one commit: {result:?}"),
    };
    assert!(conflict.contains("revision conflict"), "{conflict}");
    assert_eq!(receipt.revision, 1);
    let port = host.port;
    drop(host);
    let _host = Host::start(home, port);
    let mut refreshed = loser.read("studio").expect("fresh revision");
    assert_eq!(refreshed.revision, 1);
    assert_eq!(winner.read("studio").expect("reconnect"), refreshed);
    assert_eq!(winner.write(edit(0, first)).expect("same key"), receipt);
    let next = loser
        .write(edit(refreshed.revision, second))
        .expect("retry");
    assert_eq!(next.revision, 2);
    assert!(left.sync(&mut from_left).expect("left sync"));
    assert!(right.sync(&mut from_right).expect("right sync"));
    assert!(right.sync(&mut refreshed).expect("missing edit"));
    assert_eq!(from_left, from_right);
    assert_eq!(from_left, refreshed);
    assert_eq!(refreshed.history.len(), 2);
    let x = |id| {
        refreshed
            .document
            .layer(id)
            .expect("layer")
            .bounds
            .x
            .to_bits()
    };
    assert_eq!(x("a"), 85f32.to_bits());
    assert_eq!(x("b"), 365f32.to_bits());
}

#[test]
fn active_guests_recheck_permissions_and_do_not_share_retry_keys_between_members() {
    let dir = tempfile::tempdir().expect("fixture");
    let path = dir.path();
    let host = Host::new(path.join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Design"]);
    host.team(&["project", "other", "Archive"]);
    host.team(&["move", "studio", "design"]);
    let (anna, first_id) = host.invite(path, "Anna", "designer");
    let (max, second_id) = host.invite(path, "Max", "designer");
    let (agent, _) = host.invite(path, "Bot", "agent");
    let mut first = etch_server::connect(anna.clone(), Actor::Designer).expect("first");
    let mut second = etch_server::connect(max.clone(), Actor::Designer).expect("second");
    let mut bot = etch_server::connect(agent, Actor::Agent).expect("agent");
    let mut view = first.read("studio").expect("visible");
    let original = first.write(edit(0, "a")).expect("move first");
    assert!(second.write(edit(0, "b")).is_err());
    second.write(edit(1, "b")).expect("independent key");
    let mut color = edit(2, "b");
    let Action::Edit { operations, .. } = &mut color.action else {
        panic!("edit")
    };
    operations[0] = Operation::set(
        "b".into(),
        Properties {
            fill: Some("#112233".into()),
            ..Properties::default()
        },
    );
    bot.write(color).expect("agent");
    assert!(first.sync(&mut view).expect("see edits"));
    assert_eq!(view.revision, 3);
    first
        .write(Write {
            document: "studio".into(),
            key: "undo".into(),
            action: Action::Undo {
                base: 3,
                revision: original.revision,
            },
        })
        .expect("undo own change");
    assert!(second.sync(&mut view).expect("see undo"));
    let layer = |id: &str| view.document.layer(id).expect("layer");
    assert_eq!(layer("a").bounds.x.to_bits(), 80f32.to_bits());
    assert_eq!(layer("b").bounds.x.to_bits(), 365f32.to_bits());
    assert_eq!(layer("b").fill, "#112233");
    let history = serde_json::to_value(&view.history).expect("history");
    assert_eq!(history[0]["member"]["name"], "Anna");
    assert_eq!(history[1]["member"]["name"], "Max");
    host.team(&["role", &second_id, "viewer"]);
    let mut blocked = edit(4, "a");
    blocked.key = "new".into();
    assert!(second.write(blocked.clone()).is_err());
    assert_eq!(second.read("studio").expect("still visible").revision, 4);
    host.team(&["revoke", &first_id]);
    assert!(first.read("studio").is_err());
    assert!(etch_server::connect(anna, Actor::Designer).is_err());
    host.team(&["move", "studio", "other"]);
    assert!(second.read("studio").is_err());
    assert_eq!(second.list().expect("catalog").len(), 0);
    assert!(bot.read("studio").is_err());
    host.team(&["move", "studio", "design"]);
    let port = host.port;
    drop(host);
    let restarted = Host::start(path.join("host"), port);
    assert_eq!(
        second.read("studio").expect("automatic reconnect").revision,
        4
    );
    assert!(second.write(blocked).is_err());
    restarted.team(&["revoke", &second_id]);
    assert!(etch_server::connect(max, Actor::Designer).is_err());
}

#[test]
fn shared_document_links_never_expose_the_rest_of_a_project_or_administration() {
    use etch_core::{
        document::{Document, Page},
        protocol::{Anchor, Request},
        team::Management,
    };
    let dir = tempfile::tempdir().expect("profile");
    let path = dir.path();
    let host = Host::new(path.join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Design"]);
    host.team(&["project", "other", "Archive"]);
    host.team(&["move", "studio", "design"]);
    let (anna, _) = host.invite(path, "Anna", "designer");
    let mut editor = etch_server::connect(anna.clone(), Actor::Designer).expect("editor");
    let other = Write {
        key: "other".into(),
        document: "other".into(),
        action: Action::Create {
            document: Document::new("other", "New", vec![Page::new("draw", "A")]),
            project: None,
        },
    };
    editor.write(other.clone()).expect("create in project");
    assert_eq!(
        editor.read_with_location("other").expect("created").1,
        etch_core::protocol::ProjectLocation::Named("Design".into())
    );
    assert_eq!(editor.list().expect("project").len(), 2);
    assert_eq!(host.team(&["list"])["documents"]["other"], "design");
    let mut restricted = etch_server::connect(anna, Actor::Viewer).expect("restricted editor");
    assert!(restricted.write(edit(0, "a")).is_err());
    let file = path.join("access");
    let share = host.team(&[
        "share",
        "studio",
        "commenter",
        "Client",
        file.to_str().expect("path"),
    ]);
    let home = path.join("client");
    assert!(
        etch(&home)
            .arg("join")
            .arg(&file)
            .status()
            .expect("join")
            .success()
    );
    let mut review = etch_server::connect(home.clone(), Actor::Designer).expect("guest");
    assert_eq!(review.list().expect("link").len(), 1);
    assert_eq!(review.identity().expect("role").role, Actor::Commenter);
    assert!(review.request(Request::Manage(Management::List)).is_err());
    assert!(review.read("other").is_err());
    assert!(review.write(other).is_err());
    assert!(review.write(edit(0, "a")).is_err());
    review
        .write(Write {
            document: "studio".into(),
            key: "note".into(),
            action: Action::Comment {
                anchor: Anchor::Layer {
                    id: "a".into(),
                    dx: 8.,
                    dy: 2.,
                },
                text: "Hi".into(),
            },
        })
        .expect("comment");
    let doc = editor.read("studio").expect("comment");
    assert_eq!(
        doc.threads[0].messages[0]
            .member
            .as_ref()
            .expect("author")
            .name,
        "Client"
    );
    host.team(&["revoke", share["id"].as_str().expect("link")]);
    assert!(review.list().is_err());
    assert!(etch_server::connect(home, Actor::Agent).is_err());
    assert!(!path.join("client/etch.sqlite3").exists());
    let public = host.team(&["list"]).to_string();
    let private =
        serde_json::from_slice::<Value>(&std::fs::read(&file).expect("invitation")).expect("json");
    let secret = private["secret"].as_str().expect("credential");
    assert!(!public.contains(secret));
    assert!(!public.contains("verifier"));
}

#[test]
fn discussion_edits_distinguish_same_named_guests_and_follow_role_changes_and_revocation() {
    use etch_core::protocol::Anchor;
    let dir = tempfile::tempdir().expect("profile");
    let path = dir.path();
    let host = Host::new(path.join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Design"]);
    host.team(&["move", "studio", "design"]);
    let (anna, id) = host.invite(path, "Anna", "commenter");
    let mut author = etch_server::connect(anna, Actor::Designer).expect("commenter");
    let link = path.join("link.etchinvite");
    host.team(&[
        "share",
        "studio",
        "commenter",
        "Anna",
        link.to_str().expect("path"),
    ]);
    let other = path.join("other");
    etch_server::join(&other, &link, None).expect("join");
    let mut guest = etch_server::connect(other, Actor::Designer).expect("second commenter");
    let anchor = Anchor::Point {
        page: "sample".into(),
        x: 7.,
        y: 8.,
    };
    let post = change(
        "note",
        Action::Comment {
            anchor: anchor.clone(),
            text: "One".into(),
        },
    );
    let thread = author.write(post).expect("note").thread.expect("id");
    let mut copy = guest.read("studio").expect("state");
    let reviewer = guest.identity().expect("namesake");
    assert!(!copy.threads[0].includes_author(reviewer.role, reviewer.member.as_ref()));
    let correction = change(
        "correct",
        Action::EditComment {
            thread: thread.clone(),
            message: 0,
            expected: "One".into(),
            text: "Two".into(),
        },
    );
    assert!(matches!(guest.write(correction.clone()), Err(e) if e.contains("forbidden")));
    host.team(&["role", &id, "viewer"]);
    assert!(author.write(correction.clone()).is_err());
    let reader = author.identity().expect("new role");
    assert!(copy.threads[0].includes_author(reader.role, reader.member.as_ref()));
    host.team(&["role", &id, "designer"]);
    let receipt = author
        .write(correction.clone())
        .expect("same identity, new role");
    assert_eq!(author.write(correction.clone()).expect("retry"), receipt);
    let moved = Anchor::Layer {
        id: "a".into(),
        dx: 4.,
        dy: 5.,
    };
    let relocate = change(
        "pin",
        Action::MoveThread {
            thread,
            base: copy.revision,
            expected: anchor,
            anchor: moved.clone(),
        },
    );
    guest.write(relocate.clone()).expect("move a shared pin");
    assert!(guest.sync(&mut copy).expect("sync"));
    let message = &copy.threads[0].messages[0];
    assert_eq!(message.text, "Two");
    assert_eq!(message.author, Actor::Commenter);
    assert_eq!(message.member.as_ref().expect("author").id, id);
    assert!(message.edited_at_ms.is_some());
    assert_eq!(copy.threads[0].anchor, moved);
    host.team(&["revoke", &id]);
    assert!(author.write(correction).is_err());
    assert!(author.write(relocate).is_err());
    assert_eq!(guest.read("studio").expect("unchanged"), copy);
}

#[test]
fn live_backup_restores_media_history_comments_and_members_to_a_clean_installation() {
    let dir = tempfile::tempdir().expect("profile");
    let path = dir.path();
    let host = Host::new(path.join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Design"]);
    host.team(&["move", "studio", "design"]);
    let (anna, _) = host.invite(path, "Anna", "designer");
    let (tom, tom_id) = host.invite(path, "Tom", "designer");
    host.team(&["revoke", &tom_id]);
    let mut client = etch_server::connect(anna.clone(), Actor::Designer).expect("editor");
    let (edit, receipt) = populate(&mut client);
    let original = client.read("studio").expect("state");
    let archive = path.join("copy.etchbackup");
    let backup = etch(&host.home)
        .arg("backup")
        .arg(&archive)
        .output()
        .expect("backup");
    assert!(
        backup.status.success(),
        "{}",
        String::from_utf8_lossy(&backup.stderr)
    );
    assert!(
        !etch(&host.home)
            .arg("backup")
            .arg(&archive)
            .output()
            .expect("repeat")
            .status
            .success()
    );
    assert!(
        !etch(&anna)
            .arg("backup")
            .arg(path.join("guest"))
            .output()
            .expect("guest")
            .status
            .success()
    );
    let port = host.port;
    let team = host.team(&["list"]);
    drop(host);
    let restored = path.join("restored");
    let restore = || {
        etch(&restored)
            .arg("restore")
            .arg(&archive)
            .output()
            .expect("restore")
    };
    let imported = restore();
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    assert!(
        !restore().status.success(),
        "must not overwrite a non-empty profile"
    );
    let recovered = Host::start(restored, port);
    assert_eq!(team, recovered.team(&["list"]));
    assert!(etch_server::connect(tom, Actor::Designer).is_err());
    let mut client = etch_server::connect(anna, Actor::Designer).expect("joined");
    assert_eq!(client.read("studio").expect("restored document"), original);
    assert_eq!(client.write(edit).expect("old retry"), receipt);
    client
        .write(change(
            "undo",
            Action::Undo {
                base: 1,
                revision: 1,
            },
        ))
        .expect("undo loaded edit");
    assert!(
        client
            .read("studio")
            .expect("after undo")
            .document
            .images
            .is_empty()
    );
    check_damaged(path, &archive);
}

fn check_damaged(path: &Path, archive: &Path) {
    let mut bytes = std::fs::read(archive).expect("read backup");
    bytes.truncate(bytes.len() / 2);
    std::fs::write(archive, bytes).expect("simulate damage");
    let bad = path.join("bad");
    assert!(
        !etch(&bad)
            .arg("restore")
            .arg(archive)
            .output()
            .expect("broken backup")
            .status
            .success()
    );
    assert!(!bad.join("etch.sqlite3").exists());
}

fn change(key: &str, action: Action) -> Write {
    Write {
        document: "studio".into(),
        key: key.into(),
        action,
    }
}

fn populate(client: &mut etch_client::Client) -> (Write, etch_core::protocol::Receipt) {
    use etch_core::{media::Raster, protocol::Anchor};
    let png = resvg::tiny_skia::Pixmap::new(4, 4)
        .expect("canvas")
        .encode_png()
        .expect("image");
    let mut edit = edit(0, "a");
    let Action::Edit { operations, .. } = &mut edit.action else {
        panic!("edit")
    };
    operations.push(Operation::AddImage {
        id: "cover-art".into(),
        image: std::sync::Arc::new(Raster::from_bytes(&png).expect("file")),
    });
    let receipt = client.write(edit.clone()).expect("write");

    client
        .write(change(
            "comment",
            Action::Comment {
                anchor: Anchor::Point {
                    page: "sample".into(),
                    x: 7.,
                    y: 18.,
                },
                text: "Check".into(),
            },
        ))
        .expect("comment");
    client
        .write(change(
            "named",
            Action::SaveVersion {
                base: 1,
                name: "Final".into(),
            },
        ))
        .expect("version");

    (edit, receipt)
}

#[test]
fn presentation_invitation_disallows_export_mcp_inspection_and_version_reads() {
    let dir = tempfile::tempdir().expect("fixture");
    let path = dir.path();
    let host = Host::new(path.join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Design"]);
    host.team(&["move", "studio", "design"]);
    let (home, id) = host.invite(path, "Presenter", "viewer");
    let mut guest = etch_server::connect(home.clone(), Actor::Designer).expect("connect");
    let mut local = etch_server::connect(host.home.clone(), Actor::Designer).expect("local");
    let version = local
        .write(Write {
            key: "v1".into(),
            document: "studio".into(),
            action: Action::SaveVersion {
                base: 0,
                name: "Initial".into(),
            },
        })
        .expect("version")
        .sequence;
    let read_version = || etch_core::protocol::Request::Version {
        document: "studio".into(),
        version,
    };
    assert!(guest.request(read_version()).is_ok());
    host.team(&["role", &id, "spectator"]);
    guest.read("studio").expect("present live document");
    assert!(guest.request(read_version()).is_err());
    let file = path.join("private.png");
    let output = etch(&home)
        .arg("export")
        .arg(&file)
        .args(["--document", "studio", "--page", "sample"])
        .output()
        .expect("run");
    assert!(!output.status.success());
    assert!(!file.exists());
    let output = etch(&home)
        .arg("mcp")
        .stdin(Stdio::null())
        .output()
        .expect("mcp");
    assert!(!output.status.success());
}

fn publish(client: &mut etch_client::Client, id: &str) {
    use etch_core::component::{Component, Definition};
    use etch_core::document::{Bounds, Document, Kind, Layer, Page};
    let mut page = Page::new("one", "Components");
    let mut board = Layer::new(
        "board",
        "Board",
        Kind::Board { children: vec![] },
        Bounds::new(0., 0., 120., 80.),
        "#119944",
    );
    board.component = Component::Main(Box::new(Definition {
        id: "card".into(),
        ..Definition::default()
    }));
    page.layers.push(std::sync::Arc::new(board));
    client
        .write(Write {
            key: "create".into(),
            document: id.into(),
            action: Action::Create {
                document: Document::new(id, "Library", vec![page]),
                project: None,
            },
        })
        .expect("publish");
}

fn link_library(target: &str, source: &str, revision: u64) -> Write {
    Write {
        document: target.into(),
        key: "link".into(),
        action: Action::SyncLibrary {
            base: 0,
            source: source.into(),
            revision,
            mode: etch_core::library::Mode::Link,
        },
    }
}

#[test]
fn libraries_require_both_permissions_but_disconnect_works_after_access_is_lost() {
    let dir = tempfile::tempdir().expect("fixture");
    let path = dir.path();
    let host = Host::new(path.join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Design"]);
    host.team(&["project", "private", "Private"]);
    host.team(&["move", "studio", "design"]);
    let mut owner = etch_server::connect(host.home.clone(), Actor::Designer).expect("owner");
    publish(&mut owner, "buttons");
    publish(&mut owner, "cards");
    publish(&mut owner, "modals");
    let (home, _) = host.invite(path, "Designer", "designer");
    let mut guest = etch_server::connect(home, Actor::Designer).expect("connect");
    let request = link_library("studio", "buttons", 0);
    let unknown = link_library("studio", "guess", 0);
    let reason = guest.write(request.clone()).expect_err("not shared");
    assert!(reason.contains("forbidden"), "{reason}");
    assert_eq!(guest.write(unknown).expect_err("absent"), reason);
    host.team(&["move", "buttons", "design"]);
    guest.write(request).expect("connect library");
    host.team(&["move", "buttons", "private"]);
    let mut refresh = link_library("studio", "buttons", 0);
    refresh.key = "update".to_owned();
    refresh.action = Action::SyncLibrary {
        base: 1,
        source: "buttons".into(),
        revision: 0,
        mode: etch_core::library::Mode::Update,
    };
    assert_eq!(guest.write(refresh).expect_err("access lost"), reason);
    guest
        .write(Write {
            document: "studio".into(),
            key: "unlink".into(),
            action: Action::UnlinkLibrary {
                base: 1,
                source: "buttons".into(),
            },
        })
        .expect("use local copy");
    assert_eq!(guest.read("studio").expect("state").revision, 2);
    owner
        .write(link_library("buttons", "cards", 0))
        .expect("first link");
    owner
        .write(link_library("cards", "modals", 0))
        .expect("second link");
    let reason = owner
        .write(link_library("modals", "buttons", 1))
        .expect_err("three-way cycle");
    assert!(reason.contains("circular"), "{reason}");
    assert_eq!(owner.read("modals").expect("unchanged").revision, 0);
}

#[test]
fn import_assigns_the_destination_project_atomically_and_guests_cannot_change_it() {
    let dir = tempfile::tempdir().expect("profile");
    let path = dir.path();
    let host = Host::new(path.join("host"));
    host.team(&["init", "Studio"]);
    host.team(&["project", "design", "Design"]);
    host.team(&["project", "other", "Archive"]);
    let (anna, _) = host.invite(path, "Anna", "designer");
    let drawing = path.join("Badge.svg");
    std::fs::write(&drawing, r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="48"><rect width="72" height="48"/></svg>"#).expect("fixture");
    let import = |home: &Path, project: &str| {
        etch(home)
            .arg("import")
            .arg(&drawing)
            .args(["--project", project, "--apply"])
            .output()
            .expect("import")
    };
    let count = |home: &Path| {
        etch_server::connect(home.into(), Actor::Designer)
            .expect("client")
            .list()
            .expect("documents")
            .len()
    };
    let before = count(&host.home);
    assert!(!import(&host.home, "missing").status.success());
    assert_eq!(count(&host.home), before);
    let output = import(&host.home, "design");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut guest = etch_server::connect(anna.clone(), Actor::Designer).expect("guest");
    assert_eq!(
        guest.projects().expect("allowed destination"),
        [("design".to_owned(), "Design".to_owned())].into()
    );
    let documents = guest.list().expect("project");
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].project.as_deref(), Some("design"));
    assert_eq!(
        guest
            .read_with_location(&documents[0].id)
            .expect("imported")
            .1,
        etch_core::protocol::ProjectLocation::Named("Design".into())
    );
    let rejected = import(&anna, "other");
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("forbidden"));
    assert_eq!(count(&host.home), before + 1);
    assert!(import(&anna, "design").status.success());
    assert_eq!(count(&anna), 2);
    drop(guest);
    let port = host.port;
    drop(host);
    let _host = Host::start(path.join("host"), port);
    assert_eq!(count(&anna), 2);
}
