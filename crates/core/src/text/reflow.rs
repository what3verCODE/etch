//! Measure once in document coordinates, independently of zoom and display DPI.
use super::{
    Align, Appearance, Growth, LetterCase, Measurement, PositionedLine, TextOptions, TextRange,
    spans,
};
use crate::document::{Bounds, Kind, Layer};
mod justify;
use fontdb::{Family, Query, Style, Weight};
use harfrust::{Buffer, Font, ShapeOptions, ShaperFont};
use num_traits::ToPrimitive as _;
use std::{collections::HashMap, sync::Arc};
use unicode_segmentation::UnicodeSegmentation as _;

/// Per-projection caches, dropped together when a page has been typeset.
#[derive(Default)]
pub struct Typesetter {
    fonts: HashMap<(String, u16, bool), Option<Font>>,
    repeated: HashMap<String, (Frame, Arc<Measurement>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Frame {
    Imported,
    Natural,
    Constrained { fill_height: bool },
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
        "Ubuntu",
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

    /// Измеряет очередную версию подписи, оставляя предыдущие варианты за пределами кэша страницы.
    ///
    /// # Errors
    /// Возвращает ошибку для недопустимых метрик или размеров строки.
    pub fn measure_draft(&mut self, layer: &mut Layer, constrained: bool) -> Result<(), String> {
        self.repeated.clear();
        if constrained {
            self.constrain(layer)
        } else {
            self.measure(layer, Frame::Natural)
        }
    }

    pub(crate) fn constrain(&mut self, layer: &mut Layer) -> Result<(), String> {
        let fill_height = layer.item.height == crate::layout::Sizing::Fill;
        self.measure(layer, Frame::Constrained { fill_height })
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

    /// Отсутствующие буквы измеряются тем же шрифтом, которым они будут напечатаны.
    fn append_run(
        &mut self,
        text: &str,
        style: Appearance<'_>,
        output: &mut Vec<Cluster>,
    ) -> Result<(), String> {
        for (part, resolved) in self.font_runs(text, style) {
            self.face(resolved)
                .append(part, resolved.line_height, output)?;
        }
        Ok(())
    }

    fn lines(
        &mut self,
        text: &str,
        ranges: &[TextRange],
        options: &TextOptions,
        base: Appearance<'_>,
        limit: f32,
    ) -> Result<(Vec<PositionedLine>, f32, f32), String> {
        let mut longest = 1_f32;
        let mut lines = Vec::new();
        let mut y = 0.;
        let mut offset = 0;
        for (index, paragraph) in text.split('\n').enumerate() {
            let settings = options.paragraphs.at(index);
            let default = base.in_paragraph(settings, None);
            let mut prefix = if index == 0 { "" } else { "\n" };
            let mut clusters = Vec::new();
            if paragraph.is_empty() || ranges.is_empty() {
                self.append_run(paragraph, default, &mut clusters)?;
            } else {
                for (part, style) in spans(paragraph, ranges, offset) {
                    let style = base.in_paragraph(settings, style);
                    self.append_run(part, style, &mut clusters)?;
                }
                offset += paragraph.chars().count();
            }
            offset += 1;
            let align = settings.align.unwrap_or(options.align);
            let direction = settings.direction.unwrap_or(options.direction);
            let rows = wrap(paragraph, limit, &clusters, align == Align::Justify);
            let mut rows = rows.iter().peekable();
            while let Some(row) = rows.next() {
                let baseline = y + f32::midpoint(row.leading, row.height);
                let mut bounds = Bounds::new(0., baseline, row.width.max(0.01), row.leading);
                if align == Align::Justify && limit.is_finite() {
                    if rows.peek().is_some()
                        && row.justify(
                            &mut lines,
                            prefix,
                            direction,
                            Bounds {
                                width: limit,
                                ..bounds
                            },
                        )
                    {
                        longest = longest.max(limit);
                        prefix = "";
                        y += row.leading;
                        continue;
                    }
                    if direction.right_to_left(paragraph) {
                        bounds.x = limit - bounds.width;
                    }
                }
                lines.push(PositionedLine {
                    text: format!("{prefix}{}", row.text),
                    bounds,
                });
                longest = longest.max(bounds.width);
                prefix = "";
                y += row.leading;
            }
        }
        Ok((lines, longest, y))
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
        // У одинаковых подписей в соседних кнопках могут совпадать рамки до расчёта, но различаться оси Fill.
        if let Some((source, measured)) = self.repeated.get(text)
            && *source == frame
            && measured.matches(layer)
        {
            layer.measured = Some(Arc::clone(measured));
            return Ok(());
        }
        let limit =
            if options.growth == Growth::AutoWidth && !matches!(frame, Frame::Constrained { .. }) {
                f32::INFINITY
            } else {
                layer.bounds.width
            };
        let (mut lines, longest, height) = self.lines(
            text,
            &super::ranges::metric_ranges(layer, ranges),
            options,
            layer.text_style().ok_or("missing text style")?,
            limit,
        )?;
        if frame != Frame::Imported && options.growth != Growth::Fixed {
            if options.growth == Growth::AutoWidth && frame == Frame::Natural {
                layer.bounds.width = longest;
            }
            if !matches!(frame, Frame::Constrained { fill_height: true }) {
                layer.bounds.height = height;
            }
        }
        let offset = options.vertical_align.offset(layer.bounds.height, height);
        let mut paragraph = 0;
        for line in &mut lines {
            let (align, _) = options.line_options(line, &mut paragraph);
            line.bounds.y += offset;
            let space = layer.bounds.width - line.bounds.width;
            line.bounds.x = match align {
                Align::Left => 0.,
                Align::Justify => line.bounds.x,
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
            self.repeated
                .insert(text.clone(), (frame, Arc::clone(measurement)));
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

pub(super) fn shape(
    font: &Font,
    rendered: &str,
    direction: harfrust::Direction,
) -> Result<Buffer, String> {
    let mut buffer = Buffer::new();
    buffer.push_str(rendered);
    buffer.set_direction(direction);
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
            let buffer = shape(font, rendered, harfrust::Direction::Invalid)?;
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

struct Row<'a> {
    text: &'a str,
    clusters: &'a [Cluster],
    width: f32,
    leading: f32,
    height: f32,
}

fn wrap<'a>(
    text: &'a str,
    limit: f32,
    clusters: &'a [Cluster],
    hanging_spaces: bool,
) -> Vec<Row<'a>> {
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
        Row {
            text: part,
            clusters: line,
            width,
            leading,
            height,
        }
    };
    for (index, cluster) in clusters.iter().enumerate() {
        let next = cluster.advance;
        if index > start && width + next > limit && !(hanging_spaces && cluster.whitespace) {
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

    /// Два пустых абзаца смещают единственное слово целиком за пределы рамки.
    #[test]
    fn fixed_text_overflow_includes_the_only_word_after_two_blank_paragraphs() {
        use crate::{
            document::{Document, Page},
            scene::Scene,
        };
        let kind = serde_json::from_value(json!({
            "type":"text","text":"\n\nЗавтра","size":20,"line_height":1.5,
            "options":{"growth":"fixed"}
        }))
        .expect("caption");
        let text = Layer::new(
            "caption",
            "Caption",
            kind,
            Bounds::new(0., 0., 180., 45.),
            "#2468AC",
        );
        let mut page = Page::new("one", "Caption");
        page.layers.push(Arc::new(text));
        let doc = Document::new("doc", "Document", vec![page]);
        let scene = Scene::for_document(&doc, &doc.pages[0]).expect("scene");
        assert_eq!(
            scene.hit((18., 75.)).expect("last word").layer.id,
            "caption"
        );
        assert!(scene.hit((18., 16.)).is_none());
    }

    /// По видимым строкам можно выбрать подпись за пределами её фиксированной рамки.
    #[test]
    fn fixed_text_overflow_uses_the_measured_rows_for_paint_and_pointer_hits() {
        use crate::{
            document::{Document, Page},
            scene::Scene,
        };
        for align in ["top", "center", "bottom"] {
            let mut layer = caption(align, 20.);
            layer.bounds.x = 37.;
            layer.bounds.y = 95.;
            let frame = layer.bounds;
            let mut page = Page::new("one", "Caption");
            page.layers.push(Arc::new(layer));
            let doc = Document::new("doc", "Document", vec![page]);
            let scene = Scene::for_document(&doc, &doc.pages[0]).expect("caption");
            let item = scene.get("caption").expect("visible");
            assert_eq!(item.bounds, frame);
            let ink = item.paint_extent();
            assert!(ink.height > 60., "{align}: {ink:?}");
            let rows = item.layer.positioned_lines().expect("positions");
            assert_eq!(rows.len(), 2);
            for row in rows {
                let x = frame.x + row.bounds.x + row.bounds.width / 2.;
                let y = frame.y + row.bounds.y - row.bounds.height / 2.;
                assert!(scene.hit((x, y)).is_some(), "{align}: {x}, {y}");
                assert!(scene.hit((frame.x + 5., y)).is_none());
            }
            assert!(scene.hit((frame.x + 5., frame.y + 10.)).is_none());
        }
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

    /// Изменение ширины и высоты слоя считает базовые линии, а не количество слов в них.
    #[test]
    fn justified_auto_height_counts_rows_once_and_keeps_neighbors_after_switching_growth() {
        let text = "Заказ\nСрок доставки зависит от времени оформления заказа.\nИтого";
        let kind = serde_json::from_value(json!({
            "type":"text","text":text,"size":16,"line_height":1.25,
            "options":{"growth":"auto_height","paragraphs":[
                {"index":1,"align":"justify"},{"index":2,"align":"right"}
            ]}
        }))
        .expect("caption");
        let mut layer = Arc::new(Layer::new(
            "card",
            "Delivery",
            kind,
            Bounds::new(0., 0., 170., 40.),
            "#000000",
        ));
        let mut typesetter = Typesetter::default();
        typesetter.reflow(&mut layer).expect("wrapped card");
        let lines = layer.positioned_lines().expect("positions");
        let mut height = 0.;
        let mut expanded = false;
        for row in lines.chunk_by(|a, b| (a.bounds.y - b.bounds.y).abs() < 0.01) {
            height += 20.;
            if row.len() > 1 {
                let word = row
                    .iter()
                    .rfind(|word| !word.text.trim().is_empty())
                    .expect("word");
                assert!((word.bounds.x + word.bounds.width - 170.).abs() < 0.01);
                expanded = true;
            }
        }
        assert!(expanded);
        assert!((layer.bounds.height - height).abs() < 0.01);
        assert!(lines[0].bounds.x.abs() < 0.01);
        let last = lines.last().expect("total");
        assert_eq!(last.text, "\nИтого");
        assert!((last.bounds.x + last.bounds.width - 170.).abs() < 0.01);
        let Kind::Text { options, .. } = &mut Arc::make_mut(&mut layer).kind else {
            panic!("text")
        };
        options.growth = Growth::AutoWidth;
        typesetter.reflow(&mut layer).expect("natural width");
        let natural = layer.positioned_lines().expect("natural");
        assert_eq!(natural.len(), 3);
        assert!((layer.bounds.height - 60.).abs() < 0.01);
        assert!((natural[1].bounds.width - layer.bounds.width).abs() < 0.01);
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
