//! Inline text attributes use the same Unicode scalar offsets as the editing cursor.
use super::{Decoration, LetterCase};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A half-open interval of Unicode scalar values. Both ends must be grapheme boundaries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextRange {
    pub start: usize,
    pub end: usize,
    pub style: InlineStyle,
}

/// Sparse overrides of a layer's text style. Omitted attributes continue to inherit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct InlineStyle {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub typography: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracking: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case: Option<LetterCase>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decoration: Option<Decoration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    #[serde(skip_serializing_if = "crate::gradient::Gradient::is_none")]
    pub gradient: crate::gradient::Gradient,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_opacity: Option<f32>,
}

impl InlineStyle {
    fn valid(&self) -> bool {
        *self != Self::default()
            && self.gradient.valid()
            && self
                .typography
                .as_deref()
                .is_none_or(crate::document::valid_id)
            && self
                .fill
                .as_deref()
                .is_none_or(|value| crate::document::rgb(value).is_some())
            && self
                .fill_opacity
                .is_none_or(|opacity| (0.0..=1.0).contains(&opacity))
            && super::valid_metrics(
                self.family.as_deref().unwrap_or_default(),
                self.size.unwrap_or(14.),
                self.weight.unwrap_or(400),
                self.line_height.unwrap_or(1.25),
                self.tracking.unwrap_or(0.),
            )
    }
}

/// Cursor positions which do not split a grapheme, including both ends.
pub fn grapheme_boundaries(text: &str) -> impl Iterator<Item = usize> {
    use unicode_segmentation::UnicodeSegmentation as _;
    std::iter::once(0).chain(text.graphemes(true).scan(0, |end, grapheme| {
        *end += grapheme.chars().count();
        Some(*end)
    }))
}

/// Считает пробелы, знаки пунктуации и следующее за ними слово в направлении команды.
fn word_length<'a>(parts: impl Iterator<Item = &'a str>) -> usize {
    let mut length = 0;
    let mut started = false;
    for part in parts {
        let letter = part.chars().any(|ch| ch.is_alphanumeric() || ch == '_');
        if started && !letter {
            break;
        }
        started = letter;
        length += part.chars().count();
    }
    length
}

/// Общая граница для перехода, выделения и удаления слова. Целые графемы сохраняют ударение на букве.
#[must_use]
pub fn word_boundary(text: &str, at: usize, forward: bool) -> usize {
    use unicode_segmentation::UnicodeSegmentation as _;
    let mut tail = text.chars();
    let at = tail.by_ref().take(at).count();
    let suffix = tail.as_str();
    if forward {
        at + word_length(suffix.graphemes(true))
    } else {
        let prefix = &text[..text.len() - suffix.len()];
        at - word_length(prefix.graphemes(true).rev())
    }
}

pub fn validate_ranges(text: &str, ranges: &[TextRange], id: &str) -> Result<(), String> {
    if ranges.is_empty() {
        return Ok(());
    }
    let mut boundaries = grapheme_boundaries(text).peekable();
    let mut boundary = |index| {
        while boundaries.next_if(|&offset| offset < index).is_some() {}
        boundaries.peek() == Some(&index)
    };
    let mut previous = 0;
    for range in ranges {
        if range.start < previous
            || range.start >= range.end
            || !boundary(range.start)
            || !boundary(range.end)
            || !range.style.valid()
        {
            return Err(format!(
                "invalid text range {}..{} on {id}",
                range.start, range.end
            ));
        }
        previous = range.end;
    }
    Ok(())
}

fn append(ranges: &mut Vec<TextRange>, start: usize, end: usize, style: &InlineStyle) {
    if start >= end || *style == InlineStyle::default() {
        return;
    }
    if let Some(last) = ranges.last_mut()
        && last.end == start
        && last.style == *style
    {
        last.end = end;
    } else {
        ranges.push(TextRange {
            start,
            end,
            style: style.clone(),
        });
    }
}

/// Keep shared leading and trailing graphemes intact when text is edited.
/// Replacements use the first replaced style, insertions use the preceding character.
#[must_use]
pub fn remap(old: &str, new: &str, ranges: &[TextRange]) -> Vec<TextRange> {
    remap_between(old, new, ranges, None)
}

/// При ручном вводе совпадающие буквы внутри заменяемого фрагмента не считаются неизменными.
#[must_use]
pub fn remap_edit(
    old: &str,
    new: &str,
    ranges: &[TextRange],
    selection: std::ops::Range<usize>,
) -> Vec<TextRange> {
    remap_between(old, new, ranges, Some(selection))
}

/// Ограничивает общую часть границами выделения и не разрывает графемы на стыках.
fn common<'a>(pairs: impl Iterator<Item = (&'a str, &'a str)>, limit: usize) -> (usize, usize) {
    let mut chars = 0;
    let mut bytes = 0;
    for (a, b) in pairs {
        if a != b {
            break;
        }
        let count = a.chars().count();
        if chars + count > limit {
            break;
        }
        chars += count;
        bytes += a.len();
    }
    (chars, bytes)
}

/// Неизменные края одной правки используются для переноса и фрагментов, и абзацев.
pub(super) struct Edit<'a> {
    pub start: usize,
    pub prefix: &'a str,
    pub before: &'a str,
    pub after: &'a str,
}

/// Исключает графемы на краях, которым замена не меняет ни положение внутри абзаца, ни стиль.
pub(super) fn changed<'a>(
    old: &'a str,
    new: &'a str,
    prefix_limit: usize,
    suffix_limit: usize,
) -> Edit<'a> {
    use unicode_segmentation::UnicodeSegmentation as _;
    let (start, bytes) = common(old.graphemes(true).zip(new.graphemes(true)), prefix_limit);
    let before = &old[bytes..];
    let after = &new[bytes..];
    let (_, suffix) = common(
        before
            .graphemes(true)
            .rev()
            .zip(after.graphemes(true).rev()),
        suffix_limit,
    );
    Edit {
        start,
        prefix: &old[..bytes],
        before: &before[..before.len() - suffix],
        after: &after[..after.len() - suffix],
    }
}

