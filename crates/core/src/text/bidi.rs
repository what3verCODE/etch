//! Порядок показа меняется независимо от исходного текста и индексов выделения.
use super::{Appearance, RunCursor, TextRange};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use unicode_bidi::{BidiClass, Level, ParagraphBidiInfo, bidi_class};
use unicode_segmentation::UnicodeSegmentation as _;

/// Базовое направление абзаца. Выравнивание в рамке задаётся независимо.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    Ltr,
    Rtl,
    Auto,
}

impl Direction {
    /// При автоматическом выборе первую сильную букву определяет алгоритм Unicode.
    #[must_use]
    pub fn right_to_left(self, text: &str) -> bool {
        match self {
            Self::Ltr => false,
            Self::Rtl => true,
            Self::Auto => unicode_bidi::get_base_direction(text) == unicode_bidi::Direction::Rtl,
        }
    }

    /// Пропускает анализ и выделение памяти для обычного текста слева направо.
    #[must_use]
    pub fn needs_reordering(self, text: &str) -> bool {
        self == Self::Rtl
            || text.chars().any(|c| {
                c >= '\u{590}'
                    && matches!(
                        bidi_class(c),
                        BidiClass::R
                            | BidiClass::AL
                            | BidiClass::AN
                            | BidiClass::RLE
                            | BidiClass::RLO
                            | BidiClass::RLI
                    )
            })
    }
}

/// Одна графема в порядке показа. Смещение отсчитывается в символах исходной строки.
pub struct VisualGrapheme<'a> {
    pub offset: usize,
    pub text: Cow<'a, str>,
    pub rtl: bool,
}

/// Парные скобки и другие отражаемые знаки меняют начертание только в нечётном уровне Unicode.
fn mirror(ch: char) -> char {
    unicode_bidi_mirroring::get_mirrored(ch).unwrap_or(ch)
}

impl Direction {
    /// Возвращает порядок для редактирования без перестановки исходных символов и разрыва графем.
    #[must_use]
    pub fn visual_graphemes(self, line: &str) -> Vec<VisualGrapheme<'_>> {
        if line.is_empty() {
            return Vec::new();
        }
        let base = if self.right_to_left(line) {
            Level::rtl()
        } else {
            Level::ltr()
        };
        let levels = ParagraphBidiInfo::new(line, Some(base)).reordered_levels(0..line.len());
        let mut offset = 0;
        let mut order = Vec::new();
        let mut parts = Vec::new();
        for (byte, text) in line.grapheme_indices(true) {
            order.push(levels[byte]);
            parts.push((offset, text));
            offset += text.chars().count();
        }
        ParagraphBidiInfo::reorder_visual(&order)
            .into_iter()
            .map(|index| {
                let (offset, text) = parts[index];
                let rtl = order[index].is_rtl();
                let text = if rtl && text.chars().any(|ch| mirror(ch) != ch) {
                    Cow::Owned(text.chars().map(mirror).collect())
                } else {
                    Cow::Borrowed(text)
                };
                VisualGrapheme { offset, text, rtl }
            })
            .collect()
    }
}

/// Выделяет графемы справа налево для отрисовки уже упорядоченной строки.
/// Иначе автоматическое определение направления в шейпере повторно переставит буквы.
pub fn display_segments(text: &str) -> impl Iterator<Item = &str> {
    let mut rtl = text
        .grapheme_indices(true)
        .filter(|(_, part)| Direction::Ltr.needs_reordering(part))
        .peekable();
    let mut start = 0;
    std::iter::from_fn(move || {
        if start == text.len() {
            return None;
        }
        let end = if let Some((at, part)) = rtl.next_if(|(at, _)| *at == start) {
            at + part.len()
        } else {
            rtl.peek().map_or(text.len(), |(at, _)| *at)
        };
        let segment = &text[start..end];
        start = end;
        Some(segment)
    })
}

/// Однонаправленная часть строки с исходным текстом для шейпера и уже раскрытыми стилями.
pub struct VisualRun<'a> {
    pub text: Cow<'a, str>,
    pub style: Appearance<'a>,
    pub rtl: bool,
}

impl VisualRun<'_> {
    /// Для вывода без собственного bidi меняет порядок целых графем и отражает парные символы.
    #[must_use]
    pub fn displayed(&self) -> Cow<'_, str> {
        if !self.rtl {
            return Cow::Borrowed(&self.text);
        }
        let visible = self
            .text
            .graphemes(true)
            .rev()
            .flat_map(str::chars)
            .map(mirror)
            .collect();
        Cow::Owned(visible)
    }
}

impl RunCursor {
    /// Разрешает направление на всей строке, затем делит её по оформлению.
    /// При изменении цвета цифр или знаков пунктуации их порядок остаётся прежним.
    pub fn visual_line<'a>(
        &mut self,
        text: &'a str,
        base: Appearance<'a>,
        ranges: &'a [TextRange],
        direction: Direction,
    ) -> impl Iterator<Item = VisualRun<'a>> {
        let mut logical = self
            .line(text, base, ranges)
            .map(|(text, style, _)| VisualRun {
                text,
                style,
                rtl: false,
            });
        let visual = if direction.needs_reordering(text) {
            reorder(logical.by_ref(), direction)
        } else {
            Vec::new()
        };
        logical.chain(visual)
    }
}

