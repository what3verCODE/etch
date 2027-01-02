mod bidi;
mod buffer;
mod composition;
mod formatting;
mod preview;
use crate::{
    After, Editor,
    style::{Fonts, text_font},
};
pub use buffer::navigate;
pub use composition::Composition;
use eframe::egui::{self, Key, Modifiers, Rect, Ui};
use etch_core::{
    document::Kind,
    edit::Operation,
    scene::Scene,
    text::{Align, Appearance, Growth, TextOptions, VerticalAlign},
};
use formatting::Formatting;
pub use formatting::{Action, Change, Values, controls};

/// В Penpot Enter создаёт абзац также при нажатом Ctrl или ⌘. Пока открыт IME, клавиша принадлежит ему.
pub fn paragraph_key(ui: &Ui, composing: bool) -> Option<egui::KeyboardShortcut> {
    (!composing).then(|| egui::KeyboardShortcut::new(ui.input(|i| i.modifiers), Key::Enter))
}

const fn alignment(align: Align, vertical_align: VerticalAlign) -> egui::Align2 {
    let horizontal = match align {
        Align::Left | Align::Justify => egui::Align::Min,
        Align::Center => egui::Align::Center,
        Align::Right => egui::Align::Max,
    };
    let vertical = match vertical_align {
        VerticalAlign::Top => egui::Align::Min,
        VerticalAlign::Center => egui::Align::Center,
        VerticalAlign::Bottom => egui::Align::Max,
    };
    egui::Align2([horizontal, vertical])
}

struct FieldFrame {
    rect: Rect,
    zoom: f32,
    auto_width: bool,
}

enum Focus {
    Start,
    Resume,
    Active,
}

pub struct TextDraft {
    origin: (String, String),
    pub(super) id: String,
    original: String,
    text: String,
    formatting: Box<Formatting>,
    composition: Option<Composition<formatting::Attributes>>,
    focus: Focus,
    conflict: bool,
}

impl TextDraft {
    /// Выделяет всё ровно при открытии. Возврат на страницу восстанавливает прежнюю каретку.
    fn begin(&mut self, ctx: &egui::Context) {
        if !matches!(self.focus, Focus::Start) {
            return;
        }
        let id = self.editor_id();
        let mut state = egui::text_edit::TextEditState::default();
        let all = egui::text::CCursorRange::select_all_str(&self.text);
        state.cursor.set_char_range(Some(all));
        state.store(ctx, id);
        ctx.memory_mut(|memory| memory.request_focus(id));
        self.focus = Focus::Resume;
    }

    /// Панель и библиотека работают с тем же выделением, что и ввод на холсте.
    pub(crate) fn edits(&self, id: &str) -> bool {
        self.id == id && !self.conflict
    }

    /// Показывает раздел текста при входе в редактирование, если он находится ниже края окна.
    pub(crate) const fn opening(&self) -> bool {
        matches!(self.focus, Focus::Start)
    }

    /// Возвращает текущие значения полей без промежуточного изменения слоя.
    pub(crate) fn values<'a>(&'a self, base: Appearance<'a>, options: &TextOptions) -> Values<'a> {
        self.formatting.values(&self.text, base, options)
    }

    /// Удерживает сеанс при выборе параметра и восстанавливает каретку после ввода значения.
    pub(crate) fn panel(
        &mut self,
        ctx: &egui::Context,
        inside: bool,
        action: Option<Action>,
        base: Appearance<'_>,
        options: &TextOptions,
    ) -> Result<(), String> {
        let popup = egui::Popup::is_any_open(ctx);
        let changed = action.is_some();
        if let Some(action) = action {
            self.formatting
                .apply(ctx, &self.text, base, options, action)?;
        }
        let pressed = ctx.input(|i| i.pointer.any_pressed());
        if pressed && !popup {
            self.formatting.picking = inside;
        }
        if !self.formatting.picking && !changed {
            return Ok(());
        }
        if popup
            || ctx.input(|i| i.pointer.any_down())
            || !changed && ctx.memory(|m| m.focused().is_some_and(|id| id != self.editor_id()))
        {
            self.formatting.picking = true;
            return Ok(());
        }
        self.formatting.picking = false;
        self.focus = Focus::Resume;
        Ok(())
    }

    /// Навигация в ресурсах не закрывает черновик до выбора цвета или типографики.
    fn keep_for_assets(&mut self, ui: &Ui, area: Rect) {
        if ui.input(|i| i.pointer.latest_pos().is_some_and(|p| p.x < area.left())) {
            self.formatting.picking = ui.input(|i| i.pointer.any_down())
                || ui.ctx().egui_wants_keyboard_input()
                    && !ui.memory(|m| m.has_focus(self.editor_id()));
            if !self.formatting.picking && ui.input(|i| i.pointer.any_released()) {
                self.focus = Focus::Resume;
            }
        }
    }

