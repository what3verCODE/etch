use super::{Report, Tree};
use etch_core::{
    component::{Attribute, Component, Definition},
    document::{Document, Kind, Layer, valid_id},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

pub(super) struct Main {
    pub(super) page: String,
    definition: Definition,
}

impl super::SourceFile {
    /// Проверяет и оригиналы без экземпляров, которых не найдёт обход связей слоёв.
    pub(super) fn check_mains(&self, report: &mut Report) {
        for (id, main) in &self.components {
            if !self
                .pages
                .get(&main.page)
                .is_some_and(|page| page.shapes.contains_key(id))
            {
                report.warn(
                    Some(&main.page),
                    Some(id),
                    "В архиве отсутствует слой исходного компонента",
                );
            }
        }
    }
}

pub(super) fn register(
    raw: &Value,
    id: &str,
    file: &str,
    mains: &mut HashMap<String, Main>,
    report: &mut Report,
) -> Result<(), String> {
    if raw["id"] != id {
        return Err("component identifier mismatch".into());
    }
    if raw["deleted"] == true {
        report.warn(None, None, &format!("Архивный компонент {id} пропущен"));
        return Ok(());
    }
    let layer = raw["mainInstanceId"]
        .as_str()
        .filter(|s| valid_id(s))
        .ok_or("missing main component layer")?;
    let page = raw["mainInstancePage"]
        .as_str()
        .filter(|s| valid_id(s))
        .ok_or("missing main component page")?;
    let path = raw["path"].as_str().unwrap_or_default().into();
    let mut properties = BTreeMap::new();
    let mut property_order = Vec::new();
    for property in raw["variantProperties"].as_array().into_iter().flatten() {
        let name = property["name"].as_str().ok_or("invalid variant name")?;
        let value = property["value"].as_str().ok_or("invalid variant value")?;
        property_order.push(name.to_owned());
        if properties
            .insert(name.to_owned(), value.to_owned())
            .is_some()
        {
            return Err("duplicate variant property".into());
        }
    }
    let definition = Definition {
        id: id.into(),
        path,
        properties,
        property_order,
        library: (file != report.source).then(|| file.to_owned()),
        variant_group: raw["variantId"].as_str().map(str::to_owned),
    };
    if mains
        .insert(
            layer.to_owned(),
            Main {
                page: page.to_owned(),
                definition,
            },
        )
        .is_some()
    {
        return Err("duplicate component root".into());
    }
    Ok(())
}

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    pub(super) fn component(&mut self, layer: &mut Layer, raw: &Value) {
        if let Some(main) = self.mains.get(&layer.id) {
            if main.page != self.page
                || raw["componentId"] != main.definition.id
                || raw["mainInstance"] != true
            {
                self.issue(&layer.id, "Не совпадают свойства исходного компонента");
                return;
            }
            layer.component = Component::Main(Box::new(main.definition.clone()));
            self.report.components += 1;
        } else if let Some(source) = raw["shapeRef"].as_str() {
            let mut overrides = BTreeSet::new();
            let mut swap_slot = None;
            for touched in raw["touched"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                match touched {
                    "geometry-group" => overrides.extend([
                        Attribute::X,
                        Attribute::Y,
                        Attribute::Width,
                        Attribute::Height,
                        Attribute::Transform,
                        Attribute::ProportionLock,
                    ]),
                    "constraints-group" => {
                        overrides.extend([
                            Attribute::ConstraintsH,
                            Attribute::ConstraintsV,
                            Attribute::FixedScroll,
                        ]);
                    }
                    "fill-group" => overrides.extend([Attribute::Fill]),
                    "stroke-group" => overrides.extend([Attribute::Stroke]),
                    "shadow-group" | "blur-group" => overrides.extend([Attribute::Effects]),
                    "grids-group" => overrides.extend([Attribute::Grids]),
                    "exports-group" => overrides.extend([Attribute::Exports]),
                    "visibility-group" => overrides.extend([Attribute::Hidden]),
                    "name-group" => overrides.extend([Attribute::Name]),
                    "radius-group" => overrides.extend([Attribute::Radius]),
                    "modifiable-group" => overrides.extend([Attribute::Locked]),
                    "text-content-text" => overrides.extend([Attribute::Text]),
                    "text-content-attribute" | "text-font-group" | "text-display-group" => {
                        overrides.extend([Attribute::Typography]);
                    }
                    "layout-container" => overrides.extend([Attribute::Layout]),
                    "layout-padding" => overrides.extend([Attribute::LayoutPadding]),
                    "layout-gap" => overrides.extend([Attribute::LayoutGap]),
                    "layout-align-items" => overrides.extend([Attribute::LayoutAlignItems]),
                    "layout-justify-items" => overrides.extend([Attribute::LayoutJustifyItems]),
                    "layout-justify-content" => overrides.extend([Attribute::LayoutJustifyContent]),
                    "layout-align-content" => overrides.extend([Attribute::LayoutAlignContent]),
                    "layout-flex-dir" => overrides.extend([Attribute::LayoutFlexDirection]),
                    "layout-wrap-type" => overrides.extend([Attribute::LayoutWrap]),
                    "layout-grid-dir" => overrides.extend([Attribute::LayoutGridDirection]),
                    "layout-grid-columns" => overrides.extend([Attribute::LayoutGridColumns]),
                    "layout-grid-rows" => overrides.extend([Attribute::LayoutGridRows]),
                    "layout-grid-cells" => overrides.extend([Attribute::LayoutGridCells]),
                    "layout-item" => overrides.extend([Attribute::Item]),
                    "layout-item-h-sizing" => overrides.extend([Attribute::ItemWidth]),
                    "layout-item-v-sizing" => overrides.extend([Attribute::ItemHeight]),
                    "layout-item-margin" => overrides.extend([Attribute::ItemMargin]),
                    "layout-item-align-self" => overrides.extend([Attribute::ItemAlign]),
                    "layout-item-absolute" => overrides.extend([Attribute::ItemAbsolute]),
                    "layout-item-z-index" => overrides.extend([Attribute::ItemZIndex]),
                    "layout-item-min-w" => overrides.extend([Attribute::ItemMinWidth]),
                    "layout-item-max-w" => overrides.extend([Attribute::ItemMaxWidth]),
                    "layout-item-min-h" => overrides.extend([Attribute::ItemMinHeight]),
                    "layout-item-max-h" => overrides.extend([Attribute::ItemMaxHeight]),
                    _ => {
                        if let Some(slot) = touched.strip_prefix("swap-slot-") {
                            // После миграции дубликата страницы слот может указывать на сам экземпляр.
                            if slot == layer.id {
                                self.issue(&layer.id, "Слот замены ссылается на сам экземпляр, сохранена связь с оригиналом");
                            } else {
                                swap_slot = Some(slot.to_owned());
                            }
                        }
                    }
                }
            }
            layer.component = Component::Instance {
                source: source.into(),
                swap_slot,
                overrides,
            };
            if raw["componentId"].is_string() {
                self.report.instances += 1;
            }
        } else if raw["componentId"].is_string() {
            self.issue(&layer.id, "Нет оригинала компонента или ссылки на него");
        }
    }
}