/// Сопоставляет интервалы Unicode в байтах со стилями уже преобразованной по регистру строки.
fn reorder<'a>(
    logical: impl Iterator<Item = VisualRun<'a>>,
    direction: Direction,
) -> Vec<VisualRun<'a>> {
    let mut text = String::new();
    let mut styles = Vec::new();
    for run in logical {
        if !run.text.is_empty() {
            let start = text.len();
            text.push_str(&run.text);
            styles.push((start..text.len(), run.style));
        }
    }
    let mut result = Vec::new();
    if text.is_empty() {
        return result;
    }
    let base = if direction.right_to_left(&text) {
        Level::rtl()
    } else {
        Level::ltr()
    };
    let info = ParagraphBidiInfo::new(&text, Some(base));
    let (levels, runs) = info.visual_runs(0..text.len());
    for line in runs {
        let rtl = levels[line.start].is_rtl();
        let lower = styles.partition_point(|(range, _)| range.end <= line.start);
        let upper = styles.partition_point(|(range, _)| range.start < line.end);
        let first = result.len();
        for (range, style) in &styles[lower..upper] {
            let part = &text[line.start.max(range.start)..line.end.min(range.end)];
            result.push(VisualRun {
                text: Cow::Owned(part.to_owned()),
                style: *style,
                rtl,
            });
        }
        if rtl {
            result[first..].reverse();
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{Direction, RunCursor, TextRange};
    use crate::document::Document;
    use serde_json::json;

    /// Получает последовательность графем на холсте с учётом разбиения по стилям.
    fn display(text: &str, ranges: &[TextRange], direction: Direction) -> String {
        let doc = Document::starter();
        let base = doc
            .layer("print-a")
            .expect("caption")
            .text_style()
            .expect("text");
        let mut cursor = RunCursor::default();
        cursor
            .visual_line(text, base, ranges, direction)
            .map(|run| run.displayed().into_owned())
            .collect()
    }

    /// Цифры, латиница, иврит, скобки и составные символы сохраняют внутренний порядок.
    #[test]
    fn mixed_text_reorders_complete_graphemes_and_mirrors_pairs_without_reversing_digits() {
        let text = "SKU 12 — מחיר 34!";
        assert_eq!(display(text, &[], Direction::Rtl), "!34 ריחמ — SKU 12");
        assert_eq!(display(text, &[], Direction::Ltr), "SKU 12 — 34 ריחמ!");
        assert_eq!(display("מחיר (12)", &[], Direction::Rtl), "(12) ריחמ");
        assert_eq!(display("שָׁם 👩‍💻", &[], Direction::Auto), "👩‍💻 םשָׁ");
        assert_eq!(display("Цена 2026", &[], Direction::Ltr), "Цена 2026");
        assert!(!Direction::Ltr.needs_reordering("Цена 100 ₽"));
        assert_eq!(display("SKU 12!", &[], Direction::Rtl), "!SKU 12");
        assert_eq!(display("", &[], Direction::Rtl), "");
        assert!(Direction::Auto.right_to_left("34 — מחיר"));
        assert!(!Direction::Auto.right_to_left("SKU 12 — מחיר"));
    }

    /// Каждая отображаемая буква ведёт к исходному символу, включая пару скобок и составной знак.
    #[test]
    fn visual_graphemes_retain_logical_indices_and_numeric_direction() {
        let text = "SKU 12 — מחיר 34!";
        let row = Direction::Rtl.visual_graphemes(text);
        assert_eq!(
            super::display_segments(text).collect::<Vec<_>>(),
            ["SKU 12 — ", "מ", "ח", "י", "ר", " 34!"]
        );
        assert_eq!(
            super::display_segments("שָׁם").collect::<Vec<_>>(),
            ["שָׁ", "ם"]
        );
        assert_eq!(
            row.iter().map(|g| g.text.as_ref()).collect::<String>(),
            "!34 ריחמ — SKU 12"
        );
        assert_eq!(
            row.iter().map(|g| g.offset).collect::<Vec<_>>(),
            [16, 14, 15, 13, 12, 11, 10, 9, 8, 7, 6, 0, 1, 2, 3, 4, 5]
        );
        assert!(row[0].rtl && row[7].rtl);
        assert!(!row[1].rtl && !row[11].rtl);
        let sign = Direction::Rtl.visual_graphemes("שָׁם (12)");
        assert_eq!(
            sign.iter().map(|g| g.text.as_ref()).collect::<String>(),
            "(12) םשָׁ"
        );
        assert_eq!(sign.first().expect("bracket").offset, 8);
        assert_eq!(sign.last().expect("hebrew").text, "שָׁ");
        assert_eq!(sign.last().expect("hebrew").offset, 0);
    }

    /// Оформление задаётся в логических индексах даже при смене направления посередине строки.
    #[test]
    fn colored_hebrew_and_adjacent_digits_keep_their_own_attributes_after_reordering() {
        let doc = Document::starter();
        let base = doc
            .layer("print-a")
            .expect("caption")
            .text_style()
            .expect("text");
        let ranges = serde_json::from_value::<Vec<TextRange>>(json!([
            {"start":9,"end":11,"style":{"fill":"#FD4C8A"}},
            {"start":14,"end":16,"style":{"fill":"#0000FF"}}
        ]))
        .expect("spans");
        let mut cursor = RunCursor::default();
        let mixed = "SKU 12 — מחיר 34!";
        let runs: Vec<_> = cursor
            .visual_line(mixed, base, &ranges, Direction::Rtl)
            .map(|run| (run.displayed().into_owned(), run.style.fill))
            .collect();
        assert_eq!(
            runs.iter()
                .map(|(part, _)| part.as_str())
                .collect::<String>(),
            "!34 ריחמ — SKU 12"
        );
        assert!(runs.iter().all(|(text, _)| !text.is_empty()));
        assert!(runs.contains(&("חמ".to_owned(), "#FD4C8A")));
        assert!(runs.contains(&("34".to_owned(), "#0000FF")));
    }
}
