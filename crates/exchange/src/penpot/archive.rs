use super::legacy;
use serde::de::DeserializeOwned;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    io::{Read, Seek, SeekFrom},
};
use zip::ZipArchive;

const MAX_SIZE: u64 = 512 * 1024 * 1024;
pub(super) const MAX_ENTRIES: usize = 220_000;
pub(super) const MAX_JSON: u64 = 8 * 1024 * 1024;
pub(super) const MAX_TOTAL: u64 = 384 * 1024 * 1024;

enum Content<R> {
    Zip(ZipArchive<R>),
    Legacy(HashMap<String, Vec<u8>>),
}

pub(super) struct Archive<R> {
    contents: Vec<Content<R>>,
    locations: HashMap<String, usize>,
    size: u64,
    remaining: u64,
}

impl<R: Read + Seek> Archive<R> {
    /// Бинарный экспорт v1 и ZIP v3 используют один проверяемый каталог ресурсов.
    pub fn open(mut reader: R) -> Result<Self, String> {
        let size = reader.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
        if size > MAX_SIZE {
            return Err("archive exceeds 512 MiB".into());
        }
        reader.rewind().map_err(|e| e.to_string())?;
        let mut header = [0; 9];
        if size >= header.len() as u64 {
            reader.read_exact(&mut header).map_err(|e| e.to_string())?;
            if header == legacy::MAGIC {
                return Ok(Self {
                    contents: vec![Content::Legacy(legacy::read(reader)?)],
                    locations: HashMap::new(),
                    size,
                    remaining: MAX_TOTAL,
                });
            }
            reader.rewind().map_err(|e| e.to_string())?;
        }
        let zip = ZipArchive::new(reader).map_err(|e| format!("invalid Penpot ZIP: {e}"))?;
        // file_names() уже объединяет записи с одинаковым именем в центральном каталоге.
        if zip.has_duplicate_names() {
            return Err("duplicate archive filename".into());
        }
        if zip.len() > MAX_ENTRIES {
            return Err("too many archive entries".into());
        }
        Ok(Self {
            contents: vec![Content::Zip(zip)],
            locations: HashMap::new(),
            size,
            remaining: MAX_TOTAL,
        })
    }

    /// У дополнительного архива могут совпадать имена объектов, но не ID документов.
    pub(super) fn include(&mut self, other: Self, files: &[super::FileInfo]) -> Result<(), String> {
        let index = self.contents.len();
        if other.contents.len() != 1 || index > super::MAX_LIBRARIES {
            return Err("too many linked archives".into());
        }
        let size = self.size + other.size;
        if size > MAX_SIZE {
            return Err("archives exceed 512 MiB".into());
        }
        let mut count = 0;
        let mut materialized = 0;
        for content in self.contents.iter().chain(&other.contents) {
            count += match content {
                Content::Zip(zip) => zip.len(),
                Content::Legacy(data) => {
                    materialized += data.values().map(|bytes| bytes.len() as u64).sum::<u64>();
                    data.len()
                }
            };
        }
        if count > MAX_ENTRIES {
            return Err("too many archive entries".into());
        }
        if materialized > MAX_TOTAL {
            return Err("too much embedded data".into());
        }
        self.remaining = self
            .remaining
            .checked_sub(MAX_TOTAL - other.remaining)
            .ok_or("archive entry exceeds size limit")?;
        self.size = size;
        for file in files {
            self.locations.insert(file.id.clone(), index);
        }
        self.contents.extend(other.contents);
        Ok(())
    }

    /// Отдельный файл и его дерево всегда принадлежат одному архиву.
    fn origin(&self, path: &str) -> usize {
        if self.locations.is_empty() {
            return 0;
        }
        path.strip_prefix("files/")
            .and_then(|tail| {
                tail.split_once('/')
                    .map(|(id, _)| id)
                    .or_else(|| tail.strip_suffix(".json"))
            })
            .and_then(|file| self.locations.get(file))
            .copied()
            .unwrap_or_default()
    }