fn collect(layers: &[Arc<Layer>], inside: bool, out: &mut HashMap<String, Arc<Layer>>) {
    for layer in layers {
        let member = inside || matches!(layer.component, Component::Main(_));
        if member {
            out.insert(layer.id.clone(), Arc::clone(layer));
        }
        collect(layer.children(), member, out);
    }
}

pub(super) fn link(doc: &mut Document, report: &mut Report) {
    let mut originals = HashMap::new();
    for page in &doc.pages {
        collect(&page.layers, false, &mut originals);
    }
    for page in &mut doc.pages {
        connect(&mut page.layers, &page.id, &originals, None, report);
    }
}

// A nested copy can refer straight to a remote child. Reconnect it to its
// enclosing main only when the reference chain identifies a unique member.
fn nearer_sources<'a>(
    parent: Option<&'a Layer>,
    sources: &'a HashMap<String, Arc<Layer>>,
) -> HashMap<&'a str, Option<&'a Layer>> {
    let mut members = HashMap::new();
    if let Some(parent) = parent.filter(|layer| layer.component.source().is_some()) {
        for child in parent.children() {
            let mut member = child;
            for _ in 0..24 {
                let Some(remote) = member.component.source().and_then(|id| sources.get(id)) else {
                    break;
                };
                if remote.component.definition().is_some() {
                    break;
                }
                members
                    .entry(remote.id.as_str())
                    .and_modify(|entry| *entry = None)
                    .or_insert_with(|| Some(child.as_ref()));
                member = remote;
            }
        }
    }
    members
}

