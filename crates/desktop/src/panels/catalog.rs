//! The document filter is independent of the destination of a new document.
use crate::{
    Editor,
    style::{font, slot},
};
use eframe::egui::{self, Align2, Key, Modifiers, Ui, vec2};
use etch_core::protocol::{ProjectLocation, Summary};
use std::collections::{BTreeMap, HashMap};

#[derive(Default, Clone, PartialEq, Eq)]
enum Scope {
    #[default]
    All,
    Drafts,
    Shared,
    Project(String),
}

impl Scope {
    fn accepts(&self, doc: &Summary) -> bool {
        match self {
            Self::All => true,
            Self::Drafts => doc.location == ProjectLocation::Drafts,
            Self::Shared => doc.location == ProjectLocation::Shared,
            Self::Project(id) => {
                doc.project.as_ref() == Some(id)
                    && matches!(doc.location, ProjectLocation::Named(_))
            }
        }
    }
}

struct Row {
    title: String,
    location: String,
    query_name: String,
    query_id: String,
}

struct Index {
    rows: Vec<Row>,
    visible: Vec<usize>,
    choices: Vec<(Scope, String)>,
}

impl Index {
    fn new(editor: &Editor, documents: &[Summary]) -> Self {
        let mut projects = BTreeMap::new();
        if editor.actor.can_edit() {
            projects.clone_from(editor.projects.available());
        }
        let mut drafts = editor.member.is_none() && editor.actor.can_edit();
        let mut shared = false;
        for doc in documents {
            match &doc.location {
                ProjectLocation::Drafts => drafts = true,
                ProjectLocation::Shared => shared = true,
                ProjectLocation::Named(name) => {
                    if let Some(id) = &doc.project {
                        projects.insert(id.clone(), name.clone());
                    }
                }
            }
        }
        disambiguate(&mut projects);
        let title = crate::team::document_titles(documents);
        let rows = documents
            .iter()
            .map(|doc| {
                let location = match &doc.location {
                    ProjectLocation::Drafts => "Черновики".into(),
                    ProjectLocation::Shared => "Общий доступ".into(),
                    ProjectLocation::Named(name) => doc
                        .project
                        .as_ref()
                        .and_then(|id| projects.get(id))
                        .unwrap_or(name)
                        .clone(),
                };
                Row {
                    title: title(doc),
                    location,
                    query_name: doc.name.to_lowercase(),
                    query_id: doc.id.to_ascii_lowercase(),
                }
            })
            .collect();
        let mut choices = vec![(Scope::All, "Все".into())];
        if drafts {
            choices.push((Scope::Drafts, "Черновики".into()));
        }
        if shared {
            choices.push((Scope::Shared, "Общий доступ".into()));
        }
        choices.extend(
            projects
                .into_iter()
                .map(|(id, name)| (Scope::Project(id), name)),
        );
        Self {
            rows,
            visible: vec![],
            choices,
        }
    }

    fn filter(&mut self, documents: &[Summary], query: &str, scope: &Scope) {
        let query = query.trim().to_lowercase();
        self.visible.clear();
        self.visible
            .extend(self.rows.iter().enumerate().filter_map(|(i, row)| {
                (scope.accepts(&documents[i])
                    && (query.is_empty()
                        || row.query_name.contains(&query)
                        || row.query_id.contains(&query)))
                .then_some(i)
            }));
    }
}

fn disambiguate(projects: &mut BTreeMap<String, String>) {
    let mut counts = HashMap::from([
        ("все".to_owned(), 1),
        ("черновики".to_owned(), 1),
        ("общий доступ".to_owned(), 1),
    ]);
    for title in projects.values() {
        *counts.entry(title.to_lowercase()).or_default() += 1;
    }
    for (id, title) in projects {
        if counts[&title.to_lowercase()] > 1 {
            *title = format!("{title} [{id}]");
        }
    }
}

#[derive(Default)]
pub struct Browser {
    query: String,
    scope: Scope,
    index: Option<Index>,
    pub(crate) update: Option<super::LibraryUpdate>,
}

impl Browser {
    pub fn invalidate(&mut self) {
        self.index = None;
    }

    pub(super) fn clear_query(&mut self) -> bool {
        if self.query.is_empty() {
            return false;
        }
        self.query.clear();
        self.invalidate();
        true
    }

