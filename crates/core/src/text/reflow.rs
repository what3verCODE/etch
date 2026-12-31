//! Measure once in document coordinates, independently of zoom and display DPI.
use super::{Align, Appearance, Growth, LetterCase, Measurement, PositionedLine, TextRange, spans};
use crate::document::{Bounds, Kind, Layer};
use fontdb::{Family, Query, Style, Weight};
use harfrust::{Buffer, Font, ShapeOptions, ShaperFont};
use num_traits::ToPrimitive as _;
use std::{collections::HashMap, sync::Arc};
use unicode_segmentation::UnicodeSegmentation as _;

/// Per-projection caches, dropped together when a page has been typeset.
#[derive(Default)]
pub struct Typesetter {
    fonts: HashMap<(String, u16, bool), Option<Font>>,
    repeated: HashMap<String, Arc<Measurement>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Frame {
    Imported,
    Natural,
    Constrained,
}

fn font(family: &str, weight: u16, italic: bool) -> Option<Font> {
    let database = crate::fonts::database();
    let families = [
        family,
        "Segoe UI",
        "Arial",
        "Helvetica",
        "DejaVu Sans",
        "Liberation Sans",
        "Noto Sans",
    ]
    .map(Family::Name);
    let id = database.query(&Query {
        families: &families,
        weight: Weight(weight),
        style: if italic { Style::Italic } else { Style::Normal },
        ..Query::default()
    })?;
    database.with_face_data(id, |bytes, index| {
        Font::new(harfrust::font::Blob::from(bytes.to_vec()), index)
    })?
}

impl Typesetter {
    /// Measure text with the original frame retained until the next edit.
    ///
    /// # Errors
    /// Reports an invalid font run or out-of-range line dimensions.
    pub fn measure_within(&mut self, layer: &mut Layer) -> Result<(), String> {
        self.measure(layer, Frame::Imported)
    }

    pub(crate) fn constrain(&mut self, layer: &mut Layer) -> Result<(), String> {
        self.measure(layer, Frame::Constrained)
    }

    pub(crate) fn reflow(&mut self, layer: &mut Arc<Layer>) -> Result<(), String> {
        if !matches!(layer.kind, Kind::Text { .. }) || layer.positioned_lines().is_some() {
            return Ok(());
        }
        self.measure(Arc::make_mut(layer), Frame::Natural)
    }

    pub(super) fn cached_font(&mut self, style: Appearance<'_>) -> Option<&Font> {
        if self.fonts.len() >= 32 {
            self.fonts.clear();
        }
        self.fonts
            .entry((style.family.to_owned(), style.weight, style.italic))
            .or_insert_with(|| font(style.family, style.weight, style.italic))
            .as_ref()
    }

    fn face(&mut self, style: Appearance<'_>) -> Face<'_> {
        Face {
            font: self.cached_font(style),
            size: style.size,
            tracking: style.tracking,
            case: style.case,
        }
    }

    fn lines(
        &mut self,
        text: &str,
        ranges: &[TextRange],
        base: Appearance<'_>,
        limit: f32,
    ) -> Result<Vec<PositionedLine>, String> {
        let mut lines = Vec::new();
        let mut y = 0.;
        let mut offset = 0;
        for (index, paragraph) in text.split('\n').enumerate() {
            let mut prefix = if index == 0 { "" } else { "\n" };
            let mut clusters = Vec::new();
            if paragraph.is_empty() || ranges.is_empty() {
                self.face(base)
                    .append(paragraph, base.line_height, &mut clusters)?;
            } else {
                for (part, style) in spans(paragraph, ranges, offset) {
                    let style = base.with(style);
                    self.face(style)
                        .append(part, style.line_height, &mut clusters)?;
                }
                offset += paragraph.chars().count();
            }
            offset += 1;
            for (part, width, leading, height) in wrap(paragraph, limit, &clusters) {
                let baseline = y + f32::midpoint(leading, height);
                lines.push(PositionedLine {
                    text: format!("{prefix}{part}"),
                    bounds: Bounds::new(0., baseline, width.max(0.01), leading),
                });
                prefix = "";
                y += leading;
            }
        }
        Ok(lines)
    }

    fn measure(&mut self, layer: &mut Layer, frame: Frame) -> Result<(), String> {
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
            return Ok(());
        };
        if text.len() > 65536
            || !super::valid_metrics(family, *size, *weight, *line_height, *tracking)
        {
            return Err(format!("invalid text on {}", layer.id));
        }
        if let Some(measured) = self.repeated.get(text)
            && measured.matches(layer)
        {
            layer.measured = Some(Arc::clone(measured));
            return Ok(());
        }
        let limit = if options.growth == Growth::AutoWidth && frame != Frame::Constrained {
            f32::INFINITY
        } else {
            layer.bounds.width
        };
        let mut lines = self.lines(
            text,
            &super::ranges::metric_ranges(layer, ranges),
            layer.text_style().ok_or("missing text style")?,
            limit,
        )?;
        let longest = lines
            .iter()
            .map(|line| line.bounds.width)
            .fold(1_f32, f32::max);
        let height = lines.iter().map(|line| line.bounds.height).sum();
        if frame != Frame::Imported && options.growth != Growth::Fixed {
            if options.growth == Growth::AutoWidth && frame == Frame::Natural {
                layer.bounds.width = longest;
            }
            if frame != Frame::Constrained || layer.item.height != crate::layout::Sizing::Fill {
                layer.bounds.height = height;
            }
        }
        let offset = options.vertical_align.offset(layer.bounds.height, height);
        for line in &mut lines {
            line.bounds.y += offset;
            let space = layer.bounds.width - line.bounds.width;
            line.bounds.x = match options.align {
                Align::Left => 0.,
                Align::Center => space / 2.,
                Align::Right => space,
            };
        }
        layer.remember_lines(lines);
        let Some(measurement) = &layer.measured else {
            return Err(format!("text layout exceeds limits on {}", layer.id));
        };
        if self.repeated.len() < 1024
            && let Kind::Text { text, .. } = &layer.kind
        {
            self.repeated.insert(text.clone(), Arc::clone(measurement));
        }
        Ok(())
    }
}

struct Face<'a> {
    font: Option<&'a Font>,
    size: f32,
    tracking: f32,
    case: LetterCase,
}

