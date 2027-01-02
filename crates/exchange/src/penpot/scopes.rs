//! Локальные идентификаторы связанных документов Penpot.
use super::{FileInfo, Report};
use etch_core::{
    component::Component,
    document::{Click, Document, Kind, Layer, Page, new_id, valid_id},
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

type Names = BTreeMap<String, String>;
type Mappings = BTreeMap<String, Names>;

pub(super) struct Owner {
    pub file: String,
    pub component: Option<String>,
}

pub(super) struct Scope<'a> {
    pub file: &'a FileInfo,
    pub colors: &'a super::ColorIds,
    pub pages: Range<usize>,
    pub owners: HashMap<String, Owner>,
}

/// Собирает ссылки на определения отдельно от принадлежности самих слоёв.
fn layer_ids<'a>(layers: &'a [Arc<Layer>], add: &mut impl FnMut(&'a str)) {
    for layer in layers {
        add(&layer.id);
        if let Component::Main(definition) = &layer.component {
            add(&definition.id);
            if let Some(group) = &definition.variant_group {
                add(group);
            }
        }
        layer_ids(layer.children(), add);
    }
}

/// Сначала резервирует все исходные ID, чтобы сгенерированный префикс не занял имя на следующей странице.
fn plan(pages: &[Page], files: &[Scope<'_>]) -> Mappings {
    let mut previous = HashMap::new();
    let mut repeated = BTreeSet::new();
    for scope in files {
        let file = scope.file.id.as_str();
        let mut add = |id| {
            if previous.insert(id, file).is_some_and(|other| other != file) {
                repeated.insert((file, id));
            }
        };
        for page in &pages[scope.pages.clone()] {
            add(page.id.as_str());
            for guide in &page.guides {
                add(&guide.id);
            }
            for flow in &page.flows {
                add(&flow.id);
            }
            layer_ids(&page.layers, &mut add);
        }
    }
    let mut mappings = Mappings::new();
    if repeated.is_empty() {
        return mappings;
    }
    let mut reserved: HashSet<_> = previous.into_keys().map(Cow::Borrowed).collect();
    for (file, id) in repeated {
        let mut local = format!("{file}-{id}");
        if !valid_id(&local) || !reserved.insert(Cow::Owned(local.clone())) {
            local = new_id();
        }
        mappings
            .entry(file.into())
            .or_default()
            .insert(id.into(), local);
    }
    mappings
}

/// Меняет только ссылки с коллизией в конкретном файле.
fn replace(id: &mut String, names: Option<&Names>) {
    if let Some(local) = names.and_then(|table| table.get(id)) {
        id.clone_from(local);
    }
}

/// Сохраняет переходы на доски, включая ссылки между страницами.
fn action(link: &mut Click, names: Option<&Names>) {
    if let Click::OpenOverlay {
        relative_to: Some(anchor),
        ..
    } = link
    {
        replace(anchor, names);
    }
    match link {
        Click::Navigate { target, page, .. } | Click::OpenOverlay { target, page, .. } => {
            if let Some(id) = target {
                replace(id, names);
            }
            if let Some(id) = page {
                replace(id, names);
            }
        }
        Click::CloseOverlay {
            target: Some(id), ..
        } => replace(id, names),
        _ => {}
    }
}

impl Scope<'_> {
    /// Потомки экземпляра без componentFile обращаются к той же библиотеке, что и его корень.
    fn rewrite(
        &self,
        layers: &mut [Arc<Layer>],
        parent: &str,
        mappings: &Mappings,
        page: &str,
        report: &mut Report,
    ) {
        let local = mappings.get(&self.file.id);
        for layer in layers {
            let item = Arc::make_mut(layer);
            let explicit = self.owners.get(&item.id);
            let owner = explicit.map_or(parent, |entry| entry.file.as_str());
            replace(&mut item.id, local);
            action(&mut item.click, local);
            for event in &mut item.interactions {
                action(event.action_mut(), local);
            }
            if let Component::Instance {
                source,
                swap_slot,
                overrides,
            } = &mut item.component
                && let Some(library) = Arc::make_mut(&mut report.external_libraries).get_mut(owner)
            {
                // Не связываем экземпляр с чужим оригиналом, даже если локальный ID совпадает.
                library.instances.insert(
                    item.id.clone(),
                    etch_core::library::ExternalInstance {
                        layer: std::mem::take(source),
                        component: explicit.and_then(|entry| entry.component.clone()),
                        swap_slot: swap_slot.take(),
                        overrides: std::mem::take(overrides),
                    },
                );
                item.component = Component::None;
                report.warn(Some(page),Some(&item.id),&format!("Исходный компонент из библиотеки {owner} недоступен. Сохранены ссылка и локальные значения"));
            }
            match &mut item.component {
                Component::Main(definition) => {
                    replace(&mut definition.id, local);
                    if let Some(group) = &mut definition.variant_group {
                        replace(group, local);
                    }
                }
                Component::Instance {
                    source, swap_slot, ..
                } => {
                    replace(source, mappings.get(owner));
                    if let Some(slot) = swap_slot {
                        replace(slot, mappings.get(parent));
                    }
                }
                Component::None => {}
            }
            if let Kind::Group { children } | Kind::Board { children } = &mut item.kind {
                self.rewrite(children, owner, mappings, page, report);
            }
        }
    }
}

