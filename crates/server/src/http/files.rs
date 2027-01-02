use super::{Actor, Bytes, Service, State, StatusCode};
use axum::extract::Path;
use etch_client::{Export, Imported, Output};
use etch_core::{
    document::new_id,
    protocol::{Action, Write},
    transport::MAX_JSON,
};
use etch_exchange::{penpot, portable, svg};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt::Write as _, fs, io::Cursor};

pub(super) type Fonts = BTreeMap<String, Bytes>;
type Failure = (StatusCode, String);

/// Идентификаторы зависят от содержимого. Клиент не может указать путь чтения.
pub(super) fn fonts(profile: &std::path::Path) -> Result<Fonts, String> {
    let mut result = Fonts::new();
    for entry in fs::read_dir(profile.join("fonts")).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().map_err(|e| e.to_string())?.is_file() {
            continue;
        }
        let path = entry.path();
        if !path.extension().is_some_and(|ext| {
            ["ttf", "otf", "ttc"]
                .iter()
                .any(|e| ext.eq_ignore_ascii_case(e))
        }) {
            continue;
        }
        let data = fs::read(path).map_err(|e| e.to_string())?;
        let mut id = String::with_capacity(64);
        for byte in Sha256::digest(&data) {
            write!(id, "{byte:02x}").map_err(|e| e.to_string())?;
        }
        result.insert(id, data.into());
    }
    if result.is_empty() {
        return Err("Нет шрифтов в профиле сервиса".into());
    }
    Ok(result)
}

pub(super) async fn list(State(service): State<Service>) -> axum::Json<Vec<String>> {
    axum::Json(service.fonts.keys().cloned().collect())
}

pub(super) async fn font(
    State(service): State<Service>,
    Path(id): Path<String>,
) -> Result<Bytes, StatusCode> {
    service.fonts.get(&id).cloned().ok_or(StatusCode::NOT_FOUND)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Обработка файла прервана".into(),
            )
        })?
        .map_err(|why| (StatusCode::UNPROCESSABLE_ENTITY, why))
}

pub(super) async fn import(
    State(service): State<Service>,
    axum::Extension(role): axum::Extension<Actor>,
    Path(kind): Path<String>,
    body: Bytes,
) -> Result<axum::Json<Imported>, Failure> {
    blocking(move || {
        let mut client = service.client(role)?;
        if !client.identity()?.role.can_edit() {
            return Err("forbidden".into());
        }
        let (document, report) = match kind.as_str() {
            "etch" => {
                let p = portable::read(body.as_ref())?;
                (p.document, serde_json::to_value(p.report))
            }
            "penpot" => {
                let p = penpot::read(Cursor::new(body), None)?;
                (p.document, serde_json::to_value(p.report))
            }
            "svg" => {
                let p = svg::read(body.as_ref(), "SVG")?;
                (p.document, serde_json::to_value(p.report))
            }
            _ => return Err("expected etch, penpot or svg".into()),
        };
        let report = report.map_err(|e| e.to_string())?;
        let receipt = client.write(Write {
            document: document.id.clone(),
            key: new_id(),
            action: Action::Create {
                document,
                project: None,
            },
        })?;
        Ok(axum::Json(Imported {
            document: receipt.document,
            report,
        }))
    })
    .await
}

pub(super) async fn export(
    State(service): State<Service>,
    axum::Extension(role): axum::Extension<Actor>,
    axum::Json(job): axum::Json<Export>,
) -> Result<Bytes, Failure> {
    blocking(move || {
        let mut client = service.client(role)?;
        let snapshot = client.read(&job.document)?;
        if snapshot.sequence != job.sequence {
            return Err("Макет изменился, повтори экспорт".into());
        }
        let document = &snapshot.document;
        let folder = tempfile::tempdir().map_err(|e| e.to_string())?;
        let extension = match &job.output {
            Output::Image {
                format,
                suffix: None,
                ..
            } => format.extension(),
            Output::Portable => "etch",
            Output::Pages => "pdf",
            _ => "zip",
        };
        let path = folder.path().join(format!("export.{extension}"));
        let export = |size| etch_exchange::Export {
            page: &job.page,
            layers: &job.layers,
            size,
        };
        match job.output {
            Output::Portable => {
                portable::save(document, &path)?;
            }
            Output::Pages => {
                export(etch_exchange::Size::Scale(1.)).save_multipage(document, &path)?;
            }
            Output::Presets => {
                etch_exchange::save_presets(document, &job.page, &job.layers, &path)?;
            }
            Output::Image {
                format,
                size,
                quality,
                suffix,
            } => {
                if let Some(suffix) = suffix {
                    export(size).save_zip(document, &path, format, quality, &suffix)?;
                } else {
                    export(size).save(document, &path, quality)?;
                }
            }
        }
        let info = fs::metadata(&path).map_err(|_| "Экспорт не создан")?;
        if info.len() > u64::from(MAX_JSON) {
            return Err("Размер экспорта превышает 128 МиБ".into());
        }
        fs::read(path)
            .map(Into::into)
            .map_err(|_| "Не удалось прочитать экспорт".into())
    })
    .await
}
