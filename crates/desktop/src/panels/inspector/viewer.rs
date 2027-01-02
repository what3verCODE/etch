use crate::{After, Editor, Rail};
use eframe::egui::{self, Key, Ui};
use etch_core::{
    component::{Attribute, Component},
    document::Click,
    edit::{Operation, Properties},
    prototype::ViewerVisibility,
    scene::Item,
};

pub(super) struct Exclusion {
    board: String,
    base: u64,
    count: usize,
    edits: Vec<Operation>,
}

fn visibility(id: &str, hidden: bool) -> Operation {
    Operation::set(
        id.into(),
        Properties {
            hide_in_viewer: Some(ViewerVisibility(Some(hidden))),
            ..Properties::default()
        },
    )
}

impl Editor {
    // Removing a destination in the inspector removes only ordinary navigation.
    // Overlay links, including those on other pages, remain valid.
    fn plan_exclusion(&self, id: &str) -> Result<Exclusion, String> {
        let mut edits = vec![visibility(id, true)];
        let mut count = 0;
        let points_here =
            |action: &Click| matches!(action,Click::Navigate{target:Some(target),..} if target==id);
        for (page, scene) in self.view.state.document.pages.iter().zip(&self.view.scenes) {
            for item in &scene.items {
                let layer = &item.layer;
                let click = points_here(&layer.click);
                let events = layer
                    .interactions
                    .iter()
                    .filter(|event| points_here(event.action()))
                    .count();
                if !click && events == 0 {
                    continue;
                }
                // The original's change reaches its instances without creating overrides.
                if matches!(&layer.component, Component::Instance{overrides,..} if !overrides.contains(&Attribute::Click))
                {
                    continue;
                }
                if item.locked || page.library.is_some() {
                    return Err(format!(
                        "Сначала убери переход с защищённого слоя «{}»",
                        layer.name
                    ));
                }
                if edits.len() >= 4096 {
                    return Err(
                        "Слишком много переходов для общей отмены. Убери часть переходов вручную."
                            .into(),
                    );
                }
                count += usize::from(click) + events;
                let fields = Properties {
                    click: click.then_some(Click::None),
                    interactions: (events > 0).then(|| {
                        layer
                            .interactions
                            .iter()
                            .filter(|event| !points_here(event.action()))
                            .cloned()
                            .collect()
                    }),
                    ..Properties::default()
                };
                edits.push(Operation::set(layer.id.clone(), fields));
            }
        }
        Ok(Exclusion {
            board: id.into(),
            base: self.view.state.revision,
            count,
            edits,
        })
    }

    pub(super) fn screen_control(&mut self, ui: &mut Ui, item: &Item) {
        let page = &self.view.state.document.pages[self.page];
        let mut checked = item.viewer_included(page);
        let id = &item.layer.id;
        if !ui
            .checkbox(&mut checked, "Показывать в просмотре")
            .on_hover_text("Отдельный экран прототипа. Оверлей можно открыть и без этой отметки.")
            .changed()
        {
            return;
        }
        if checked {
            self.edit(
                "Включить доску в просмотр",
                vec![visibility(id, false)],
                After::Stay,
            );
            return;
        }
        match self.plan_exclusion(id) {
            Ok(plan) if plan.count == 0 => self.edit_at(
                plan.base,
                "Убрать доску из просмотра",
                plan.edits,
                After::Stay,
            ),
            Ok(plan) => {
                self.inspector.exclusion = Some(plan);
                ui.ctx().request_repaint();
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn confirm_exclusion(&mut self, ui: &Ui) -> bool {
        let Some(plan) = self.inspector.exclusion.take() else {
            return false;
        };
        if !self.actor.can_edit()
            || self.rail != Rail::Design
            || self.canvas.selection.as_slice() != [plan.board.as_str()]
            || self.pending.is_some()
        {
            return false;
        }
        if plan.base != self.view.state.revision {
            self.flash("Макет изменился, проверь переходы ещё раз");
            return false;
        }
        let mut accepted = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::unique("viewer-exclusion")).show(ui.ctx(),|ui|{
            ui.set_width(380.);
            ui.heading("Убрать доску из просмотра?");
            ui.label(format!("Будут удалены переходы к этой доске ({}). Оверлеи останутся. Все изменения можно отменить вместе.",plan.count));
            ui.horizontal(|ui|{
                cancel=ui.button("Отмена").clicked()||ui.input(|i|i.key_pressed(Key::Escape));
                accepted=ui.button("Скрыть и убрать переходы").clicked();
            });
        });
        if accepted && !cancel {
            self.edit_at(
                plan.base,
                "Убрать доску и переходы из просмотра",
                plan.edits,
                After::Stay,
            );
        } else if !cancel {
            self.inspector.exclusion = Some(plan);
        }
        true
    }
}
