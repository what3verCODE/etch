use super::{Report, Tree};
use etch_core::{
    component::{Attribute, Component, Definition},
    document::{Document, Kind, Layer, valid_id},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

pub(super) struct Main {
    page: String,
    definition: Definition,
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
    for property in raw["variantProperties"].as_array().into_iter().flatten() {
        let name = property["name"].as_str().ok_or("invalid variant name")?;
        let value = property["value"].as_str().ok_or("invalid variant value")?;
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
                    "layout-item" => overrides.extend([Attribute::Item]),
                    _ => {
                        if let Some(slot) = touched.strip_prefix("swap-slot-") {
                            swap_slot = Some(slot.to_owned());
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
            && std::mem::discriminant(&member.kind) == std::mem::discriminant(&layer.kind)
            && let Component::Instance { source, .. } = &mut Arc::make_mut(layer).component
        {
            source.clone_from(&member.id);
        }
        if let Component::Instance {
            source, swap_slot, ..
        } = &layer.component
        {
            if let Some(original) = sources.get(source)
                && std::mem::discriminant(&layer.kind) == std::mem::discriminant(&original.kind)
            {
                let slot = swap_slot
                    .as_ref()
                    .and_then(|id| sources.get(id))
                    .filter(|candidate| {
                        original.component.definition().is_some()
                            && candidate
                                .component
                                .source()
                                .is_some_and(|id| sources.contains_key(id))
                            && std::mem::discriminant(&candidate.kind)
                                == std::mem::discriminant(&layer.kind)
                    });
                if swap_slot.is_some() && slot.is_none() {
                    report.warn(
                        Some(page),
                        Some(&layer.id),
                        "Не найден исходный слой заменённого экземпляра",
                    );
                }
                let changes = differences(layer, original, slot.map(AsRef::as_ref));
                if let Component::Instance {
                    overrides,
                    swap_slot,
                    ..
                } = &mut Arc::make_mut(layer).component
                {
                    if slot.is_none() {
                        *swap_slot = None;
                    }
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
                || layer.export.hide_fill != source.export.hide_fill
                || layer.gradient != source.gradient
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
        (Attribute::Layout, layer.layout != source.layout),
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
        (Attribute::Item, layer.item != source.item),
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
        (Kind::Image { .. }, _) if layer != source => {
            changes.insert(Attribute::Image);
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
            for (key, value) in extra.as_object().expect("map") {
                layer[key] = value.clone();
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
