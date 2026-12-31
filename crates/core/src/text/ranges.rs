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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_opacity: Option<f32>,
}

impl InlineStyle {
    fn valid(&self) -> bool {
        *self != Self::default()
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
    use unicode_segmentation::UnicodeSegmentation as _;
    if ranges.is_empty() || old == new {
        return ranges.to_vec();
    }
    let bytes = old
        .graphemes(true)
        .zip(new.graphemes(true))
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len())
        .sum::<usize>();
    let (unchanged, before) = old.split_at(bytes);
    let after = &new[bytes..];
    let start = unchanged.chars().count();
    let suffix = before
        .graphemes(true)
        .rev()
        .zip(after.graphemes(true).rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.chars().count())
        .sum::<usize>();
    let removed = start + before.chars().count() - suffix;
    let inserted = start + after.chars().count() - suffix;
    let inherited = if removed == start {
        start.checked_sub(1)
    } else {
        Some(start)
    };
    let mut result = Vec::with_capacity(ranges.len());
    for range in ranges {
        append(&mut result, range.start, range.end.min(start), &range.style);
        if inherited.is_some_and(|at| (range.start..range.end).contains(&at)) {
            append(&mut result, start, inserted, &range.style);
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
        if self.ranges.is_none() || self.text.is_some() || self.component.is_some() {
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
    mut text: &'a str,
    mut ranges: &'a [TextRange],
    mut offset: usize,
) -> impl Iterator<Item = (&'a str, Option<&'a InlineStyle>)> {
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
            (span.end, Some(&span.style))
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
            fill_opacity: self.fill_opacity,
        })
    }
}

impl<'a> Appearance<'a> {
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
                .filter(|v| v.to_bits() != base.line_height.to_bits()),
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
            Option<&'a InlineStyle>,
        ),
    > {
        let part = text.trim_start_matches('\n');
        let mut initial = !self.in_word || part.len() != text.len();
        let start = self.offset + text.len() - part.len();
        self.offset = start + part.chars().count();
        self.in_word = part.chars().next_back().is_some_and(|c| !c.is_whitespace());
        spans(part, ranges, start).map(move |(piece, local)| {
            let style = base.with(local);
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
