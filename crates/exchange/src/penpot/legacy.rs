//! Бинарный экспорт v1 до перехода Penpot на ZIP.
//! Секции последовательны. Каждая запись Fressian имеет свой набор ссылок.
mod fressian;
mod package;

use super::archive::MAX_TOTAL;
use ruzstd::decoding::StreamingDecoder;
use serde_json::Value;
use std::{
    collections::HashMap,
    io::{BufReader, Read},
};
use uuid::Uuid;

pub(super) const MAGIC: [u8; 9] = [1, 0x0b, 0x1a, 0x86, 0x50, 0x63, 0xa1, 0x5f, 0xc5];
const MAX_WINDOW: u64 = 32 * 1024 * 1024;
const MAX_RECORD: u64 = 128 * 1024 * 1024;

/// Вызывается после сигнатуры. Заявленные границы проверяются до передачи документа редактору.
pub(super) fn read(reader: impl Read) -> Result<HashMap<String, Vec<u8>>, String> {
    let mut source = Stream(reader);
    let version = u64::from_be_bytes(source.fixed()?);
    if version != 1 {
        return Err(format!("unsupported Penpot binary version {version}"));
    }
    let mut decoder =
        StreamingDecoder::new_with_max_window_size(BufReader::new(source.0), MAX_WINDOW)
            .map_err(|e| format!("invalid Penpot v1 frame: {e}"))?;
    let mut stream = Stream(decoder.by_ref().take(MAX_TOTAL + 1));
    let entries = package::unpack(&mut stream)?;
    if stream.0.read(&mut [0]).map_err(|e| e.to_string())? != 0 || stream.0.limit() == 0 {
        return Err("trailing or excessive Penpot v1 data".into());
    }
    let size = MAX_TOTAL + 1 - stream.0.limit();
    let (mut raw, frame) = decoder.into_parts();
    if !frame.is_finished()
        || (frame.content_size() != 0 && frame.content_size() != size)
        || frame
            .get_checksum_from_data()
            .is_some_and(|sum| frame.get_calculated_checksum() != Some(sum))
        || raw.read(&mut [0]).map_err(|e| e.to_string())? != 0
    {
        return Err("invalid size, checksum or end of Penpot v1 frame".into());
    }
    Ok(entries)
}

struct Stream<R>(R);

