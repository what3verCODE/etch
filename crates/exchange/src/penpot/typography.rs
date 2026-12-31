use super::{
    Report, Tree,
    shape::{first_fill, hex_color, number},
};
use etch_core::{
    document::{Bounds, Document, Kind},
    text::{
        Align, Decoration, Growth, InlineStyle, LetterCase, PositionedLine, TextOptions, TextRange,
        Typography, VerticalAlign,
    },
};
use serde::Deserialize as _;
use serde_json::Value;
use std::sync::Arc;

fn case(raw: &Value) -> LetterCase {
    match raw.as_str() {
        Some("uppercase") => LetterCase::Uppercase,
        Some("lowercase") => LetterCase::Lowercase,
        Some("capitalize") => LetterCase::Capitalize,
        _ => LetterCase::None,
    }
}

pub(super) struct Label<'a> {
    pub kind: Kind,
    pub paint: &'a Value,
    pub lines: Option<Vec<PositionedLine>>,
}

fn positions(entries: &[Value], text: &str, origin: Bounds) -> Option<Vec<PositionedLine>> {
    if entries.is_empty() || entries.len() > 65_536 {
        return None;
    }
    let mut boundaries = etch_core::text::grapheme_boundaries(text).peekable();
    let check = entries.len() > 1 && (!text.is_ascii() || text.contains("\r\n"));
    let mut consumed = 0;
    let mut remaining = text;
    let mut lines = Vec::with_capacity(entries.len());
    for entry in entries {
        let fragment = entry["text"].as_str()?;
        let current = remaining.trim_start_matches('\n');
        let tail = current.strip_prefix(fragment)?;
        let part = remaining.get(..remaining.len() - tail.len())?;
        if check && !tail.is_empty() {
            consumed += part.chars().count();
            while boundaries.next_if(|&at| at < consumed).is_some() {}
            if boundaries.peek() != Some(&consumed) {
                return None;
            }
        }
        remaining = tail;
        lines.push(PositionedLine {
            text: part.into(),
            bounds: Bounds::new(
                number(&entry["x"])? - origin.x,
                number(&entry["y"])? - origin.y,
                number(&entry["width"])?,
                number(&entry["height"])?,
            ),
        });
    }
    if !remaining.is_empty() || lines.iter().any(|line| !line.bounds.valid()) {
        return None;
    }
    Some(lines)
}

fn weight(raw: &Value) -> u16 {
    if raw == "bold" {
        return 700;
    }
    raw.as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| u16::deserialize(raw).ok())
        .unwrap_or(400)
}

pub(super) fn register(
    raw: &Value,
    id: &str,
    file: &str,
    document: &mut Document,
    report: &mut Report,
) -> Result<(), String> {
    let style = Typography {
        name: raw["name"].as_str().unwrap_or_default().into(),
        family: raw["fontFamily"].as_str().unwrap_or_default().into(),
        path: raw["path"].as_str().unwrap_or_default().into(),
        library: (file != report.source).then(|| file.to_owned()),
        size: number(&raw["fontSize"]).unwrap_or(14.),
        weight: weight(&raw["fontWeight"]),
        italic: raw["fontStyle"] == "italic",
        case: case(&raw["textTransform"]),
        line_height: number(&raw["lineHeight"]).unwrap_or(1.25),
        tracking: number(&raw["letterSpacing"]).unwrap_or(0.),
    };
    if raw["id"] != id || !style.valid() {
        report.warn(None, None, &format!("Некорректный стиль текста {id}"));
        return Ok(());
    }
    if !style.family.is_empty() && !crate::fonts::available(&style.family) {
        report.warn(
            None,
            None,
            &format!("Не найден шрифт {} из стиля {id}", style.family),
        );
    }
    if Arc::make_mut(&mut document.typographies)
        .insert(id.into(), Arc::new(style))
        .is_some()
    {
        return Err(format!("duplicate typography {id}"));
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Run<'a> {
    node: &'a Value,
    paragraph: &'a Value,
    decoration: &'a Value,
    start: usize,
    end: usize,
}

impl<'a> Run<'a> {
    fn get(self, name: &str) -> &'a Value {
        self.node.get(name).unwrap_or_else(|| &self.paragraph[name])
    }

    fn paint(self, source: &'a Value) -> &'a Value {
        [self.node, self.paragraph]
            .into_iter()
            .find(|value| value.get("fills").is_some() || value.get("fillColor").is_some())
            .unwrap_or(source)
    }
}

#[derive(Default)]
struct Content<'a> {
    text: String,
    count: usize,
    runs: Vec<Run<'a>>,
}

