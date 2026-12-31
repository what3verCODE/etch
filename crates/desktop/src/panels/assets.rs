mod index;

use crate::{
    After, Editor,
    style::{self, Icon, row, slot},
};
use eframe::egui::{self, Key, Ui, vec2};
use etch_core::{
    document::Kind,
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
}

#[derive(Default)]
pub struct Assets {
    pub drag: Option<crate::viewport::ComponentDrag>,
    query: String,
    category: Option<Group>,
    collapsed: BTreeSet<Group>,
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
            self.rows.extend(
                (0..total)
                    .filter(|&i| self.index.matches(group, i, &query))
                    .map(|i| Row::Asset(group, i)),
            );
            let count = self.rows.len() - start - 1;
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
        if self.rows.is_empty() {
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
        list.show_rows(ui, HEIGHT, self.rows.len(), |ui, range| {
            for entry in &self.rows[range] {
                let area = row(ui, HEIGHT);
                let mut ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(area)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                match *entry {
                    Row::Heading(group, count) => {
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
        if let Some(group) = toggle {
            if !self.collapsed.remove(&group) {
                self.collapsed.insert(group);
            }
            self.rebuild();
        }
    }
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