    /// Обрабатывает вход, композицию и историю до шорткатов форматирования.
    fn prepare_input(&mut self, ui: &Ui) {
        if matches!(self.focus, Focus::Start) {
            // Enter, открывший поле, не должен заменять выделенный текст переводом строки.
            ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
            self.begin(ui.ctx());
        }
        let id = self.editor_id();
        Composition::prepare(
            &mut self.composition,
            ui,
            id,
            &mut self.text,
            &mut self.formatting.attributes,
        );
        if self.composition.is_none() {
            self.formatting.history(ui, &mut self.text);
        }
    }

    /// Измеряет черновик с текущими стилями и показывает поле в координатах холста.
    fn show(
        &mut self,
        ui: &mut Ui,
        FieldFrame {
            mut rect,
            zoom,
            auto_width,
        }: FieldFrame,
        options: &TextOptions,
        base: Appearance<'_>,
        fonts: &Fonts,
    ) -> egui::Response {
        let mut align = alignment(options.align, self.formatting.attributes.vertical_align);
        let reorder = bidi::Field::needed(ui, &self.text, &self.formatting.attributes, options);
        let positioned = reorder
            || !self.formatting.attributes.paragraphs.is_empty()
            || options.align == Align::Justify;
        if positioned {
            align = egui::Align2([egui::Align::Min, align.y()]);
        }
        if self.composition.is_none() {
            buffer::navigate(ui, self.editor_id(), &self.text);
        }
        let mut buffer = buffer::Buffer::take(&mut self.text, &self.formatting.attributes);
        let id = self.editor_id();
        let width = if auto_width {
            f32::INFINITY
        } else {
            rect.width().max(1.)
        };
        let frame = rect.size();
        let snapshot = buffer.snapshot();
        let selection = self
            .formatting
            .selection
            .filter(|_| self.formatting.picking);
        let mut layout = |ui: &Ui, buffer: &dyn egui::TextBuffer, _width| {
            let attributes = snapshot(buffer.as_str());
            let mut job = attributes.layout(buffer.as_str(), base, zoom, width, fonts);
            job.halign = align.x();
            let mut galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
            if positioned {
                attributes.position(&mut galley, width, options, None);
            }
            if reorder {
                return galley;
            }
            attributes.gradients(&mut galley, base, align, frame);
            if let Some(selection) = selection {
                egui::text_selection::visuals::paint_text_selection(
                    &mut galley,
                    ui.visuals(),
                    &selection,
                    None,
                );
            }
            galley
        };
        // Рамка старого текста не должна обрезать ввод и заставлять автоширину переносить слова.
        if auto_width {
            let natural = layout(ui, &buffer, width).size();
            rect.set_width(natural.x.max(1.));
            rect.set_height(natural.y.max(1.));
        }
        rect = align.align_size_within_rect(rect.size().max(egui::vec2(24., 24.)), rect);
        let edit = egui::TextEdit::multiline(&mut buffer)
            .id(id)
            .return_key(paragraph_key(ui, self.composition.is_some()))
            .layouter(&mut layout)
            .frame(egui::Frame::NONE)
            .font(text_font(fonts, base, zoom).0)
            .desired_width(rect.width())
            .desired_rows(1)
            .min_size(rect.size())
            .align(align)
            .margin(0);
        let response = if reorder {
            let field = bidi::Field {
                base,
                fonts,
                options,
                zoom,
                width,
                size: frame,
                align,
            };
            ui.place(rect, |ui: &mut Ui| {
                field.show(ui, edit, id, &snapshot, selection)
            })
        } else {
            ui.place(rect, edit)
        };
        if response.changed() {
            ui.ctx().request_repaint();
        }
        buffer.finish(&mut self.text, &mut self.formatting.attributes);
        response
    }

    fn editor_id(&self) -> egui::Id {
        egui::Id::unique(("canvas-text", &self.origin, &self.id))
    }
}

impl Editor {
    fn location(&self) -> (String, String) {
        let doc = &self.view.state.document;
        (doc.id.clone(), doc.pages[self.page].id.clone())
    }

    /// Применяет выбранный в ресурсах цвет или стиль к фрагменту открытого текста.
    pub(crate) fn apply_text_asset(
        &mut self,
        ctx: &egui::Context,
        scene: &Scene,
        change: Change,
    ) -> bool {
        let [id] = self.canvas.selection.as_slice() else {
            return false;
        };
        let Some(draft) = self.inline.as_mut().filter(|draft| draft.edits(id)) else {
            return false;
        };
        let Some(item) = scene.get(id) else {
            return false;
        };
        let (Kind::Text { options, .. }, Some(base)) = (&item.layer.kind, item.layer.text_style())
        else {
            return false;
        };
        if let Err(message) = draft.panel(ctx, true, Some(Action::Inline(change)), base, options) {
            self.flash(&message);
        }
        true
    }

    pub(super) fn start_new_text(&mut self, ctx: &egui::Context) {
        self.start_text();
        if let Some(draft) = &mut self.inline {
            draft.begin(ctx);
        }
    }