impl<'a> Content<'a> {
    fn collect(&mut self, node: &'a Value, paragraph: &'a Value, depth: u8) -> Result<(), String> {
        if depth > 20 || !node.is_object() {
            return Err("invalid text structure".into());
        }
        let paragraph = if node["type"] == "paragraph" {
            node
        } else {
            paragraph
        };
        if let Some(value) = node["text"].as_str() {
            let start = self.count;
            self.count += value.chars().count();
            self.text.push_str(value);
            self.runs.push(Run {
                node,
                paragraph,
                decoration: node
                    .get("textDecoration")
                    .unwrap_or_else(|| &paragraph["textDecoration"]),
                start,
                end: self.count,
            });
        } else if let Some(children) = node["children"].as_array() {
            for (index, child) in children.iter().enumerate() {
                if index > 0 && child["type"] == "paragraph" {
                    self.text.push('\n');
                    self.count += 1;
                }
                self.collect(child, paragraph, depth + 1)?;
            }
        }
        if self.text.len() > 65_536 || self.runs.len() > 65_536 {
            return Err("text exceeds 64 KiB or has too many fragments".into());
        }
        Ok(())
    }

    fn first(&self, root: &'a Value) -> Run<'a> {
        self.runs
            .iter()
            .copied()
            .find(|run| run.start != run.end)
            .or_else(|| self.runs.first().copied())
            .unwrap_or_else(|| Run {
                node: root,
                paragraph: root,
                decoration: &root["textDecoration"],
                start: 0,
                end: 0,
            })
    }

    // Measured spans can refine the paragraph default. An explicit value on
    // an editable text node (including "none") takes precedence over both.
    fn decorations(&mut self, entries: &'a [Value], lines: &[PositionedLine]) {
        if self
            .runs
            .iter()
            .all(|run| !run.node["textDecoration"].is_null())
            || entries
                .iter()
                .all(|entry| entry["textDecoration"].is_null())
        {
            return;
        }
        let mut spans = entries
            .iter()
            .zip(lines)
            .scan(0, |end, (entry, line)| {
                *end += line.text.chars().count();
                Some((
                    *end,
                    entry.get("textDecoration").filter(|value| !value.is_null()),
                ))
            })
            .peekable();
        let mut runs = Vec::with_capacity(self.runs.len());
        for mut run in self.runs.iter().copied() {
            if !run.node["textDecoration"].is_null() || run.start == run.end {
                runs.push(run);
                continue;
            }
            while run.start < run.end {
                while spans.next_if(|&(end, _)| end <= run.start).is_some() {}
                let Some(&(limit, decoration)) = spans.peek() else {
                    return;
                };
                let end = run.end.min(limit);
                runs.push(Run {
                    decoration: decoration.unwrap_or(run.decoration),
                    end,
                    ..run
                });
                run.start = end;
            }
        }
        self.runs = runs;
    }
}

struct Face<'a> {
    options: TextOptions,
    family: &'a str,
    weight: u16,
    size: f32,
    line_height: f32,
    tracking: f32,
    fill: Option<&'a str>,
    opacity: f32,
}

