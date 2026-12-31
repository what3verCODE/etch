//! Screen membership is independent of normal canvas visibility.
use crate::{
    document::{Kind, Layer, Page},
    scene::Item,
};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use std::sync::Arc;

/// A missing property leaves the layer unchanged. Explicit null restores automatic membership.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct ViewerVisibility(pub Option<bool>);

impl ViewerVisibility {
    pub(crate) fn read<'de, D: Deserializer<'de>>(data: D) -> Result<Option<Self>, D::Error> {
        Self::deserialize(data).map(Some)
    }
}

/// All board targets in document order, including nested and overlay-only boards.
pub fn boards(layers: &[Arc<Layer>]) -> impl Iterator<Item = &Layer> {
    let mut stack = vec![layers.iter()];
    std::iter::from_fn(move || {
        loop {
            let Some(layer) = stack.last_mut()?.next() else {
                stack.pop();
                continue;
            };
            let children = layer.children();
            if !children.is_empty() {
                stack.push(children.iter());
            }
            if matches!(layer.kind, Kind::Board { .. }) {
                return Some(layer.as_ref());
            }
        }
    })
}

impl Item {
    /// Overlays can use a board that is excluded from page navigation.
    #[must_use]
    pub fn viewer_surface(&self) -> bool {
        self.visible_bounds.is_some() && matches!(self.layer.kind, Kind::Board { .. })
    }

    /// Older documents list root boards and any explicit nested flow starts.
    #[must_use]
    pub fn viewer_included(&self, page: &Page) -> bool {
        matches!(self.layer.kind, Kind::Board { .. })
            && self.layer.hide_in_viewer.map_or_else(
                || {
                    self.parent.is_none()
                        || page.flows.iter().any(|flow| flow.start == self.layer.id)
                },
                |hidden| !hidden,
            )
    }

    /// Only listed boards that can actually be drawn participate in navigation.
    #[must_use]
    pub fn viewer_screen(&self, page: &Page) -> bool {
        self.visible_bounds.is_some() && self.viewer_included(page)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        document::Document,
        edit::{Applied, Operation, Step},
        scene::Scene,
    };
    use serde_json::{Value, json};

    fn operations(source: Value) -> Vec<Operation> {
        serde_json::from_value(source).expect("operations")
    }

    fn edit(doc: &Document, source: Value) -> Applied {
        doc.apply(&operations(source)).expect("edit")
    }

    fn listed(doc: &Document) -> Vec<String> {
        let page = &doc.pages[0];
        let scene = Scene::for_document(doc, page).expect("project");
        scene
            .items
            .iter()
            .filter(|item| item.viewer_screen(page))
            .map(|item| item.layer.id.clone())
            .collect()
    }

    #[test]
    fn old_documents_keep_their_screen_order_and_serialized_undo_restores_an_unset_flag() {
        let doc = Document::starter();
        let original = serde_json::to_value(doc.layer("listing")).expect("old");
        assert!(original.get("hide_in_viewer").is_none());
        assert_eq!(listed(&doc), ["listing", "event"]);
        let change = edit(
            &doc,
            json!([
                {"op":"set","id":"listing","fields":{"hide_in_viewer":true}},
                {"op":"set","id":"cover","fields":{"hide_in_viewer":false}}
            ]),
        );
        assert_eq!(listed(&change.document), ["cover", "event"]);
        assert_eq!(
            change
                .document
                .layer("listing")
                .expect("still on canvas")
                .hidden,
            doc.layer("listing").expect("before").hidden
        );
        let wire = serde_json::to_vec(&change.inverse).expect("history");
        let saved = serde_json::from_slice::<Vec<Step>>(&wire).expect("read history");
        let undo = change.document.revert(&saved).expect("undo");
        assert_eq!(undo.document, doc);
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            change.document
        );
        let reset = edit(
            &change.document,
            json!([
                {"op":"set","id":"listing","fields":{"hide_in_viewer":null}},
                {"op":"set","id":"cover","fields":{"hide_in_viewer":null}}
            ]),
        );
        assert_eq!(reset.document, doc);
        assert_eq!(
            reset
                .document
                .revert(&reset.inverse)
                .expect("undo reset")
                .document,
            change.document
        );
    }

    #[test]
    fn nested_boards_can_be_destinations_while_visibility_controls_only_the_screen_list() {
        let doc = Document::starter();
        let change = edit(
            &doc,
            json!([
                {"op":"set_flows","page":"posters","flows":[{"id":"intro","name":"Начало","start":"cover"}]},
                {"op":"set","id":"a","fields":{"click":{"action":"navigate","target":"cover","page":"posters"}}},
                {"op":"set","id":"b","fields":{"click":{"action":"open_overlay","target":"cover","page":"posters"}}}
            ]),
        );
        assert_eq!(listed(&change.document), ["listing", "cover", "event"]);
        let excluded = edit(
            &change.document,
            json!([{"op":"set","id":"cover","fields":{"hide_in_viewer":true}}]),
        )
        .document;
        assert_eq!(listed(&excluded), ["listing", "event"]);
        for id in ["a", "b"] {
            assert_eq!(
                excluded.layer(id).expect("existing link").click.target(),
                Some("cover")
            );
        }
        let scene = Scene::for_document(&excluded, &excluded.pages[0]).expect("scene");
        assert!(scene.get("cover").expect("overlay").viewer_surface());
        let hidden = edit(
            &change.document,
            json!([{"op":"set","id":"listing","fields":{"hidden":true}}]),
        )
        .document;
        assert_eq!(listed(&hidden), ["event"]);
        let scene = Scene::for_document(&hidden, &hidden.pages[0]).expect("scene");
        assert!(
            !scene
                .get("cover")
                .expect("suppressed by parent")
                .viewer_surface()
        );
    }

    #[test]
    fn only_boards_accept_the_viewer_flag_and_target_page_is_checked_for_nested_links() {
        let doc = Document::starter();
        for fields in [
            json!({"hide_in_viewer":false}),
            json!({"hide_in_viewer":true}),
            json!({"click":{"action":"navigate","target":"cover"}}),
            json!({"click":{"action":"open_overlay","target":"b"}}),
        ] {
            assert!(
                doc.apply(&operations(json!([{"op":"set","id":"a","fields":fields}])))
                    .is_err()
            );
        }
        assert!(
            serde_json::from_value::<Operation>(
                json!({"op":"set","id":"board","fields":{"hide_in_viewer":1}})
            )
            .is_err()
        );
    }
}
