//! Selection formatting stays local until the whole inline edit is committed.
mod buttons;
mod gradient;
mod justify;
mod metrics;
mod paragraph;
use crate::style::{self, Fonts};
use eframe::egui::{
    self, Key, Modifiers, Rect, Response, Ui,
    text::{CCursorRange, LayoutJob},
};
use egui::util::undoer::{Settings, Undoer};
use etch_core::edit::Properties;
use etch_core::text::{
    Align, Appearance, Decoration, Direction, Growth, InlineStyle, LetterCase, Paragraphs,
    TextOptions, TextRange, Typography, VerticalAlign, format_range, remap, spans,
};
pub use metrics::controls;
pub use paragraph::Values;
use std::sync::Arc;

/// Диапазоны и настройки абзацев принадлежат одной версии строки, включая отмену ввода и IME.
#[derive(Clone, PartialEq)]
pub(super) struct Attributes {
    pub(super) ranges: Arc<[TextRange]>,
    pub(super) empty: Option<Arc<InlineStyle>>,
    pub(super) paragraphs: Paragraphs,
    pub(super) growth: Growth,
    pub(super) vertical_align: VerticalAlign,
}

impl Attributes {
    /// Проверяет, совпадает ли черновик с текущим содержимым слоя.
    pub(super) fn matches(&self, ranges: &[TextRange], options: &TextOptions) -> bool {
        self.ranges.as_ref() == ranges
            && self.paragraphs == options.paragraphs
            && self.growth == options.growth
            && self.vertical_align == options.vertical_align
    }
}

pub struct Formatting {
    pub(super) preview: super::preview::Preview,
    original: Attributes,
    pub(super) attributes: Attributes,
    history: Undoer<(String, Attributes)>,
    pub(super) selection: Option<CCursorRange>,
    typing: Option<InlineStyle>,
    pub(super) picking: bool,
    palette: bool,
}

impl Formatting {
    /// Хранит исходные стили для проверки конфликтов и вычисления минимальной правки.
    pub fn new(ranges: &[TextRange], options: &TextOptions) -> Self {
        let original = Attributes {
            ranges: ranges.into(),
            empty: None,
            paragraphs: options.paragraphs.clone(),
            growth: options.growth,
            vertical_align: options.vertical_align,
        };
        let limit = (4_194_304
            / (std::mem::size_of_val(ranges)
                + std::mem::size_of_val(options.paragraphs.as_slice()))
            .max(1))
        .clamp(2, 50);
        Self {
            preview: super::preview::Preview::default(),
            attributes: original.clone(),
            original,
            history: Undoer::with_settings(Settings {
                max_undos: limit,
                ..Settings::default()
            }),
            selection: None,
            typing: None,
            picking: false,
            palette: false,
        }
    }

    /// Проверяет изменение оформления без изменения текста.
    pub fn changed(&self) -> bool {
        self.original != self.attributes
    }

    /// Проверяет, менял ли другой редактор оформление исходной строки.
    pub fn current(&self, ranges: &[TextRange], options: &TextOptions) -> bool {
        self.original.matches(ranges, options)
    }

    /// Не создаёт местный стиль экземпляра, когда перенос на новый текст даёт тот же результат.
    pub fn fields(
        &self,
        old: &str,
        text: &str,
        options: &TextOptions,
        conflict: bool,
    ) -> Properties {
        let changed = if conflict {
            self.attributes.paragraphs != options.paragraphs || !options.paragraphs.is_empty()
        } else {
            self.attributes.paragraphs != self.original.paragraphs.remap(old, text, None)
        };
        let changed = changed
            || self.attributes.growth != options.growth
            || self.attributes.vertical_align != options.vertical_align;
        Properties {
            text: (text != old || conflict).then(|| text.to_owned()),
            ranges: (conflict
                || self.attributes.ranges.as_ref() != remap(old, text, &self.original.ranges))
            .then(|| self.attributes.ranges.to_vec()),
            text_options: changed.then(|| TextOptions {
                paragraphs: self.attributes.paragraphs.clone(),
                growth: self.attributes.growth,
                vertical_align: self.attributes.vertical_align,
                ..options.clone()
            }),
            ..Properties::default()
        }
    }

