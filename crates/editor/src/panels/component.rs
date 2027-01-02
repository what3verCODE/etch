mod update;
mod variants;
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
    for (_, value) in definition.ordered_properties() {
        name.to_mut().push_str(" · ");
        name.to_mut().push_str(value);
    }
    name
}

fn binary<'a>(
    options: &std::collections::BTreeMap<&str, &'a Definition>,
) -> Option<(&'a Definition, &'a Definition)> {
    if options.len() != 2 {
        return None;
    }
    let mut pairs = options.iter();
    let (a, first) = pairs.next()?;
    let (b, second) = pairs.next()?;
    match (
        a.trim().to_ascii_lowercase().as_str(),
        b.trim().to_ascii_lowercase().as_str(),
    ) {
        ("on", "off") | ("yes", "no") | ("true", "false") => Some((first, second)),
        ("off", "on") | ("no", "yes") | ("false", "true") => Some((second, first)),
        _ => None,
    }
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
        let mut copy = duplicate(&item.layer);
        let next = Arc::make_mut(&mut copy);
        let Component::Main(variant) = &mut next.component else {
            return;
        };
        variant.variant_group = Some(group);
        let key = variant
            .ordered_properties()
            .last()
            .map_or_else(|| "Вариант".to_owned(), |(k, _)| k.clone());
        let mut number = count + 1;
        while self
            .view
            .components
            .mains
            .values()
            .filter_map(|m| m.component.definition())
            .any(|d| {
                d.variant_group == variant.variant_group
                    && d.properties.get(&key) == Some(&number.to_string())
            })
        {
            number += 1;
        }
        variant.properties.insert(key, number.to_string());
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
        self.place_component(view.state.revision, component, parent, None, origin);
    }

    pub(crate) fn reveal_original(&mut self, component: &str) {
        let view = Arc::clone(&self.view);
        if let Some(main) = view.components.mains.get(component) {
            self.reveal_source(&main.id);
        } else {
            self.flash("В этой версии библиотеки нет оригинала");
        }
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
        if editable && definition.library.is_none() {
            source.context_menu(|ui| {
                if ui.button("Дублировать компонент").clicked() {
                    self.duplicate_main(main);
                    ui.close();
                }
            });
        }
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

    /// Переключение доступно по полному имени и любому свойству варианта.
    fn variant_controls(&mut self, ui: &mut Ui, item: &Item, info: &Definition) {
        let layer = &item.layer;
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
        let action = egui::ComboBox::from_id_salt(("variant", &layer.id))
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
            })
            .response;
        action.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::ComboBox, action.enabled(), "Вариант компонента")
        });
        for (key, value) in info.ordered_properties() {
            let options = view.components.variant_options(info, key);
            if let Some((on, off)) = binary(&options) {
                let mut enabled = on.id == info.id;
                if ui.checkbox(&mut enabled, key).changed() {
                    next = Some(if enabled { &on.id } else { &off.id });
                }
            } else if info.properties.len() > 1 {
                ui.horizontal(|ui| {
                    ui.label(key);
                    egui::ComboBox::from_id_salt(("variant", &layer.id, key))
                        .width(ui.available_width())
                        .selected_text(value)
                        .show_ui(ui, |ui| {
                            for (name, variant) in options {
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

    /// На текущей копии остаются доступны те же команды и во время поиска замены.
    pub(super) fn component_menu(&mut self, ui: &mut Ui, item: &Item, scene: &Scene, page: &Page) {
        let menu = ui.menu_button("⋮", |ui| self.component_commands(ui, item, scene, page));
        menu.response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Меню компонента"));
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
                self.definition_fields(ui, layer, definition);
            }
            Component::Instance { .. } => {
                let Some(info) = view.components.definition_for(layer) else {
                    return;
                };
                ui.horizontal(|ui| {
                    ui.colored_label(self.colors.accent, "КОМПОНЕНТ");
                    ui.weak("Копия");
                });
                ui.horizontal(|ui| {
                    self.swap_button(ui, &[item]);
                    self.component_menu(ui, item, scene, page);
                });
                self.variant_controls(ui, item, info);
            }
        }
        ui.separator();
    }
}