impl Face<'_> {
    fn difference(&self, base: &Self, split_links: bool) -> InlineStyle {
        let options = &self.options;
        let other = &base.options;
        InlineStyle {
            family: (self.family != base.family).then(|| self.family.into()),
            weight: (self.weight != base.weight).then_some(self.weight),
            size: (self.size.to_bits() != base.size.to_bits()).then_some(self.size),
            line_height: (self.line_height.to_bits() != base.line_height.to_bits())
                .then_some(self.line_height),
            tracking: (self.tracking.to_bits() != base.tracking.to_bits()).then_some(self.tracking),
            fill: self
                .fill
                .filter(|color| Some(*color) != base.fill)
                .map(hex_color),
            fill_opacity: (self.opacity.to_bits() != base.opacity.to_bits())
                .then_some(self.opacity),
            italic: (options.italic != other.italic).then_some(options.italic),
            decoration: (options.decoration != other.decoration).then_some(options.decoration),
            case: (options.case != other.case).then_some(options.case),
            typography: if split_links {
                options.style.clone()
            } else {
                None
            },
        }
    }
}

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    fn vertical_align(&mut self, id: &str, source: &Value, first: Run<'_>) -> VerticalAlign {
        let value = [
            &source["content"]["verticalAlign"],
            &source["verticalAlign"],
            first.get("verticalAlign"),
        ]
        .into_iter()
        .find(|value| !value.is_null());
        match value.map(Value::as_str) {
            None | Some(Some("top")) => VerticalAlign::Top,
            Some(Some("center")) => VerticalAlign::Center,
            Some(Some("bottom")) => VerticalAlign::Bottom,
            _ => {
                self.issue(
                    id,
                    "Неизвестное вертикальное выравнивание текста. Выбран верхний край",
                );
                VerticalAlign::Top
            }
        }
    }

    fn text_options(&mut self, id: &str, source: &Value, run: Run<'_>) -> TextOptions {
        let align = match run.get("textAlign").as_str() {
            Some("center") => Align::Center,
            Some("right" | "end") => Align::Right,
            Some("left" | "start") | None => Align::Left,
            _ => {
                self.issue(id, "У текста использовано выравнивание влево");
                Align::Left
            }
        };
        let decoration = match run.decoration.as_str() {
            Some("underline") => Decoration::Underline,
            Some("line-through" | "strikethrough") => Decoration::Strikethrough,
            Some("none") | None => Decoration::None,
            _ => {
                self.issue(id, "Неизвестная декорация текста");
                Decoration::None
            }
        };
        let growth = match source["growType"].as_str() {
            Some("auto-width") => Growth::AutoWidth,
            Some("auto-height") => Growth::AutoHeight,
            _ => Growth::Fixed,
        };
        let reference = run.get("typographyRefId").as_str().and_then(|key| {
            let file = run.get("typographyRefFile").as_str();
            if self.styles.get(key).is_some_and(|style| {
                file.is_none_or(|file| {
                    file == style.library.as_deref().unwrap_or(&self.report.source)
                })
            }) {
                Some(key.to_owned())
            } else {
                self.issue(
                    id,
                    &format!(
                        "Не найден стиль текста {key} из файла {}, оставлены локальные параметры",
                        file.unwrap_or(&self.report.source)
                    ),
                );
                None
            }
        });
        TextOptions {
            align,
            vertical_align: VerticalAlign::Top,
            decoration,
            growth,
            case: case(run.get("textTransform")),
            italic: matches!(run.get("fontStyle").as_str(), Some("italic" | "oblique")),
            style: reference,
        }
    }

    fn face<'a>(&mut self, id: &str, source: &'a Value, run: Run<'a>) -> Face<'a> {
        if run
            .get("appliedTokens")
            .as_object()
            .is_some_and(|tokens| !tokens.is_empty())
        {
            self.issue(
                id,
                &format!(
                    "У фрагмента {}..{} сохранены значения без привязки к токенам",
                    run.start, run.end
                ),
            );
        }
        let paint = run.paint(source);
        let fill = first_fill(paint).or_else(|| first_fill(source));
        let opacity = if fill.is_none() {
            0.
        } else {
            number(&paint["fills"][0]["fillOpacity"]).unwrap_or(1.)
        };
        if !std::ptr::eq(paint, source) {
            let brush = &paint["fills"][0];
            if paint["fills"]
                .as_array()
                .is_some_and(|fills| fills.len() > 1)
                || !brush["fillColorGradient"].is_null()
                || !brush["fillImage"].is_null()
            {
                self.issue(
                    id,
                    &format!(
                        "Текст {}..{} поддерживает одну сплошную заливку",
                        run.start, run.end
                    ),
                );
            }
        }
        Face {
            options: self.text_options(id, source, run),
            family: run.get("fontFamily").as_str().unwrap_or_default(),
            weight: weight(run.get("fontWeight")),
            size: number(run.get("fontSize")).unwrap_or(14.),
            line_height: number(run.get("lineHeight")).unwrap_or(1.25),
            tracking: number(run.get("letterSpacing")).unwrap_or(0.),
            fill,
            opacity,
        }
    }

    pub(super) fn text<'a>(
        &mut self,
        id: &str,
        source: &'a Value,
        origin: Bounds,
    ) -> Result<Label<'a>, String> {
        let root = &source["content"];
        let mut content = Content::default();
        content.collect(root, root, 0)?;
        let lines = source["positionData"].as_array().and_then(|entries| {
            let lines = positions(entries, &content.text, origin)?;
            content.decorations(entries, &lines);
            Some(lines)
        });
        let first = content.first(root);
        let multiple = content.runs.len() > 1;
        let split_links = multiple
            && content.runs.iter().copied().any(|run| {
                run.start != run.end
                    && (run.get("typographyRefId") != first.get("typographyRefId")
                        || run.get("typographyRefFile") != first.get("typographyRefFile"))
            });
        let mut base = self.face(id, source, first);
        base.options.vertical_align = self.vertical_align(id, source, first);
        let mut faces = std::collections::HashSet::new();
        let mut ranges: Vec<TextRange> = Vec::new();
        let mut warned_alignment = false;
        for run in content.runs {
            if run.start == run.end && !content.text.is_empty() {
                continue;
            }
            let next;
            let face = if run.start == first.start && std::ptr::eq(run.node, first.node) {
                &base
            } else {
                next = self.face(id, source, run);
                &next
            };
            let family = face.family;
            if !family.is_empty()
                && (!multiple || faces.insert(family))
                && !crate::fonts::available(family)
            {
                self.issue(
                    id,
                    &format!("Не найден шрифт {family}, временно используется системный"),
                );
            }
            if !multiple {
                continue;
            }
            if !warned_alignment && face.options.align != base.options.align {
                self.issue(
                    id,
                    "У абзацев разное выравнивание, применено выравнивание первого",
                );
                warned_alignment = true;
            }
            let style = face.difference(&base, split_links);
            if style != InlineStyle::default() && run.start < run.end {
                if let Some(last) = ranges.last_mut()
                    && last.end == run.start
                    && last.style == style
                {
                    last.end = run.end;
                } else {
                    ranges.push(TextRange {
                        start: run.start,
                        end: run.end,
                        style,
                    });
                }
            }
        }
        if split_links {
            base.options.style = None;
        }
        if crate::fragments::align_graphemes(&content.text, &mut ranges) {
            self.issue(
                id,
                "Стили частей одной графемы различались, применён стиль первого символа",
            );
        }
        Ok(Label {
            kind: Kind::Text {
                options: base.options,
                text: content.text,
                ranges,
                size: base.size,
                weight: base.weight,
                line_height: base.line_height,
                tracking: base.tracking,
                family: base.family.into(),
            },
            paint: first.paint(source),
            lines,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::archive};
    use etch_core::document::Kind;
    use serde_json::json;

    #[test]
    fn vertical_alignment_keeps_imported_baselines_until_reflow_and_they_return_on_undo() {
        use etch_core::{document::Document, edit::Operation, scene::Scene, text::VerticalAlign};
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "type":"text","width":150,"height":80,"verticalAlign":"top",
                "content":{"type":"root","verticalAlign":"bottom","children":[
                    {"type":"paragraph","fontSize":14,"lineHeight":1.5,"children":[
                        {"text":"А"},{"text":"Б","fontSize":20,"fontWeight":700}
                    ]},
                    {"type":"paragraph","fontSize":14,"lineHeight":1.5,"children":[{"text":"В"}]}
                ]},
                "positionData":[
                    {"text":"А","x":242,"y":137,"width":11,"height":20},
                    {"text":"Б","x":253,"y":137,"width":16,"height":30},
                    {"text":"В","x":242,"y":160,"width":11,"height":20}
                ]
            }),
        );
        let preview = read(input, None).expect("positioned text");
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        let lines = |doc: &Document| {
            let scene = Scene::for_document(doc, &doc.pages[0]).expect("projection");
            let layer = &scene.get("a").expect("label").layer;
            let Kind::Text { options, .. } = &layer.kind else {
                panic!("text")
            };
            assert_eq!(options.vertical_align, VerticalAlign::Bottom);
            layer.positioned_lines().expect("positions").to_vec()
        };
        let original = lines(&doc);
        assert_eq!(original.len(), 3);
        assert_eq!(
            original
                .iter()
                .map(|line| line.bounds.y.to_bits())
                .collect::<Vec<_>>(),
            [50_f32.to_bits(), 50_f32.to_bits(), 73_f32.to_bits()]
        );
        let wire = serde_json::to_vec(&doc).expect("save");
        let opened: Document = serde_json::from_slice(&wire).expect("load");
        assert_eq!(lines(&opened), original);
        let change = |height| {
            serde_json::from_value::<Operation>(
                json!({"op":"set","id":"a","fields":{"height":height}}),
            )
            .expect("resize")
        };
        let taller = opened.apply(&[change(130)]).expect("tall");
        let short = opened.apply(&[change(30)]).expect("short");
        let tall_lines = lines(&taller.document);
        let short_lines = lines(&short.document);
        assert_eq!(tall_lines.len(), 2);
        assert_eq!(short_lines.len(), 2);
        for (one, two) in tall_lines.iter().zip(short_lines) {
            assert!((one.bounds.y - two.bounds.y - 100.).abs() < 0.001);
        }
        let restored = taller
            .document
            .revert(&taller.inverse)
            .expect("undo")
            .document;
        assert_eq!(lines(&restored), original);
    }

    #[test]
    fn vertical_alignment_without_positions_uses_the_container_and_reports_one_unknown_value() {
        use etch_core::text::VerticalAlign;
        let sample = |root: &str, shape: &str| {
            let input = archive(
                1,
                &["a", "b"],
                &json!({
                    "type":"text","width":150,"height":120,
                    "verticalAlign":shape,
                    "content":{"type":"root","verticalAlign":if root.is_empty(){None}else{Some(root)},
                    "children":[{"type":"paragraph","fontSize":20,"lineHeight":1.5,"children":[
                        {"text":"А","fontWeight":700},{"text":"Б","fontWeight":400}
                    ]}]},
                    "positionData":[{"text":"stale","x":240,"y":100,"width":20,"height":20}]
                }),
            );
            let preview = read(input, None).expect("penpot");
            let layer = preview.document.layer("a").expect("label");
            let Kind::Text { options, .. } = &layer.kind else {
                panic!("text")
            };
            let lines = layer.positioned_lines().expect("positions");
            assert_eq!(lines.len(), 1);
            assert_eq!(lines[0].text, "АБ");
            (
                options.vertical_align,
                lines[0].bounds.y,
                preview.report.issues,
            )
        };
        let (mode, top, warning) = sample("sideways", "center");
        assert_eq!(mode, VerticalAlign::Top);
        assert_eq!(warning.len(), 1);
        assert_eq!(warning[0].layer.as_deref(), Some("a"));
        assert!(warning[0].reason.contains("вертикальное выравнивание"));
        for (root, shape, expected, offset) in [
            ("center", "bottom", VerticalAlign::Center, 45.),
            ("", "bottom", VerticalAlign::Bottom, 90.),
        ] {
            let (mode, baseline, issues) = sample(root, shape);
            assert_eq!(mode, expected);
            assert!((baseline - top - offset).abs() < 0.001);
            assert_eq!(issues.len(), 0, "{issues:?}");
        }
    }

    #[test]
    fn matching_position_data_fills_in_missing_decorations_without_overwriting_editable_runs() {
        use etch_core::text::Decoration;

        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"text","content":{"type":"root","children":[
                {"type":"paragraph","children":[
                    {"text":"А👩‍💻Б","fontSize":"15"},
                    {"text":"В","fontSize":"15","textDecoration":"none","fontWeight":"bold"}
                ]}
            ]},"positionData":[
                {"text":"А","x":240,"y":102,"width":11,"height":18,"textDecoration":"underline"},
                {"text":"👩‍💻","x":251,"y":102,"width":20,"height":18,"textDecoration":"none"},
                {"text":"БВ","x":271,"y":102,"width":21,"height":18,"textDecoration":"line-through"}
            ]}),
        );
        let preview = read(input, None).expect("decorated text");
        let layer = preview.document.layer("a").expect("label");
        let Kind::Text {
            ranges, options, ..
        } = &layer.kind
        else {
            panic!("text")
        };
        assert_eq!(layer.positioned_lines().expect("positions").len(), 3);
        assert_eq!(options.decoration, Decoration::Underline);
        let [emoji, strike, strong] = ranges.as_slice() else {
            panic!("expected three fragments, got {ranges:?}")
        };
        assert_eq!((emoji.start, emoji.end), (1, 4));
        assert_eq!(emoji.style.decoration, Some(Decoration::None));
        assert_eq!((strike.start, strike.end), (4, 5));
        assert_eq!(strike.style.decoration, Some(Decoration::Strikethrough));
        assert_eq!(strong.style.decoration, Some(Decoration::None));
        assert_eq!(strong.style.weight, Some(700));
    }

    #[test]
    fn positioned_none_cancels_the_paragraph_default_only_for_the_matched_fragment() {
        use etch_core::text::Decoration;

        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"text","content":{"type":"root","children":[
                {"type":"paragraph","textDecoration":"underline","children":[{"text":"Раз Два"}]}
            ]},"positionData":[
                {"text":"Раз ","x":240,"y":102,"width":20,"height":18},
                {"text":"Два","x":260,"y":102,"width":20,"height":18,"textDecoration":"none"}
            ]}),
        );
        let preview = read(input, None).expect("decorated text");
        let layer = preview.document.layer("a").expect("label");
        let Kind::Text {
            ranges, options, ..
        } = &layer.kind
        else {
            panic!("text")
        };
        assert_eq!(options.decoration, Decoration::Underline);
        let [off] = ranges.as_slice() else {
            panic!("a single off override, got {ranges:?}")
        };
        assert_eq!((off.start, off.end), (4, 7));
        assert_eq!(off.style.decoration, Some(Decoration::None));
    }

    #[test]
    fn stale_position_data_cannot_leak_the_first_fragments_decoration_into_new_text() {
        use etch_core::text::Decoration;

        for (tail, width) in [("Я", 11), ("Б", 0)] {
            let input = archive(
                1,
                &["a", "b"],
                &json!({"type":"text","content":{"type":"root","children":[{"text":"АБ"}]},
                    "positionData":[
                        {"text":"А","x":240,"y":102,"width":11,"height":18,"textDecoration":"underline"},
                        {"text":tail,"x":251,"y":102,"width":width,"height":18,"textDecoration":"line-through"}
                    ]
                }),
            );
            let preview = read(input, None).expect("fallback");
            let layer = preview.document.layer("a").expect("label");
            let Kind::Text {
                ranges, options, ..
            } = &layer.kind
            else {
                panic!("text")
            };
            assert_eq!(options.decoration, Decoration::None);
            assert_eq!(ranges.as_slice(), &[]);
            assert_eq!(layer.positioned_lines().expect("reflow").len(), 1);
        }
    }

    #[test]
    fn separate_style_references_keep_position_data_until_their_real_metrics_change() {
        use etch_core::{edit::Operation, scene::Scene};
        use zip::{ZipWriter, write::SimpleFileOptions};
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"text","content":{"type":"root","children":[
                {"type":"paragraph","children":[
                    {"text":"А","fontWeight":"300","typographyRefId":"light","typographyRefFile":"design"},
                    {"text":"Б","fontWeight":700,"typographyRefId":"heavy","typographyRefFile":"design"},
                    {"text":"В","fontWeight":500,"typographyRefId":"heavy","typographyRefFile":"gone"}
                ]}
            ]},"positionData":[
                {"text":"А","x":241.5,"y":102,"width":11,"height":18},
                {"text":"Б","x":252.5,"y":102,"width":14,"height":18},
                {"text":"В","x":266.5,"y":102,"width":12,"height":18}
            ]}),
        );
        let mut zip = ZipWriter::new_append(input).expect("append");
        for (id, weight) in [("light", 300), ("heavy", 700)] {
            zip.start_file(
                format!("files/design/typographies/{id}.json"),
                SimpleFileOptions::default(),
            )
            .expect("zip");
            serde_json::to_writer(
                &mut zip,
                &json!({"id":id,"name":"Подпись","fontWeight":weight,"fontSize":14}),
            )
            .expect("style");
        }
        let preview = read(zip.finish().expect("archive"), None).expect("mixed links");
        assert_eq!(
            preview.report.issues.len(),
            1,
            "{:?}",
            preview.report.issues
        );
        assert!(preview.report.issues[0].reason.contains("gone"));
        let doc = preview.document;
        let scene = Scene::for_document(&doc, &doc.pages[0]).expect("scene");
        let layer = &scene.get("a").expect("label").layer;
        let Kind::Text {
            ranges, options, ..
        } = &layer.kind
        else {
            panic!("text")
        };
        assert_eq!(options.style, None);
        assert_eq!(ranges[0].style.typography.as_deref(), Some("light"));
        assert_eq!(ranges[1].style.typography.as_deref(), Some("heavy"));
        assert_eq!(ranges[2].style.typography, None);
        assert_eq!(ranges[2].style.weight, Some(500));
        assert_eq!(layer.positioned_lines().expect("positions").len(), 3);
        assert_eq!(
            layer.positioned_lines().expect("positions")[0]
                .bounds
                .x
                .to_bits(),
            1.5_f32.to_bits()
        );
        let update:Operation=serde_json::from_value(json!({"op":"set_typography","id":"heavy",
            "style":{"name":"Подпись","family":"","weight":800,"size":23,"line_height":1.25,"tracking":0}
        })).expect("new metrics");
        let next = doc.apply(&[update]).expect("edit").document;
        let scene = Scene::for_document(&next, &next.pages[0]).expect("scene");
        let layer = &scene.get("a").expect("label").layer;
        assert_eq!(layer.positioned_lines().expect("reflow").len(), 1);
    }

    #[test]
    fn split_graphemes_and_unsupported_inline_tokens_are_diagnosed_without_losing_letters() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"text","content":{"type":"root","children":[
                {"type":"paragraph","children":[
                    {"text":"А","fontWeight":"400"},
                    {"text":"👩","fontWeight":"bold","fills":[{"fillColor":"#ff0022"}]},
                    {"text":"‍💻","fontWeight":"400"},
                    {"text":"Б","fontWeight":"normal","appliedTokens":{"fill":{"name":"lost"}}}
                ]}
            ]},"positionData":[
                {"text":"А👩","x":240.5,"y":102,"width":19,"height":18},
                {"text":"‍💻Б","x":259.5,"y":102,"width":21,"height":18}
            ]}),
        );
        let preview = read(input, None).expect("import");
        let layer = preview.document.layer("a").expect("label");
        let Kind::Text { text, ranges, .. } = &layer.kind else {
            panic!("text layer")
        };
        assert_eq!(text, "А👩‍💻Б");
        let [emoji] = ranges.as_slice() else {
            panic!("one range")
        };
        assert_eq!((emoji.start, emoji.end), (1, 4));
        assert_eq!(emoji.style.weight, Some(700));
        assert_eq!(emoji.style.fill.as_deref(), Some("#ff0022"));
        assert_eq!(layer.positioned_lines().expect("positions").len(), 1);
        let issues = &preview.report.issues;
        assert!(
            issues.iter().any(|issue| issue.reason.contains("графем")),
            "{issues:?}"
        );
        assert!(
            issues.iter().any(|issue| issue.reason.contains("токен")),
            "{issues:?}"
        );
    }

    #[test]
    fn inline_styles_are_indexed_in_characters_and_keep_penpot_positions_and_font_diagnostics() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "type":"text","content":{"type":"root","children":[
                    {"type":"paragraph","fontSize":"15","children":[
                        {"text":"А ","fontWeight":"400","fills":[{"fillColor":"#223344"}]},
                        {"text":"👩‍💻","fontWeight":"700","fontStyle":"italic","fontFamily":"Etch No Such Face 7821",
                         "fills":[{"fillColor":"#f08","fillOpacity":0.5}]},
                        {"text":"!","fontWeight":400,"fills":[{"fillColor":"#223344"}]}
                    ]},
                    {"type":"paragraph","fontSize":15,"children":[
                        {"text":"Да","fontSize":"18","letterSpacing":"1","textDecoration":"underline",
                         "fills":[{"fillColor":"#223344"}]}
                    ]}
                ]},
                "positionData":[
                    {"text":"А ","x":240,"y":102,"width":11,"height":18},
                    {"text":"👩‍💻","x":251,"y":102,"width":22,"height":18},
                    {"text":"!","x":273,"y":102,"width":5,"height":18},
                    {"text":"Да","x":240,"y":124,"width":26,"height":22}
                ]
            }),
        );
        let preview = read(input, None).expect("mixed text");
        let layer = preview.document.layer("a").expect("text");
        let Kind::Text {
            text, ranges, size, ..
        } = &layer.kind
        else {
            panic!("text")
        };
        assert_eq!(text, "А 👩‍💻!\nДа");
        assert_eq!(size.to_bits(), 15_f32.to_bits());
        assert_eq!(layer.fill, "#223344");
        assert_eq!(ranges.len(), 2);
        let emoji = &ranges[0];
        assert_eq!((emoji.start, emoji.end), (2, 5));
        assert_eq!(emoji.style.weight, Some(700));
        assert_eq!(emoji.style.italic, Some(true));
        assert_eq!(
            emoji.style.family.as_deref(),
            Some("Etch No Such Face 7821")
        );
        assert_eq!(emoji.style.fill.as_deref(), Some("#ff0088"));
        assert_eq!(emoji.style.fill_opacity, Some(0.5));
        let word = &ranges[1];
        assert_eq!((word.start, word.end), (7, 9));
        assert_eq!(word.style.size, Some(18.));
        assert_eq!(word.style.tracking, Some(1.));
        assert_eq!(
            word.style.decoration,
            Some(etch_core::text::Decoration::Underline)
        );
        let positions = layer.positioned_lines().expect("positions");
        assert_eq!(positions[1].bounds.x.to_bits(), 11_f32.to_bits());
        assert_eq!(positions[3].text, "\nДа");
        let issues = &preview.report.issues;
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].layer.as_deref(), Some("a"));
        assert!(issues[0].reason.contains("Etch No Such Face 7821"));
    }
}
