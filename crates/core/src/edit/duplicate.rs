use super::{Document, Operation, Page, pages};
use crate::{
    component::{Attribute, Components},
    document::{Layer, new_id},
    prototype::Flow,
    transfer::Links,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

struct Root {
    parent: String,
    index: usize,
    layer: Arc<Layer>,
}

/// Обходит выбранные ветви от верхней к нижней, чтобы вставки не сдвинули следующие индексы.
/// Внутри экземпляра структуру задаёт оригинал. Потомки выбранной ветви уже копируются с ней.
fn select(
    layers: &[Arc<Layer>],
    parent: &str,
    copies: &BTreeMap<String, String>,
    components: &Components,
    roots: &mut Vec<Root>,
) {
    for (index, layer) in layers.iter().enumerate().rev() {
        if components.origin(layer, Attribute::Locked).locked {
            continue;
        }
        if copies.contains_key(&layer.id) {
            roots.push(Root {
                parent: parent.to_owned(),
                index: index + 1,
                layer: Arc::clone(layer),
            });
        } else if layer.component.source().is_none() {
            select(layer.children(), &layer.id, copies, components, roots);
        }
    }
}

/// Сохраняет смещения направляющих относительно досок. Глобальные направляющие остаются общими.
fn duplicate_guides(page: &Page, screens: &HashMap<String, String>, edits: &mut Vec<Operation>) {
    let mut extra = Vec::new();
    for guide in &page.guides {
        if let Some(board) = guide.board.as_ref().and_then(|id| screens.get(id)) {
            let mut copy = guide.clone();
            copy.id = new_id();
            copy.board = Some(board.clone());
            extra.push(copy);
        }
    }
    if !extra.is_empty() {
        let mut guides = page.guides.clone();
        guides.extend(extra);
        edits.push(Operation::SetGuides {
            page: page.id.clone(),
            guides,
        });
    }
}

/// Создаёт отдельный поток со свободным номером для каждой скопированной точки входа.
fn duplicate_flows(page: &Page, screens: &HashMap<String, String>, edits: &mut Vec<Operation>) {
    let used: HashSet<_> = page.flows.iter().map(|flow| flow.name.as_str()).collect();
    let mut number = 0;
    let mut extra = Vec::new();
    for flow in &page.flows {
        if let Some(start) = screens.get(&flow.start) {
            let name = loop {
                number += 1;
                let candidate = format!("Flow {number}");
                if !used.contains(candidate.as_str()) {
                    break candidate;
                }
            };
            extra.push(Flow {
                id: new_id(),
                name,
                start: start.clone(),
            });
        }
    }
    if !extra.is_empty() {
        let mut flows = page.flows.clone();
        flows.extend(extra);
        edits.push(Operation::SetFlows {
            page: page.id.clone(),
            flows,
        });
    }
}

/// Превращает одно дублирование в обычные вставки с окончательными ID для журнала и повтора.
pub(super) fn expand(
    document: &Document,
    page: &str,
    copies: &BTreeMap<String, String>,
    dx: f32,
    dy: f32,
) -> Result<Vec<Operation>, String> {
    if !(1..=4096).contains(&copies.len()) {
        return Err("expected 1 to 4096 layer copies".into());
    }
    let page = &document.pages[document.editable_page(page)?];
    let components = Components::collect(document)?;
    let tokens = document.tokens.resolve()?;
    let mut roots = Vec::with_capacity(copies.len());
    select(&page.layers, &page.id, copies, &components, &mut roots);
    if roots.len() != copies.len() {
        return Err("expected independent editable layers on the selected page".into());
    }
    let mut screens = HashMap::new();
    for root in &mut roots {
        pages::prepare(
            std::slice::from_mut(&mut root.layer),
            &components,
            &mut screens,
        )?;
    }
    // ID выбранных корней задаёт вызывающая сторона, в том числе для фигур без дочерних слоёв.
    screens.extend(copies.iter().map(|(from, to)| (from.clone(), to.clone())));
    let mut links = Links {
        document,
        components: &components,
        tokens: &tokens,
        page: &page.id,
        same: true,
        screens,
        images: HashMap::new(),
        detached: false,
    };
    let mut edits = Vec::with_capacity(roots.len());
    for mut root in roots {
        links.rewrite(&mut root.layer);
        let bounds = &mut Arc::make_mut(&mut root.layer).bounds;
        bounds.x += dx;
        bounds.y += dy;
        edits.push(Operation::Insert {
            parent: root.parent,
            index: Some(root.index),
            layer: root.layer,
        });
    }
    if links.detached {
        return Err("cannot preserve layer references".into());
    }
    duplicate_guides(page, &links.screens, &mut edits);
    duplicate_flows(page, &links.screens, &mut edits);
    Ok(edits)
}

#[cfg(test)]
mod tests {
    use crate::{document::Document, edit::Operation, scene::Scene, tokens::Theme};
    use serde_json::{Value, json};
    use std::sync::Arc;

    /// Читает команды в формате публичного API.
    fn edits(value: Value) -> Vec<Operation> {
        serde_json::from_value(value).expect("operations")
    }

    /// Проверяет имена потоков, координаты и точное воспроизведение без повторной генерации ID.
    #[test]
    fn copied_targets_take_their_guides_and_new_flow_names_through_history() {
        let doc = Document::starter()
            .apply(&edits(json!([
                {"op":"set_guides","page":"posters","guides":[
                    {"id":"source","board":"listing","axis":"x","position":47,"color":"#1100ff"},
                    {"id":"other","board":"event","axis":"y","position":20},
                    {"id":"global","axis":"x","position":-3}]},
                {"op":"set_flows","page":"posters","flows":[
                    {"id":"entry","name":"Entry","start":"listing"},
                    {"id":"used","name":"Flow 1","start":"event"}]}
            ])))
            .expect("setup")
            .document;
        let copy=doc.apply(&edits(json!([{"op":"duplicate_layers","page":"posters","copies":{"listing":"tickets"},"dx":102,"dy":-24}]))).expect("copy");
        let page = &copy.document.pages[0];
        let [first, next, last] = page.layers.as_slice() else {
            panic!("three boards")
        };
        assert_eq!(first.id, "listing");
        assert_eq!(last.id, "event");
        assert_eq!(next.id, "tickets");
        assert_eq!(next.bounds.x, first.bounds.x + 102.);
        assert_eq!(next.bounds.y, first.bounds.y - 24.);
        assert!(
            next.children()
                .iter()
                .any(|layer| layer.click.target() == Some("event"))
        );
        assert_eq!(page.guides.len(), 4);
        let guide = &page.guides[3];
        assert_eq!(guide.board.as_deref(), Some("tickets"));
        assert_eq!(guide.color.as_deref(), Some("#1100ff"));
        let scene = Scene::for_document(&copy.document, page).expect("scene");
        assert_eq!(guide.coordinate(&scene), Some(next.bounds.x + 47.));
        assert_eq!(page.flows.len(), 3);
        assert_eq!(page.flows[2].name, "Flow 2");
        assert_eq!(page.flows[2].start, "tickets");
        assert_eq!(doc.replay(&copy.inverse).expect("replay"), copy.document);
        let undone = copy.document.revert(&copy.inverse).expect("undo");
        assert_eq!(undone.document.pages, doc.pages);
        let redo = undone.document.revert(&undone.inverse).expect("redo");
        assert_eq!(redo.document, copy.document);
        let changed = copy
            .document
            .apply(&edits(
                json!([{"op":"set","id":"tickets","fields":{"name":"Edited copy"}}]),
            ))
            .expect("remote edit");
        assert!(changed.document.revert(&copy.inverse).is_err());
    }

    /// Текущая тема не должна подменять резервный цвет ни у слоя, ни у копии страницы.
    #[test]
    fn deactivation_keeps_the_last_color_and_the_raw_fallback_on_every_copy() {
        let mut doc = Document::starter();
        let button = doc.layer("buy").expect("button");
        let fallback = button.fill.clone();
        let name = button.name.clone();
        let tokens = Arc::make_mut(&mut doc.tokens);
        tokens.themes.push(Theme {
            group: String::new(),
            name: "Off".into(),
            sets: Vec::new(),
        });
        tokens.active = "Коралл".into();
        let result = doc
            .apply(&edits(json!([
                {"op":"duplicate_layers","page":"posters","copies":{"buy":"buy-again"}},
                {"op":"duplicate_page","id":"posters","new_id":"preview"}
            ])))
            .expect("duplicates")
            .document;
        let scene = Scene::for_document(&result, &result.pages[0]).expect("active");
        assert_eq!(scene.get("buy-again").expect("copy").layer.fill, "#FFB689");
        let off = result
            .apply(&edits(json!([{"op":"set_theme","name":"Off"}])))
            .expect("off")
            .document;
        for page in &off.pages[..2] {
            let scene = Scene::for_document(&off, page).expect("inactive");
            let buttons: Vec<_> = scene
                .items
                .iter()
                .filter(|item| item.layer.name == name)
                .collect();
            assert_eq!(buttons.len(), 2);
            for item in buttons {
                assert_eq!(off.layer(&item.layer.id).expect("raw").fill, fallback);
                assert_eq!(item.layer.fill, "#FFB689");
                assert!(!item.layer.bindings.is_empty());
            }
        }
    }

    /// Не создаёт частичных дубликатов по недействительным или пересекающимся корням.
    #[test]
    fn malformed_selections_and_locked_or_managed_children_are_rejected_atomically() {
        let doc = Document::starter()
            .apply(&edits(json!([
                {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
                {"op":"duplicate_layers","page":"sample","copies":{"board":"copy"}},
                {"op":"set","id":"a","fields":{"locked":true}}
            ])))
            .expect("main and copy")
            .document;
        let copy = doc.layer("copy").expect("copy");
        assert_eq!(copy.component.source(), Some("board"));
        let child = &copy.children()[1];
        assert_eq!(child.component.source(), Some("b"));
        for copies in [
            json!({}),
            json!({"event":"wrong-page"}),
            json!({"board":"x","b":"y"}),
            json!({"a":"locked"}),
            json!({"b":"a"}),
            json!({"b":"wrong/id"}),
            json!({"copy":"x","board":"x"}),
            json!({(child.id.clone()):"inside"}),
            json!({"b":"allowed","missing":"ignored"}),
        ] {
            assert!(
                doc.apply(&edits(
                    json!([{"op":"duplicate_layers","page":"sample","copies":copies}])
                ))
                .is_err(),
                "{copies}"
            );
        }
        let locked = doc
            .apply(&edits(
                json!([{"op":"set","id":"board","fields":{"locked":true}}]),
            ))
            .expect("lock")
            .document;
        for id in ["board", "copy", "b"] {
            assert!(
                locked
                    .apply(&edits(
                        json!([{"op":"duplicate_layers","page":"sample","copies":{(id):"new"}}])
                    ))
                    .is_err()
            );
        }
    }
}
