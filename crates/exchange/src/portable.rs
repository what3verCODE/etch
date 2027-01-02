//! Transfer one editable document. Accounts, grants and journal events live outside Document.
use crate::destination::write_new;
use etch_core::{
    document::{Document, Layer, new_id},
    library,
};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufWriter, Read, Write as _},
    path::Path,
    sync::Arc,
};

const FORMAT: &str = "etch/document";
const VERSION: u32 = 1;
const MAX_SIZE: u64 = 128 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(rename = "type")]
    kind: String,
    version: u32,
    document: Document,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub name: String,
    pub pages: usize,
    pub layers: usize,
    pub images: usize,
    pub typographies: usize,
    pub themes: usize,
    pub issues: Vec<String>,
}

pub struct Preview {
    pub document: Document,
    pub report: Report,
}

fn count(layers: &[Arc<Layer>]) -> usize {
    layers.iter().map(|layer| 1 + count(layer.children())).sum()
}

fn describe(document: &Document) -> Report {
    let issues = document.pages.iter().filter(|page| page.library.is_some())
        .map(|page| {
            let name = &page.name;
            format!("Библиотека «{name}» станет локальной страницей без обновлений из исходного документа")
        })
        .collect();
    Report {
        name: document.name.clone(),
        pages: document.pages.len(),
        layers: document.pages.iter().map(|p| count(&p.layers)).sum(),
        images: document.images.len(),
        typographies: document.typographies.len(),
        themes: document.tokens.themes.len(),
        issues,
    }
}

// A copy has no history. Do not retain tombstones from its previous undo journal.
fn copy(source: &Document, id: &str) -> Document {
    let mut document = Document::new(id, &source.name, source.pages.clone());
    document.plugin_data.clone_from(&source.plugin_data);
    document.images = source.images.clone();
    document
        .deleted_components
        .clone_from(&source.deleted_components);
    document.colors = Arc::clone(&source.colors);
    document.typographies = Arc::clone(&source.typographies);
    document.tokens = Arc::clone(&source.tokens);
    document.external_libraries = Arc::clone(&source.external_libraries);
    document
}

/// Save all pages, local component definitions and media without replacing an existing file.
///
/// # Errors
/// Returns an error for an invalid document, occupied path, oversized file or failed write.
pub fn save(document: &Document, path: &Path) -> Result<Report, String> {
    document.validate()?;
    let data = File {
        kind: FORMAT.to_owned(),
        version: VERSION,
        document: copy(document, &document.id),
    };
    write_new(path, |file| {
        let mut writer = BufWriter::new(file);
        serde_json::to_writer(&mut writer, &data)
            .map_err(|why| format!("Запись .etch не удалась. {why}"))?;
        writer.flush().map_err(|why| why.to_string())?;
        if writer
            .get_ref()
            .metadata()
            .map_err(|why| why.to_string())?
            .len()
            > MAX_SIZE
        {
            return Err("Размер .etch превышает 128 МиБ".into());
        }
        Ok(())
    })?;
    Ok(describe(document))
}

/// Prepare an independent document. External source IDs cannot reconnect across profiles.
///
/// # Errors
/// Rejects invalid files, unsupported versions and broken references before any write.
pub fn read(reader: impl Read) -> Result<Preview, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_SIZE + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| format!("Не удалось прочитать .etch. {why}"))?;
    if bytes.len() as u64 > MAX_SIZE {
        return Err("Размер .etch превышает 128 МиБ".into());
    }
    let file: File = serde_json::from_slice(&bytes).map_err(|why| {
        format!(
            "Неверный файл .etch в строке {}, столбце {}",
            why.line(),
            why.column()
        )
    })?;
    drop(bytes);
    if file.kind != FORMAT || file.version != VERSION {
        return Err(format!(
            "Неизвестный формат или версия файла .etch ({})",
            file.version
        ));
    }
    file.document.validate()?;
    let report = describe(&file.document);
    let mut document = copy(&file.document, &new_id());
    for link in library::linked(&file.document) {
        document = library::unlink(&document, &link.source)?.document;
    }
    document.validate()?;
    Ok(Preview { document, report })
}

#[cfg(test)]
mod tests {
    use super::*;
    use etch_core::{
        component::{Component, Definition},
        document::{Bounds, Kind, Page},
        edit::{Operation, Properties},
        media::Raster,
    };
    use serde_json::json;
    use std::fs;

