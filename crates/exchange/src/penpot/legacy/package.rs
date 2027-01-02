//! Приводит секции v1 к тому же каталогу, из которого строится документ v3.
//! Файлы на диске не создаются.
use super::{
    super::archive::{MAX_ENTRIES, MAX_JSON, MAX_TOTAL},
    Stream,
};
use blake2::{Blake2b256, Digest as _};
use serde_json::{Map, Value, json};
use std::{collections::HashMap, io::Read};

#[derive(Default)]
struct Catalog {
    entries: HashMap<String, Vec<u8>>,
    size: u64,
    media: HashMap<String, String>,
}

/// Связи хранятся после самих файлов. Выбрать основной документ можно лишь в конце.
pub(super) fn unpack(stream: &mut Stream<impl Read>) -> Result<HashMap<String, Vec<u8>>, String> {
    let mut catalog = Catalog::default();
    stream.section("v1/metadata")?;
    let metadata = stream.object()?;
    let ids = metadata["files"]
        .as_array()
        .ok_or("missing Penpot v1 file IDs")?;
    stream.section("v1/files")?;
    let mut files = Vec::new();
    for file in ids {
        let id = identifier(file)?;
        let mut data = stream.object()?;
        files.push(catalog.file(id, &mut data)?);
        if let Some(media) = optional_list(&stream.object()?)? {
            for item in media {
                catalog.media(id, item)?;
            }
        }
    }
    stream.section("v1/rels")?;
    let raw = stream.object()?;
    let mut relations = Vec::new();
    if let Some(links) = optional_list(&raw)? {
        for link in links {
            relations.push((
                identifier(&link["fileId"])?,
                identifier(&link["libraryFileId"])?,
            ));
        }
    }
    catalog.json(
        "manifest.json".into(),
        &json!({"type":"penpot/export-files","version":1,"files":files,"relations":relations}),
    )?;
    stream.section("v1/sobjects")?;
    catalog.attachments(stream)?;
    Ok(catalog.entries)
}

/// Дополнительные списки в старых экспортерах могли иметь значение nil.
fn optional_list(value: &Value) -> Result<Option<&[Value]>, String> {
    match value {
        Value::Array(values) => Ok(Some(values)),
        Value::Null => Ok(None),
        _ => Err("invalid Penpot v1 list".into()),
    }
}

/// Идентификаторы становятся отдельными сегментами пути в каталоге.
fn identifier(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .filter(|id| etch_core::document::valid_id(id))
        .ok_or_else(|| "invalid Penpot v1 identifier".into())
}

impl Catalog {
    /// Ограничивает и итоговое представление после раскрытия ссылок Fressian.
    fn put(&mut self, path: String, bytes: Vec<u8>) -> Result<(), String> {
        self.size += bytes.len() as u64;
        if self.size > MAX_TOTAL || self.entries.len() >= MAX_ENTRIES {
            return Err("Penpot v1 catalog exceeds limit".into());
        }
        if self.entries.insert(path, bytes).is_some() {
            return Err("duplicate Penpot v1 entry".into());
        }
        Ok(())
    }

    /// Проверяет длину каждой отдельной записи общего каталога.
    fn json(&mut self, path: String, value: &Value) -> Result<(), String> {
        let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_JSON {
            return Err("Penpot v1 JSON entry exceeds limit".into());
        }
        self.put(path, bytes)
    }

