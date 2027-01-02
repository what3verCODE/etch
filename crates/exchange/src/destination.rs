//! Atomic no-overwrite publication for document and graphic exports.
use std::{fs::File, path::Path};

/// Публикует готовое содержимое без замены существующего файла.
///
/// # Errors
/// Ошибка записи или занятый путь назначения.
pub fn write_new(
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<(), String>,
) -> Result<(), String> {
    if path
        .try_exists()
        .map_err(|e| format!("checking destination: {e}"))?
    {
        return Err("export destination already exists".into());
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file =
        tempfile::NamedTempFile::new_in(parent).map_err(|e| format!("creating export: {e}"))?;
    write(file.as_file_mut())?;
    file.as_file()
        .sync_all()
        .map_err(|e| format!("flushing export: {e}"))?;
    file.persist_noclobber(path)
        .map_err(|e| format!("saving export: {}", e.error))?;
    Ok(())
}
