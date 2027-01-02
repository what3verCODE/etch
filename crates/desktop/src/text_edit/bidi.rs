//! Связь между порядком символов в документе и положением графем в открытой подписи.
use super::formatting::Attributes;
use crate::style::Fonts;
use eframe::egui::{
    self, Galley, Id, Rect, Response, TextEdit, Ui, Vec2,
    text::{CCursor, CCursorRange, CharIndex},
    text_edit::TextEditOutput,
    text_selection::{text_cursor_state::cursor_rect, visuals},
};
use etch_core::text::{Appearance, Direction, Paragraph, TextOptions, TextRange};
use std::{ops::Range, sync::Arc};

/// Логическая строка остаётся у поля ввода и служит источником копирования, удаления и истории.
pub(super) struct Field<'a> {
    pub(super) base: Appearance<'a>,
    pub(super) fonts: &'a Fonts,
    pub(super) options: &'a TextOptions,
    pub(super) zoom: f32,
    pub(super) width: f32,
    pub(super) size: Vec2,
    pub(super) align: egui::Align2,
}

/// Координаты в обоих порядках отсчитываются в символах, включая явные переводы строк.
struct Cell {
    source: Range<usize>,
    view: Range<usize>,
    rtl: bool,
}

struct Line {
    source: Range<usize>,
    view: Range<usize>,
    cells: Vec<Cell>,
}

#[derive(Default)]
struct Display {
    text: String,
    lines: Vec<Line>,
    ranges: Vec<TextRange>,
    paragraphs: Vec<Paragraph>,
}

impl Display {
    /// Сохраняет переносы исходной раскладки, чтобы перестановка знаков не затронула соседние строки.
    fn project(logical: &Galley, attributes: &Attributes, direction: Direction) -> Self {
        let mut result = Self::default();
        let mut start = 0;
        let mut shown = 0;
        let paragraphs = logical.rows.chunk_by(|prev, _| !prev.ends_with_newline);
        for (index, (rows, text)) in paragraphs.zip(logical.text().split('\n')).enumerate() {
            let settings = attributes.paragraphs.at(index);
            let base = if settings.direction.unwrap_or(direction).right_to_left(text) {
                Direction::Rtl
            } else {
                Direction::Ltr
            };
            // После шейпинга несколько глифов могут ссылаться на одну букву. Символы берём из исходного текста.
            let mut chars = text.chars();
            for row in rows {
                if !result.lines.is_empty() {
                    result.text.push('\n');
                    shown += 1;
                }
                result.paragraphs.push(Paragraph {
                    index: result.lines.len(),
                    direction: Some(base),
                    ..settings
                });
                let part = chars.by_ref().take(row.glyphs.len()).collect::<String>();
                let end = start + part.chars().count();
                let mut line = Line {
                    source: start..end,
                    view: shown..shown,
                    cells: Vec::new(),
                };
                for glyph in base.visual_graphemes(&part) {
                    let at = start + glyph.offset;
                    let len = glyph.text.chars().count();
                    let view = shown..shown + len;
                    result.project_style(&attributes.ranges, at, &view);
                    result.text.push_str(&glyph.text);
                    line.cells.push(Cell {
                        source: at..at + len,
                        view,
                        rtl: glyph.rtl,
                    });
                    shown += len;
                }
                line.view.end = shown;
                result.lines.push(line);
                start = end + usize::from(row.ends_with_newline);
            }
        }
        result
    }

    /// Объединяет смежные буквы с одинаковым оформлением, не меняя диапазоны документа.
    fn project_style(&mut self, ranges: &[TextRange], at: usize, view: &Range<usize>) {
        let index = ranges.partition_point(|range| range.end <= at);
        let Some(range) = ranges.get(index).filter(|range| range.start <= at) else {
            return;
        };
        if let Some(last) = self.ranges.last_mut()
            && last.end == view.start
            && last.style == range.style
        {
            last.end = view.end;
        } else {
            self.ranges.push(TextRange {
                start: view.start,
                end: view.end,
                style: range.style.clone(),
            });
        }
    }

    /// Визуальный перенос заменяет конец строки только в копии для рисования.
    fn layout(
        &mut self,
        ui: &Ui,
        field: &Field<'_>,
        logical: &Galley,
        mut attributes: Attributes,
    ) -> Arc<Galley> {
        attributes.ranges = std::mem::take(&mut self.ranges).into();
        attributes.paragraphs = std::mem::take(&mut self.paragraphs).into_iter().collect();
        let job = attributes.layout(
            &self.text,
            field.base,
            field.zoom,
            f32::INFINITY,
            field.fonts,
        );
        let mut galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        attributes.position(&mut galley, field.width, field.options, Some(logical));
        attributes.gradients(&mut galley, field.base, field.align, field.size);
        galley
    }

    /// Переводит позицию на экране в границу целой графемы исходной строки.
    fn hit(&self, view: &Galley, point: Vec2) -> CCursor {
        let cursor = view.cursor_from_pos(point);
        let n = view.layout_from_cursor(cursor).row;
        let Some(line) = self.lines.get(n) else {
            return cursor;
        };
        let row = &view.rows[n];
        let x = point.x - row.pos.x;
        let edge = |offset| row.x_offset(CharIndex(offset - line.view.start));
        // Позиции глифов округляются до пикселя, ширина остаётся дробной. Берём середину зазора.
        let boundary = |end: usize| {
            let right = edge(end);
            row.glyphs
                .get(end - line.view.start - 1)
                .map_or(right, |glyph| f32::midpoint(glyph.max_x(), right))
        };
        let Some(cell) = line
            .cells
            .iter()
            .find(|c| x <= boundary(c.view.end))
            .or_else(|| line.cells.last())
        else {
            return CCursor::new(line.source.start);
        };
        let left = x < f32::midpoint(edge(cell.view.start), edge(cell.view.end));
        let index = if left == cell.rtl {
            cell.source.end
        } else {
            cell.source.start
        };
        CCursor {
            index: CharIndex(index),
            prefer_next_row: index < line.source.end,
        }
    }