    // TextEdit's native history only knows the string. Keep both pieces in
    // one record so a typing undo cannot leave hidden styles on other letters.
    pub fn history(&mut self, ui: &Ui, text: &mut String) {
        let now = ui.input(|input| input.time);
        let record = (text.clone(), self.attributes.clone());
        self.history.feed_state(now, &record);
        if self.picking {
            return;
        }
        let redo = ui.input_mut(|input| {
            input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
                || input.consume_key(Modifiers::COMMAND, Key::Y)
        });
        let restored = if redo {
            self.history.redo(&record)
        } else if ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Z)) {
            self.history.undo(&record)
        } else {
            None
        };
        if let Some((previous, attributes)) = restored {
            text.clone_from(previous);
            self.attributes.clone_from(attributes);
            self.selection = None;
            self.typing = None;
        }
    }

    fn remember(&mut self, ui: &egui::Context, text: &str) {
        let record = (text.to_owned(), self.attributes.clone());
        self.history
            .feed_state(ui.input(|input| input.time), &record);
        self.history.add_undo(&record);
    }
}

impl Attributes {
    /// Интерлиньяж задаётся до переноса по ширине, для каждого абзаца отдельно.
    pub(super) fn layout(
        &self,
        text: &str,
        base: Appearance<'_>,
        scale: f32,
        width: f32,
        fonts: &Fonts,
    ) -> LayoutJob {
        let mut job = LayoutJob::default();
        job.wrap.max_width = width;
        job.keep_trailing_whitespace = true;
        let mut offset = 0;
        for (index, line) in text.split_inclusive('\n').enumerate() {
            let paragraph = self.paragraphs.at(index);
            for (part, local) in spans(line, &self.ranges, offset) {
                let style = base.in_paragraph(paragraph, local);
                let tint = style::color(style.fill).gamma_multiply(style.fill_opacity);
                let format = style::text_format(fonts, style, scale, tint);
                style::append_text(&mut job, part, format);
            }
            if !self.ranges.is_empty() {
                offset += line.chars().count();
            }
        }
        job
    }

    /// Смещение записывается в саму строку egui, поэтому каретка и указатель попадают в те же буквы.
    pub(super) fn position(
        &self,
        galley: &mut Arc<egui::Galley>,
        width: f32,
        options: &TextOptions,
        logical: Option<&egui::Galley>,
    ) {
        let constrained = width.is_finite();
        let galley = Arc::make_mut(galley);
        let width = if constrained { width } else { galley.size().x };
        let mut index = 0;
        galley.rect.max.x = width;
        galley.mesh_bounds = Rect::NOTHING;
        let count = galley.rows.len();
        for (n, row) in galley.rows.iter_mut().enumerate() {
            let paragraph = self.paragraphs.at(index);
            let align = paragraph.align.unwrap_or(options.align);
            let direction = paragraph.direction.unwrap_or(options.direction);
            let hard = logical
                .and_then(|source| source.rows.get(n))
                .unwrap_or(row)
                .ends_with_newline;
            if align == Align::Justify && constrained && n + 1 < count && !hard {
                justify::expand(row, width);
            }
            let free = width - row.size.x;
            row.pos.x = match align {
                Align::Justify if direction == Direction::Rtl => free,
                Align::Left | Align::Justify => 0.,
                Align::Center => free / 2.,
                Align::Right => free,
            };
            galley.mesh_bounds |= row.visuals.mesh_bounds.translate(row.pos.to_vec2());
            index += usize::from(row.ends_with_newline);
        }
    }
}

impl Formatting {
    /// В начале абзаца берёт стиль его первого фрагмента, на стыке остальных — предыдущего.
    fn caret_style(&self, text: &str, at: usize) -> Option<&InlineStyle> {
        self.typing
            .as_ref()
            .or(self.attributes.empty.as_deref())
            .or_else(|| etch_core::text::typing_style(text, &self.attributes.ranges, at))
    }