/// После удаления выделения на стыке остаётся левый фрагмент. Начало абзаца принадлежит первому символу справа.
fn typing_characters(
    prefix: &str,
    suffix: &str,
    start: usize,
    removed: usize,
) -> (Option<usize>, Option<usize>) {
    let right = (!suffix.is_empty() && !suffix.starts_with('\n')).then_some(removed);
    let first = if start > 0 && !prefix.ends_with('\n') {
        Some(start - 1)
    } else {
        right.or_else(|| {
            if removed > start || suffix.starts_with('\n') {
                Some(start)
            } else {
                start.checked_sub(1)
            }
        })
    };
    (first, right.or(first))
}

/// Поля инспектора и новый ввод используют одинаковое начертание на границе фрагментов.
#[must_use]
pub fn typing_style<'a>(text: &str, ranges: &'a [TextRange], at: usize) -> Option<&'a InlineStyle> {
    if ranges.is_empty() {
        return None;
    }
    let mut tail = text.chars();
    let at = tail.by_ref().take(at).count();
    let suffix = tail.as_str();
    let prefix = &text[..text.len() - suffix.len()];
    let source = typing_characters(prefix, suffix, at, at).0?;
    let range = ranges.get(ranges.partition_point(|r| r.end <= source))?;
    (range.start <= source).then_some(&range.style)
}

/// Сохраняет неизменные края как при замене всей строки, так и при известной позиции ввода.
fn remap_between(
    old: &str,
    new: &str,
    ranges: &[TextRange],
    selection: Option<std::ops::Range<usize>>,
) -> Vec<TextRange> {
    if ranges.is_empty() || old == new && selection.is_none() {
        return ranges.to_vec();
    }
    let (prefix_limit, suffix_limit) = selection.as_ref().map_or((usize::MAX, usize::MAX), |s| {
        (s.start, old.chars().count().saturating_sub(s.end))
    });
    let Edit {
        mut start,
        before,
        after,
        prefix,
    } = changed(old, new, prefix_limit, suffix_limit);
    let mut removed = start + before.chars().count();
    let mut inserted = start + after.chars().count();
    let (first, rest) = if let Some(span) = selection
        && start == span.start
        && removed == span.end
    {
        let suffix = &old[prefix.len() + before.len()..];
        let sources = typing_characters(prefix, suffix, start, removed);
        // Пустая строка сохраняет стиль на собственном переводе строки, последняя — на предыдущем.
        if after.is_empty() && (prefix.is_empty() || prefix.ends_with('\n')) {
            if suffix.starts_with('\n') {
                inserted += 1;
                removed += 1;
            } else if suffix.is_empty() && start > 0 {
                start -= if prefix.ends_with("\r\n") { 2 } else { 1 };
            }
        }
        sources
    } else {
        // При замене всего свойства или дополнении существующей графемы сохраняем оформление её первого символа.
        let source = if removed == start {
            start.checked_sub(1)
        } else {
            Some(start)
        };
        (source, source)
    };
    let split = if first == rest {
        inserted
    } else {
        after
            .split_once('\n')
            .map_or(inserted, |(line, _)| start + line.chars().count() + 1)
    };
    let mut result = Vec::with_capacity(ranges.len());
    for range in ranges {
        append(&mut result, range.start, range.end.min(start), &range.style);
        if first.is_some_and(|at| (range.start..range.end).contains(&at)) {
            append(&mut result, start, split, &range.style);
        }
        if split < inserted && rest.is_some_and(|at| (range.start..range.end).contains(&at)) {
            append(&mut result, split, inserted, &range.style);
        }
        if range.end > removed {
            append(
                &mut result,
                inserted + range.start.saturating_sub(removed),
                inserted + (range.end - removed),
                &range.style,
            );
        }
    }
    result
}

impl crate::edit::Properties {
    /// A range-only edit is indexed against the current main text. An instance
    /// can still carry an older fallback, even after several main edits.
    pub(crate) fn range_text(
        &self,
        document: &crate::document::Document,
        id: &str,
    ) -> Result<Option<String>, String> {
        use crate::{
            component::{Attribute, Component, Components},
            document::Kind,
        };
        let indexed = self.ranges.is_some()
            || self
                .text_options
                .as_ref()
                .is_some_and(|o| !o.paragraphs.is_empty());
        if !indexed || self.text.is_some() || self.component.is_some() {
            return Ok(None);
        }
        let Some(raw) = document.layer(id) else {
            return Ok(None);
        };
        let Component::Instance { overrides, .. } = &raw.component else {
            return Ok(None);
        };
        if overrides.contains(&Attribute::Text) {
            return Ok(None);
        }
        let components = Components::collect(document)?;
        if let (Kind::Text { text, .. }, Kind::Text { text: current, .. }) =
            (&raw.kind, &components.origin(raw, Attribute::Text).kind)
            && text != current
        {
            return Ok(Some(current.clone()));
        }
        Ok(None)
    }

    pub(crate) fn remap_ranges(&mut self, layer: &crate::document::Layer) {
        if self.ranges.is_none()
            && let Some(next) = &self.text
            && let crate::document::Kind::Text { text, ranges, .. } = &layer.kind
            && !ranges.is_empty()
            && next != text
        {
            self.ranges = Some(remap(text, next, ranges));
            // Replay receives explicit offsets. Preserve the inherited flag
            // when only the content was edited on an already-local text.
            if self.component.is_none()
                && self.overrides.is_empty()
                && let crate::component::Component::Instance { overrides, .. } = &layer.component
                && !overrides.contains(&crate::component::Attribute::Ranges)
            {
                self.overrides
                    .insert(crate::component::Attribute::Ranges, false);
            }
        }
    }
}

