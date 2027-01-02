mod index;
mod swap;
pub(super) use swap::SwapPicker;

use crate::{
    After, Editor,
    style::{self, Icon, row, slot},
};
use eframe::egui::{self, Key, Ui, vec2};
use etch_core::{
    document::{Kind, NamedColor, new_id},
    edit::{Operation, Properties},
    scene::Scene,
};
use index::Index;
use std::{collections::BTreeSet, sync::Arc};

const HEIGHT: f32 = 28.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Group {
    Components,
    Typography,
    Tokens,
    Colors,
}

impl Group {
    const ALL: [Self; 4] = [
        Self::Components,
        Self::Typography,
        Self::Tokens,
        Self::Colors,
    ];

    const fn title(self) -> &'static str {
        match self {
            Self::Components => "Компоненты",
            Self::Typography => "Типографика",
            Self::Tokens => "Токены",
            Self::Colors => "Цвета страницы",
        }
    }
}

#[derive(Clone, Copy)]
enum Row {
    Heading(Group, usize),
    Asset(Group, usize),
    Folder(usize),
}

#[derive(Default)]
pub struct Assets {
    pub drag: Option<crate::viewport::ComponentDrag>,
    query: String,
    color_edit: Option<(String, NamedColor, u64)>,
    category: Option<Group>,
    collapsed: BTreeSet<Group>,
    closed_paths: BTreeSet<String>,
    focus: bool,
    index: Index,
    rows: Vec<Row>,
}

impl Assets {
    pub const fn focus(&mut self) {
        self.focus = true;
    }

