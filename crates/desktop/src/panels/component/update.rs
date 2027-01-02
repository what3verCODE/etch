//! Одинаковые команды копии в контекстном меню и на вкладке дизайна.
use crate::{After, Editor};
use eframe::egui::{self, Ui};
use etch_core::{
    component::{Attribute, Component},
    document::{Layer, Page},
    edit::Operation,
    scene::{Item, Scene},
};

/// Внешние координаты копии не являются изменением самого компонента.
fn changed(layer: &Layer, root: bool) -> bool {
    let Component::Instance {
        swap_slot,
        overrides,
        ..
    } = &layer.component
    else {
        return false;
    };
    swap_slot.is_some()
        || overrides
            .iter()
            .any(|a| !root || !matches!(a, Attribute::X | Attribute::Y))
        || layer.children().iter().any(|child| changed(child, false))
}

impl Editor {
    /// Набор действий зависит от вложенности копии и наличия переопределений.
    pub(crate) fn component_commands(
        &mut self,
        ui: &mut Ui,
        item: &Item,
        scene: &Scene,
        page: &Page,
    ) {
        let view = std::sync::Arc::clone(&self.view);
        let layer = &item.layer;
        let Some(info) = view.components.definition_for(layer) else {
            return;
        };
        let Some(main) = view.components.mains.get(&info.id) else {
            if self.actor.can_edit()
                && page.library.is_none()
                && let Some(entry) = view
                    .state
                    .document
                    .deleted_components
                    .values()
                    .find(|c| c.layer.component.definition() == Some(info))
                && ui.button("Восстановить основной компонент").clicked()
            {
                self.edit(
                    "Восстановить основной компонент",
                    vec![Operation::RestoreComponent {
                        id: entry.layer.id.clone(),
                    }],
                    After::Stay,
                );
                ui.close();
            }
            return;
        };
        let nested = std::iter::successors(item.parent, |&i| scene.items[i].parent)
            .any(|i| scene.items[i].layer.component.source().is_some());
        let editable = self.actor.can_edit()
            && !item.locked
            && self.pending.is_none()
            && page.library.is_none();
        let touched = changed(layer, true);
        if editable && !nested && ui.button("Отсоединить экземпляр").clicked() {
            self.component_action(scene, page, true);
            ui.close();
        }
        if editable && touched && ui.button("Сбросить переопределения").clicked()
        {
            self.edit(
                "Сбросить переопределения",
                vec![Operation::ResetOverrides {
                    id: layer.id.clone(),
                }],
                After::Stay,
            );
            ui.close();
        }
        if let Some(source) = &info.library
            && let Some(original) = etch_core::library::linked(&view.state.document)
                .find(|link| link.source == *source)
                .and_then(|link| link.original_component(&info.id))
            && ui
                .add_enabled(
                    self.pending.is_none(),
                    egui::Button::new("Открыть исходную библиотеку"),
                )
                .clicked()
        {
            self.send(crate::Command::OpenOriginal {
                document: source.clone(),
                component: original.to_owned(),
            });
            ui.close();
        }
        if ui.button("Показать основной компонент").clicked() {
            self.reveal_source(&main.id);
            ui.close();
        }
        if editable
            && touched
            && !nested
            && !main.locked
            && info.library.is_none()
            && ui.button("Обновить основной компонент").clicked()
        {
            self.edit_at(
                view.state.revision,
                "Обновить основной компонент",
                vec![Operation::UpdateComponent {
                    id: layer.id.clone(),
                }],
                After::Stay,
            );
            ui.close();
        }
    }
}