    /// Метаданные файла и содержимое должны относиться к одному и тому же UUID.
    fn file(&mut self, id: &str, raw: &mut Value) -> Result<Value, String> {
        if raw["id"] != id || raw["data"]["id"] != id {
            return Err("Penpot v1 file ID mismatch".into());
        }
        let info = json!({"id":id,"name":raw["name"]});
        let prefix = format!("files/{id}");
        self.json(format!("{prefix}.json"), &info)?;
        let data = &mut raw["data"];
        self.pages(&prefix, data)?;
        for kind in ["components", "typographies", "colors"] {
            if data[kind].is_null() {
                continue;
            }
            for (key, value) in data[kind]
                .as_object()
                .ok_or("invalid Penpot v1 resource table")?
            {
                if identifier(&value["id"])? != key {
                    return Err("Penpot v1 resource ID mismatch".into());
                }
                self.json(format!("{prefix}/{kind}/{key}.json"), value)?;
            }
        }
        if !data["pluginData"].is_null() {
            self.json(format!("{prefix}/plugin-data.json"), &data["pluginData"])?;
        }
        // Внутреннее представление токенов v1 не является DTCG. Потеря должна попасть в отчёт.
        if !data["tokensLib"].is_null() {
            self.json(format!("{prefix}/legacy-tokens.json"), &data["tokensLib"])?;
        }
        Ok(info)
    }

    /// В v1 порядок страниц хранится отдельно от индекса их содержимого.
    fn pages(&mut self, prefix: &str, data: &mut Value) -> Result<(), String> {
        let Value::Object(mut pages) = data["pagesIndex"].take() else {
            return Err("missing Penpot v1 page index".into());
        };
        let order = data["pages"].as_array().ok_or("missing Penpot v1 pages")?;
        for (index, page_id) in order.iter().enumerate() {
            let id = identifier(page_id)?;
            let mut page = pages
                .remove(id)
                .ok_or("missing or duplicate Penpot v1 page")?;
            if page["id"] != id {
                return Err("Penpot v1 page ID mismatch".into());
            }
            let Value::Object(shapes) = page["objects"].take() else {
                return Err("missing Penpot v1 objects".into());
            };
            for (key, mut shape) in shapes {
                if identifier(&shape["id"])? != key {
                    return Err("Penpot v1 layer ID mismatch".into());
                }
                normalize_shape(&mut shape)?;
                self.json(format!("{prefix}/pages/{id}/{key}.json"), &shape)?;
            }
            page["index"] = Value::from(index);
            if page["options"]["flows"].is_array() {
                let mut flows = Map::new();
                for flow in page["options"]["flows"]
                    .as_array()
                    .ok_or("invalid Penpot v1 flows")?
                {
                    let key = identifier(&flow["id"])?;
                    if flows.insert(key.into(), flow.clone()).is_some() {
                        return Err("duplicate Penpot v1 flow".into());
                    }
                }
                page["flows"] = Value::Object(flows);
            }
            self.json(format!("{prefix}/pages/{id}.json"), &page)?;
        }
        if !pages.is_empty() {
            return Err("unlisted Penpot v1 page".into());
        }
        Ok(())
    }

    /// Один и тот же объект хранилища может использоваться несколькими файлами.
    fn media(&mut self, file: &str, item: &Value) -> Result<(), String> {
        let id = identifier(&item["id"])?;
        let object = identifier(&item["mediaId"])?;
        let mime = item["mtype"].as_str().ok_or("missing media type")?;
        if (!item["fileId"].is_null() && item["fileId"] != file)
            || self
                .media
                .insert(object.into(), mime.into())
                .is_some_and(|other| other != mime)
        {
            return Err("conflicting Penpot v1 media metadata".into());
        }
        self.json(format!("files/{file}/media/{id}.json"), item)
    }

