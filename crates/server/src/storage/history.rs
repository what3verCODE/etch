//! Проверка журнала независимо от каталога и последнего снимка.
use super::{CHECKPOINT_INTERVAL, Result, Store, decode};
use crate::{Action, Event, Record, Snapshot};
use etch_core::document::ValidationCache;
use postgres::{fallible_iterator::FallibleIterator, types::ToSql};
use rusqlite::params;

const ENTRIES: &str = "SELECT seq, author, retry_key, record FROM etch_events
    WHERE document=$1 AND seq>$2 AND seq<=$3 ORDER BY seq";

/// Сверяет индекс повторных запросов и ключ события с фактическим содержимым записи.
pub(super) fn record(
    data: &str,
    id: &str,
    sequence: u64,
    author: &str,
    key: &str,
) -> Result<Record> {
    let entry: Record = decode(data)?;
    let receipt = &entry.update.receipt;
    if entry.request.document != id
        || receipt.document != id
        || receipt.sequence != sequence
        || entry.request.key != key
        || entry.key_author() != author
    {
        return Err("inconsistent journal entry".into());
    }
    Ok(entry)
}

impl Store {
    /// Последовательное чтение одним запросом без загрузки целого диапазона в память.
    /// Возвращает false, если получателю вместо дальнейших правок нужен снимок.
    pub(super) fn read_updates(
        &mut self,
        id: &str,
        after: u64,
        until: u64,
        mut receive: impl FnMut(crate::Update) -> Result<bool>,
    ) -> Result<bool> {
        if after == until {
            return Ok(true);
        }
        let start = i64::try_from(after)?;
        let end = i64::try_from(until)?;
        let mut last = start;
        let mut step = |seq: i64, author: &str, key: &str, data: &str| {
            if seq != last + 1 {
                return Err("event sequence gap".into());
            }
            last = seq;
            receive(record(data, id, u64::try_from(seq)?, author, key)?.update)
        };
        match self {
            Self::Local(conn) => {
                let mut statement = conn.prepare_cached(ENTRIES)?;
                let mut rows = statement.query(params![id, start, end])?;
                while let Some(row) = rows.next()? {
                    if !step(
                        row.get(0)?,
                        row.get_ref(1)?.as_str()?,
                        row.get_ref(2)?.as_str()?,
                        row.get_ref(3)?.as_str()?,
                    )? {
                        return Ok(false);
                    }
                }
            }
            Self::Postgres(client) => {
                let parameters: [&(dyn ToSql + Sync); 3] = [&id, &start, &end];
                let mut rows = client.query_raw(ENTRIES, parameters)?;
                while let Some(row) = rows.next()? {
                    if !step(
                        row.try_get(0)?,
                        row.try_get(1)?,
                        row.try_get(2)?,
                        row.try_get(3)?,
                    )? {
                        return Ok(false);
                    }
                }
            }
        }
        if last != end {
            return Err("incomplete journal range".into());
        }
        Ok(true)
    }

    /// Проверяет каждое событие уже собранного архива SQLite, независимо от типа исходной БД.
    pub(super) fn verify_history(&mut self, id: &str, until: u64) -> Result<Snapshot> {
        let first = self.get(id, 1)?;
        let (Action::Create { document, .. }, Event::Created) =
            (first.request.action, first.update.event)
        else {
            return Err("missing creation event".into());
        };
        let mut state = Snapshot::new(document);
        if first.update.receipt.revision != 0 || self.at(id, 1)? != state {
            return Err("inconsistent initial checkpoint".into());
        }
        let mut validation = ValidationCache::default();
        let mut last = 1;
        for seq in 2..=until {
            let entry = self.get(id, seq)?;
            let restore = matches!(entry.update.event, Event::Restored { .. });
            if restore {
                self.replay_restore(&mut state, &entry)?;
            } else {
                state.receive_with_cache(&entry.update, &mut validation)?;
            }
            // Снимки ускоряют открытие, но не должны скрывать нечитаемую старую правку.
            let Self::Local(conn) = self else {
                return Err("expected a portable backup".into());
            };
            let checkpoint: Option<String> = conn
                .prepare_cached("SELECT checkpoint FROM etch_events WHERE document=?1 AND seq=?2")?
                .query_row(params![id, i64::try_from(seq)?], |row| row.get(0))?;
            if let Some(data) = checkpoint {
                if decode::<Snapshot>(&data)? != state {
                    return Err("checkpoint differs from journal".into());
                }
                last = seq;
            } else if restore || seq - last >= CHECKPOINT_INTERVAL {
                return Err("missing checkpoint".into());
            }
        }
        Ok(state)
    }

    /// Восстановление версии заменяет документ целиком. При отмене берём состояние перед заменой.
    fn replay_restore(&mut self, state: &mut Snapshot, entry: &Record) -> Result<()> {
        let Event::Restored { change, previous } = &entry.update.event else {
            return Err("expected restoration".into());
        };
        let receipt = &entry.update.receipt;
        if *previous != state.sequence
            || change.sequence != receipt.sequence
            || change.revision != state.revision + 1
            || receipt.revision != change.revision
        {
            return Err("inconsistent restoration".into());
        }
        let id = &state.document.id;
        let target = match entry.request.action {
            Action::RestoreVersion { version, .. }
                if state.versions.iter().any(|marker| marker.id == version) =>
            {
                version
            }
            Action::Undo { revision, .. } if revision == state.revision => {
                let last = state.history.last().ok_or("missing restoration")?;
                let Event::Restored { previous, .. } = self.get(id, last.sequence)?.update.event
                else {
                    return Err("missing restoration".into());
                };
                previous
            }
            _ => return Err("invalid restoration source".into()),
        };
        let saved = self.at(id, target)?;
        state.document = state.document.restore(saved.document)?;
        state.history.push(change.clone());
        state.revision = change.revision;
        state.sequence = change.sequence;
        Ok(())
    }
}
