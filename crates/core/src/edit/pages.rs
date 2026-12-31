use super::{Document, Operation, Step};
use crate::{
    component::Components,
    document::{Kind, Layer, new_id},
    transfer::Links,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

fn prepare(
    layers: &mut [Arc<Layer>],
    components: &Components,
    screens: &mut HashMap<String, String>,
) -> Result<(), String> {
    for layer in layers {
        // A component instance can inherit a newer prototype than its saved local values.
        *layer = components.inherit(layer)?;
        if matches!(layer.kind, Kind::Board { .. }) {
            screens.insert(layer.id.clone(), new_id());
        }
        if let Kind::Board { children } | Kind::Group { children } = &mut Arc::make_mut(layer).kind
        {
            prepare(children, components, screens)?;
        }
    }
    Ok(())
}

impl Document {
    fn editable_page(&self, id: &str) -> Result<usize, String> {
        let index = self.page_index(id)?;
        if self.pages[index].library.is_some() {
            return Err("linked library pages are read-only until unlinked".into());
        }
        Ok(index)
    }

    pub(super) fn reorder_page(&mut self, id: &str, index: usize) -> Result<Step, String> {
        let old = self.editable_page(id)?;
        if index >= self.pages.len() {
            return Err("page index out of bounds".into());
        }
        let page = self.pages.remove(old);
        let siblings = self.page_order();
        self.pages.insert(index, page);
        let command = |index| Operation::ReorderPage {
            id: id.into(),
            index,
        };
        Ok(Step {
            restore: command(old),
            expected: command(index),
            siblings,
        })
    }

    fn copy_name(&self, source: &str) -> String {
        let names = self
            .pages
            .iter()
            .map(|page| page.name.as_str())
            .collect::<HashSet<_>>();
        let mut count = 1;
        loop {
            let suffix = if count == 1 {
                " — копия".to_owned()
            } else {
                format!(" — копия {count}")
            };
            let end = source.floor_char_boundary(512 - suffix.len());
            let name = format!("{}{}", source[..end].trim_end(), suffix);
            if !names.contains(name.as_str()) {
                return name;
            }
            count += 1;
        }
    }

    pub(super) fn duplicate_page(
        &mut self,
        id: &str,
        target: &str,
        name: Option<&str>,
        index: Option<usize>,
    ) -> Result<Step, String> {
        let source = self.editable_page(id)?;
        let index = index.unwrap_or(source + 1);
        if index > self.pages.len() {
            return Err("page index out of bounds".into());
        }
        let mut page = self.pages[source].clone();
        target.clone_into(&mut page.id);
        page.name = name.map_or_else(|| self.copy_name(&page.name), str::to_owned);
        let components = Components::collect(self)?;
        let tokens = self.tokens.resolve()?;
        let mut screens = HashMap::new();
        prepare(&mut page.layers, &components, &mut screens)?;
        for flow in &mut page.flows {
            flow.id = new_id();
            flow.start = screens
                .get(&flow.start)
                .ok_or("missing flow start")?
                .clone();
        }
        for guide in &mut page.guides {
            guide.id = new_id();
            if let Some(board) = &mut guide.board {
                board.clone_from(screens.get(board).ok_or("missing guide board")?);
            }
        }
        let mut links = Links {
            document: self,
            components: &components,
            tokens: &tokens,
            page: target,
            same: true,
            screens,
            images: HashMap::new(),
            detached: false,
        };
        for layer in &mut page.layers {
            links.rewrite(layer);
        }
        if links.detached {
            return Err("cannot preserve page references".into());
        }
        // Store the expanded page in history so replay and redo reuse the exact same IDs.
        self.add_page(&page, Some(index), false)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        document::{Document, Page},
        edit::{Operation, Properties},
    };
    use serde_json::{Value, json};

    fn operations(value: Value) -> Vec<Operation> {
        serde_json::from_value(value).expect("page operation")
    }

    fn pages(doc: &Document) -> Vec<&str> {
        doc.pages.iter().map(|page| page.id.as_str()).collect()
    }

    #[test]
    fn reorder_replays_and_reverts_across_an_unrelated_change_but_detects_a_new_order() {
        let doc = Document::new(
            "example",
            "Pages",
            ["a", "b", "c", "d"].map(|id| Page::new(id, id)).into(),
        );
        let edits = operations(json!([{"op":"reorder_page","id":"b","index":3}]));
        let first = doc.apply(&edits).expect("move down");
        assert_eq!(pages(&first.document), ["a", "c", "d", "b"]);
        assert_eq!(doc.replay(&first.inverse).expect("replay"), first.document);
        let rename = operations(json!([{"op":"rename_page","id":"b","name":"Edited"}]));
        let changed = first.document.apply(&rename).expect("rename");
        let undo = changed
            .document
            .revert(&first.inverse)
            .expect("undo reorder");
        assert_eq!(
            undo.document,
            doc.apply(&rename).expect("rename alone").document
        );
        assert_eq!(
            undo.document
                .revert(&undo.inverse)
                .expect("redo reorder")
                .document,
            changed.document
        );
        let later = first
            .document
            .apply(&operations(
                json!([{"op":"reorder_page","id":"c","index":0}]),
            ))
            .expect("move up");
        assert_eq!(pages(&later.document), ["c", "a", "d", "b"]);
        assert!(later.document.revert(&first.inverse).is_err());
        for (id, index) in [("missing", 0), ("b", 4)] {
            let invalid = operations(
                json!([{"op":"rename_page","id":"b","name":"Lost"},{"op":"reorder_page","id":id,"index":index}]),
            );
            assert!(doc.apply(&invalid).is_err());
            assert_eq!(doc.pages[1].name, "b");
        }
    }

    #[test]
    fn duplicate_redirects_prototype_events_flows_and_guides_but_keeps_external_links() {
        let doc = Document::starter().apply(&operations(json!([
            {"op":"set","id":"cover","fields":{"click":{"action":"navigate","target":"event","page":"posters",
                "preserve_scroll":true,"animation":{"duration_ms":370,"effect":{"type":"dissolve"}}},
                "interactions":[
                    {"event":"mouse_enter","action":{"action":"open_overlay","target":"event","toggle":true}},
                    {"event":"mouse_leave","action":{"action":"close_overlay","target":"event"}},
                    {"event":"after_delay","delay_ms":250,"action":{"action":"navigate","page":"sample","target":"board"}}
                ]}},
            {"op":"insert","parent":"event","layer":{"id":"nested","name":"Nested","kind":{"type":"board"},
                "fill":"#ABCDEF","bounds":{"x":1,"y":1,"width":80,"height":120}}},
            {"op":"set_flows","page":"posters","flows":[
                {"id":"start","name":"Start","start":"listing"},
                {"id":"inside","name":"Nested","start":"nested"}
            ]},
            {"op":"set_guides","page":"posters","guides":[
                {"id":"local","board":"event","axis":"x","position":12.5,"color":"#556677"},
                {"id":"global","axis":"y","position":-17}
            ]}
        ]))).expect("prototype").document;
        let copy = doc
            .apply(&operations(
                json!([{"op":"duplicate_page","id":"posters","new_id":"preview","name":"Draft"}]),
            ))
            .expect("copy")
            .document;
        assert_eq!(pages(&copy), ["posters", "preview", "sample"]);
        let source = &doc.pages[0];
        let page = &copy.pages[1];
        assert_eq!(page.name, "Draft");
        assert_eq!(page.background, source.background);
        assert_eq!(page.flows[0].start, page.layers[0].id);
        assert_ne!(page.flows[0].id, "start");
        let event = &page.layers[1];
        assert_eq!(
            page.flows[1].start,
            event.children().last().expect("inner board").id
        );
        assert_eq!(page.guides[0].board.as_deref(), Some(event.id.as_str()));
        assert_eq!(page.guides[0].color, source.guides[0].color);
        assert_eq!(page.guides[0].position, 12.5);
        assert_ne!(page.guides[0].id, "local");
        assert!(page.guides[1].board.is_none());
        assert_eq!(page.guides[1].position, -17.);
        let index = source.layers[0]
            .children()
            .iter()
            .position(|layer| layer.id == "cover")
            .expect("cover");
        let cover = &page.layers[0].children()[index];
        assert_eq!(cover.bindings, source.layers[0].children()[index].bindings);
        assert!(
            matches!(&cover.click,crate::prototype::Click::Navigate {target,page:None,preserve_scroll:true,animation:Some(animation)} if target==&event.id && animation.duration_ms==370)
        );
        assert!(
            matches!(cover.interactions[0].action(),crate::prototype::Click::OpenOverlay{target,toggle:true,..} if target==&event.id)
        );
        assert_eq!(
            cover.interactions[1].action().target(),
            Some(event.id.as_str())
        );
        assert_eq!(
            cover.interactions[2],
            doc.layer("cover").expect("original").interactions[2]
        );
        assert_eq!(copy.pages[0], doc.pages[0]);
    }

    #[test]
    fn duplicate_leaves_one_main_and_keeps_instances_linked_to_their_sources() {
        use crate::scene::Scene;
        let doc = Document::starter().apply(&operations(json!([
            {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
            {"op":"instantiate","component":"card","parent":"sample","id":"second","x":600,"y":100},
            {"op":"set","id":"a","fields":{"click":{"action":"navigate","target":"board"}}},
            {"op":"duplicate_page","id":"sample","new_id":"copy"}
        ]))).expect("copy component").document;
        let page = &doc.pages[2];
        let [main, instance] = page.layers.as_slice() else {
            panic!("both roots")
        };
        for root in [main, instance] {
            assert_eq!(root.component.source(), Some("board"));
            assert_eq!(root.children()[0].component.source(), Some("a"));
        }
        let updated = doc
            .apply(&operations(
                json!([{"op":"set","id":"a","fields":{"fill":"#112233"}}]),
            ))
            .expect("main paint")
            .document;
        let live = Scene::for_document(&updated, &updated.pages[2]).expect("links");
        for root in [main, instance] {
            let child = &live
                .get(&root.children()[0].id)
                .expect("projected child")
                .layer;
            assert_eq!(child.fill, "#112233");
            assert_eq!(child.click.target(), Some(main.id.as_str()));
        }
    }

    #[test]
    fn duplicate_names_fit_even_when_the_source_uses_the_entire_unicode_budget() {
        let mut doc = Document::starter();
        doc.pages[1].name = "А".repeat(256);
        let copy = doc
            .apply(&operations(json!([
                {"op":"duplicate_page","id":"sample","new_id":"first"},
                {"op":"duplicate_page","id":"sample","new_id":"second"}
            ])))
            .expect("repeat")
            .document;
        assert!(copy.pages[2].name.ends_with("копия 2"));
        assert!(copy.pages[3].name.ends_with("копия"));
        assert!(copy.pages.iter().all(|page| page.name.len() <= 512));
        for requested in [
            json!({"op":"duplicate_page","id":"sample","new_id":"board"}),
            json!({"op":"duplicate_page","id":"sample","new_id":"fresh","index":3}),
            json!({"op":"duplicate_page","id":"missing","new_id":"fresh"}),
        ] {
            assert!(doc.apply(&operations(json!([requested]))).is_err());
        }
    }

    #[test]
    fn linked_pages_remain_read_only_across_page_operations() {
        use crate::library::{Mode, sync};
        let source = Document::starter()
            .apply(&operations(json!([
                {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}}
            ])))
            .expect("main")
            .document;
        let target = Document::new("other", "Other", vec![Page::new("local", "Local")]);
        let linked = sync(&target, &source, 1, Mode::Link)
            .expect("library")
            .document;
        let id = &linked.pages[1].id;
        for change in [
            json!({"op":"reorder_page","id":id,"index":0}),
            json!({"op":"duplicate_page","id":id,"new_id":"copy"}),
            json!({"op":"delete_page","id":id}),
            json!({"op":"rename_page","id":id,"name":"Renamed"}),
        ] {
            assert!(linked.apply(&operations(json!([change]))).is_err());
        }
    }

    #[test]
    fn duplicate_replays_the_same_identities_and_refuses_to_delete_an_edited_copy() {
        let doc = Document::starter();
        let edits =
            operations(json!([{"op":"duplicate_page","id":"sample","new_id":"copy","index":0}]));
        let copy = doc.apply(&edits).expect("duplicate");
        assert_eq!(pages(&copy.document), ["copy", "posters", "sample"]);
        let page = &copy.document.pages[0];
        let source = &doc.pages[1];
        assert_ne!(page.name, source.name);
        let board = &page.layers[0];
        assert_ne!(board.id, "board");
        assert_eq!(board.children().len(), 2);
        assert_ne!(board.children()[0].id, "a");
        assert_eq!(
            board.children()[0].bounds,
            source.layers[0].children()[0].bounds
        );
        assert_eq!(doc.replay(&copy.inverse).expect("replay"), copy.document);
        let undo = copy.document.revert(&copy.inverse).expect("undo");
        assert_eq!(undo.document.pages, doc.pages);
        assert!(undo.document.apply(&edits).is_err());
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            copy.document
        );
        let changed = copy
            .document
            .apply(&[Operation::set(
                board.id.clone(),
                Properties {
                    radius: Some(10.),
                    ..Properties::default()
                },
            )])
            .expect("modify duplicated board");
        assert!(changed.document.revert(&copy.inverse).is_err());
    }
}
