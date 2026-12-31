//! Selection formatting stays local until the whole inline edit is committed.
use crate::style::{self, Fonts};
use eframe::egui::{
    self, Key, Modifiers, Rect, Response, Ui,
    text::{CCursorRange, LayoutJob},
};
use egui::util::undoer::{Settings, Undoer};
use etch_core::text::{Appearance, Decoration, InlineStyle, TextRange, format_range, remap, spans};
use std::sync::Arc;

pub struct Formatting {
    original: Arc<[TextRange]>,
    pub ranges: Arc<[TextRange]>,
    history: Undoer<(String, Arc<[TextRange]>)>,
    selection: Option<CCursorRange>,
    picking: bool,
}

impl Formatting {
    pub fn new(ranges: &[TextRange]) -> Self {
        let original: Arc<[TextRange]> = ranges.into();
        let limit = (4_194_304 / std::mem::size_of_val(ranges).max(1)).clamp(2, 50);
        Self {
            ranges: Arc::clone(&original),
            original,
            history: Undoer::with_settings(Settings {
                max_undos: limit,
                ..Settings::default()
            }),
            selection: None,
            picking: false,
        }
    }

    pub fn changed(&self) -> bool {
        self.original != self.ranges
    }

    pub fn current(&self, ranges: &[TextRange]) -> bool {
        self.original.as_ref() == ranges
    }

    pub fn fields(&self, old: &str, text: &str) -> Option<Vec<TextRange>> {
        (self.ranges.as_ref() != remap(old, text, &self.original)).then(|| self.ranges.to_vec())
    }

    pub fn before(&self, text: &str) -> Option<String> {
        (!self.ranges.is_empty()).then(|| text.to_owned())
    }

    pub fn update(&mut self, before: Option<&str>, text: &str) {
        if let Some(before) = before
            && before != text
        {
            self.ranges = remap(before, text, &self.ranges).into();
        }
    }

    // TextEdit's native history only knows the string. Keep both pieces in
    // one record so a typing undo cannot leave hidden styles on other letters.
    pub fn history(&mut self, ui: &Ui, text: &mut String) {
        let now = ui.input(|input| input.time);
        let record = (text.clone(), Arc::clone(&self.ranges));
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
        if let Some((previous, ranges)) = restored {
            text.clone_from(previous);
            self.ranges = Arc::clone(ranges);
            self.selection = None;
        }
    }

    fn remember(&mut self, ui: &Ui, text: &str) {
        let record = (text.to_owned(), Arc::clone(&self.ranges));
        self.history
            .feed_state(ui.input(|input| input.time), &record);
        self.history.add_undo(&record);
    }

    pub fn layout(
        &self,
        text: &str,
        base: Appearance<'_>,
        scale: f32,
        width: f32,
        fonts: &Fonts,
    ) -> LayoutJob {
        let mut job = LayoutJob::default();
        job.wrap.max_width = width;
        for (part, local) in spans(text, &self.ranges, 0) {
            let style = base.with(local);
            let tint = style::color(style.fill).gamma_multiply(style.fill_opacity);
            let mut format = style::text_format(style, scale, tint);
            if !fonts
                .definitions
                .families
                .contains_key(&format.font_id.family)
            {
                // A just-selected weight may only be loaded after commit on the worker.
                format.font_id = style::font(format.font_id.size, style.weight >= 600);
            }
            job.append(part, 0., format);
        }
        job
    }

