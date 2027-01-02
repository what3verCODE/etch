use super::{Document, Layer, Location, Operation, Properties};
use crate::{
    component::{Attribute, Component, Components},
    document::Bounds,
};
use std::{collections::HashMap, sync::Arc};

/// One traversal for a batch of normalized edits. Each structural edit can
/// shift a path, so only use it while it still resolves to the requested ID.
#[derive(Default)]
pub(super) struct Locations {
    paths: HashMap<String, Option<Location>>,
    pub(super) components: Option<Components>,
    normalized: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Access<'a> {
    Edit,
    Set(&'a Properties),
    UndoInsert,
}

impl Access<'_> {
    fn allows_locked(&self) -> bool {
        match self {
            Self::Edit => false,
            Self::UndoInsert => true,
            Self::Set(fields) => {
                fields.locked == Some(false)
                    || fields
                        .overrides
                        .keys()
                        .all(|key| matches!(key, Attribute::Hidden | Attribute::Locked))
                        && **fields
                            == Properties {
                                hidden: fields.hidden,
                                locked: fields.locked,
                                overrides: fields.overrides.clone(),
                                ..Properties::default()
                            }
            }
        }
    }
}

impl Locations {
    pub(super) fn for_batch<'a>(
        doc: &Document,
        operations: impl ExactSizeIterator<Item = &'a Operation> + Clone,
    ) -> Self {
        let mut result = Self::default();
        // A single subtree insertion also needs a collision check for every descendant.
        if operations.len() < 4
            && !operations
                .clone()
                .any(|op| matches!(op,Operation::Insert {layer,..} if !layer.children().is_empty()))
        {
            return result;
        }
        for operation in operations {
            match operation {
                Operation::Insert { parent, layer, .. } => {
                    result.paths.insert(parent.clone(), None);
                    result.reserve(layer, 1);
                }
                Operation::Delete { id }
                | Operation::Reorder { id, .. }
                | Operation::Move { id, .. }
                | Operation::Set { id, .. } => {
                    result.paths.insert(id.clone(), None);
                }
                Operation::Reparent { id, parent, .. } => {
                    result.paths.insert(id.clone(), None);
                    result.paths.insert(parent.clone(), None);
                }
                Operation::AddPage { .. } => return Self::default(),
                _ => {}
            }
        }
        if !result.paths.is_empty() {
            for (page, data) in doc.pages.iter().enumerate() {
                result.visit(
                    &data.layers,
                    None,
                    &mut Location {
                        page,
                        path: Vec::new(),
                    },
                );
            }
        }
        result
    }

    /// При короткой замене путь к экземпляру уже найден. Ищем изменённые слои только внутри него.
    pub(super) fn remember_instance(
        &mut self,
        mut location: Location,
        root: &Layer,
        edits: &[Operation],
    ) {
        if !self.paths.is_empty() {
            return;
        }
        for edit in edits {
            match edit {
                Operation::Delete { id }
                | Operation::Reorder { id, .. }
                | Operation::Set { id, .. }
                | Operation::Insert { parent: id, .. } => {
                    self.paths.insert(id.clone(), None);
                }
                _ => {}
            }
        }
        self.paths.insert(root.id.clone(), Some(location.clone()));
        self.visit(root.children(), Some(&root.id), &mut location);
        // Локальный поиск не доказывает, что ID свободен во всём документе.
        self.paths.retain(|_, path| path.is_some());
    }

    fn reserve(&mut self, layer: &Layer, depth: u8) {
        if depth > 24 {
            return;
        }
        self.paths.insert(layer.id.clone(), None);
        for child in layer.children() {
            self.reserve(child, depth + 1);
        }
    }

    fn visit(&mut self, layers: &[Arc<Layer>], parent: Option<&str>, location: &mut Location) {
        for (i, layer) in layers.iter().enumerate() {
            let requested = self.paths.contains_key(&layer.id);
            if requested
                && let Some(id) = parent
                && !self.paths.contains_key(id)
            {
                self.paths.insert(id.to_owned(), Some(location.clone()));
            }
            location.path.push(i);
            if requested {
                self.paths.insert(layer.id.clone(), Some(location.clone()));
            }
            self.visit(layer.children(), Some(&layer.id), location);
            location.path.pop();
        }
    }

    // An ID known to be absent in the original document is fresh only once.
    pub(super) fn fresh(&mut self, id: &str) -> bool {
        if self.paths.get(id).is_some_and(Option::is_none) {
            self.paths.remove(id);
            return true;
        }
        false
    }

    /// Old journals contain edits made before inheritance was checked. The
    /// linked fallback can also be stale in either direction. A normalized
    /// step already has its own value and sibling guards.
    pub(super) const fn normalized(mut self) -> Self {
        self.normalized = true;
        self
    }

    fn path(&self, doc: &Document, id: &str) -> Result<Location, String> {
        if let Some(Some(saved)) = self.paths.get(id)
            && let Some(page) = doc.pages.get(saved.page)
        {
            let mut layers = &page.layers[..];
            for &i in &saved.path {
                let Some(layer) = layers.get(i) else { break };
                if layer.id == id {
                    return Ok(saved.clone());
                }
                layers = layer.children();
            }
        }
        doc.locate(id)
    }

    /// Только оригинал и его потомки могут служить источниками других слоёв.
    pub(super) fn in_main(&self, doc: &Document, id: &str) -> bool {
        if doc.pages.iter().any(|page| page.id == id) {
            return false;
        }
        let Ok(location) = self.path(doc, id) else {
            return false;
        };
        let mut layers = &doc.pages[location.page].layers[..];
        for index in location.path {
            let layer = &layers[index];
            if layer.component.definition().is_some() {
                return true;
            }
            layers = layer.children();
        }
        false
    }

    pub(super) fn find(
        &mut self,
        doc: &Document,
        id: &str,
        access: Access<'_>,
    ) -> Result<Location, String> {
        self.target(doc, id, access).map(|(location, _)| location)
    }

    /// Возвращает найденный слой вместе с путём, чтобы не обходить дерево повторно после проверки прав.
    pub(super) fn target<'a>(
        &mut self,
        doc: &'a Document,
        id: &str,
        access: Access<'_>,
    ) -> Result<(Location, &'a Layer), String> {
        let location = self.path(doc, id)?;
        let mut layers = doc.pages[location.page].layers.as_slice();
        for &index in &location.path {
            let layer = &layers[index];
            let locked = match &layer.component {
                Component::Instance { overrides, .. }
                    if !overrides.contains(&Attribute::Locked) =>
                {
                    !self.normalized
                        && self
                            .components(doc)?
                            .origin(layer, Attribute::Locked)
                            .locked
                }
                _ => layer.locked,
            };
            if layer.id == id {
                if locked && !access.allows_locked() {
                    return Err(format!("locked layer {id}"));
                }
                return Ok((location, layer));
            }
            if locked {
                return Err(format!("locked ancestor of {id}"));
            }
            layers = layer.children();
        }
        Err(format!("missing layer {id}"))
    }

    /// Фиксирует наследуемые части изменённой группы до обновления индекса компонентов.
    pub(super) fn prepare_groups(
        &mut self,
        doc: &Document,
        layer: &Layer,
        fields: &mut super::Properties,
    ) -> Result<(Option<crate::layout::ItemLayout>, Vec<Attribute>), String> {
        let placement = fields.item.is_some() || fields.width.is_some() || fields.height.is_some();
        let inherited = layer.component.source().is_some()
            && fields.component.is_none()
            && fields.overrides.is_empty()
            && (placement || fields.layout.is_some() || fields.edits_inherited_group(layer));
        let components = inherited.then(|| self.components(doc)).transpose()?;
        let item = placement.then(|| components.map_or(layer.item, |index| index.item(layer)));
        let layout_changes = match (components, &fields.layout) {
            (Some(index), Some(layout)) => layout.changed_attributes(&index.layout(layer)),
            _ => Vec::new(),
        };
        let automatic = fields.text_options.is_none();
        if matches!(layer.kind, crate::document::Kind::Text { .. }) {
            let source =
                components.map_or(layer, |index| index.origin(layer, Attribute::Typography));
            fields.prepare_text(source, &doc.typographies);
        }
        if fields.edits_fill() {
            let source = components.map_or(layer, |index| index.origin(layer, Attribute::Fill));
            fields.prepare_color(doc, layer, source)?;
        }
        if let Some(index) = components {
            fields.keep_inherited_groups(layer, index);
        }
        // При изменении размера или метрики параметры абзацев берутся с исходной подписи.
        if automatic
            && let Some(options) = &mut fields.text_options
            && !options.paragraphs.is_empty()
        {
            let origin = |attr| components.map_or(layer, |index| index.origin(layer, attr));
            if let (
                crate::document::Kind::Text { text, .. },
                crate::document::Kind::Text { text: copy, .. },
            ) = (
                &origin(Attribute::Typography).kind,
                &origin(Attribute::Text).kind,
            ) {
                options.paragraphs =
                    options
                        .paragraphs
                        .remap(text, fields.text.as_ref().unwrap_or(copy), None);
            }
        }
        // A newly declared main and its descendants were absent from the old index.
        if matches!(fields.component, Some(Component::Main(_))) {
            self.components = None;
        } else {
            self.invalidate_source(&layer.id);
        }
        Ok((item, layout_changes))
    }

    fn components(&mut self, doc: &Document) -> Result<&Components, String> {
        Components::for_edit(&mut self.components, doc)
    }

    fn invalidate_source(&mut self, id: &str) {
        if self
            .components
            .as_ref()
            .is_some_and(|c| c.source(id).is_some())
        {
            self.components = None;
        }
    }

    /// A gesture may move many instances. Their inherited position and locks
    /// share a component index until a source layer moves in the same gesture.
    pub(super) fn move_origin(
        &mut self,
        doc: &Document,
        id: &str,
        location: &Location,
    ) -> Result<Bounds, String> {
        let mut layers = doc.pages[location.page].layers.as_slice();
        for &index in &location.path {
            let layer = &layers[index];
            if layer.id == id {
                let bounds = if layer.component.source().is_some() {
                    self.components(doc)?.inherit(layer)?.bounds
                } else {
                    layer.bounds
                };
                self.invalidate_source(id);
                return Ok(bounds);
            }
            layers = layer.children();
        }
        Err(format!("missing layer {id}"))
    }
}
