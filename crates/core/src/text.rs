//! Text attributes and the document's shared typography library.
mod bidi;
mod fallback;
mod outline;
mod paragraphs;
mod ranges;
mod reflow;
use crate::{
    document::{Bounds, Kind, Layer, valid_id},
    edit::Properties,
};
pub use bidi::{Direction, VisualGrapheme, VisualRun, display_segments};
pub(crate) use outline::outline;
pub use paragraphs::{Paragraph, Paragraphs};
pub(crate) use ranges::validate_ranges;
pub use ranges::{
    Appearance, InlineStyle, RunCursor, TextRange, format_range, grapheme_boundaries, remap,
    remap_edit, spans, typing_style, word_boundary,
};
pub use reflow::Typesetter;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VerticalAlign {
    #[default]
    Top,
    Center,
    Bottom,
}

impl VerticalAlign {
    /// При нижнем выравнивании начало длинного текста выходит за верхнюю границу рамки.
    #[must_use]
    pub const fn offset(self, frame: f32, content: f32) -> f32 {
        match self {
            Self::Top => 0.,
            Self::Center => (frame - content) / 2.,
            Self::Bottom => frame - content,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Decoration {
    #[default]
    None,
    Underline,
    Strikethrough,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Growth {
    #[default]
    Fixed,
    AutoWidth,
    AutoHeight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LetterCase {
    #[default]
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

impl LetterCase {
    #[must_use]
    pub fn render(self, text: &str) -> Cow<'_, str> {
        self.render_initial(text, true)
    }

    fn render_initial(self, text: &str, mut initial: bool) -> Cow<'_, str> {
        match self {
            Self::None => Cow::Borrowed(text),
            Self::Uppercase => Cow::Owned(text.to_uppercase()),
            Self::Lowercase => Cow::Owned(text.to_lowercase()),
            Self::Capitalize => {
                let mut out = String::new();
                for ch in text.chars() {
                    if initial {
                        out.extend(ch.to_uppercase());
                    } else {
                        out.push(ch);
                    }
                    initial = ch.is_whitespace();
                }
                Cow::Owned(out)
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TextOptions {
    #[serde(skip_serializing_if = "Paragraphs::is_empty")]
    pub paragraphs: Paragraphs,
    pub align: Align,
    #[serde(skip_serializing_if = "crate::document::is_default")]
    pub direction: Direction,
    /// Vertical alignment of the full text block within the layer. Defaults to top.
    #[serde(skip_serializing_if = "crate::document::is_default")]
    pub vertical_align: VerticalAlign,
    pub decoration: Decoration,
    pub growth: Growth,
    pub italic: bool,
    pub case: LetterCase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

impl TextOptions {
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

pub type Styles = BTreeMap<String, Arc<Typography>>;

/// A fragment measured by the source editor. The y coordinate is the
/// ideographic baseline in local coordinates. Hard breaks precede the text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PositionedLine {
    pub text: String,
    pub bounds: Bounds,
}

impl PositionedLine {
    /// В positionData нижняя граница прямоугольника задаётся базовой линией фрагмента.
    pub(crate) fn area(&self, frame: Bounds) -> Bounds {
        Bounds::new(
            frame.x + self.bounds.x,
            frame.y + self.bounds.y - self.bounds.height,
            self.bounds.width,
            self.bounds.height,
        )
    }
}

/// Imported shaping data remains reusable after moves and undo. Reflow it
/// whenever the actual text or metrics differ, including via a shared style.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Measurement {
    lines: Vec<PositionedLine>,
    #[serde(default, skip_serializing_if = "Paragraphs::is_empty")]
    paragraphs: Paragraphs,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ranges: Vec<TextRange>,
    width: f32,
    height: f32,
    size: f32,
    weight: u16,
    family: String,
    line_height: f32,
    tracking: f32,
    align: Align,
    #[serde(default, skip_serializing_if = "crate::document::is_default")]
    direction: Direction,
    #[serde(default, skip_serializing_if = "crate::document::is_default")]
    vertical_align: VerticalAlign,
    case: LetterCase,
    italic: bool,
    growth: Growth,
}

impl Measurement {
    pub(crate) fn valid(&self) -> bool {
        !self.lines.is_empty()
            && self.lines.len() <= 65536
            && self.lines.iter().map(|line| line.text.len()).sum::<usize>() <= 65536
            && self.lines.iter().all(|line| line.bounds.valid())
            && self
                .paragraphs
                .valid(self.lines.iter().flat_map(|line| line.text.bytes()))
            && (self.ranges.is_empty()
                || validate_ranges(
                    &self
                        .lines
                        .iter()
                        .map(|line| line.text.as_str())
                        .collect::<String>(),
                    &self.ranges,
                    "positioned text",
                )
                .is_ok())
            && Bounds::new(0., 0., self.width, self.height).valid()
            && valid_metrics(
                &self.family,
                self.size,
                self.weight,
                self.line_height,
                self.tracking,
            )
    }

    fn matches(&self, layer: &Layer) -> bool {
        let Kind::Text {
            text,
            size,
            weight,
            family,
            line_height,
            tracking,
            options,
            ranges,
        } = &layer.kind
        else {
            return false;
        };
        (self.width - layer.bounds.width).abs() <= 0.001
            && (self.height - layer.bounds.height).abs() <= 0.001
            && self.size.to_bits() == size.to_bits()
            && self.weight == *weight
            && self.family == *family
            && self.line_height.to_bits() == line_height.to_bits()
            && self.tracking.to_bits() == tracking.to_bits()
            && self.align == options.align
            && self.paragraphs == options.paragraphs
            && self.direction == options.direction
            && self.vertical_align == options.vertical_align
            && self.case == options.case
            && self.italic == options.italic
            && self.growth == options.growth
            && (self.ranges.is_empty() && ranges.is_empty()
                || self.ranges == ranges::metric_ranges(layer, ranges))
            && self
                .lines
                .iter()
                .flat_map(|line| line.text.bytes())
                .eq(text.bytes())
    }
}

impl Layer {
    pub fn remember_lines(&mut self, lines: Vec<PositionedLine>) {
        let Kind::Text {
            size,
            weight,
            family,
            line_height,
            tracking,
            options,
            ranges,
            ..
        } = &self.kind
        else {
            return;
        };
        let measured = Measurement {
            lines,
            paragraphs: options.paragraphs.clone(),
            ranges: ranges::metric_ranges(self, ranges),
            width: self.bounds.width,
            height: self.bounds.height,
            size: *size,
            weight: *weight,
            family: family.clone(),
            line_height: *line_height,
            tracking: *tracking,
            align: options.align,
            direction: options.direction,
            vertical_align: options.vertical_align,
            case: options.case,
            italic: options.italic,
            growth: options.growth,
        };
        self.measured = (measured.valid() && measured.matches(self)).then(|| Arc::new(measured));
    }

    #[must_use]
    pub fn positioned_lines(&self) -> Option<&[PositionedLine]> {
        self.measured
            .as_ref()
            .filter(|m| m.matches(self))
            .map(|m| m.lines.as_slice())
    }

    /// Фиксированный размер ограничивает перенос, но не скрывает строки за рамкой.
    /// Возвращает область текста без изменения геометрии слоя и родительских масок.
    #[must_use]
    pub fn text_overflow(&self, frame: Bounds) -> Option<Bounds> {
        if !matches!(&self.kind, Kind::Text { options, .. } if options.growth == Growth::Fixed) {
            return None;
        }
        let lines = self.positioned_lines()?;
        // Пустой абзац занимает высоту. Если вся подпись пуста, выбрать её можно по самой рамке.
        if lines.iter().all(|line| line.text.trim().is_empty()) {
            return None;
        }
        let ink = lines
            .iter()
            .map(|line| line.area(frame))
            .reduce(Bounds::union)?;
        (ink.width > frame.width || ink.height > frame.height).then_some(ink)
    }

    /// Borrow the projected positions or measure the unchanged frame for a raw text layer.
    ///
    /// # Errors
    /// Returns an error when the layer is not text or its glyphs cannot be laid out.
    pub fn layout_lines(&self) -> Result<Cow<'_, [PositionedLine]>, String> {
        if let Some(lines) = self.positioned_lines() {
            return Ok(Cow::Borrowed(lines));
        }
        let mut current = self.clone();
        Typesetter::default().measure_within(&mut current)?;
        let measured = current.measured.ok_or("missing line measurements")?;
        Ok(Cow::Owned(Arc::unwrap_or_clone(measured).lines))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Typography {
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
    pub family: String,
    pub size: f32,
    pub weight: u16,
    pub line_height: f32,
    pub tracking: f32,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub case: LetterCase,
}

pub(crate) fn valid_metrics(
    family: &str,
    size: f32,
    weight: u16,
    leading: f32,
    tracking: f32,
) -> bool {
    (1.0..=1024.0).contains(&size)
        && (1..=1000).contains(&weight)
        && (0.1..=100.0).contains(&leading)
        && tracking.abs() <= 1024.
        && family.len() <= 256
        && !family.chars().any(char::is_control)
}

impl Typography {
    /// Накладывает метрики общего стиля, сохраняя оформление и заливку самого фрагмента.
    pub fn apply_to_range(&self, local: &mut InlineStyle) {
        local.italic = Some(self.italic);
        local.case = Some(self.case);
        local.size = Some(self.size);
        local.weight = Some(self.weight);
        local.family = Some(self.family.clone());
        local.line_height = Some(self.line_height);
        local.tracking = Some(self.tracking);
    }

    #[must_use]
    pub fn valid(&self) -> bool {
        !self.name.trim().is_empty()
            && self.name.len() <= 512
            && self.path.len() <= 2048
            && self.library.as_deref().is_none_or(valid_id)
            && valid_metrics(
                &self.family,
                self.size,
                self.weight,
                self.line_height,
                self.tracking,
            )
    }

    pub(crate) fn project(layer: &mut Arc<Layer>, styles: &Styles) -> Result<(), String> {
        let Kind::Text {
            options, ranges, ..
        } = &layer.kind
        else {
            return Ok(());
        };
        if options.style.is_none() && !ranges.iter().any(|r| r.style.typography.is_some()) {
            return Ok(());
        }
        let current = Arc::make_mut(layer);
        let lookup = |id: &str| {
            styles
                .get(id)
                .ok_or_else(|| format!("missing typography {id} on {}", current.id))
        };
        let Kind::Text {
            options,
            ranges,
            size,
            weight,
            family,
            line_height,
            tracking,
            ..
        } = &mut current.kind
        else {
            return Ok(());
        };
        if let Some(id) = &options.style {
            let style = lookup(id)?;
            options.italic = style.italic;
            options.case = style.case;
            *size = style.size;
            *weight = style.weight;
            family.clone_from(&style.family);
            *line_height = style.line_height;
            *tracking = style.tracking;
        }
        for range in ranges {
            let local = &mut range.style;
            if let Some(id) = &local.typography {
                let style = lookup(id)?;
                style.apply_to_range(local);
            }
        }
        Ok(())
    }
}

impl Properties {
    /// Проверяет ручную правку метрик, которую нельзя оставить под управлением общего стиля.
    pub(crate) const fn edits_metrics(&self) -> bool {
        self.family.is_some()
            || self.size.is_some()
            || self.weight.is_some()
            || self.tracking.is_some()
            || self.line_height.is_some()
    }

    /// Параметры абзаца и метрики образуют одно переопределение экземпляра.
    pub(crate) const fn edits_typography(&self) -> bool {
        self.text_options.is_some() || self.edits_metrics()
    }

    /// Учитывает ручные изменения до пересчёта роста рамки, чтобы одно изменение ширины не снимало стиль.
    pub(crate) fn prepare_text(&mut self, layer: &Layer, styles: &Styles) {
        let Kind::Text { options, .. } = &layer.kind else {
            return;
        };
        let explicit = self.text_options.is_some();
        self.detach_typography(layer, styles);
        if explicit {
            return;
        }
        let growth = if self.height.is_some() {
            Growth::Fixed
        } else if self.width.is_some() && options.growth == Growth::AutoWidth {
            Growth::AutoHeight
        } else {
            return;
        };
        if options.growth != growth {
            self.text_options
                .get_or_insert_with(|| options.clone())
                .growth = growth;
        }
    }

    fn detach_typography(&mut self, layer: &Layer, styles: &Styles) {
        let Kind::Text { options, .. } = &layer.kind else {
            return;
        };
        let Some(style) = options.style.as_ref().and_then(|id| styles.get(id)) else {
            return;
        };
        if self
            .text_options
            .as_ref()
            .is_some_and(|o| o.style.is_some() && o.style != options.style)
        {
            return;
        }
        if self.edits_metrics()
            || self.text_options.as_ref().is_some_and(|o| {
                o.style.is_none() || o.italic != style.italic || o.case != style.case
            })
        {
            self.size.get_or_insert(style.size);
            self.weight.get_or_insert(style.weight);
            self.line_height.get_or_insert(style.line_height);
            self.tracking.get_or_insert(style.tracking);
            self.family.get_or_insert_with(|| style.family.clone());
            let next = self.text_options.get_or_insert_with(|| TextOptions {
                case: style.case,
                italic: style.italic,
                ..options.clone()
            });
            next.style = None;
        }
    }
}
