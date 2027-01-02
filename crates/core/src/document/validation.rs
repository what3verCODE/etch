//! Результат проверки проекций при последовательных правках большого документа.
use super::{Document, Kind, Layer, Library, Screens};
use crate::{component::Components, prototype::boards, text::Styles};
use std::{
    collections::{BTreeSet, HashSet},
    sync::{Arc, Weak},
};

/// Сохраняет только зависимости последней проверки. Не удерживает открытый документ в памяти.
#[derive(Default)]
pub struct ValidationCache(Option<Box<Checked>>);

/// Общие зависимости расчёта слоёв в редакторе, проверке документа и MCP.
pub struct ProjectionSources {
    tokens: Weak<Library>,
    styles: Weak<Styles>,
    archived: Vec<Weak<Layer>>,
    colors: Weak<std::collections::BTreeMap<String, super::NamedColor>>,
    images: Vec<(String, Weak<crate::media::Raster>)>,
    mains: Vec<Weak<Layer>>,
}

impl ProjectionSources {
    /// Слабые ссылки позволяют обнаружить замену ресурса под тем же идентификатором.
    #[must_use]
    pub fn new(document: &Document, components: &Components) -> Self {
        Self {
            tokens: Arc::downgrade(&document.tokens),
            styles: Arc::downgrade(&document.typographies),
            archived: document
                .deleted_components
                .values()
                .map(|c| Arc::downgrade(&c.layer))
                .collect(),
            colors: Arc::downgrade(&document.colors),
            images: document
                .images
                .iter()
                .map(|(id, image)| (id.clone(), Arc::downgrade(image)))
                .collect(),
            mains: components.mains.values().map(Arc::downgrade).collect(),
        }
    }

    /// Порядок значений в обоих словарях определяется идентификатором ресурса.
    #[must_use]
    pub fn matches(&self, document: &Document, components: &Components) -> bool {
        self.same_resources(document)
            && self
                .mains
                .iter()
                .map(Weak::as_ptr)
                .eq(components.mains.values().map(Arc::as_ptr))
    }

    /// Отдельно проверяет источники, замена которых затрагивает все проекции.
    fn same_resources(&self, document: &Document) -> bool {
        self.archived.iter().map(Weak::as_ptr).eq(document
            .deleted_components
            .values()
            .map(|c| Arc::as_ptr(&c.layer)))
            && self.tokens.as_ptr() == Arc::as_ptr(&document.tokens)
            && self.colors.as_ptr() == Arc::as_ptr(&document.colors)
            && self.styles.as_ptr() == Arc::as_ptr(&document.typographies)
            && self
                .images
                .iter()
                .map(|(id, image)| (id, image.as_ptr()))
                .eq(document
                    .images
                    .iter()
                    .map(|(id, image)| (id, Arc::as_ptr(image))))
    }
}

/// Результаты проверки источников, общих для всех страниц.
pub(super) struct Index<'a> {
    pub screens: Arc<Screens>,
    pub components: Components,
    pub unchanged_ids: bool,
    previous: Option<&'a ValidationCache>,
    affected: HashSet<String>,
}

impl<'a> Index<'a> {
    /// При изменении состава дерева неопределённые зависимости проверяем заново.
    pub(super) fn new(
        document: &Document,
        cache: Option<&'a ValidationCache>,
    ) -> Result<Self, String> {
        if let Some(cache) = cache
            && let Some(last) = cache.0.as_ref()
            && let Some((screens, mut affected)) = last.stable_index(document)
        {
            let components = if affected.is_empty() {
                Components::from_checked(&last.sources.mains)
            } else {
                None
            };
            let components = match components {
                Some(components) => components,
                None => Components::collect(document)?,
            };
            components.include_dependents(&mut affected);
            return Ok(Self {
                screens,
                components,
                unchanged_ids: true,
                previous: last.sources.same_resources(document).then_some(cache),
                affected,
            });
        }
        let components = match cache.and_then(|last| last.unchanged_components(document)) {
            Some(components) => components,
            None => Components::collect(document)?,
        };
        // Замена контура создаёт новый ID, но не меняет страницы и цели переходов.
        let previous = cache.filter(|last| last.retains(document, &components));
        let screens = previous
            .and_then(|last| last.0.as_ref()?.index.as_ref())
            .map_or_else(
                || super::index_screens(document),
                |index| Arc::clone(&index.screens),
            );
        Ok(Self {
            screens,
            previous,
            unchanged_ids: false,
            affected: HashSet::new(),
            components,
        })
    }

