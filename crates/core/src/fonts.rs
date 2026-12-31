//! Typeface lookup shared by background scene projection and export.
use fontdb::{Database, Family, Query};
use std::{
    fs,
    io::ErrorKind,
    path::Path,
    sync::{Arc, OnceLock},
};

static FONTS: OnceLock<Arc<Database>> = OnceLock::new();

fn system() -> Database {
    let mut db = Database::new();
    db.load_system_fonts();
    db
}

/// Register extra local typefaces before opening the first window or MCP session.
///
/// # Errors
/// Returns an error if the optional fonts directory cannot be read.
pub fn load_profile(profile: &Path) -> Result<(), String> {
    let entries = match fs::read_dir(profile.join("fonts")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot open fonts directory: {e}")),
    };
    let mut db = system();
    for entry in entries {
        let path = entry.map_err(|e| format!("cannot list fonts: {e}"))?.path();
        let extension = path
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default();
        if matches!(
            extension.to_ascii_lowercase().as_str(),
            "ttf" | "otf" | "ttc"
        ) {
            db.load_font_file(&path)
                .map_err(|e| format!("cannot load typeface: {e}"))?;
        }
    }
    FONTS
        .set(Arc::new(db))
        .map_err(|_| "typefaces already in use".into())
}

#[must_use]
pub fn database() -> &'static Arc<Database> {
    FONTS.get_or_init(|| Arc::new(system()))
}

#[must_use]
pub fn available(family: &str) -> bool {
    database()
        .query(&Query {
            families: &[Family::Name(family)],
            ..Query::default()
        })
        .is_some()
}
