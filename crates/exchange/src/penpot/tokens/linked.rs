use super::binding;
use super::compose::{Names, Pool, combine};
use crate::penpot::{FileInfo, Report, SourceFile};
use etch_core::{
    component::{Attribute, Component},
    document::{Document, Kind, Layer},
    tokens::{Library, MAX_SETS, MAX_TOKENS, Resolved, Slot},
};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

#[derive(Default)]
pub(in crate::penpot) struct Links {
    names: Vec<Names>,
    pages: HashMap<String, usize>,
}

fn count(library: &Library) -> usize {
    library.sets.iter().map(|set| set.tokens.len()).sum()
}

impl Links {
    pub(in crate::penpot) fn prepare(
        sources: &mut [(&FileInfo, SourceFile)],
        doc: &mut Document,
        report: &mut Report,
    ) -> Self {
        if let [(_, source)] = sources {
            doc.tokens = Arc::new(std::mem::take(&mut source.tokens));
            return Self::default();
        }
        let mut pool = Pool::default();
        let mut links = Self::default();
        let mut library = Library::default();
        for (index, (file, contents)) in sources.iter_mut().enumerate() {
            let mut source = std::mem::take(&mut contents.tokens);
            for page in contents.pages.keys() {
                links.pages.insert(page.clone(), index);
            }
            if library.sets.len() + source.sets.len() > MAX_SETS
                || count(&library) + count(&source) > MAX_TOKENS
            {
                report.warn(
                    None,
                    None,
                    &format!(
                        "Наборы файла {} превышают общий лимит токенов документа и не перенесены",
                        file.id
                    ),
                );
                links.names.push(Names::new());
                continue;
            }
            links.names.push(pool.qualify(file, &mut source, report));
            combine(&mut library, source, report);
        }
        doc.tokens = Arc::new(library);
        links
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
        for page in &doc.pages {
            let names = &self.names[self.pages[&page.id]];
            collect(&page.layers, names, false, &mut index);
        }
        let mut plans = HashMap::new();
        for (&id, &origin) in &index {
            if origin.layer.bindings.is_empty() {
                continue;
            }
            let mut planned = BTreeMap::new();
            for (&slot, binding) in &origin.layer.bindings {
                planned.insert(slot, origin.qualify(slot, binding.name(), &index));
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
    member: bool,
}
type Index<'a> = HashMap<&'a str, Origin<'a>>;
type Plans = HashMap<String, BTreeMap<Slot, Result<String, String>>>;

fn collect<'a>(layers: &'a [Arc<Layer>], names: &'a Names, inside: bool, index: &mut Index<'a>) {
    for layer in layers {
        let member = inside || matches!(layer.component, Component::Main(_));
        index.insert(
            &layer.id,
            Origin {
                layer,
                names,
                member,
            },
        );
        collect(layer.children(), names, member, index);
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
                && !overrides.contains(&attr)
            {
                let Some(&next) = index.get(source.as_str()).filter(|origin| {
                    origin.member
                        && std::mem::discriminant(&origin.layer.kind)
                            == std::mem::discriminant(&self.layer.kind)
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
            layer.bindings.clear();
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
            .find(|t| {
                t.sets.iter().any(|set| set == "UI/Colors/Day")
                    && t.sets.iter().any(|set| set == "Colors/Night")
            })
            .expect("independent selection");
        let changed = switched
            .document
            .apply(&[Operation::SetTheme {
                name: other.name.clone(),
            }])
            .expect("lib light");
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
        assert_eq!(doc.tokens.themes.len(), 8);
        let active = doc
            .tokens
            .themes
            .iter()
            .find(|t| t.name == doc.tokens.active)
            .expect("active");
        assert_eq!(
            active.sets,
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
            .find(|t| {
                t.sets
                    .ends_with(&["UI/Colors/Night".into(), "UI/Density/Small".into()])
            })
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
    fn excessive_combinations_keep_the_original_layout_and_report_the_limit() {
        for (n, expected) in [(64, 128), (65, 1)] {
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
                n > 64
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
        assert_eq!(doc.tokens.themes.len(), 6);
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
