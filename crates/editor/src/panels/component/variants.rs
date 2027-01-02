use super::{
    After, Component, Definition, Editor, Item, Kind, Layer, Operation, Page, Scene, Ui, define,
    duplicate, egui, new_id,
};
use std::sync::Arc;

enum Change<'a> {
    Add,
    Rename(&'a str, String),
    Remove(&'a str),
    Move(usize, usize),
}

struct Drag {
    owner: egui::Id,
    index: usize,
}

impl Change<'_> {
    fn apply(&self, definition: &mut Definition) -> Result<(), &'static str> {
        let mut order: Vec<_> = definition
            .ordered_properties()
            .map(|(key, _)| key.clone())
            .collect();
        match self {
            Self::Add => {
                let mut n = order.len() + 1;
                while definition.properties.contains_key(&format!("Свойство {n}")) {
                    n += 1;
                }
                let key = format!("Свойство {n}");
                definition
                    .properties
                    .insert(key.clone(), "Значение 1".into());
                order.push(key);
            }
            Self::Rename(key, name) => {
                if name.trim().is_empty() || definition.properties.contains_key(name) {
                    return Err("Укажи уникальное имя свойства");
                }
                let value = definition
                    .properties
                    .remove(*key)
                    .ok_or("Свойство не найдено")?;
                definition.properties.insert(name.clone(), value);
                for k in &mut order {
                    if k == key {
                        k.clone_from(name);
                    }
                }
            }
            Self::Remove(key) => {
                if order.len() <= 1 {
                    return Err("Последнее свойство удалить нельзя");
                }
                definition
                    .properties
                    .remove(*key)
                    .ok_or("Свойство не найдено")?;
                order.retain(|k| k != key);
            }
            Self::Move(from, to) => {
                if *from >= order.len() || *to >= order.len() {
                    return Err("Порядок свойств изменился");
                }
                let key = order.remove(*from);
                order.insert(*to, key);
            }
        }
        definition.property_order = order;
        Ok(())
    }
}

impl Editor {
    pub(super) fn duplicate_main(&mut self, main: &Layer) {
        let view = Arc::clone(&self.view);
        let Some((index, item)) = view
            .scenes
            .iter()
            .enumerate()
            .find_map(|(i, scene)| scene.get(&main.id).map(|item| (i, item)))
        else {
            return;
        };
        let scene = &view.scenes[index];
        let page = &view.state.document.pages[index];
        let parent = item.parent.map_or(&page.id, |i| &scene.items[i].layer.id);
        let mut copy = duplicate(main);
        let next = Arc::make_mut(&mut copy);
        next.name.push_str(" (копия)");
        next.bounds.x = main.bounds.x + main.bounds.width + 32.;
        next.bounds.y = main.bounds.y;
        let id = next.id.clone();
        let op = Operation::Insert {
            parent: parent.clone(),
            index: Some(item.index + 1),
            layer: copy,
        };
        self.edit(
            "Дублировать компонент",
            vec![op],
            if index == self.page {
                After::Select(vec![id])
            } else {
                After::Stay
            },
        );
    }

    pub(crate) fn multi_component_menu(&mut self, ui: &mut Ui, scene: &Scene, page: &Page) {
        if self.canvas.selection.len() < 2 {
            return;
        }
        let mut items: Vec<_> = self.canvas.root_items(scene).collect();
        if items.len() != self.canvas.selection.len() {
            return;
        }
        items.sort_by_key(|item| item.index);
        if items.iter().all(|item| item.layer.component.is_none())
            && ui.button("Создать несколько компонентов").clicked()
        {
            let (ops, ids) = independent(&items, scene, page);
            self.edit("Создать несколько компонентов", ops, After::Select(ids));
            ui.close();
        }
        if items.iter().all(|item| {
            item.parent == items[0].parent
                && item
                    .layer
                    .component
                    .definition()
                    .is_some_and(|d| d.variant_group.is_none() && d.library.is_none())
        }) && ui.button("Объединить в варианты").clicked()
        {
            let (ops, id) = combine(&items, scene, page);
            self.layers.expanded.insert(id.clone());
            self.edit("Объединить в варианты", ops, After::Select(vec![id]));
            ui.close();
        }
    }

