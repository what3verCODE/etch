use super::{Access, Document, Locations, Operation, Step, order};
use crate::document::ArchivedComponent;

impl Document {
    pub(super) fn archive_component(
        &mut self,
        id: &str,
        locations: &mut Locations,
    ) -> Result<Step, String> {
        let location = locations.find(self, id, Access::Edit)?;
        let page = self.pages[location.page].id.clone();
        let (parent, index) = self.parent_index(id, locations, Access::Edit)?;
        if locations.in_main(self, &parent) {
            return Err("cannot archive a nested main".into());
        }
        let children = self.children_mut(&parent, locations)?;
        let layer = children.remove(index);
        if layer
            .component
            .definition()
            .is_none_or(|info| info.library.is_some())
        {
            return Err("expected local main component".into());
        }
        let siblings = order(children);
        self.deleted_components.insert(
            id.to_owned(),
            ArchivedComponent {
                layer,
                parent,
                page,
                index,
            },
        );
        Ok(Step {
            restore: Operation::RestoreComponent { id: id.to_owned() },
            expected: Operation::ArchiveComponent { id: id.to_owned() },
            siblings,
        })
    }

    pub(super) fn restore_component(
        &mut self,
        id: &str,
        locations: &mut Locations,
    ) -> Result<Step, String> {
        let entry = self
            .deleted_components
            .remove(id)
            .ok_or("missing archived component")?;
        let parent = if self.pages.iter().any(|page| page.id == entry.parent)
            || self.layer(&entry.parent).is_some()
        {
            entry.parent
        } else {
            self.pages
                .iter()
                .find(|page| page.id == entry.page)
                .or_else(|| self.pages.iter().find(|page| page.library.is_none()))
                .ok_or("missing original page")?
                .id
                .clone()
        };
        let children = self.children_mut(&parent, locations)?;
        let siblings = order(children);
        children.insert(entry.index.min(children.len()), entry.layer);
        Ok(Step {
            restore: Operation::ArchiveComponent { id: id.to_owned() },
            expected: Operation::RestoreComponent { id: id.to_owned() },
            siblings,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{document::Document, edit::Operation, scene::Scene};
    use serde_json::json;

    #[test]
    fn original_returns_to_its_container_or_the_same_page_if_the_container_is_gone() {
        let changes: Vec<Operation> = serde_json::from_value(json!([
            {"op":"insert","parent":"board","layer":{"id":"mark","name":"Mark","kind":{"type":"board","children":[]},"bounds":{"x":5,"y":7,"width":20,"height":18},"fill":"#555555","component":{"type":"main","id":"icon"}}},
            {"op":"archive_component","id":"mark"}
        ])).expect("operations");
        let doc = Document::starter()
            .apply(&changes)
            .expect("archive")
            .document;
        let restore = Operation::RestoreComponent { id: "mark".into() };
        let attached = doc
            .apply(std::slice::from_ref(&restore))
            .expect("restore")
            .document;
        assert!(
            attached
                .layer("board")
                .expect("container")
                .children()
                .iter()
                .any(|c| c.id == "mark")
        );
        let missing = doc
            .apply(&[Operation::Delete { id: "board".into() }, restore])
            .expect("restore without container")
            .document;
        assert!(
            missing
                .pages
                .iter()
                .any(|p| p.id == "sample" && p.layers.iter().any(|root| root.id == "mark"))
        );
    }

    #[test]
    fn archived_original_keeps_a_local_override_and_restores_the_live_link() {
        let changes: Vec<Operation> = serde_json::from_value(json!([
            {"op":"set","id":"board","fields":{"component":{"type":"main","id":"main"}}},
            {"op":"instantiate","component":"main","parent":"sample","id":"clone","x":400,"y":0},
            {"op":"set","id":"clone","fields":{"opacity":0.5}}
        ]))
        .expect("setup");
        let doc = Document::starter()
            .apply(&changes)
            .expect("instance")
            .document;
        let archive = doc
            .apply(&[Operation::ArchiveComponent { id: "board".into() }])
            .expect("archive");
        assert!(archive.document.layer("board").is_none());
        assert_eq!(
            archive
                .document
                .revert(&archive.inverse)
                .expect("undo")
                .document,
            doc
        );
        let saved = serde_json::to_vec(&archive.document).expect("save");
        let reopened: Document = serde_json::from_slice(&saved).expect("open");
        let restored = reopened
            .apply(&[
                Operation::RestoreComponent { id: "board".into() },
                Operation::set(
                    "board".into(),
                    super::super::Properties {
                        fill: Some("#123456".into()),
                        ..Default::default()
                    },
                ),
            ])
            .expect("restore and edit")
            .document;
        let page = restored
            .pages
            .iter()
            .find(|p| p.id == "sample")
            .expect("page");
        let scene = Scene::for_document(&restored, page).expect("projection");
        let layer = &scene.get("clone").expect("instance").layer;
        assert_eq!(layer.fill, "#123456");
        assert_eq!(layer.opacity.to_bits(), 0.5_f32.to_bits());
    }
}
