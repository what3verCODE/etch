//! Сеанс редактора и восстановление снимка после разрыва связи.
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
pub use browser::delay;
#[cfg(not(target_arch = "wasm32"))]
pub use native::{Account, Profile, Space};

use etch_core::exports::{Format, Size};
use etch_core::protocol::{ProjectLocation, Receipt, Reply, Request, Snapshot, Summary, Write};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Параметры экспорта не содержат локальных путей.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Export {
    pub document: String,
    pub sequence: u64,
    pub page: String,
    pub layers: Vec<String>,
    pub output: Output,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Output {
    Portable,
    Presets,
    Image {
        format: Format,
        size: Size,
        quality: Option<u8>,
        suffix: Option<String>,
    },
}

#[derive(Serialize, Deserialize)]
pub struct Imported {
    pub document: String,
    pub report: serde_json::Value,
}

#[derive(Clone)]
pub struct Remote {
    #[cfg(not(target_arch = "wasm32"))]
    host: String,
    #[cfg(not(target_arch = "wasm32"))]
    token: String,
}

pub struct Client {
    #[cfg(not(target_arch = "wasm32"))]
    connection: native::Connection,
    remote: Option<Remote>,
    reconnected: bool,
    validation: etch_core::document::ValidationCache,
}

#[cfg_attr(not(target_arch = "wasm32"), maybe_async::must_be_sync)]
#[cfg_attr(
    target_arch = "wasm32",
    expect(
        clippy::future_not_send,
        reason = "Promise браузера выполняется только в том же потоке WebAssembly"
    )
)]
impl Client {
    /// Загружает один и тот же набор гарнитур для обеих оболочек.
    ///
    /// # Errors
    /// Возвращает ошибку передачи или разбора шрифта до запуска окна.
    pub async fn load_fonts(&self) -> Result<(), String> {
        let Some(service) = self.service() else {
            return Ok(());
        };
        let ids: Vec<String> = serde_json::from_slice(&service.post("fonts", &[]).await?)
            .map_err(|e| e.to_string())?;
        let mut files = Vec::new();
        for id in ids {
            if id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err("invalid font id".into());
            }
            files.push(service.post(&format!("fonts/{id}"), &[]).await?);
        }
        etch_core::fonts::install(files)
    }

    #[must_use]
    pub const fn service(&self) -> Option<&Remote> {
        self.remote.as_ref()
    }

    /// Connection-local state such as the active selection must be registered again.
    pub const fn take_session_change(&mut self) -> bool {
        std::mem::replace(&mut self.reconnected, false)
    }

    /// # Errors
    /// Returns the server's rejection or a transport error with an unknown outcome.
    pub async fn write(&mut self, write: Write) -> Result<Receipt, String> {
        match self.request(Request::Write(write)).await? {
            Reply::Committed(receipt) => Ok(receipt),
            Reply::NotFound => Err("write outcome unknown: no saved receipt yet".into()),
            _ => Err("unexpected write response".into()),
        }
    }

    /// # Errors
    /// Fails if the service cannot list documents.
    pub async fn list(&mut self) -> Result<Vec<Summary>, String> {
        match self.request(Request::List).await? {
            Reply::Catalog(items) => Ok(items),
            _ => Err("unexpected catalog response".into()),
        }
    }

    /// Returns only projects where this session can create a document.
    ///
    /// # Errors
    /// Fails if the service cannot list destinations for the current session.
    pub async fn projects(&mut self) -> Result<std::collections::BTreeMap<String, String>, String> {
        match self.request(Request::Projects).await? {
            Reply::Projects(projects) => Ok(projects),
            _ => Err("unexpected projects response".into()),
        }
    }

    /// # Errors
    /// Returns an access error if membership has been revoked.
    pub async fn identity(&mut self) -> Result<etch_core::team::Identity, String> {
        match self.request(Request::Identity).await? {
            Reply::Identity(access) => Ok(access),
            _ => Err("invalid session identity".into()),
        }
    }

    /// # Errors
    /// Fails if the document has been removed or cannot be read.
    pub async fn read(&mut self, id: &str) -> Result<Arc<Snapshot>, String> {
        self.read_with_location(id)
            .await
            .map(|(snapshot, _)| snapshot)
    }

    /// # Errors
    /// Fails if this session cannot read the requested document.
    pub async fn read_with_location(
        &mut self,
        id: &str,
    ) -> Result<(Arc<Snapshot>, ProjectLocation), String> {
        match self
            .request(Request::Read {
                document: id.into(),
                after: None,
            })
            .await?
        {
            Reply::Snapshot(state, location) if state.document.id == id => Ok((state, location)),
            _ => Err("unexpected document response".into()),
        }
    }

    /// # Errors
    /// If a missing range cannot be recovered, the previous state remains valid.
    pub async fn sync(&mut self, state: &mut Arc<Snapshot>) -> Result<bool, String> {
        self.sync_with_location(state)
            .await
            .map(|(changed, _)| changed)
    }

    /// Returns the current location even when no document events were committed.
    ///
    /// # Errors
    /// If a missing range cannot be recovered, the previous state remains valid.
    pub async fn sync_with_location(
        &mut self,
        state: &mut Arc<Snapshot>,
    ) -> Result<(bool, ProjectLocation), String> {
        let id = state.document.id.clone();
        let reply = self
            .request(Request::Read {
                document: id.clone(),
                after: Some(state.sequence),
            })
            .await?;
        let (next, location) = match reply {
            Reply::Updates(events, location) if events.is_empty() => return Ok((false, location)),
            Reply::Updates(events, location) => {
                let mut next = state.as_ref().clone();
                if events
                    .iter()
                    .try_for_each(|e| next.receive_with_cache(e, &mut self.validation))
                    .is_err()
                {
                    self.read_with_location(&id).await?
                } else {
                    (Arc::new(next), location)
                }
            }
            Reply::Snapshot(next, location) if next.document.id == id => (next, location),
            _ => return Err("unexpected sync response".into()),
        };
        *state = next;
        Ok((true, location))
    }
}
