//! A prototype can keep a layer and its descendants in the viewer while the screen scrolls.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct Scrolling {
    pub fixed: bool,
}

#[cfg(test)]
mod tests {
    use crate::{document::Document, edit::Operation, scene::Scene};
    use serde_json::{Value, json};

    fn operations(data: Value) -> Vec<Operation> {
        serde_json::from_value(data).expect("fixed scrolling")
    }

    fn fixed(doc: &Document, id: &str) -> bool {
        let scene = Scene::for_document(doc, &doc.pages[1]).expect("scene");
        let layer = serde_json::to_value(&scene.get(id).expect("layer").layer).expect("serialize");
        layer["fixed_scroll"] == true
    }

    #[test]
    fn pinning_is_reversible_and_never_resizes_or_moves_the_design() {
        let doc = Document::starter();
        let change = doc
            .apply(&operations(json!([
                {"op":"set","id":"a","fields":{"fixed_scroll":true}},
                {"op":"set","id":"b","fields":{"fixed_scroll":true,"constraints_v":"bottom"}}
            ])))
            .expect("pin");
        assert!(fixed(&change.document, "a") && fixed(&change.document, "b"));
        assert_eq!(
            doc.layer("a").expect("old").bounds,
            change.document.layer("a").expect("new").bounds
        );
        let saved = serde_json::to_vec(&change.document).expect("save");
        assert_eq!(
            serde_json::from_slice::<Document>(&saved).expect("open"),
            change.document
        );
        let undo = change.document.revert(&change.inverse).expect("undo");
        assert_eq!(undo.document, doc);
        assert!(
            serde_json::to_value(undo.document.layer("b"))
                .expect("old")
                .get("fixed_scroll")
                .is_none()
        );
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            change.document
        );
        let invalid = json!({"op":"set","id":"a","fields":{"fixed_scroll":"yes"}});
        assert!(serde_json::from_value::<Operation>(invalid).is_err());
    }

    #[test]
    fn component_instances_inherit_fixed_scrolling_independently_of_their_vertical_constraints() {
        let doc = Document::starter()
            .apply(&operations(json!([
                {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
                {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":780,"y":0},
                {"op":"set","id":"a","fields":{"fixed_scroll":true}}
            ])))
            .expect("instantiate")
            .document;
        let child = &doc.layer("copy").expect("copy").children()[0].id;
        assert!(fixed(&doc, child));
        let local = doc
            .apply(&operations(json!([
                {"op":"set","id":child,"fields":{"fixed_scroll":false}},
                {"op":"set","id":"a","fields":{"constraints_v":"bottom"}}
            ])))
            .expect("override");
        assert!(!fixed(&local.document, child));
        let scene = Scene::for_document(&local.document, &local.document.pages[1]).expect("scene");
        assert_eq!(
            scene.get(child).expect("child").layer.constraints_v,
            crate::constraints::Vertical::Bottom
        );
        assert_eq!(
            local
                .document
                .revert(&local.inverse)
                .expect("reset")
                .document,
            doc
        );
        let detached = doc
            .apply(&operations(json!([
                {"op":"detach_instance","id":"copy"},
                {"op":"set","id":"a","fields":{"fixed_scroll":false}}
            ])))
            .expect("detach");
        assert!(fixed(&detached.document, child));
    }
}
