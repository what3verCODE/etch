//! Отложенные зависимости экспорта Penpot.
use super::{FileInfo, Manifest, Report};
use std::{collections::BTreeSet, sync::Arc};

/// Ограничивает список потребителей реально выбранными файлами.
pub(super) fn collect(
    files: &[&FileInfo],
    manifest: &Manifest,
    report: &mut Report,
) -> Result<(), String> {
    let selected = |id: &str| files.iter().any(|file| file.id == id);
    let pending = Arc::make_mut(&mut report.external_libraries);
    for (consumer, id) in &manifest.relations {
        if selected(consumer) && !selected(id) && !manifest.library_links.contains_key(id) {
            pending
                .entry(id.clone())
                .or_default()
                .used_by
                .insert(consumer.clone());
        }
    }
    for external in &manifest.external_libraries {
        if selected(&external.id) || manifest.library_links.contains_key(&external.id) {
            continue;
        }
        // В ранних архивах без usedBy неизвестно, к какому файлу относится зависимость.
        let users: std::collections::BTreeSet<_> = external.used_by.as_ref().map_or_else(
            || [report.source.clone()].into(),
            |users| users.iter().filter(|id| selected(id)).cloned().collect(),
        );
        if users.is_empty() {
            continue;
        }
        let entry = pending.entry(external.id.clone()).or_default();
        if entry.name.is_some() || entry.slug.is_some() {
            return Err("duplicate external library".into());
        }
        entry.name.clone_from(&external.name);
        entry.slug.clone_from(&external.slug);
        entry.used_by.extend(users);
    }
    let missing = Arc::clone(&report.external_libraries);
    for id in missing.keys() {
        report.warn(None,None,&format!("Не хватает библиотеки {id}. Добавьте экспорт библиотеки при импорте или экспортируйте файл вместе с ней"));
    }
    Ok(())
}

/// Учитывает только явно переданные архивы. Компоновка не читает каталоги пользователя и не обращается к сети.
pub(super) fn attach<R: std::io::Read + std::io::Seek>(
    package: &mut super::Package<R>,
    root: &str,
    supplements: Vec<R>,
) -> Result<(), String> {
    let manifest = &mut package.manifest;
    let original = manifest.files.len();
    let mut ids: BTreeSet<_> = manifest.files.iter().map(|file| file.id.clone()).collect();
    let mut ranges = Vec::new();
    for reader in supplements {
        let other = super::Package::open(reader)?;
        let mut part = other.manifest;
        let start = manifest.files.len();
        let own: BTreeSet<_> = part.files.iter().map(|file| file.id.clone()).collect();
        if own.iter().any(|id| !ids.insert(id.clone())) {
            return Err("duplicate file ID in library archives".into());
        }
        // Чужой манифест не может объявлять зависимости от имени основного файла.
        if part.relations.iter().any(|(from, _)| !own.contains(from)) {
            return Err("foreign relation in library archive".into());
        }
        for item in &mut part.external_libraries {
            let users = item
                .used_by
                .get_or_insert_with(|| own.iter().cloned().collect());
            if users.iter().any(|user| !own.contains(user)) {
                return Err("foreign library consumer".into());
            }
        }
        package.archive.include(other.archive, &part.files)?;
        manifest.files.extend(part.files);
        manifest.relations.extend(part.relations);
        manifest.external_libraries.extend(part.external_libraries);
        ranges.push(start..manifest.files.len());
    }
    let mut reached = BTreeSet::new();
    let mut queue = vec![root.to_owned()];
    while let Some(file) = queue.pop() {
        if !reached.insert(file.clone()) {
            continue;
        }
        if reached.len() > super::MAX_LIBRARIES + 1 {
            return Err("too many linked libraries".into());
        }
        for item in &manifest.external_libraries {
            let used = item
                .used_by
                .as_ref()
                .map_or(file == root, |users| users.contains(&file));
            if !used {
                continue;
            }
            let target = if ids.contains(&item.id) {
                item.id.clone()
            } else if let Some(id) =
                matching(&mut package.archive, &manifest.files[original..], item)?
            {
                id
            } else {
                continue;
            };
            if file == target
                || manifest
                    .library_links
                    .insert(item.id.clone(), target.clone())
                    .is_some_and(|known| known != target)
            {
                return Err("ambiguous external library reference".into());
            }
            manifest.relations.push((file.clone(), target));
        }
        for (consumer, dependency) in &manifest.relations {
            if consumer == &file && ids.contains(dependency) && !reached.contains(dependency) {
                queue.push(dependency.clone());
            }
        }
    }
    if ranges.into_iter().any(|range| {
        !manifest.files[range]
            .iter()
            .any(|file| reached.contains(&file.id))
    }) {
        return Err("library archive does not match the selected document".into());
    }
    Ok(())
}