    /// Последовательные команды на одной позиции меняют только оформление будущего ввода.
    fn prepare_typing(&mut self, text: &str, at: usize, change: &Change) {
        let mut style = self.caret_style(text, at).cloned().unwrap_or_default();
        change.apply(&mut style);
        self.typing = Some(style);
    }

    /// Клавиатурная команда и ввод символа могут прийти в одном кадре.
    pub(super) fn before_input(
        &mut self,
        ui: &Ui,
        base: Appearance<'_>,
        text: &str,
        composing: bool,
    ) -> Option<Key> {
        if self.picking {
            return None;
        }
        if composing
            || self.typing.is_some() && ui.input(|input| input.events.iter().any(abandons_typing))
        {
            self.typing = None;
        }
        if composing {
            return None;
        }
        let key = self.shortcut(ui)?;
        if let Some(cursor) = self.selection.filter(CCursorRange::is_empty) {
            let at = cursor.primary.index.0;
            let change = toggle(key, base.with(self.caret_style(text, at)))?;
            self.prepare_typing(text, at, &change);
            return None;
        }
        Some(key)
    }

    /// Первая вставка получает отложенный стиль. Дальнейшие буквы наследуют его от предыдущей.
    fn track_cursor(
        &mut self,
        current: Option<CCursorRange>,
        text: &str,
        changed: bool,
    ) -> Result<(), String> {
        if self.selection == current && !changed {
            return Ok(());
        }
        let previous = std::mem::replace(&mut self.selection, current);
        if let Some(style) = self.typing.take()
            && changed
            && let (Some(before), Some(after)) = (previous, current)
            && before.is_empty()
            && after.is_empty()
            && before.primary.index < after.primary.index
        {
            let range = before.primary.index.0..after.primary.index.0;
            self.attributes.ranges = format_range(text, &self.attributes.ranges, range, |s| {
                s.clone_from(&style);
            })?
            .into();
        }
        Ok(())
    }

    /// Забирает команды форматирования до их обработки самим полем.
    fn shortcut(&self, ui: &Ui) -> Option<Key> {
        ui.input_mut(|input| {
            let mut action = [Key::B, Key::I, Key::U]
                .into_iter()
                .find(|&key| input.consume_key(Modifiers::COMMAND, key));
            if self.selection.is_none() {
                return action;
            }
            // После Alt+Shift+5 winit может передать ещё один знак. Не вставляем его в подпись.
            let mut printable = false;
            input.events.retain(|event| {
                if std::mem::take(&mut printable)
                    && matches!(event, egui::Event::Text(s) if s.chars().count() == 1)
                {
                    return false;
                }
                let egui::Event::Key {
                    key,
                    physical_key,
                    modifiers,
                    pressed: true,
                    repeat,
                } = event
                else {
                    return true;
                };
                // В разных раскладках Shift меняет печатный знак, физические клавиши остаются теми же.
                let punctuation = physical_key.unwrap_or(*key);
                if modifiers.matches_exact(Modifiers::COMMAND | Modifiers::SHIFT)
                    && matches!(punctuation, Key::Period | Key::Comma)
                {
                    action = Some(punctuation);
                    return false;
                }
                if modifiers.alt
                    && modifiers.shift
                    && (*key == Key::Num5 || *physical_key == Some(Key::Num5))
                {
                    printable = !modifiers.command && !modifiers.ctrl;
                    if !repeat {
                        action = Some(Key::Num5);
                    }
                    return false;
                }
                true
            });
            action
        })
    }

