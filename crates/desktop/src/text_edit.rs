mod formatting;
use crate::{After, Editor, style::text_font};
use eframe::egui::{self, Key, Modifiers, Rect, Ui};
use etch_core::{
    document::Kind,
    edit::{Operation, Properties},
    scene::Scene,
    text::{Align, TextOptions, VerticalAlign},
};
use formatting::Formatting;

const fn alignment(options: &TextOptions) -> egui::Align2 {
    let horizontal = match options.align {
        Align::Left => egui::Align::Min,
        Align::Center => egui::Align::Center,
        Align::Right => egui::Align::Max,
    };
    let vertical = match options.vertical_align {
        VerticalAlign::Top => egui::Align::Min,
        VerticalAlign::Center => egui::Align::Center,
        VerticalAlign::Bottom => egui::Align::Max,
    };
    egui::Align2([horizontal, vertical])
}

pub struct TextDraft {
    origin: (String, String),
    pub(super) id: String,
    original: String,
    text: String,
    formatting: Box<Formatting>,
    focus: bool,
    conflict: bool,
}

impl TextDraft {
    fn editor_id(&self) -> egui::Id {
        egui::Id::unique(("canvas-text", &self.origin, &self.id))
    }
}

impl Editor {
    fn location(&self) -> (String, String) {
        let doc = &self.view.state.document;
        (doc.id.clone(), doc.pages[self.page].id.clone())
    }

    pub(super) fn start_new_text(&mut self, ctx: &egui::Context) {
        self.start_text();
        if let Some(draft) = &self.inline {
            // Seed the selection before the first frame can deliver a typing or paste event.
            let id = draft.editor_id();
            let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
            let all = egui::text::CCursorRange::select_all_str(&draft.text);
            state.cursor.set_char_range(Some(all));
            state.store(ctx, id);
            ctx.memory_mut(|memory| memory.request_focus(id));
        }
    }

    pub(super) fn start_text(&mut self) {
        if let [id] = self.canvas.selection.as_slice()
            && let Some(item) = self.view.scenes[self.page].get(id)
            && let Kind::Text { text, ranges, .. } = &item.layer.kind
            && !item.locked
            && self.actor.can_edit()
            && self.inline.is_none()
            && !matches!(self.pending, Some(After::SaveText(_)))
        {
            self.inline = Some(TextDraft {
                origin: self.location(),
                id: id.clone(),
                original: text.clone(),
                text: text.clone(),
                formatting: Box::new(Formatting::new(ranges)),
                focus: true,
                conflict: false,
            });
        }
    }

    pub(super) fn switch_text(&mut self) {
        if let Some(mut draft) = self.inline.take()
            && (draft.original != draft.text || draft.formatting.changed())
        {
            draft.focus = true;
            self.saved_text.insert(draft.origin.clone(), draft);
        }
        let here = self.location();
        if let Some(draft) = self.saved_text.remove(&here) {
            self.canvas.selection = vec![draft.id.clone()];
            self.inline = Some(draft);
        }
    }

    pub(super) fn write_failed(&mut self) {
        if let Some(After::SaveText(mut draft)) = self.pending.take() {
            draft.focus = true;
            if draft.origin == self.location() {
                self.inline = Some(draft);
            } else {
                self.saved_text.insert(draft.origin.clone(), draft);
            }
        }
    }

    fn save_text(&mut self, mut draft: TextDraft) {
        if self.pending.is_some() {
            self.flash("Ещё сохраняю предыдущую правку. Повтори ввод чуть позже.");
            draft.focus = true;
            self.inline = Some(draft);
            return;
        }
        let change = Operation::set(
            draft.id.clone(),
            Properties {
                text: (draft.text != draft.original || draft.conflict).then(|| draft.text.clone()),
                ranges: if draft.conflict {
                    Some(draft.formatting.ranges.to_vec())
                } else {
                    draft.formatting.fields(&draft.original, &draft.text)
                },
                ..Properties::default()
            },
        );
        self.edit("Текст", vec![change], After::SaveText(draft));
    }