    fn filter(&mut self, ui: &mut Ui, editor: &Editor, documents: &[Summary]) -> bool {
        let fresh = self.index.is_none();
        let index = self
            .index
            .get_or_insert_with(|| Index::new(editor, documents));
        let current = index.choices.iter().find(|(scope, _)| scope == &self.scope);
        if current.is_none() {
            self.scope = Scope::All;
        }
        let mut changed = false;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 238.).max(100.);
            let input = ui.add_sized(
                vec2(width, 28.),
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("Название или ID")
                    .id_salt("find-document"),
            );
            input.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Поиск документов")
            });
            if editor.dialog.is_none()
                && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F))
            {
                input.request_focus();
            }
            changed |= input.changed();
            let clear = ui
                .add_enabled(!self.query.is_empty(), egui::Button::new("×"))
                .on_hover_text("Очистить поиск");
            clear.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, clear.enabled(), "Очистить поиск")
            });
            if clear.clicked() {
                self.query.clear();
                changed = true;
                input.request_focus();
            }
            let selected = current.map_or("Все", |(_, label)| label.as_str());
            let response = egui::ComboBox::from_id_salt("project-filter")
                .selected_text(selected)
                .width(ui.available_width())
                .truncate()
                .show_ui(ui, |ui| {
                    for (scope, label) in &index.choices {
                        if ui
                            .add(egui::Button::selectable(*scope == self.scope, label).truncate())
                            .on_hover_text(label)
                            .clicked()
                        {
                            self.scope.clone_from(scope);
                            changed = true;
                            ui.close();
                        }
                    }
                })
                .response;
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Фильтр по проекту")
            });
        });
        if fresh || changed {
            index.filter(documents, &self.query, &self.scope);
        }
        changed
    }

    pub(super) fn show(&mut self, editor: &mut Editor, ui: &mut Ui, documents: &[Summary]) -> bool {
        if let Some(update) = &self.update {
            if update.current(editor, documents) {
                let (apply, cancel) = update.show(editor, ui);
                if apply || cancel {
                    self.update = None;
                }
                return apply;
            }
            self.update = None;
            editor.flash("Версия изменилась. Проверь обновления ещё раз");
        }
        let reset = self.filter(ui, editor, documents);
        let Some(index) = &self.index else {
            return false;
        };
        let count = index.visible.len();
        if count == 0 {
            ui.weak("Нет подходящих документов");
            return false;
        }
        let height = 44.;
        let room = ui.ctx().content_rect().height() - 282.;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("catalog-rows")
            .max_height(ui.available_height().min(room.clamp(130., 380.)));
        if reset {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut close = false;
        scroll.show_rows(ui, height, count, |ui, range| {
            for &i in &index.visible[range] {
                let doc = &documents[i];
                let row = &index.rows[i];
                ui.push_id(&doc.id, |ui| {
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width(), height),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if !editor.view.catalog_only {
                                close |= editor.catalog_library(ui, doc);
                            }
                            if row.open(ui, doc, editor, height) {
                                editor.send(crate::Command::Open(doc.id.clone()));
                                close = true;
                            }
                        },
                    );
                });
            }
        });
        close
    }
}

impl Row {
    fn open(&self, ui: &mut Ui, doc: &Summary, editor: &Editor, height: f32) -> bool {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::click());
        let selected = !editor.view.catalog_only && editor.view.state.document.id == doc.id;
        let palette = editor.colors;
        if selected || response.hovered() {
            ui.painter().rect_filled(
                rect,
                6,
                if selected {
                    palette.highlight
                } else {
                    palette.field
                },
            );
        }
        let text = rect.shrink2(vec2(8., 3.));
        let stats = format!("{} стр.   ·   r{}", doc.pages, doc.revision);
        let p = ui.painter().with_clip_rect(text.intersect(ui.clip_rect()));
        p.text(
            text.left_top(),
            Align2::LEFT_TOP,
            &self.title,
            font(14., false),
            if selected {
                palette.accent
            } else {
                palette.text
            },
        );
        let stats_rect = p.text(
            text.right_bottom(),
            Align2::RIGHT_BOTTOM,
            &stats,
            font(12., false),
            palette.dim,
        );
        let space = slot(
            text,
            0.,
            0.,
            (stats_rect.left() - text.left() - 8.).max(0.),
            text.height(),
        );
        p.with_clip_rect(space.intersect(p.clip_rect())).text(
            text.left_bottom(),
            Align2::LEFT_BOTTOM,
            &self.location,
            font(12., false),
            palette.dim,
        );
        let label = format!("{} · {} · {stats}", self.title, self.location);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        response
            .on_hover_ui(|ui| {
                ui.label(&label);
                ui.weak(&doc.id);
            })
            .clicked()
    }
}