    /// При каретке команда фрагмента относится к будущему набору, при выделении к текущим символам.
    fn apply_selection(
        &mut self,
        text: &str,
        range: std::ops::Range<usize>,
        change: &Change,
        selected: paragraph::Selection,
        leading: f32,
    ) -> Result<(), String> {
        if range.is_empty() {
            self.prepare_typing(text, range.start, change);
            return Ok(());
        }
        self.attributes.ranges =
            format_range(text, &self.attributes.ranges, range, |s| change.apply(s))?.into();
        if let Change::Leading(value) = change {
            selected.leading(&mut self.attributes.paragraphs, leading, *value);
        }
        Ok(())
    }

    /// Меняет текущую версию черновика без отдельной записи в историю документа.
    pub(super) fn apply(
        &mut self,
        ctx: &egui::Context,
        text: &str,
        base: Appearance<'_>,
        options: &TextOptions,
        action: Action,
    ) -> Result<(), String> {
        let Some(range) = self.range(text) else {
            return Ok(());
        };
        let selected = paragraph::Selection::new(text, &range);
        self.remember(ctx, text);
        match action {
            Action::Inline(change) => {
                self.apply_selection(text, range, &change, selected, base.line_height)?;
            }
            Action::Align(value) => self.attributes.paragraphs.update(selected.indices(), |p| {
                p.align = (value != options.align).then_some(value);
            }),
            Action::Direction(value) => {
                self.attributes.paragraphs.update(selected.indices(), |p| {
                    p.direction = (value != options.direction).then_some(value);
                });
            }
            Action::Growth(value) => self.attributes.growth = value,
            Action::Vertical(value) => self.attributes.vertical_align = value,
        }
        self.remember(ctx, text);
        ctx.request_repaint();
        Ok(())
    }

    /// Проверяет, что выделение по-прежнему принадлежит редактируемому тексту.
    fn range(&self, text: &str) -> Option<std::ops::Range<usize>> {
        let selected = self.selection?.as_sorted_char_range();
        let span = selected.start.0..selected.end.0;
        (span.end <= text.chars().count()).then_some(span)
    }

    /// Передаёт сочетания клавиш и команды панели выделения тому же черновику, что и инспектор.
    pub(super) fn finish_input(
        &mut self,
        response: &Response,
        area: Rect,
        text: &str,
        base: Appearance<'_>,
        options: &TextOptions,
        shortcut: Option<Key>,
    ) -> Result<bool, String> {
        let ctx = &response.ctx;
        let Some(mut state) = egui::TextEdit::load_state(ctx, response.id) else {
            return Ok(false);
        };
        if self.picking || egui::Popup::is_any_open(ctx) && !self.palette {
            return Ok(false);
        }
        if response.has_focus() && !self.palette {
            if response.clicked() {
                self.typing = None;
            }
            self.track_cursor(state.cursor.char_range(), text, response.changed())?;
        }
        let Some(cursor) = self.selection.filter(|c| !c.is_empty()) else {
            return Ok(false);
        };
        let style = self.values(text, base, options).style;
        let where_to = if response.rect.top() - area.top() < 54. {
            response.rect.left_bottom() + egui::vec2(0., 6.)
        } else {
            response.rect.left_top() - egui::vec2(0., 52.)
        };
        let mut action = None;
        let bar = egui::Area::new(response.id.with("format"))
            .fixed_pos(where_to)
            .constrain_to(area.shrink(4.))
            .order(egui::Order::Foreground)
            .movable(false)
            .show(&response.ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.;
                        let compact = area.width() < 700.;
                        ui.spacing_mut().button_padding.x = if compact { 4. } else { 7. };
                        action = selection_controls(ui, style, compact);
                    });
                });
            });
        let mut active = bar.response.contains_pointer() || self.palette;
        let change = action.or_else(|| shortcut.and_then(|key| toggle(key, style)));
        self.palette = egui::Popup::is_any_open(ctx) && active;
        if let Some(change) = change {
            self.apply(ctx, text, base, options, Action::Inline(change))?;
            active = true;
        }
        if active && !self.palette {
            state.cursor.set_char_range(Some(cursor));
            egui::TextEdit::store_state(ctx, response.id, state);
            response.request_focus();
        }
        Ok(active)
    }
}