    fn change_property(&mut self, base: u64, info: &Definition, change: &Change<'_>) {
        let mut operations = Vec::new();
        for main in self.view.components.mains.values() {
            if let Some(other) = main.component.definition()
                && other.variant_group == info.variant_group
                && other.library == info.library
            {
                let mut next = other.clone();
                if let Err(error) = change.apply(&mut next) {
                    self.flash(error);
                    return;
                }
                operations.push(define(&main.id, next));
            }
        }
        self.edit_at(base, "Свойства вариантов", operations, After::Stay);
    }

    pub(super) fn definition_fields(&mut self, ui: &mut Ui, layer: &Layer, info: &Definition) {
        let revision = self.view.state.revision;
        ui.horizontal(|ui| {
            ui.label("Папка");
            if let Some((base, path)) =
                self.inspector
                    .field(ui, (&layer.id, "Папка компонента"), &info.path, revision)
            {
                let mut next = info.clone();
                path.split('/')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" / ")
                    .clone_into(&mut next.path);
                self.edit_at(
                    base,
                    "Переместить компонент",
                    vec![define(&layer.id, next)],
                    After::Stay,
                );
            }
        });
        let Some(group) = &info.variant_group else {
            return;
        };
        let owner = ui.make_persistent_id((group, revision));
        if ui.small_button("+ Свойство").clicked() {
            self.change_property(revision, info, &Change::Add);
        }
        for (i, (key, value)) in info.ordered_properties().enumerate() {
            ui.push_id(key, |ui| {
                ui.horizontal(|ui| {
                    let handle = ui
                        .add(egui::Label::new("⠿").sense(egui::Sense::drag()))
                        .on_hover_text("Переместить свойство");
                    handle.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            true,
                            format!("Переместить свойство {key}"),
                        )
                    });
                    handle.dnd_set_drag_payload(Drag { owner, index: i });
                    if let Some(source) = handle.dnd_release_payload::<Drag>()
                        && source.owner == owner
                        && source.index != i
                    {
                        self.change_property(revision, info, &Change::Move(source.index, i));
                    }
                    let spacing = ui.spacing();
                    let reserve =
                        spacing.interact_size.y + spacing.item_spacing.x + spacing.scroll.bar_width;
                    ui.allocate_ui(egui::vec2(ui.available_width() - reserve, 24.), |ui| {
                        if let Some((base, name)) =
                            self.inspector
                                .field(ui, (&layer.id, "Свойство"), key, revision)
                        {
                            self.change_property(base, info, &Change::Rename(key, name));
                        }
                    });
                    let remove = ui.add_enabled(info.properties.len() > 1, egui::Button::new("×"));
                    remove.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            remove.enabled(),
                            format!("Удалить свойство {key}"),
                        )
                    });
                    if remove.on_hover_text("Удалить свойство").clicked() {
                        self.change_property(revision, info, &Change::Remove(key));
                    }
                });
                if let Some((base, new_value)) =
                    self.inspector
                        .field(ui, (&layer.id, "Значение варианта"), value, revision)
                {
                    let mut next = info.clone();
                    next.properties.insert(key.clone(), new_value);
                    self.edit_at(
                        base,
                        "Значение варианта",
                        vec![define(&layer.id, next)],
                        After::Stay,
                    );
                }
            });
        }
    }
}

