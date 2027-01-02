use super::binding;
use super::compose::{Names, Pool, combine};
use crate::penpot::{FileInfo, Report, SourceFile};
use etch_core::{
    component::{Attribute, Component},
    document::{Document, Kind, Layer},
    tokens::{Binding, Library, MAX_SETS, MAX_TOKENS, Resolved, Slot},
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

#[derive(Default)]
pub(in crate::penpot) struct Links {
    names: Vec<Names>,
    pages: Vec<(usize, bool)>,
}

/// Считает объём один раз до добавления префиксов, отдавая приоритет действующим наборам.
fn limit_catalogs(sources: &mut [(&FileInfo, SourceFile)], report: &mut Report) {
    let mut sets = 0;
    let mut tokens = 0;
    for dormant in [false, true] {
        for (file, contents) in &mut *sources {
            let catalog = if dormant {
                &mut contents.dormant
            } else {
                &mut contents.tokens
            };
            let count = catalog
                .sets
                .iter()
                .map(|set| set.tokens.len())
                .sum::<usize>();
            let next_sets = sets + catalog.sets.len();
            let next_tokens = tokens + count;
            if next_sets > MAX_SETS || next_tokens > MAX_TOKENS {
                report.warn(
                    None,
                    None,
                    &format!(
                        "Наборы файла {} превышают общий лимит токенов документа и не перенесены",
                        file.id
                    ),
                );
                *catalog = Library::default();
                continue;
            }
            sets = next_sets;
            tokens = next_tokens;
        }
    }
}

/// Добавляет в рабочую библиотеку наборы и их варианты с учётом уже занятых имён.
fn append(
    pool: &mut Pool,
    library: &mut Library,
    file: &FileInfo,
    mut source: Library,
    local: bool,
    report: &mut Report,
) -> Names {
    let names = pool.qualify(file, &mut source, report, local);
    combine(library, source, report);
    names
}

/// Предварительно выбирает доступные прямые источники в том же порядке и бюджете, что и при слиянии.
fn providers(
    sources: &[(&FileInfo, SourceFile)],
    relations: &[(String, String)],
    root: &str,
) -> Vec<(String, String, Library)> {
    let mut result = Vec::new();
    let current = sources[0].1.token_source.as_ref();
    for (file, contents) in &sources[1..] {
        let source = &contents.tokens;
        if contents.token_source.is_none()
            && !source.is_empty()
            && (current == Some(&file.id)
                || relations
                    .iter()
                    .any(|(consumer, id)| consumer == root && *id == file.id))
        {
            result.push((file.id.clone(), file.name.clone(), source.clone()));
        }
    }
    result
}

impl Links {
    /// Сохраняет независимые наборы прямых поставщиков до добавления префиксов к страницам библиотек.
    pub(in crate::penpot) fn prepare(
        sources: &mut [(&FileInfo, SourceFile)],
        relations: &[(String, String)],
        doc: &mut Document,
        report: &mut Report,
    ) -> Result<Self, String> {
        if let [(_, source)] = sources
            && source.dormant.is_empty()
        {
            doc.tokens = Arc::new(std::mem::take(&mut source.tokens));
            return Ok(Self::default());
        }
        let mut pool = Pool::default();
        let mut links = Self::default();
        let mut library = Library::default();
        let mut selected = None;
        let mut qualified = BTreeSet::new();
        let current = sources[0].1.token_source.clone();
        let available = sources.iter().skip(1).any(|(file, contents)| {
            Some(&file.id) == current.as_ref()
                && contents.token_source.is_none()
                && !contents.tokens.is_empty()
        });
        if available && let Some(id) = &current {
            let root = &mut sources[0].1;
            selected = Some((
                id.clone(),
                std::mem::replace(&mut root.tokens, std::mem::take(&mut root.dormant)),
            ));
        }
        limit_catalogs(sources, report);
        let providers = providers(sources, relations, &report.source);
        for (index, (file, contents)) in sources.iter_mut().enumerate() {
            let source = std::mem::take(&mut contents.tokens);
            // До разрешения коллизий у разных файлов могут совпадать ID страниц.
            links.pages.extend(std::iter::repeat_n(
                (index, contents.token_source.is_some()),
                contents.pages.len(),
            ));
            let mut names = append(&mut pool, &mut library, file, source, false, report);
            if index == 0 {
                // На страницах поставщиков ни один префикс не должен занять исходное имя из доступного справочника.
                for (_, _, provider) in &providers {
                    pool.reserve(provider);
                }
                if let Some((_, active)) = &selected {
                    names.clear();
                    for key in active.sets.iter().flat_map(|set| set.tokens.keys()) {
                        names.insert(key.clone(), key.clone());
                    }
                }
            } else {
                qualified.extend(names.values().cloned());
            }
            links.names.push(names);
        }
        // Сначала распределяем имена для всех действующих связей, затем для отключённых наборов.
        for (file, contents) in sources {
            if !contents.dormant.is_empty() {
                report.warn(None,None,&format!("Файл {} использует внешние токены. Его локальные наборы перенесены отдельно без переключателя источника", file.id));
                let names = append(
                    &mut pool,
                    &mut library,
                    file,
                    std::mem::take(&mut contents.dormant),
                    true,
                    report,
                );
                qualified.extend(names.into_values());
            }
        }
        if !providers.is_empty() || selected.is_some() {
            library = library.with_sources(&report.source, providers, qualified, selected)?;
        }
        doc.tokens = Arc::new(library);
        Ok(links)
    }

    pub(in crate::penpot) fn attach(
        &self,
        doc: &mut Document,
        values: &Resolved,
        report: &mut Report,
    ) {
        if self.names.is_empty() {
            return;
        }
        let mut index = HashMap::new();
        for (page, &(source, shared)) in doc.pages.iter().zip(&self.pages) {
            collect(&page.layers, &self.names[source], shared, false, &mut index);
        }
        let mut plans = HashMap::new();
        for (&id, &origin) in &index {
            if origin.layer.bindings.is_empty() {
                continue;
            }
            let mut planned = BTreeMap::new();
            for (&slot, binding) in &origin.layer.bindings {
                if !matches!(binding, Binding::Unavailable { .. }) {
                    planned.insert(slot, origin.qualify(slot, binding.name(), &index));
                }
            }
            plans.insert(id.to_owned(), planned);
        }
        drop(index);
        for page in &mut doc.pages {
            apply(&mut page.layers, &page.id, &mut plans, values, report);
        }
    }
}

#[derive(Clone, Copy)]
struct Origin<'a> {
    layer: &'a Layer,
    names: &'a Names,
    shared: bool,
    member: bool,
}
type Index<'a> = HashMap<&'a str, Origin<'a>>;
type Plans = HashMap<String, BTreeMap<Slot, Result<String, String>>>;