/// Внутри Penpot ID уникален в файле. В одном документе Etch разные файлы делят общее пространство ID.
pub(super) fn separate(doc: &mut Document, files: &[Scope<'_>], report: &mut Report) {
    if files.len() < 2 && report.external_libraries.is_empty() {
        return;
    }
    let mappings = plan(&doc.pages, files);
    if mappings.is_empty() && report.external_libraries.is_empty() {
        return;
    }
    for scope in files {
        let names = mappings.get(&scope.file.id);
        for page in &mut doc.pages[scope.pages.clone()] {
            replace(&mut page.id, names);
            for flow in &mut page.flows {
                replace(&mut flow.id, names);
                replace(&mut flow.start, names);
            }
            for guide in &mut page.guides {
                replace(&mut guide.id, names);
                if let Some(board) = &mut guide.board {
                    replace(board, names);
                }
            }
            scope.rewrite(
                &mut page.layers,
                &scope.file.id,
                &mappings,
                &page.id,
                report,
            );
        }
    }
    report.remapped_ids = mappings;
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::linked_archive};
    use serde_json::{Value, json};
    use std::io::{Cursor, Write as _};
    use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

    /// Два файла имеют одинаковые локальные ID, включая ID ребёнка и его оригинала.
    fn overlapping_files(reserved: bool) -> Cursor<Vec<u8>> {
        let input = linked_archive(true, |path, value| {
            if path.ends_with("/pages/page.json") || path.ends_with("/pages/ui.json") {
                value["guides"] =
                    json!({"g":{"id":"g","frameId":"button","position":260,"axis":"x"}});
                if reserved {
                    let long = "g".repeat(128);
                    value["guides"][&long] = json!({"id":long,"position":120,"axis":"y"});
                    if path.starts_with("files/app/") {
                        value["guides"]["lib-button"] =
                            json!({"id":"lib-button","position":55,"axis":"x"});
                    }
                }
                value["flows"] =
                    json!({"start":{"id":"start","name":"Entry","startingFrame":"button"}});
            }
            if path.ends_with("/original.json") || path.ends_with("/label.json") {
                value["interactions"] = json!([{"eventType":"click","actionType":"navigate","destination":"button"},
                    {"eventType":"mouse-enter","actionType":"close-overlay","destination":"button"}]);
            }
        });
        let mut zip = ZipArchive::new(input).expect("fixture");
        let mut output = ZipWriter::new(Cursor::new(Vec::new()));
        for index in 0..zip.len() {
            let mut item = zip.by_index(index).expect("file");
            let path = item
                .name()
                .expect("path")
                .replace("/page/", "/ui/")
                .replace("/page.json", "/ui.json")
                .replace("/buy.json", "/button.json")
                .replace("/label.json", "/original.json");
            let data: Value = serde_json::from_reader(&mut item).expect("input");
            let text = data
                .to_string()
                .replace("\"page\"", "\"ui\"")
                .replace("\"buy\"", "\"button\"")
                .replace("\"label\"", "\"original\"");
            output
                .start_file(path, SimpleFileOptions::default())
                .expect("zip");
            output.write_all(text.as_bytes()).expect("data");
        }
        output.finish().expect("archive")
    }

    /// Уже использованные и слишком длинные составные ID должны получить отдельные имена.
    #[test]
    fn file_aliases_respect_the_length_limit_and_names_claimed_by_other_objects() {
        let preview = read(overlapping_files(true), None).expect("collision");
        let aliases = &preview.report.remapped_ids["lib"];
        let long = "g".repeat(128);
        let id = &aliases["button"];
        assert_ne!(id, "lib-button");
        assert_ne!(id, "button");
        assert_eq!(
            preview
                .document
                .layer("button")
                .expect("root")
                .component
                .source(),
            Some(id.as_str())
        );
        let alternate = &aliases[&long];
        assert_ne!(alternate, &long);
        assert!(etch_core::document::valid_id(alternate));
        assert!(
            preview.document.pages[1]
                .guides
                .iter()
                .any(|g| &g.id == alternate)
        );
        assert!(
            preview.document.pages[0]
                .guides
                .iter()
                .any(|g| g.id == "lib-button")
        );
    }

    /// Обе доски остаются адресуемыми после импорта, сохранения и повторного чтения.
    #[test]
    fn file_local_ids_keep_their_own_actions_but_follow_the_declared_component_library() {
        let preview = read(overlapping_files(false), None).expect("linked files");
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.remapped_ids["lib"].len(), 5);
        let doc = preview.document;
        assert_eq!(doc.pages.len(), 2);
        for (page, prefix) in doc.pages.iter().zip(["", "lib-"]) {
            let board = format!("{prefix}button");
            assert_eq!(page.id, format!("{prefix}ui"));
            assert_eq!(page.layers[0].id, board);
            assert_eq!(page.guides[0].id, format!("{prefix}g"));
            assert_eq!(page.guides[0].board.as_ref(), Some(&board));
            assert_eq!(page.flows[0].id, format!("{prefix}start"));
            assert_eq!(page.flows[0].start, board);
            let label = &page.layers[0].children()[0];
            assert_eq!(label.id, format!("{prefix}original"));
            assert_eq!(label.click.target(), Some(board.as_str()));
            assert_eq!(
                label.interactions[0].action().target(),
                Some(board.as_str())
            );
        }
        assert_eq!(
            doc.layer("button").expect("instance").component.source(),
            Some("lib-button")
        );
        assert_eq!(
            doc.layer("original").expect("child").component.source(),
            Some("lib-original")
        );
        let saved = serde_json::to_vec(&doc).expect("serialize");
        let reopened: etch_core::document::Document = serde_json::from_slice(&saved).expect("read");
        reopened.validate().expect("links");
        assert_eq!(reopened, doc);
    }
}
