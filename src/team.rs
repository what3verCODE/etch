use etch_core::{
    protocol::{Actor, Reply, Request},
    team::{Management, Scope},
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

pub const HELP: &str =
    "  host [--port PORT]                 serve a team on loopback (default 4118)
  team init NAME                      name this host's team
  team project ID NAME                create a project
  team move DOCUMENT PROJECT          assign a document to a project
  team invite PROJECT ROLE NAME OUT   write a private project invitation
  team share DOCUMENT ROLE NAME OUT   share for viewing or commenting
  team list                           list projects, assignments and members
  team role ID ROLE                   update a member in all sessions
  team revoke ID                      invalidate access, including open sessions
  join FILE [--port PORT]             connect a fresh guest profile using an invitation
  backup OUT.etchbackup               copy committed data into a new portable file
  restore FILE.etchbackup             restore only to a stopped, empty profile";

fn port(args: &[String]) -> Result<Option<u16>, String> {
    match args {
        [] => Ok(None),
        [flag, number] if flag == "--port" => number
            .parse::<u16>()
            .map(Some)
            .map_err(|_| "invalid port".into()),
        _ => Err("expected --port PORT".into()),
    }
}

fn output(value: &impl serde::Serialize) -> Result<(), String> {
    println!(
        "{}",
        serde_json::to_string(value).map_err(|e| e.to_string())?
    );
    Ok(())
}

pub fn run(
    cmd: &str,
    args: impl Iterator<Item = OsString>,
    profile: PathBuf,
) -> Result<(), String> {
    let args = args
        .map(|arg| arg.into_string().map_err(|_| "invalid argument encoding"))
        .collect::<Result<Vec<_>, _>>()?;
    match cmd {
        "backup" | "restore" => {
            let [path] = args.as_slice() else {
                return Err("expected one backup path".into());
            };
            let operation = if cmd == "backup" {
                etch_server::backup
            } else {
                etch_server::restore_backup
            };
            output(&operation(
                &profile,
                super::database()?.as_deref(),
                Path::new(path),
            )?)
        }
        "host" => {
            etch_exchange::fonts::load_profile(&profile)?;
            etch_server::host(
                &profile,
                super::database()?.as_deref(),
                port(&args)?.unwrap_or(4118),
            )
        }
        "join" => {
            let (path, rest) = args.split_first().ok_or("missing invitation")?;
            output(&etch_server::join(&profile, Path::new(path), port(rest)?)?)
        }
        "team" => admin(profile, &args),
        _ => Err("expected host, join or team".into()),
    }
}

fn admin(profile: PathBuf, args: &[String]) -> Result<(), String> {
    let (cmd, args) = args.split_first().ok_or("expected team subcommand")?;
    let operation = match (cmd.as_str(), args) {
        ("init", [name]) => Management::Init { name: name.clone() },
        ("project", [id, name]) => Management::Project {
            id: id.clone(),
            name: name.clone(),
        },
        ("move", [document, project]) => Management::Move {
            document: document.clone(),
            project: project.clone(),
        },
        ("role", [id, role]) => Management::Role {
            id: id.clone(),
            role: super::parse_role(Some(role.as_ref()))?,
        },
        ("revoke", [id]) => Management::Revoke { id: id.clone() },
        ("list", []) => Management::List,
        ("invite" | "share", [target, role, name, path]) => {
            let scope = if cmd == "invite" {
                Scope::Project(target.clone())
            } else {
                Scope::Document(target.clone())
            };
            let role = super::parse_role(Some(role.as_ref()))?;
            return output(&etch_server::invite(
                &profile,
                scope,
                role,
                name.clone(),
                Path::new(path),
            )?);
        }
        _ => return Err("invalid team command, see --help".into()),
    };
    let mut client = etch_server::connect(profile, Actor::Designer)?;
    let Reply::Team(directory) = client.request(Request::Manage(operation))? else {
        return Err("invalid team response".into());
    };
    output(&directory)
}
