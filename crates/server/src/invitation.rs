use crate::{connect, local, team};
use etch_client::Client;
use etch_core::{
    document::{new_id, valid_id},
    protocol::{Actor, Reply, Request},
    team::{Access, Identity, Management, Member, Scope, Team},
    transport::guest,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    net::TcpStream,
    path::Path,
    sync::Arc,
};

const CONNECTION: &str = "connection.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invitation {
    id: String,
    port: u16,
    secret: String,
}

impl Invitation {
    fn read(file: File) -> Result<Self, String> {
        let mut bytes = Vec::new();
        file.take(4097).read_to_end(&mut bytes).map_err(failure)?;
        if bytes.len() > 4096 {
            return Err("invitation too large".into());
        }
        let value: Self = serde_json::from_slice(&bytes).map_err(|_| "invalid Etch invitation")?;
        if value.port == 0
            || !valid_id(&value.id)
            || value.secret.len() != 72
            || !valid_id(&value.secret)
        {
            return Err("invalid Etch invitation".into());
        }
        Ok(value)
    }

    pub fn attach(&self, actor: Actor) -> Result<TcpStream, String> {
        guest(self.port, &self.id, &self.secret, actor)
    }

    fn prepare(&self, path: &Path) -> Result<tempfile::NamedTempFile, String> {
        if path.try_exists().map_err(failure)? {
            return Err("invitation destination already exists".into());
        }
        let folder = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file = tempfile::NamedTempFile::new_in(folder).map_err(failure)?;
        serde_json::to_writer(file.as_file(), self).map_err(failure)?;
        file.as_file().sync_all().map_err(failure)?;
        Ok(file)
    }
}

fn failure(error: impl std::fmt::Display) -> String {
    format!("Etch invitation: {error}")
}

pub fn configured(profile: &Path) -> Result<Option<Invitation>, String> {
    match File::open(profile.join(CONNECTION)) {
        Ok(file) => Invitation::read(file).map(Some),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failure(e)),
    }
}

/// Create a revocable invitation and publish its secret in a new private file.
///
/// # Errors
/// Requires a local team host and a writable, previously unused destination.
pub fn invite(
    profile: &Path,
    scope: Scope,
    role: Actor,
    name: String,
    destination: &Path,
) -> Result<Member, String> {
    save_invitation(profile, None, scope, role, name, destination).map(|(member, _)| member)
}

/// Save an invitation only if the owner confirmed the current directory.
///
/// # Errors
/// Rejects stale permissions, a non-persistent host, or an occupied destination.
pub fn invite_at(
    profile: &Path,
    before: Arc<Team>,
    scope: Scope,
    role: Actor,
    name: String,
    destination: &Path,
) -> Result<Team, String> {
    save_invitation(profile, Some(before), scope, role, name, destination).map(|(_, team)| team)
}

fn save_invitation(
    profile: &Path,
    before: Option<Arc<Team>>,
    scope: Scope,
    role: Actor,
    name: String,
    destination: &Path,
) -> Result<(Member, Team), String> {
    let mut client = connect(profile.to_owned(), Actor::Designer)?;
    let member = Member { id: new_id(), name };
    let invite = Invitation {
        id: member.id.clone(),
        port: local::host_port(profile)?,
        secret: format!("{}{}", new_id(), new_id()),
    };
    let file = invite.prepare(destination)?;
    let access = Access {
        member: member.clone(),
        scope,
        role,
    };
    let operation = Management::Invite {
        access,
        verifier: team::digest(&invite.secret),
    };
    let request = match before {
        Some(before) => Request::ManageAt { before, operation },
        None => Request::Manage(operation),
    };
    let Reply::Team(directory) = client.request(request)? else {
        return Err("unexpected invitation result".into());
    };
    if let Err(e) = file.persist_noclobber(destination) {
        let revoke = Management::Revoke {
            id: member.id.clone(),
        };
        client.request(Request::Manage(revoke)).map_err(|why| {
            format!(
                "invitation not saved ({}) and could not revoke {}: {why}",
                e.error, member.id
            )
        })?;
        return Err(failure(e.error));
    }
    Ok((member, directory))
}

/// Verify an invitation before creating a connection file. No server starts on the guest.
///
/// # Errors
/// Refuses existing profiles and unavailable hosts.
pub fn join(profile: &Path, path: &Path, port: Option<u16>) -> Result<Identity, String> {
    let mut invitation = Invitation::read(File::open(path).map_err(failure)?)?;
    if let Some(port) = port {
        if port == 0 {
            return Err("invalid forwarded port".into());
        }
        invitation.port = port;
    }
    fs::create_dir_all(profile).map_err(failure)?;
    for item in ["etch.sqlite3", "service.json", "service.lock", CONNECTION] {
        if profile.join(item).try_exists().map_err(failure)? {
            return Err("join requires a new guest profile".into());
        }
    }
    let file = profile.join(CONNECTION);
    let temporary = invitation.prepare(&file)?;
    let mut client = Client::open(move || invitation.attach(Actor::Designer))?;
    let identity = client.identity()?;
    if identity.member.is_none() {
        return Err("expected a team membership".into());
    }
    temporary
        .persist_noclobber(&file)
        .map_err(|e| failure(e.error))?;
    Ok(identity)
}