    fn filter(&mut self, ui: &mut Ui, editor: &mut Editor) -> bool {
        let id = ui.make_persistent_id(("asset-search", &editor.view.state.document.id));
        let before = self.category;
        let mut changed = false;
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .id(id)
                    .desired_width(ui.available_width() - 34.)
                    .hint_text("Поиск ресурсов"),
            );
            field.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Поиск ресурсов")
            });
            if std::mem::take(&mut self.focus) {
                field.request_focus();
            }
            editor.switch_search_panel(&field);
            changed = field.changed();
            if !self.query.is_empty() {
                let clear = ui.button("×");
                clear.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, "Очистить поиск ресурсов")
                });
                if clear.on_hover_text("Очистить поиск").clicked()
                    || field.lost_focus() && ui.input(|input| input.key_pressed(Key::Escape))
                {
                    self.query.clear();
                    changed = true;
                }
            }
        });
        let name = self.category.map_or("Все ресурсы", Group::title);
        let response = egui::ComboBox::from_id_salt("asset-kind")
            .width(ui.available_width())
            .selected_text(name)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.category, None, "Все ресурсы");
                for category in Group::ALL {
                    ui.selectable_value(&mut self.category, Some(category), category.title());
                }
            })
            .response;
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Категория ресурсов")
        });
        changed || before != self.category
    }

    fn filtered(&self) -> bool {
        self.category.is_some() || !self.query.trim().is_empty()
    }

    fn rebuild(&mut self) {
        self.rows.clear();
        let query = self.query.trim().to_lowercase();
        for group in Group::ALL {
            if self.category.is_some_and(|active| active != group) {
                continue;
            }
            let start = self.rows.len();
            let total = self.index.count(group);
            if total == 0 && (group != Group::Typography || !query.is_empty()) {
                continue;
            }
            self.rows.push(Row::Heading(group, total));
            if !self.filtered() && self.collapsed.contains(&group) {
                continue;
            }
            let mut last = "";
            let mut count = 0;
            for i in (0..total).filter(|&i| self.index.matches(group, i, &query)) {
                count += 1;
                if group == Group::Components && query.is_empty() {
                    let path = self.index.entries(group)[i].folder.as_str();
                    if !path.is_empty() && path != last {
                        self.rows.push(Row::Folder(i));
                    }
                    last = path;
                    if self.closed_paths.contains(path) {
                        continue;
                    }
                }
                self.rows.push(Row::Asset(group, i));
            }
            if count == 0 && !query.is_empty() {
                self.rows.pop();
            } else {
                self.rows[start] = Row::Heading(group, count);
            }
        }
    }

    fn heading(
        &self,
        ui: &mut Ui,
        group: Group,
        count: usize,
        editor: &mut Editor,
        scene: &Scene,
    ) -> bool {
        let title = format!("{} · {count}", group.title());
        let mut clicked = false;
        if self.filtered() {
            ui.label(egui::RichText::new(title).strong());
        } else {
            let icon = if self.collapsed.contains(&group) {
                Icon::Right
            } else {
                Icon::Down
            };
            let (area, _) = ui.allocate_exact_size(vec2(14., 18.), egui::Sense::hover());
            icon.draw(ui.painter(), area, editor.colors.dim);
            let button =
                ui.add(egui::Button::new(egui::RichText::new(title).strong()).frame(false));
            clicked = button.clicked()
                || ui
                    .interact(area, button.id.with("arrow"), egui::Sense::click())
                    .clicked();
        }
        if group == Group::Typography {
            editor.create_typography(ui, scene);
        }
        clicked
    }

    fn color_fields(&mut self, ui: &mut Ui, editor: &mut Editor, editable: bool) {
        if let Some((id, paint, base)) = &mut self.color_edit {
            ui.text_edit_singleline(&mut paint.name);
            ui.text_edit_singleline(&mut paint.color);
            ui.add(egui::Slider::new(&mut paint.opacity, 0.0..=1.0).text("Непрозрачность"));
            if ui
                .add_enabled(editable, egui::Button::new("Сохранить"))
                .clicked()
            {
                editor.edit_at(
                    *base,
                    "Сохранить цвет",
                    vec![Operation::SetColor {
                        id: id.clone(),
                        color: Some(paint.clone()),
                    }],
                    After::Stay,
                );
                self.color_edit = None;
            } else if ui.button("Отмена").clicked() {
                self.color_edit = None;
            }
        }
    }

    fn named_colors(&mut self, ui: &mut Ui, editor: &mut Editor, scene: &Scene) {
        let view = Arc::clone(&editor.view);
        let doc = &view.state.document;
        let editable = editor.actor.can_edit()
            && editor.pending.is_none()
            && doc.pages[editor.page].library.is_none();
        let selection = editor.canvas.root_items(scene).next();
        self.color_fields(ui, editor, editable);
        if doc.colors.is_empty() {
            return;
        }
        let query = self.query.to_lowercase();
        egui::ScrollArea::vertical()
            .id_salt("named-colors")
            .max_height(150.)
            .show(ui, |ui| {
                for (id, paint) in doc
                    .colors
                    .iter()
                    .filter(|(_, p)| p.name.to_lowercase().contains(&query))
                {
                    ui.push_id(id, |ui| {
                        let library = doc.pages.iter().find(|page| {
                            page.library
                                .as_ref()
                                .is_some_and(|link| link.contains_color(id))
                        });
                        let label = library.map_or_else(
                            || paint.name.clone(),
                            |p| format!("{} / {}", p.name, paint.name),
                        );
                        let response = ui
                            .horizontal(|ui| {
                                ui.colored_label(style::color(&paint.color), "■");
                                ui.selectable_label(
                                    selection.is_some_and(|item| item.layer.fill_color_ref == *id),
                                    &label,
                                )
                            })
                            .inner;
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                response.enabled(),
                                format!("Образец {label}"),
                            )
                        });
                        if response.clicked() && editable && selection.is_some() {
                            let ops = editor
                                .canvas
                                .roots(scene)
                                .into_iter()
                                .map(|layer| {
                                    Operation::set(
                                        layer,
                                        Properties {
                                            fill_color_ref: Some(id.clone()),
                                            ..Properties::default()
                                        },
                                    )
                                })
                                .collect();
                            editor.edit("Применить цвет", ops, After::Stay);
                        }
                        response.context_menu(|ui| {
                            if ui
                                .add_enabled(
                                    editable && library.is_none(),
                                    egui::Button::new("Изменить"),
                                )
                                .clicked()
                            {
                                self.color_edit =
                                    Some((id.clone(), paint.clone(), view.state.revision));
                                ui.close();
                            }
                        });
                    });
                }
            });
    }

    fn folder_button(&self, ui: &mut Ui, i: usize) -> Option<String> {
        let path = &self.index.entries(Group::Components)[i].folder;
        let arrow = if self.closed_paths.contains(path) {
            "▸"
        } else {
            "▾"
        };
        ui.button(format!("{arrow} {path}"))
            .clicked()
            .then(|| path.clone())
    }

    fn show(&mut self, ui: &mut Ui, editor: &mut Editor) {
        let view = Arc::clone(&editor.view);
        let document = &view.state.document;
        let reset = self.filter(ui, editor);
        editor.theme_picker(ui);
        let page = editor.page;
        let scene = &view.scenes[page];
        let colors = self.category.is_none_or(|group| group == Group::Colors);
        if self.index.refresh(&view, colors.then_some(scene)) || reset {
            self.rebuild();
        }
        if !self.filtered() {
            editor.library_assets(ui, &self.index.libraries);
            if editor.page != page {
                ui.ctx().request_repaint();
                return;
            }
        }
        if colors {
            self.named_colors(ui, editor, scene);
        }
        if self.rows.is_empty() && (!colors || document.colors.is_empty()) {
            ui.weak("Ресурсы не найдены");
            return;
        }
        let editable = editor.actor.can_edit()
            && editor.pending.is_none()
            && document.pages[editor.page].library.is_none();
        let enabled = editable && editor.canvas.root_items(scene).next().is_some();
        let text = enabled
            && editor
                .canvas
                .root_items(scene)
                .any(|item| matches!(item.layer.kind, Kind::Text { .. }));
        let mut list = egui::ScrollArea::vertical().id_salt(("assets", &document.id));
        if reset {
            list = list.vertical_scroll_offset(0.);
        }
        let mut toggle = None;
        let mut folder = None;
        list.show_rows(ui, HEIGHT, self.rows.len(), |ui, range| {
            for entry in &self.rows[range] {
                let area = row(ui, HEIGHT);
                let mut ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(area)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                match *entry {
                    Row::Folder(i) => {
                        if let Some(path) = self.folder_button(&mut ui, i) {
                            folder = Some(path);
                        }
                    }
                    Row::Heading(group, count) => {
                        if group == Group::Colors
                            && enabled
                            && let Some(item) = editor.canvas.root_items(scene).next()
                            && let Some(edit) = new_color(&mut ui, &item.layer, view.state.revision)
                        {
                            self.color_edit = Some(edit);
                        }
                        if self.heading(&mut ui, group, count, editor, scene) {
                            toggle = Some(group);
                        }
                    }
                    Row::Asset(Group::Colors, n) => {
                        let fill = &self.index.fills[n];
                        ui.push_id((Group::Colors, fill), |ui| {
                            editor.asset_color(ui, scene, fill, enabled);
                        });
                    }
                    Row::Asset(group, n) => {
                        let item = &self.index.entries(group)[n];
                        ui.push_id((group, &item.id), |ui| match group {
                            Group::Components => {
                                editor.component_asset(ui, &item.id, &item.title, &mut self.drag);
                            }
                            Group::Typography => editor.typography_asset(
                                ui,
                                scene,
                                &item.id,
                                &item.title,
                                self.index.linked.contains(&item.id),
                                text,
                            ),
                            Group::Tokens => editor.token_asset(ui, scene, &item.id, enabled),
                            Group::Colors => (),
                        });
                    }
                }
            }
        });
        self.toggle(folder, toggle);
    }

    fn toggle(&mut self, folder: Option<String>, toggle: Option<Group>) {
        if let Some(path) = folder {
            if !self.closed_paths.remove(&path) {
                self.closed_paths.insert(path);
            }
            self.rebuild();
        }
        if let Some(group) = toggle {
            if !self.collapsed.remove(&group) {
                self.collapsed.insert(group);
            }
            self.rebuild();
        }
    }
}