    /// Проверяет контрольные суммы и не хранит миниатюры, не используемые документом.
    fn attachments(&mut self, stream: &mut Stream<impl Read>) -> Result<(), String> {
        let objects = stream.object()?;
        let ids = objects
            .as_array()
            .ok_or("missing Penpot v1 storage objects")?;
        if ids.len() > MAX_ENTRIES {
            return Err("too many Penpot v1 storage objects".into());
        }
        let mut seen = HashMap::new();
        for object in ids {
            let id = identifier(object)?;
            let (meta, bytes) = stream.attachment(id)?;
            let digest: [u8; 32] = Blake2b256::digest(&bytes).into();
            if !meta.is_object() || !checksum_matches(&meta["hash"], &digest) {
                return Err("invalid Penpot v1 attachment metadata or checksum".into());
            }
            if let Some(previous) = seen.insert(id, digest) {
                if previous != digest {
                    return Err("conflicting Penpot v1 attachments".into());
                }
                continue;
            }
            if let Some(mime) = self.media.get(id) {
                if !meta["contentType"].is_null() && meta["contentType"] != *mime {
                    return Err("Penpot v1 media type mismatch".into());
                }
                // Неподдерживаемые форматы распознает общий импортёр и перечислит в отчёте.
                let ext = super::super::image_extension(mime).unwrap_or("bin");
                self.json(
                    format!("objects/{id}.json"),
                    &json!({"id":id,"size":bytes.len()}),
                )?;
                self.put(format!("objects/{id}.{ext}"), bytes)?;
            }
        }
        Ok(())
    }
}

/// Часть ранних экспортов не содержит хеша. Указанный хеш должен совпасть целиком.
fn checksum_matches(value: &Value, digest: &[u8; 32]) -> bool {
    if value.is_null() {
        return true;
    }
    let Some(hex) = value.as_str().and_then(|s| s.strip_prefix("blake2b:")) else {
        return false;
    };
    hex.len() == 64
        && hex.bytes().all(|c| c.is_ascii_hexdigit())
        && hex
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .zip(digest)
            .all(|(pair, byte)| {
                std::str::from_utf8(pair).is_ok_and(|s| u8::from_str_radix(s, 16) == Ok(*byte))
            })
}

/// Старые прямоугольники имеют один радиус, а пути представлены командами.
fn normalize_shape(shape: &mut Value) -> Result<(), String> {
    if shape["r1"].is_null() && !shape["rx"].is_null() {
        let radius = shape["rx"]
            .as_number()
            .ok_or("invalid Penpot v1 radius")?
            .clone();
        for corner in ["r1", "r2", "r3", "r4"] {
            shape[corner] = Value::Number(radius.clone());
        }
    }
    if shape["type"] == "path"
        && let Some(commands) = shape["content"].as_array()
    {
        let mut path = String::new();
        for command in commands {
            let (op, fields): (char, &[&str]) = match command["command"].as_str() {
                Some("move-to") => ('M', &["x", "y"]),
                Some("line-to") => ('L', &["x", "y"]),
                Some("curve-to") => ('C', &["c1x", "c1y", "c2x", "c2y", "x", "y"]),
                Some("close-path") => ('Z', &[]),
                _ => return Err("unknown Penpot v1 path command".into()),
            };
            path.push(if command["relative"] == true {
                op.to_ascii_lowercase()
            } else {
                op
            });
            for field in fields {
                let coordinate = command["params"][*field]
                    .as_number()
                    .ok_or("invalid Penpot v1 path coordinate")?;
                path.push(' ');
                path.push_str(&coordinate.to_string());
            }
        }
        shape["content"] = Value::String(path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Catalog, MAX_TOTAL};
    use serde_json::Value;

    /// Учитывается весь раскрытый каталог, включая записи разных типов.
    #[test]
    fn the_last_allowed_byte_can_be_read_but_no_other_record_fits() {
        let mut catalog = Catalog {
            size: MAX_TOTAL - 5,
            ..Catalog::default()
        };
        catalog.put("picture".into(), vec![1]).expect("first");
        catalog.json("value".into(), &Value::Null).expect("last");
        assert!(catalog.put("more".into(), vec![0]).is_err());
    }

    /// ASCII-строка занимает два дополнительных байта при записи в JSON.
    #[test]
    fn json_size_counts_quotes_and_is_inclusive() {
        let mut catalog = Catalog::default();
        for size in [8_388_608, 8_388_609] {
            let value = Value::String("x".repeat(size - 2));
            assert_eq!(
                catalog.json(size.to_string(), &value).is_ok(),
                size == 8_388_608
            );
        }
    }
}
