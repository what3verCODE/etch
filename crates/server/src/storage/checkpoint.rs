//! Периодические снимки ускоряют чтение. Каждое событие уже зафиксировано до начала подготовки.
use super::{CHECKPOINT_INTERVAL, Capacity, Result, Store, encode};
use crate::{Server, Snapshot};
use rusqlite::params;
use std::sync::Arc;

const LARGE: usize = 8 * 1024 * 1024;
const PREPARE_AT: u64 = CHECKPOINT_INTERVAL - 2;
const IDLE_AT: u64 = CHECKPOINT_INTERVAL / 4;
const LAST: &str = "SELECT MAX(seq) FROM etch_events WHERE document=$1 AND checkpoint IS NOT NULL";
const INSTALL: &str =
    "UPDATE etch_events SET checkpoint=$1 WHERE document=$2 AND seq=$3 AND checkpoint IS NULL";

pub(super) struct Progress {
    pub(super) bytes: usize,
    pub(super) position: u64,
}

impl Capacity {
    /// Небольшие документы сохраняем с прежним шагом в транзакции правки.
    pub(super) fn large(&self, id: &str) -> bool {
        self.bounds
            .get(id)
            .is_some_and(|entry| entry.bytes >= LARGE)
    }
}

impl Store {
    /// После запуска учитываем фактический последний снимок, в том числе из старого профиля.
    pub(super) fn previous_checkpoint(
        &mut self,
        state: &Snapshot,
        capacity: &Capacity,
    ) -> Result<u64> {
        if state.sequence == 1 {
            return Ok(0);
        }
        let id = &state.document.id;
        if let Some(last) = capacity.bounds.get(id) {
            return Ok(last.position);
        }
        let seq: i64 = match self {
            Self::Local(conn) => conn.query_row(LAST, [id], |row| row.get(0))?,
            Self::Postgres(client) => client.query_one(LAST, &[id])?.try_get(0)?,
        };
        let last = u64::try_from(seq)?;
        if last == 0 || last >= state.sequence || state.sequence - last > CHECKPOINT_INTERVAL {
            return Err("invalid journal tail".into());
        }
        Ok(last)
    }
}

impl Server {
    /// Ссылку на неизменяемое состояние отдаём только для уже подтверждённых записей.
    pub(crate) fn checkpoint_candidate(&self, id: &str) -> Option<Arc<Snapshot>> {
        let last = self.capacity.bounds.get(id)?;
        let state = self.documents.get(id)?.snapshot.as_ref()?;
        (self.capacity.large(id) && state.sequence - last.position >= PREPARE_AT)
            .then(|| Arc::clone(state))
    }

    /// Между сеансами сокращаем самый длинный хвост среди изменённых крупных документов.
    pub(crate) fn idle_checkpoint(&self) -> Option<Arc<Snapshot>> {
        self.capacity
            .bounds
            .iter()
            .filter_map(|(id, last)| {
                let state = self.documents.get(id)?.snapshot.as_ref()?;
                let gap = state.sequence - last.position;
                (last.bytes >= LARGE && gap >= IDLE_AT).then_some((gap, state))
            })
            .max_by_key(|(gap, _)| *gap)
            .map(|(_, state)| Arc::clone(state))
    }
}

/// Данные между потоками. Журнал и его соединение по-прежнему принадлежат сервису.
pub struct Prepared {
    id: String,
    sequence: u64,
    data: String,
}

impl Prepared {
    /// Сериализация и сжатие не требуют блокировки сервиса.
    pub(crate) fn new(state: &Snapshot) -> Result<Self> {
        Ok(Self {
            id: state.document.id.clone(),
            sequence: state.sequence,
            data: encode(state)?,
        })
    }

    /// Поздний результат не заменяет более свежий снимок при непрерывной серии записей.
    pub(crate) fn install(self, server: &mut Server) -> Result<()> {
        let progress = server
            .capacity
            .bounds
            .get_mut(&self.id)
            .ok_or("missing checkpoint owner")?;
        if self.sequence <= progress.position {
            return Ok(());
        }
        let seq = i64::try_from(self.sequence)?;
        let changed = match &mut server.store {
            Store::Local(conn) => {
                u64::try_from(conn.execute(INSTALL, params![self.data, self.id, seq])?)?
            }
            Store::Postgres(client) => client.execute(INSTALL, &[&self.data, &self.id, &seq])?,
        };
        if changed != 1 {
            return Err("missing checkpoint event".into());
        }
        progress.position = self.sequence;
        Ok(())
    }
}
