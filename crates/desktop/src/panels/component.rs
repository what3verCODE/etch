use crate::{After, Editor, Library, Zoom, actions::duplicate};
use eframe::egui::{self, Ui};
use etch_core::{
    component::{Component, Definition},
    document::{Kind, Layer, Page, new_id},
    edit::{Operation, Properties},
    scene::{Item, Scene},
};
use std::{borrow::Cow, sync::Arc};

pub(super) fn title(layer: &Layer, definition: &Definition) -> String {
    let name = caption(layer, definition);
    if definition.path.is_empty() {
        name.into_owned()
    } else {
        format!("{} / {name}", definition.path)
    }
}

fn caption<'a>(layer: &'a Layer, definition: &Definition) -> Cow<'a, str> {
    let mut name = Cow::Borrowed(layer.name.as_str());
    for value in definition.properties.values() {
        name.to_mut().push_str(" · ");
        name.to_mut().push_str(value);
    }
    name
}

fn define(id: &str, definition: Definition) -> Operation {
    Operation::set(
        id.into(),
        Properties {
            component: Some(Component::Main(Box::new(definition))),
            ..Properties::default()
        },
    )
}

impl Editor {
    pub(crate) fn component_action(&mut self, scene: &Scene, page: &Page, detach: bool) {
        if !self.actor.can_edit() {
            return;
        }
        let Some(item) = self.selected(scene) else {
            if !detach {
                self.wrap_component(scene, page);
            }
            return;
        };
        let layer = &item.layer;
        match (&layer.component, detach) {
            (Component::Instance { .. }, true) => {
                self.edit(
                    "Отвязать экземпляр",
                    vec![Operation::DetachInstance {
                        id: layer.id.clone(),
                    }],
                    After::Stay,
                );
            }
            (_, true) => self.flash("Выбери экземпляр компонента"),
            (Component::Main(definition), false) => self.add_variant(item, definition, scene, page),
            (Component::Instance { .. }, false) => {
                self.flash("Для нового варианта выбери оригинал");
            }
            (Component::None, false)
                if matches!(layer.kind, Kind::Board { .. } | Kind::Group { .. }) =>
            {
                let definition = Definition {
                    id: new_id(),
                    ..Definition::default()
                };
                self.edit(
                    "Создать компонент",
                    vec![define(&layer.id, definition)],
                    After::Stay,
                );
            }
            (Component::None, false) => self.wrap_component(scene, page),
        }
    }

    fn add_variant(&mut self, item: &Item, definition: &Definition, scene: &Scene, page: &Page) {
        let mut operations = Vec::new();
        let mut base = definition.clone();
        let group = base.variant_group.get_or_insert_with(new_id).clone();
        if definition.variant_group.is_none() {
            base.properties.insert("Вариант".into(), "1".into());
            operations.push(define(&item.layer.id, base));
        }
        let count = self
            .view
            .components
            .mains
            .values()
            .filter(|main| {
                main.component
                    .definition()
                    .is_some_and(|d| d.variant_group.as_ref() == Some(&group))
            })
            .count()
            .max(1);
        let mut copy = duplicate(&item.layer, true);
        let next = Arc::make_mut(&mut copy);
        let Component::Main(variant) = &mut next.component else {
            return;
        };
        variant.variant_group = Some(group);
        variant
            .properties
            .insert("Вариант".into(), (count + 1).to_string());
        next.bounds.x = item.layer.bounds.x + item.layer.bounds.width + 32.;
        next.bounds.y = item.layer.bounds.y;
        let id = next.id.clone();
        let parent = item.parent.map_or(&page.id, |i| &scene.items[i].layer.id);
        operations.push(Operation::Insert {
            parent: parent.clone(),
            index: Some(item.index + 1),
            layer: copy,
        });
        self.edit("Новый вариант", operations, After::Select(vec![id]));
    }

    fn insert_component(&mut self, component: &str, layer: &Layer) {
        let Some(area) = self.viewport else { return };
        let (x, y) = self.canvas.world(area, area.center());
        let view = Arc::clone(&self.view);
        let parent = &view.state.document.pages[self.page].id;
        let bounds = view.template_bounds(layer);
        let origin = (
            (x - bounds.width / 2.).round(),
            (y - bounds.height / 2.).round(),
        );
        self.place_component(view.state.revision, component, parent, origin);
    }

    fn reveal_source(&mut self, id: &str) {
        let view = Arc::clone(&self.view);
        if let Some(page) = view.state.document.page_for(id) {
            self.go_to(&page.id);
            self.canvas.select(id, false);
            self.library = Library::Layers;
            self.zoom = Some(Zoom::Selected);
            self.layers.stop_search();
            self.layers
                .follow(&view.scenes[self.page], &self.canvas.selection);
            self.update_rows();
        }
    }