/// Split a substring at inline style boundaries. Offsets refer to its original layer text.
pub fn spans<'a>(
    text: &'a str,
    ranges: &'a [TextRange],
    offset: usize,
) -> impl Iterator<Item = (&'a str, Option<&'a InlineStyle>)> {
    parts(text, ranges, offset).map(|(part, range)| (part, range.map(|span| &span.style)))
}

/// Сохраняет исходное начало диапазона, даже когда его текст перенесён на следующую строку.
fn parts<'a>(
    mut text: &'a str,
    mut ranges: &'a [TextRange],
    mut offset: usize,
) -> impl Iterator<Item = (&'a str, Option<&'a TextRange>)> {
    ranges = &ranges[ranges.partition_point(|range| range.end <= offset)..];
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let Some((span, rest)) = ranges.split_first() else {
            return Some((std::mem::take(&mut text), None));
        };
        let (end, style) = if span.start > offset {
            (span.start, None)
        } else {
            ranges = rest;
            (span.end, Some(span))
        };
        let bytes = text
            .char_indices()
            .nth(end.saturating_sub(offset))
            .map_or(text.len(), |(i, _)| i);
        let (part, tail) = text.split_at(bytes);
        text = tail;
        offset = end;
        Some((part, style))
    })
}

/// Expand an editor selection to whole graphemes and update just the overlapping fields.
///
/// # Errors
/// Returns an error for an empty selection, invalid offsets or invalid resulting styles.
pub fn format_range(
    text: &str,
    ranges: &[TextRange],
    mut selection: std::ops::Range<usize>,
    mut change: impl FnMut(&mut InlineStyle),
) -> Result<Vec<TextRange>, String> {
    use unicode_segmentation::UnicodeSegmentation as _;
    if selection.is_empty() || selection.end > text.chars().count() {
        return Err("invalid text selection".into());
    }
    let mut at = 0;
    for cluster in text.graphemes(true) {
        let next = at + cluster.chars().count();
        if (at..next).contains(&selection.start) {
            selection.start = at;
        }
        if next >= selection.end {
            selection.end = next;
            break;
        }
        at = next;
    }
    let empty = InlineStyle::default();
    let mut result = Vec::new();
    let mut start = 0;
    for (part, style) in spans(text, ranges, 0) {
        let end = start + part.chars().count();
        let style = style.unwrap_or(&empty);
        append(&mut result, start, end.min(selection.start), style);
        if selection.start < end && selection.end > start {
            let mut next = style.clone();
            change(&mut next);
            append(
                &mut result,
                start.max(selection.start),
                end.min(selection.end),
                &next,
            );
        }
        append(&mut result, start.max(selection.end), end, style);
        start = end;
    }
    validate_ranges(text, &result, "selection")?;
    Ok(result)
}

/// Resolved attributes for one run within a projected text layer.
#[derive(Clone, Copy, Debug)]
pub struct Appearance<'a> {
    pub family: &'a str,
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    pub tracking: f32,
    pub line_height: f32,
    pub case: LetterCase,
    pub decoration: Decoration,
    pub fill: &'a str,
    pub gradient: &'a crate::gradient::Gradient,
    pub fill_opacity: f32,
}

impl crate::document::Layer {
    #[must_use]
    pub fn text_style(&self) -> Option<Appearance<'_>> {
        let crate::document::Kind::Text {
            family,
            size,
            weight,
            tracking,
            line_height,
            options,
            ..
        } = &self.kind
        else {
            return None;
        };
        Some(Appearance {
            family,
            size: *size,
            weight: *weight,
            italic: options.italic,
            tracking: *tracking,
            line_height: *line_height,
            case: options.case,
            decoration: options.decoration,
            fill: &self.fill,
            gradient: &self.gradient,
            fill_opacity: self.fill_opacity,
        })
    }
}

impl<'a> Appearance<'a> {
    /// Указанный на абзаце интерлиньяж ограничивает высоту фрагмента снизу.
    #[must_use]
    pub fn in_paragraph(self, paragraph: super::Paragraph, local: Option<&'a InlineStyle>) -> Self {
        let mut style = self.with(local);
        if let Some(leading) = paragraph.line_height {
            style.line_height = local
                .and_then(|s| s.line_height)
                .map_or(leading, |value| value.max(leading));
        }
        style
    }

    #[must_use]
    pub fn with(self, style: Option<&'a InlineStyle>) -> Self {
        let Some(style) = style else { return self };
        Self {
            family: style.family.as_deref().unwrap_or(self.family),
            size: style.size.unwrap_or(self.size),
            weight: style.weight.unwrap_or(self.weight),
            italic: style.italic.unwrap_or(self.italic),
            tracking: style.tracking.unwrap_or(self.tracking),
            line_height: style.line_height.unwrap_or(self.line_height),
            case: style.case.unwrap_or(self.case),
            decoration: style.decoration.unwrap_or(self.decoration),
            fill: style.fill.as_deref().unwrap_or(self.fill),
            gradient: if style.fill.is_some() || !style.gradient.is_none() {
                &style.gradient
            } else {
                self.gradient
            },
            fill_opacity: style.fill_opacity.unwrap_or(self.fill_opacity),
        }
    }
}

/// Keep shaping independent of fill and decoration edits, including a split
/// inside a pair of kerned glyphs or a ligature.
pub(super) fn metric_ranges(
    layer: &crate::document::Layer,
    ranges: &[TextRange],
) -> Vec<TextRange> {
    let mut result = Vec::new();
    if ranges.is_empty() {
        return result;
    }
    let Some(base) = layer.text_style() else {
        return result;
    };
    let paragraph_heights = matches!(&layer.kind,crate::document::Kind::Text{options,..} if !options.paragraphs.is_empty());
    for range in ranges {
        let local = &range.style;
        let metrics = InlineStyle {
            family: local
                .family
                .as_deref()
                .filter(|&value| value != base.family)
                .map(str::to_owned),
            size: local.size.filter(|v| v.to_bits() != base.size.to_bits()),
            weight: local.weight.filter(|&v| v != base.weight),
            italic: local.italic.filter(|&v| v != base.italic),
            line_height: local
                .line_height
                .filter(|v| paragraph_heights || v.to_bits() != base.line_height.to_bits()),
            tracking: local
                .tracking
                .filter(|v| v.to_bits() != base.tracking.to_bits()),
            case: local.case.filter(|&v| v != base.case),
            ..InlineStyle::default()
        };
        append(&mut result, range.start, range.end, &metrics);
    }
    result
}

