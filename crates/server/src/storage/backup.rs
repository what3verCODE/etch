//! A portable archive contains committed journal rows, checkpoints and team grants.
//! A read transaction on a second connection keeps the running sequencer free.
use super::{
    APPEND, CHECK, GET_TEAM, Result, SCHEMA, SET_TEAM, Store, VERSION, postgres_connection,
};
use crate::{Server, invitation, local, storage_error};
use postgres::fallible_iterator::FallibleIterator as _;
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::Path;

const EVENTS: &str =
    "SELECT document,seq,author,retry_key,record,checkpoint FROM etch_events ORDER BY document,seq";
const PG_EVENTS: &str = "SELECT document,seq,author,retry_key,record,checkpoint FROM etch_events ORDER BY document COLLATE \"C\",seq";
const NONEMPTY: &str = "SELECT 1 FROM etch_events UNION ALL SELECT 1 FROM etch_access LIMIT 1";
const SEAL: &str = "CREATE TABLE etch_backup(version INTEGER PRIMARY KEY, digest BLOB NOT NULL)";

#[derive(Serialize)]
pub struct BackupSummary {
    pub documents: usize,
    pub events: u64,
    pub members: usize,
}

struct Row {
    document: String,
    sequence: i64,
    author: String,
    key: String,
    event: String,
    checkpoint: Option<String>,
}

fn local_reader(path: &Path) -> Result<Connection> {
    let reader = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    reader.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; BEGIN")?;
    if reader.prepare(CHECK)?.exists([])?
        || !reader
            .prepare("SELECT 1 FROM etch_schema WHERE version=1")?
            .exists([])?
    {
        return Err("unsupported Etch database schema".into());
    }
    Ok(reader)
}

impl Store {
    pub fn reader(profile: &Path, postgres: Option<&str>) -> Result<Self> {
        if invitation::configured(profile)?.is_some() {
            return Err("only a host can back up documents".into());
        }
        if let Some(url) = postgres {
            let mut reader = postgres_connection(url)?;
            reader.batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")?;
            if reader.query_opt(CHECK, &[])?.is_some()
                || reader
                    .query_opt("SELECT 1 FROM etch_schema WHERE version=1", &[])?
                    .is_none()
            {
                return Err("unsupported Etch database schema".into());
            }
            Ok(Self::Postgres(reader))
        } else {
            Ok(Self::Local(local_reader(&profile.join("etch.sqlite3"))?))
        }
    }

    fn each_event(&mut self, mut consume: impl FnMut(Row) -> Result<()>) -> Result<()> {
        match self {
            Self::Local(conn) => {
                let mut statement = conn.prepare(EVENTS)?;
                let mut rows = statement.query([])?;
                while let Some(row) = rows.next()? {
                    consume(Row {
                        document: row.get(0)?,
                        sequence: row.get(1)?,
                        author: row.get(2)?,
                        key: row.get(3)?,
                        event: row.get(4)?,
                        checkpoint: row.get(5)?,
                    })?;
                }
            }
            Self::Postgres(client) => {
                let mut rows = client.query_raw(PG_EVENTS, std::iter::empty::<&str>())?;
                while let Some(row) = rows.next()? {
                    consume(Row {
                        document: row.try_get(0)?,
                        sequence: row.try_get(1)?,
                        author: row.try_get(2)?,
                        key: row.try_get(3)?,
                        event: row.try_get(4)?,
                        checkpoint: row.try_get(5)?,
                    })?;
                }
            }
        }
        Ok(())
    }

    fn copy_from(&mut self, source: &mut Self) -> Result<()> {
        let team = match source {
            Self::Local(conn) => conn
                .query_row(GET_TEAM, [], |r| r.get::<_, String>(0))
                .optional()?,
            Self::Postgres(client) => client
                .query_opt(GET_TEAM, &[])?
                .map(|row| row.try_get(0))
                .transpose()?,
        };
        match self {
            Self::Local(conn) => {
                let tx = conn.transaction()?;
                if tx.prepare(NONEMPTY)?.exists([])? {
                    return Err("restore requires an empty database".into());
                }
                {
                    let mut insert = tx.prepare(APPEND)?;
                    source.each_event(|row| {
                        insert.execute(params![
                            row.document,
                            row.sequence,
                            row.author,
                            row.key,
                            row.event,
                            row.checkpoint
                        ])?;
                        Ok(())
                    })?;
                }
                if let Some(value) = team {
                    tx.execute(SET_TEAM, params![value])?;
                }
                tx.commit()?;
            }
            Self::Postgres(client) => {
                let mut tx = client.transaction()?;
                if tx.query_opt(NONEMPTY, &[])?.is_some() {
                    return Err("restore requires an empty database".into());
                }
                let insert = tx.prepare(APPEND)?;
                source.each_event(|row| {
                    tx.execute(
                        &insert,
                        &[
                            &row.document,
                            &row.sequence,
                            &row.author,
                            &row.key,
                            &row.event,
                            &row.checkpoint,
                        ],
                    )?;
                    Ok(())
                })?;
                if let Some(value) = team {
                    tx.execute(SET_TEAM, &[&value])?;
                }
                tx.commit()?;
            }
        }
        Ok(())
    }