pub(super) fn line_metrics(font: &Font) -> Option<(f32, f32)> {
    let metrics = font.metrics();
    let line = if metrics.use_typo_metrics {
        metrics.typo_line.or(metrics.hhea_line)
    } else {
        metrics.hhea_line.or(metrics.typo_line)
    }?;
    Some((
        (line.ascender - line.descender).to_f32(),
        line.descender.to_f32(),
    ))
}

pub(super) fn shape(font: &Font, rendered: &str) -> Result<Buffer, String> {
    let mut buffer = Buffer::new();
    buffer.push_str(rendered);
    buffer.guess_segment_properties();
    harfrust::shape(&ShaperFont::new(font), &mut buffer, ShapeOptions::new())
        .map_err(|e| format!("could not shape text: {e:?}"))?;
    Ok(buffer)
}

impl Face<'_> {
    fn height(&self) -> f32 {
        self.font
            .and_then(|font| {
                let (height, _) = line_metrics(font)?;
                Some(height * self.size / f32::from(font.units_per_em()))
            })
            .unwrap_or(self.size)
    }

    fn advances(&self, rendered: &str) -> Result<Vec<f32>, String> {
        let mut widths = vec![0.; rendered.len() + 1];
        if let Some(font) = self.font {
            let buffer = shape(font, rendered)?;
            let scale = self.size / f32::from(font.units_per_em());
            for (glyph, position) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
                let slot = &mut widths[glyph.cluster as usize];
                *slot = position
                    .x_advance
                    .to_f32()
                    .unwrap_or_default()
                    .mul_add(scale, *slot);
            }
        } else {
            for (index, _) in rendered.grapheme_indices(true) {
                widths[index] = self.size * 0.6;
            }
        }
        Ok(widths)
    }

    fn append(
        &self,
        text: &str,
        line_height: f32,
        output: &mut Vec<Cluster>,
    ) -> Result<(), String> {
        let mut rendered = String::new();
        let start = output.len();
        let prior = output.last().map_or(0, |c| c.end);
        let mut initial = output.last().is_none_or(|c| c.whitespace);
        let height = self.height();
        let leading = self.size * line_height;
        if text.is_empty() {
            output.push(Cluster {
                end: 0,
                rendered_end: 0,
                advance: 0.,
                height,
                leading,
                whitespace: true,
            });
            return Ok(());
        }
        for (index, cluster) in text.grapheme_indices(true) {
            if self.case == LetterCase::Capitalize && !initial {
                rendered.push_str(cluster);
            } else {
                rendered.push_str(&self.case.render(cluster));
            }
            initial = cluster.chars().all(char::is_whitespace);
            output.push(Cluster {
                end: prior + index + cluster.len(),
                rendered_end: rendered.len(),
                advance: 0.,
                height,
                leading,
                whitespace: initial,
            });
        }
        let advances = self.advances(&rendered)?;
        let mut previous = 0;
        for c in &mut output[start..] {
            c.advance = advances[previous..c.rendered_end].iter().sum::<f32>() + self.tracking;
            previous = c.rendered_end;
        }
        Ok(())
    }
}

