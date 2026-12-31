use super::{Tree, shape::number};
use etch_core::{
    document::Layer,
    exports::{Preset, Size, unsafe_filename_char},
};
use serde_json::Value;

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    pub(super) fn exports(&mut self, layer: &mut Layer, data: &Value) {
        if data.is_null() {
            return;
        }
        let Some(entries) = data.as_array() else {
            self.issue(&layer.id, "Некорректный список настроек экспорта");
            return;
        };
        for (index, entry) in entries.iter().enumerate() {
            if layer.exports.len() == Preset::MAX_PER_LAYER {
                self.issue(
                    &layer.id,
                    "У слоя сохранены только первые 32 настройки экспорта",
                );
                break;
            }
            let n = index + 1;
            let Some((preset, simplified)) = parse(entry) else {
                self.issue(&layer.id, &format!("Пропущена настройка экспорта №{n} с неизвестным форматом или некорректным масштабом"));
                continue;
            };
            if simplified {
                self.issue(&layer.id, &format!("Настройка экспорта №{n} упрощена. Проверьте масштаб, суффикс и дополнительные параметры"));
            }
            layer.exports.push(preset);
            self.report.exports += 1;
        }
    }
}

fn parse(entry: &Value) -> Option<(Preset, bool)> {
    let source = entry["suffix"].as_str().unwrap_or_default();
    let mut suffix = source.replace(unsafe_filename_char, "_");
    suffix.truncate(suffix.floor_char_boundary(Preset::MAX_SUFFIX_BYTES));
    let simplified = suffix != source
        || !entry["suffix"].is_null() && !entry["suffix"].is_string()
        || entry["scale"].is_null()
        || entry
            .as_object()?
            .keys()
            .any(|key| !matches!(key.as_str(), "type" | "scale" | "suffix"));
    let preset = Preset {
        format: entry["type"].as_str()?.parse().ok()?,
        size: if entry["scale"].is_null() {
            Size::default()
        } else {
            Size::Scale(number(&entry["scale"])?)
        },
        suffix,
        quality: None,
    };
    preset.validate().ok()?;
    Some((preset, simplified))
}

#[cfg(test)]
mod tests {
    use crate::{
        Format, Size,
        penpot::{read, tests::archive},
    };
    use serde_json::json;

    #[test]
    fn import_reports_bad_settings_and_repairs_unsafe_suffixes_without_losing_valid_siblings() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"exports":[
                {"type":"tiff","scale":1,"suffix":""},
                {"type":"png","scale":0,"suffix":""},
                {"type":"webp","scale":1.5,"suffix":"/очень-длинный-суффикс-с-косой-чертой"},
                {"type":"svg","suffix":"-печать","flatten":true},
                {"type":"jpeg","scale":2,"suffix":"@2x"}
            ]}),
        );
        let preview = read(input, None).expect("penpot");
        let presets = &preview.document.layer("a").expect("shape").exports;
        assert_eq!(presets.len(), 3);
        assert_eq!(preview.report.exports, 3);
        assert_eq!(presets[0].suffix, "_очень-длинный-суффикс-с-к");
        assert_eq!(presets[1].size, Size::Scale(1.));
        assert_eq!(presets[2].suffix, "@2x");
        for index in 1..=4 {
            assert!(
                preview
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.layer.as_deref() == Some("a")
                        && issue.reason.contains(&format!("№{index}"))),
                "{:?}",
                preview.report.issues
            );
        }
        let input = archive(
            1,
            &["a", "b"],
            &json!({"exports":
                vec![json!({"type":"png","scale":1,"suffix":""}); 33]
            }),
        );
        let preview = read(input, None).expect("penpot");
        assert_eq!(
            preview.document.layer("a").expect("shape").exports.len(),
            32
        );
        assert_eq!(preview.report.exports, 32);
        assert_eq!(preview.report.issues.len(), 1);
    }

    #[test]
    fn touched_exports_stay_local_while_the_other_copy_follows_the_main() {
        use etch_core::{edit::Operation, scene::Scene};
        use zip::{ZipWriter, write::SimpleFileOptions};
        let input = archive(
            1,
            &["a", "b", "main", "local", "following", "different"],
            &json!({}),
        );
        let mut zip = ZipWriter::new_append(input).expect("append");
        zip.start_file(
            "files/design/components/main.json",
            SimpleFileOptions::default(),
        )
        .expect("main");
        serde_json::to_writer(
            &mut zip,
            &json!({"id":"main","mainInstanceId":"main","mainInstancePage":"p"}),
        )
        .expect("component");
        for (id, x) in [
            ("main", 200),
            ("local", 244),
            ("following", 288),
            ("different", 332),
        ] {
            let mut layer = json!({
                "id":id,"type":"frame","name":"Board","parentId":"outer","x":x,
                "y":50,"width":32,"height":24,"componentId":"main",
                "exports":[{"type":if id=="different" {"webp"} else {"png"},"scale":1,"suffix":""}]
            });
            if id == "main" {
                layer["mainInstance"] = json!(true);
            } else {
                layer["shapeRef"] = json!("main");
            }
            if id == "local" {
                layer["touched"] = json!(["exports-group"]);
            }
            zip.start_file(
                format!("files/design/pages/p/{id}.json"),
                SimpleFileOptions::default(),
            )
            .expect("shape");
            serde_json::to_writer(&mut zip, &layer).expect("layer");
        }
        let preview = read(zip.finish().expect("finish"), None).expect("penpot");
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?}",
            preview.report.issues
        );
        let change: Operation = serde_json::from_value(
            json!({"op":"set","id":"main","fields":{"exports":[{"format":"svg"}]}}),
        )
        .expect("change");
        let doc = preview.document.apply(&[change]).expect("changed").document;
        let scene = Scene::for_document(&doc, &doc.pages[0]).expect("scene");
        for (id, format) in [
            ("main", Format::Svg),
            ("local", Format::Png),
            ("following", Format::Svg),
            ("different", Format::Webp),
        ] {
            assert_eq!(
                scene.get(id).expect("instance").layer.exports[0].format,
                format,
                "{id}"
            );
        }
    }

    #[test]
    fn import_keeps_all_five_export_formats_in_order_through_a_portable_copy() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"exports":[
                {"type":"png","scale":2,"suffix":"@2x"},
                {"type":"jpeg","scale":0.75,"suffix":"-папка"},
                {"type":"webp","scale":1,"suffix":""},
                {"type":"svg","scale":1,"suffix":"-вектор"},
                {"type":"pdf","scale":1,"suffix":""}
            ]}),
        );
        let preview = read(input, None).expect("penpot");
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?}",
            preview.report.issues
        );
        let presets = &preview.document.layer("a").expect("shape").exports;
        assert_eq!(
            presets.iter().map(|p| p.format).collect::<Vec<_>>(),
            [
                Format::Png,
                Format::Jpeg,
                Format::Webp,
                Format::Svg,
                Format::Pdf
            ]
        );
        assert_eq!(presets[0].suffix, "@2x");
        assert_eq!(presets[1].size, Size::Scale(0.75));
        assert_eq!(presets[1].suffix, "-папка");
        assert_eq!(presets[3].size, Size::Scale(1.));
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("portable.etch");
        crate::portable::save(&preview.document, &path).expect("save");
        let copy = crate::portable::read(std::fs::File::open(path).expect("copy")).expect("open");
        assert_ne!(copy.document.id, preview.document.id);
        assert_eq!(
            &copy.document.layer("a").expect("portable shape").exports,
            presets
        );
    }
}
