//! Старые экспорты могут содержать локальные для страницы ID и остатки удалённых экземпляров.
use super::{FileInfo, ROOT, Report, SourceFile, Tree, shape};
use etch_core::document::{Layer, Page, new_id, valid_id};
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    io::{Read, Seek},
    sync::Arc,
};

#[derive(Default)]
pub(super) struct Aliases(HashMap<String, String>);

impl Aliases {
    /// Резервирует имена на всех страницах архива до разбора первого дерева.
    /// Индекс нужен только файлам, в которых копии используют ID оригинала.
    pub(super) fn prepare(
        sources: &[(&FileInfo, SourceFile)],
        report: &mut Report,
    ) -> HashMap<(String, String), Self> {
        let mut aliases: HashMap<(String, String), Self> = HashMap::new();
        let mut reserved = None;
        for (info, file) in sources {
            for (page, source) in &file.pages {
                for (id, main) in &file.components {
                    if main.page == *page || !source.shapes.contains_key(id) {
                        continue;
                    }
                    let occupied = reserved.get_or_insert_with(|| {
                        sources
                            .iter()
                            .flat_map(|(_, file)| &file.pages)
                            .flat_map(|(page, source)| {
                                std::iter::once(page).chain(source.shapes.keys())
                            })
                            .map(|key| Cow::Borrowed(key.as_str()))
                            .collect::<HashSet<_>>()
                    });
                    let mut local = format!("{page}-{id}");
                    if !valid_id(&local) || !occupied.insert(Cow::Owned(local.clone())) {
                        local = new_id();
                    }
                    report.warn(Some(page),Some(&local),&format!("ID слоя {id} совпадал с оригиналом на другой странице. Копии назначен собственный ID"));
                    aliases
                        .entry((info.id.clone(), page.clone()))
                        .or_default()
                        .0
                        .insert(id.clone(), local);
                }
            }
        }
        aliases
    }

    /// Проверки дерева используют исходные ID, а итоговый слой получает уникальный ID.
    pub(super) fn local<'a>(&'a self, id: &'a str) -> &'a str {
        self.0.get(id).map_or(id, String::as_str)
    }

    /// Меняет только ссылки текущей страницы. Ссылки shapeRef всегда ведут к оригиналу.
    fn replace(&self, field: &mut Value) {
        if let Value::String(id) = field
            && let Some(local) = self.0.get(id)
        {
            id.clone_from(local);
        }
    }

    /// Ссылки на доски могут храниться как в самой странице, так и в старом options.
    pub(super) fn page(&self, metadata: &mut Value) {
        if self.0.is_empty() {
            return;
        }
        for (key, field) in [("flows", "startingFrame"), ("guides", "frameId")] {
            for path in [format!("/{key}"), format!("/options/{key}")] {
                if let Some(Value::Object(entries)) = metadata.pointer_mut(&path) {
                    for entry in entries.values_mut() {
                        if let Some(value) = entry.get_mut(field) {
                            self.replace(value);
                        }
                    }
                }
            }
        }
    }

    /// Связи прототипа и сетки должны разрешаться в той же странице после переименования.
    pub(super) fn layer(&self, source: &mut Value) {
        if self.0.is_empty() {
            return;
        }
        if let Some(Value::Array(actions)) = source.get_mut("interactions") {
            for action in actions {
                for field in ["destination", "positionRelativeTo"] {
                    if let Some(value) = action.get_mut(field) {
                        self.replace(value);
                    }
                }
            }
        }
        if let Some(Value::Object(cells)) = source.get_mut("layoutGridCells") {
            for cell in cells.values_mut() {
                if let Some(Value::Array(ids)) = cell.get_mut("shapes") {
                    for id in ids {
                        self.replace(id);
                    }
                }
            }
        }
    }
}

/// Проверяет, что родитель полностью отсутствует, а не просто забыл один из дочерних ID.
fn existing<'a>(layers: &'a [Arc<Layer>], ids: &mut HashSet<&'a str>) {
    for layer in layers {
        ids.insert(&layer.id);
        existing(layer.children(), ids);
    }
}

