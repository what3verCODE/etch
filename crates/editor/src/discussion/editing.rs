use super::Posting;
use crate::{After, Editor};
use eframe::egui::{self, Key, Modifiers, RichText, Ui};
use etch_core::protocol::{Action, Comment};

pub(super) struct Correction {
    index: usize,
    expected: String,
    text: String,
    focus: bool,
}

impl Editor {
    pub(super) fn comment_row(
        &mut self,
        ui: &mut Ui,
        thread: &str,
        index: usize,
        message: &Comment,
        found: bool,
    ) {
        let editable = message.can_edit(self.actor, self.member.as_ref());
        let name = message
            .member
            .as_ref()
            .map_or_else(|| message.author.name(), |member| member.name.as_str());
        ui.add_space(8.);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(name).color(self.colors.accent).strong());
            if message.edited_at_ms.is_some() {
                ui.small("изменено");
            }
            if editable
                && self.pending.is_none()
                && !self.discussion.edits.contains_key(thread)
                && ui.small_button("Изменить").clicked()
            {
                self.discussion.edits.insert(
                    thread.to_owned(),
                    Correction {
                        index,
                        expected: message.text.clone(),
                        text: message.text.clone(),
                        focus: true,
                    },
                );
            }
        });
        if editable
            && let Some(draft) = self.discussion.edits.get_mut(thread)
            && draft.index == index
        {
            match draft.show(ui, thread, &message.text, self.pending.is_none()) {
                Some(Decision::Save) => {
                    let action = Action::EditComment {
                        thread: thread.to_owned(),
                        message: draft.index,
                        expected: draft.expected.clone(),
                        text: draft.text.trim().to_owned(),
                    };
                    self.discussion.posting = Some(Posting::Edit(thread.to_owned()));
                    self.submit(action, After::Comment);
                }
                Some(Decision::Cancel) => {
                    self.discussion.edits.remove(thread);
                }
                None => (),
            }
        } else if found {
            ui.label(RichText::new(&message.text).background_color(self.colors.highlight));
        } else {
            ui.label(&message.text);
        }
        ui.separator();
    }
}

enum Decision {
    Save,
    Cancel,
}

impl Correction {
    fn show(
        &mut self,
        ui: &mut Ui,
        thread: &str,
        current: &str,
        enabled: bool,
    ) -> Option<Decision> {
        let id = ui.make_persistent_id(("comment-edit", thread, self.index));
        let focused = enabled && ui.memory(|m| m.has_focus(id));
        let enter =
            focused && ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Enter));
        let conflict = self.expected != current;
        if enabled && conflict {
            ui.label("Текущая версия");
            ui.label(current);
            ui.label("Твой черновик");
        }
        let edit = ui.add_enabled(
            enabled,
            egui::TextEdit::multiline(&mut self.text)
                .id(id)
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
        if enabled && self.focus && !ui.input(|i| i.pointer.any_down()) {
            self.focus = false;
            edit.request_focus();
        }
        if conflict && enabled {
            ui.small("Комментарий уже изменили. Сравни обе версии перед сохранением.");
            if ui.button("Оставить мой текст").clicked() {
                current.clone_into(&mut self.expected);
                self.focus = true;
            }
        }
        let text = self.text.trim();
        let ready =
            enabled && !conflict && !text.is_empty() && text != current && text.len() <= 16_384;
        if text.len() > 16_384 {
            ui.small("Комментарий длиннее 16 КиБ. Сократи текст.");
        }
        ui.horizontal_wrapped(|ui| {
            let save = ui
                .add_enabled(ready, egui::Button::new("Сохранить правку"))
                .on_hover_text(crate::style::shortcut(ui, Modifiers::COMMAND, Key::Enter))
                .clicked();
            if ready && (save || enter) {
                Some(Decision::Save)
            } else if ui
                .add_enabled(enabled, egui::Button::new("Отмена"))
                .clicked()
            {
                Some(Decision::Cancel)
            } else {
                None
            }
        })
        .inner
    }
}