/// Вставка из буфера и IME сохраняют собственный способ ввода. Перемещение отменяет ожидание.
fn abandons_typing(event: &egui::Event) -> bool {
    match event {
        egui::Event::Paste(_) | egui::Event::Cut | egui::Event::Ime(_) => true,
        egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => {
            matches!(
                key,
                Key::ArrowUp
                    | Key::ArrowDown
                    | Key::ArrowLeft
                    | Key::ArrowRight
                    | Key::Home
                    | Key::End
                    | Key::PageUp
                    | Key::PageDown
                    | Key::Enter
                    | Key::Escape
                    | Key::Tab
                    | Key::Delete
                    | Key::Backspace
            ) || *key == Key::A && modifiers.command
        }
        _ => false,
    }
}

/// У Source Sans Pro в Penpot вариант 600 ещё не считается включённым жирным начертанием.
const fn bold(weight: u16) -> bool {
    weight >= 700
}

/// Переключает один атрибут поверх стиля выделения или позиции ввода.
fn toggle(key: Key, current: Appearance<'_>) -> Option<Change> {
    match key {
        Key::B => Some(Change::Weight(if bold(current.weight) { 400 } else { 700 })),
        Key::I => Some(Change::Italic(!current.italic)),
        Key::Period => Some(Change::Size((current.size + 1.).min(1024.))),
        Key::Comma => Some(Change::Size((current.size - 1.).max(1.))),
        Key::U | Key::Num5 => {
            let kind = if key == Key::U {
                Decoration::Underline
            } else {
                Decoration::Strikethrough
            };
            Some(Change::Decoration(if current.decoration == kind {
                Decoration::None
            } else {
                kind
            }))
        }
        _ => None,
    }
}

pub enum Change {
    Weight(u16),
    Family(String, Option<(u16, bool)>),
    Variant(u16, bool),
    Leading(f32),
    Tracking(f32),
    Case(LetterCase),
    Typography(String, Arc<Typography>),
    Italic(bool),
    Decoration(Decoration),
    Size(f32),
    Paint {
        color: Option<String>,
        gradient: Option<etch_core::gradient::Gradient>,
        opacity: Option<f32>,
    },
    Reset,
}

impl Change {
    /// Общая правка снимает только выбранное свойство с фрагментов, сохраняя остальные отличия.
    fn inherit(&self, local: &mut InlineStyle) {
        match self {
            Self::Weight(_) => local.weight = None,
            Self::Family(_, face) => {
                local.family = None;
                if face.is_some() {
                    local.weight = None;
                    local.italic = None;
                }
            }
            Self::Variant(_, _) => {
                local.weight = None;
                local.italic = None;
            }
            Self::Leading(_) => local.line_height = None,
            Self::Tracking(_) => local.tracking = None,
            Self::Case(_) => local.case = None,
            Self::Italic(_) => local.italic = None,
            Self::Size(_) => local.size = None,
            Self::Decoration(_) => {
                local.decoration = None;
                return;
            }
            Self::Typography(..) | Self::Paint { .. } | Self::Reset => return,
        }
        local.typography = None;
    }

    /// Правка выделения сохраняет текущие параметры стиля при отсоединении от ресурса.
    fn apply(&self, target: &mut InlineStyle) {
        if matches!(
            self,
            Self::Weight(_)
                | Self::Italic(_)
                | Self::Size(_)
                | Self::Family(..)
                | Self::Variant(_, _)
                | Self::Leading(_)
                | Self::Tracking(_)
                | Self::Case(_)
        ) {
            target.typography = None;
        }
        match *self {
            Self::Weight(value) => target.weight = Some(value),
            Self::Family(ref value, face) => {
                target.family = Some(value.clone());
                if let Some((weight, italic)) = face {
                    target.weight = Some(weight);
                    target.italic = Some(italic);
                }
            }
            Self::Variant(weight, italic) => {
                target.weight = Some(weight);
                target.italic = Some(italic);
            }
            Self::Leading(value) => target.line_height = Some(value),
            Self::Tracking(value) => target.tracking = Some(value),
            Self::Case(value) => target.case = Some(value),
            Self::Typography(ref id, ref style) => {
                target.typography = Some(id.clone());
                style.apply_to_range(target);
            }
            Self::Italic(value) => target.italic = Some(value),
            Self::Decoration(value) => target.decoration = Some(value),
            Self::Size(value) => target.size = Some(value),
            Self::Paint {
                ref color,
                ref gradient,
                opacity,
            } => {
                if let Some(color) = color {
                    target.fill = Some(color.clone());
                }
                if let Some(gradient) = gradient {
                    target.gradient.clone_from(gradient);
                }
                if let Some(opacity) = opacity {
                    target.fill_opacity = Some(opacity);
                }
            }
            Self::Reset => *target = InlineStyle::default(),
        }
    }
}