    pub(super) fn start_text(&mut self) {
        if let [id] = self.canvas.selection.as_slice()
            && let Some(item) = self.view.scenes[self.page].get(id)
            && let Kind::Text {
                text,
                ranges,
                options,
                ..
            } = &item.layer.kind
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
                formatting: Box::new(Formatting::new(ranges, options)),
                composition: None,
                focus: Focus::Start,
                conflict: false,
            });
        }
    }

    pub(super) fn switch_text(&mut self) {
        if let Some(mut draft) = self.inline.take() {
            draft.discard_composition();
            if draft.original != draft.text || draft.formatting.changed() {
                draft.focus = Focus::Resume;
                self.saved_text.insert(draft.origin.clone(), draft);
            }
        }
        let here = self.location();
        if let Some(draft) = self.saved_text.remove(&here) {
            self.canvas.selection = vec![draft.id.clone()];
            self.inline = Some(draft);
        }
    }

    pub(super) fn write_failed(&mut self) {
        if let Some(After::SaveText(mut draft)) = self.pending.take() {
            draft.focus = Focus::Resume;
            if draft.origin == self.location() {
                self.inline = Some(draft);
            } else {
                self.saved_text.insert(draft.origin.clone(), draft);
            }
        }
    }

    fn save_text(&mut self, mut draft: TextDraft, options: &TextOptions) {
        if self.pending.is_some() {
            self.flash("Ещё сохраняю предыдущую правку. Повтори ввод чуть позже.");
            draft.focus = Focus::Resume;
            self.inline = Some(draft);
            return;
        }
        let change = Operation::set(
            draft.id.clone(),
            draft
                .formatting
                .fields(&draft.original, &draft.text, options, draft.conflict),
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
            text,
            ranges,
            options,
            ..
        } = &item.layer.kind
        else {
            self.text_conflict(ui, draft, None);
            return;
        };
        if draft.conflict {
            self.text_conflict(ui, draft, Some((text, options)));
            return;
        }
        let Some(base) = item.layer.text_style() else {
            return;
        };
        let popup = egui::Popup::is_any_open(ui.ctx());
        if self.library == crate::Library::Assets {
            draft.keep_for_assets(ui, area);
        }
        draft.prepare_input(ui);
        // Иначе TextEdit обработает Ctrl+U как удаление до начала абзаца.
        let restoring =
            matches!(draft.focus, Focus::Resume) && draft.formatting.selection.is_some();
        let shortcut = if popup || restoring {
            None
        } else {
            draft
                .formatting
                .before_input(ui, base, &draft.text, draft.composition.is_some())
        };
        let editing = !popup && !draft.formatting.picking && matches!(draft.focus, Focus::Active);
        let commit =
            editing && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
        let frame = FieldFrame {
            rect: self.canvas.screen(area, draft.bounds(item, scene)),
            zoom: self.canvas.camera.zoom,
            auto_width: draft.formatting.attributes.growth == Growth::AutoWidth
                && !preview::constrained(item, scene),
        };
        let response = draft.show(ui, frame, options, base, &self.view.fonts);
        let outline = self.canvas.screen(area, draft.bounds(item, scene));
        ui.painter_at(area).rect_stroke(
            outline,
            0,
            egui::Stroke::new(1., crate::style::ACCENT),
            egui::StrokeKind::Outside,
        );
        if draft.composition.is_some() {
            self.inline = Some(draft);
            return;
        }
        let toolbar = draft
            .formatting
            .finish_input(&response, area, &draft.text, base, options, shortcut)
            .unwrap_or_else(|message| {
                self.flash(&message);
                true
            });
        if matches!(draft.focus, Focus::Resume) {
            if restoring && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id)
            {
                state.cursor.set_char_range(draft.formatting.selection);
                state.store(ui.ctx(), response.id);
            }
            response.request_focus();
            draft.focus = Focus::Active;
        } else if commit
            || (editing && !toolbar && !response.has_focus() && !ui.input(|i| i.pointer.any_down()))
        {
            response.surrender_focus();
            if draft.text == draft.original && !draft.formatting.changed()
                || draft.text == *text && draft.formatting.attributes.matches(ranges, options)
            {
                return;
            }
            if draft.original == *text && draft.formatting.current(ranges, options) {
                self.save_text(draft, options);
                return;
            }
            draft.conflict = true;
        }
        self.inline = Some(draft);
    }

    fn text_conflict(
        &mut self,
        ui: &Ui,
        mut draft: TextDraft,
        current: Option<(&str, &TextOptions)>,
    ) {
        draft.discard_composition();
        let mut discard = false;
        let mut save = false;
        egui::Modal::new(egui::Id::unique("text-conflict")).show(ui.ctx(), |ui| {
            ui.set_width(410.);
            if let Some((value, _)) = current {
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
            let mut buffer = buffer::Buffer::take(&mut draft.text, &draft.formatting.attributes);
            ui.add(
                egui::TextEdit::multiline(&mut buffer)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
            buffer.finish(&mut draft.text, &mut draft.formatting.attributes);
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
        if save && let Some((_, options)) = current {
            self.save_text(draft, options);
        } else if !discard {
            self.inline = Some(draft);
        }
    }
}