/// В экспорте после обновления основного компонента ключ места замены может пережить прежнюю кнопку.
/// У оригинала он обозначает место, у копии с другим источником — локальную замену именно в этом месте.
fn resolve_slot<'a>(
    key: &str,
    layer: &Layer,
    source: &Layer,
    parent: Option<&'a Layer>,
    sources: &'a HashMap<String, Arc<Layer>>,
) -> Result<Option<&'a Layer>, &'static str> {
    const MISSING: &str = "Не найден исходный слой заменённого экземпляра";
    let is_component = source.component.definition().is_some();
    let candidate = if let Some(original) = sources.get(key) {
        original
    } else if let Some(parent) = parent {
        let mut members = parent.children().iter().filter(|item| {
            matches!(&item.component,
            Component::Instance{swap_slot:Some(slot),..} if slot==key)
        });
        let member = members.next().ok_or(MISSING)?;
        if members.next().is_some() {
            return Err("Одно место замены указано у нескольких вложенных экземпляров");
        }
        // После передачи замены в оригинал копия уже следует за новой кнопкой.
        if source.id == member.id {
            return Ok(None);
        }
        member
    } else if is_component && sources.contains_key(&layer.id) && valid_id(key) {
        return Ok(None);
    } else {
        return Err(MISSING);
    };
    if is_component
        && candidate
            .component
            .source()
            .is_some_and(|id| sources.contains_key(id))
        && candidate.kind.shape_type() == layer.kind.shape_type()
    {
        Ok(Some(candidate))
    } else {
        Err(MISSING)
    }
}

fn connect(
    layers: &mut [Arc<Layer>],
    page: &str,
    sources: &HashMap<String, Arc<Layer>>,
    parent: Option<&Layer>,
    report: &mut Report,
) {
    let nearer = nearer_sources(parent, sources);
    for layer in layers {
        if let Component::Instance {
            source,
            swap_slot: None,
            ..
        } = &layer.component
            && let Some(Some(member)) = nearer.get(source.as_str())
            && member.kind.shape_type() == layer.kind.shape_type()
            && let Component::Instance { source, .. } = &mut Arc::make_mut(layer).component
        {
            source.clone_from(&member.id);
        }
        if let Component::Instance {
            source, swap_slot, ..
        } = &layer.component
        {
            if let Some(original) = sources.get(source)
                && layer.kind.shape_type() == original.kind.shape_type()
            {
                let slot = swap_slot.as_deref().and_then(|key| {
                    resolve_slot(key, layer, original, parent, sources).unwrap_or_else(|message| {
                        report.warn(Some(page), Some(&layer.id), message);
                        None
                    })
                });
                let changes = differences(layer, original, slot);
                if let Component::Instance {
                    overrides,
                    swap_slot,
                    ..
                } = &mut Arc::make_mut(layer).component
                {
                    *swap_slot = slot.map(|member| member.id.clone());
                    overrides.extend(changes);
                }
                report.linked_layers += 1;
            } else {
                report.warn(
                    Some(page),
                    Some(&layer.id),
                    &format!("Не найден исходный слой {source}, сохранено локальное значение"),
                );
                Arc::make_mut(layer).component = Component::None;
            }
        }
        let original = layer.component.source().and_then(|id| sources.get(id));
        if !layer.children().is_empty()
            && let Kind::Board { children } | Kind::Group { children } =
                &mut Arc::make_mut(layer).kind
        {
            connect(children, page, sources, original.map(AsRef::as_ref), report);
        }
    }
}

