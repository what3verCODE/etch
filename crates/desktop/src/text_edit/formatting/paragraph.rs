//! Значения общих полей типографики для слоя и текущего выделения.
use super::Formatting;
use etch_core::text::{
    Align, Appearance, Decoration, Direction, Growth, Paragraphs, TextOptions, VerticalAlign, spans,
};
use std::ops::{Range, RangeInclusive};

/// Абзац в конце выделения тоже включён, даже если выделение доходит до его начала.
#[derive(Clone, Copy)]
pub(super) struct Selection {
    first: usize,
    last: usize,
}

impl Selection {
    /// egui отсчитывает символы Unicode, включая жёсткие переводы строки.
    pub(super) fn new(text: &str, range: &Range<usize>) -> Self {
        let mut chars = text.chars();
        let first = chars
            .by_ref()
            .take(range.start)
            .filter(|&ch| ch == '\n')
            .count();
        let last = first + chars.take(range.len()).filter(|&ch| ch == '\n').count();
        Self { first, last }
    }

    /// Возвращает номера всех абзацев, которых касается текущая команда.
    pub(super) const fn indices(self) -> RangeInclusive<usize> {
        self.first..=self.last
    }

    /// Сохраняет только отличие от общего интерлиньяжа слоя.
    pub(super) fn leading(self, paragraphs: &mut Paragraphs, base: f32, value: f32) {
        paragraphs.update(self.indices(), |p| {
            p.line_height = (base.to_bits() != value.to_bits()).then_some(value);
        });
    }
}

/// Каждое числовое поле может содержать собственный набор значений.
#[derive(Default)]
pub(super) struct Mixed {
    pub(super) size: bool,
    pub(super) tracking: bool,
    pub(super) leading: bool,
}

/// Поля со смешанными значениями не показывают один из вариантов как выбранный.
pub struct Values<'a> {
    pub(crate) style: Appearance<'a>,
    pub(super) align: Option<Align>,
    pub(super) direction: Option<Direction>,
    pub(super) vertical: VerticalAlign,
    pub(super) growth: Growth,
    pub(super) mixed_family: bool,
    pub(super) mixed_face: bool,
    pub(super) mixed: Mixed,
}

impl<'a> Values<'a> {
    /// Общие поля относятся ко всей рамке, когда редактирование текста завершено.
    pub(crate) fn layer(
        style: Appearance<'a>,
        options: &TextOptions,
        text: &'a str,
        ranges: &'a [etch_core::text::TextRange],
    ) -> Self {
        let mut values = Self::base(style, options);
        if !ranges.is_empty() || !options.paragraphs.is_empty() {
            values.fragments(text, ranges, &options.paragraphs, 0, 0);
        }
        values
    }

    /// Показывает базовые параметры, пока в новом поле ещё нет каретки.
    fn base(style: Appearance<'a>, options: &TextOptions) -> Self {
        let custom = options.paragraphs.as_slice();
        Self {
            style,
            align: custom
                .iter()
                .all(|p| p.align.is_none())
                .then_some(options.align),
            direction: custom
                .iter()
                .all(|p| p.direction.is_none())
                .then_some(options.direction),
            vertical: options.vertical_align,
            growth: options.growth,
            mixed_face: false,
            mixed_family: false,
            mixed: Mixed::default(),
        }
    }

    /// Отдельные значения не превращают весь фрагмент в смешанный по остальным свойствам.
    fn compare(&mut self, next: Appearance<'_>) {
        let first = &mut self.style;
        self.mixed_family |= next.family != first.family;
        self.mixed_face |= (next.weight, next.italic) != (first.weight, first.italic);
        if next.decoration != first.decoration {
            first.decoration = Decoration::None;
        }
        if next.case != first.case {
            first.case = etch_core::text::LetterCase::None;
        }
        self.mixed.size |= next.size.to_bits() != first.size.to_bits();
        self.mixed.tracking |= next.tracking.to_bits() != first.tracking.to_bits();
        self.mixed.leading |= next.line_height.to_bits() != first.line_height.to_bits();
    }

    /// Учитывает ручные переносы внутри выделенного текста и локальные стили с обеих сторон.
    fn fragments(
        &mut self,
        text: &'a str,
        ranges: &'a [etch_core::text::TextRange],
        paragraphs: &Paragraphs,
        mut offset: usize,
        first: usize,
    ) {
        let base = self.style;
        let mut start = true;
        for (index, line) in text.split_inclusive('\n').enumerate() {
            let paragraph = paragraphs.at(first + index);
            for (_, local) in spans(line, ranges, offset) {
                let style = base.in_paragraph(paragraph, local);
                if start {
                    start = false;
                    self.style = style;
                } else {
                    self.compare(style);
                }
            }
            offset += line.chars().count();
        }
    }
}

impl Formatting {
    /// В режиме редактирования панель следует за кареткой и выделением на холсте.
    pub(crate) fn values<'a>(
        &'a self,
        text: &'a str,
        base: Appearance<'a>,
        options: &TextOptions,
    ) -> Values<'a> {
        let mut values = Values::base(base, options);
        values.vertical = self.attributes.vertical_align;
        values.growth = self.attributes.growth;
        let (Some(cursor), Some(range)) = (self.selection, self.range(text)) else {
            return values;
        };
        let selected = Selection::new(text, &range);
        let paragraphs = &self.attributes.paragraphs;
        let first = paragraphs.at(selected.first);
        let align = first.align.unwrap_or(options.align);
        let direction = first.direction.unwrap_or(options.direction);
        values.align = Some(align);
        values.direction = Some(direction);
        for index in selected.indices().skip(1) {
            let next = paragraphs.at(index);
            if next.align.unwrap_or(options.align) != align {
                values.align = None;
            }
            if next.direction.unwrap_or(options.direction) != direction {
                values.direction = None;
            }
        }
        if range.is_empty() {
            values.style = base.in_paragraph(first, self.caret_style(text, range.start));
        } else {
            values.fragments(
                cursor.slice_str(text),
                &self.attributes.ranges,
                paragraphs,
                range.start,
                selected.first,
            );
        }
        values
    }
}