    pub fn shortcut(&self, ui: &Ui) -> Option<Key> {
        ui.input_mut(|input| {
            let mut action = [Key::B, Key::I, Key::U]
                .into_iter()
                .find(|&key| input.consume_key(Modifiers::COMMAND, key));
            if self.selection.is_none() {
                return action;
            }
            // Winit also reports the printable character (usually "%") after
            // Alt+Shift+5. Consume only this key's accompanying text event.
            let mut printable = false;
            input.events.retain(|event| {
                if std::mem::take(&mut printable)
                    && matches!(event, egui::Event::Text(s) if s.chars().count() == 1)
                {
                    return false;
                }
                if let egui::Event::Key {
                    key,
                    physical_key,
                    modifiers,
                    pressed: true,
                    repeat,
                } = event
                    && modifiers.alt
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

    pub fn toolbar(
        &mut self,
        ui: &Ui,
        response: &Response,
        area: Rect,
        text: &str,
        base: Appearance<'_>,
        shortcut: Option<Key>,
    ) -> Result<bool, String> {
        let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) else {
            return Ok(false);
        };
        if response.has_focus() && !self.picking {
            self.selection = state.cursor.char_range().filter(|range| !range.is_empty());
        }
        let Some(cursor) = self.selection else {
            return Ok(false);
        };
        let selected = cursor.as_sorted_char_range();
        let range = selected.start.0..selected.end.0;
        if range.end > text.chars().count() || range.is_empty() {
            self.selection = None;
            return Ok(false);
        }
        let style = {
            let mut styles = spans(cursor.slice_str(text), &self.ranges, range.start)
                .map(|(_, local)| base.with(local));
            let mut first = styles.next().unwrap_or(base);
            if first.decoration != Decoration::None
                && styles.any(|part| part.decoration != first.decoration)
            {
                first.decoration = Decoration::None;
            }
            first
        };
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
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.;
                        let compact = area.width() < 700.;
                        ui.spacing_mut().button_padding.x = if compact { 4. } else { 7. };
                        action = controls(ui, style, shortcut, compact);
                    });
                });
            });
        let mut active = bar.response.contains_pointer() || self.picking;
        self.picking = egui::Popup::is_any_open(ui.ctx()) && active;
        if let Some(change) = action {
            if !self.picking {
                self.remember(ui, text);
            }
            self.ranges = format_range(text, &self.ranges, range, |s| change.apply(s))?.into();
            if !self.picking {
                self.remember(ui, text);
            }
            active = true;
            ui.ctx().request_repaint();
        }
        if active && !self.picking {
            state.cursor.set_char_range(Some(cursor));
            egui::TextEdit::store_state(ui.ctx(), response.id, state);
            response.request_focus();
        }
        Ok(active)
    }
}

#[derive(Clone, Copy)]
enum Change {
    Weight(u16),
    Italic(bool),
    Decoration(Decoration),
    Size(f32),
    Color([u8; 3]),
    Reset,
}

impl Change {
    fn apply(self, target: &mut InlineStyle) {
        if matches!(self, Self::Weight(_) | Self::Italic(_) | Self::Size(_)) {
            target.typography = None;
        }
        match self {
            Self::Weight(value) => target.weight = Some(value),
            Self::Italic(value) => target.italic = Some(value),
            Self::Decoration(value) => target.decoration = Some(value),
            Self::Size(value) => target.size = Some(value),
            Self::Color([red, green, blue]) => {
                target.fill = Some(format!("#{red:02X}{green:02X}{blue:02X}"));
            }
            Self::Reset => *target = InlineStyle::default(),
        }
    }
}

fn format_button(ui: &mut Ui, compact: bool, label: &str, key: Key, selected: bool) -> bool {
    let tooltip = if key == Key::Num5 {
        format!("{label} · Alt+Shift+5")
    } else {
        format!("{label} · Ctrl+{}", key.name())
    };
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

fn controls(
    ui: &mut Ui,
    current: Appearance<'_>,
    shortcut: Option<Key>,
    compact: bool,
) -> Option<Change> {
    let mut action = None;
    let bold = current.weight >= 600;
    let mut toggle = |label: &str, key: Key, selected: bool, change: Change| {
        if format_button(ui, compact, label, key, selected) || shortcut == Some(key) {
            action = Some(change);
        }
    };
    toggle(
        "Жирный",
        Key::B,
        bold,
        Change::Weight(if bold { 400 } else { 700 }),
    );
    toggle(
        "Курсив",
        Key::I,
        current.italic,
        Change::Italic(!current.italic),
    );
    for (label, key, kind) in [
        ("Подчеркнуть", Key::U, Decoration::Underline),
        ("Зачеркнуть", Key::Num5, Decoration::Strikethrough),
    ] {
        let active = current.decoration == kind;
        toggle(
            label,
            key,
            active,
            Change::Decoration(if active { Decoration::None } else { kind }),
        );
    }
    ui.separator();
    if ui.button("−").on_hover_text("Уменьшить шрифт").clicked() {
        action = Some(Change::Size((current.size - 1.).max(1.)));
    }
    ui.label(format!("{}", current.size));
    if ui.button("+").on_hover_text("Увеличить шрифт").clicked() {
        action = Some(Change::Size((current.size + 1.).min(1024.)));
    }
    ui.separator();
    let mut srgb = etch_core::document::rgb(current.fill).unwrap_or([0; 3]);
    if ui
        .color_edit_button_srgb(&mut srgb)
        .on_hover_text("Цвет выделенного текста")
        .changed()
    {
        action = Some(Change::Color(srgb));
    }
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
            action = Some(Change::Color(rgb));
        }
    }
    if ui
        .button("Сбросить")
        .on_hover_text("Вернуть стиль слоя для выделения")
        .clicked()
    {
        action = Some(Change::Reset);
    }
    action
}