// Older exports do not mark every local edit as touched. Preserve the actual stored values.
fn differences(layer: &Layer, source: &Layer, slot: Option<&Layer>) -> BTreeSet<Attribute> {
    let mut changes = BTreeSet::new();
    let a = layer.bounds;
    let b = source.bounds;
    // У заменённого компонента внешнее размещение по-прежнему наследуется от слота.
    let placement = slot.unwrap_or(source);
    changes.extend(layer.item.changed_attributes(placement.item));
    changes.extend(layer.layout.changed_attributes(&source.layout));
    let position = slot.or_else(|| source.component.definition().is_none().then_some(source));
    for (attr, different) in [
        (
            Attribute::X,
            position.is_some_and(|original| (a.x - original.bounds.x).abs() > 0.001),
        ),
        (
            Attribute::Y,
            position.is_some_and(|original| (a.y - original.bounds.y).abs() > 0.001),
        ),
        (Attribute::Width, (a.width - b.width).abs() > 0.001),
        (Attribute::Height, (a.height - b.height).abs() > 0.001),
        (Attribute::Name, layer.name != source.name),
        (
            Attribute::Fill,
            !layer.fill.eq_ignore_ascii_case(&source.fill)
                || layer.fill_hit != source.fill_hit
                || layer.export.hide_fill != source.export.hide_fill
                || layer.gradient != source.gradient
                || layer.primary_image() != source.primary_image()
                || layer.additional_fills != source.additional_fills
                || layer.fill_opacity.to_bits() != source.fill_opacity.to_bits(),
        ),
        (
            Attribute::Stroke,
            layer.stroke != source.stroke || layer.additional_strokes != source.additional_strokes,
        ),
        (
            Attribute::Combination,
            layer.combination != source.combination,
        ),
        (Attribute::Effects, layer.effects != source.effects),
        (Attribute::Grids, layer.grids != source.grids),
        (Attribute::Exports, layer.exports != source.exports),
        (Attribute::FixedScroll, layer.scrolling != source.scrolling),
        (Attribute::Transform, layer.transform != source.transform),
        (
            Attribute::Opacity,
            layer.opacity.to_bits() != source.opacity.to_bits(),
        ),
        (Attribute::Radius, !layer.same_corners(source)),
        (Attribute::Hidden, layer.hidden != source.hidden),
        (Attribute::Locked, layer.locked != source.locked),
        (
            Attribute::Overflow,
            layer.show_content != source.show_content,
        ),
        (
            Attribute::Click,
            layer.click != source.click || layer.interactions != source.interactions,
        ),
        (
            Attribute::ConstraintsH,
            layer.constraints_h != source.constraints_h,
        ),
        (
            Attribute::ConstraintsV,
            layer.constraints_v != source.constraints_v,
        ),
        (
            Attribute::ProportionLock,
            layer.proportions != source.proportions,
        ),
    ] {
        if different {
            changes.insert(attr);
        }
    }
    for slot in layer.bindings.keys().chain(source.bindings.keys()) {
        if layer.bindings.get(slot) != source.bindings.get(slot) {
            changes.insert(Attribute::for_slot(*slot));
        }
    }
    if changes.contains(&Attribute::Fill)
        && (layer.fill_images().next().is_some() || source.fill_images().next().is_some())
    {
        changes.insert(Attribute::Image);
    }
    compare_content(&layer.kind, &source.kind, &mut changes);
    changes
}