fn new_color(
    ui: &mut Ui,
    layer: &etch_core::document::Layer,
    revision: u64,
) -> Option<(String, NamedColor, u64)> {
    let create = ui.small_button("+");
    create.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, "Создать цвет из заливки")
    });
    create
        .on_hover_text("Создать цвет из заливки")
        .clicked()
        .then(|| {
            (
                new_id(),
                NamedColor {
                    name: layer.fill.clone(),
                    color: layer.fill.clone(),
                    opacity: layer.fill_opacity,
                },
                revision,
            )
        })
}

impl Editor {
    pub(super) fn assets(&mut self, ui: &mut Ui) {
        let mut assets = std::mem::take(&mut self.assets);
        assets.show(ui, self);
        self.assets = assets;
    }

    fn asset_color(&mut self, ui: &mut Ui, scene: &Scene, fill: &str, enabled: bool) {
        let area = ui.available_rect_before_wrap();
        let response = ui.add_enabled(
            enabled,
            egui::Button::new(fill).frame(false).min_size(area.size()),
        );
        ui.painter()
            .rect_filled(slot(area, 0., 2., 22., 22.), 5, style::color(fill));
        if response.clicked() {
            if self.apply_text_asset(
                ui.ctx(),
                scene,
                crate::text_edit::Change::Paint {
                    color: Some(fill.into()),
                    gradient: Some(etch_core::gradient::Gradient::None),
                    opacity: None,
                },
            ) {
                return;
            }
            let operations = self
                .canvas
                .roots(scene)
                .into_iter()
                .map(|id| {
                    Operation::set(
                        id,
                        Properties {
                            fill: Some(fill.into()),
                            ..Properties::default()
                        },
                    )
                })
                .collect();
            self.edit("Изменить цвет", operations, After::Stay);
        }
    }
}
