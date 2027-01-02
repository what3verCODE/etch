//! Связывает операции ввода egui с диапазонами оформления текста.
use super::formatting::Attributes;
use eframe::egui::{
    self, Key, TextBuffer,
    text::{CCursor, CCursorRange, CharIndex},
};
use etch_core::text::{grapheme_boundaries, remap_edit, word_boundary};
use std::{any::TypeId, cell::RefCell, ops::Range, rc::Rc};

/// Передаёт самому полю вставку и удаление. Перемещения в начале кадра задают позицию следующей правки.
pub fn navigate(ui: &egui::Ui, id: egui::Id, text: &str) {
    if !ui.input(|i| {
        i.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key { pressed: true, .. } | egui::Event::Paste(_)
            )
        })
    }) || !ui.memory(|memory| memory.has_focus(id))
    {
        return;
    }
    let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) else {
        return;
    };
    let Some(mut cursor) = state.cursor.char_range() else {
        return;
    };
    let mut available = true;
    let mut tab = false;
    ui.input_mut(|input| {
        input.events.retain_mut(|event| {
            match event {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let command = modifiers.command || modifiers.ctrl;
                    if available
                        && !modifiers.alt
                        && let Some(next) =
                            move_cursor(text, cursor, *key, modifiers.shift, command)
                    {
                        cursor = next;
                        return false;
                    }
                    available = false;
                    match key {
                        // Нативный ⌘Backspace в egui захватывает начало абзаца даже при выделении.
                        Key::Backspace | Key::Delete if command => {
                            modifiers.mac_cmd = false;
                            modifiers.ctrl = true;
                        }
                        // В macOS у Ctrl нет флага command, но в Penpot он тоже выделяет всё.
                        Key::A if modifiers.ctrl => modifiers.command = true,
                        Key::Tab if !modifiers.shift => {
                            *event = egui::Event::Text("\t".into());
                            tab = true;
                        }
                        _ => (),
                    }
                }
                egui::Event::Paste(value) => {
                    if value.contains('\r') {
                        *value = value.replace("\r\n", "\n").replace('\r', "\n");
                    }
                    available = false;
                }
                egui::Event::ModifiersChanged(_)
                | egui::Event::Key { pressed: false, .. }
                | egui::Event::PointerMoved(_) => (),
                _ => available = false,
            }
            true
        });
    });
    if tab {
        ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
    }
    state.cursor.set_char_range(Some(cursor));
    state.store(ui.ctx(), id);
}

/// Переход без Shift сначала снимает выделение, сохраняя нужный край.
fn move_cursor(
    text: &str,
    cursor: CCursorRange,
    key: Key,
    extend: bool,
    command: bool,
) -> Option<CCursorRange> {
    let index = cursor.primary.index.0;
    let at = match key {
        Key::ArrowLeft | Key::ArrowRight => {
            let forward = key == Key::ArrowRight;
            if !extend && !cursor.is_empty() {
                let [start, end] = cursor.sorted_cursors();
                return Some(CCursorRange::one(if forward { end } else { start }));
            }
            let next = if command {
                word_boundary(text, index, forward)
            } else {
                let mut boundaries = grapheme_boundaries(text);
                if forward {
                    boundaries.find(|&boundary| boundary > index)
                } else {
                    boundaries.take_while(|&boundary| boundary < index).last()
                }
                .unwrap_or(index)
            };
            CCursor {
                index: CharIndex(next),
                prefer_next_row: true,
            }
        }
        Key::Home if command => CCursor::new(0),
        Key::End if command => CCursor::new(text.chars().count()),
        Key::Home | Key::End | Key::ArrowUp | Key::ArrowDown => {
            CCursor::new(paragraph_position(text, index, key))
        }
        _ => return None,
    };
    Some(if extend {
        CCursorRange::two(cursor.secondary, at)
    } else {
        CCursorRange::one(at)
    })
}

/// В версии Penpot 2.19.6 Home и End относятся к абзацу, а стрелки вверх и вниз меняют его номер.
fn paragraph_position(text: &str, index: usize, key: Key) -> usize {
    let mut previous = 0;
    let mut start = 0;
    let mut lines = text.split('\n').map(|s| s.chars().count());
    while let Some(len) = lines.next() {
        let end = start + len;
        if index <= end {
            let offset = index - start;
            let position = match key {
                Key::Home => start,
                Key::End => end,
                Key::ArrowUp if start == 0 => 0,
                Key::ArrowUp => (previous + offset).min(start - 1),
                Key::ArrowDown => lines
                    .next()
                    .map_or(end, |length| end + 1 + offset.min(length)),
                _ => index,
            };
            return grapheme_boundaries(text)
                .take_while(|&n| n <= position)
                .last()
                .unwrap_or_default();
        }
        previous = start;
        start = end + 1;
    }
    text.chars().count()
}

pub(super) struct Buffer {
    text: String,
    styles: Rc<RefCell<Styles>>,
}

struct Styles {
    attributes: Attributes,
    pending: Option<(String, Range<usize>)>,
}