/// Для разных пространств ID допускается только единственная общая библиотека с подходящим slug.
fn matching<R: std::io::Read + std::io::Seek>(
    archive: &mut super::Archive<R>,
    candidates: &[FileInfo],
    external: &super::ExternalInfo,
) -> Result<Option<String>, String> {
    let Some(slug) = external.slug.as_deref().filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let mut result = None;
    for file in candidates {
        if slugify(&file.name) != slug {
            continue;
        }
        let data: FileInfo = archive.json(&format!("files/{}.json", file.id))?;
        if data.is_shared && result.replace(file.id.clone()).is_some() {
            return Err("ambiguous library slug, supply only one matching archive".into());
        }
    }
    Ok(result)
}

/// В экспортируемом slug пробельные разделители становятся дефисами, знаки пунктуации отбрасываются.
fn slugify(name: &str) -> String {
    name.split_whitespace()
        .map(|word| {
            word.chars()
                .filter(|ch| ch.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::linked_archive};
    use etch_core::document::Document;
    use serde_json::json;
    use std::io::Cursor;

    /// Создаёт документ с двумя ссылками на отсутствующий компонент и двумя привязками токенов.
    fn consumer(external: bool) -> Cursor<Vec<u8>> {
        linked_archive(false, |path, data| match path {
            "manifest.json" => {
                data["relations"] = json!([]);
                data["externalLibraries"] =
                    json!([{"id":"lib","name":"UI","slug":"ui","usedBy":["app"]}]);
            }
            "files/app.json" if external => data["tokensSource"] = json!("lib"),
            "files/app/pages/page/buy.json" if external => {
                data["appliedTokens"] = json!({"width":"wide","fill":"button.bg"});
            }
            _ => {}
        })
    }

    /// Выгружает только поставщика, при необходимости под другим ID в новом пространстве.
    fn provider(id: &str, title: &str, shared: bool) -> Cursor<Vec<u8>> {
        use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};
        let mut original = ZipArchive::new(linked_archive(true, |_, _| {})).expect("base");
        let mut output = ZipWriter::new(Cursor::new(Vec::new()));
        let mut write = |path: &str, data: &serde_json::Value| {
            output
                .start_file(path, SimpleFileOptions::default())
                .expect("zip");
            serde_json::to_writer(&mut output, data).expect("data");
        };
        let file = json!({"id":id,"name":title,"isShared":shared});
        write(
            "manifest.json",
            &json!({"type":"penpot/export-files","version":1,"files":[file]}),
        );
        write(&format!("files/{id}.json"), &file);
        let names = original
            .file_names()
            .filter_map(Result::ok)
            .filter(|path| path.starts_with("files/lib/"))
            .map(std::borrow::Cow::into_owned)
            .collect::<Vec<_>>();
        for entry in names {
            let path = entry.replacen("files/lib/", &format!("files/{id}/"), 1);
            let mut raw: serde_json::Value =
                serde_json::from_reader(original.by_name(&entry).expect("read")).expect("json");
            if raw["componentFile"] == "lib" {
                raw["componentFile"] = json!(id);
            }
            write(&path, &raw);
        }
        write(
            &format!("files/{id}/tokens.json"),
            &json!({"normal":{
                "wide":{"$type":"sizing","$value":"100px"},"button":{"bg":{"$type":"color","$value":"#3344FF"}}
            }}),
        );
        output.finish().expect("library")
    }

    /// Приложенный экспорт возвращает редактируемую связь, включая активный источник токенов.
    #[test]
    fn separate_archives_resolve_by_id_or_a_single_shared_slug_and_keep_nested_links() {
        for (id, title) in [("lib", "UI renamed"), ("fresh", "UI")] {
            let input = crate::penpot::Package::open(consumer(true)).expect("package");
            let preview = input
                .preview_with_libraries(None, vec![provider(id, title, true)])
                .expect("link");
            assert!(
                preview.report.issues.is_empty(),
                "{:?}",
                preview.report.issues
            );
            assert!(preview.document.external_libraries.is_empty());
            assert_eq!(preview.report.library_links["lib"], id);
            assert_eq!(preview.report.libraries, [id]);
            assert_eq!(
                preview
                    .document
                    .tokens
                    .sources
                    .as_ref()
                    .expect("sources")
                    .current(),
                id
            );
            let layer = preview.document.layer("buy").expect("linked");
            assert_eq!(layer.component.source(), Some("button"));
            assert_eq!(
                preview
                    .document
                    .layer("label")
                    .expect("label")
                    .component
                    .source(),
                Some("original")
            );
            assert_eq!(layer.bindings.len(), 2);
            let edit =
                serde_json::from_value(json!({"op":"swap_component","id":"buy","component":"red"}))
                    .expect("command");
            let changed = preview.document.apply(&[edit]).expect("swap");
            assert_eq!(
                changed
                    .document
                    .layer("buy")
                    .expect("swapped")
                    .component
                    .source(),
                Some("other")
            );
            assert_eq!(
                changed
                    .document
                    .revert(&changed.inverse)
                    .expect("undo")
                    .document,
                preview.document
            );
        }
    }

    /// Нет автоматической подмены локальными, неподходящими или неоднозначными источниками.
    #[test]
    fn conflicting_or_unrelated_supplements_cannot_supply_a_source() {
        let open = |readers| {
            crate::penpot::Package::open(consumer(true))
                .expect("package")
                .preview_with_libraries(None, readers)
        };
        assert!(open(vec![provider("new", "UI", false)]).is_err());
        assert!(open(vec![provider("other", "Palette", true)]).is_err());
        assert!(
            open(vec![
                provider("lib", "UI", true),
                provider("lib", "UI", true)
            ])
            .is_err()
        );
        assert!(open(vec![provider("app", "UI", true)]).is_err());
        assert!(
            matches!(open(vec![provider("a","UI",true),provider("b","UI!",true)]),Err(why) if why.contains("ambiguous"))
        );
        assert!(
            open(vec![
                provider("lib", "UI", true),
                provider("other", "Other", true)
            ])
            .is_err()
        );
    }

    /// Все части участвуют в проверке размера до чтения слоёв.
    #[test]
    fn split_archives_share_the_source_size_limit_including_the_prefix() {
        use std::io::{Seek as _, SeekFrom, Write as _};
        let primary = consumer(false).into_inner();
        let other = provider("lib", "UI", true).into_inner();
        let sparse = |bytes: &[u8], size: u64| {
            let mut file = tempfile::tempfile().expect("file");
            file.seek(SeekFrom::Start(size - bytes.len() as u64))
                .expect("offset");
            file.write_all(bytes).expect("data");
            file
        };
        let half = 256 * 1024 * 1024;
        for extra in [0, 1] {
            let package = crate::penpot::Package::open(sparse(&primary, half)).expect("app");
            let result = package.preview_with_libraries(None, vec![sparse(&other, half + extra)]);
            if extra == 0 {
                assert!(result.is_ok());
            } else {
                assert!(matches!(result,Err(error) if error.contains("512 MiB")));
            }
        }
    }

    /// Совпадающие имена файлов хранилища читаются в пространстве исходного архива.
    #[test]
    fn each_imported_image_comes_from_the_archive_that_declared_it() {
        use std::io::Write as _;
        use zip::{ZipWriter, write::SimpleFileOptions};
        let append = |input, file: &str, red: u8| {
            let mut pixmap = resvg::tiny_skia::Pixmap::new(1, 1).expect("pixel");
            pixmap.fill(resvg::tiny_skia::Color::from_rgba8(red, 30, 40, 255));
            let image = pixmap.encode_png().expect("png");
            let mut zip = ZipWriter::new_append(input).expect("append");
            for (path, value) in [
                (
                    format!("files/{file}/media/{file}logo.json"),
                    json!({"id":format!("{file}logo"),"mediaId":"same","mtype":"image/png"}),
                ),
                (
                    "objects/same.json".into(),
                    json!({"id":"same","size":image.len()}),
                ),
            ] {
                zip.start_file(path, SimpleFileOptions::default())
                    .expect("metadata");
                serde_json::to_writer(&mut zip, &value).expect("write");
            }
            zip.start_file("objects/same.png", SimpleFileOptions::default())
                .expect("entry");
            zip.write_all(&image).expect("bytes");
            zip.finish().expect("finish")
        };
        let package =
            crate::penpot::Package::open(append(consumer(false), "app", 30)).expect("client");
        let preview = package
            .preview_with_libraries(None, vec![append(provider("lib", "UI", true), "lib", 240)])
            .expect("preview");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let images = preview.document.images;
        assert_eq!(images.len(), 2);
        assert_ne!(images["applogo"].encoded(), images["liblogo"].encoded());
    }

    /// Ссылки не могут объявляться от имени файла из другого архива.
    #[test]
    fn supplemental_manifests_may_not_add_relations_for_the_consumer() {
        let open = |item| {
            crate::penpot::Package::open(consumer(false))
                .expect("app")
                .preview_with_libraries(None, vec![item])
        };
        for relations in [false, true] {
            let invalid = linked_archive(false, |path, data| {
                if path == "manifest.json" {
                    data["files"][0]["id"] = json!("lib");
                    if !relations {
                        data["relations"] = json!([]);
                        data["externalLibraries"] = json!([{"id":"other","usedBy":["app"]}]);
                    }
                }
            });
            assert!(matches!(open(invalid),Err(error) if error.contains("foreign")));
        }
    }

    /// Архивы без usedBy и без externalLibraries встречаются среди старых экспортов.
    #[test]
    fn legacy_dependencies_keep_their_consumer_with_or_without_a_provider() {
        for kind in ["old", "incomplete"] {
            let archive = linked_archive(false, |path, data| {
                if path == "manifest.json" && kind == "old" {
                    data["relations"] = json!([]);
                    data["externalLibraries"] = json!([{"id":"lib","name":"UI","slug":"ui"}]);
                }
            });
            let app = crate::penpot::Package::open(archive.clone()).expect("package");
            assert!(app.needs_libraries());
            let missing = app.preview(None).expect("preview");
            let external = &missing.document.external_libraries["lib"];
            assert_eq!(external.used_by, ["app".into()].into());
            assert_eq!(external.instances.len(), 2);
            let restored = crate::penpot::Package::open(archive)
                .expect("package")
                .preview_with_libraries(None, vec![provider("lib", "UI", true)])
                .expect("attach");
            assert!(
                restored.report.issues.is_empty(),
                "{:?}",
                restored.report.issues
            );
            assert!(restored.document.external_libraries.is_empty());
            assert_eq!(
                restored
                    .document
                    .layer("buy")
                    .expect("buy")
                    .component
                    .source(),
                Some("button")
            );
        }
    }

    /// Потребитель остаётся редактируемым, а привязки не подменяются локальными значениями.
    #[test]
    fn missing_sources_keep_external_metadata_layer_references_and_token_names_in_portable_copies()
    {
        let preview = read(consumer(true), None).expect("pending");
        let raw = serde_json::to_value(&preview.document).expect("document");
        let pending = &raw["external_libraries"]["lib"];
        assert_eq!(pending["name"], "UI");
        assert_eq!(pending["slug"], "ui");
        assert_eq!(pending["used_by"], json!(["app"]));
        assert_eq!(pending["token_users"], json!(["app"]));
        assert_eq!(pending["instances"]["buy"]["layer"], "button");
        assert_eq!(pending["instances"]["buy"]["component"], "blue");
        assert_eq!(pending["instances"]["label"]["layer"], "original");
        let layer = preview.document.layer("buy").expect("button");
        assert_eq!(layer.bounds.width, 100.);
        assert_eq!(layer.fill, "#3344FF");
        assert_eq!(
            serde_json::to_value(&layer.bindings).expect("bindings"),
            json!({
                "width":{"token":"wide","library":"lib"},
                "fill":{"token":"button.bg","library":"lib"}
            })
        );
        assert_eq!(preview.report.bound_layers, 1);
        let tmp = tempfile::tempdir().expect("folder");
        let path = tmp.path().join("missing.etch");
        crate::portable::save(&preview.document, &path).expect("save");
        let restored =
            crate::portable::read(std::fs::File::open(path).expect("read")).expect("copy");
        assert_ne!(restored.document.id, preview.document.id);
        let mut copy = restored.document;
        copy.id.clone_from(&preview.document.id);
        assert_eq!(copy, preview.document);
        let mut invalid = raw;
        invalid["external_libraries"]["lib"]["used_by"] = json!(["other"]);
        let doc = serde_json::from_value::<Document>(invalid).expect("data");
        assert!(doc.validate().is_err());
    }
}
