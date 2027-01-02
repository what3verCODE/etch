//! A replacement is prepared once on demand and confirmed against the same revision.
mod mapping;
mod plan;

use super::search::Scope;
use crate::{After, Editor, style::slot};
use eframe::egui::{self, Key, Rect, Ui};
use etch_core::{document::Page, scene::Scene};
use plan::Plan;

#[derive(Default)]
pub(super) struct Form {
    input: String,
    review: Option<Plan>,
}

impl Form {
    pub(super) fn cancel_review(&mut self) -> bool {
        self.review.take().is_some()
    }

    pub(super) fn show(
        &mut self,
        editor: &mut Editor,
        ui: &mut Ui,
        row: Rect,
        page: &Page,
        scene: &Scene,
    ) -> f32 {
        if self.review.as_ref().is_some_and(|plan| {
            plan.page != page.id
                || plan.base != editor.view.state.revision
                || plan.selected.as_ref().is_some_and(|id| {
                    editor.canvas.selection.as_slice() != std::slice::from_ref(id)
                })
        }) {
            self.review = None;
            editor.flash("Макет или выделение изменились. Проверь замену заново.");
        }
        let id = ui.make_persistent_id("layer-replacement");
        let field = ui.place(
            row,
            egui::TextEdit::singleline(&mut self.input)
                .id(id)
                .hint_text("Заменить на…")
                .desired_width(f32::INFINITY),
        );
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Заменить на"));
        if field.changed() {
            self.review = None;
        }
        if field.lost_focus()
            && ui.input(|input| input.key_pressed(Key::Escape))
            && !self.cancel_review()
        {
            editor.close_layer_search();
            return 0.;
        }
        let scope = editor.layers.scope;
        editor.search_scope(ui, slot(row, 0., 32., row.width(), 28.));
        if scope != editor.layers.scope {
            self.review = None;
        }
        if editor.layers.query.is_empty() || editor.layers.rows.is_empty() {
            return 64.;
        }
        let area = slot(row, 0., 64., row.width(), 28.);
        if let Some(plan) = &self.review {
            let extra = plan.summary(
                ui,
                area,
                editor.layers.scope,
                !editor.layers.filters.is_empty(),
            );
            let area = slot(area, 0., extra, area.width(), 28.);
            if let Some(confirm) = choice(ui, area, ["Применить", "Отмена"])
                && let Some(plan) = self.review.take()
                && confirm
            {
                let label = match editor.layers.scope {
                    Scope::Names => "Заменить имена слоёв",
                    Scope::Text => "Заменить текст",
                };
                editor.edit_at(plan.base, label, plan.operations, After::Stay);
            }
            return 96. + extra;
        }
        if let Some(single) = choice(ui, area, ["Заменить", "Заменить все"]) {
            if single
                && editor
                    .layers
                    .current(scene, &editor.canvas.selection)
                    .is_none()
            {
                editor.navigate_matches(scene, false);
            }
            match Plan::build(editor, page, scene, &self.input, !single) {
                Ok(plan) => self.review = Some(plan),
                Err(message) => editor.flash(&message),
            }
        }
        96.
    }
}

fn choice(ui: &mut Ui, row: Rect, labels: [&str; 2]) -> Option<bool> {
    let width = (row.width() - 4.) / 2.;
    let first = ui.place(slot(row, 0., 0., width, 28.), egui::Button::new(labels[0]));
    let second = ui.place(
        slot(row, width + 4., 0., width, 28.),
        egui::Button::new(labels[1]),
    );
    if first.clicked() {
        Some(true)
    } else if second.clicked() {
        Some(false)
    } else {
        None
    }
}

impl Plan {
    fn summary(&self, ui: &mut Ui, area: Rect, scope: Scope, filtered: bool) -> f32 {
        let location = if self.selected.is_some() {
            "выбранный слой"
        } else if filtered {
            "по фильтру"
        } else {
            "эта страница"
        };
        let label = |ui: &mut Ui, top: f32, text: String| {
            ui.place(
                slot(area, 0., top, area.width(), 22.),
                egui::Label::new(text).truncate(),
            )
        };
        label(ui, 0., format!("{} · {location}", scope.title()));
        label(
            ui,
            22.,
            format!("Замен {} · слоёв {}", self.changes, self.layers),
        );
        if self.skipped > 0 {
            label(ui,44.,format!("Пропущено {}",self.skipped))
                .on_hover_text("Заблокированные слои, внешние образцы и образцы со связанными копиями за пределами замены.");
            68.
        } else {
            46.
        }
    }
}