    /// У границы двух направлений выбирает начало следующей буквы, в конце строки — край последней.
    fn caret(&self, logical: &Galley, cursor: CCursor) -> CCursor {
        let Some(line) = self.lines.get(logical.layout_from_cursor(cursor).row) else {
            return cursor;
        };
        let index = cursor.index.0;
        let at_end = index >= line.source.end;
        let Some(cell) = line.cells.iter().find(|c| {
            if at_end {
                c.source.end == line.source.end
            } else {
                c.source.contains(&index)
            }
        }) else {
            return CCursor::new(line.view.start);
        };
        CCursor::new(if at_end == cell.rtl {
            cell.view.start
        } else {
            cell.view.end
        })
    }

    /// Один непрерывный диапазон документа может занимать несколько раздельных участков на экране.
    fn select(&self, ui: &Ui, view: &mut Arc<Galley>, range: CCursorRange) {
        if range.is_empty() {
            return;
        }
        let [lo, hi] = range.sorted_cursors();
        let mut pending = None;
        let mut end = 0;
        let mut flush = |start: usize, stop: usize| {
            let visible = CCursorRange::two(CCursor::new(start), CCursor::new(stop));
            visuals::paint_text_selection(view, ui.visuals(), &visible, None);
        };
        for cell in self.lines.iter().flat_map(|line| &line.cells) {
            if cell.source.start < hi.index.0 && cell.source.end > lo.index.0 {
                pending.get_or_insert(cell.view.start);
                end = cell.view.end;
            } else if let Some(start) = pending.take() {
                flush(start, end);
            }
        }
        if let Some(start) = pending {
            flush(start, end);
        }
    }
}

impl Field<'_> {
    /// Обычные подписи обходятся одной раскладкой. Первая вставка справа налево учитывается в том же кадре.
    pub(super) fn needed(
        ui: &Ui,
        text: &str,
        attributes: &Attributes,
        options: &TextOptions,
    ) -> bool {
        options.direction.needs_reordering(text)
            || attributes
                .paragraphs
                .as_slice()
                .iter()
                .any(|p| p.direction == Some(Direction::Rtl))
            || ui.input(|input| {
                input.events.iter().any(|event| match event {
                    egui::Event::Text(s)
                    | egui::Event::Paste(s)
                    | egui::Event::Ime(
                        egui::ImeEvent::Preedit { text: s, .. } | egui::ImeEvent::Commit(s),
                    ) => Direction::Ltr.needs_reordering(s),
                    _ => false,
                })
            })
    }

    /// Обработчик egui сохраняет логические позиции ввода, визуальная раскладка отвечает за мышь и рисование.
    pub(super) fn show(
        &self,
        ui: &mut Ui,
        edit: TextEdit<'_>,
        id: Id,
        snapshot: &impl Fn(&str) -> Attributes,
        selection: Option<CCursorRange>,
    ) -> Response {
        let opacity = ui.opacity();
        let previous = TextEdit::load_state(ui.ctx(), id)
            .unwrap_or_default()
            .cursor;
        ui.set_opacity(0.);
        let mut output = edit.show(ui);
        ui.set_opacity(opacity);
        let attributes = snapshot(output.galley.text());
        let mut displayed = Display::project(&output.galley, &attributes, self.options.direction);
        let mut visible = displayed.layout(ui, self, &output.galley, attributes);
        let origin = output.galley_pos;
        let old = previous.char_range();
        if let Some(position) = output.response.interact_pointer_pos() {
            let hit = displayed.hit(&visible, position - origin);
            let mut cursor = previous;
            if cursor.pointer_interaction(
                ui,
                &output.response,
                hit,
                &output.galley,
                ui.is_being_dragged(id),
            ) {
                output.state.cursor = cursor;
                output.state.clone().store(ui.ctx(), id);
            }
        }
        let current = output.state.cursor.char_range();
        if let Some(range) = selection.or_else(|| current.filter(|_| output.response.has_focus())) {
            displayed.select(ui, &mut visible, range);
        }
        let painter = ui.painter_at(output.text_clip_rect.expand(1.));
        painter.galley(origin, Arc::clone(&visible), ui.visuals().text_color());
        if output.response.has_focus()
            && let Some(range) = current
        {
            let caret = displayed.caret(&output.galley, range.primary);
            let rect = cursor_rect(&visible, &caret, 0.).translate(origin.to_vec2());
            draw_caret(ui, &output, &painter, rect, old != current);
        }
        output.response.response
    }
}

/// Системная подсказка IME и видимый курсор следуют за одной и той же позицией на экране.
fn draw_caret(ui: &Ui, output: &TextEditOutput, painter: &egui::Painter, rect: Rect, moved: bool) {
    let id = output.response.id;
    let changed = moved || output.response.changed();
    if changed {
        ui.scroll_to_rect(rect, None);
    }
    if ui.input(|input| input.focused) {
        let now = ui.input(|input| input.time);
        let elapsed = ui.ctx().data_mut(|data| {
            let last = data.get_temp_mut_or_insert_with(id.with("bidi-blink"), || now);
            if changed {
                *last = now;
            }
            now - *last
        });
        visuals::paint_text_cursor(ui, painter, rect, elapsed);
    }
    let global = ui
        .ctx()
        .layer_transform_to_global(ui.layer_id())
        .unwrap_or_default();
    ui.output_mut(|platform| {
        if let Some(ime) = &mut platform.ime {
            ime.cursor_rect = global * rect;
        }
    });
}
