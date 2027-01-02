//! Единственный фоновый поток готовит снимок без очереди больших документов.
use crate::{Server, Snapshot, storage::checkpoint::Prepared};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
};

pub(super) type Sender = mpsc::SyncSender<Arc<Snapshot>>;

/// При недоступности потока сервис продолжает сохранять обязательные снимки вместе с правками.
pub(super) fn start(state: Arc<Mutex<Server>>) -> (Option<Sender>, Option<thread::JoinHandle<()>>) {
    let (send, receive) = mpsc::sync_channel::<Arc<Snapshot>>(0);
    let task = thread::Builder::new()
        .name("etch-checkpoint".into())
        .spawn(move || {
            for snapshot in receive {
                let prepared = Prepared::new(&snapshot);
                drop(snapshot);
                let result = prepared.and_then(|data| {
                    let mut server = state.lock().map_err(|_| "service unavailable")?;
                    data.install(&mut server)
                });
                if let Err(error) = result {
                    eprintln!("Etch: не удалось подготовить снимок. {error}");
                }
            }
        });
    match task {
        Ok(task) => (Some(send), Some(task)),
        Err(error) => {
            eprintln!("Etch: запись снимков продолжится синхронно. {error}");
            (None, None)
        }
    }
}