    pub(super) fn component_asset(
        &mut self,
        ui: &mut Ui,
        id: &str,
        name: &str,
        drag: &mut Option<crate::viewport::ComponentDrag>,
    ) {
        let view = Arc::clone(&self.view);
        let Some(main) = view.components.mains.get(id) else {
            return;
        };
        let page = &view.state.document.pages[self.page];
        let editable = self.actor.can_edit() && page.library.is_none();
        if editable {
            let insert = ui.add_enabled(self.pending.is_none(), egui::Button::new("+"));
            insert.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    insert.enabled(),
                    format!("Вставить {name}"),
                )
            });
            if insert
                .on_hover_text(format!("Вставить экземпляр\n{name}"))
                .clicked()
            {
                self.insert_component(id, main);
            }
        }
        let Some(definition) = main.component.definition() else {
            return;
        };
        let title = caption(main, definition);
        let draggable = editable
            && self.pending.is_none()
            && self.canvas.path.is_none()
            && self.inline.is_none()
            && self.canvas.gesture.is_none()
            && self.connection.is_none();
        let sense = if draggable {
            egui::Sense::click_and_drag()
        } else {
            egui::Sense::click()
        };
        let source = ui.add(
            egui::Button::new(title.as_ref())
                .frame(false)
                .truncate()
                .sense(sense),
        );
        source.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                source.enabled(),
                format!("Оригинал {name}"),
            )
        });
        let tip = if draggable {
            if source.is_pointer_button_down_on()
                && ui.input(|input| input.pointer.primary_pressed())
            {
                *drag = Some(crate::viewport::ComponentDrag::new(&view, page, id, main));
            }
            if source.drag_started_by(egui::PointerButton::Primary)
                && let Some(start) = drag
            {
                start.moving = true;
            }
            "Перетащи на холст, чтобы вставить экземпляр. Нажми для перехода к оригиналу"
        } else {
            "Перейти к оригиналу"
        };
        if source.on_hover_text(format!("{tip}\n{name}")).clicked() {
            let press = drag.take();
            if !draggable || crate::viewport::ComponentDrag::can_open(press.as_ref(), ui, &view, id)
            {
                self.reveal_source(&main.id);
            }
        }
    }

    fn variant_controls(&mut self, ui: &mut Ui, layer: &Layer, info: &Definition) {
        let Some(group) = &info.variant_group else {
            return;
        };
        let view = Arc::clone(&self.view);
        let selected = view
            .components
            .mains
            .get(&info.id)
            .map_or_else(|| layer.name.clone(), |main| title(main, info));
        let mut next = None;
        egui::ComboBox::from_id_salt(("variant", &layer.id))
            .width(ui.available_width())
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (id, other) in &view.components.mains {
                    if let Some(definition) = other.component.definition()
                        && definition.variant_group.as_ref() == Some(group)
                        && definition.library == info.library
                        && ui
                            .selectable_label(id == &info.id, title(other, definition))
                            .clicked()
                    {
                        next = Some(id);
                    }
                }
            });
        if info.properties.len() > 1 {
            for (key, value) in &info.properties {
                ui.horizontal(|ui| {
                    ui.label(key);
                    egui::ComboBox::from_id_salt(("variant", &layer.id, key))
                        .width(ui.available_width())
                        .selected_text(value)
                        .show_ui(ui, |ui| {
                            for (name, variant) in view.components.variant_options(info, key) {
                                if ui.selectable_label(name == value, name).clicked() {
                                    next = Some(&variant.id);
                                }
                            }
                        });
                });
            }
        }
        if let Some(id) = next
            && id != &info.id
        {
            self.edit(
                "Сменить вариант",
                vec![Operation::SwapComponent {
                    id: layer.id.clone(),
                    component: id.clone(),
                }],
                After::Stay,
            );
        }
    }

    pub(super) fn component_controls(&mut self, ui: &mut Ui, item: &Item, scene: &Scene) {
        let view = Arc::clone(&self.view);
        let layer = &item.layer;
        let page = &view.state.document.pages[self.page];
        match &layer.component {
            Component::None => return,
            Component::Main(definition) => {
                ui.colored_label(self.colors.accent, "КОМПОНЕНТ");
                ui.horizontal(|ui| {
                    if ui.button("Экземпляр").clicked() {
                        self.insert_component(&definition.id, layer);
                    }
                    if ui.button("+ Вариант").clicked() {
                        self.add_variant(item, definition, scene, page);
                    }
                });
                for (key, value) in &definition.properties {
                    ui.horizontal(|ui| {
                        ui.label(key);
                        if let Some((base, new_value)) =
                            self.inspector
                                .field(ui, (&layer.id, key), value, view.state.revision)
                        {
                            let mut next = definition.as_ref().clone();
                            next.properties.insert(key.clone(), new_value);
                            self.edit_at(
                                base,
                                "Название варианта",
                                vec![define(&layer.id, next)],
                                After::Stay,
                            );
                        }
                    });
                }
            }
            Component::Instance {
                source, overrides, ..
            } => {
                ui.colored_label(
                    self.colors.accent,
                    format!("ЭКЗЕМПЛЯР    ·    {}", overrides.len()),
                );
                if let Some(info) = view.components.definition_for(layer) {
                    self.variant_controls(ui, layer, info);
                }
                ui.horizontal(|ui| {
                    if ui.button("Оригинал").clicked() {
                        self.reveal_source(source);
                    }
                    if ui.button("Сбросить").clicked() {
                        self.edit(
                            "Сбросить изменения",
                            vec![Operation::ResetOverrides {
                                id: layer.id.clone(),
                            }],
                            After::Stay,
                        );
                    }
                    if ui.button("Отвязать").clicked() {
                        self.component_action(scene, page, true);
                    }
                });
            }
        }
        ui.separator();
    }
}