impl<R: Read + Seek> Tree<'_, R> {
    /// Только лист без родителя можно однозначно восстановить на странице.
    /// Циклы, повторные ссылки и разрыв списка существующего контейнера остаются ошибками.
    pub(super) fn recover_missing_parents(&mut self, page: &mut Page) -> Result<(), String> {
        if self.shapes.is_empty() {
            return Ok(());
        }
        let mut attached = HashSet::new();
        existing(&page.layers, &mut attached);
        let mut detached: Vec<_> = self.shapes.keys().cloned().collect();
        detached.sort_unstable();
        let mut recovered = Vec::new();
        for id in &detached {
            let raw = self.read_layer(id)?;
            let parent = raw["parentId"]
                .as_str()
                .filter(|id| valid_id(id))
                .ok_or("missing parent ID")?;
            if parent == ROOT
                || attached.contains(self.aliases.local(parent))
                || detached
                    .binary_search_by(|other| other.as_str().cmp(parent))
                    .is_ok()
                || raw
                    .get("shapes")
                    .is_some_and(|children| children.as_array().is_none_or(|ids| !ids.is_empty()))
            {
                return Err(format!("disconnected layers on page {}", self.page));
            }
            let mut layer = self.child(id, raw, shape::Frame::default(), 0)?;
            layer.hidden = true;
            self.issue(
                &layer.id,
                "Родитель отсутствует в архиве. Слой сохранён скрытым на странице",
            );
            recovered.push(Arc::new(layer));
        }
        page.layers.extend(recovered);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::penpot::{ROOT, read, tests::archive};
    use etch_core::document::{Click, Kind};
    use serde_json::{Value, json};
    use std::io::Cursor;
    use zip::{ZipWriter, write::SimpleFileOptions};

    /// Добавляет к обычному v3 только проверяемые узлы.
    fn entries(input: Cursor<Vec<u8>>, files: &[(&str, Value)]) -> Cursor<Vec<u8>> {
        let mut zip = ZipWriter::new_append(input).expect("append");
        for (path, value) in files {
            zip.start_file(
                format!("files/design/{path}.json"),
                SimpleFileOptions::default(),
            )
            .expect("entry");
            serde_json::to_writer(&mut zip, value).expect("data");
        }
        zip.finish().expect("export")
    }

    /// Ошибочный слот миграции не отменяет настоящую связь вложенного экземпляра.
    #[test]
    fn self_referencing_swap_slot_preserves_the_original_and_local_edits() {
        let input = archive(
            1,
            &["a", "b", "icon"],
            &json!({"type":"frame","mainInstance":true,"componentId":"card","shapes":["copy"]}),
        );
        let input = entries(
            input,
            &[
                (
                    "components/card",
                    json!({"id":"card","mainInstanceId":"a","mainInstancePage":"p"}),
                ),
                (
                    "components/glyph",
                    json!({"id":"glyph","mainInstanceId":"icon","mainInstancePage":"p"}),
                ),
                (
                    "pages/p/icon",
                    json!({"id":"icon","name":"Icon","parentId":"outer","type":"frame","mainInstance":true,"componentId":"glyph","x":335,"y":87,"width":20,"height":20,"fills":[{"fillColor":"#204fdc"}]}),
                ),
                (
                    "pages/p/copy",
                    json!({"id":"copy","name":"Icon","parentId":"a","type":"frame","componentId":"glyph","shapeRef":"icon","touched":["fill-group","swap-slot-copy"],"x":245,"y":89,"width":20,"height":20,"fills":[{"fillColor":"#aaefcb"}]}),
                ),
            ],
        );
        let preview = read(input, None).expect("nested instance");
        assert_eq!(preview.report.issues.len(), 1);
        let reopened: etch_core::document::Document =
            serde_json::from_slice(&serde_json::to_vec(&preview.document).expect("encode"))
                .expect("reopen");
        let copy = reopened.layer("copy").expect("preserved copy");
        assert_eq!(copy.component.source(), Some("icon"));
        assert!(
            matches!(&copy.component,etch_core::component::Component::Instance{swap_slot:None,overrides,..} if overrides.contains(&etch_core::component::Attribute::Fill))
        );
        assert_eq!((copy.bounds.x, copy.bounds.y), (5., 2.));
    }

    /// Неоднозначный источник замены нельзя принять за уже обновлённый основной компонент.
    #[test]
    fn unrelated_component_copies_warn_about_a_missing_slot_or_a_main_in_place_of_the_slot() {
        let input = archive(
            1,
            &["a", "b", "orphan", "wrong"],
            &json!({"type":"frame","mainInstance":true,"componentId":"card"}),
        );
        let copy = |id: &str, slot: &str| {
            json!({
                "id":id,"type":"frame","name":"Card","shapeRef":"a","componentId":"card","parentId":"outer",
                "x":240,"y":87,"width":70,"height":24,"touched":[format!("swap-slot-{slot}")]
            })
        };
        let preview = read(
            entries(
                input,
                &[
                    (
                        "components/card",
                        json!({"id":"card","mainInstanceId":"a","mainInstancePage":"p"}),
                    ),
                    ("pages/p/orphan", copy("orphan", "old")),
                    ("pages/p/wrong", copy("wrong", "a")),
                ],
            ),
            None,
        )
        .expect("import");
        assert_eq!(
            preview.report.issues.len(),
            2,
            "{:?}",
            preview.report.issues
        );
        for id in ["orphan", "wrong"] {
            let item = preview.document.layer(id).expect("copy");
            assert!(
                matches!(&item.component,etch_core::component::Component::Instance{source,swap_slot:None,..} if source=="a")
            );
            assert!(
                preview
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.layer.as_deref() == Some(id)
                        && issue.reason.contains("заменённого экземпляра"))
            );
        }
    }

    /// Копия на другой странице может иметь ID самого оригинала в старом Penpot.
    #[test]
    fn component_copy_preserves_its_source_and_local_board_references() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"frame","mainInstance":true,"componentId":"card","componentFile":"design"}),
        );
        let input = entries(
            input,
            &[
                (
                    "components/card",
                    json!({"id":"card","mainInstanceId":"a","mainInstancePage":"p","name":"Card"}),
                ),
                (
                    "pages/copy",
                    json!({"id":"copy","index":1,"name":"Copy","flows":{"start":{"id":"start","name":"Entry","startingFrame":"a"}},
                "guides":{"ruler":{"id":"ruler","axis":"x","frameId":"a","position":47}}}),
                ),
                (
                    &format!("pages/copy/{ROOT}"),
                    json!({"id":ROOT,"type":"frame","shapes":["a","link","copy-a"]}),
                ),
                (
                    "pages/copy/a",
                    json!({"id":"a","type":"frame","name":"Instance","shapeRef":"a","componentId":"card","componentFile":"design","parentId":ROOT,"x":35,"y":0,"width":70,"height":24}),
                ),
                (
                    "pages/copy/copy-a",
                    json!({"id":"copy-a","type":"rect","name":"Earlier copy","parentId":ROOT,"x":90,"y":0,"width":8,"height":8}),
                ),
                (
                    "pages/copy/link",
                    json!({"id":"link","type":"rect","name":"Link","parentId":ROOT,"x":0,"y":0,"width":8,"height":8,
               "interactions":[{"eventType":"click","actionType":"navigate","destination":"a"}]}),
                ),
            ],
        );
        let preview = read(input, None).expect("copy");
        let page = &preview.document.pages[1];
        let copy = &page.layers[0];
        assert_ne!(copy.id, "a");
        assert_ne!(copy.id, "copy-a");
        assert_eq!(page.layers[2].id, "copy-a");
        assert_eq!(copy.component.source(), Some("a"));
        assert!(
            preview
                .document
                .layer("a")
                .expect("main")
                .component
                .definition()
                .is_some()
        );
        assert_eq!(page.flows[0].start, copy.id);
        assert_eq!(page.guides[0].board.as_deref(), Some(copy.id.as_str()));
        assert_eq!(page.guides[0].position.to_bits(), 12_f32.to_bits());
        assert!(
            matches!(&page.layers[1].click,Click::Navigate{target:Some(target),page:None,..} if target==&copy.id)
        );
        assert_eq!(preview.report.linked_layers, 1);
        assert_eq!(
            preview.report.issues.len(),
            1,
            "{:?}",
            preview.report.issues
        );
        assert_eq!(
            preview.report.issues[0].layer.as_deref(),
            Some(copy.id.as_str())
        );
    }

    /// У новой копии не должен появиться ID другого слоя из того же файла.
    #[test]
    fn copied_component_ids_cannot_collide_with_other_pages_or_exceed_the_length_limit() {
        let longest = "x".repeat(128);
        for copy in ["copy", "short", longest.as_str()] {
            let input = archive(
                1,
                &["a", "b", "copy-a"],
                &json!({"type":"frame","mainInstance":true,"componentId":"card","componentFile":"design"}),
            );
            let input = entries(
                input,
                &[
                    (
                        "components/card",
                        json!({"id":"card","mainInstanceId":"a","mainInstancePage":"p","name":"Card"}),
                    ),
                    (
                        "pages/p/copy-a",
                        json!({"id":"copy-a","parentId":"outer","type":"rect","name":"Reserved","x":240,"y":87,"width":8,"height":8}),
                    ),
                    (
                        &format!("pages/{copy}"),
                        json!({"id":copy,"index":1,"name":"Copy"}),
                    ),
                    (
                        &format!("pages/{copy}/{ROOT}"),
                        json!({"id":ROOT,"type":"frame","shapes":["a"]}),
                    ),
                    (
                        &format!("pages/{copy}/a"),
                        json!({"id":"a","type":"frame","name":"Instance","shapeRef":"a","componentId":"card","componentFile":"design","parentId":ROOT,"x":35,"y":0,"width":70,"height":24}),
                    ),
                ],
            );
            let preview = read(input, None).expect("copy with a reserved name");
            let instance = &preview.document.pages[1].layers[0];
            assert_eq!(instance.component.source(), Some("a"));
            assert_ne!(instance.id, "copy-a");
            assert_eq!(
                preview.document.layer("copy-a").expect("preserved").name,
                "Reserved"
            );
            if copy == "short" {
                assert_eq!(instance.id, "short-a");
            }
        }
    }

    /// Учитывается полная глубина ветки до чтения следующего узла.
    #[test]
    fn nested_groups_stop_at_the_document_depth_limit() {
        for count in [22, 23] {
            let input = archive(1, &["a", "b"], &json!({"type":"group","shapes":["n0"]}));
            let nodes:Vec<_>=(0..count).map(|i|{
                let parent=if i==0 {"a".to_owned()}else{format!("n{}",i-1)};
                let children=if i+1==count {Vec::new()}else{vec![format!("n{}",i+1)]};
                (format!("pages/p/n{i}"),json!({"id":format!("n{i}"),"parentId":parent,"name":"Nested","type":"group","shapes":children,"x":240,"y":87,"width":20,"height":10}))
            }).collect();
            let paths: Vec<_> = nodes
                .iter()
                .map(|(key, value)| (key.as_str(), value.clone()))
                .collect();
            let result = read(entries(input, &paths), None);
            if count == 22 {
                assert!(result.expect("24 levels").document.layer("n21").is_some());
            } else {
                assert!(matches!(result,Err(error) if error=="layer nesting exceeds limit"));
            }
        }
    }

    /// Служебные узлы не образуют маску и не должны скрывать соседнее содержимое.
    #[test]
    fn a_mask_whose_first_child_is_an_svg_definition_keeps_the_content_visible() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"group","maskedGroup":true,"shapes":["meta","content"]}),
        );
        let input = entries(
            input,
            &[
                (
                    "pages/p/meta",
                    json!({"id":"meta","parentId":"a","type":"svg-raw","name":"Defs","x":240,"y":87,"width":20,"height":10,"content":{"tag":"defs","attrs":{},"content":[]}}),
                ),
                (
                    "pages/p/content",
                    json!({"id":"content","parentId":"a","type":"rect","name":"Visible","x":240,"y":87,"width":20,"height":10,"fills":[{"fillColor":"#006600"}]}),
                ),
            ],
        );
        let preview = read(input, None).expect("fallback");
        assert_eq!(preview.report.masks, 0);
        assert_eq!(preview.report.svg_definitions, 1);
        assert_eq!(preview.report.issues.len(), 1);
        assert_eq!(preview.report.issues[0].layer.as_deref(), Some("a"));
        let group = preview.document.layer("a").expect("group");
        assert!(group.combination.is_plain());
        assert_eq!(group.children()[1].fill, "#006600");
    }

    /// Удалённый родитель не должен делать весь документ недоступным.
    #[test]
    fn a_leaf_with_a_missing_parent_survives_hidden_but_corrupt_sibling_lists_fail() {
        let preview =
            read(archive(1, &["b"], &json!({"parentId":"removed"})), None).expect("detached");
        let recovered = preview.document.layer("a").expect("preserve content");
        assert!(recovered.hidden);
        assert_eq!(recovered.bounds.x.to_bits(), 240_f32.to_bits());
        assert_eq!(recovered.fill, "#556677");
        assert_eq!(preview.report.layers, 3);
        assert_eq!(preview.report.issues.len(), 1);
        assert_eq!(preview.report.issues[0].layer.as_deref(), Some("a"));
        let orphan = archive(
            1,
            &["b"],
            &json!({"type":"group","parentId":"removed","shapes":["lost"]}),
        );
        assert!(matches!(read(orphan,None),Err(reason) if reason.contains("disconnected")));
        for parent in ["a", "b", "outer", ROOT, ""] {
            assert!(read(archive(1, &["b"], &json!({"parentId":parent})), None).is_err());
        }
    }

    /// Узел без сегментов не рисует фигуру, но сохраняет координаты, слой и операции редактирования.
    #[test]
    fn isolated_path_anchor_can_be_moved_reopened_and_undone() {
        use etch_core::{document::Document, edit::Operation, vector::Nodes};
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"path","content":"M240 87","width":0.01,"height":0.01,"r1":0,"r2":0,"r3":0,"r4":0}),
        );
        let preview = read(input, None).expect("single anchor");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        let layer = doc.layer("a").expect("point");
        let nodes = Nodes::for_layer(layer).expect("editable point");
        assert_eq!(nodes.0[0].nodes.len(), 1);
        assert!(nodes.outline().segments().next().is_none());
        let delta:Operation=serde_json::from_value(json!({"op":"edit_path","id":"a","action":{"type":"move","nodes":[[0,0]],"delta":[5,7]}})).expect("move");
        let moved = doc.apply(&[delta]).expect("moved");
        let next = moved.document.layer("a").expect("point after move");
        let now = Nodes::for_layer(next).expect("updated");
        let point = now.node([0, 0]).expect("anchor").point;
        assert!((f64::from(next.bounds.x) + point.x - 25.).abs() < 0.0001);
        assert!((f64::from(next.bounds.y) + point.y - 44.).abs() < 0.0001);
        let encoded = serde_json::to_vec(&moved.document).expect("save");
        let reopened: Document = serde_json::from_slice(&encoded).expect("reopen");
        assert_eq!(reopened, moved.document);
        assert_eq!(
            reopened.revert(&moved.inverse).expect("undo move").document,
            doc
        );
        let path: Operation = serde_json::from_value(
            json!({"op":"set","id":"a","fields":{"path":"M240 87L240.01 87.01"}}),
        )
        .expect("replace");
        let changed = doc.apply(&[path]).expect("replace path");
        assert_eq!(
            changed
                .document
                .revert(&changed.inverse)
                .expect("undo replacement")
                .document,
            doc
        );
    }

    /// Пустая SVG-группа задаёт чёрный, обычная группа и доска начинают независимую область.
    #[test]
    fn svg_groups_supply_editable_paint_until_the_next_container() {
        for (group, color, opacity) in [
            (json!({"svgAttrs":{}}), "#000000", 1_f32),
            (json!({"svgAttrs":{"fill":"none"}}), "#000000", 1.),
            (
                json!({"svgAttrs":{"style":{"fill":"#609090","fillOpacity":0.8}}}),
                "#609090",
                0.8,
            ),
            (
                json!({"svgAttrs":{},"fills":[{"fillColor":"#5100aa","fillOpacity":0.6}]}),
                "#5100aa",
                0.6,
            ),
            (json!({}), "#000000", 0.),
        ] {
            let mut parent = json!({"type":"group","fills":[],"shapes":["path","none","plain","board","local","inline","native"]});
            for (key, value) in group.as_object().expect("group") {
                parent[key] = value.clone();
            }
            let input = archive(1, &["a", "b"], &parent);
            let input = entries(
                input,
                &[
                    (
                        "pages/p/path",
                        json!({"id":"path","name":"Icon","parentId":"a","type":"path","x":240,"y":87,"width":20,"height":20,"content":"M240 87h20v20h-20Z","svgAttrs":{"className":"accent","fillOpacity":0.3},"fills":[]}),
                    ),
                    (
                        "pages/p/none",
                        json!({"id":"none","name":"Hole","parentId":"a","type":"rect","x":240,"y":87,"width":20,"height":20,"svgAttrs":{"fill":"none"}}),
                    ),
                    (
                        "pages/p/plain",
                        json!({"id":"plain","name":"Plain","parentId":"a","type":"group","x":240,"y":87,"width":20,"height":20,"shapes":["empty"]}),
                    ),
                    (
                        "pages/p/empty",
                        json!({"id":"empty","name":"Empty","parentId":"plain","type":"rect","x":240,"y":87,"width":20,"height":20,"svgAttrs":{}}),
                    ),
                    (
                        "pages/p/board",
                        json!({"id":"board","name":"Board","parentId":"a","type":"frame","x":240,"y":87,"width":20,"height":20,"shapes":["child"],"fills":[{"fillColor":"#FF0000"}]}),
                    ),
                    (
                        "pages/p/child",
                        json!({"id":"child","name":"Child","parentId":"board","type":"circle","x":240,"y":87,"width":20,"height":20}),
                    ),
                    (
                        "pages/p/local",
                        json!({"id":"local","name":"Local","parentId":"a","type":"circle","x":240,"y":87,"width":20,"height":20,"svgAttrs":{"fill":"#123","style":{"fill":"none"}}}),
                    ),
                    (
                        "pages/p/inline",
                        json!({"id":"inline","name":"Style","parentId":"a","type":"rect","x":240,"y":87,"width":20,"height":20,"svgAttrs":{"fill":"red","fillOpacity":0.7,"style":{"fill":"#33cc77","fillOpacity":"0.5"}}}),
                    ),
                    (
                        "pages/p/native",
                        json!({"id":"native","name":"Native","parentId":"a","type":"rect","x":240,"y":87,"width":20,"height":20,"svgAttrs":{"fill":"red","style":{"fill":"green"}},"fills":[{"fillColor":"#612211","fillOpacity":0.25}]}),
                    ),
                ],
            );
            let preview = read(input, None).expect("import");
            assert!(
                preview.report.issues.is_empty(),
                "{:?}",
                preview.report.issues
            );
            let doc = preview.document;
            let path = doc.layer("path").expect("path");
            assert_eq!(path.fill, color);
            assert_eq!(path.fill_opacity.to_bits(), opacity.to_bits());
            for id in ["none", "empty", "child"] {
                assert!(!doc.layer(id).expect("unpainted").hits_fill(), "{id}");
            }
            assert_eq!(doc.layer("local").expect("attribute").fill, "#112233");
            let inline = doc.layer("inline").expect("style");
            assert_eq!(inline.fill, "#33CC77");
            assert_eq!(inline.fill_opacity.to_bits(), 0.5_f32.to_bits());
            let native = doc.layer("native").expect("own fill");
            assert_eq!(native.fill, "#612211");
            assert_eq!(native.fill_opacity.to_bits(), 0.25_f32.to_bits());
        }
    }

    /// Содержимое CSS не может добавлять активную разметку при последующем экспорте.
    #[test]
    fn embedded_svg_style_nodes_keep_ids_and_source_without_executing_css() {
        let css = ".cls-1 { fill: #483bf2 }";
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"svg-raw","content":{"tag":"defs"},"shapes":["style"],"fills":[]}),
        );
        let input = entries(
            input,
            &[
                (
                    "pages/p/style",
                    json!({"id":"style","name":"style","type":"svg-raw","parentId":"a","x":240,"y":87,"width":70,"height":24,"content":{"tag":"style","content":[css]},"shapes":["source"]}),
                ),
                (
                    "pages/p/source",
                    json!({"id":"source","name":"css","type":"svg-raw","parentId":"style","x":240,"y":87,"width":70,"height":24,"content":css}),
                ),
            ],
        );
        let preview = read(input, None).expect("svg defs");
        assert_eq!(preview.report.svg_definitions, 1);
        let group = preview.document.layer("a").expect("defs");
        assert!(matches!(group.kind, Kind::Group { .. }));
        assert_eq!(group.children()[0].id, "style");
        let source = &group.children()[0].children()[0];
        assert_eq!(source.id, "source");
        let value = serde_json::to_value(source).expect("preserve CSS");
        assert_eq!(value["kind"]["stylesheet"], css);
        let reopened: etch_core::document::Layer = serde_json::from_value(value).expect("reopen");
        assert_eq!(&reopened, source.as_ref());
        assert_eq!(preview.report.layers, 5);
        assert_eq!(preview.report.issues.len(), 1);
        assert!(preview.report.issues[0].reason.contains("CSS"));
    }
}