/// Команда панели различает свойства символов, абзаца и всей рамки.
pub enum Action {
    Inline(Change),
    Align(Align),
    Direction(Direction),
    Growth(Growth),
    Vertical(VerticalAlign),
}

impl Action {
    /// При закрытом редакторе свойства меняются сразу на всём слое.
    pub(crate) fn layer(
        self,
        options: &TextOptions,
        text: &str,
        ranges: &[TextRange],
    ) -> Result<Properties, String> {
        let mut fields = Properties::default();
        if let Self::Inline(change) = &self
            && !ranges.is_empty()
        {
            let inherited = format_range(text, ranges, 0..text.chars().count(), |local| {
                change.inherit(local);
            })?;
            if inherited != ranges {
                fields.ranges = Some(inherited);
            }
        }
        let mut next = options.clone();
        match self {
            Self::Inline(change) => match change {
                Change::Family(name, face) => {
                    fields.family = Some(name);
                    if let Some((weight, italic)) = face {
                        fields.weight = Some(weight);
                        next.italic = italic;
                    }
                }
                Change::Size(value) => fields.size = Some(value),
                Change::Variant(weight, italic) => {
                    fields.weight = Some(weight);
                    next.italic = italic;
                }
                Change::Weight(value) => fields.weight = Some(value),
                Change::Tracking(value) => fields.tracking = Some(value),
                Change::Leading(value) => {
                    fields.line_height = Some(value);
                    next.paragraphs.reset(|p| p.line_height = None);
                }
                Change::Case(value) => next.case = value,
                Change::Italic(value) => next.italic = value,
                Change::Decoration(value) => next.decoration = value,
                Change::Typography(id, _) => next.style = Some(id),
                Change::Paint {
                    color,
                    gradient,
                    opacity,
                } => {
                    fields.fill = color;
                    fields.gradient = gradient;
                    fields.fill_opacity = opacity;
                }
                Change::Reset => next.style = None,
            },
            Self::Align(value) => {
                next.align = value;
                next.paragraphs.reset(|p| p.align = None);
            }
            Self::Direction(value) => {
                next.direction = value;
                next.paragraphs.reset(|p| p.direction = None);
            }
            Self::Growth(value) => next.growth = value,
            Self::Vertical(value) => next.vertical_align = value,
        }
        fields.text_options = (next != *options).then_some(next);
        Ok(fields)
    }
}

fn format_button(ui: &mut Ui, compact: bool, label: &str, key: Key, selected: bool) -> bool {
    let modifiers = if key == Key::Num5 {
        Modifiers::ALT.plus(Modifiers::SHIFT)
    } else {
        Modifiers::COMMAND
    };
    let tooltip = format!("{label} · {}", style::shortcut(ui, modifiers, key));
    let title = match (compact, key) {
        (true, Key::B) => egui::RichText::new("B").strong(),
        (true, Key::I) => egui::RichText::new("I").italics(),
        (true, Key::U) => egui::RichText::new("U").underline(),
        (true, Key::Num5) => egui::RichText::new("S").strikethrough(),
        _ => egui::RichText::new(label),
    };
    let button = ui.selectable_label(selected, title);
    if compact {
        button.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
        });
    }
    button.on_hover_text(tooltip).clicked()
}

