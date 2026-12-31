use serde::de::DeserializeOwned;
use std::{
    collections::HashSet,
    io::{Read, Seek, SeekFrom},
};
use zip::ZipArchive;

const MAX_SIZE: u64 = 512 * 1024 * 1024;
const MAX_JSON: u64 = 8 * 1024 * 1024;
const MAX_TOTAL: u64 = 384 * 1024 * 1024;

pub(super) struct Archive<R> {
    zip: ZipArchive<R>,
    remaining: u64,
}

impl<R: Read + Seek> Archive<R> {
    pub fn open(mut reader: R) -> Result<Self, String> {
        let size = reader.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
        if size > MAX_SIZE {
            return Err("archive exceeds 512 MiB".into());
        }
        reader.rewind().map_err(|e| e.to_string())?;
        let zip = ZipArchive::new(reader).map_err(|e| format!("invalid Penpot ZIP: {e}"))?;
        if zip.len() > 220_000 {
            return Err("too many archive entries".into());
        }
        Ok(Self {
            zip,
            remaining: MAX_TOTAL,
        })
    }

    pub fn paths(&self, prefix: &str) -> Result<Vec<String>, String> {
        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        for entry in self.zip.file_names() {
            let name = entry.map_err(|_| "invalid archive filename")?;
            if name.len() > 512 || !seen.insert(name.clone()) {
                return Err("long or duplicate archive filename".into());
            }
            if name.starts_with(prefix) {
                paths.push(name.into_owned());
            }
        }
        Ok(paths)
    }

    pub fn json<T: DeserializeOwned>(&mut self, path: &str) -> Result<T, String> {
        let data = self.bytes(path, MAX_JSON)?;
        serde_json::from_slice(&data)
            .map_err(|e| format!("invalid JSON in {path} at {}:{}", e.line(), e.column()))
    }

    pub fn bytes(&mut self, path: &str, max: u64) -> Result<Vec<u8>, String> {
        let entry = self
            .zip
            .by_name(path)
            .map_err(|e| format!("cannot open {path}: {e}"))?;
        let limit = self.remaining.min(max);
        if entry.size() > limit {
            return Err("archive entry exceeds size limit".into());
        }
        let mut data = Vec::new();
        let size = entry
            .take(limit + 1)
            .read_to_end(&mut data)
            .map_err(|e| format!("cannot read {path}: {e}"))?;
        if size as u64 > limit {
            return Err("archive entry exceeds size limit".into());
        }
        self.remaining -= size as u64;
        Ok(data)
    }
}
