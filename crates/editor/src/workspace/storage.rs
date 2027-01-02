//! Best-effort profile storage, outside the document and its access-control data.
use super::{Options, Visit};
use etch_core::document::{new_id, valid_id};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read as _, Write as _},
    path::Path,
    sync::mpsc::Sender,
    thread,
    time::{Duration, Instant},
};

const LIMIT: u64 = 1 << 20;
const MAX_DOCUMENTS: usize = 32;
const MAX_CAMERAS: usize = 4096;

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Data {
    pub options: Options,
    pub recent: Vec<Visit>,
}

impl Data {
    pub fn load(last: &Path) -> Self {
        match Self::read(last) {
            Ok(data) => data,
            Err(error) => {
                eprintln!("Не удалось прочитать настройки Etch. {error}");
                Self::default()
            }
        }
    }

    fn read(last: &Path) -> io::Result<Self> {
        let Some(bytes) = read(&last.with_file_name("workspace.json"), LIMIT)? else {
            return Ok(Self::default());
        };
        let mut data: Self = serde_json::from_slice(&bytes).map_err(|error| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "ошибка формата настроек ({:?}), строка {}, столбец {}",
                    error.classify(),
                    error.line(),
                    error.column()
                ),
            )
        })?;
        data.recent.retain_mut(|visit| {
            visit
                .cameras
                .retain(|id, position| valid_id(id) && position.valid());
            valid_id(&visit.id) && valid_id(&visit.page) && visit.cameras.len() <= 1024
        });
        data.trim();
        Ok(data)
    }

    pub fn remember(&mut self, visit: Visit) {
        self.recent.retain(|item| item.id != visit.id);
        self.recent.insert(0, visit);
        self.trim();
    }

    fn trim(&mut self) {
        self.recent.truncate(MAX_DOCUMENTS);
        let mut count = 0;
        self.recent.retain(|visit| {
            count += visit.cameras.len();
            count <= MAX_CAMERAS
        });
    }
}

pub struct Save {
    pub(super) visit: Option<Visit>,
    pub(super) options: Option<(Options, Options)>,
    pub(super) finished: Sender<()>,
}

impl Save {
    pub fn save(self, last: &Path) -> io::Result<()> {
        let result = self.persist(last);
        // Disconnect only after the replacement has completed, including on failure.
        drop(self.finished);
        result
    }

    fn persist(&self, last: &Path) -> io::Result<()> {
        // Windows of the same profile may be editing different documents.
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(last.with_file_name("workspace.lock"))?;
        let start = Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock)
                    if start.elapsed() < Duration::from_millis(100) =>
                {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => return Err(error.into()),
            }
        }
        let mut data = match Data::read(last) {
            Ok(data) => data,
            Err(error)
                if error.kind() == ErrorKind::InvalidData
                    || error.kind() == ErrorKind::UnexpectedEof =>
            {
                Data::default()
            }
            Err(error) => return Err(error),
        };
        if let Some(visit) = &self.visit {
            data.remember(visit.clone());
        }
        if let Some((before, after)) = self.options {
            data.options.update(before, after);
        }
        let bytes = serde_json::to_vec(&data)?;
        if bytes.len() as u64 > LIMIT {
            return Err(io::Error::other("слишком большой файл настроек"));
        }
        replace(&last.with_file_name("workspace.json"), &bytes)
    }
}

/// A missing or unreadable local marker must never prevent access to the catalog.
#[must_use]
pub fn last_document(path: &Path) -> Option<String> {
    match read(path, 128) {
        Ok(Some(bytes)) => match String::from_utf8(bytes) {
            Ok(id) if valid_id(&id) => Some(id),
            Ok(_) | Err(_) => {
                eprintln!("Не удалось прочитать идентификатор последнего документа.");
                None
            }
        },
        Ok(None) => None,
        Err(error) => {
            eprintln!("Не удалось прочитать последний документ. {error}");
            None
        }
    }
}

pub fn remember_last(path: &Path, id: &str) -> io::Result<()> {
    replace(path, id.as_bytes())
}

fn read(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = vec![];
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "слишком большой файл настроек",
        ));
    }
    Ok(Some(bytes))
}

fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = path.with_file_name(format!(".etch-{}.tmp", new_id()));
    let mut file = File::create_new(&temporary)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_data());
    drop(file);
    let result = result.and_then(|()| fs::rename(&temporary, path));
    if result.is_err()
        && let Err(error) = fs::remove_file(temporary)
    {
        eprintln!("Не удалось убрать временный файл настроек Etch. {error}");
    }
    result
}