    /// Повторно используем только ветви, которые не зависят от изменённых оригиналов.
    pub(super) fn reusable(&self, page: usize, root: &Arc<Layer>, index: usize) -> bool {
        self.previous
            .is_some_and(|last| last.checked(page, root, index))
            && (self.affected.is_empty() || !depends_on(root, &self.affected))
    }
}

/// Идентификаторы источника и исходного слота влияют на проекцию независимо.
fn depends_on(root: &Layer, changed: &HashSet<String>) -> bool {
    root.component.references().any(|id| changed.contains(id))
        || root
            .children()
            .iter()
            .any(|child| depends_on(child, changed))
}

struct Checked {
    identifiers: usize,
    sources: ProjectionSources,
    index: Option<IdentifierIndex>,
    pages: Vec<(String, Vec<Weak<Layer>>)>,
    saved_tokens: Option<Arc<BTreeSet<String>>>,
}

/// Индекс проверен вместе с полным набором ID. Корни и их порядок проверяются отдельно.
struct IdentifierIndex {
    screens: Arc<Screens>,
    other: Vec<String>,
    retired: usize,
}

/// Слои подтверждаются по их дереву, остальные ID пересчитываются на каждом шаге.
fn other_ids(document: &Document) -> impl Iterator<Item = &String> {
    std::iter::once(&document.id)
        .chain(document.images.keys())
        .chain(document.typographies.keys())
        .chain(document.colors.keys())
        .chain(document.pages.iter().flat_map(|page| {
            std::iter::once(&page.id)
                .chain(page.flows.iter().map(|flow| &flow.id))
                .chain(page.guides.iter().map(|guide| &guide.id))
        }))
        .chain(&document.retired)
}

impl Checked {
    /// Совпадение дерева и остальных ID позволяет сохранить индекс досок и общий размер.
    fn stable_index(&self, document: &Document) -> Option<(Arc<Screens>, HashSet<String>)> {
        let index = self.index.as_ref()?;
        let mut affected = HashSet::new();
        if !document.deleted_components.is_empty()
            || index.retired != document.retired.len()
            || other_ids(document).ne(&index.other)
            || !self.matches_roots(document, |old, new| {
                same_layers(old, new, false, &mut affected)
            })
        {
            return None;
        }
        Some((Arc::clone(&index.screens), affected))
    }

    /// Слабая ссылка на прежний корень может истечь при смене открытого документа.
    fn matches_roots(
        &self,
        document: &Document,
        mut matches: impl FnMut(&Arc<Layer>, &Arc<Layer>) -> bool,
    ) -> bool {
        self.pages.len() == document.pages.len()
            && self
                .pages
                .iter()
                .zip(&document.pages)
                .all(|((id, roots), page)| {
                    *id == page.id
                        && roots.len() == page.layers.len()
                        && roots.iter().zip(&page.layers).all(|(old, root)| {
                            old.as_ptr() == Arc::as_ptr(root)
                                || old.upgrade().is_some_and(|layer| matches(&layer, root))
                        })
                })
    }
}

impl ValidationCache {
    /// Смена темы меняет проекции, но не исходные привязки неизменного дерева.
    pub(crate) fn saved_tokens(&mut self, document: &Document) -> Arc<BTreeSet<String>> {
        if let Some(last) = &mut self.0
            && last.matches_roots(document, |_, _| false)
        {
            return Arc::clone(
                last.saved_tokens
                    .get_or_insert_with(|| Arc::new(document.saved_token_names())),
            );
        }
        Arc::new(document.saved_token_names())
    }

    pub(super) fn capacity(&self) -> usize {
        self.0.as_ref().map_or(0, |last| last.identifiers)
    }

    /// Изменение любого источника может сделать недействительной ссылку в нетронутой ветви.
    pub(super) fn retains(&self, document: &Document, components: &Components) -> bool {
        self.0.as_ref().is_some_and(|last| {
            last.sources.matches(document, components) && last.matches_roots(document, same_boards)
        })
    }

