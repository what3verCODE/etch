mod login;
use eframe::egui;
use etch_client::Client;
use etch_core::team::Identity;
pub use etch_editor::{Focus, Invite, WorkspaceLink, last_document};
pub use login::login;
use std::{path::PathBuf, time::Duration};

/// # Errors
/// Returns connection, font or GPU initialization errors before entering the editor.
pub fn run(
    client: Client,
    id: Option<&str>,
    identity: Identity,
    last: PathBuf,
    focus: Focus,
    invite: Box<Invite>,
) -> Result<(), String> {
    let (name, create, saved) = etch_editor::prepare(client, id, identity, last, focus, invite)?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(name)
            .with_inner_size([1600., 1000.])
            .with_min_inner_size([940., 640.])
            .with_icon(etch_ui::icon()),
        centered: true,
        ..eframe::NativeOptions::default()
    };
    eframe::run_native("Etch", options, create)
        .map_err(|e| format!("Не удалось открыть Etch. {e}"))?;
    // The UI is gone. Allow the worker to finish its final atomic replacement.
    if matches!(
        saved.recv_timeout(Duration::from_secs(1)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ) {
        eprintln!("Не дождался сохранения настроек Etch.");
    }
    Ok(())
}