/// Carries the text position and word boundary across measured fragments.
/// Penpot can split one word between two entries on the same baseline.
#[derive(Default)]
pub struct RunCursor {
    offset: usize,
    in_word: bool,
}

impl RunCursor {
    pub const fn newline(&mut self) {
        self.offset += 1;
        self.in_word = false;
    }

    pub fn line<'a>(
        &mut self,
        text: &'a str,
        base: Appearance<'a>,
        ranges: &'a [TextRange],
    ) -> impl Iterator<
        Item = (
            std::borrow::Cow<'a, str>,
            Appearance<'a>,
            Option<&'a TextRange>,
        ),
    > {
        let part = text.trim_start_matches('\n');
        let mut initial = !self.in_word || part.len() != text.len();
        let start = self.offset + text.len() - part.len();
        self.offset = start + part.chars().count();
        self.in_word = part.chars().next_back().is_some_and(|c| !c.is_whitespace());
        parts(part, ranges, start).map(move |(piece, local)| {
            let style = base.with(local.map(|range| &range.style));
            let visible = style.case.render_initial(piece, initial);
            initial = piece.ends_with(char::is_whitespace);
            (visible, style, local)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{document::Document, edit::Operation};
    use serde_json::{Value, json};

    fn set(fields: Value) -> Operation {
        Operation::set(
            "print-a".into(),
            serde_json::from_value(fields).expect("set text"),
        )
    }

    fn result(document: &Document) -> Value {
        serde_json::to_value(&document.layer("print-a").expect("label").kind).expect("text")
    }

    /// Создаёт подпись экземпляра до правок в оригинале.
    fn instance() -> (Document, String) {
        let ops: Vec<Operation> = serde_json::from_value(json!([
            {"op":"set_typography","id":"poster-heading","style":{
                "name":"Подпись","family":"Inter","size":21,"weight":600,
                "italic":true,"line_height":1.5,"tracking":0.5
            }},
            {"op":"set","id":"cover","fields":{"component":{"type":"main","id":"poster"}}},
            {"op":"instantiate","component":"poster","parent":"posters","id":"copy","x":400,"y":0}
        ]))
        .expect("component");
        let doc = Document::starter().apply(&ops).expect("copy").document;
        let id = doc
            .layer("copy")
            .expect("instance")
            .children()
            .iter()
            .find(|child| child.component.source() == Some("print-a"))
            .expect("caption")
            .id
            .clone();
        (doc, id)
    }

    /// Проверяет видимую подпись после наследования и раскрытия стилей.
    fn visible(doc: &Document, id: &str) -> Value {
        let scene = crate::scene::Scene::for_document(doc, &doc.pages[0]).expect("scene");
        serde_json::to_value(&scene.get(id).expect("caption").layer.kind).expect("text")
    }

    /// Изменение трекинга должно сохранить остальные параметры обновлённого оригинала.
    #[test]
    fn changing_tracking_in_a_copy_preserves_the_latest_typography_of_its_main() {
        let (doc, id) = instance();
        for main in [
            json!({"size":21,"weight":600,"family":"Inter","line_height":1.5,
                "text_options":{"italic":true,"align":"center"}}),
            json!({"text_options":{"style":"poster-heading","align":"center"}}),
        ] {
            let change = doc
                .apply(&[
                    set(main),
                    Operation::set(
                        id.clone(),
                        serde_json::from_value(json!({"tracking":3})).expect("tracking"),
                    ),
                ])
                .expect("edit tracking");
            let label = visible(&change.document, &id);
            assert_eq!(label["tracking"], 3.);
            assert_eq!(label["size"], 21.);
            assert_eq!(label["weight"], 600);
            assert_eq!(label["family"], "Inter");
            assert_eq!(label["line_height"], 1.5);
            assert_eq!(label["options"]["italic"], true);
            assert_eq!(label["options"]["align"], "center");
            assert!(label["options"].get("style").is_none());
            assert_eq!(
                change
                    .document
                    .revert(&change.inverse)
                    .expect("undo")
                    .document,
                doc
            );
            assert_eq!(
                doc.replay(&change.inverse).expect("replay"),
                change.document
            );
        }
    }

    /// Размер рамки экземпляра не должен возвращать выравнивание абзаца к старому номеру строки.
    #[test]
    fn resizing_manual_instance_text_and_publishing_paragraphs_follows_the_visible_breaks() {
        let (doc, id) = instance();
        let main = set(
            json!({"text":"Счёт\nСумма","text_options":{"growth":"auto_width","paragraphs":[{"index":1,"align":"center"}]}}),
        );
        let local =
            |fields| Operation::set(id.clone(), serde_json::from_value(fields).expect("fields"));
        let start = doc
            .apply(&[main, local(json!({"text":"Заказ\nСчёт\nСумма"}))])
            .expect("local text")
            .document;
        let width = start
            .apply(&[local(json!({"width":180}))])
            .expect("resize")
            .document;
        assert_eq!(
            visible(&width, &id)["options"]["paragraphs"],
            json!([{"index":2,"align":"center"}])
        );
        let publish: Operation =
            serde_json::from_value(json!({"op":"update_component","id":"copy"})).expect("publish");
        let applied = width.apply(&[publish]).expect("publish");
        let main = visible(&applied.document, "print-a");
        assert_eq!(main["text"], "Заказ\nСчёт\nСумма");
        assert_eq!(
            main["options"]["paragraphs"],
            json!([{"index":2,"align":"center"}])
        );
        assert_eq!(
            width.replay(&applied.inverse).expect("replay"),
            applied.document
        );
        assert_eq!(
            applied
                .document
                .revert(&applied.inverse)
                .expect("undo")
                .document,
            width
        );
    }

    /// Разные версии текста экземпляра и оригинала не должны сдвигать абзацы при правке типографики.
    #[test]
    fn paragraphs_follow_visible_instance_text_when_the_main_has_new_lines() {
        let (doc, id) = instance();
        let main = set(
            json!({"text":"Счёт\nСумма","text_options":{"paragraphs":[{"index":1,"align":"center"}]}}),
        );
        let next = doc.apply(&[main]).expect("new main").document;
        let local =
            |fields| Operation::set(id.clone(), serde_json::from_value(fields).expect("fields"));
        let update = next
            .apply(&[local(
                json!({"text_options":{"paragraphs":[{"index":1,"align":"right"}]}}),
            )])
            .expect("override paragraph");
        let shifted=update.document.apply(&[set(json!({"text":"Заказ\nСчёт\nСумма","ranges":[{"start":11,"end":16,"style":{"weight":700}}]}))]).expect("prepend");
        let caption = visible(&shifted.document, &id);
        assert_eq!(caption["text"], "Заказ\nСчёт\nСумма");
        assert_eq!(
            caption["options"]["paragraphs"],
            json!([{"index":2,"align":"right"}])
        );
        assert_eq!(caption["ranges"][0]["style"]["weight"], 700);
        assert_eq!(
            next.replay(&update.inverse).expect("replay"),
            update.document
        );
        assert_eq!(
            update
                .document
                .revert(&update.inverse)
                .expect("undo")
                .document,
            next
        );
        let shifted = next
            .apply(&[
                local(json!({"text":"Заказ\nСчёт\nСумма"})),
                local(json!({"tracking":3})),
            ])
            .expect("instance text");
        let caption = visible(&shifted.document, &id);
        assert_eq!(
            caption["options"]["paragraphs"],
            json!([{"index":2,"align":"center"}])
        );
        assert_eq!(caption["tracking"], 3.);
    }

    /// При правке только текста диапазоны остаются связанными с актуальным оригиналом.
    #[test]
    fn setting_only_instance_text_remaps_the_current_and_future_ranges_from_the_main() {
        let (doc, id) = instance();
        let main = |weight| set(json!({"ranges":[{"start":1,"end":3,"style":{"weight":weight}}]}));
        let change = doc
            .apply(&[
                main(700),
                Operation::set(
                    id.clone(),
                    serde_json::from_value(json!({"text":"ReФОРМА"})).expect("text"),
                ),
            ])
            .expect("change text");
        for (next, weight) in [
            (change.document.clone(), 700),
            (
                change
                    .document
                    .apply(&[main(400)])
                    .expect("update main")
                    .document,
                400,
            ),
        ] {
            let label = visible(&next, &id);
            assert_eq!(label["text"], "ReФОРМА");
            assert_eq!(
                label["ranges"],
                json!([{"start":3,"end":5,"style":{"weight":weight}}])
            );
        }
        assert_eq!(
            change
                .document
                .revert(&change.inverse)
                .expect("undo")
                .document,
            doc
        );
        assert_eq!(
            doc.replay(&change.inverse).expect("replay"),
            change.document
        );
    }

    /// Размер рамки экземпляра определяет режим роста, сохраняя актуальные стиль и выравнивание.
    #[test]
    fn resizing_an_inherited_caption_preserves_its_link_and_uses_the_current_growth_mode() {
        let (doc, id) = instance();
        let change = doc.apply(&[
            set(json!({"text_options":{"style":"poster-heading","align":"right","growth":"auto_width"}})),
            Operation::set(id.clone(), serde_json::from_value(json!({"width":108})).expect("width")),
        ]).expect("resize");
        let label = visible(&change.document, &id);
        assert_eq!(label["options"]["growth"], "auto_height");
        assert_eq!(label["options"]["style"], "poster-heading");
        assert_eq!(label["options"]["align"], "right");
        assert_eq!(label["options"]["italic"], true);
        let style: Operation = serde_json::from_value(json!({
            "op":"set_typography","id":"poster-heading","style":{
                "name":"Подпись","family":"Inter","size":16,"weight":300,
                "italic":false,"line_height":1.5,"tracking":0.5
            }
        }))
        .expect("style");
        let update = change.document.apply(&[style]).expect("new size");
        let label = visible(&update.document, &id);
        assert_eq!(label["size"], 16.);
        assert_eq!(label["weight"], 300);
        assert_eq!(label["options"]["italic"], false);
        assert_eq!(
            change
                .document
                .revert(&change.inverse)
                .expect("undo")
                .document,
            doc
        );
        assert_eq!(
            doc.replay(&change.inverse).expect("replay"),
            change.document
        );
    }

    /// Предыдущая и следующая цена выделяются вместе с разделителем, включая перевод строки.
    #[test]
    fn word_boundaries_cross_paragraphs_and_keep_combining_marks_and_product_codes() {
        let text = "Кофе́ —\nSKU_99! ";
        for (start, end) in [(0, 5), (5, 14), (8, 14), (14, 16), (16, 16)] {
            assert_eq!(super::word_boundary(text, start, true), end);
        }
        for (start, end) in [(16, 8), (14, 8), (8, 0), (5, 0), (0, 0)] {
            assert_eq!(super::word_boundary(text, start, false), end);
        }
    }

    /// Меняем фрагмент на холсте и сравниваем с независимой заменой свойства через API.
    #[test]
    fn typing_uses_the_surviving_span_while_a_property_replacement_keeps_the_old_mapping() {
        use super::{TextRange, remap, remap_edit};
        let price: Vec<TextRange> = serde_json::from_value(json!([
            {"start":5,"end":8,"style":{"weight":700}}
        ]))
        .expect("price");
        assert_eq!(remap("Цена 199", "Цена 258", &price), price);
        assert_eq!(remap_edit("Цена 199", "Цена 258", &price, 5..8), []);
        assert_eq!(remap_edit("Цена 199", "Цена 189", &price, 6..7), price);
        let moved = remap_edit("Цена 199", "Итого 199", &price, 0..5);
        assert_eq!(
            moved,
            [TextRange {
                start: 0,
                end: 9,
                style: price[0].style.clone()
            }]
        );
        let pasted = remap_edit("Цена 199", "Цена A\nB\nC\nD199", &price, 5..5);
        assert_eq!(
            pasted,
            [TextRange {
                start: 7,
                end: 15,
                style: price[0].style.clone()
            }]
        );
        let next = remap_edit("Цена 199", "Цена 199\n", &price, 8..8);
        let appended = remap_edit("Цена 199\n", "Цена 199\n20", &next, 9..9);
        assert_eq!(
            appended,
            [TextRange {
                start: 5,
                end: 11,
                style: price[0].style.clone()
            }]
        );
    }

    /// Каретка в первом фрагменте абзаца получает его стиль, в середине остаётся у предыдущего знака.
    #[test]
    fn typing_style_at_a_paragraph_start_follows_the_first_character() {
        use super::{TextRange, typing_style};
        let ranges: Vec<TextRange> = serde_json::from_value(json!([
            {"start":0,"end":3,"style":{"weight":700}},
            {"start":8,"end":11,"style":{"weight":500}}
        ]))
        .expect("prices");
        let text = "199 руб\n299 руб";
        for (offset, weight) in [
            (0, Some(700)),
            (3, Some(700)),
            (4, None),
            (8, Some(500)),
            (11, Some(500)),
            (12, None),
        ] {
            assert_eq!(
                typing_style(text, &ranges, offset).and_then(|s| s.weight),
                weight
            );
        }
        let replaced = super::remap_edit(text, "90", &ranges, 0..15);
        assert_eq!(
            replaced,
            [TextRange {
                start: 0,
                end: 2,
                style: ranges[0].style.clone()
            }]
        );
    }

    /// Пустой абзац с края или между двумя подписями сохраняет оформление первого удалённого знака.
    #[test]
    fn clearing_and_refilling_one_line_preserves_its_style_and_adjacent_lines() {
        use super::{TextRange, remap_edit, typing_style};
        for (old, new, start) in [
            ("199\nЦена", "\nЦена", 0),
            ("До\n199\nЦена", "До\n\nЦена", 3),
            ("До\n199", "До\n", 3),
        ] {
            let price: Vec<TextRange> = serde_json::from_value(
                json!([{"start":start,"end":start+3,"style":{"weight":700}}]),
            )
            .expect("price");
            let emptied = remap_edit(old, new, &price, start..start + 3);
            assert_eq!(typing_style(new, &emptied, start), Some(&price[0].style));
            let full = remap_edit(new, old, &emptied, start..start);
            assert_eq!(typing_style(old, &full, start), Some(&price[0].style));
            assert_eq!(typing_style(old, &full, start + 3), Some(&price[0].style));
            if start > 0 {
                assert_eq!(typing_style(old, &full, 2), None);
            }
            if old.ends_with("Цена") {
                assert_eq!(typing_style(old, &full, start + 4), None);
            }
        }
    }

    /// Совпадение текста по обе стороны правки не сдвигает оформление соседей.
    #[test]
    fn inserting_before_repeated_graphemes_and_combining_marks_preserves_exact_spans() {
        use super::{TextRange, remap_edit};
        let old: Vec<TextRange> = serde_json::from_value(json!([
            {"start":1,"end":2,"style":{"italic":true}}
        ]))
        .expect("run");
        for (next, edit, bounds) in [
            ("АААА", 1..1, (2, 3)),
            ("АААА", 2..2, (1, 3)),
            ("АА\u{301}А", 2..2, (1, 3)),
            ("А\u{301}АА", 1..1, (2, 3)),
        ] {
            let spans = remap_edit("ААА", next, &old, edit);
            let [run] = spans.as_slice() else {
                panic!("one span")
            };
            assert_eq!((run.start, run.end), bounds);
            assert_eq!(run.style, old[0].style);
        }
        // Полная замена единственного курсивного знака удаляет фрагмент даже при совпадающем тексте.
        assert_eq!(remap_edit("ААА", "АААА", &old, 1..2), []);
        assert_eq!(remap_edit("ААА", "ААА", &old, 1..2), []);
    }

    #[test]
    fn invalid_offsets_and_attributes_reject_the_whole_transaction_before_the_text_changes() {
        let source = Document::starter();
        let original = result(&source);
        let valid = json!({"start":2,"end":5,"style":{"weight":600}});
        for invalid in [
            json!([{"start":0,"end":1,"style":{"italic":true}}]),
            json!([{"start":3,"end":5,"style":{"fill":"#654321"}}]),
            json!([{"start":2,"end":4,"style":{"size":12}}]),
            json!([{"start":2,"end":2,"style":{"italic":true}}]),
            json!([{"start":2,"end":12,"style":{"italic":true}}]),
            json!([valid, {"start":2,"end":6,"style":{"size":28}}]),
            json!([valid, {"start":0,"end":2,"style":{"size":28}}]),
            json!([{"start":0,"end":2,"style":{}}]),
            json!([{"start":0,"end":2,"style":{"fill":"red"}}]),
            json!([{"start":0,"end":2,"style":{"fill_opacity":1.1}}]),
            json!([{"start":0,"end":2,"style":{"gradient":{"type":"linear","start":[0,0],"end":[0,0],"stops":[{"offset":0,"color":"#000000"},{"offset":1,"color":"#FFFFFF"}]}}}]),
            json!([{"start":0,"end":2,"style":{"weight":0}}]),
            json!([{"start":0,"end":2,"style":{"size":0}}]),
            json!([{"start":0,"end":2,"style":{"line_height":0}}]),
            json!([{"start":0,"end":2,"style":{"tracking":2048}}]),
            json!([{"start":0,"end":2,"style":{"typography":"bad id"}}]),
            json!([{"start":0,"end":2,"style":{"family":"not\na\nfont"}}]),
        ] {
            let ops = [
                set(json!({"fill":"#C0FFEE"})),
                set(json!({"text":"Е\u{301}👩‍💻 аб","ranges":invalid})),
            ];
            let error = source
                .apply(&ops)
                .err()
                .unwrap_or_else(|| panic!("accepted {invalid}"));
            assert!(
                error.contains("print-a") && error.contains("range"),
                "{error}"
            );
            assert_eq!(result(&source), original);
        }
        let shape: Operation =
            serde_json::from_value(json!({"op":"set","id":"a","fields":{"ranges":[valid]}}))
                .expect("range");
        assert!(source.apply(&[shape]).is_err());
    }

    #[test]
    fn replacing_text_without_ranges_keeps_styling_on_the_corresponding_graphemes() {
        let source = Document::starter()
            .apply(&[set(json!({"text":"Мы 👩‍💻 тут","ranges":[
                {"start":3,"end":6,"style":{"fill":"#FD4C8A"}},
                {"start":7,"end":10,"style":{"weight":300}}
            ]}))])
            .expect("formatted")
            .document;
        let edit = source
            .apply(&[set(json!({"text":"Снова мы 👩‍💻 тут"}))])
            .expect("prefix changed");
        assert_eq!(
            result(&edit.document)["ranges"],
            json!([
                {"start":9,"end":12,"style":{"fill":"#FD4C8A"}},
                {"start":13,"end":16,"style":{"weight":300}}
            ])
        );
        let replace = edit
            .document
            .apply(&[set(json!({"text":"Снова мы все тут"}))])
            .expect("emoji replaced");
        assert_eq!(
            result(&replace.document)["ranges"],
            result(&edit.document)["ranges"]
        );
        let deletion = replace
            .document
            .apply(&[set(json!({"text":"Снова мы тут"}))])
            .expect("word removed");
        assert_eq!(
            result(&deletion.document)["ranges"],
            json!([{"start":9,"end":12,"style":{"weight":300}}])
        );
        assert_eq!(
            deletion
                .document
                .revert(&deletion.inverse)
                .expect("undo")
                .document,
            replace.document
        );
        let explicit = deletion
            .document
            .apply(&[set(json!({"ranges":[]}))])
            .expect("reset local formatting");
        assert!(result(&explicit.document).get("ranges").is_none());
    }

    #[test]
    fn styling_a_selection_splits_only_intersecting_spans_and_rejoins_equal_neighbors() {
        use super::{TextRange, format_range};
        let text = "А👩‍💻 БВ";
        let initial: Vec<TextRange> = serde_json::from_value(json!([
            {"start":0,"end":4,"style":{"size":17.0,"italic":true}},
            {"start":5,"end":7,"style":{"fill":"#881122"}}
        ]))
        .expect("two styles");
        let bold =
            format_range(text, &initial, 2..6, |style| style.weight = Some(700)).expect("bold");
        assert_eq!(
            serde_json::to_value(&bold).expect("output"),
            json!([
                {"start":0,"end":1,"style":{"size":17.0,"italic":true}},
                {"start":1,"end":4,"style":{"size":17.0,"italic":true,"weight":700}},
                {"start":4,"end":5,"style":{"weight":700}},
                {"start":5,"end":6,"style":{"fill":"#881122","weight":700}},
                {"start":6,"end":7,"style":{"fill":"#881122"}}
            ])
        );
        assert_eq!(
            format_range(text, &bold, 1..6, |style| style.weight = None).expect("remove bold"),
            initial
        );
        assert!(format_range(text, &initial, 7..8, |style| style.italic = Some(false)).is_err());
        assert!(format_range(text, &initial, 1..2, |style| style.weight = Some(1001)).is_err());
    }

    #[test]
    fn same_named_styles_are_linked_by_id_and_theme_changes_reach_only_inherited_fills() {
        use crate::{document::Kind, scene::Scene};
        let typography = |id: &str, weight| {
            serde_json::from_value(json!({
                "op":"set_typography","id":id,"style":{"name":"Акцент","family":"Inter",
                "size":22,"weight":weight,"line_height":1.2,"tracking":1.,"italic":true}
            }))
            .expect("style")
        };
        let source = Document::starter()
            .apply(&[
                typography("first", 300),
                typography("second", 600),
                set(json!({"text":"А Б","bindings":{"fill":"Акцент"},"ranges":[
                    {"start":0,"end":1,"style":{"typography":"first","fill":"#FD4C8A"}},
                    {"start":2,"end":3,"style":{"typography":"second"}}
                ]})),
            ])
            .expect("two links")
            .document;
        let changed = source
            .apply(&[
                typography("second", 800),
                serde_json::from_value(json!({"op":"set_theme","name":"Коралл"})).expect("theme"),
            ])
            .expect("update");
        let check = |doc: &Document, expected: u16, color: &str| {
            let scene = Scene::for_document(doc, &doc.pages[0]).expect("projection");
            let layer = &scene.get("print-a").expect("label").layer;
            let Kind::Text { ranges, .. } = &layer.kind else {
                panic!("text")
            };
            assert_eq!(ranges[0].style.weight, Some(300));
            assert_eq!(ranges[0].style.fill.as_deref(), Some("#FD4C8A"));
            assert_eq!(ranges[1].style.weight, Some(expected));
            assert_eq!(ranges[1].style.family.as_deref(), Some("Inter"));
            assert_eq!(ranges[1].style.italic, Some(true));
            assert_eq!(ranges[1].style.fill, None);
            assert_eq!(layer.fill, color);
        };
        check(&source, 600, "#DEFA70");
        check(&changed.document, 800, "#FFB689");
        assert_eq!(
            changed
                .document
                .revert(&changed.inverse)
                .expect("undo")
                .document,
            source
        );
        let remove =
            serde_json::from_value(json!({"op":"set_typography","id":"second","style":null}))
                .expect("remove");
        let why = source.apply(&[remove]).expect_err("dangling link");
        assert!(why.contains("second") && why.contains("print-a"), "{why}");
    }

    #[test]
    fn reflow_measures_the_tallest_run_and_wraps_one_continuous_line_of_graphemes() {
        use crate::scene::Scene;
        let label = |doc: &Document| {
            let scene = Scene::for_document(doc, &doc.pages[0]).expect("projection");
            scene.get("print-a").expect("text").layer.clone()
        };
        let source = Document::starter()
            .apply(&[set(json!({"text":"Мы ММ тут","size":12,"line_height":1.5,
                "text_options":{"growth":"auto_width"}}))])
            .expect("plain")
            .document;
        let plain = label(&source);
        let rich = source
            .apply(&[set(json!({"ranges":[
                {"start":3,"end":5,"style":{"size":48,"weight":700}}
            ]}))])
            .expect("larger word")
            .document;
        let big = label(&rich);
        assert!(big.bounds.width > plain.bounds.width + 10.);
        assert!((big.bounds.height - 72.).abs() < 0.01);
        let wrapped = rich
            .apply(&[set(json!({"text":"Мы 👩‍💻 тут","width":1.}))])
            .expect("wrap")
            .document;
        let wrapped = label(&wrapped);
        let lines = wrapped.positioned_lines().expect("lines");
        assert_eq!(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<String>(),
            "Мы 👩‍💻 тут"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.text == "👩‍💻" && (line.bounds.height - 72.).abs() < 0.01)
        );
        assert!(
            lines
                .iter()
                .any(|line| line.text == "М" && (line.bounds.height - 18.).abs() < 0.01)
        );
    }

    #[test]
    fn stored_positions_survive_color_splits_but_reflow_on_metric_changes_and_return_when_restored()
    {
        use crate::{
            document::{Bounds, Kind},
            text::PositionedLine,
        };
        let mut layer = Document::starter()
            .apply(&[set(
                json!({"text":"АБВГ","ranges":[{"start":1,"end":3,"style":{"weight":700}}]}),
            )])
            .expect("spans")
            .document
            .layer("print-a")
            .expect("label")
            .clone();
        let original = PositionedLine {
            text: "АБВГ".into(),
            bounds: Bounds::new(13., 31., 174., 34.),
        };
        layer.remember_lines(vec![original.clone()]);
        assert_eq!(
            layer.positioned_lines(),
            Some(std::slice::from_ref(&original))
        );
        let Kind::Text { ranges, .. } = &mut layer.kind else {
            panic!("text")
        };
        *ranges = super::format_range(&original.text, ranges, 2..4, |style| {
            style.fill = Some("#123456".into());
            style.decoration = Some(super::Decoration::Underline);
        })
        .expect("color split");
        assert_eq!(
            layer.positioned_lines(),
            Some(std::slice::from_ref(&original))
        );
        let Kind::Text { ranges, .. } = &mut layer.kind else {
            panic!("text")
        };
        ranges[0].style.weight = Some(300);
        assert_eq!(layer.positioned_lines(), None);
        let restored = serde_json::to_value(&layer).expect("serialize changed layer");
        let mut restored: crate::document::Layer = serde_json::from_value(restored).expect("load");
        let Kind::Text { ranges, .. } = &mut restored.kind else {
            panic!("text")
        };
        ranges[0].style.weight = Some(700);
        assert_eq!(
            restored.positioned_lines(),
            Some(std::slice::from_ref(&original))
        );
    }

    #[test]
    fn editable_masks_trace_the_size_of_each_run_and_fit_the_source_line() {
        use kurbo::Shape as _;
        let layer = |ranges: Value| {
            let doc = Document::starter()
                .apply(&[set(json!({"text":"АМ","width":250,
                "height":100,"size":16,"ranges":ranges}))])
                .expect("formatted")
                .document;
            let mut layer = doc.layer("print-a").expect("label").clone();
            layer.remember_lines(vec![crate::text::PositionedLine {
                text: "АМ".into(),
                bounds: crate::document::Bounds::new(1.5, 72., 180., 78.),
            }]);
            crate::text::outline(&layer).expect("mask").bounding_box()
        };
        let plain = layer(json!([]));
        let colored = layer(json!([{"start":1,"end":2,"style":{"fill":"#FD4C8A"}}]));
        assert_eq!(colored, plain);
        let rich = layer(json!([{"start":1,"end":2,"style":{"size":58,"weight":700}}]));
        assert!(rich.height() > plain.height() * 2.5);
        assert!(rich.width() <= 188. && rich.width() > 110.);
    }

    #[test]
    fn text_and_ranged_attributes_form_one_reversible_edit_in_unicode_characters() {
        let doc = Document::starter();
        let ranges = json!([
            {"start":0,"end":2,"style":{"italic":true}},
            {"start":2,"end":5,"style":{"weight":500,"fill":"#FD4C8A"}},
            {"start":6,"end":8,"style":{"decoration":"underline"}}
        ]);
        let original = "Е\u{301}👩‍💻 аб";
        let action = set(json!({"text": original, "ranges":ranges}));
        let change = doc.apply(&[action]).expect("three different fragments");
        let text = result(&change.document);
        assert_eq!(text["text"], original);
        assert_eq!(text["ranges"], ranges);
        let undo = change.document.revert(&change.inverse).expect("undo");
        assert_eq!(undo.document, doc);
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            change.document
        );
    }
}