fn collect<'a>(
    layers: &'a [Arc<Layer>],
    names: &'a Names,
    shared: bool,
    inside: bool,
    index: &mut Index<'a>,
) {
    for layer in layers {
        let member = inside || matches!(layer.component, Component::Main(_));
        index.insert(
            &layer.id,
            Origin {
                layer,
                names,
                shared,
                member,
            },
        );
        collect(layer.children(), names, shared, member, index);
    }
}

impl<'a> Origin<'a> {
    // Penpot stores a bare name. Untouched matching references follow the
    // main layer, including a main that is itself an instance in another file.
    fn qualify(mut self, slot: Slot, token: &str, index: &Index<'a>) -> Result<String, String> {
        let attr = Attribute::for_slot(slot);
        for _ in 0..=24 {
            if let Component::Instance {
                source, overrides, ..
            } = &self.layer.component
                // При явном tokensSource статус принадлежит файлу экземпляра.
                && !self.shared && !attr.marked(overrides)
            {
                let Some(&next) = index.get(source.as_str()).filter(|origin| {
                    origin.member && origin.layer.kind.shape_type() == self.layer.kind.shape_type()
                }) else {
                    return Err(format!("Не найден источник «{token}» на слое {source}"));
                };
                if next
                    .layer
                    .bindings
                    .get(&slot)
                    .is_some_and(|binding| binding.name() == token)
                {
                    self = next;
                    continue;
                }
            }
            return self
                .names
                .get(token)
                .cloned()
                .ok_or_else(|| format!("В файле слоя {} нет токена «{token}»", self.layer.id));
        }
        Err(format!(
            "Нельзя определить источник «{token}» в цепочке компонентов"
        ))
    }
}

