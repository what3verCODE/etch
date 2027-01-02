pub mod backup;
pub mod catalog;
pub mod checkpoint;
mod compression;
mod history;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use etch_core::transport::{MAX_JSON, bounded_json, decode_zlib};
use postgres::{Client, NoTls, config::Host};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use std::{error::Error, io::Write, path::Path};

use crate::{
    Event, Record, Snapshot, Update,
    team::{MAX_NAME_BYTES, Registry},
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const ZLIB: &str = "zlib1:";
const CHECKPOINT_INTERVAL: u64 = 32;

pub struct Capacity {
    limit: usize,
    bounds: std::collections::BTreeMap<String, checkpoint::Progress>,
}

impl Capacity {
    pub(super) const fn new(limit: usize) -> Self {
        Self {
            limit,
            bounds: std::collections::BTreeMap::new(),
        }
    }

    // Reserve the largest possible result envelope even for a draft. Moving a
    // document later changes its displayed project in all saved versions too.
    // Names reject control characters. Quotes and backslashes take two bytes.
    const fn payload(&self) -> usize {
        let wrapper = br#"{"Ok":{"snapshot":[,{"named":""}]}}"#.len();
        self.limit.saturating_sub(wrapper + MAX_NAME_BYTES * 2)
    }

    fn snapshot(
        &self,
        state: &Snapshot,
        record_bytes: usize,
        checkpoint: bool,
    ) -> Result<(usize, Option<String>)> {
        let available = self.payload();
        // The journal contains the normalized forward and reverse steps, including
        // expansions, retired IDs, and the complete changed thread or history entry.
        // Charge both the data and its enclosing fields. A conservative estimate
        // can only trigger an exact count, never reject a write.
        if !checkpoint
            && let Some(total) = self
                .bounds
                .get(&state.document.id)
                .map(|previous| previous.bytes + 2 * record_bytes)
            && total <= available
        {
            return Ok((total, None));
        }
        let (length, json) = if checkpoint {
            let json = bounded_json(state).map_err(|e| format!("cannot save snapshot: {e}"))?;
            (json.len(), Some(json))
        } else {
            let mut size = Bytes(0);
            serde_json::to_writer(&mut size, state)?;
            (size.0, None)
        };
        if length > available {
            return Err("snapshot exceeds the document size limit".into());
        }
        Ok((length, json.map(pack).transpose()?))
    }
}

fn encode(value: &impl Serialize) -> Result<String> {
    pack(bounded_json(value)?)
}

fn pack(json: Vec<u8>) -> Result<String> {
    if json.len() < 65536 {
        return Ok(String::from_utf8(json)?);
    }
    let parts = compression::compress(&json)?;
    // Отказываемся от сжатия, если результат с префиксом и base64 не стал меньше.
    let size = parts.iter().map(Vec::len).sum::<usize>();
    let length = ZLIB.len() + size.div_ceil(3) * 4;
    if length >= json.len() {
        return Ok(String::from_utf8(json)?);
    }
    drop(json);
    let mut data = String::with_capacity(length);
    data.push_str(ZLIB);
    let mut output = base64::write::EncoderStringWriter::from_consumer(data, &STANDARD);
    for part in parts {
        output.write_all(&part)?;
    }
    Ok(output.into_inner())
}

struct Bytes(usize);

impl Write for Bytes {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(data.len());
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn decode<T: DeserializeOwned>(data: &str) -> Result<T> {
    let Some(payload) = data.strip_prefix(ZLIB) else {
        return Ok(serde_json::from_str(data)?);
    };
    let bytes = STANDARD.decode(payload)?;
    let json = decode_zlib(&bytes, MAX_JSON)?;
    Ok(serde_json::from_slice(&json)?)
}

const VERSION: &str = "CREATE TABLE IF NOT EXISTS etch_schema (version INTEGER PRIMARY KEY);
    INSERT INTO etch_schema(version) SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM etch_schema);";
const CHECK: &str = "SELECT version FROM etch_schema WHERE version <> 1 LIMIT 1";
const SCHEMA:&str="CREATE TABLE IF NOT EXISTS etch_sessions (
    digest BYTEA PRIMARY KEY, member TEXT NOT NULL, expires BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS etch_events (
    document TEXT NOT NULL, seq BIGINT NOT NULL, author TEXT NOT NULL, retry_key TEXT NOT NULL,
    record TEXT NOT NULL, checkpoint TEXT, PRIMARY KEY(document,seq), UNIQUE(document,author,retry_key)
);
CREATE TABLE IF NOT EXISTS etch_access (slot INTEGER PRIMARY KEY, registry TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS etch_catalog (document TEXT PRIMARY KEY, info TEXT NOT NULL)";
const GET_TEAM: &str = "SELECT registry FROM etch_access WHERE slot=1";
const SET_TEAM: &str = "INSERT INTO etch_access(slot,registry) VALUES(1,$1) ON CONFLICT(slot) DO UPDATE SET registry=excluded.registry";
const CHECKPOINT: &str = "SELECT seq,checkpoint FROM etch_events WHERE document=$1 AND seq<=$2 AND checkpoint IS NOT NULL ORDER BY seq DESC LIMIT 1";
const FIND: &str =
    "SELECT seq,record FROM etch_events WHERE document=$1 AND author=$2 AND retry_key=$3";
const GET: &str = "SELECT author,retry_key,record FROM etch_events WHERE document=$1 AND seq=$2";
const APPEND: &str = "INSERT INTO etch_events(document,seq,author,retry_key,record,checkpoint) VALUES ($1,$2,$3,$4,$5,$6)";

pub enum Store {
    Local(Connection),
    Postgres(Client),
}

impl Store {
    pub(super) fn open(path: &Path, postgres: Option<&str>) -> Result<Self> {
        if let Some(url) = postgres {
            let mut client = postgres_connection(url)?;
            // A single sequencer owns this database, even across different local profiles.
            if !client
                .query_one("SELECT pg_try_advisory_lock(1737465776)", &[])?
                .get::<_, bool>(0)
            {
                return Err("Etch database is already in use".into());
            }
            client.batch_execute(VERSION)?;
            if client.query_opt(CHECK, &[])?.is_some() {
                return Err("unsupported Etch database schema".into());
            }
            client.batch_execute(SCHEMA)?;
            Ok(Self::Postgres(client))
        } else {
            std::fs::create_dir_all(path)?;
            let conn = Connection::open(path.join("etch.sqlite3"))?;
            conn.execute_batch(VERSION)?;
            if conn.prepare(CHECK)?.exists([])? {
                return Err("unsupported Etch database schema".into());
            }
            // The profile is local and has one writer. Keep the durable commit before every receipt.
            conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")?;
            conn.execute_batch(SCHEMA)?;
            Ok(Self::Local(conn))
        }
    }

    pub(super) fn at(&mut self, id: &str, sequence: u64) -> Result<Snapshot> {
        let target = i64::try_from(sequence)?;
        let (seq, raw): (i64, String) = match self {
            Self::Local(conn) => conn.query_row(CHECKPOINT, params![id, target], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?,
            Self::Postgres(client) => {
                let row = client.query_one(CHECKPOINT, &[&id, &target])?;
                (row.get(0), row.get(1))
            }
        };
        let mut state: Snapshot = decode(&raw)?;
        let checkpoint = u64::try_from(seq)?;
        if state.document.id != id
            || state.sequence != checkpoint
            || sequence.saturating_sub(checkpoint) >= CHECKPOINT_INTERVAL
        {
            return Err("inconsistent checkpoint".into());
        }
        let mut validation = etch_core::document::ValidationCache::default();
        state.document.validate_change(&mut validation)?;
        self.read_updates(id, checkpoint, sequence, |update| {
            state.receive_with_cache(&update, &mut validation)?;
            Ok(true)
        })?;
        Ok(state)
    }

    pub(super) fn find(&mut self, id: &str, author: &str, key: &str) -> Result<Option<Record>> {
        let data: Option<(i64, String)> = match self {
            Self::Local(conn) => conn
                .query_row(FIND, params![id, author, key], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .optional()?,
            Self::Postgres(client) => client
                .query_opt(FIND, &[&id, &author, &key])?
                .map(|row| (row.get(0), row.get(1))),
        };
        data.map(|(seq, bytes)| history::record(&bytes, id, u64::try_from(seq)?, author, key))
            .transpose()
    }

    pub(super) fn get(&mut self, id: &str, sequence: u64) -> Result<Record> {
        let seq = i64::try_from(sequence)?;
        let (author, key, data): (String, String, String) = match self {
            Self::Local(conn) => conn.query_row(GET, params![id, seq], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?,
            Self::Postgres(client) => {
                let row = client.query_one(GET, &[&id, &seq])?;
                (row.try_get(0)?, row.try_get(1)?, row.try_get(2)?)
            }
        };
        history::record(&data, id, sequence, &author, &key)
    }

    pub(super) fn updates(
        &mut self,
        id: &str,
        after: u64,
        until: u64,
        capacity: &Capacity,
    ) -> Result<Option<Vec<Update>>> {
        let mut events = Vec::new();
        let mut bytes = Bytes(2); // JSON array delimiters
        let complete = self.read_updates(id, after, until, |update| {
            if matches!(update.event, Event::Restored { .. }) {
                return Ok(false);
            }
            if !events.is_empty() {
                bytes.0 += 1;
            }
            serde_json::to_writer(&mut bytes, &update)?;
            if bytes.0 > capacity.payload() {
                return Ok(false);
            }
            events.push(update);
            Ok(true)
        })?;
        Ok(complete.then_some(events))
    }

    pub(super) fn registry(&mut self) -> Result<Registry> {
        let data: Option<String> = match self {
            Self::Local(conn) => conn.query_row(GET_TEAM, [], |row| row.get(0)).optional()?,
            Self::Postgres(client) => client.query_opt(GET_TEAM, &[])?.map(|row| row.get(0)),
        };
        Ok(data.as_deref().map(decode).transpose()?.unwrap_or_default())
    }

    pub(super) fn set_registry(&mut self, registry: &Registry) -> Result<()> {
        let data = encode(registry)?;
        match self {
            Self::Local(conn) => {
                conn.execute(SET_TEAM, params![data])?;
            }
            Self::Postgres(client) => {
                client.execute(SET_TEAM, &[&data])?;
            }
        }
        Ok(())
    }

    pub(super) fn commit(
        &mut self,
        record: &Record,
        state: &Snapshot,
        registry: Option<&Registry>,
        capacity: &mut Capacity,
    ) -> Result<()> {
        let id = &state.document.id;
        let seq = i64::try_from(state.sequence)?;
        let author = record.key_author();
        let key = &record.request.key;
        let json = bounded_json(record).map_err(|e| format!("cannot save record: {e}"))?;
        if json.len() > capacity.limit {
            return Err("record exceeds local size limit".into());
        }
        let record_bytes = json.len();
        let data = pack(json)?;
        let last = self.previous_checkpoint(state, capacity)?;
        // До подтверждения записи всегда оставляем не более 31 события для восстановления.
        let required = seq == 1
            || state.sequence - last >= CHECKPOINT_INTERVAL
            || (state.sequence.is_multiple_of(CHECKPOINT_INTERVAL) && !capacity.large(id))
            || matches!(record.update.event, Event::Restored { .. });
        let (bound, checkpoint) = capacity.snapshot(state, record_bytes, required)?;
        // A crash cannot leave the directory or a guest's access scope behind the document.
        let info = serde_json::to_string(&catalog::Header::from(state))?;
        let team = registry.map(encode).transpose()?;
        match self {
            Self::Local(conn) => {
                let tx = conn.transaction()?;
                tx.execute(APPEND, params![id, seq, author, key, data, checkpoint])?;
                tx.execute(catalog::SAVE, params![id, info])?;
                if let Some(team) = team {
                    tx.execute(SET_TEAM, params![team])?;
                }
                tx.commit()?;
            }
            Self::Postgres(client) => {
                let mut tx = client.transaction()?;
                tx.execute(APPEND, &[id, &seq, &author, key, &data, &checkpoint])?;
                tx.execute(catalog::SAVE, &[id, &info])?;
                if let Some(team) = team {
                    tx.execute(SET_TEAM, &[&team])?;
                }
                tx.commit()?;
            }
        }
        let position = if required { state.sequence } else { last };
        capacity.bounds.insert(
            id.clone(),
            checkpoint::Progress {
                bytes: bound,
                position,
            },
        );
        Ok(())
    }
}
fn postgres_connection(url: &str) -> Result<Client> {
    let mut config = url
        .parse::<postgres::Config>()
        .map_err(|_| "invalid ETCH_DATABASE_URL")?;
    if config
        .get_hostaddrs()
        .iter()
        .any(|addr| !addr.is_loopback())
    {
        return Err("this local profile requires a loopback PostgreSQL address".into());
    }
    config.connect_timeout(std::time::Duration::from_secs(5));
    for host in config.get_hosts() {
        if let Host::Tcp(name) = host
            && !matches!(name.as_str(), "localhost" | "127.0.0.1" | "::1")
        {
            return Err("this local profile requires a loopback PostgreSQL address".into());
        }
    }

    Ok(config.connect(NoTls)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use etch_core::document::Document;

    /// На PostgreSQL создаёт только временные таблицы текущего тестового соединения.
    #[test]
    fn journal_range_fits_the_exact_payload_and_refuses_a_gap_in_the_middle() {
        let local = Connection::open_in_memory().expect("SQLite");
        local.execute_batch(SCHEMA).expect("schema");
        confirm_range(Store::Local(local));
        if let Some(url) = std::env::var_os("ETCH_TEST_DATABASE_URL") {
            let mut client =
                postgres_connection(url.to_str().expect("test URL")).expect("PostgreSQL");
            client
                .batch_execute("SET search_path = pg_temp")
                .expect("temporary schema");
            client
                .batch_execute(&SCHEMA.replace("CREATE TABLE IF NOT EXISTS", "CREATE TEMP TABLE"))
                .expect("temporary tables");
            confirm_range(Store::Postgres(client));
        }
    }

    /// Проверяет выдачу полного пакета, переход на снимок и повторное чтение с того же соединения.
    fn confirm_range(store: Store) {
        use crate::{Action, Actor, Load, Server, Write};
        use etch_core::document::Page;

        let mut server = Server::load(store, Load::Open).expect("server");
        let mut send = |key: &str, action| {
            let request = Write {
                document: "paper".into(),
                key: key.into(),
                action,
            };
            server.write(Actor::Designer, &request).expect("record");
        };
        send(
            "create",
            Action::Create {
                document: Document::new("paper", "Paper", vec![Page::new("page", "Page")]),
                project: None,
            },
        );
        for key in ["one", "two", "three"] {
            send(
                key,
                Action::SaveVersion {
                    base: 0,
                    name: key.into(),
                },
            );
        }
        let store = &mut server.store;
        let updates = store
            .updates("paper", 1, 4, &server.capacity)
            .expect("read")
            .expect("range");
        assert_eq!(updates.len(), 3);
        let overhead = usize::MAX - Capacity::new(usize::MAX).payload();
        let bytes = serde_json::to_vec(&updates).expect("array");
        let limit = overhead + bytes.len();
        assert!(
            store
                .updates("paper", 1, 4, &Capacity::new(limit - 1))
                .expect("overflow")
                .is_none()
        );
        let exact = store
            .updates("paper", 1, 4, &Capacity::new(limit))
            .expect("exact")
            .expect("all updates");
        assert_eq!(serde_json::to_vec(&exact).expect("array"), bytes);
        assert_eq!(store.at("paper", 4).expect("replay").versions.len(), 3);

        let delete = "DELETE FROM etch_events WHERE document='paper' AND seq=3";
        match store {
            Store::Local(conn) => conn.execute_batch(delete).expect("remove one event"),
            Store::Postgres(conn) => conn.batch_execute(delete).expect("remove one event"),
        }
        assert!(store.updates("paper", 1, 4, &server.capacity).is_err());
        assert!(store.at("paper", 4).is_err());
    }

    #[test]
    fn damaged_compressed_checkpoints_reject_unfinished_or_concatenated_streams() {
        let value = "слой".repeat(16_384);
        let saved = encode(&value).expect("compress");
        let body = saved.strip_prefix(ZLIB).expect("compressed");
        let bytes = STANDARD.decode(body).expect("bytes");
        let mut short = bytes.clone();
        short.truncate(short.len() - 1);
        for damaged in [short, bytes.repeat(2)] {
            let data = format!("{ZLIB}{}", STANDARD.encode(damaged));
            assert!(decode::<String>(&data).is_err());
        }
    }

    #[test]
    fn large_checkpoints_reopen_without_changing_old_json_or_ignoring_damage() {
        let state = Snapshot::new(Document::benchmark());
        let json = serde_json::to_string(&state).expect("legacy checkpoint");
        let saved = encode(&state).expect("encode");
        assert!(saved.len() < json.len() / 2);
        for value in [json, saved.clone()] {
            let recovered: Snapshot = decode(&value).expect("restore");
            assert_eq!(recovered, state);
        }
        let truncated = &saved[..saved.len() / 2];
        assert!(decode::<Snapshot>(truncated).is_err());
    }
}