    #[test]
    fn older_document_keeps_navigation_when_editing_a_caption_and_saving_again() {
        let old = json!({"type":"etch/document","version":1,"document":{
            "id":"studio","name":"Forma","pages":[{"id":"posters","name":"Афиша","background":"#E8E9EA",
            "layers":[{"id":"listing","name":"Listing","kind":{"type":"board","children":[
                {"id":"brand","name":"FORMA","kind":{"type":"text","text":"FORMA","size":17.0,"weight":700,"line_height":1.25,"tracking":0.0},
                "bounds":{"x":45.0,"y":19.0,"width":84.2,"height":24.65},"fill":"#141416",
                "fill_opacity":1.0,"opacity":1.0,"radius":0.0,"hidden":false,"locked":false,
                "click":{"action":"navigate","target":"listing"}}]},
                "bounds":{"x":0,"y":0,"width":360,"height":640},"fill":"#FFFFFF",
                "fill_opacity":1.0,"opacity":1.0,"radius":0.0,"hidden":false,"locked":false}]}]
        }});
        let doc = read(old.to_string().as_bytes()).expect("legacy").document;
        let change = Operation::set(
            "brand".into(),
            Properties {
                text: Some("Studio".into()),
                ..Properties::default()
            },
        );
        let edited = doc.apply(&[change]).expect("edit").document;
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("updated.etch");
        save(&edited, &path).expect("save");
        let reopened = read(fs::File::open(path).expect("file"))
            .expect("reopen")
            .document;
        assert_eq!(reopened.pages, edited.pages);
        let caption = reopened.layer("brand").expect("caption");
        assert_eq!(caption.click.target(), Some("listing"));
        assert!(matches!(&caption.kind, Kind::Text{text,..} if text=="Studio"));
    }

    #[test]
    fn copied_libraries_keep_instances_and_become_editable_without_external_updates() {
        let mut page = Page::new("source-page", "Symbols");
        let mut main = Layer::new(
            "button",
            "Button",
            Kind::Board { children: vec![] },
            Bounds::new(0., 0., 120., 40.),
            "#778899",
        );
        main.component = Component::Main(Box::new(Definition {
            id: "primary".into(),
            ..Definition::default()
        }));
        page.layers.push(Arc::new(main));
        let source = Document::new("foreign", "Brand", vec![page]);
        let linked = library::sync(&Document::starter(), &source, 7, library::Mode::Link)
            .expect("link")
            .document;
        let component = library::linked(&linked)
            .next()
            .expect("library")
            .component_id("primary")
            .expect("main");
        let mut document = linked
            .apply(&[Operation::Instantiate {
                parent: "posters".into(),
                component: component.to_owned(),
                id: "instance".into(),
                x: 5.,
                y: 10.,
                index: None,
            }])
            .expect("instance")
            .document;
        let image =
            Raster::from_rgba([1, 1], [[11, 25, 40, 255]].into_iter()).expect("unused image");
        document.images.insert("available".into(), Arc::new(image));
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("design.etch");
        let report = save(&document, &path).expect("save");
        assert_eq!(report.issues.len(), 1);
        assert!(library::linked(&document).next().is_some());
        let preview = read(fs::File::open(&path).expect("open")).expect("copy");
        assert_eq!(preview.report.issues, report.issues);
        let copy = preview.document;
        assert_ne!(copy.id, document.id);
        assert_eq!(copy.images, document.images);
        assert!(library::linked(&copy).next().is_none());
        let instance = copy.layer("instance").expect("instance");
        let local = instance.component.source().expect("instance source");
        assert!(
            copy.layer(local)
                .expect("local main")
                .component
                .definition()
                .expect("def")
                .library
                .is_none()
        );
        let updated = copy
            .apply(&[Operation::set(
                local.into(),
                Properties {
                    fill: Some("#123456".into()),
                    ..Properties::default()
                },
            )])
            .expect("local edit")
            .document;
        let scene =
            etch_core::scene::Scene::for_document(&updated, &updated.pages[0]).expect("scene");
        assert_eq!(scene.get("instance").expect("placed").layer.fill, "#123456");
    }

    #[test]
    fn malformed_files_unknown_versions_and_unexpected_account_information_are_rejected() {
        let valid = json!({"type":FORMAT,"version":VERSION,"document":Document::starter()});
        for (field, bad) in [
            ("version", json!(2)),
            ("type", json!("other")),
            ("members", json!([])),
            ("document", json!({"id":"empty","name":"Empty","pages":[]})),
        ] {
            let mut altered = valid.clone();
            altered[field] = bad;
            assert!(
                read(altered.to_string().as_bytes()).is_err(),
                "accepted {field}"
            );
        }
        let bytes = valid.to_string();
        assert!(read(&bytes.as_bytes()[..bytes.len() / 2]).is_err());
    }
}