struct Cluster {
    end: usize,
    rendered_end: usize,
    advance: f32,
    height: f32,
    leading: f32,
    whitespace: bool,
}

fn wrap<'a>(text: &'a str, limit: f32, clusters: &[Cluster]) -> Vec<(&'a str, f32, f32, f32)> {
    let mut breaks = unicode_linebreak::linebreaks(text).peekable();
    let mut rows = Vec::new();
    let mut start = 0;
    let mut width = 0.;
    let mut preferred = None;
    let offset = |end: usize| if end == 0 { 0 } else { clusters[end - 1].end };
    let row = |start, end, width| {
        let part = &text[offset(start)..offset(end)];
        let line = &clusters[start..end];
        let leading = line.iter().map(|c| c.leading).fold(0., f32::max);
        let height = line.iter().map(|c| c.height).fold(0., f32::max);
        (part, width, leading, height)
    };
    for (index, cluster) in clusters.iter().enumerate() {
        let next = cluster.advance;
        if index > start && width + next > limit {
            let (cut, measured) = preferred.take().unwrap_or((index, width));
            rows.push(row(start, cut, measured));
            start = cut;
            width -= measured;
            if index > start && width + next > limit {
                rows.push(row(start, index, width));
                start = index;
                width = 0.;
            }
        }
        width += next;
        if breaks.next_if(|(at, _)| *at <= cluster.end).is_some() {
            preferred = Some((index + 1, width));
        }
    }
    rows.push(row(start, clusters.len(), width));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn caption(align: &str, height: f32) -> Layer {
        let kind = serde_json::from_value(json!({
            "type":"text","text":"Абв\nГД","size":12,"line_height":1.5,
            "ranges":[{"start":1,"end":2,"style":{"size":32,"weight":700}}],
            "options":{"vertical_align":align,"align":"right"}
        }))
        .expect("text options");
        Layer::new(
            "caption",
            "Caption",
            kind,
            Bounds::new(0., 0., 300., height),
            "#123456",
        )
    }

    #[test]
    fn legacy_measurements_survive_reload_replay_and_undo_but_not_an_alignment_change() {
        use crate::{
            document::{Document, Page},
            edit::Operation,
            scene::Scene,
        };
        let mut layer = caption("top", 150.);
        let original = PositionedLine {
            text: "Абв\nГД".into(),
            bounds: Bounds::new(9., 31., 87., 34.),
        };
        layer.remember_lines(vec![original.clone()]);
        let saved = serde_json::to_value(layer).expect("old layer");
        assert!(saved["kind"]["options"].get("vertical_align").is_none());
        assert!(saved["measured"].get("vertical_align").is_none());
        let mut page = Page::new("one", "Caption");
        page.layers.push(Arc::new(
            serde_json::from_value(saved).expect("legacy record"),
        ));
        let doc = Document::new("doc", "Document", vec![page]);
        let projected = |doc: &Document| {
            let scene = Scene::for_document(doc, &doc.pages[0]).expect("layout");
            scene
                .get("caption")
                .expect("label")
                .layer
                .positioned_lines()
                .expect("positions")
                .to_vec()
        };
        assert_eq!(projected(&doc), std::slice::from_ref(&original));
        let op: Operation = serde_json::from_value(json!({"op":"set","id":"caption","fields":{
            "text_options":{"align":"right","vertical_align":"bottom"}
        }}))
        .expect("align");
        let applied = doc.apply(&[op]).expect("bottom");
        let output = projected(&applied.document);
        assert_eq!(output.len(), 2);
        assert!(output[0].bounds.y > 84.);
        assert_eq!(
            doc.replay(&applied.inverse).expect("replay"),
            applied.document
        );
        let wire = serde_json::to_vec(&applied.document).expect("save");
        let opened: Document = serde_json::from_slice(&wire).expect("reopen");
        assert_eq!(projected(&opened), output);
        let undone = opened.revert(&applied.inverse).expect("undo").document;
        assert_eq!(projected(&undone), [original]);
        assert_eq!(undone, doc);
    }

    #[test]
    fn constrained_height_repositions_only_the_spare_space_and_glyph_outlines_follow() {
        use kurbo::Shape as _;
        let mut layer = caption("bottom", 150.);
        let Kind::Text { options, .. } = &mut layer.kind else {
            panic!("text")
        };
        options.growth = Growth::AutoHeight;
        layer.item.height = crate::layout::Sizing::Fill;
        let mut typesetter = Typesetter::default();
        let mut label = Arc::new(layer);
        typesetter.reflow(&mut label).expect("natural");
        assert!((label.bounds.height - 66.).abs() < 0.001);
        let top = label.positioned_lines().expect("natural positions")[0]
            .bounds
            .y;
        let first = crate::text::outline(&label)
            .expect("outline")
            .bounding_box();
        let layer = Arc::make_mut(&mut label);
        layer.bounds.height = 186.;
        typesetter.constrain(layer).expect("fill");
        let shifted = layer.positioned_lines().expect("fill positions")[0]
            .bounds
            .y;
        assert!((shifted - top - 120.).abs() < 0.001);
        let next = crate::text::outline(layer)
            .expect("shifted outline")
            .bounding_box();
        assert!((next.y0 - first.y0 - 120.).abs() < 0.001);
        assert!((next.y1 - first.y1 - 120.).abs() < 0.001);
        layer.item.height = crate::layout::Sizing::Fixed;
        layer.bounds.width = 1.;
        typesetter.constrain(layer).expect("wrapped");
        assert!(layer.bounds.height > 66.);
        assert!(layer.positioned_lines().expect("wrap")[0].bounds.y < 60.);
    }

    #[test]
    fn vertical_alignment_in_a_short_text_mask_cannot_reveal_hidden_lines_outside_the_frame() {
        use crate::{
            combination::Combination,
            document::{Document, Page},
            scene::Scene,
        };
        let glyph = Layer::new(
            "text",
            "Text",
            serde_json::from_value(json!({
                "type":"text","text":"АБ\nВГ","size":32,"line_height":1.5,
                "options":{"vertical_align":"bottom"}
            }))
            .expect("text"),
            Bounds::new(0., 60., 140., 36.),
            "#ffffff",
        );
        let bounds = Bounds::new(0., 0., 140., 160.);
        let ink = Layer::new("ink", "Ink", Kind::Rectangle, bounds, "#123456");
        let mut group = Layer::new(
            "mask",
            "Masked ink",
            Kind::Group {
                children: vec![Arc::new(glyph), Arc::new(ink)],
            },
            bounds,
            "#ffffff",
        );
        group.combination = Combination::Mask;
        let mut page = Page::new("one", "Caption");
        page.layers.push(Arc::new(group));
        let doc = Document::new("doc", "Document", vec![page]);
        let scene = Scene::for_document(&doc, &doc.pages[0]).expect("mask");
        let item = scene.get("mask").expect("group");
        let extent = item.paint_extent();
        assert!(
            extent.y >= 59.999 && extent.y + extent.height <= 96.001,
            "mask escapes its text frame: {extent:?}"
        );
        assert!(extent.height > 5.);
        assert!((0..140).all(|x: u16| scene.hit((f32::from(x), 30.)).is_none()));
        assert!((0..140).any(|x: u16| scene.hit((f32::from(x), 75.)).is_some()));
    }

    #[test]
    fn vertical_align_places_the_whole_styled_block_and_accepts_negative_free_space() {
        let mut typesetter = Typesetter::default();
        let mut first = caption("top", 150.);
        typesetter.measure_within(&mut first).expect("top");
        let top = first.positioned_lines().expect("lines");
        assert_eq!(top.len(), 2);
        assert!((top[0].bounds.height - 48.).abs() < 0.001);
        assert!((top[1].bounds.height - 18.).abs() < 0.001);
        for (align, height, shift) in [
            ("center", 150., 42.),
            ("bottom", 150., 84.),
            ("center", 46., -10.),
            ("bottom", 46., -20.),
            ("top", 46., 0.),
        ] {
            let mut layer = caption(align, height);
            typesetter.measure_within(&mut layer).expect("positioned");
            let lines = layer.positioned_lines().expect("measured");
            assert_eq!(lines.len(), 2);
            for (line, reference) in lines.iter().zip(top) {
                assert!(
                    (line.bounds.y - reference.bounds.y - shift).abs() < 0.001,
                    "{align} {height}: {line:?}"
                );
                assert!((line.bounds.x - reference.bounds.x).abs() < 0.001);
                assert!((line.bounds.x + line.bounds.width - 300.).abs() < 0.001);
            }
        }
    }
}
