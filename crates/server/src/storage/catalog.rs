//! Small, rebuildable directory for the document chooser. Grants are always
//! resolved by the registry. Only the journal can supply an editable snapshot.
use super::{Result, Snapshot, Store};
use etch_core::document::valid_id;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

const IDLE: Duration = Duration::from_secs(3);

const OPEN: &str = "SELECT latest.document,latest.seq,info FROM
    (SELECT document,MAX(seq) AS seq FROM etch_events GROUP BY document) latest
    LEFT JOIN etch_catalog catalog ON latest.document=catalog.document";
// Old backups do not have a catalog. Never take the result of verification from a cache.
const VERIFY: &str =
    "SELECT document,MAX(seq),CAST(NULL AS TEXT) FROM etch_events GROUP BY document";
pub(super) const SAVE: &str = "INSERT INTO etch_catalog(document,info) VALUES ($1,$2)
    ON CONFLICT(document) DO UPDATE SET info=excluded.info";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Load {
    Open,
    Verify,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub struct Header {
    pub name: String,
    pub revision: u64,
    pub pages: usize,
    pub sequence: u64,
}

impl From<&Snapshot> for Header {
    fn from(state: &Snapshot) -> Self {
        Self {
            name: state.document.name.clone(),
            revision: state.revision,
            pages: state.document.pages.len(),
            sequence: state.sequence,
        }
    }
}

impl Header {
    fn current(&self, sequence: u64) -> bool {
        self.sequence == sequence
            && self.revision < self.sequence
            && (1..=1024).contains(&self.pages)
            && !self.name.trim().is_empty()
            && self.name.len() <= 512
    }
}

pub struct Entry {
    pub header: Header,
    pub snapshot: Option<Arc<Snapshot>>,
    // None until the journal has been replayed. A catalog header alone cannot
    // prove that even a request at the latest sequence is safe to answer.
    pub last_used: Option<Instant>,
}

impl Entry {
    pub fn loaded(state: Snapshot) -> Self {
        Self {
            header: Header::from(&state),
            snapshot: Some(Arc::new(state)),
            last_used: Some(Instant::now()),
        }
    }

    pub fn delta_start(&self, after: Option<u64>) -> Option<u64> {
        self.last_used?;
        let sequence = self.header.sequence;
        after.filter(|s| *s <= sequence && sequence - s <= 16)
    }

    pub fn take_idle(&mut self, now: Instant, pressure: bool) -> Option<Arc<Snapshot>> {
        let current = self.snapshot.as_ref()?;
        if Arc::strong_count(current) > 1 {
            self.last_used = Some(now);
            return None;
        }
        if !pressure && now.saturating_duration_since(self.last_used?) < IDLE {
            return None;
        }
        self.snapshot.take()
    }

    pub fn read(&mut self, store: &mut Store, id: &str) -> Result<Arc<Snapshot>> {
        if let Some(snapshot) = &self.snapshot {
            self.last_used = Some(Instant::now());
            return Ok(Arc::clone(snapshot));
        }
        let state = store.at(id, self.header.sequence)?;
        self.install(store, state)
    }

    pub fn install(&mut self, store: &mut Store, state: Snapshot) -> Result<Arc<Snapshot>> {
        let header = Header::from(&state);
        if self.header != header {
            store.save_header(&state.document.id, &header)?;
            self.header = header;
        }
        self.last_used = Some(Instant::now());
        Ok(Arc::clone(self.snapshot.insert(Arc::new(state))))
    }
}

impl Store {
    fn save_header(&mut self, id: &str, header: &Header) -> Result<()> {
        let info = serde_json::to_string(header)?;
        match self {
            Self::Local(conn) => {
                conn.execute(SAVE, params![id, info])?;
            }
            Self::Postgres(client) => {
                client.execute(SAVE, &[&id, &info])?;
            }
        }
        Ok(())
    }

    pub(crate) fn load(&mut self, mode: Load) -> Result<BTreeMap<String, Entry>> {
        let sql = match mode {
            Load::Open => OPEN,
            Load::Verify => VERIFY,
        };
        let rows: Vec<(String, i64, Option<String>)> = match self {
            Self::Local(conn) => conn
                .prepare(sql)?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?,
            Self::Postgres(client) => client
                .query(sql, &[])?
                .into_iter()
                .map(|row| Ok((row.try_get(0)?, row.try_get(1)?, row.try_get(2)?)))
                .collect::<Result<_>>()?,
        };

        let mut documents = BTreeMap::new();
        for (id, seq, info) in rows {
            if !valid_id(&id) {
                return Err("invalid journal identifier".into());
            }
            let sequence = u64::try_from(seq)?;
            let cached = info
                .as_deref()
                .and_then(|json| serde_json::from_str::<Header>(json).ok());
            let header = if let Some(header) = cached.filter(|h| h.current(sequence)) {
                header
            } else if mode == Load::Verify {
                // Проверяем всю историю до переноса в пустую базу, включая старые версии и отмену.
                Header::from(&self.verify_history(&id, sequence)?)
            } else {
                // Старые клиенты дописывают только журнал. Восстанавливаем каталог по одному файлу.
                let header = Header::from(&self.at(&id, sequence)?);
                self.save_header(&id, &header)?;
                header
            };
            documents.insert(
                id,
                Entry {
                    header,
                    snapshot: None,
                    last_used: None,
                },
            );
        }
        Ok(documents)
    }
}