fn compare_content(layer: &Kind, source: &Kind, changes: &mut BTreeSet<Attribute>) {
    match (layer, source) {
        (
            Kind::Text {
                text,
                ranges,
                options,
                size,
                family,
                weight,
                line_height,
                tracking,
            },
            Kind::Text {
                text: other,
                ranges: original,
                options: format,
                size: points,
                family: face,
                weight: strength,
                line_height: height,
                tracking: spacing,
            },
        ) => {
            if text != other {
                changes.insert(Attribute::Text);
            }
            if ranges != original {
                changes.insert(Attribute::Ranges);
            }
            if options != format
                || family != face
                || weight != strength
                || size.to_bits() != points.to_bits()
                || line_height.to_bits() != height.to_bits()
                || tracking.to_bits() != spacing.to_bits()
            {
                changes.insert(Attribute::Typography);
            }
        }
        (Kind::Path { path }, Kind::Path { path: other }) if !path.equivalent(other) => {
            changes.insert(Attribute::Path);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::archive};
    use etch_core::{
        document::{Document, Kind},
        edit::{Operation, Properties},
        scene::Scene,
    };
    use serde_json::{Value, json};
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn imported_toolbar() -> Document {
        imported_toolbar_with(&json!({}))
    }

    /// Меняет только перечисленные поля тестовых слоёв в исходном архиве Penpot.
    fn imported_toolbar_with(properties: &Value) -> Document {
        let input = archive(1, &["a", "b", "main", "other", "tools", "bar"], &json!({}));
        let mut zip = ZipWriter::new_append(input).expect("append");
        let mut write = |path: &str, data: Value| {
            zip.start_file(path, SimpleFileOptions::default())
                .expect("zip");
            serde_json::to_writer(&mut zip, &data).expect("json");
        };
        for id in ["main", "other", "tools"] {
            write(
                &format!("files/design/components/{id}.json"),
                json!({
                    "id":id,"mainInstanceId":id,"mainInstancePage":"p"
                }),
            );
        }
        for (id, parent, x, extra) in [
            (
                "main",
                "outer",
                220,
                json!({"mainInstance":true,"componentId":"main","shapes":["caption"]}),
            ),
            (
                "other",
                "outer",
                255,
                json!({"mainInstance":true,"componentId":"other"}),
            ),
            (
                "tools",
                "outer",
                280,
                json!({"mainInstance":true,"componentId":"tools","shapes":["slot","near"],
                "strokes":[{"strokeColor":"#222"},{"strokeColor":"#f00"}],
                "fills":[{"fillColor":"#fff"},{"fillColor":"#00f"}]}),
            ),
            (
                "slot",
                "tools",
                284,
                json!({"componentId":"main","shapeRef":"main"}),
            ),
            (
                "bar",
                "outer",
                340,
                json!({"componentId":"tools","shapeRef":"tools","shapes":["selected","normal"],
                "strokes":[{"strokeColor":"#222"},{"strokeColor":"#f00","hidden":true}],
                "fills":[{"fillColor":"#fff"},{"fillColor":"#0f0"}]}),
            ),
            (
                "selected",
                "bar",
                353,
                json!({"componentId":"other","shapeRef":"other","touched":["swap-slot-slot"]}),
            ),
            (
                "near",
                "tools",
                306,
                json!({"componentId":"main","shapeRef":"main","shapes":["near-caption"]}),
            ),
            (
                "normal",
                "bar",
                366,
                json!({"componentId":"main","shapeRef":"near","shapes":["local-caption"]}),
            ),
            (
                "caption",
                "main",
                222,
                json!({"type":"text","name":"Caption","content":{"text":"Open","fontSize":14}}),
            ),
            (
                "near-caption",
                "near",
                308,
                json!({"type":"text","name":"Caption","shapeRef":"caption","content":{"text":"Send","fontSize":14}}),
            ),
            (
                "local-caption",
                "normal",
                368,
                json!({"type":"text","name":"Caption","shapeRef":"caption","content":{"text":"Купить","fontSize":14}}),
            ),
        ] {
            let mut layer = json!({"id":id,"type":"frame","name":"Board","parentId":parent,
                "x":x,"y":50,"width":32,"height":24});
            for attributes in [extra, properties[id].clone()] {
                if let Value::Object(fields) = attributes {
                    layer.as_object_mut().expect("shape").extend(fields);
                }
            }
            write(&format!("files/design/pages/p/{id}.json"), layer);
        }
        let imported = read(zip.finish().expect("finish"), None).expect("read");
        assert_eq!(imported.report.issues.len(), 0);
        imported.document
    }

    #[test]
    fn stacked_fill_and_stacked_stroke_overrides_remain_without_touch_flags() {
        let doc = imported_toolbar();
        let check = |doc: &Document, color: &str, hidden: bool| {
            let scene = Scene::for_document(doc, &doc.pages[0]).expect("instances");
            let bar = &scene.get("bar").expect("toolbar").layer;
            assert_eq!(bar.additional_fills[0].color, color);
            assert_eq!(bar.additional_strokes[0].hidden, hidden);
        };
        check(&doc, "#00ff00", true);
        let original = doc
            .apply(&[Operation::ResetOverrides { id: "bar".into() }])
            .expect("reset");
        check(&original.document, "#0000ff", false);
        let local = original
            .document
            .revert(&original.inverse)
            .expect("undo reset");
        check(&local.document, "#00ff00", true);
    }

    #[test]
    fn a_remote_child_reference_resets_to_the_nearest_main_and_follows_structural_changes() {
        let doc = imported_toolbar();
        let changed = doc
            .apply(&[Operation::set(
                "near-caption".into(),
                Properties {
                    text: Some("Заказать".into()),
                    ..Properties::default()
                },
            )])
            .expect("update toolbar");
        let text = |doc: &Document| {
            let scene = Scene::for_document(doc, &doc.pages[0]).expect("resolve");
            let Kind::Text { text, .. } = &scene.get("local-caption").expect("label").layer.kind
            else {
                panic!("text expected")
            };
            text.clone()
        };
        assert_eq!(text(&changed.document), "Купить");
        let reset = changed
            .document
            .apply(&[Operation::ResetOverrides {
                id: "normal".into(),
            }])
            .expect("reset");
        assert_eq!(text(&reset.document), "Заказать");
        let removed = reset
            .document
            .apply(&[Operation::Delete {
                id: "caption".into(),
            }])
            .expect("remove original");
        assert!(removed.document.layer("local-caption").is_none());
        assert!(removed.document.layer("near-caption").is_none());
        assert_eq!(
            removed
                .document
                .revert(&removed.inverse)
                .expect("undo")
                .document,
            reset.document
        );
    }

    /// После обновления карточки Penpot сохраняет один ключ слота у трёх уже разных слоёв.
    #[test]
    fn importing_a_promoted_button_matches_the_main_slot_and_resets_the_other_replacement() {
        let input = archive(
            1,
            &["a", "b", "alternate", "primary", "card", "peer", "custom"],
            &json!({}),
        );
        let mut zip = ZipWriter::new_append(input).expect("append");
        let mut write = |path: &str, data: Value| {
            zip.start_file(
                format!("files/design/{path}.json"),
                SimpleFileOptions::default(),
            )
            .expect("zip");
            serde_json::to_writer(&mut zip, &data).expect("json");
        };
        for id in ["primary", "alternate", "card"] {
            write(
                &format!("components/{id}"),
                json!({"id":id,"mainInstanceId":id,"mainInstancePage":"p"}),
            );
        }
        for (id, parent, x, component, source, child) in [
            ("primary", "outer", 220, "primary", None, None),
            ("alternate", "outer", 350, "alternate", None, None),
            ("card", "outer", 520, "card", None, Some("updated")),
            ("peer", "outer", 720, "card", Some("card"), Some("linked")),
            ("custom", "outer", 920, "card", Some("card"), Some("local")),
            ("updated", "card", 536, "alternate", Some("alternate"), None),
            ("linked", "peer", 736, "alternate", Some("updated"), None),
            ("local", "custom", 936, "primary", Some("primary"), None),
        ] {
            let width = match component {
                "card" => 168,
                "primary" => 96,
                _ => 124,
            };
            let mut item = json!({"id":id,"parentId":parent,"type":"frame","name":component,"x":x,"y":50,
                "width":width,"height":40,"componentId":component,"mainInstance":source.is_none(),
                "shapeRef":source,"shapes":child.into_iter().collect::<Vec<_>>()});
            if parent != "outer" {
                item["touched"] = json!(["swap-slot-previous"]);
            }
            write(&format!("pages/p/{id}"), item);
        }
        let imported = read(zip.finish().expect("finish"), None).expect("import");
        assert_eq!(
            imported.report.issues.len(),
            0,
            "{:?}",
            imported.report.issues
        );
        let doc = imported.document;
        let check = |doc: &Document, name: &str, width: f32| {
            let scene = Scene::for_document(doc, &doc.pages[0]).expect("resolve");
            for (id, source, w) in [
                ("updated", "alternate", 124.),
                ("linked", "updated", 124.),
                ("local", name, width),
            ] {
                let item = &scene.get(id).expect("button").layer;
                assert_eq!(item.component.source(), Some(source));
                assert_eq!(item.bounds.x, 16.);
                assert_eq!(item.bounds.width, w);
            }
        };
        check(&doc, "primary", 96.);
        let reset = doc
            .apply(&[Operation::ResetOverrides {
                id: "custom".into(),
            }])
            .expect("reset");
        check(&reset.document, "updated", 124.);
        let undo = reset.document.revert(&reset.inverse).expect("undo");
        assert_eq!(undo.document, doc);
    }

    /// В Penpot локальный отступ вложенной замены сохраняется, а ограничение Max W остаётся у слота.
    #[test]
    fn a_swapped_copy_with_a_local_margin_still_inherits_a_new_max_width_from_the_slot() {
        use etch_core::layout::{Edges, ItemLayout, Sizing};
        let flex = json!({"layout":"flex","layoutFlexDir":"row","layoutAlignItems":"start","layoutJustifyContent":"start","width":180});
        let doc = imported_toolbar_with(&json!({
            "tools":flex,"bar":flex,"slot":{"layoutItemHSizing":"fill"},
            "selected":{"layoutItemHSizing":"fill","touched":["swap-slot-slot","layout-item-margin"]}
        }));
        let item = ItemLayout {
            width: Sizing::Fill,
            max_width: Some(96.),
            margin: Edges {
                left: 12.,
                ..Edges::default()
            },
            ..ItemLayout::default()
        };
        let updated = doc
            .apply(&[Operation::set(
                "slot".into(),
                Properties {
                    item: Some(item),
                    ..Properties::default()
                },
            )])
            .expect("slot width");
        let reopened: Document = serde_json::from_value(json!(updated.document)).expect("reopen");
        let view = Scene::for_document(&reopened, &reopened.pages[0]).expect("resolve");
        for (id, left) in [("slot", 12.), ("selected", 0.)] {
            let layer = &view.get(id).expect("button").layer;
            assert_eq!(layer.item.margin.left, left);
            assert_eq!(layer.item.max_width, Some(96.));
            assert_eq!(layer.bounds.width, 96.);
        }
        let published = reopened
            .apply(&[Operation::UpdateComponent { id: "bar".into() }])
            .expect("publish swapped slot");
        let view = Scene::for_document(&published.document, &published.document.pages[0])
            .expect("resolve");
        let slot = &view.get("slot").expect("main slot").layer;
        assert_eq!(slot.component.source(), Some("other"));
        assert_eq!(slot.item.margin.left, 0.);
        assert_eq!(slot.item.max_width, Some(96.));
        assert_eq!(
            view.get("selected")
                .expect("selected")
                .layer
                .component
                .source(),
            Some("slot")
        );
        let next = published
            .document
            .apply(&[Operation::set(
                "slot".into(),
                Properties {
                    item: Some(ItemLayout {
                        max_width: Some(84.),
                        ..slot.item
                    }),
                    ..Properties::default()
                },
            )])
            .expect("second width");
        let view = Scene::for_document(&next.document, &next.document.pages[0]).expect("resolve");
        assert_eq!(
            view.get("selected").expect("selected").layer.bounds.width,
            84.
        );
        assert_eq!(
            next.document
                .revert(&next.inverse)
                .expect("undo width")
                .document,
            published.document
        );
        assert_eq!(
            published
                .document
                .revert(&published.inverse)
                .expect("undo publish")
                .document,
            reopened
        );
        assert_eq!(
            reopened.revert(&updated.inverse).expect("undo").document,
            doc
        );
    }

    /// У обёртки с локальным верхним отступом остаются общими промежуток и направление потока.
    #[test]
    fn an_imported_wrapper_keeps_its_top_padding_while_following_a_new_gap_and_direction() {
        use etch_core::layout::{Direction, Layout};
        for touched in [false, true] {
            let flex = json!({"layout":"flex","layoutFlexDir":"column","layoutGap":{"rowGap":12,"columnGap":12},"layoutAlignItems":"start","layoutJustifyContent":"start","width":180,"height":80});
            let mut local = flex.clone();
            local["layoutPaddingType"] = json!("multiple");
            local["layoutPadding"] = json!({"p1":8,"p2":0,"p3":0,"p4":0});
            if touched {
                local["touched"] = json!(["layout-padding"]);
            }
            let doc = imported_toolbar_with(&json!({"tools":flex,"bar":local}));
            let mut layout = doc.layer("tools").expect("main").layout.clone();
            let Layout::Flex {
                direction,
                settings,
                ..
            } = &mut layout
            else {
                panic!("flex")
            };
            settings.gap.row = 24.;
            *direction = Direction::ColumnReverse;
            let updated = doc
                .apply(&[Operation::set(
                    "tools".into(),
                    Properties {
                        layout: Some(layout),
                        ..Properties::default()
                    },
                )])
                .expect("gap");
            let reopened: Document =
                serde_json::from_value(json!(updated.document)).expect("reopen");
            let scene = Scene::for_document(&reopened, &reopened.pages[0]).expect("resolve");
            let Layout::Flex {
                direction,
                settings,
                ..
            } = &scene.get("bar").expect("instance").layer.layout
            else {
                panic!("flex")
            };
            assert_eq!(settings.padding.top, 8.);
            assert_eq!(settings.gap.row, 24.);
            assert_eq!(*direction, Direction::ColumnReverse);
            let first = scene.get("selected").expect("upper").layer.bounds;
            let last = scene.get("normal").expect("lower").layer.bounds;
            assert_eq!((first.y, last.y), (8., 56.));
            assert_eq!(
                reopened.revert(&updated.inverse).expect("undo").document,
                doc
            );
        }
    }

    /// У явно отмеченных строк есть собственный размер, даже когда при импорте он совпадает с оригиналом.
    #[test]
    fn an_imported_grid_copy_keeps_only_the_touched_rows_while_the_column_resizes() {
        use etch_core::layout::{Layout, Track};
        let grid = |first, second| {
            json!({
              "layout":"grid","layoutGridDir":"row","layoutGap":{"rowGap":12,"columnGap":0},
              "layoutGridColumns":[{"type":"fixed","value":180}],
              "layoutGridRows":[{"type":"fixed","value":28},{"type":"fixed","value":12}],
              "layoutGridCells":{
               "a":{"row":1,"column":1,"rowSpan":1,"columnSpan":1,"position":"manual","shapes":[first]},
               "b":{"row":2,"column":1,"rowSpan":1,"columnSpan":1,"position":"manual","shapes":[second]}
              },"width":180,"height":80
            })
        };
        let fill = json!({"layoutItemHSizing":"fill"});
        for fixed_rows in [false, true] {
            let mut local = grid("selected", "normal");
            local["layoutPadding"] = json!({"p1":8});
            local["touched"] = if fixed_rows {
                json!(["layout-padding", "layout-grid-rows"])
            } else {
                json!(["layout-padding"])
            };
            let doc = imported_toolbar_with(
                &json!({"tools":grid("slot","near"),"bar":local,"slot":fill,"selected":fill,"near":fill,"normal":fill}),
            );
            let mut layout = doc.layer("tools").expect("main").layout.clone();
            let Layout::Grid { columns, rows, .. } = &mut layout else {
                panic!("grid")
            };
            columns[0] = Track::Pixels { value: 158. };
            rows[0] = Track::Pixels { value: 34. };
            rows[1] = Track::Pixels { value: 6. };
            let changed = doc
                .apply(&[Operation::set(
                    "tools".into(),
                    Properties {
                        layout: Some(layout),
                        ..Properties::default()
                    },
                )])
                .expect("resize");
            let scene =
                Scene::for_document(&changed.document, &changed.document.pages[0]).expect("scene");
            let first = scene.get("selected").expect("replaced").layer.bounds;
            let second = scene.get("normal").expect("lower").layer.bounds;
            assert_eq!((first.y, first.width), (8., 158.));
            assert_eq!(
                (second.y, second.width),
                (if fixed_rows { 48. } else { 54. }, 158.)
            );
            let undo = changed.document.revert(&changed.inverse).expect("undo");
            assert_eq!(undo.document, doc);
            assert_eq!(
                undo.document.revert(&undo.inverse).expect("redo").document,
                changed.document
            );
        }
    }

    /// У заменённой кнопки раскладка наследуется от места в панели, включая последующее редактирование.
    #[test]
    fn an_imported_replacement_follows_the_slot_layout_unless_the_copy_was_overridden() {
        use etch_core::layout::{ItemLayout, Sizing};
        for (mode, touched, initial, after) in [
            ("fill", false, 148., 32.),
            ("fix", false, 32., 32.),
            ("fill", true, 148., 148.),
        ] {
            let flex = json!({"layout":"flex","layoutFlexDir":"row","layoutAlignItems":"start","layoutJustifyContent":"start","width":180});
            let mut selected = json!({"layoutItemHSizing":mode});
            if touched {
                selected["touched"] = json!(["swap-slot-slot", "layout-item-h-sizing"]);
            }
            let doc = imported_toolbar_with(&json!({
                "tools":flex, "bar":flex, "slot":{"layoutItemHSizing":"fill"}, "selected":selected
            }));
            let width = |doc: &Document| {
                let scene = Scene::for_document(doc, &doc.pages[0]).expect("resolve");
                scene.get("selected").expect("button").layer.bounds.width
            };
            assert_eq!(width(&doc), initial);
            let change = doc
                .apply(&[Operation::set(
                    "slot".into(),
                    Properties {
                        item: Some(ItemLayout {
                            width: Sizing::Fixed,
                            ..ItemLayout::default()
                        }),
                        ..Properties::default()
                    },
                )])
                .expect("slot width");
            assert_eq!(width(&change.document), after);
            let undo = change.document.revert(&change.inverse).expect("undo");
            assert_eq!(width(&undo.document), initial);
        }
    }

    #[test]
    fn a_nested_swap_keeps_local_geometry_and_resets_to_its_original_slot() {
        let doc = imported_toolbar();
        let scene = Scene::for_document(&doc, &doc.pages[0]).expect("resolve");
        assert_eq!(scene.get("selected").expect("swapped").layer.bounds.x, 13.);
        let reset = doc
            .apply(&[Operation::ResetOverrides { id: "bar".into() }])
            .expect("reset");
        let scene =
            Scene::for_document(&reset.document, &reset.document.pages[0]).expect("resolve");
        let button = &scene.get("selected").expect("reset").layer;
        assert_eq!(button.bounds.x, 4.);
        assert_eq!(button.component.source(), Some("slot"));
        assert_eq!(
            reset
                .document
                .revert(&reset.inverse)
                .expect("undo")
                .document,
            doc
        );
    }
}
