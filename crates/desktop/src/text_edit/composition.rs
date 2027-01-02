//! Черновик до начала IME нужен для отмены и замены исходного выделения.
use super::TextDraft;
use eframe::egui::{self, Event, ImeEvent, Key, Modifiers, Ui, text::CCursorRange};

pub struct Composition<T> {
    text: String,
    attributes: T,
    cursor: Option<CCursorRange>,
}

/// IME может обновить и сразу отменить вариант в одном кадре. До поля доходит только последний
/// промежуточный вариант, все подтверждённые фрагменты остаются в исходном порядке.
fn preedit(events: &mut Vec<Event>) -> Option<bool> {
    let (last, active) =
        events
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, event)| match event {
                Event::Ime(ImeEvent::Preedit { text, .. }) => Some((index, !text.is_empty())),
                Event::Ime(ImeEvent::Commit(_)) => Some((index, false)),
                _ => None,
            })?;
    let mut index = 0;
    events.retain(|event| {
        let keep = index >= last || !matches!(event, Event::Ime(ImeEvent::Preedit { .. }));
        index += 1;
        keep
    });
    Some(active)
}

impl<T: Clone> Composition<T> {
    /// Запоминает исходный фрагмент один раз и не включает варианты IME в историю правок.
    pub(crate) fn prepare(
        composition: &mut Option<Self>,
        ui: &Ui,
        id: egui::Id,
        text: &mut String,
        attributes: &mut T,
    ) {
        let focused = ui.memory(|memory| memory.owns_ime_events(id));
        let cancelled = composition.is_some()
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
        let interrupted = cancelled || !focused || ui.input(|input| input.pointer.any_pressed());
        let composing = !interrupted
            && ui
                .input_mut(|input| preedit(&mut input.events))
                .unwrap_or_else(|| composition.is_some());
        if composing && composition.is_none() {
            *composition = Some(Self {
                text: text.clone(),
                attributes: attributes.clone(),
                cursor: egui::TextEdit::load_state(ui.ctx(), id)
                    .and_then(|state| state.cursor.char_range()),
            });
        }
        // Перед Commit возвращаем исходное выделение. egui заменит его ровно один раз.
        if !composing && let Some(previous) = composition.take() {
            *text = previous.text;
            *attributes = previous.attributes;
            let mut state = egui::text_edit::TextEditState::default();
            state.cursor.set_char_range(previous.cursor);
            state.store(ui.ctx(), id);
            if cancelled {
                ui.memory_mut(|memory| {
                    memory.interrupt_ime();
                    memory.request_focus(id);
                });
            }
        }
    }
}

impl TextDraft {
    /// Незавершённое преобразование не переносится на другую страницу или в диалог конфликта.
    pub(super) fn discard_composition(&mut self) {
        if let Some(previous) = self.composition.take() {
            self.text = previous.text;
            self.formatting.attributes = previous.attributes;
        }
    }
}