fn independent(items: &[&Item], scene: &Scene, page: &Page) -> (Vec<Operation>, Vec<String>) {
    let mut ops = Vec::new();
    let mut ids = Vec::new();
    for item in items {
        let layer = &item.layer;
        let info = Definition {
            id: new_id(),
            ..Definition::default()
        };
        if matches!(layer.kind, Kind::Board { .. } | Kind::Group { .. }) {
            ops.push(define(&layer.id, info));
            ids.push(layer.id.clone());
            continue;
        }
        let id = new_id();
        let parent = item.parent.map_or(&page.id, |i| &scene.items[i].layer.id);
        let mut wrapper = Layer::new(
            &id,
            &layer.name,
            Kind::Board { children: vec![] },
            layer.bounds,
            "#FFFFFF",
        );
        wrapper.fill_opacity = 0.;
        wrapper.component = Component::Main(Box::new(info));
        wrapper.item = layer.item;
        ops.push(Operation::Insert {
            parent: parent.clone(),
            index: Some(item.index + 1),
            layer: Arc::new(wrapper),
        });
        ops.push(Operation::Reparent {
            id: layer.id.clone(),
            parent: id.clone(),
            index: None,
            x: 0.,
            y: 0.,
        });
        ids.push(id);
    }
    (ops, ids)
}

