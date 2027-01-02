//! Typeface lookup shared by background scene projection and export.
use fontdb::Database;
use std::collections::HashSet;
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

/// Устанавливает полученные от сервиса шрифты до первого построения сцены.
///
/// # Errors
/// Отклоняет повторную инициализацию или повреждённые шрифты.
pub fn install(files: Vec<Vec<u8>>) -> Result<(), String> {
    let mut db = Database::new();
    for file in files {
        let before = db.len();
        db.load_font_data(file);
        if db.len() == before {
            return Err("Не удалось прочитать шрифт проекта".into());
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

/// Для недостающего глифа Penpot сначала использует Noto Sans. Остальные варианты есть в стеке окна.
#[must_use]
pub fn fallback_family() -> Option<&'static str> {
    [
        "Noto Sans",
        "Segoe UI",
        "Arial",
        "Helvetica",
        "DejaVu Sans",
        "Liberation Sans",
    ]
    .into_iter()
    .find(|family| available(family))
}

#[must_use]
pub fn available(family: &str) -> bool {
    static FAMILIES: OnceLock<HashSet<&'static str>> = OnceLock::new();
    FAMILIES
        .get_or_init(|| {
            database()
                .faces()
                .flat_map(|face| face.families.iter().map(|(name, _)| name.as_str()))
                .collect()
        })
        .contains(family)
}