impl Buffer {
    /// Забирает строку только на время обработки событий поля.
    pub(super) fn take(text: &mut String, attributes: &Attributes) -> Self {
        Self {
            text: std::mem::take(text),
            styles: Rc::new(RefCell::new(Styles {
                attributes: attributes.clone(),
                pending: None,
            })),
        }
    }

    /// Обработчик раскладки egui получает текст через `TextBuffer`. Стили нужны ему после каждого изменения в том же кадре.
    pub(super) fn snapshot(&self) -> impl Fn(&str) -> Attributes + use<> {
        let styles = Rc::clone(&self.styles);
        move |text| styles.borrow_mut().current(text).clone()
    }

    /// Применяет последнее удаление и возвращает строку со стилями тому же черновику.
    pub(super) fn finish(self, text: &mut String, attributes: &mut Attributes) {
        *attributes = self.styles.borrow_mut().current(&self.text).clone();
        *text = self.text;
    }
}

impl Styles {
    /// В egui замена выделения приходит двумя вызовами. Для стилей это одна операция.
    fn current(&mut self, text: &str) -> &Attributes {
        if let Some((old, selection)) = self.pending.take() {
            if text.is_empty() {
                // У последнего пустого абзаца нет даже перевода строки для хранения исходного стиля.
                self.attributes.empty = self
                    .attributes
                    .ranges
                    .first()
                    .filter(|r| r.start == 0)
                    .map(|r| std::sync::Arc::new(r.style.clone()));
                self.attributes.ranges = [].into();
            } else if let Some(style) = self.attributes.empty.take() {
                self.attributes.ranges = [etch_core::text::TextRange {
                    start: 0,
                    end: text.chars().count(),
                    style: (*style).clone(),
                }]
                .into();
            } else if !self.attributes.ranges.is_empty() {
                self.attributes.ranges =
                    remap_edit(&old, text, &self.attributes.ranges, selection.clone()).into();
            }
            self.attributes.paragraphs =
                self.attributes
                    .paragraphs
                    .remap(&old, text, Some(selection));
        }
        &self.attributes
    }

    /// Пустые диапазоны встречаются перед каждой вставкой в позицию каретки.
    fn begin(&mut self, text: &str, selection: Range<usize>) {
        let attributes = self.current(text);
        if attributes.empty.is_some()
            || !attributes.ranges.is_empty()
            || !attributes.paragraphs.is_empty()
        {
            self.pending = Some((text.to_owned(), selection));
        }
    }
}

impl TextBuffer for Buffer {
    /// Буфер доступен редактору только после проверки прав и блокировки слоя.
    fn is_mutable(&self) -> bool {
        true
    }

    /// Возвращает текущий текст с учётом неподтверждённого ввода.
    fn as_str(&self) -> &str {
        &self.text
    }

    /// Переносит стили от знаков, оставшихся по краям выделения.
    fn insert_text(&mut self, value: &str, at: CharIndex) -> usize {
        let mut styles = self.styles.borrow_mut();
        if styles
            .pending
            .as_ref()
            .is_none_or(|(_, span)| span.start != at.0)
        {
            styles.begin(&self.text, at.0..at.0);
        }
        let count = self.text.insert_text(value, at);
        styles.current(&self.text);
        count
    }

    /// Запоминает именно удалённый фрагмент, даже если его текст совпадает с соседним.
    fn delete_char_range(&mut self, range: Range<CharIndex>) {
        if range.is_empty() {
            return;
        }
        let length = self.text.chars().count();
        let start = range.start.0.min(length);
        let end = range.end.0.min(length);
        self.styles.borrow_mut().begin(&self.text, start..end);
        self.text.delete_char_range(range);
    }

    /// Backspace, Delete и замена выделения не разрывают графему на отдельные кодовые точки.
    fn delete_selected_ccursor_range(&mut self, [first, last]: [CCursor; 2]) -> CCursor {
        let mut start = 0;
        let mut end = 0;
        for boundary in grapheme_boundaries(&self.text) {
            if boundary <= first.index.0 {
                start = boundary;
            }
            end = boundary;
            if boundary >= last.index.0 {
                break;
            }
        }
        if first.index == last.index {
            start = end;
        }
        self.delete_char_range(CharIndex(start)..CharIndex(end));
        CCursor {
            index: CharIndex(start),
            prefer_next_row: true,
        }
    }

    /// Удаляет ровно то, что выделили бы Ctrl+Shift+← или ⌘⇧←.
    fn delete_previous_word(&mut self, end: CCursor) -> CCursor {
        let start = word_boundary(&self.text, end.index.0, false);
        self.delete_selected_ccursor_range([CCursor::new(start), end])
    }

    /// Перед словом могут быть пробелы, пунктуация и границы абзацев.
    fn delete_next_word(&mut self, start: CCursor) -> CCursor {
        let end = word_boundary(&self.text, start.index.0, true);
        self.delete_selected_ccursor_range([start, CCursor::new(end)])
    }

    /// Идентифицирует буфер для egui.
    fn type_id(&self) -> TypeId {
        TypeId::of::<Self>()
    }
}