    /// При локальном редактировании вне оригиналов предыдущий граф компонентов остаётся верным.
    pub(crate) fn unchanged_components(&self, document: &Document) -> Option<Components> {
        /// Вставленный или убранный оригинал требует повторной проверки связей.
        fn without_main(layer: &Layer, depth: u8) -> bool {
            depth <= 24
                && layer.component.definition().is_none()
                && layer
                    .children()
                    .iter()
                    .all(|child| without_main(child, depth + 1))
        }
        let previous = self.0.as_ref()?;
        if !previous.matches_roots(document, |old, new| {
            without_main(old, 0) && without_main(new, 0)
        }) {
            return None;
        }
        Components::from_checked(&previous.sources.mains)
    }

    /// Совпадение ссылки подтверждает неизменность всех локальных свойств корня и потомков.
    pub(super) fn checked(&self, page: usize, root: &Arc<Layer>, index: usize) -> bool {
        self.0
            .as_ref()
            .and_then(|last| last.pages.get(page))
            .and_then(|(_, roots)| roots.get(index))
            .is_some_and(|old| old.as_ptr() == Arc::as_ptr(root))
    }

    /// Запоминает только успешно проверенную версию.
    pub(super) fn remember(
        &mut self,
        document: &Document,
        components: &Components,
        identifiers: usize,
        screens: Arc<Screens>,
    ) {
        // Weak удерживает место под корень даже после выгрузки макета. Ограничиваем число таких ссылок.
        const MAX_ROOTS: usize = 4096;
        let roots: usize = document.pages.iter().map(|page| page.layers.len()).sum();
        if !document.deleted_components.is_empty()
            || identifiers < super::LARGE_DOCUMENT
            || roots + components.mains.len() + document.images.len() > MAX_ROOTS
        {
            self.0 = None;
            return;
        }
        let saved_tokens = self.0.as_ref().and_then(|last| {
            let saved = last.saved_tokens.as_ref()?;
            last.matches_roots(document, |_, _| false)
                .then(|| Arc::clone(saved))
        });
        self.0 = Some(Box::new(Checked {
            saved_tokens,
            identifiers,
            sources: ProjectionSources::new(document, components),
            // В больших списках удалённых ID выгоднее заново собрать индекс, чем хранить вторую копию.
            index: (identifiers <= super::MAX_IDENTIFIERS
                && other_ids(document).count() <= MAX_ROOTS)
                .then(|| IdentifierIndex {
                    screens,
                    other: other_ids(document).cloned().collect(),
                    retired: document.retired.len(),
                }),
            pages: document
                .pages
                .iter()
                .map(|page| {
                    (
                        page.id.clone(),
                        page.layers.iter().map(Arc::downgrade).collect(),
                    )
                })
                .collect(),
        }));
    }
}

/// Цель перехода определяется парой «страница, ID доски». Проверяем все вложенные доски изменённого корня.
fn same_boards(previous: &Arc<Layer>, root: &Arc<Layer>) -> bool {
    boards(std::slice::from_ref(previous))
        .map(|layer| &layer.id)
        .eq(boards(std::slice::from_ref(root)).map(|layer| &layer.id))
}