fn apply(
    layers: &mut [Arc<Layer>],
    page: &str,
    plans: &mut Plans,
    values: &Resolved,
    report: &mut Report,
) {
    for layer in layers {
        if let Some(plan) = plans.remove(&layer.id) {
            let layer = Arc::make_mut(layer);
            layer
                .bindings
                .retain(|_, binding| matches!(binding, Binding::Unavailable { .. }));
            let mut projected = layer.clone();
            for (slot, name) in plan {
                match name
                    .and_then(|name| binding(values, layer, &mut projected, slot, &name, report))
                {
                    Ok(bound) => {
                        layer.bindings.insert(slot, bound);
                    }
                    Err(reason) => report.warn(
                        Some(page),
                        Some(&layer.id),
                        &format!("Привязка не перенесена. {reason}"),
                    ),
                }
            }
            if !layer.bindings.is_empty() {
                report.bound_layers += 1;
            }
        }
        if !layer.children().is_empty()
            && let Kind::Board { children } | Kind::Group { children } =
                &mut Arc::make_mut(layer).kind
        {
            apply(children, page, plans, values, report);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::linked_archive};
    use etch_core::{
        document::{Document, Kind},
        edit::Operation,
        scene::Scene,
        tokens::{Slot, Value as TokenValue},
    };
    use serde_json::{Value, json};
    use std::io::Cursor;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn palette(active: &str, day: &str, night: &str, base_size: i32) -> Value {
        json!({
            "$metadata":{"activeThemes":[format!("Colors/{active}")],
                "tokenSetOrder":["Base/Shared","Colors/Day","Colors/Night"]},
            "$themes":[
                {"group":"Colors","name":"Day","selectedTokenSets":{"Colors/Day":"enabled","Base/Shared":"enabled"}},
                {"group":"Colors","name":"Night","selectedTokenSets":{"Colors/Night":"enabled","Base/Shared":"enabled"}}
            ],
            "Base/Shared":{
                "ink":{"$type":"color","$value":"#101010"},
                "button":{"bg":{"$type":"color","$value":"{ink}"}},
                "wide":{"$type":"sizing","$value":"{step} * 2"},
                "face":{"$type":"fontFamilies","$value":"Inter"},
                "title":{"$type":"typography","$value":{"fontFamilies":"{face}","fontSizes":"{step}",
                    "fontWeights":400,"lineHeights":1.25,"letterSpacing":"{step}"}}
            },
            "Colors/Day":{"ink":{"$type":"color","$value":day},"step":{"$type":"number","$value":base_size}},
            "Colors/Night":{"ink":{"$type":"color","$value":night},"step":{"$type":"number","$value":base_size+8}}
        })
    }

    fn design(mut app: Value, lib: &Value, modify: impl Fn(&mut Value)) -> Cursor<Vec<u8>> {
        let input = linked_archive(true, |_, data| {
            match data["id"].as_str() {
                Some("buy" | "button") => {
                    data["appliedTokens"] = json!({"fill":"button.bg","width":"wide"});
                }
                Some("original") => {
                    data["fills"] = json!([{"fillColor":"#3344FF"}]);
                    data["appliedTokens"] = json!({"fill":"button.bg"});
                }
                Some("label") => {
                    data["fills"] = json!([{"fillColor":"#AA1122"}]);
                    data["appliedTokens"] = json!({"fill":"button.bg"});
                    data["touched"] = json!(["text-content-text", "fill-group"]);
                }
                _ => {}
            }
            modify(data);
        });
        // The application already uses the obvious library prefix.
        app["Base/Shared"]["UI"] = json!({"button":{"bg":{"$type":"color","$value":"#FFFF22"}}});
        let mut zip = ZipWriter::new_append(input).expect("append");
        for (file, data) in [("app", &app), ("lib", lib)] {
            zip.start_file(
                format!("files/{file}/tokens.json"),
                SimpleFileOptions::default(),
            )
            .expect("zip");
            serde_json::to_writer(&mut zip, data).expect("write tokens");
        }
        zip.finish().expect("finish")
    }

    fn paint(doc: &Document, id: &str) -> String {
        let page = doc
            .pages
            .iter()
            .find(|page| page.id == "page")
            .expect("product");
        let scene = Scene::for_document(doc, page).expect("project");
        scene.get(id).expect("layer").layer.fill.clone()
    }

    /// Имя поставщика может уже встречаться в DTCG как часть пути к другому токену.
    #[test]
    fn switching_preserves_provider_names_that_match_a_generated_prefix() {
        let app = palette("Day", "#AA1122", "#AA2233", 24);
        let mut lib = palette("Night", "#4455FF", "#3344FF", 42);
        lib["Base/Shared"]["UI"] = json!({"ink":{"$type":"color","$value":"#999999"}});
        let preview = read(design(app, &lib, |_| {}), None).expect("import");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let saved = serde_json::to_vec(&preview.document).expect("save");
        let doc = serde_json::from_slice::<Document>(&saved).expect("reopen");
        let next = doc
            .apply(&[Operation::SetTokenSource {
                source: "lib".into(),
            }])
            .expect("provider")
            .document;
        let values = next.tokens.resolve().expect("resolve");
        assert_eq!(
            values.0["UI.ink"],
            etch_core::tokens::Value::Color {
                value: "#999999".into()
            }
        );
        assert_eq!(paint(&next, "label"), "#3344FF");
        let restored = next
            .apply(&[Operation::SetTokenSource {
                source: "app".into(),
            }])
            .expect("return")
            .document;
        assert_eq!(paint(&restored, "label"), "#AA1122");
        assert_eq!(restored.tokens.sets, doc.tokens.sets);
    }

    /// Три файла с одинаковой геометрией и разными ссылками на источники.
    fn overlapping(relations: &Value, selected: Option<&str>) -> Cursor<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let mut write = |path: &str, data: Value| {
            zip.start_file(path, SimpleFileOptions::default())
                .expect("zip");
            serde_json::to_writer(&mut zip, &data).expect("data");
        };
        let files =
            json!([{"id":"app","name":"A"},{"id":"one","name":"UI"},{"id":"two","name":"UI"}]);
        write(
            "manifest.json",
            json!({"type":"penpot/export-files","version":1,"files":files,"relations":relations}),
        );
        for (i, color) in ["#102030", "#112233", "#AABBCC"].into_iter().enumerate() {
            let item = &files[i];
            let base = format!("files/{}", item["id"].as_str().expect("file"));
            let mut meta = item.clone();
            if i == 0
                && let Some(id) = selected
            {
                meta["tokensSource"] = json!(id);
            }
            write(&format!("{base}.json"), meta);
            write(
                &format!("{base}/pages/p.json"),
                json!({"id":"p","index":0,"name":"Page"}),
            );
            let root = crate::penpot::ROOT;
            write(
                &format!("{base}/pages/p/{root}.json"),
                json!({"id":root,"type":"frame","shapes":["rect"]}),
            );
            write(
                &format!("{base}/pages/p/rect.json"),
                json!({"id":"rect","type":"rect","name":"Sample","parentId":root,
                "width":50,"height":30,"x":1,"y":1,"appliedTokens":{"fill":"button.bg"},"fills":[{"fillColor":color}]}),
            );
            write(
                &format!("{base}/tokens.json"),
                palette("Day", color, "#556677", 12),
            );
        }
        zip.finish().expect("archive")
    }

    /// Автоматически предлагаются только непосредственные и явно выбранные поставщики.
    #[test]
    fn indirect_catalogs_are_offered_only_when_selected_in_the_consumer() {
        for selected in [None, Some("two"), Some("absent")] {
            let input = overlapping(&json!([["app", "one"], ["one", "two"]]), selected);
            let preview = read(input, None).expect("open three files");
            let book = preview.document.tokens.sources.as_ref().expect("direct");
            assert!(book.providers.contains_key("one"));
            assert_eq!(book.providers.contains_key("two"), selected == Some("two"));
            assert_eq!(
                book.current(),
                if selected == Some("two") {
                    "two"
                } else {
                    "app"
                }
            );
            assert_eq!(preview.report.issues.is_empty(), selected != Some("absent"));
        }
    }

    /// Не смешивает два поставщика с одинаковыми именами и локальными ID.
    #[test]
    fn three_files_with_overlapping_ids_can_switch_twice_without_merging_either_source() {
        let input = overlapping(&json!([["app", "one"], ["app", "two"]]), None);
        let preview = read(input, None).expect("preview");
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.remapped_ids.len(), 2);
        let mut doc = preview.document;
        for (source, expected) in [("one", "#112233"), ("two", "#AABBCC"), ("app", "#102030")] {
            doc = doc
                .apply(&[Operation::SetTokenSource {
                    source: source.into(),
                }])
                .expect("switch")
                .document;
            for (page, id, fill) in [
                (0, "rect", expected),
                (1, "one-rect", "#112233"),
                (2, "two-rect", "#AABBCC"),
            ] {
                let scene = Scene::for_document(&doc, &doc.pages[page]).expect("scene");
                assert_eq!(scene.get(id).expect("item").layer.fill, fill);
            }
        }
    }

    /// Меняет источник для файла макета, сохраняя собственную тему и состояние библиотеки.
    #[test]
    fn switching_token_sources_keeps_the_consumers_theme_separate_from_the_provider() {
        let input = design(
            palette("Day", "#AA1122", "#AA2233", 24),
            &palette("Night", "#4455FF", "#3344FF", 40),
            |_| {},
        );
        let doc = read(input, None).expect("document").document;
        let select = |source: &str| {
            serde_json::from_value::<Operation>(json!({"op":"set_token_source","source":source}))
                .expect("source command")
        };
        let theme = |name: &str| Operation::SetTheme {
            name: format!("Colors/{name}"),
        };
        let check = |doc: &Document, color: &str| {
            assert_eq!(paint(doc, "label"), color);
            let scene = Scene::for_document(doc, &doc.pages[1]).expect("provider");
            assert_eq!(scene.get("button").expect("main").layer.bounds.width, 96.);
            assert_eq!(scene.get("button").expect("main").layer.fill, "#3344FF");
        };
        check(&doc, "#AA1122");
        assert!(doc.apply(&[select("unknown")]).is_err());
        let attached = doc.apply(&[select("lib")]).expect("attach");
        check(&attached.document, "#3344FF");
        assert_eq!(attached.document.tokens.active, "Colors/Night");
        assert_eq!(
            attached
                .document
                .revert(&attached.inverse)
                .expect("undo")
                .document,
            doc
        );
        assert!(
            attached
                .document
                .apply(&[Operation::SetTokens {
                    library: std::sync::Arc::clone(&doc.tokens)
                }])
                .is_err()
        );
        let changed = attached
            .document
            .apply(&[theme("Day")])
            .expect("consumer day")
            .document;
        check(&changed, "#4455FF");
        let saved = serde_json::to_vec(&changed).expect("serialize");
        let reopened: Document = serde_json::from_slice(&saved).expect("read");
        reopened.validate().expect("valid");
        check(&reopened, "#4455FF");
        let back = reopened.apply(&[select("app")]).expect("local").document;
        check(&back, "#AA1122");
        let local = back.apply(&[theme("Night")]).expect("local night").document;
        check(&local, "#AA2233");
        let external = local
            .apply(&[select("lib")])
            .expect("external again")
            .document;
        check(&external, "#3344FF");
        let restored = external
            .apply(&[select("app")])
            .expect("local again")
            .document;
        check(&restored, "#AA2233");
        assert_eq!(restored, local);
    }

    /// Темы без группы записываются с начальным разделителем в метаданных и без него в модели.
    #[test]
    fn ungrouped_local_themes_match_the_consumers_short_name_only() {
        let own = |group: &str| {
            let mut catalog = palette("Night", "#AA1122", "#AA2233", 24);
            for theme in catalog["$themes"].as_array_mut().expect("themes") {
                theme["group"] = json!(group);
            }
            catalog["$metadata"]["activeThemes"] = json!([format!("{group}/Night")]);
            catalog
        };
        for group in ["", "Colors"] {
            let mut provider = own("");
            provider["Colors/Night"]["ink"]["$value"] = json!("#0044AA");
            let input = design(own(group), &provider, |data| {
                if data["id"] == "app" {
                    data["tokensSource"] = json!("lib");
                }
            });
            let preview = read(input, None).expect("document");
            assert!(
                preview.report.issues.is_empty(),
                "{:?}",
                preview.report.issues
            );
            assert_eq!(preview.document.tokens.active, "Night");
            let local = preview
                .document
                .apply(&[Operation::SetTokenSource {
                    source: "app".into(),
                }])
                .expect("own")
                .document;
            assert_eq!(
                local.tokens.active,
                if group.is_empty() {
                    "Night"
                } else {
                    "Активные наборы"
                }
            );
            assert_eq!(paint(&local, "label"), "#AA2233");
        }
    }

    /// При возврате с внешней библиотеки восстанавливает локальные наборы с совпадающими именами.
    #[test]
    fn an_imported_external_catalog_can_switch_to_the_saved_local_palette() {
        let input = design(
            palette("Day", "#AA1122", "#98AA03", 24),
            &palette("Night", "#3344FF", "#111122", 40),
            |data| {
                if data["id"] == "app" {
                    data["tokensSource"] = json!("lib");
                }
            },
        );
        let preview = read(input, None).expect("document");
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        assert!(doc.tokens.is_external());
        assert_eq!(doc.tokens.sets.len(), 3);
        assert_eq!(
            doc.tokens.sources.as_ref().expect("linked").current(),
            "lib"
        );
        let local = doc
            .apply(&[Operation::SetTokenSource {
                source: "app".into(),
            }])
            .expect("own")
            .document;
        assert!(!local.tokens.is_external());
        assert_eq!(local.tokens.sets.len(), 6);
        assert_eq!(local.tokens.active, "Colors/Night");
        assert_eq!(paint(&local, "label"), "#98AA03");
        let external = local
            .apply(&[Operation::SetTokenSource {
                source: "lib".into(),
            }])
            .expect("external")
            .document;
        // Возврат к источнику применяет актуальный цвет только к потребителю.
        assert_eq!(paint(&doc, "label"), "#AA1122");
        assert_eq!(paint(&external, "label"), "#111122");
        let page = Scene::for_document(&external, &external.pages[1]).expect("provider");
        assert_eq!(
            page.get("original").expect("linked label").layer.fill,
            "#3344FF"
        );
        let mut expected = doc;
        std::sync::Arc::make_mut(&mut expected.tokens)
            .reapplied
            .insert("button.bg".into());
        // Локальное имя отсутствует в источнике. После первого посещения его значение уже известно.
        std::sync::Arc::make_mut(&mut expected.tokens)
            .retained
            .insert(
                "UI.button.bg".into(),
                TokenValue::Color {
                    value: "#FFFF22".into(),
                },
            );
        assert_eq!(external, expected);
    }

    #[test]
    fn a_consumer_can_use_a_different_theme_from_its_token_library() {
        let source = linked_archive(true, |path, value| match path {
            "files/app.json" => value["tokensSource"] = json!("lib"),
            "files/app/pages/page/buy.json" | "files/lib/pages/ui/button.json" => {
                value["appliedTokens"] = json!({"width":"wide"});
            }
            _ => {}
        });
        let mut zip = ZipWriter::new_append(source).expect("append");
        for (file, data) in [
            ("lib/tokens", palette("Day", "#3344FF", "#111122", 40)),
            (
                "app/tokens-status",
                json!({"activeThemes":["Colors/Night"],"activeSets":["Base/Shared","Colors/Night"]}),
            ),
            (
                "lib/tokens-status",
                json!({"activeThemes":["Colors/Day"],"activeSets":["Base/Shared","Colors/Day"]}),
            ),
        ] {
            zip.start_file(format!("files/{file}.json"), SimpleFileOptions::default())
                .expect("entry");
            serde_json::to_writer(&mut zip, &data).expect("tokens");
        }
        let preview = read(zip.finish().expect("finish"), None).expect("document");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.bound_layers, 2);
        let dir = tempfile::tempdir().expect("destination");
        let path = dir.path().join("control.etch");
        crate::portable::save(&preview.document, &path).expect("save");
        let doc = crate::portable::read(std::fs::File::open(path).expect("copy"))
            .expect("reopen")
            .document;
        let width = |doc: &Document, index: usize, id: &str| {
            Scene::for_document(doc, &doc.pages[index])
                .expect("scene")
                .get(id)
                .expect("layer")
                .layer
                .bounds
                .width
        };
        assert_eq!(width(&doc, 0, "buy"), 96.);
        assert_eq!(width(&doc, 1, "button"), 80.);
        let changed = doc
            .apply(&[Operation::SetTheme {
                name: "Colors/Day".into(),
            }])
            .expect("switch");
        assert_eq!(width(&changed.document, 0, "buy"), 80.);
        assert_eq!(width(&changed.document, 1, "button"), 80.);
        assert_eq!(
            changed
                .document
                .revert(&changed.inverse)
                .expect("undo")
                .document,
            doc
        );
    }

    #[test]
    fn linked_palettes_keep_distinct_aliases_and_independent_theme_combinations_after_reopen() {
        let app = palette("Day", "#AA1122", "#AA2233", 24);
        let lib = palette("Night", "#4455FF", "#3344FF", 42);
        let preview = read(design(app, &lib, |_| {}), None).expect("import");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let bytes = serde_json::to_vec(&preview.document).expect("save");
        let doc: Document = serde_json::from_slice(&bytes).expect("reopen");
        doc.validate().expect("valid");
        assert_eq!(doc.tokens.sets.len(), 6);
        assert_eq!(doc.tokens.themes.len(), 4);
        assert_eq!(doc.tokens.active, "Colors/Day");
        assert_eq!(doc.tokens.sets[3].name, "UI/Base/Shared");
        assert_eq!(paint(&doc, "buy"), "#3344FF");
        assert_eq!(paint(&doc, "label"), "#AA1122");
        let binding = |id: &str| {
            doc.layer(id).expect("layer").bindings[&Slot::Fill]
                .name()
                .to_owned()
        };
        assert_eq!(binding("buy"), binding("button"));
        assert_eq!(binding("label"), "button.bg");
        assert_ne!(binding("buy"), binding("label"));
        assert_ne!(binding("buy"), "UI.button.bg");
        let resolved = doc.tokens.resolve().expect("resolve");
        assert!(
            matches!(&resolved.0["UI.title"],TokenValue::Typography{size,tracking,..}
            if (*size-50.).abs()<f32::EPSILON && (*tracking-50.).abs()<f32::EPSILON)
        );
        let switched = doc
            .apply(&[Operation::SetTheme {
                name: "Colors/Night".into(),
            }])
            .expect("app dark");
        assert_eq!(paint(&switched.document, "buy"), "#3344FF");
        assert_eq!(paint(&switched.document, "label"), "#AA2233");
        let other = doc
            .tokens
            .themes
            .iter()
            .find(|t| t.group == "UI/Colors" && t.sets.iter().any(|set| set == "UI/Colors/Day"))
            .expect("independent selection");
        let changed = switched
            .document
            .apply(&[Operation::SetTheme {
                name: other.name.clone(),
            }])
            .expect("lib light");
        assert_eq!(
            changed.document.tokens.active_themes(),
            ["Colors/Night", "UI/Colors/Day"]
        );
        assert_eq!(paint(&changed.document, "buy"), "#4455FF");
        assert_eq!(paint(&changed.document, "label"), "#AA2233");
        let scene =
            Scene::for_document(&changed.document, &changed.document.pages[0]).expect("project");
        assert!((scene.get("buy").expect("buy").layer.bounds.width - 84.).abs() < f32::EPSILON);
        assert!(
            matches!(&scene.get("label").expect("label").layer.kind,Kind::Text{text,..} if text=="Купить")
        );
        let undo = changed
            .document
            .revert(&changed.inverse)
            .expect("undo library")
            .document;
        assert_eq!(undo, switched.document);
        assert_eq!(
            undo.revert(&switched.inverse).expect("undo app").document,
            doc
        );
    }

    #[test]
    fn a_missing_source_does_not_redirect_the_copy_to_an_unrelated_local_token() {
        let app = palette("Day", "#AA1122", "#AA2233", 24);
        let lib = palette("Night", "#4455FF", "#3344FF", 42);
        let preview = read(
            design(app, &lib, |data| {
                if data["id"] == "buy" {
                    data["shapeRef"] = json!("missing");
                }
            }),
            None,
        )
        .expect("import");
        assert!(
            preview
                .report
                .issues
                .iter()
                .any(|issue| issue.page.as_deref() == Some("page")
                    && issue.layer.as_deref() == Some("buy")
                    && issue.reason.contains("button.bg"))
        );
        assert!(
            preview
                .document
                .layer("buy")
                .expect("copy")
                .bindings
                .is_empty()
        );
        assert_eq!(paint(&preview.document, "buy"), "#3344FF");
        assert_eq!(paint(&preview.document, "label"), "#AA1122");
    }

    #[test]
    fn the_active_groups_share_the_declared_set_order_and_keep_all_their_choices() {
        let app = palette("Day", "#AA1122", "#AA2233", 24);
        let mut lib = palette("Night", "#4455FF", "#3344FF", 42);
        lib["$metadata"] = json!({
            "activeThemes":["Density/Large","Colors/Night"],
            "activeSets":["Density/Large","Colors/Night","Base/Shared"],
            "tokenSetOrder":["Base/Shared","Colors/Day","Colors/Night","Density/Small","Density/Large"]
        });
        for (color, density, n) in [("Day", "Small", 42), ("Night", "Large", 50)] {
            lib[format!("Colors/{color}")]
                .as_object_mut()
                .expect("map")
                .remove("step");
            let set = format!("Density/{density}");
            lib[&set] = json!({"step":{"$type":"sizing","$value":n}});
            lib["$themes"].as_array_mut().expect("themes").push(json!({
                "group":"Density","name":density,"selectedTokenSets":{(set):"enabled"}
            }));
        }
        let preview = read(design(app, &lib, |_| {}), None).expect("grouped");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        assert_eq!(doc.tokens.themes.len(), 6);
        assert_eq!(
            doc.tokens.active_themes(),
            ["Colors/Day", "UI/Colors/Night", "UI/Density/Large"]
        );
        assert_eq!(
            doc.tokens.active_sets(),
            [
                "Base/Shared",
                "Colors/Day",
                "UI/Base/Shared",
                "UI/Colors/Night",
                "UI/Density/Large"
            ]
        );
        let small = doc
            .tokens
            .themes
            .iter()
            .find(|t| t.group == "UI/Density" && t.sets == ["UI/Density/Small"])
            .expect("dense layout");
        let adjusted = doc
            .apply(&[Operation::SetTheme {
                name: small.name.clone(),
            }])
            .expect("switch")
            .document;
        assert_eq!(paint(&adjusted, "buy"), "#3344FF");
        let scene = Scene::for_document(&adjusted, &adjusted.pages[0]).expect("project");
        assert!((scene.get("buy").expect("buy").layer.bounds.width - 84.).abs() < f32::EPSILON);
    }

    #[test]
    fn linked_tokens_share_the_budget_including_all_disabled_sets() {
        use etch_core::tokens::MAX_TOKENS;
        for extra in [0, 1] {
            let input = linked_archive(true, |_, _| {});
            let mut zip = ZipWriter::new_append(input).expect("append");
            let own = MAX_TOKENS / 2;
            for (file, count) in [("app", own), ("lib", MAX_TOKENS - own + extra)] {
                zip.start_file(
                    format!("files/{file}/tokens.json"),
                    SimpleFileOptions::default(),
                )
                .expect("zip");
                let entries: serde_json::Map<_, _> = (0..count)
                    .map(|i| (format!("x{i}"), json!({"$value":1})))
                    .collect();
                let mut data = json!({"S":{"$type":"number"},"$themes":[{"name":"Off","selectedTokenSets":{}}],"$metadata":{"activeThemes":["/Off"]}});
                data["S"].as_object_mut().expect("map").extend(entries);
                serde_json::to_writer(&mut zip, &data).expect("tokens");
            }
            let preview = read(zip.finish().expect("finish"), None).expect("preview");
            let warnings = preview.report.issues;
            assert_eq!(
                warnings
                    .iter()
                    .filter(|issue| issue.reason.contains("общий лимит"))
                    .count(),
                extra
            );
            let tokens = preview.document.tokens;
            assert_eq!(tokens.sources.is_some(), extra == 0);
            assert_eq!(tokens.sets.len(), 2 - extra);
            assert_eq!(tokens.sets[0].tokens.len(), own);
            assert_eq!(preview.report.tokens, 0);
        }
    }

    #[test]
    fn linked_sets_accept_the_exact_shared_limit_and_report_an_excess_without_replacing_the_consumer()
     {
        use etch_core::tokens::MAX_SETS;
        for extra in [0, 1] {
            let app = palette("Day", "#AA1122", "#AA2233", 24);
            let mut lib = palette("Night", "#4455FF", "#3344FF", 42);
            for i in 6..MAX_SETS + extra {
                lib[format!("Draft {i}")] = json!({});
            }
            let preview = read(design(app, &lib, |_| {}), None).expect("preview");
            let exceeded = preview
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("общий лимит"));
            assert_eq!(exceeded, extra == 1);
            assert_eq!(preview.document.tokens.sources.is_some(), extra == 0);
            let expected = if extra == 0 { MAX_SETS } else { 3 };
            assert_eq!(preview.document.tokens.sets.len(), expected);
            assert_eq!(paint(&preview.document, "label"), "#AA1122");
        }
    }

    #[test]
    fn only_real_theme_counts_hit_the_limit_and_keep_the_original_layout() {
        for (n, expected) in [(64, 66), (65, 67), (126, 128), (127, 128)] {
            let app = palette("Day", "#AA1122", "#AA2233", 24);
            let mut lib = palette("Night", "#4455FF", "#3344FF", 42);
            for i in 2..n {
                let mut theme = lib["$themes"][0].clone();
                theme["name"] = json!(format!("Choice {i}"));
                lib["$themes"].as_array_mut().expect("themes").push(theme);
            }
            let preview = read(design(app, &lib, |_| {}), None).expect("bounded");
            assert_eq!(
                preview
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.reason.contains("128")),
                n > 126
            );
            assert_eq!(preview.document.tokens.themes.len(), expected);
            assert_eq!(preview.document.tokens.sets.len(), 6);
            assert_eq!(paint(&preview.document, "buy"), "#3344FF");
            assert_eq!(paint(&preview.document, "label"), "#AA1122");
        }
    }

    #[test]
    fn an_alias_cycle_in_a_library_never_falls_back_to_matching_application_names() {
        let app = palette("Day", "#AA1122", "#AA2233", 24);
        let mut lib = palette("Night", "#4455FF", "#3344FF", 42);
        lib["Colors/Night"]["ink"]["$value"] = json!("{button.bg}");
        let preview = read(design(app, &lib, |_| {}), None).expect("retain other palette");
        assert!(
            preview
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("cycle"))
        );
        assert!(
            preview
                .report
                .issues
                .iter()
                .any(|i| i.layer.as_deref() == Some("buy") && i.reason.contains("button.bg"))
        );
        assert!(
            preview
                .document
                .layer("buy")
                .expect("copy")
                .bindings
                .is_empty()
        );
        assert_eq!(paint(&preview.document, "buy"), "#3344FF");
        assert_eq!(paint(&preview.document, "label"), "#AA1122");
    }

    #[test]
    fn a_numbered_name_or_a_long_unicode_prefix_never_steals_an_existing_definition() {
        let mut app = palette("Day", "#AA1122", "#AA2233", 24);
        let mut lib = palette("Night", "#4455FF", "#3344FF", 42);
        app["Base/Shared"]["UI.button.bg (9)"] = json!({"$type":"color","$value":"#FF3355"});
        app["UI/Base/Shared"] = json!({});
        app["UI/Base/Shared (6)"] = json!({});
        let mut conflict = app["$themes"][0].clone();
        conflict["name"] = json!("Day · UI/Colors/Day");
        app["$themes"]
            .as_array_mut()
            .expect("themes")
            .push(conflict);
        let prefix = "ё".repeat(127);
        for (alias, suffix, color) in [("primary", "a", "#221144"), ("secondary", "b", "#110033")] {
            let key = format!("{prefix}{suffix}");
            lib["Base/Shared"][&key] = json!({"$type":"color","$value":color});
            lib["Base/Shared"][alias] = json!({"$type":"color","$value":format!("{{{key}}}")});
        }
        let preview = read(design(app, &lib, |_| {}), None).expect("import");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        let values = doc.tokens.resolve().expect("resolve");
        for (token, color) in [
            ("UI.button.bg", "#FFFF22"),
            ("UI.button.bg (9)", "#FF3355"),
            ("UI.primary", "#221144"),
            ("UI.secondary", "#110033"),
        ] {
            assert!(matches!(&values.0[token],TokenValue::Color{value} if value==color));
        }
        assert_eq!(doc.tokens.themes.len(), 5);
        assert_eq!(paint(&doc, "buy"), "#3344FF");
        assert_eq!(paint(&doc, "label"), "#AA1122");
    }

    #[test]
    fn a_reference_to_an_unrelated_layer_is_not_an_authority_for_an_inherited_token() {
        for invalid in ["buy", "label"] {
            let app = palette("Day", "#AA1122", "#AA2233", 24);
            let lib = palette("Night", "#4455FF", "#3344FF", 42);
            let preview = read(
                design(app, &lib, |data| {
                    if data["id"] == "buy" {
                        data["shapeRef"] = json!(invalid);
                    }
                }),
                None,
            )
            .expect("show unresolved links");
            let buy = preview.document.layer("buy").expect("buy");
            assert!(buy.bindings.is_empty(), "{invalid}");
            assert!(
                preview
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.layer.as_deref() == Some("buy")
                        && issue.reason.contains("button.bg"))
            );
        }
    }

    #[test]
    fn exceeding_the_combined_set_limit_keeps_consumer_tokens_and_the_library_paint() {
        for (extra, transferred) in [(506, true), (507, false)] {
            let mut app = palette("Day", "#AA1122", "#AA2233", 24);
            let lib = palette("Night", "#4455FF", "#3344FF", 42);
            for i in 0..extra {
                app[format!("draft/{i}")] = json!({});
            }
            let preview = read(design(app, &lib, |_| {}), None).expect("limits");
            assert_eq!(preview.report.issues.is_empty(), transferred);
            let doc = preview.document;
            assert_eq!(doc.tokens.sets.len(), if transferred { 512 } else { 510 });
            assert_eq!(
                !doc.layer("buy").expect("button").bindings.is_empty(),
                transferred
            );
            assert_eq!(paint(&doc, "buy"), "#3344FF");
            assert_eq!(paint(&doc, "label"), "#AA1122");
        }
    }

    #[test]
    fn selecting_the_library_alone_preserves_its_original_names_and_active_theme() {
        let app = palette("Day", "#AA1122", "#AA2233", 24);
        let lib = palette("Night", "#4455FF", "#3344FF", 42);
        let preview = read(design(app, &lib, |_| {}), Some("lib")).expect("one file");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        assert_eq!(doc.tokens.active, "Colors/Night");
        assert_eq!(doc.tokens.themes.len(), 2);
        assert_eq!(doc.tokens.sets[0].name, "Base/Shared");
        assert_eq!(
            doc.layer("button").expect("button").bindings[&Slot::Fill].name(),
            "button.bg"
        );
    }
}