    pub(super) fn inline_editor(&mut self, ui: &mut Ui, area: Rect, scene: &Scene) {
        let Some(mut draft) = self.inline.take() else {
            return;
        };
        let Some(item) = scene
            .get(&draft.id)
            .filter(|i| self.actor.can_edit() && !i.locked)
        else {
            self.text_conflict(ui, draft, None);
            return;
        };
        let Kind::Text {
            size,
            weight,
            text,
            family,
            ranges,
            options,
            ..
        } = &item.layer.kind
        else {
            self.text_conflict(ui, draft, None);
            return;
        };
        if draft.conflict {
            self.text_conflict(ui, draft, Some(text));
            return;
        }
        let Some(base) = item.layer.text_style() else {
            return;
        };
        let popup = egui::Popup::is_any_open(ui.ctx());
        draft.formatting.history(ui, &mut draft.text);
        // TextEdit otherwise interprets Ctrl+U as delete to the start of the paragraph.
        let shortcut = if popup {
            None
        } else {
            draft.formatting.shortcut(ui)
        };
        let commit = ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Enter));
        let mut rect = self.canvas.screen(area, item.bounds);
        rect.set_width(rect.width().max(100.));
        rect.set_height(rect.height().max(32.));
        let before = draft.formatting.before(&draft.text);
        let scale = (size * self.canvas.camera.zoom).clamp(10., 160.) / size;
        let id = draft.editor_id();
        let mut layout = |ui: &Ui, buffer: &dyn egui::TextBuffer, width| {
            let job =
                draft
                    .formatting
                    .layout(buffer.as_str(), base, scale, width, &self.view.fonts);
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };
        let edit = egui::TextEdit::multiline(&mut draft.text)
            .id(id)
            .layouter(&mut layout)
            .frame(egui::Frame::NONE)
            .font(text_font(
                (size * self.canvas.camera.zoom).clamp(10., 160.),
                *weight,
                family,
            ))
            .desired_width(rect.width())
            .desired_rows(1)
            .min_size(rect.size())
            .align(alignment(options))
            .margin(0);
        let response = ui.place(rect, edit);
        draft.formatting.update(before.as_deref(), &draft.text);
        if !popup && ui.input(|i| i.key_pressed(Key::Escape)) {
            return;
        }
        let toolbar = draft
            .formatting
            .toolbar(ui, &response, area, &draft.text, base, shortcut)
            .unwrap_or_else(|error| {
                self.flash(&error);
                true
            });
        if draft.focus {
            response.request_focus();
            draft.focus = false;
        } else if commit
            || (!toolbar && !response.has_focus() && !ui.input(|i| i.pointer.any_down()))
        {
            response.surrender_focus();
            if draft.text == draft.original && !draft.formatting.changed()
                || draft.text == *text && draft.formatting.ranges.as_ref() == ranges
            {
                return;
            }
            if draft.original == *text && draft.formatting.current(ranges) {
                self.save_text(draft);
                return;
            }
            draft.conflict = true;
        }
        self.inline = Some(draft);
    }

    fn text_conflict(&mut self, ui: &Ui, mut draft: TextDraft, current: Option<&String>) {
        let mut discard = false;
        let mut save = false;
        egui::Modal::new(egui::Id::unique("text-conflict")).show(ui.ctx(), |ui| {
            ui.set_width(410.);
            if let Some(value) = current {
                ui.heading("Текст или оформление слоя изменились");
                ui.label("Сейчас в документе");
                egui::ScrollArea::vertical()
                    .max_height(120.)
                    .show(ui, |ui| {
                        ui.label(value);
                    });
            } else {
                ui.heading("Слой удалён или заблокирован");
            }
            ui.label("Твой черновик");
            let before = draft.formatting.before(&draft.text);
            ui.add(
                egui::TextEdit::multiline(&mut draft.text)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
            draft.formatting.update(before.as_deref(), &draft.text);
            ui.horizontal(|ui| {
                if ui.button("Скопировать").clicked() {
                    ui.ctx().copy_text(draft.text.clone());
                }
                discard = ui.button("Отбросить черновик").clicked();
                if current.is_some() {
                    save = ui.button("Записать мой текст").clicked();
                }
            });
        });
        if save {
            self.save_text(draft);
        } else if !discard {
            self.inline = Some(draft);
        }
    }
}