impl<R: Read> Stream<R> {
    /// Читает префикс или UUID целиком.
    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let mut bytes = [0; N];
        self.0
            .read_exact(&mut bytes)
            .map_err(|e| format!("cannot read Penpot v1 header: {e}"))?;
        Ok(bytes)
    }

    /// Разные типы записей не взаимозаменяемы.
    fn marker(&mut self, expected: u8) -> Result<(), String> {
        if self.fixed::<1>()? != [expected] {
            return Err(format!("expected Penpot v1 marker {expected}"));
        }
        Ok(())
    }

    /// Память выделяется по прочитанным байтам, а не по непроверенному заголовку.
    fn bytes(&mut self, marker: u8, max: u64) -> Result<Vec<u8>, String> {
        self.marker(marker)?;
        let size = u64::from_be_bytes(self.fixed()?);
        if size > max {
            return Err("Penpot v1 record exceeds size limit".into());
        }
        let mut data = Vec::new();
        let actual = self
            .0
            .by_ref()
            .take(size)
            .read_to_end(&mut data)
            .map_err(|e| format!("cannot read Penpot v1 record: {e}"))?;
        if actual as u64 != size {
            return Err("truncated Penpot v1 record".into());
        }
        Ok(data)
    }

    /// Объекты Fressian хранятся независимо от сырых байтов изображений.
    fn object(&mut self) -> Result<Value, String> {
        fressian::decode(&self.bytes(5, MAX_RECORD)?)
            .map_err(|e| format!("invalid Penpot v1 record: {e}"))
    }

    /// Четыре секции обязательны даже в файле без зависимостей.
    fn section(&mut self, label: &str) -> Result<(), String> {
        self.marker(4)?;
        if self.object()? != label {
            return Err(format!("missing Penpot section {label}"));
        }
        Ok(())
    }

    /// Порядок вложений должен совпадать с объявленным списком.
    fn attachment(&mut self, id: &str) -> Result<(Value, Vec<u8>), String> {
        self.marker(3)?;
        if Uuid::from_bytes(self.fixed()?).to_string() != id {
            return Err("Penpot object ID mismatch".into());
        }
        Ok((
            self.object()?,
            self.bytes(2, etch_core::media::MAX_BYTES as u64)?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::penpot::{Package, ROOT, read};
    use ruzstd::encoding::{CompressionLevel, compress_to_vec};
    use serde_json::{Value, json};
    use std::io::Cursor;

    const FILE: &str = "00112233-4455-6677-8899-aabbccddeeff";
    const OBJECT: &str = "30112233-4455-6677-8899-aabbccddeeff";
    const PAGE: &str = "10112233-4455-6677-8899-aabbccddeeff";
    const SHAPE: &str = "20112233-4455-6677-8899-aabbccddeeff";

    /// Минимальный независимый набор кодов Fressian для построения тестового архива.
    fn encode(data: &mut Vec<u8>, value: &Value) {
        match value {
            Value::String(s) => {
                if let Ok(id) = uuid::Uuid::parse_str(s) {
                    data.extend([0xc3, 0xd9, 16]);
                    data.extend(id.as_bytes());
                } else {
                    let len = u8::try_from(s.len()).expect("short test string");
                    data.push(0xe3);
                    if len >= 64 {
                        data.push(0x50);
                    }
                    data.push(len);
                    data.extend(s.as_bytes());
                }
            }
            Value::Object(map) => {
                data.extend([0xc0, 0xed]);
                for (key, v) in map {
                    if uuid::Uuid::parse_str(key).is_err() {
                        data.extend([0xca, 0xf7]);
                    }
                    encode(data, &json!(key));
                    encode(data, v);
                }
                data.push(0xfd);
            }
            Value::Array(values) => {
                data.push(0xed);
                for v in values {
                    encode(data, v);
                }
                data.push(0xfd);
            }
            Value::Null => data.push(0xf7),
            Value::Number(n) => {
                data.push(0xf8);
                data.extend(n.as_i64().expect("integer").to_be_bytes());
            }
            Value::Bool(v) => data.push(if *v { 0xf5 } else { 0xf6 }),
        }
    }

    /// Каждая секция начинается с метки и содержит независимые объекты.
    fn section(out: &mut Vec<u8>, label: &str, items: &[Value]) {
        out.push(4);
        for value in std::iter::once(&json!(label)).chain(items) {
            object(out, value);
        }
    }

    /// Объявленная длина относится только к содержимому отдельного объекта.
    fn object(out: &mut Vec<u8>, value: &Value) {
        let mut data = Vec::new();
        encode(&mut data, value);
        out.push(5);
        out.extend(u64::try_from(data.len()).expect("size").to_be_bytes());
        out.extend(data);
    }

    /// Один слой с неизменяемыми идентификаторами, кириллицей и старым полем радиуса.
    fn file() -> Value {
        json!({"id":FILE,"name":"Интерфейс","data":{"id":FILE,"pages":[PAGE],"pages-index":{
            (PAGE): {"id":PAGE,"name":"Главная","objects":{
                (ROOT):{"id":ROOT,"type":"frame","name":"Root","shapes":[SHAPE]},
                (SHAPE):{"id":SHAPE,"name":"Кнопка","type":"rect","x":11,"y":22,"width":72,"height":24,"parent-id":ROOT,"rx":6,"ry":6,
                    "fills":[{"fill-color":"#23671A","fill-opacity":1}]}
            }}
        }}})
    }

    /// Заголовок v1 не входит в поток Zstandard.
    fn frame(data: &[u8]) -> Vec<u8> {
        let mut bytes = vec![1];
        bytes.extend(800_099_563_638_710_213_u64.to_be_bytes());
        bytes.extend(1_u64.to_be_bytes());
        bytes.extend(compress_to_vec(data, CompressionLevel::Fastest));
        bytes
    }

    /// Полный файл без связанных библиотек.
    fn archive(file: Value) -> Vec<u8> {
        let mut data = Vec::new();
        section(&mut data, "v1/metadata", &[json!({"files":[FILE]})]);
        section(&mut data, "v1/files", &[file, json!([])]);
        section(&mut data, "v1/rels", &[Value::Null]);
        section(&mut data, "v1/sobjects", &[json!([])]);
        frame(&data)
    }

    /// Объекты хранилища идут после обычных элементов и имеют собственное обрамление.
    fn image_export(media: Value, attachments: &[(&str, Value, &[u8])]) -> Vec<u8> {
        let mut original = file();
        let image = &mut original["data"]["pages-index"][PAGE]["objects"][SHAPE];
        image["type"] = json!("image");
        image["metadata"] = json!({"id":"asset","mtype":media[0]["mtype"],"width":2,"height":2});
        image["fills"] = json!([]);
        let mut data = Vec::new();
        section(&mut data, "v1/metadata", &[json!({"files":[FILE]})]);
        section(&mut data, "v1/files", &[original, media]);
        section(&mut data, "v1/rels", &[json!([])]);
        section(
            &mut data,
            "v1/sobjects",
            &[json!(vec![OBJECT; attachments.len()])],
        );
        for (id, info, bytes) in attachments {
            data.push(3);
            data.extend(uuid::Uuid::parse_str(id).expect("uuid").as_bytes());
            object(&mut data, info);
            data.push(2);
            data.extend(u64::try_from(bytes.len()).expect("length").to_be_bytes());
            data.extend(*bytes);
        }
        frame(&data)
    }

    /// JPEG и WebP извлекаются по расширению объекта и остаются исходным растром.
    #[test]
    fn original_jpeg_and_webp_payloads_remain_editable_for_binary_imports() {
        use image::{DynamicImage, ImageFormat};
        for (format, mime) in [
            (ImageFormat::Jpeg, "image/jpeg"),
            (ImageFormat::WebP, "image/webp"),
        ] {
            let source = DynamicImage::new_rgb8(2, 2);
            let mut output = Cursor::new(Vec::new());
            source.write_to(&mut output, format).expect("encode");
            let bytes = output.into_inner();
            let media = json!([{"id":"asset","file-id":FILE,"media-id":OBJECT,"mtype":mime}]);
            let input = image_export(media, &[(OBJECT, json!({"content-type":mime}), &bytes)]);
            let preview = read(Cursor::new(input), None).expect("read");
            assert!(
                preview.report.issues.is_empty(),
                "{:?}",
                preview.report.issues
            );
            assert_eq!(preview.report.images, 1);
            let asset = &preview.document.images["asset"];
            assert_eq!(asset.mime(), mime);
            assert_eq!(
                asset.as_ref(),
                &etch_core::media::Raster::from_bytes(&bytes).expect("source")
            );
        }
    }

    /// Проверка сырого вложения через общий путь чтения и декодирования растра.
    #[test]
    fn legacy_media_resolves_by_storage_id_and_rejects_replaced_bytes() {
        let mut pixels = resvg::tiny_skia::Pixmap::new(2, 2).expect("pixels");
        pixels.fill(resvg::tiny_skia::Color::from_rgba8(25, 150, 225, 255));
        let bytes = pixels.encode_png().expect("png");
        let media = json!([{"id":"asset","file-id":FILE,"media-id":OBJECT,"mtype":"image/png"}]);
        let info = json!({"content-type":"image/png"});
        let duplicate = [
            (OBJECT, info.clone(), bytes.as_slice()),
            (OBJECT, info.clone(), bytes.as_slice()),
        ];
        let preview =
            read(Cursor::new(image_export(media.clone(), &duplicate)), None).expect("image");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.images, 1);
        assert_eq!(
            preview.document.images["asset"].rgba().expect("pixels"),
            pixels.data()
        );
        assert!(
            matches!(&preview.document.layer(SHAPE).expect("shape").kind,etch_core::document::Kind::Image{asset,..} if asset=="asset")
        );
        for bad in [
            vec![(PAGE, info.clone(), bytes.as_slice())],
            vec![(
                OBJECT,
                json!({"content-type":"image/jpeg"}),
                bytes.as_slice(),
            )],
            vec![(
                OBJECT,
                json!({"hash":format!("blake2b:{}","00".repeat(32))}),
                bytes.as_slice(),
            )],
            vec![(OBJECT, json!({"hash":false}), bytes.as_slice())],
            vec![(OBJECT, Value::Null, bytes.as_slice())],
            vec![
                (OBJECT, info.clone(), bytes.as_slice()),
                (OBJECT, info, &[1, 2, 3]),
            ],
        ] {
            assert!(read(Cursor::new(image_export(media.clone(), &bad)), None).is_err());
        }
        let mut wrong = media.clone();
        wrong[0]["file-id"] = json!(PAGE);
        assert!(read(Cursor::new(image_export(wrong, &duplicate)), None).is_err());
        let mut wrong = media;
        wrong
            .as_array_mut()
            .expect("list")
            .push(json!({"id":"other","media-id":OBJECT,"mtype":"image/jpeg"}));
        assert!(read(Cursor::new(image_export(wrong.clone(), &duplicate)), None).is_err());
        wrong[1]["mtype"] = json!("image/png");
        let preview =
            read(Cursor::new(image_export(wrong, &duplicate)), None).expect("shared object");
        assert_eq!(preview.report.images, 2);
        assert!(preview.report.issues.is_empty());
    }

    /// Контрольная сумма из метаданных проверяется до попытки разобрать изображение.
    #[test]
    fn validates_storage_object_digest_even_when_the_thumbnail_is_not_displayed() {
        let hash = "blake2b:bddd813c634239723171ef3fee98579b94964e3bb1cb3e427262c8c068d52319";
        let input =
            |digest: &str| image_export(json!([]), &[(OBJECT, json!({"hash":digest}), b"abc")]);
        assert!(Package::open(Cursor::new(input(hash))).is_ok());
        for bad in [
            hash.replace("bddd", "bdda"),
            hash.replacen("bd", "+d", 1),
            hash[..71].to_string(),
            format!("{hash}0"),
            hash.replace("blake2b", "other"),
        ] {
            assert!(Package::open(Cursor::new(input(&bad))).is_err());
        }
    }

    /// Для нескольких файлов отчёт и выбор исходника должны учитывать бинарную секцию связей.
    #[test]
    fn binary_relations_keep_the_main_file_and_the_dependency_page_in_order() {
        let mut doc = file();
        let mut lib = file();
        lib["id"] = json!("library");
        lib["name"] = json!("Library");
        lib["data"]["id"] = json!("library");
        lib["data"]["pages"] = json!(["40112233-4455-6677-8899-aabbccddeeff"]);
        let mut p = lib["data"]["pages-index"][PAGE].take();
        p["id"] = json!("40112233-4455-6677-8899-aabbccddeeff");
        p["objects"][ROOT]["shapes"] = json!([]);
        p["objects"].as_object_mut().expect("objects").remove(SHAPE);
        lib["data"]["pages-index"] = json!({"40112233-4455-6677-8899-aabbccddeeff":p});
        doc["data"]["plugin-data"] = json!({"vendor":{"field":"value"}});
        doc["data"]["pages-index"][PAGE]["objects"][SHAPE]["type"] = json!("frame");
        doc["data"]["pages-index"][PAGE]["options"] =
            json!({"flows":[{"id":"flow","name":"Начало","starting-frame":SHAPE}]});
        let mut data = Vec::new();
        section(
            &mut data,
            "v1/metadata",
            &[json!({"files":["library",FILE]})],
        );
        section(&mut data, "v1/files", &[lib, Value::Null, doc, json!([])]);
        section(
            &mut data,
            "v1/rels",
            &[json!([{"file-id":FILE,"library-file-id":"library"}])],
        );
        section(&mut data, "v1/sobjects", &[json!([])]);
        let pkg = Package::open(Cursor::new(frame(&data))).expect("package");
        assert_eq!(pkg.default_file().expect("main").id, FILE);
        let preview = pkg.preview(None).expect("preview");
        assert_eq!(preview.report.libraries, ["library"]);
        assert_eq!(preview.report.pages, 2);
        assert_eq!(preview.document.pages[0].id, PAGE);
        assert_eq!(preview.document.pages[0].flows[0].start, SHAPE);
        assert_eq!(
            preview.document.pages[1].id,
            "40112233-4455-6677-8899-aabbccddeeff"
        );
        assert_eq!(
            preview.document.plugin_data.as_ref().expect("data")["vendor"]["field"],
            "value"
        );
    }

    /// Узлы старого пути должны остаться доступными для правки и отмены.
    #[test]
    fn binary_path_commands_keep_cubic_handles_and_can_be_edited_and_undone() {
        use etch_core::document::Kind;
        use etch_core::edit::{Operation, Properties};
        let mut doc = file();
        let layer = &mut doc["data"]["pages-index"][PAGE]["objects"][SHAPE];
        layer["type"] = json!("path");
        layer["content"] = json!([
            {"command":"move-to","params":{"x":11,"y":22}},
            {"command":"line-to","params":{"x":83,"y":22}},
            {"command":"curve-to","params":{"c1x":82,"c1y":30,"c2x":51,"c2y":46,"x":11,"y":46}},
            {"command":"close-path"}
        ]);
        let original = read(Cursor::new(archive(doc.clone())), None)
            .expect("path")
            .document;
        let Kind::Path { path } = &original.layer(SHAPE).expect("editable").kind else {
            panic!("missing path");
        };
        assert_eq!(path.data(), "M 11 22L 83 22C 82 30 51 46 11 46Z");
        let edited = original
            .apply(&[Operation::set(
                SHAPE.into(),
                Properties {
                    fill: Some("#345678".into()),
                    ..Default::default()
                },
            )])
            .expect("edit");
        assert_eq!(
            edited.document.layer(SHAPE).expect("edited").fill,
            "#345678"
        );
        assert_eq!(
            edited
                .document
                .revert(&edited.inverse)
                .expect("undo")
                .document,
            original
        );
        let commands = &mut doc["data"]["pages-index"][PAGE]["objects"][SHAPE]["content"];
        commands[1]["relative"] = json!(true);
        commands[1]["params"] = json!({"x":72,"y":0});
        let changed = read(Cursor::new(archive(doc.clone())), None).expect("relative");
        let Kind::Path { path: relative } = &changed.document.layer(SHAPE).expect("layer").kind
        else {
            panic!("missing path");
        };
        assert!(path.equivalent(relative));
        for change in [
            json!({"command":"bad"}),
            json!({"command":"curve-to","params":{"x":0}}),
        ] {
            doc["data"]["pages-index"][PAGE]["objects"][SHAPE]["content"][1] = change;
            assert!(read(Cursor::new(archive(doc.clone())), None).is_err());
        }
    }

    /// Нарушения индекса страницы и идентификаторов должны обнаруживаться до записи.
    #[test]
    fn inconsistent_tables_and_unknown_resources_cannot_disappear_silently() {
        for (path, value) in [
            ("/data/id".to_owned(), json!("other")),
            ("/data/pages".to_owned(), json!([PAGE, PAGE])),
            (format!("/data/pages-index/{PAGE}/id"), json!("other")),
            (
                format!("/data/pages-index/{PAGE}/objects/{SHAPE}/id"),
                json!("other"),
            ),
            (format!("/data/pages-index/{PAGE}/objects"), json!(false)),
        ] {
            let mut raw = file();
            *raw.pointer_mut(&path).expect("field") = value;
            assert!(Package::open(Cursor::new(archive(raw))).is_err(), "{path}");
        }
        let mut raw = file();
        raw["data"]["tokens-lib"] = json!({"sets":[]});
        raw["data"]["colors"] = json!({"brand":{"id":"brand","name":"Color"}});
        let preview = read(Cursor::new(archive(raw.clone())), None).expect("unsupported");
        assert_eq!(preview.report.issues.len(), 2);
        raw["data"]["colors"]["brand"]["id"] = json!("other");
        assert!(Package::open(Cursor::new(archive(raw))).is_err());
    }

    /// Выявляет повреждённые контрольную сумму, метку и размер до получения документа.
    #[test]
    fn binary_sections_verify_checksums_labels_lengths_and_end_of_frame() {
        let mut archive = archive(file());
        *archive.last_mut().expect("checksum") ^= 1;
        assert!(matches!(Package::open(Cursor::new(archive)),Err(e) if e.contains("checksum")));
        let mut data = Vec::new();
        section(&mut data, "v1/metadata", &[json!({"files":[FILE]})]);
        section(&mut data, "v1/files", &[file(), json!([])]);
        section(&mut data, "v1/rels", &[Value::Null]);
        section(&mut data, "v1/sobjects", &[json!([])]);
        data.push(0);
        assert!(
            matches!(Package::open(Cursor::new(frame(&data))),Err(e) if e.contains("trailing"))
        );
        data.pop();
        data[0] = 3;
        assert!(matches!(Package::open(Cursor::new(frame(&data))),Err(e) if e.contains("marker")));
        data[0] = 4;
        data[13] = b'x';
        assert!(matches!(Package::open(Cursor::new(frame(&data))),Err(e) if e.contains("section")));
        let mut over = vec![4, 5];
        over.extend(u64::MAX.to_be_bytes());
        assert!(matches!(Package::open(Cursor::new(frame(&over))),Err(e) if e.contains("limit")));
        let truncated = [4, 5, 0, 0, 0, 0, 0, 0, 0, 3, 0];
        assert!(
            matches!(Package::open(Cursor::new(frame(&truncated))),Err(e) if e.contains("truncated"))
        );
    }

    /// В поздних записях v1 отдельные углы уже могли заменить общий радиус.
    #[test]
    fn legacy_radius_only_migrates_when_the_first_corner_is_absent() {
        let mut raw = file();
        raw["data"]["pages-index"][PAGE]["objects"][SHAPE]["r2"] = json!(2);
        let original = read(Cursor::new(archive(raw.clone())), None).expect("old corners");
        let layer = original.document.layer(SHAPE).expect("shape");
        assert!(layer.radii.is_none());
        assert_eq!(layer.radius.to_bits(), 6_f32.to_bits());
        raw["data"]["pages-index"][PAGE]["objects"][SHAPE]["r1"] = json!(11);
        let updated = read(Cursor::new(archive(raw)), None).expect("new corners");
        assert_eq!(
            updated.document.layer(SHAPE).expect("shape").radii,
            Some([11., 2., 11., 11.])
        );
    }

    /// Проверка проходит через тот же выбор файла и построитель дерева, что и у v3.
    #[test]
    fn legacy_binfile_opens_as_editable_layers_with_the_original_page_and_ids() {
        let pkg = Package::open(Cursor::new(archive(file()))).expect("binary v1");
        assert_eq!(pkg.default_file().expect("one file").name, "Интерфейс");
        let preview = pkg.preview(Some(FILE)).expect("preview");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.layers, 1);
        assert_eq!(preview.document.pages[0].id, PAGE);
        let button = preview.document.layer(SHAPE).expect("child");
        assert_eq!(button.name, "Кнопка");
        assert_eq!(button.fill, "#23671A");
        assert_eq!(button.radius.to_bits(), 6_f32.to_bits());
    }

    /// Явный размер кадра должен совпадать с объёмом всех секций даже без контрольной суммы.
    #[test]
    fn v1_frame_with_declared_size_must_match_the_actual_payload() {
        let mut data = Vec::new();
        section(&mut data, "v1/metadata", &[json!({"files":[FILE]})]);
        section(&mut data, "v1/files", &[file(), json!([])]);
        section(&mut data, "v1/rels", &[json!([])]);
        section(&mut data, "v1/sobjects", &[json!([])]);
        let size = u32::try_from(data.len()).expect("payload");
        for expected in [size, size + 1, size - 1] {
            let mut out = frame(&[])[..17].to_vec();
            // Один несжатый блок Zstandard без словаря и с четырёхбайтовым размером.
            out.extend([0x28, 0xb5, 0x2f, 0xfd, 0xa0]);
            out.extend(expected.to_le_bytes());
            out.extend(&((size << 3) | 1).to_le_bytes()[..3]);
            out.extend(&data);
            assert_eq!(read(Cursor::new(out), None).is_ok(), expected == size);
        }
    }

    /// Проверяет предельные размеры по заголовку без создания большого документа.
    #[test]
    fn record_size_limits_are_inclusive_and_window_is_bounded() {
        for size in [134_217_728_u64, 134_217_729] {
            let mut raw = vec![4, 5];
            raw.extend(size.to_be_bytes());
            let expected = if size == 134_217_728 {
                "truncated"
            } else {
                "exceeds size limit"
            };
            assert!(
                matches!(Package::open(Cursor::new(frame(&raw))),Err(reason) if reason.contains(expected))
            );
        }
        let mut encoded = archive(file());
        assert_eq!(encoded[21] & 0x20, 0);
        // Дескриптор 120 задаёт окно 32 МиБ. Следующий шаг уже превышает предел.
        encoded[22] = 121;
        assert!(matches!(Package::open(Cursor::new(&encoded)),Err(s) if s.contains("frame")));
        encoded[22] = 120;
        assert!(Package::open(Cursor::new(&encoded)).is_ok());
    }

    /// Список объектов ограничен даже при повторении одного UUID через кэш Fressian.
    #[test]
    fn attachment_count_is_checked_before_payloads() {
        for count in [220_000_i64, 220_001] {
            let mut data = Vec::new();
            section(&mut data, "v1/metadata", &[json!({"files":[FILE]})]);
            section(&mut data, "v1/files", &[file(), json!([])]);
            section(&mut data, "v1/rels", &[json!([])]);
            section(&mut data, "v1/sobjects", &[]);
            let mut list = vec![0xec, 0xf8];
            list.extend(count.to_be_bytes());
            list.push(0xcd);
            encode(&mut list, &json!(OBJECT));
            list.resize(
                list.len() + usize::try_from(count - 1).expect("count"),
                0x80,
            );
            data.push(5);
            data.extend(u64::try_from(list.len()).expect("length").to_be_bytes());
            data.extend(list);
            let expected = if count == 220_000 {
                "header"
            } else {
                "too many"
            };
            assert!(
                matches!(Package::open(Cursor::new(frame(&data))),Err(s) if s.contains(expected))
            );
        }
    }

    /// Повреждённые границы потока и подмена идентификаторов не допускают импорта.
    #[test]
    fn damaged_legacy_binfiles_do_not_produce_a_partial_document() {
        let bytes = archive(file());
        for len in [1, 9, 16, 17, 18, bytes.len() - 1] {
            assert!(read(Cursor::new(&bytes[..len]), None).is_err(), "{len}");
        }
        let mut next = bytes.clone();
        next[16] = 2;
        assert!(matches!(read(Cursor::new(next),None),Err(s) if s.contains("version 2")));
        let mut extra = bytes;
        extra.push(0);
        assert!(read(Cursor::new(extra), None).is_err());
        let mut wrong = file();
        wrong["id"] = json!(PAGE);
        assert!(read(Cursor::new(archive(wrong)), None).is_err());
        let mut orphan = file();
        orphan["data"]["pages"] = json!([]);
        assert!(read(Cursor::new(archive(orphan)), None).is_err());
    }
}
