//! Typeface lookup shared by background scene projection and export.
use fontdb::Database;
use read_fonts::{FileRef, TableProvider as _, types::Version16Dot16};
use std::collections::HashSet;
use std::{
    fs,
    io::ErrorKind,
    path::Path,
    sync::{Arc, OnceLock},
};

struct Catalog {
    db: Arc<Database>,
    families: HashSet<String>,
}

impl Catalog {
    fn new(db: Database) -> Self {
        let families = db
            .faces()
            .flat_map(|face| face.families.iter().map(|(name, _)| name.clone()))
            .collect();
        Self {
            db: Arc::new(db),
            families,
        }
    }
}

static FONTS: OnceLock<std::sync::RwLock<Catalog>> = OnceLock::new();

fn catalog() -> &'static std::sync::RwLock<Catalog> {
    FONTS.get_or_init(|| std::sync::RwLock::new(Catalog::new(system())))
}

fn bundled(db: &mut Database) {
    for data in [
        epaint_default_fonts::UBUNTU_LIGHT,
        epaint_default_fonts::HACK_REGULAR,
    ] {
        db.load_font_data(data.to_vec());
    }
}

fn system() -> Database {
    let mut db = Database::new();
    #[cfg(not(target_arch = "wasm32"))]
    db.load_system_fonts();
    bundled(&mut db);
    db
}

fn initialize(db: Database) -> Result<(), String> {
    FONTS
        .set(std::sync::RwLock::new(Catalog::new(db)))
        .map_err(|_| "typefaces already in use".into())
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
    initialize(db)
}

#[derive(serde::Serialize)]
pub struct Typeface {
    family: String,
    weight: u16,
    italic: bool,
}

/// Проверяет файл до сохранения на сервере и до разбора таблицы коллекции.
///
/// # Errors
/// Отклоняет неподдерживаемые форматы и повреждённые или чрезмерно большие коллекции.
pub fn validate(data: &[u8]) -> Result<Vec<Typeface>, String> {
    const INVALID: &str = "Ожидается шрифт TTF, OTF или TTC (до 64 начертаний)";
    let file = FileRef::new(data).map_err(|_| INVALID)?;
    let count = match &file {
        FileRef::Font(_) => 1,
        FileRef::Collection(collection) => collection.len(),
    };
    if !(1..=64).contains(&count) {
        return Err(INVALID.into());
    }
    for font in file.fonts() {
        let font = font.map_err(|_| INVALID)?;
        let head = font.head().map_err(|_| INVALID)?;
        let maxp = font.maxp().map_err(|_| INVALID)?;
        if font.hhea().is_err()
            || !(16..=16384).contains(&head.units_per_em())
            || !matches!(head.index_to_loc_format(), 0 | 1)
            || !matches!(
                maxp.version(),
                Version16Dot16::VERSION_0_5 | Version16Dot16::VERSION_1_0
            )
            || maxp.num_glyphs() == 0
        {
            return Err(INVALID.into());
        }
    }
    let mut db = Database::new();
    db.load_font_data(data.to_vec());
    if db.len() != count as usize {
        return Err("Не удалось прочитать названия начертаний".into());
    }
    Ok(db
        .faces()
        .map(|face| Typeface {
            family: face.families[0].0.clone(),
            weight: face.weight.0,
            italic: face.style != fontdb::Style::Normal,
        })
        .collect())
}

/// Сервер добавляет уже проверенный файл без изменения текущих снимков рендера.
pub fn register(data: Vec<u8>) {
    let mut fonts = catalog()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if fonts.db.faces().any(|face| {
        matches!(&face.source,
        fontdb::Source::Binary(bytes) if bytes.as_ref().as_ref() == data)
    }) {
        return;
    }
    let mut db = (*fonts.db).clone();
    db.load_font_data(data);
    *fonts = Catalog::new(db);
}

/// Общие файлы загружаются первыми, затем локальные и встроенные.
///
/// # Errors
/// Отклоняет повторную инициализацию или повреждённые шрифты.
pub fn install(files: Vec<Vec<u8>>) -> Result<(), String> {
    let mut db = Database::new();
    for file in files {
        validate(&file)?;
        db.load_font_data(file);
    }
    #[cfg(not(target_arch = "wasm32"))]
    db.load_system_fonts();
    bundled(&mut db);
    initialize(db)
}

#[must_use]
pub fn database() -> Arc<Database> {
    Arc::clone(
        &catalog()
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .db,
    )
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
        "Ubuntu",
    ]
    .into_iter()
    .find(|family| available(family))
}

#[must_use]
pub fn available(family: &str) -> bool {
    catalog()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .families
        .contains(family)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_fonts_cover_cyrillic_without_system_or_project_files() {
        let mut db = Database::new();
        bundled(&mut db);
        for family in ["Ubuntu", "Hack"] {
            let face = db
                .faces()
                .find(|f| f.families.iter().any(|(name, _)| name == family))
                .expect("bundled family");
            assert_eq!(
                db.with_face_data(face.id, |bytes, i| {
                    let font = read_fonts::FontRef::from_index(bytes, i).expect("valid font");
                    let cmap = font.cmap().expect("character map");
                    "Привет".chars().all(|c| cmap.map_codepoint(c).is_some())
                }),
                Some(true)
            );
        }
    }

    #[test]
    fn upload_rejects_malformed_files_and_unbounded_collections() {
        assert!(validate(b"not a font").is_err());
        assert!(validate(b"ttcf\0\x01\0\0\xff\xff\xff\xff").is_err());
        let faces = validate(epaint_default_fonts::UBUNTU_LIGHT).expect("valid font");
        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0].family, "Ubuntu");
        assert!(!faces[0].italic);
    }

    #[test]
    fn upload_rejects_invalid_metrics_even_if_the_font_has_a_name() {
        let bytes = epaint_default_fonts::UBUNTU_LIGHT;
        let font = read_fonts::FontRef::new(bytes).expect("bundled font");
        for (table, offset, value) in [
            (b"head", 18, 15_u16),
            (b"head", 50, 2),
            (b"maxp", 0, 3),
            (b"maxp", 4, 0),
        ] {
            let record = font
                .table_directory()
                .table_records()
                .iter()
                .find(|r| r.tag() == read_fonts::types::Tag::new(table))
                .expect("required table");
            let pos = record.offset() as usize + offset;
            let mut damaged = bytes.to_vec();
            damaged[pos..pos + 2].copy_from_slice(&value.to_be_bytes());
            assert!(validate(&damaged).is_err(), "{table:?} at {offset}");
        }
    }
}
