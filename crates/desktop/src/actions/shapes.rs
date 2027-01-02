use super::Wrapper;
use crate::Editor;
use eframe::egui::{ComboBox, Key, KeyboardShortcut, Modifiers, Ui};
use etch_core::{
    combination::Combination,
    document::{Kind, Layer, Page},
    edit::{Operation, Properties},
    layout::Sizing,
    scene::Scene,
};

const COMMAND_ALT: Modifiers = Modifiers::COMMAND.plus(Modifiers::ALT);
const MODES: [(Combination, &str, KeyboardShortcut); 6] = [
    (
        Combination::Plain,
        "Группа",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::M),
    ),
    (
        Combination::Mask,
        "Маска",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::M),
    ),
    (
        Combination::Union,
        "Объединение",
        KeyboardShortcut::new(COMMAND_ALT, Key::U),
    ),
    (
        Combination::Difference,
        "Вычитание",
        KeyboardShortcut::new(COMMAND_ALT, Key::D),
    ),
    (
        Combination::Intersection,
        "Пересечение",
        KeyboardShortcut::new(COMMAND_ALT, Key::I),
    ),
    (
        Combination::Exclude,
        "Исключение",
        KeyboardShortcut::new(COMMAND_ALT, Key::E),
    ),
];

pub fn name(mode: Combination) -> &'static str {
    MODES
        .iter()
        .find(|(value, _, _)| *value == mode)
        .map_or("Группа", |(_, label, _)| label)
}

/// A child leaving a managed layout loses the space allocated by its parent.
pub fn freeze_fill(layer: &Layer) -> Option<Operation> {
    let width = (layer.item.width == Sizing::Fill).then_some(layer.bounds.width);
    let height = (layer.item.height == Sizing::Fill).then_some(layer.bounds.height);
    (width.is_some() || height.is_some()).then(|| {
        Operation::set(
            layer.id.clone(),
            Properties {
                width,
                height,
                ..Properties::default()
            },
        )
    })
}

pub fn copy_paint(group: &mut Layer, source: &Layer) {
    group.fill.clone_from(&source.fill);
    group.fill_opacity = source.fill_opacity;
    group.gradient.clone_from(&source.gradient);
    group.additional_fills.clone_from(&source.additional_fills);
    group.stroke.clone_from(&source.stroke);
    group
        .additional_strokes
        .clone_from(&source.additional_strokes);
}

pub fn style<'a>(mode: Combination, bottom: &'a Layer, top: &'a Layer) -> &'a Layer {
    if mode == Combination::Difference {
        bottom
    } else {
        top
    }
}

impl Editor {
    pub(super) fn combine(&mut self, scene: &Scene, page: &Page, mode: Combination) {
        if let Some(item) = self.selected(scene)
            && matches!(item.layer.kind, Kind::Group { .. })
        {
            self.group_mode(&item.layer, mode);
        } else if !mode.is_plain() {
            if self.canvas.roots(scene).len() < 2 {
                self.flash("Выбери хотя бы две фигуры");
                return;
            }
            self.wrap_layers(scene, page, Wrapper::Group(mode));
        }
    }

    fn group_mode(&mut self, layer: &Layer, mode: Combination) {
        if layer.combination == mode {
            return;
        }
        let mut fields = Properties {
            combination: Some(mode),
            ..Properties::default()
        };
        if mode.is_boolean()
            && !layer.combination.is_boolean()
            && let (Some(first), Some(last)) = (layer.children().first(), layer.children().last())
        {
            let source = style(mode, first, last);
            fields.fill = Some(source.fill.clone());
            fields.fill_opacity = Some(source.fill_opacity);
            fields.stroke = Some(source.stroke.clone());
            fields.additional_strokes = Some(source.additional_strokes.clone());
            fields.gradient = Some(source.gradient.clone());
            fields.additional_fills = Some(source.additional_fills.clone());
        }
        self.set(&layer.id, fields);
    }

    /// Команда на панели свойств и в контекстном меню преобразует верхние выбранные слои одной правкой.
    pub(crate) fn flatten_button(&mut self, ui: &mut Ui, scene: &Scene, menu: bool) {
        if self.canvas.path.is_some()
            || self.canvas.selection.is_empty()
            || !self.canvas.selection.iter().all(|id| {
                let Some(item) = scene.get(id) else {
                    return false;
                };
                !item.locked
                    && item.layer.can_flatten()
                    && (!menu
                        || self.canvas.selection.len() == 1
                        || !matches!(item.layer.kind, Kind::Path { .. }))
            })
        {
            return;
        }
        if ui.button("Flatten").clicked() {
            let operations = self
                .canvas
                .roots(scene)
                .into_iter()
                .map(|id| Operation::Flatten { id })
                .collect();
            self.edit("Flatten", operations, crate::After::Stay);
            if menu {
                ui.close();
            }
        }
    }

    pub(crate) fn group_picker(&mut self, ui: &mut Ui, layer: &Layer) {
        ComboBox::from_id_salt(("combination", &layer.id))
            .selected_text(name(layer.combination))
            .show_ui(ui, |ui| {
                for (mode, command, _) in MODES {
                    if ui
                        .selectable_label(mode == layer.combination, command)
                        .clicked()
                    {
                        self.group_mode(layer, mode);
                    }
                }
            });
    }

    pub(crate) fn combination_menu(&mut self, ui: &mut Ui, scene: &Scene, page: &Page) {
        let current = self.selected(scene).map(|item| item.layer.combination);
        if self.canvas.selection.len() < 2
            && !self
                .selected(scene)
                .is_some_and(|item| matches!(item.layer.kind, Kind::Group { .. }))
        {
            return;
        }
        ui.menu_button("Операции с фигурами", |ui| {
            for (mode, command, shortcut) in MODES {
                if mode.is_plain() && current.is_none_or(|value| value.is_plain()) {
                    continue;
                }
                let label = if mode.is_plain() {
                    "Снять операцию"
                } else {
                    command
                };
                let shortcut = crate::style::shortcut(ui, shortcut.modifiers, shortcut.logical_key);
                if ui
                    .selectable_label(current == Some(mode), format!("{label}    {shortcut}"))
                    .clicked()
                {
                    self.combine(scene, page, mode);
                    ui.close();
                }
            }
        });
    }
}