/// Не спускаемся в общие поддеревья. Смена типа «доска» меняет доступные цели переходов.
fn same_layers(
    previous: &Arc<Layer>,
    root: &Arc<Layer>,
    in_main: bool,
    affected: &mut HashSet<String>,
) -> bool {
    if Arc::ptr_eq(previous, root) {
        return true;
    }
    let main = root.component.definition().is_some();
    if previous.id != root.id
        || previous.component.definition().is_some() != main
        || matches!(previous.kind, Kind::Board { .. }) != matches!(root.kind, Kind::Board { .. })
        || previous.children().len() != root.children().len()
    {
        return false;
    }
    // Ссылка может указывать как на сам оригинал, так и на любой из его слоёв.
    if in_main || main {
        affected.insert(root.id.clone());
    }
    previous
        .children()
        .iter()
        .zip(root.children())
        .all(|(old, new)| same_layers(old, new, in_main || main, affected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{Component, Definition};
    use crate::document::{Click, Kind};
    use crate::edit::Operation;
    use crate::media::Raster;
    use crate::tokens::{Binding, Slot};
    use serde_json::json;

    fn move_board() -> Operation {
        Operation::Move {
            id: "b8".into(),
            dx: 1.,
            dy: 0.,
        }
    }

    fn linked_boards() -> Document {
        let mut document = Document::benchmark();
        document.images.insert(
            "pixel".into(),
            Arc::new(Raster::from_rgba([1, 1], [[255; 4]].into_iter()).expect("pixel")),
        );
        let roots = &mut document.pages[0].layers;
        Arc::make_mut(&mut roots[0]).component = Component::Main(Box::new(Definition {
            id: "card".into(),
            ..Definition::default()
        }));
        Arc::make_mut(&mut roots[1]).component = Component::Instance {
            source: "b1".into(),
            overrides: std::collections::BTreeSet::new(),
            swap_slot: None,
        };
        Arc::make_mut(&mut roots[2]).click = Click::Navigate {
            target: Some("b100".into()),
            page: None,
            preserve_scroll: false,
            animation: None,
        };
        Arc::make_mut(&mut roots[3]).stroke.image = Some(Box::new(crate::stroke::Image {
            asset: "pixel".into(),
            keep_aspect_ratio: false,
        }));
        document
    }

    /// Даже в неизменённых ветвях ID могут пересечься с новой вставкой или удалённым объектом.
    #[test]
    fn cached_branches_still_reserve_every_nested_id_and_reject_a_changed_descendant() {
        let mut cache = ValidationCache::default();
        let original = Document::benchmark();
        original.validate_change(&mut cache).expect("initial");
        let mut duplicate = original.clone();
        let mut retired = original.clone();
        let mut invalid = original.clone();
        let id = original.pages[0].layers[7].children()[5].id.clone();
        Arc::make_mut(&mut duplicate.pages[0].layers[0])
            .id
            .clone_from(&id);
        retired.retired.insert(id);
        let Kind::Board { children } = &mut Arc::make_mut(&mut invalid.pages[0].layers[7]).kind
        else {
            panic!("board");
        };
        Arc::make_mut(&mut children[5]).bounds.width = 0.;
        for broken in [duplicate, retired, invalid] {
            let expected = broken.validate().expect_err("invalid document");
            assert_eq!(
                broken
                    .validate_change(&mut cache)
                    .expect_err("cached validation"),
                expected
            );
        }
        original
            .validate_change(&mut cache)
            .expect("unchanged document");
        let mut changed = original;
        let Kind::Board { children } = &mut Arc::make_mut(&mut changed.pages[0].layers[7]).kind
        else {
            panic!("board");
        };
        Arc::make_mut(&mut children[0]).fill = "invalid".into();
        assert_eq!(changed.validate_change(&mut cache), changed.validate());
    }

    /// Новое поле с чужим ID либо новая принадлежность доски отменяет прежнюю проверку.
    #[test]
    fn reusing_a_checked_tree_revalidates_guide_flow_and_resource_identifiers() {
        use crate::document::{Axis, Guide};
        use crate::prototype::Flow;

        let mut original = linked_boards();
        original.pages[0].guides.push(Guide {
            id: "guide".into(),
            axis: Axis::Y,
            position: 16.,
            board: Some("b12".into()),
            color: None,
        });
        original.pages[0].flows.push(Flow {
            id: "flow".into(),
            name: "Start".into(),
            start: "b12".into(),
        });
        original.retired.insert("retired".into());
        original.pages[1].layers.insert(
            0,
            Arc::new(Layer::new(
                "leaf",
                "Leaf",
                Kind::Rectangle,
                crate::document::Bounds::new(0., 0., 1., 1.),
                "#000000",
            )),
        );
        let mut cache = ValidationCache::default();
        original.validate_change(&mut cache).expect("initial");
        let valid = original
            .apply_with_cache(&[move_board()], &mut cache)
            .expect("move")
            .document;
        let nested = &valid.pages[0].layers[19].children()[3].id;
        let mut document = valid.clone();
        document.id.clone_from(nested);
        let mut page = valid.clone();
        page.pages[1].id.clone_from(nested);
        let mut guide = valid.clone();
        guide.pages[0].guides[0].id.clone_from(nested);
        let mut flow = valid.clone();
        flow.pages[0].flows[0].id.clone_from(nested);
        let mut image = valid.clone();
        image
            .images
            .insert(nested.clone(), Arc::clone(&valid.images["pixel"]));
        let mut retired = valid.clone();
        retired.retired.clear();
        retired.retired.insert(nested.clone());
        let mut group = valid.clone();
        let layer = Arc::make_mut(&mut group.pages[0].layers[11]);
        layer.kind = Kind::Group {
            children: layer.children().to_vec(),
        };
        let mut position = valid.clone();
        position.pages[0].guides[0].position = -10_000_001.;
        let mut color = valid.clone();
        color.pages[0].guides[0].color = Some("#ZZZZZZ".into());
        let mut links = valid.clone();
        links.pages[0].guides[0].board = Some(nested.clone());
        let mut start = valid.clone();
        start.pages[0].flows[0].start.clone_from(nested);
        let mut renamed = valid.clone();
        let Kind::Board { children } = &mut Arc::make_mut(&mut renamed.pages[0].layers[0]).kind
        else {
            panic!("board");
        };
        Arc::make_mut(&mut children[2]).id.clone_from(nested);
        let mut inserted = valid.clone();
        let Kind::Board { children } = &mut Arc::make_mut(&mut inserted.pages[0].layers[0]).kind
        else {
            panic!("board");
        };
        children.push(Arc::clone(&valid.pages[0].layers[19].children()[3]));
        let mut wrapped = valid.clone();
        let leaf = wrapped.pages[1]
            .layers
            .first_mut()
            .expect("standalone layer");
        Arc::make_mut(leaf).kind = Kind::Group {
            children: vec![Arc::clone(&valid.pages[0].layers[19].children()[3])],
        };
        for broken in [
            document, page, guide, flow, image, retired, group, position, color, links, start,
            renamed, inserted, wrapped,
        ] {
            let error = broken.validate().expect_err("invalid edit");
            assert_eq!(broken.validate_change(&mut cache), Err(error));
            valid
                .validate_change(&mut cache)
                .expect("cache remains usable");
        }
    }

    /// Цель с неявной страницей доступна в обоих оригиналах, но не у дальнего экземпляра.
    #[test]
    fn changing_a_nested_original_rechecks_indirect_instances_on_other_pages() {
        let mut document = linked_boards();
        let other = Arc::make_mut(&mut document.pages[0].layers[8]);
        other.component = Component::Main(Box::new(Definition {
            id: "outer".into(),
            ..Definition::default()
        }));
        let Kind::Board { children } = &mut other.kind else {
            panic!("board")
        };
        Arc::make_mut(&mut children[0]).component = Component::Instance {
            source: "b1-1".into(),
            overrides: std::collections::BTreeSet::new(),
            swap_slot: None,
        };
        let mut copy = (*children[0]).clone();
        copy.id = "far".into();
        copy.component = Component::Instance {
            source: "b9-1".into(),
            overrides: std::collections::BTreeSet::new(),
            swap_slot: None,
        };
        document.pages[1].layers.push(Arc::new(copy));
        let mut cache = ValidationCache::default();
        document.validate_change(&mut cache).expect("two levels");

        let mut changed = document.clone();
        let Kind::Board { children } = &mut Arc::make_mut(&mut changed.pages[0].layers[0]).kind
        else {
            panic!("board")
        };
        Arc::make_mut(&mut children[0]).click = Click::Navigate {
            target: Some("b12".into()),
            page: None,
            preserve_scroll: false,
            animation: None,
        };
        let error = changed.validate().expect_err("wrong page on instance");
        assert_eq!(error, "invalid prototype action on layer far");
        assert_eq!(changed.validate_change(&mut cache), Err(error));
        let page = Some(changed.pages[0].id.clone());
        let Kind::Board { children } = &mut Arc::make_mut(&mut changed.pages[0].layers[0]).kind
        else {
            panic!("board")
        };
        Arc::make_mut(&mut children[0]).click = Click::Navigate {
            target: Some("b12".into()),
            page,
            preserve_scroll: false,
            animation: None,
        };
        changed
            .validate_change(&mut cache)
            .expect("explicit destination");
    }

    /// Экземпляр подменённого компонента использует и оригинал, и координаты исходного слота.
    #[test]
    fn a_replaced_slot_requires_its_original_link_after_a_main_edit() {
        let mut document = linked_boards();
        let mut nested = Layer::new(
            "slot",
            "Slot",
            Kind::Board {
                children: Vec::new(),
            },
            crate::document::Bounds::new(8., 10., 50., 60.),
            "#FF0000",
        );
        nested.component = Component::Instance {
            source: "b1".into(),
            overrides: std::collections::BTreeSet::new(),
            swap_slot: None,
        };
        let parent = Arc::make_mut(&mut document.pages[0].layers[8]);
        parent.component = Component::Main(Box::new(Definition {
            id: "outer".into(),
            ..Definition::default()
        }));
        let Kind::Board { children } = &mut parent.kind else {
            panic!("board")
        };
        children.push(Arc::new(nested));
        Arc::make_mut(&mut document.pages[0].layers[9]).component = Component::Instance {
            source: "b1".into(),
            overrides: std::collections::BTreeSet::new(),
            swap_slot: Some("slot".into()),
        };
        let mut cache = ValidationCache::default();
        document.validate_change(&mut cache).expect("slot");
        let mut changed = document.clone();
        let Kind::Board { children } = &mut Arc::make_mut(&mut changed.pages[0].layers[8]).kind
        else {
            panic!("board")
        };
        Arc::make_mut(children.last_mut().expect("slot")).component = Component::None;
        let error = changed.validate().expect_err("slot lost its source");
        assert_eq!(error, "invalid component slot slot for b10");
        assert_eq!(changed.validate_change(&mut cache), Err(error));
    }

    /// Совпадение ID и формы дерева не гарантирует неизменность графа компонентов.
    #[test]
    fn new_changed_and_deleted_mains_are_checked_even_when_all_layer_ids_match() {
        let mut original = linked_boards();
        // Этот оригинал пока не используется экземплярами.
        Arc::make_mut(&mut original.pages[0].layers[8]).component =
            Component::Main(Box::new(Definition {
                id: "spare".into(),
                ..Definition::default()
            }));
        let mut cache = ValidationCache::default();
        original.validate_change(&mut cache).expect("initial");
        let mut duplicate = original.clone();
        Arc::make_mut(&mut duplicate.pages[0].layers[9]).component =
            original.pages[0].layers[8].component.clone();
        let mut cycle = original.clone();
        let Kind::Board { children } = &mut Arc::make_mut(&mut cycle.pages[0].layers[8]).kind
        else {
            panic!("board");
        };
        Arc::make_mut(&mut children[3]).component = Component::Instance {
            source: "b9".into(),
            overrides: std::collections::BTreeSet::new(),
            swap_slot: None,
        };
        let mut removed = original.clone();
        Arc::make_mut(&mut removed.pages[0].layers[8]).component = Component::None;
        Arc::make_mut(&mut removed.pages[0].layers[9]).component = Component::Instance {
            source: "b9".into(),
            overrides: std::collections::BTreeSet::new(),
            swap_slot: None,
        };
        for broken in [duplicate, cycle, removed] {
            let error = broken.validate().expect_err("invalid component graph");
            assert_eq!(broken.validate_change(&mut cache), Err(error));
        }
        let mut valid = original.clone();
        let instance = Arc::make_mut(&mut valid.pages[0].layers[1]);
        instance.bounds.x = 45.;
        valid.validate_change(&mut cache).expect("linked board");
        let mut next = valid.clone();
        Arc::make_mut(&mut next.pages[0].layers[1]).component = Component::Instance {
            source: "missing".into(),
            overrides: std::collections::BTreeSet::new(),
            swap_slot: None,
        };
        let error = next.validate().expect_err("invalid source");
        assert_eq!(next.validate_change(&mut cache), Err(error));
    }

    /// Каждая операция в пакете видит актуальные оригиналы, включая только что созданные.
    #[test]
    fn instantiation_after_changing_a_component_in_the_same_request_uses_the_new_definition() {
        let doc = linked_boards();
        let mut cache = ValidationCache::default();
        doc.validate_change(&mut cache).expect("initial");
        let page = &doc.pages[0].id;
        let operations:Vec<Operation>=serde_json::from_value(json!([
            {"op":"set","id":"b3","fields":{"name":"Changed","component":{"type":"main","id":"added"}}},
            {"op":"instantiate","id":"new-instance","component":"added","parent":page,"x":10,"y":20},
            {"op":"set","id":"b1","fields":{"name":"After"}},
            {"op":"instantiate","id":"other-instance","component":"card","parent":page,"x":30,"y":40}
        ])).expect("operations");
        let applied = doc
            .apply_with_cache(&operations, &mut cache)
            .expect("new components");
        let result = &applied.document;
        assert_eq!(result.layer("new-instance").expect("new").name, "Changed");
        assert_eq!(
            result.layer("other-instance").expect("renamed").name,
            "After"
        );
        result.validate().expect("full validation");
        assert_eq!(doc.replay(&applied.inverse).expect("replay"), *result);
        let back = result
            .revert_with_cache(&applied.inverse, &mut cache)
            .expect("undo");
        back.document.validate().expect("valid after undo");
        assert!(back.document.layer("new-instance").is_none());
        assert_eq!(back.document.pages, doc.pages);
    }

    #[test]
    fn projections_survive_unrelated_edits_but_not_resource_replacement() {
        let doc = linked_boards();
        let components = Components::collect(&doc).expect("components");
        let sources = ProjectionSources::new(&doc, &components);
        let mut cache = ValidationCache::default();
        let first = doc
            .apply_with_cache(&[move_board()], &mut cache)
            .expect("first move");
        let mut moved = first
            .document
            .apply(&[move_board()])
            .expect("next move")
            .document;
        let current = Components::collect(&moved).expect("same components");
        assert!(sources.matches(&moved, &current));
        assert!(cache.retains(&moved, &current));
        assert!(cache.checked(0, &moved.pages[0].layers[0], 0));
        assert!(!cache.checked(0, &moved.pages[0].layers[7], 7));

        // Удаление и замена изображения под тем же именем должны сбросить проекции.
        let pixel = moved.images.remove("pixel").expect("image");
        moved.images.insert("renamed".into(), Arc::clone(&pixel));
        assert!(!sources.matches(&moved, &current));
        moved.images.clear();
        moved.images.insert(
            "pixel".into(),
            Arc::new(Raster::from_rgba([1, 1], [[0; 4]].into_iter()).expect("transparent")),
        );
        assert!(!sources.matches(&moved, &current));
        moved.images.insert("pixel".into(), pixel);
        assert!(sources.matches(&moved, &current));
        Arc::make_mut(&mut moved.pages[0].layers[0]).name.push('!');
        let replaced = Components::collect(&moved).expect("new component");
        assert!(!sources.matches(&moved, &replaced));
    }

    #[test]
    fn a_cross_page_action_loses_its_target_when_the_page_or_board_disappears() {
        let mut doc = linked_boards();
        let target = doc.pages[0].layers.pop().expect("last board");
        doc.pages[1].layers.push(target);
        Arc::make_mut(&mut doc.pages[0].layers[2]).click = Click::Navigate {
            target: Some("b100".into()),
            page: Some(doc.pages[1].id.clone()),
            preserve_scroll: false,
            animation: None,
        };
        let mut cache = ValidationCache::default();
        let valid = doc
            .apply_with_cache(&[move_board()], &mut cache)
            .expect("working link")
            .document;
        let mut removed = valid.clone();
        removed.pages.pop();
        let mut empty = valid.clone();
        empty.pages[1].layers.clear();
        let mut other = valid.clone();
        other.pages[1].id = "elsewhere".into();
        for broken in [removed, empty, other] {
            assert_eq!(
                broken
                    .apply_with_cache(&[move_board()], &mut cache)
                    .expect_err("missing target"),
                "invalid prototype action on layer b3"
            );
        }
        valid
            .apply_with_cache(&[move_board()], &mut cache)
            .expect("original link remains valid");
    }

    #[test]
    fn validation_reserves_ids_only_for_large_documents_within_the_reference_budget() {
        use crate::document::{Bounds, Page};
        let mut page = Page::new("one", "One");
        let mut main = Layer::new(
            "main",
            "Main",
            Kind::Board {
                children: Vec::new(),
            },
            Bounds::new(0., 0., 10., 10.),
            "#111111",
        );
        main.component = Component::Main(Box::new(Definition {
            id: "card".into(),
            ..Definition::default()
        }));
        page.layers.push(Arc::new(main));
        let mut doc = Document::new("doc", "Document", vec![page]);
        doc.images.insert(
            "pixel".into(),
            Arc::new(Raster::from_rgba([1, 1], [[255; 4]].into_iter()).expect("pixel")),
        );
        let mut cache = ValidationCache::default();
        // Помимо корней учитываются три ID (документ, страница, картинка) и две ссылки (оригинал и картинка).
        for (roots, reserve) in [(4092, 0), (4093, 4096), (4094, 4097), (4095, 0)] {
            let layers = &mut doc.pages[0].layers;
            for index in layers.len()..roots {
                layers.push(Arc::new(Layer::new(
                    &format!("r{index}"),
                    "Box",
                    Kind::Rectangle,
                    Bounds::new(0., 0., 5., 5.),
                    "#111111",
                )));
            }
            doc.validate_change(&mut cache).expect("valid page");
            assert_eq!(cache.capacity(), reserve);
        }
    }

    #[test]
    fn editing_another_board_still_rejects_broken_component_links_images_and_prototype_targets() {
        let mut cache = ValidationCache::default();
        let initial = linked_boards();
        let first = initial
            .apply_with_cache(&[move_board()], &mut cache)
            .expect("first move");
        let valid = &first.document;
        let mut no_source = valid.clone();
        Arc::make_mut(&mut no_source.pages[0].layers[0]).component = Component::None;
        let mut no_image = valid.clone();
        no_image.images.clear();
        let mut no_target = valid.clone();
        no_target.pages[0].layers.pop();
        let mut renamed_target = valid.clone();
        Arc::make_mut(&mut renamed_target.pages[0].layers[99]).id = "other".into();
        let mut changed_root = valid.clone();
        Arc::make_mut(&mut changed_root.pages[0].layers[2]).click = Click::Navigate {
            target: Some("missing".into()),
            page: None,
            preserve_scroll: false,
            animation: None,
        };
        for broken in [no_source, no_image, no_target, renamed_target, changed_root] {
            let expected = broken.validate().expect_err("broken link");
            let error = broken
                .apply_with_cache(&[move_board()], &mut cache)
                .expect_err("rejected");
            assert_eq!(error, expected);
        }
        let restored = valid
            .revert_with_cache(&first.inverse, &mut cache)
            .expect("original remains editable");
        assert_eq!(restored.document, initial);
    }

    #[test]
    fn deleting_shared_styles_or_tokens_invalidates_unchanged_boards() {
        let mut doc = Document::benchmark();
        doc.tokens = Arc::new(
            serde_json::from_value(json!({
                "sets":[{"name":"colors","tokens":{"ink":{"type":"color","value":"#111122"}}}],
                "themes":[{"name":"default","sets":["colors"]}],"active":"default"
            }))
            .expect("tokens"),
        );
        let board = Arc::make_mut(&mut doc.pages[0].layers[0]);
        board
            .bindings
            .insert(Slot::Fill, Binding::Token("ink".into()));
        let Kind::Board { children } = &mut board.kind else {
            panic!("board")
        };
        let Kind::Text { options, .. } = &mut Arc::make_mut(&mut children[1]).kind else {
            panic!("text")
        };
        options.style = Some("body".into());
        Arc::make_mut(&mut doc.typographies).insert("body".into(),Arc::new(serde_json::from_value(json!({
            "name":"body","family":"Inter","size":12,"weight":400,"line_height":1.2,"tracking":0
        })).expect("style")));
        let mut cache = ValidationCache::default();
        let valid = doc
            .apply_with_cache(&[move_board()], &mut cache)
            .expect("first move")
            .document;
        for operation in [
            Operation::SetTypography {
                id: "body".into(),
                style: None,
            },
            Operation::SetTokens {
                library: Arc::default(),
            },
        ] {
            let expected = valid
                .apply(std::slice::from_ref(&operation))
                .expect_err("missing source");
            assert_eq!(
                valid
                    .apply_with_cache(&[operation], &mut cache)
                    .expect_err("reject stale projection"),
                expected
            );
        }
        let change = valid
            .apply_with_cache(&[move_board()], &mut cache)
            .expect("unchanged sources");
        assert_eq!(
            change.document,
            valid
                .apply(&[move_board()])
                .expect("full verification")
                .document
        );
    }
}