    fn checksum(&mut self) -> Result<[u8; 32]> {
        let Self::Local(conn) = self else {
            return Err("not an Etch backup".into());
        };
        let team: String = conn
            .query_row(GET_TEAM, [], |r| r.get(0))
            .optional()?
            .unwrap_or_default();
        let mut hash = Sha256::new();
        hash.update(b"etch-backup-1");
        part(&mut hash, &team);
        let mut previous = String::new();
        let mut sequence = 0;
        self.each_event(|row| {
            if previous != row.document {
                previous.clone_from(&row.document);
                sequence = 0;
            }
            sequence += 1;
            if row.sequence != sequence || (row.sequence == 1 && row.checkpoint.is_none()) {
                return Err("missing event in journal".into());
            }
            hash.update(row.sequence.to_be_bytes());
            for field in [&row.document, &row.author, &row.key, &row.event] {
                part(&mut hash, field);
            }
            part(&mut hash, row.checkpoint.as_deref().unwrap_or_default());
            Ok(())
        })?;
        Ok(hash.finalize().into())
    }
}

fn part(hash: &mut Sha256, field: &str) {
    hash.update((field.len() as u64).to_be_bytes());
    hash.update(field.as_bytes());
}

fn verified(path: &Path) -> Result<(Store, BackupSummary)> {
    let conn = local_reader(path)?;
    let (version, expected): (i64, Vec<u8>) =
        conn.query_row("SELECT version,digest FROM etch_backup", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    if version != 1 {
        return Err("unsupported backup version".into());
    }
    let mut store = Store::Local(conn);
    if store.checksum()?.as_slice() != expected.as_slice() {
        return Err("backup checksum mismatch".into());
    }
    let server = Server::load(store, super::catalog::Load::Verify)?;
    let summary = BackupSummary {
        documents: server.documents.len(),
        events: server
            .documents
            .values()
            .map(|entry| entry.header.sequence)
            .sum(),
        members: server.registry.team.members.len(),
    };
    if summary.documents == 0 {
        return Err("empty Etch backup".into());
    }
    Ok((server.store, summary))
}

fn save(profile: &Path, postgres: Option<&str>, path: &Path) -> Result<BackupSummary> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if path.try_exists()? {
        return Err("backup already exists".into());
    }
    let temporary = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut source = Store::reader(profile, postgres)?;
        let conn = Connection::open(temporary.path())?;
        conn.execute_batch(VERSION)?;
        conn.execute_batch(SCHEMA)?;
        let mut output = Store::Local(conn);
        output.copy_from(&mut source)?;
        let digest = output.checksum()?;
        if let Store::Local(conn) = output {
            conn.execute_batch(SEAL)?;
            conn.execute(
                "INSERT INTO etch_backup(version,digest) VALUES(1,?1)",
                params![digest],
            )?;
        }
    }
    let (_, summary) = verified(temporary.path())?;
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    Ok(summary)
}

/// Make a checked, portable snapshot of a running or stopped host.
///
/// # Errors
/// Returns an error on inconsistent storage or if the destination already exists.
pub fn backup(
    profile: &Path,
    postgres: Option<&str>,
    path: &Path,
) -> std::result::Result<BackupSummary, String> {
    save(profile, postgres, path).map_err(storage_error)
}

/// Import a backup into an empty local or PostgreSQL database.
///
/// # Errors
/// Rejects damaged archives, busy profiles and nonempty destinations.
pub fn restore_backup(
    profile: &Path,
    postgres: Option<&str>,
    path: &Path,
) -> std::result::Result<BackupSummary, String> {
    let (mut source, summary) = verified(path).map_err(storage_error)?;
    let _guard = local::exclusive(profile)?;
    let mut destination = Store::open(profile, postgres).map_err(storage_error)?;
    destination.copy_from(&mut source).map_err(storage_error)?;
    Ok(summary)
}