/// Общая часть пути даёт имя группы, остальные сегменты задают значения свойств.
fn variant_paths(items: &[&Item]) -> (String, Vec<Vec<String>>) {
    let paths = items
        .iter()
        .map(|item| {
            let folder = item
                .layer
                .component
                .definition()
                .map_or("", |info| info.path.as_str());
            folder
                .split('/')
                .chain(item.layer.name.split('/'))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let shortest = paths.iter().map(Vec::len).min().unwrap_or_default();
    let prefix = (0..shortest.saturating_sub(1))
        .take_while(|&i| paths.iter().all(|p| p[i] == paths[0][i]))
        .count();
    let name = if prefix == 0 {
        "Варианты".into()
    } else {
        paths[0][..prefix].join(" / ")
    };
    let count = paths
        .iter()
        .map(Vec::len)
        .max()
        .unwrap_or_default()
        .saturating_sub(prefix)
        .max(1);
    let values = paths
        .into_iter()
        .map(|mut path| {
            let mut tail = path.split_off(prefix);
            tail.resize(count, String::new());
            tail
        })
        .collect();
    (name, values)
}

fn combine(items: &[&Item], scene: &Scene, page: &Page) -> (Vec<Operation>, String) {
    const PADDING: f32 = 30.;
    let first = items[0];
    let parent = first.parent.map_or(&page.id, |i| &scene.items[i].layer.id);
    let mut bounds = first.layer.bounds;
    for item in items {
        bounds = bounds.union(item.layer.bounds);
    }
    bounds.x -= PADDING;
    bounds.y -= PADDING;
    bounds.width = 2.0_f32.mul_add(PADDING, bounds.width);
    bounds.height = 2.0_f32.mul_add(PADDING, bounds.height);
    let group = new_id();
    let (name, paths) = variant_paths(items);
    let mut wrapper = Layer::new(
        &group,
        &name,
        Kind::Board { children: vec![] },
        bounds,
        "#FFFFFF",
    );
    wrapper.fill_opacity = 0.;
    let mut ops = vec![Operation::Insert {
        parent: parent.clone(),
        index: None,
        layer: Arc::new(wrapper),
    }];
    for (item, path) in items.iter().zip(paths) {
        let layer = &item.layer;
        if let Some(definition) = layer.component.definition() {
            let mut next = definition.clone();
            next.variant_group = Some(group.clone());
            next.property_order = next.ordered_properties().map(|(k, _)| k.clone()).collect();
            for (i, value) in path.into_iter().enumerate() {
                let key = if i == 0 {
                    "Вариант".into()
                } else {
                    format!("Свойство {}", i + 1)
                };
                if !next.properties.contains_key(&key) {
                    next.properties.insert(key.clone(), value);
                    next.property_order.push(key);
                }
            }
            ops.push(define(&layer.id, next));
            ops.push(Operation::Reparent {
                id: layer.id.clone(),
                parent: group.clone(),
                index: None,
                x: layer.bounds.x - bounds.x,
                y: layer.bounds.y - bounds.y,
            });
        }
    }
    (ops, group)
}

#[cfg(test)]
mod tests {
    use super::*;
    use etch_core::document::Document;

    #[test]
    fn component_paths_supply_a_common_title_and_one_value_per_segment() {
        let mut page = Page::new("p", "Components");
        for (id, name) in [("a", "Кнопка / S / Off"), ("b", "Кнопка / L / On")] {
            let mut layer = Layer::new(
                id,
                name,
                Kind::Board { children: vec![] },
                etch_core::document::Bounds::new(0., 0., 12., 16.),
                "#777777",
            );
            layer.component = Component::Main(Box::new(Definition {
                id: format!("component-{id}"),
                ..Definition::default()
            }));
            page.layers.push(Arc::new(layer));
        }
        let scene = Scene::new(&page);
        let items = ["a", "b"].map(|id| scene.get(id).expect("layer"));
        let (ops, group) = combine(&items, &scene, &page);
        let doc = Document::new("doc", "Buttons", vec![page])
            .apply(&ops)
            .expect("combine")
            .document;
        assert_eq!(doc.layer(&group).expect("group").name, "Кнопка");
        let def = doc
            .layer("b")
            .expect("main")
            .component
            .definition()
            .expect("definition");
        assert_eq!(
            def.ordered_properties()
                .map(|(_, v)| v.as_str())
                .collect::<Vec<_>>(),
            ["L", "On"]
        );
    }

    #[test]
    fn separate_originals_combine_without_replacing_layers_or_losing_property_order() {
        let doc = crate::studio();
        let page = doc.pages.iter().find(|p| p.id == "sample").expect("sample");
        let scene = Scene::for_document(&doc, page).expect("scene");
        let items = ["a", "b"].map(|id| scene.get(id).expect("layer"));
        let (ops, ids) = independent(&items, &scene, page);
        let created = doc.apply(&ops).expect("create").document;
        let page = created
            .pages
            .iter()
            .find(|p| p.id == "sample")
            .expect("sample");
        let scene = Scene::for_document(&created, page).expect("scene");
        let mains = ids
            .iter()
            .map(|id| scene.get(id).expect("main"))
            .collect::<Vec<_>>();
        let (ops, group) = combine(&mains, &scene, page);
        let combined = created.apply(&ops).expect("combine");
        assert_eq!(
            combined
                .document
                .layer(&group)
                .expect("variants")
                .children()
                .len(),
            2
        );
        let mut edits = Vec::new();
        for id in ids {
            let main = combined.document.layer(&id).expect("main");
            let mut def = main.component.definition().expect("component").clone();
            assert_eq!(def.variant_group.as_ref(), Some(&group));
            Change::Add.apply(&mut def).expect("add");
            Change::Rename("Свойство 2", "Размер".into())
                .apply(&mut def)
                .expect("rename");
            Change::Move(1, 0).apply(&mut def).expect("move");
            edits.push(define(&id, def));
        }
        let edited = combined.document.apply(&edits).expect("edit").document;
        let saved = serde_json::to_vec(&edited).expect("save");
        let reopened: Document = serde_json::from_slice(&saved).expect("reopen");
        for main in reopened.layer(&group).expect("group").children() {
            let mut def = main.component.definition().expect("definition").clone();
            assert_eq!(def.ordered_properties().next().expect("first").0, "Размер");
            Change::Remove("Размер").apply(&mut def).expect("remove");
            assert!(Change::Remove("Вариант").apply(&mut def).is_err());
        }
        assert_eq!(
            combined
                .document
                .revert(&combined.inverse)
                .expect("undo")
                .document
                .pages,
            created.pages
        );
    }
}
