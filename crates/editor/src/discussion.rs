mod clusters;
mod editing;
mod list;
mod markers;
mod viewer;

use crate::{
    After, Editor, Rail, Tool,
    style::{self, Icon, slot},
};
use eframe::egui::{self, Align2, FontId, Key, Ui, vec2};
use etch_core::{
    document::Page,
    protocol::{Action, Anchor, Thread},
};
use std::collections::HashMap;

fn pin_button(ui: &Ui, rect: egui::Rect, key: (&str, &str), label: &str) -> egui::Response {
    // The canvas also accepts drags. Claim the press here so opening a pin cannot
    // create a comment underneath it, even for controls that only accept clicks.
    let response = ui.interact(
        rect,
        ui.make_persistent_id(key),
        egui::Sense::click_and_drag(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    response
}

#[derive(Clone, PartialEq)]
enum Target {
    New(Anchor),
    Existing(String),
}

struct Draft {
    target: Target,
    text: String,
    focus: bool,
    opening: bool,
}

enum Posting {
    Message(String, Target, String),
    Edit(String),
}

#[derive(Default)]
pub struct Discussion {
    pages: HashMap<String, Draft>,
    saved: HashMap<String, Vec<Draft>>,
    posting: Option<Posting>,
    edits: HashMap<String, editing::Correction>,
    placement: Option<markers::Relocation>,
    drag: Option<markers::Drag>,
    spread: Option<clusters::Spread>,
    list: list::List,
}

impl Discussion {
    pub(super) fn cancel_placement(&mut self) {
        self.drag = None;
        self.placement = None;
    }

    pub(super) fn posted(&mut self, thread: Option<String>) {
        let (page, target, sent) = match self.posting.take() {
            Some(Posting::Edit(id)) => {
                if thread.as_ref() == Some(&id) {
                    self.edits.remove(&id);
                }
                return;
            }
            Some(Posting::Message(page, target, sent)) => (page, target, sent),
            None => return,
        };
        if let Some(draft) = self
            .pages
            .get_mut(&page)
            .into_iter()
            .chain(self.saved.get_mut(&page).into_iter().flatten())
            .find(|d| d.target == target)
        {
            if draft.text == sent {
                draft.text.clear();
            }
            if let Some(id) = thread {
                draft.target = Target::Existing(id);
            }
        }
    }

    fn show(&mut self, page: &str, target: Target, focus: bool) {
        self.spread = None;
        self.hide(page);
        let reply = matches!(target, Target::Existing(_));
        if reply {
            // Moving an anchor does not create another reply box for the same thread.
            if let Some(from) = self
                .pages
                .iter()
                .find_map(|(id, draft)| (draft.target == target).then(|| id.clone()))
            {
                self.hide(&from);
            }
            if let Some(Posting::Message(origin, pending, _)) = &mut self.posting
                && *pending == target
            {
                page.clone_into(origin);
            }
        }
        let restored = self
            .saved
            .iter_mut()
            .filter(|(id, _)| reply || id.as_str() == page)
            .find_map(|(_, drafts)| {
                let i = drafts.iter().position(|d| {
                    d.target == target
                        || matches!((&d.target, &target), (Target::New(_), Target::New(_)))
                })?;
                Some(drafts.swap_remove(i).text)
            });
        self.pages.insert(
            page.into(),
            Draft {
                target,
                focus: focus || restored.is_some(),
                opening: true,
                text: restored.unwrap_or_default(),
            },
        );
    }

    fn hide(&mut self, page: &str) {
        if let Some(draft) = self.pages.remove(page)
            && !draft.text.is_empty()
        {
            self.saved.entry(page.into()).or_default().push(draft);
        }
    }

    pub(super) fn resume(&mut self, page: &str) {
        if let Some(draft) = self.pages.get_mut(page)
            && !draft.text.is_empty()
        {
            draft.focus = true;
        }
    }

    pub(super) fn cancel_edit(&mut self, page: &str) -> bool {
        if self.placement.take().is_some()
            || self.drag.take().is_some()
            || self.spread.take().is_some()
        {
            return true;
        }
        if let Some(Draft {
            target: Target::Existing(id),
            ..
        }) = self.pages.get(page)
        {
            return self.edits.remove(id).is_some();
        }
        false
    }
}

impl Editor {
    pub(super) fn visit(&mut self, thread: &Thread) {
        let page = list::page(&self.view, thread).map(|p| p.id.clone());
        self.preferences.panels = true;
        self.choose(Tool::Comment);
        self.discussion.list.include(thread);
        if let Some(ref page) = page {
            self.go_to(page);
            if let Some((x, y)) = thread.position(&self.view.scenes[self.page]) {
                self.zoom = Some(crate::Zoom::Center(x, y));
            }
        }
        let active = &self.view.state.document.pages[self.page].id;
        self.discussion
            .show(active, Target::Existing(thread.id.clone()), false);
    }

    /// Меняет только статус обсуждения. Метка, открытая ветка и набранный ответ остаются на месте.
    fn resolution(&mut self, ui: &mut Ui, thread: &Thread) {
        let label = if thread.resolved {
            "Снова открыть обсуждение"
        } else {
            "Отметить обсуждение решённым"
        };
        let mut resolved = thread.resolved;
        let response = ui
            .add_enabled(
                self.pending.is_none(),
                egui::Checkbox::without_text(&mut resolved),
            )
            .on_hover_text(label);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::CheckBox, response.enabled(), resolved, label)
        });
        if response.changed() {
            self.submit(
                Action::Resolve {
                    thread: thread.id.clone(),
                    resolved,
                },
                After::Stay,
            );
        }
    }

    pub(super) fn comments(&mut self, ui: &mut Ui, page: &Page) {
        let colors = self.colors;
        let head = style::row(ui, 32.);
        ui.painter().text(
            head.left_center(),
            Align2::LEFT_CENTER,
            "КОММЕНТАРИИ",
            FontId::proportional(12.),
            colors.text,
        );
        if Icon::Close
            .button(
                ui,
                slot(head, head.width() - 28., 2., 26., 26.),
                "Закрыть панель комментариев",
                false,
                colors,
            )
            .clicked()
        {
            self.choose(Tool::Move);
            self.rail = Rail::Design;
        }
        if self.placement_prompt(ui) {
            return;
        }
        if self.discussion.pages.contains_key(&page.id) {
            self.thread_detail(ui, page, head, true);
        } else {
            self.thread_list(ui);
        }
    }

    fn thread_detail(&mut self, ui: &mut Ui, page: &Page, head: egui::Rect, workspace: bool) {
        let view = std::sync::Arc::clone(&self.view);
        let colors = self.colors;
        let selected = self.discussion.pages.get_mut(&page.id);
        let thread = selected.as_ref().and_then(|draft| match &draft.target {
            Target::Existing(id) => view
                .state
                .threads
                .iter()
                .enumerate()
                .find(|(_, t)| t.id == *id),
            Target::New(_) => None,
        });
        if let Some(draft) = selected {
            let opening = std::mem::take(&mut draft.opening);
            ui.horizontal_wrapped(|ui| {
                if ui.button("‹   Все обсуждения").clicked() {
                    self.discussion.hide(&page.id);
                }
                if let Some((index, t)) = thread {
                    ui.painter().text(
                        head.right_center() - vec2(36., 0.),
                        Align2::RIGHT_CENTER,
                        format!("#{}", index + 1),
                        style::font(12., true),
                        colors.accent,
                    );
                    let space = ui.allocate_space(vec2(28., 28.)).1;
                    if Icon::Link
                        .button(ui, space, "Скопировать ссылку для Codex", false, colors)
                        .clicked()
                    {
                        ui.ctx().copy_text(t.link(&view.state.document.id));
                        self.flash("Ссылка для Codex скопирована");
                    }
                    if self.actor.can_comment() {
                        self.resolution(ui, t);
                    }
                }
            });
            if let Some((thread_index, t)) = thread {
                if list::page(&self.view, t).is_none()
                    || matches!(&t.anchor,Anchor::Layer{id,..} if !view.scenes.iter().any(|s|s.get(id).is_some()))
                {
                    let missing = match &t.anchor {
                        Anchor::Point { .. } => "Исходная страница удалена",
                        Anchor::Layer { .. } => "Исходный слой удалён",
                    };
                    ui.colored_label(colors.dim, missing);
                }
                if workspace {
                    self.relocate_button(ui, t);
                }
                self.messages(ui, t, thread_index, opening && workspace);
            } else {
                ui.label("Новый комментарий");
            }
            self.composer(ui, page);
        }
    }

    fn messages(&mut self, ui: &mut Ui, thread: &Thread, thread_index: usize, opening: bool) {
        let reserve = if self.actor.can_comment() { 150. } else { 0. };
        self.discussion
            .list
            .refresh(&self.view, self.page, self.actor, self.member.as_ref());
        let found = self.discussion.list.matched_message(thread_index);
        egui::ScrollArea::vertical()
            .id_salt(("discussion-messages", &thread.id, found.is_some()))
            .max_height((ui.available_height() - reserve).max(64.))
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                for (index, message) in thread.messages.iter().enumerate() {
                    let highlight = found == Some(index);
                    if opening && highlight {
                        ui.scroll_to_cursor_animation(
                            Some(egui::Align::Center),
                            egui::style::ScrollAnimation::none(),
                        );
                    }
                    self.comment_row(ui, &thread.id, index, message, highlight);
                }
            });
    }

    fn composer(&mut self, ui: &mut Ui, page: &Page) {
        if !self.actor.can_comment() {
            return;
        }
        let Some(draft) = self.discussion.pages.get_mut(&page.id) else {
            return;
        };
        let id = ui.make_persistent_id(("comment", &page.id));
        let enter = ui.memory(|m| m.has_focus(id))
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::Enter));
        let edit = ui.add(
            egui::TextEdit::multiline(&mut draft.text)
                .id(id)
                .desired_rows(4)
                .desired_width(f32::INFINITY)
                .hint_text("Напиши комментарий…"),
        );
        if draft.focus && !ui.input(|i| i.pointer.any_down()) {
            edit.request_focus();
            draft.focus = false;
        }
        let ready = self.pending.is_none() && !draft.text.trim().is_empty();
        let send = ui
            .add_enabled(
                ready,
                egui::Button::new(format!(
                    "Отправить    {}",
                    style::shortcut(ui, egui::Modifiers::COMMAND, Key::Enter)
                )),
            )
            .clicked();
        if ready && (send || enter) {
            let text = draft.text.trim().to_owned();
            let action = match &draft.target {
                Target::New(anchor) => Action::Comment {
                    anchor: anchor.clone(),
                    text,
                },
                Target::Existing(id) => Action::Reply {
                    thread: id.clone(),
                    text,
                },
            };
            self.discussion.posting = Some(Posting::Message(
                page.id.clone(),
                draft.target.clone(),
                draft.text.clone(),
            ));
            self.submit(action, After::Comment);
        }
    }
}
