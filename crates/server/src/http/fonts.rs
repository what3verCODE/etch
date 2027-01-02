//! Общие шрифты установки. Сервер не публикует системные файлы и не принимает пути от клиента.
use super::{
    Actor, Bytes, Service, State, StatusCode,
    files::{Failure, blocking},
};
use etch_core::fonts;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::{collections::BTreeMap, fs, io::Write as _, path::Path, sync::RwLock};

pub(super) const MAX_FILE: usize = 32 * 1024 * 1024;
const MAX_TOTAL: usize = 256 * 1024 * 1024;

fn fingerprint(data: &[u8]) -> String {
    let mut id = String::with_capacity(64);
    for byte in Sha256::digest(data) {
        write!(id, "{byte:02x}").expect("write to string");
    }
    id
}

struct File {
    data: Bytes,
    faces: Vec<fonts::Typeface>,
}

#[derive(Default)]
pub(super) struct Shared(RwLock<BTreeMap<String, File>>);

impl Shared {
    pub(super) fn install(&self) -> Result<(), String> {
        let files = self
            .0
            .read()
            .map_err(|e| e.to_string())?
            .values()
            .map(|file| file.data.to_vec())
            .collect();
        fonts::install(files)
    }

    fn store(&self, profile: &Path, data: Bytes) -> Result<String, String> {
        let faces = fonts::validate(&data)?;
        let id = fingerprint(&data);
        let mut files = self.0.write().map_err(|e| e.to_string())?;
        if !files.contains_key(&id) {
            if files.values().map(|file| file.data.len()).sum::<usize>() + data.len() > MAX_TOTAL {
                return Err("Общие шрифты занимают больше 256 МиБ".into());
            }
            let dir = profile.join("fonts");
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let mut file = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
            file.write_all(&data).map_err(|e| e.to_string())?;
            let ext = match data.get(..4) {
                Some(b"ttcf") => "ttc",
                Some(b"OTTO") => "otf",
                _ => "ttf",
            };
            file.persist_noclobber(dir.join(format!("{id}.{ext}")))
                .map_err(|e| e.to_string())?;
            fonts::register(data.to_vec());
            files.insert(id.clone(), File { data, faces });
        }
        drop(files);
        Ok(id)
    }
}

pub(super) fn load(profile: &Path) -> Result<Shared, String> {
    let entries = match fs::read_dir(profile.join("fonts")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Shared::default()),
        Err(e) => return Err(e.to_string()),
    };
    let mut files = BTreeMap::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !entry.file_type().map_err(|e| e.to_string())?.is_file()
            || !path.extension().is_some_and(|ext| {
                ["ttf", "otf", "ttc"]
                    .iter()
                    .any(|e| ext.eq_ignore_ascii_case(e))
            })
        {
            continue;
        }
        let data = fs::read(path).map_err(|e| e.to_string())?;
        let faces = fonts::validate(&data)?;
        files.insert(
            fingerprint(&data),
            File {
                data: data.into(),
                faces,
            },
        );
    }
    Ok(Shared(RwLock::new(files)))
}

pub(super) async fn list(
    State(service): State<Service>,
) -> Result<axum::Json<Vec<String>>, StatusCode> {
    let files = service
        .fonts
        .0
        .read()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(axum::Json(files.keys().cloned().collect()))
}

pub(super) async fn catalog(
    State(service): State<Service>,
) -> Result<axum::Json<serde_json::Value>, StatusCode> {
    etch_mcp::TeamFonts::catalog(&service)
        .map(axum::Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

impl etch_mcp::TeamFonts for Service {
    fn upload(&self, data: Vec<u8>) -> Result<String, String> {
        self.fonts.store(&self.profile, data.into())
    }

    fn catalog(&self) -> Result<serde_json::Value, String> {
        let files = self.fonts.0.read().map_err(|e| e.to_string())?;
        Ok(serde_json::Value::Object(
            files
                .iter()
                .map(|(id, file)| (id.clone(), serde_json::json!(file.faces)))
                .collect(),
        ))
    }
}

pub(super) async fn download(
    State(service): State<Service>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<Bytes, StatusCode> {
    service
        .fonts
        .0
        .read()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .get(&id)
        .map(|file| file.data.clone())
        .ok_or(StatusCode::NOT_FOUND)
}

pub(super) async fn upload(
    State(service): State<Service>,
    axum::Extension(role): axum::Extension<Actor>,
    body: Bytes,
) -> Result<String, Failure> {
    if !matches!(role, Actor::Designer | Actor::Agent) {
        return Err((StatusCode::FORBIDDEN, "Нет прав на загрузку шрифтов".into()));
    }
    blocking(move || service.fonts.store(&service.profile, body)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_survives_reopening_the_profile() {
        let dir = tempfile::tempdir().expect("profile");
        let bytes = Bytes::from_static(epaint_default_fonts::HACK_REGULAR);
        let id = Shared::default()
            .store(dir.path(), bytes.clone())
            .expect("store");
        let shared = load(dir.path()).expect("reload");
        let files = shared.0.read().expect("catalog");
        assert_eq!(files[&id].data, bytes);
    }
}