/// Показывает доступное сочетание у существующих кнопок изменения размера.
fn size_button(ui: &mut Ui, title: &str, label: &str, key: Key) -> bool {
    let keys = style::shortcut(ui, Modifiers::COMMAND | Modifiers::SHIFT, key);
    ui.button(title)
        .on_hover_text(format!("{label} · {keys}"))
        .clicked()
}

/// Команды для выделенного фрагмента используют ту же обработку, что и сочетания клавиш.
fn selection_controls(ui: &mut Ui, current: Appearance<'_>, compact: bool) -> Option<Change> {
    let mut key = None;
    for (label, command, selected) in [
        ("Жирный", Key::B, bold(current.weight)),
        ("Курсив", Key::I, current.italic),
        (
            "Подчеркнуть",
            Key::U,
            current.decoration == Decoration::Underline,
        ),
        (
            "Зачеркнуть",
            Key::Num5,
            current.decoration == Decoration::Strikethrough,
        ),
    ] {
        if format_button(ui, compact, label, command, selected) {
            key = Some(command);
        }
    }
    let mut action = key.and_then(|key| toggle(key, current));
    ui.separator();
    if size_button(ui, "−", "Уменьшить шрифт", Key::Comma) {
        action = toggle(Key::Comma, current);
    }
    ui.label(crate::panels::decimal(current.size));
    if size_button(ui, "+", "Увеличить шрифт", Key::Period) {
        action = toggle(Key::Period, current);
    }
    ui.separator();
    colors(ui, current).or(action)
}

/// Выбирает цвет, градиент или сброс локальных атрибутов.
fn colors(ui: &mut Ui, current: Appearance<'_>) -> Option<Change> {
    let mut action = None;
    let mut srgb = etch_core::document::rgb(current.fill).unwrap_or([0; 3]);
    if ui
        .color_edit_button_srgb(&mut srgb)
        .on_hover_text("Цвет текста")
        .changed()
    {
        action = Some(solid(srgb));
    }
    let menu = ui.menu_button("◩", |ui| {
        for (radial, name) in [(false, "Линейный"), (true, "Радиальный")] {
            if ui.button(format!("{name} градиент фрагмента")).clicked() {
                let gradient = style::gradient(current.fill, current.gradient, radial);
                action = Some(Change::Paint {
                    color: gradient
                        .ramp()
                        .and_then(|r| r.stops.first())
                        .map(|s| s.color.clone()),
                    gradient: Some(gradient),
                    opacity: None,
                });
                ui.close();
            }
        }
    });
    menu.response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Градиент фрагмента")
    });
    menu.response.on_hover_text("Градиент текста");
    for (name, rgb) in [
        ("Коралл", [255, 120, 90]),
        ("Синий", [0, 122, 235]),
        ("Чёрный", [20, 20, 22]),
        ("Белый", [255, 255, 255]),
    ] {
        let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(21.), egui::Sense::click());
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name));
        let [red, green, blue] = rgb;
        let border = if response.hovered() || srgb == rgb {
            ui.visuals().selection.stroke
        } else {
            ui.visuals().widgets.inactive.bg_stroke
        };
        ui.painter().circle(
            rect.center(),
            8.,
            egui::Color32::from_rgb(red, green, blue),
            border,
        );
        if response.on_hover_text(name).clicked() {
            action = Some(solid(rgb));
        }
    }
    if ui
        .button("Сбросить")
        .on_hover_text("Вернуть стиль слоя")
        .clicked()
    {
        action = Some(Change::Reset);
    }
    action
}

/// Выбор однотонной заливки сохраняет прозрачность фрагмента.
fn solid([red, green, blue]: [u8; 3]) -> Change {
    Change::Paint {
        color: Some(format!("#{red:02X}{green:02X}{blue:02X}")),
        gradient: Some(etch_core::gradient::Gradient::None),
        opacity: None,
    }
}