    /// За один проход по каталогу выбирает записи документа и его зависимостей.
    pub fn paths<'a>(
        &self,
        files: &[&'a super::FileInfo],
    ) -> Result<HashMap<&'a str, Vec<String>>, String> {
        let mut seen = HashSet::new();
        let mut paths: HashMap<_, _> = files
            .iter()
            .map(|file| (file.id.as_str(), Vec::new()))
            .collect();
        let mut add = |index: usize, name: Cow<'_, str>| -> Result<(), String> {
            // Разные байты UTF-8 и CP437 могут декодироваться в одно не-ASCII имя.
            if name.len() > 512 || (!name.is_ascii() && !seen.insert((index, name.to_string()))) {
                return Err("long or duplicate archive filename".into());
            }
            if let Some((id, _)) = name
                .strip_prefix("files/")
                .and_then(|path| path.split_once('/'))
                && self.locations.get(id).copied().unwrap_or_default() == index
                && let Some(entries) = paths.get_mut(id)
            {
                entries.push(name.into_owned());
            }
            Ok(())
        };
        for (index, content) in self.contents.iter().enumerate() {
            match content {
                Content::Zip(zip) => {
                    for entry in zip.file_names() {
                        add(index, entry.map_err(|_| "invalid archive filename")?)?;
                    }
                }
                Content::Legacy(entries) => {
                    for name in entries.keys() {
                        add(index, Cow::Borrowed(name))?;
                    }
                }
            }
        }
        Ok(paths)
    }

    /// Пропущенная запись допустима, а повреждённая должна вернуть ошибку чтения.
    pub fn optional_json<T: DeserializeOwned>(&mut self, path: &str) -> Result<Option<T>, String> {
        let exists = match &self.contents[self.origin(path)] {
            Content::Zip(zip) => zip.index_for_name(path).is_some(),
            Content::Legacy(entries) => entries.contains_key(path),
        };
        if !exists {
            return Ok(None);
        }
        self.json(path).map(Some)
    }

    pub fn json<T: DeserializeOwned>(&mut self, path: &str) -> Result<T, String> {
        self.related_json(path, path)
    }

    /// Данные объекта читаются только там, где хранится его описание.
    pub(super) fn related_json<T: DeserializeOwned>(
        &mut self,
        origin: &str,
        path: &str,
    ) -> Result<T, String> {
        let data = self.related_bytes(origin, path, MAX_JSON)?;
        serde_json::from_slice(&data)
            .map_err(|e| format!("invalid JSON in {path} at {}:{}", e.line(), e.column()))
    }

    /// Не допускает чтения объекта из другого пакета по совпадению имени.
    pub(super) fn related_bytes(
        &mut self,
        origin: &str,
        path: &str,
        max: u64,
    ) -> Result<Vec<u8>, String> {
        let limit = self.remaining.min(max);
        let index = self.origin(origin);
        let entry = match &mut self.contents[index] {
            Content::Legacy(entries) => {
                let data = entries
                    .get(path)
                    .ok_or_else(|| format!("missing archive entry {path}"))?;
                if data.len() as u64 > limit {
                    return Err("archive entry exceeds size limit".into());
                }
                self.remaining -= data.len() as u64;
                return Ok(data.clone());
            }
            Content::Zip(zip) => zip
                .by_name(path)
                .map_err(|e| format!("cannot open {path}: {e}"))?,
        };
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

#[cfg(test)]
mod tests {
    use crate::penpot::{Package, read, tests::archive};
    use serde_json::json;
    use std::io::{Cursor, Seek as _, SeekFrom, Write as _};
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn archive_size_limit_counts_the_prefix_and_accepts_the_exact_boundary() {
        let content = archive(1, &["a", "b"], &json!({})).into_inner();
        for extra in [0, 1] {
            let mut file = tempfile::tempfile().expect("file");
            file.seek(SeekFrom::Start(
                512 * 1024 * 1024 + extra - content.len() as u64,
            ))
            .expect("offset");
            file.write_all(&content).expect("zip");
            let result = Package::open(file);
            if extra == 0 {
                assert!(result.is_ok());
            } else {
                assert!(matches!(result, Err(e) if e.contains("512 MiB")));
            }
        }
    }

    /// Проверка границ на дополнительном JSON файла без изменения его слоёв.
    fn with_entry(path: &str, bytes: &[u8]) -> Cursor<Vec<u8>> {
        let input = archive(1, &["a", "b"], &json!({}));
        let mut zip = ZipWriter::new_append(input).expect("open");
        zip.start_file(path, SimpleFileOptions::default())
            .expect("entry");
        zip.write_all(bytes).expect("write");
        zip.finish().expect("zip")
    }

    #[test]
    fn archive_names_are_checked_even_outside_the_selected_file() {
        assert!(read(with_entry(&"x".repeat(512), b""), None).is_ok());
        assert!(matches!(read(with_entry(&"x".repeat(513), b""), None),
            Err(reason) if reason.contains("filename")));
    }

    #[test]
    fn two_encodings_of_the_same_name_are_ambiguous() {
        let input = with_entry("assets/é", b"x");
        assert!(read(input.clone(), None).is_ok());
        let mut zip = ZipWriter::new_append(input).expect("append");
        zip.start_file("assets/X", SimpleFileOptions::default())
            .expect("second");
        let mut bytes = zip.finish().expect("zip").into_inner();
        // В CP437 буква é занимает один байт, в UTF-8 два. Заголовки сохраняют исходную длину.
        for start in 0..=bytes.len() - b"assets/X".len() {
            if bytes[start..].starts_with(b"assets/X") {
                bytes[start + b"assets/".len()] = 0x82;
            }
        }
        assert!(matches!(read(Cursor::new(bytes), None), Err(e) if e.contains("duplicate")));
    }

    #[test]
    fn a_valid_json_prefix_cannot_hide_a_larger_compressed_entry() {
        let mut bytes = with_entry("files/design/tokens.json", b"{} ").into_inner();
        let directory = bytes
            .windows(4)
            .rposition(|w| w == b"PK\x01\x02")
            .expect("central directory");
        // Размер в центральном каталоге занижен. После двух байтов уже получается валидный JSON.
        bytes[directory + 24..directory + 28].copy_from_slice(&2_u32.to_le_bytes());
        let mut archive = super::Archive::open(Cursor::new(bytes.clone())).expect("open");
        assert!(
            archive
                .related_bytes("files/design/tokens.json", "files/design/tokens.json", 2)
                .is_err()
        );
        assert!(read(Cursor::new(bytes), None).is_err());
    }

    #[test]
    fn an_entry_exactly_at_the_limit_still_needs_a_valid_checksum() {
        let path = "files/design/tokens.json";
        let mut bytes = with_entry(path, b"{}").into_inner();
        let directory = bytes
            .windows(4)
            .rposition(|w| w == b"PK\x01\x02")
            .expect("directory");
        bytes[directory + 16] ^= 1;
        let mut archive = super::Archive::open(Cursor::new(bytes)).expect("open");
        assert!(archive.related_bytes(path, path, 2).is_err());
    }

    #[test]
    fn every_read_counts_towards_the_uncompressed_limit() {
        const MIB: usize = 1024 * 1024;
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(
            "block",
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .expect("block");
        zip.write_all(&vec![0; 8 * MIB]).expect("write");
        let mut archive = super::Archive::open(zip.finish().expect("finish")).expect("open");
        for _ in 0..48 {
            assert_eq!(
                archive
                    .related_bytes("block", "block", 8 * MIB as u64)
                    .expect("allowed")
                    .len(),
                8 * MIB
            );
        }
        assert!(
            archive
                .related_bytes("block", "block", 8 * MIB as u64)
                .is_err()
        );
    }

    #[test]
    fn archive_entry_count_is_bounded_even_for_empty_files() {
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for index in 0..220_000 {
            zip.start_file(index.to_string(), options).expect("entry");
        }
        let input = zip.finish().expect("finish");
        assert!(super::Archive::open(input.clone()).is_ok());
        let mut zip = ZipWriter::new_append(input).expect("append");
        zip.start_file("extra", options).expect("extra");
        assert!(
            matches!(super::Archive::open(zip.finish().expect("finish")), Err(e) if e.contains("too many"))
        );
    }

    #[test]
    fn token_json_limits_apply_to_uncompressed_bytes_including_whitespace() {
        let mut content = br#"{"activeSets":[],"activeThemes":[]}"#.to_vec();
        content.resize(8 * 1024 * 1024, b' ');
        let path = "files/design/tokens-status.json";
        assert!(read(with_entry(path, &content), None).is_ok());
        content.push(b' ');
        assert!(matches!(read(with_entry(path, &content), None),
            Err(reason) if reason.contains("size limit")));
    }
}
