use super::{
    Report, Tree,
    shape::{first_fill, hex_color, number},
};
use etch_core::{
    document::{Bounds, Document, Kind},
    text::{
        Align, Decoration, Direction, Growth, InlineStyle, LetterCase, Paragraph, PositionedLine,
        TextOptions, TextRange, Typography, VerticalAlign,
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
    pub mixed_colors: bool,
    pub lines: Option<Vec<PositionedLine>>,
}

struct Positions<'a> {
    lines: Vec<PositionedLine>,
    decorations: Vec<Option<&'a Value>>,
}

/// Penpot может сохранить отдельные слова с точными координатами, пропустив пробел между ними.
fn positions<'a>(entries: &'a [Value], text: &str, origin: Bounds) -> Option<Positions<'a>> {
    if entries.is_empty() || entries.len() > 65_536 {
        return None;
    }
    let mut boundaries = etch_core::text::grapheme_boundaries(text).peekable();
    let check = entries.len() > 1 && (!text.is_ascii() || text.contains("\r\n"));
    let mut consumed = 0;
    let mut remaining = text;
    let mut lines: Vec<PositionedLine> = Vec::with_capacity(entries.len());
    let mut decorations = Vec::with_capacity(entries.len());
    for entry in entries {
        let fragment = entry["text"].as_str()?;
        let bounds = Bounds::new(
            number(&entry["x"])? - origin.x,
            number(&entry["y"])? - origin.y,
            number(&entry["width"])?,
            number(&entry["height"])?,
        );
        let current = remaining.trim_start_matches('\n');
        let mut start = remaining;
        let tail = if let Some(tail) = current.strip_prefix(fragment) {
            tail
        } else {
            // Отдельный промежуток сохраняет и текст для редактирования, и ширину каждого слова.
            let word = remaining.trim_start_matches([' ', '\t', '\u{a0}']);
            let tail = word.strip_prefix(fragment)?;
            let previous = lines.last()?.bounds;
            let x = previous.x + previous.width;
            if (previous.y - bounds.y).abs() > 0.001 || bounds.x <= x {
                return None;
            }
            lines.push(PositionedLine {
                text: remaining.get(..remaining.len() - word.len())?.into(),
                bounds: Bounds::new(x, previous.y, bounds.x - x, previous.height),
            });
            decorations.push(None);
            start = word;
            tail
        };
        if check && !tail.is_empty() {
            consumed += remaining
                .get(..remaining.len() - tail.len())?
                .chars()
                .count();
            while boundaries.next_if(|&at| at < consumed).is_some() {}
            if boundaries.peek() != Some(&consumed) {
                return None;
            }
        }
        lines.push(PositionedLine {
            text: start.get(..start.len() - tail.len())?.into(),
            bounds,
        });
        decorations.push(entry.get("textDecoration").filter(|value| !value.is_null()));
        remaining = tail;
    }
    if !remaining.is_empty()
        || lines.len() > 65_536
        || lines.iter().any(|line| !line.bounds.valid())
    {
        return None;
    }
    Some(Positions { lines, decorations })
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

/// Встроенный шрифт Penpot записывается под именем семейства из CSS.
pub(super) fn family_name(family: &str) -> &str {
    match family {
        "sourcesanspro" => "Source Sans Pro",
        _ => family,
    }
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
        family: family_name(raw["fontFamily"].as_str().unwrap_or_default()).into(),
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
    index: usize,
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
    index: usize,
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
        let before = self.runs.len();
        if let Some(value) = node["text"].as_str() {
            if value.len() > 65_536 - self.text.len().min(65_536) {
                return Err("text exceeds 64 KiB or has too many fragments".into());
            }
            for (index, part) in value.split('\n').enumerate() {
                if index > 0 {
                    self.line_break();
                }
                self.append(node, paragraph, part);
            }
        } else if let Some(children) = node["children"].as_array() {
            for (index, child) in children.iter().enumerate() {
                if index > 0 && child["type"] == "paragraph" {
                    self.line_break();
                }
                self.collect(child, paragraph, depth + 1)?;
            }
        }
        if node["type"] == "paragraph" && before == self.runs.len() {
            self.append(node, paragraph, "");
        }
        if self.text.len() > 65_536 || self.runs.len() > 65_536 {
            return Err("text exceeds 64 KiB or has too many fragments".into());
        }
        Ok(())
    }

    /// Внутренний перевод строки сохраняет те же параметры, что и его исходный абзац.
    fn line_break(&mut self) {
        self.text.push('\n');
        self.count += 1;
        self.index += 1;
    }

    /// Пустой абзац может иметь собственное выравнивание и высоту даже без дочернего фрагмента.
    fn append(&mut self, node: &'a Value, paragraph: &'a Value, value: &str) {
        let start = self.count;
        self.count += value.chars().count();
        self.text.push_str(value);
        self.runs.push(Run {
            node,
            paragraph,
            index: self.index,
            decoration: node
                .get("textDecoration")
                .unwrap_or_else(|| &paragraph["textDecoration"]),
            start,
            end: self.count,
        });
    }

    /// Общая ссылка на стиль слоя возможна только при совпадении файла и стиля всех фрагментов.
    fn different_styles(&self, first: Run<'_>) -> bool {
        self.runs.iter().copied().any(|run| {
            run.start != run.end
                && (run.get("typographyRefId") != first.get("typographyRefId")
                    || run.get("typographyRefFile") != first.get("typographyRefFile"))
        })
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
                index: 0,
                decoration: &root["textDecoration"],
                start: 0,
                end: 0,
            })
    }

    // Measured spans can refine the paragraph default. An explicit value on
    // an editable text node (including "none") takes precedence over both.
    fn decorations(&mut self, positions: &Positions<'a>) {
        if self
            .runs
            .iter()
            .all(|run| !run.node["textDecoration"].is_null())
            || positions.decorations.iter().all(Option::is_none)
        {
            return;
        }
        let mut spans = positions
            .decorations
            .iter()
            .zip(&positions.lines)
            .scan(0, |end, (decoration, line)| {
                *end += line.text.chars().count();
                Some((*end, *decoration))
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
    gradient: etch_core::gradient::Gradient,
    opacity: f32,
}

impl Face<'_> {
    fn difference(&self, base: &Self, split_links: bool, leading: f32) -> InlineStyle {
        let options = &self.options;
        let other = &base.options;
        InlineStyle {
            family: (self.family != base.family).then(|| self.family.into()),
            weight: (self.weight != base.weight).then_some(self.weight),
            size: (self.size.to_bits() != base.size.to_bits()).then_some(self.size),
            line_height: (self.line_height.to_bits() != leading.to_bits())
                .then_some(self.line_height),
            tracking: (self.tracking.to_bits() != base.tracking.to_bits()).then_some(self.tracking),
            fill: self
                .fill
                .filter(|color| {
                    Some(*color) != base.fill
                        || (self.gradient.is_none() && !base.gradient.is_none())
                })
                .map(hex_color),
            gradient: if self.gradient == base.gradient && self.fill == base.fill {
                etch_core::gradient::Gradient::None
            } else {
                self.gradient.clone()
            },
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
        let direction = [
            &run.paragraph["textDirection"],
            &run.node["textDirection"],
            &source["content"]["textDirection"],
            &source["textDirection"],
        ]
        .into_iter()
        .find(|value| !value.is_null());
        let direction = match direction.map(Value::as_str) {
            Some(Some("rtl")) => Direction::Rtl,
            Some(Some("none" | "auto")) => Direction::Auto,
            Some(Some("ltr")) | None => Direction::Ltr,
            _ => {
                self.issue(
                    id,
                    "Неизвестное направление текста. Выбрано направление слева направо",
                );
                Direction::Ltr
            }
        };
        // После изменения выравнивания Penpot оставляет в дочерних фрагментах прежнее значение.
        let align = match run.paragraph["textAlign"]
            .as_str()
            .or_else(|| run.node["textAlign"].as_str())
        {
            Some("start") if direction == Direction::Rtl => Align::Right,
            Some("end") if direction == Direction::Rtl => Align::Left,
            Some("center") => Align::Center,
            Some("justify") => Align::Justify,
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
            direction,
            vertical_align: VerticalAlign::Top,
            decoration,
            growth,
            case: case(run.get("textTransform")),
            italic: matches!(run.get("fontStyle").as_str(), Some("italic" | "oblique")),
            style: reference,
            paragraphs: etch_core::text::Paragraphs::default(),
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
        let gradient = super::gradient::import(paint)
            .filter(etch_core::gradient::Gradient::valid)
            .unwrap_or_else(|| {
                self.issue(
                    id,
                    &format!(
                        "Градиент текста {}..{} не удалось перенести",
                        run.start, run.end
                    ),
                );
                etch_core::gradient::Gradient::None
            });
        let opacity = if fill.is_none() && gradient.is_none() {
            0.
        } else {
            number(&paint["fills"][0]["fillOpacity"]).unwrap_or(1.)
        };
        if !std::ptr::eq(paint, source) {
            let brush = &paint["fills"][0];
            if paint["fills"]
                .as_array()
                .is_some_and(|fills| fills.len() > 1)
                || !brush["fillImage"].is_null()
            {
                self.issue(
                    id,
                    &format!(
                        "Текст {}..{} поддерживает один цвет или градиент",
                        run.start, run.end
                    ),
                );
            }
        }
        Face {
            options: self.text_options(id, source, run),
            family: family_name(run.get("fontFamily").as_str().unwrap_or_default()),
            weight: weight(run.get("fontWeight")),
            size: number(run.get("fontSize")).unwrap_or(14.),
            line_height: number(run.get("lineHeight"))
                .unwrap_or(1.25)
                .max(number(&run.paragraph["lineHeight"]).unwrap_or(0.)),
            tracking: number(run.get("letterSpacing")).unwrap_or(0.),
            fill,
            gradient,
            opacity,
        }
    }

    fn mixed_colors<'a>(
        &mut self,
        id: &str,
        source: &'a Value,
        content: &Content<'a>,
        first: Run<'a>,
    ) -> bool {
        let reference = |run: Run<'a>| {
            let fill = &run.paint(source)["fills"][0];
            (&fill["fillColorRefId"], &fill["fillColorRefFile"])
        };
        let mixed_colors = content.runs.len() > 1
            && content
                .runs
                .iter()
                .any(|run| reference(*run) != reference(first));
        if mixed_colors {
            self.issue(
                id,
                "У фрагментов текста разные ссылки на образцы. Перенесены значения без связей",
            );
        }
        mixed_colors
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
            let measured = positions(entries, &content.text, origin)?;
            content.decorations(&measured);
            Some(measured.lines)
        });
        let first = content.first(root);
        let multiple = content.runs.len() > 1;
        let mixed_colors = self.mixed_colors(id, source, &content, first);
        let split_links = multiple && content.different_styles(first);
        let mut base = self.face(id, source, first);
        base.options.vertical_align = self.vertical_align(id, source, first);
        let mut faces = std::collections::HashSet::new();
        let mut ranges: Vec<TextRange> = Vec::new();
        let mut paragraphs = Vec::new();
        let base_leading = if multiple {
            number(&first.paragraph["lineHeight"]).unwrap_or(base.line_height)
        } else {
            base.line_height
        };
        for run in content.runs {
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
            let leading = number(&run.paragraph["lineHeight"]).unwrap_or(base_leading);
            if paragraphs
                .last()
                .is_none_or(|p: &Paragraph| p.index != run.index)
            {
                paragraphs.push(Paragraph {
                    index: run.index,
                    align: (face.options.align != base.options.align).then_some(face.options.align),
                    direction: (face.options.direction != base.options.direction)
                        .then_some(face.options.direction),
                    line_height: (leading.to_bits() != base_leading.to_bits()).then_some(leading),
                });
            }
            let style = face.difference(&base, split_links, leading);
            if style != InlineStyle::default() && run.start < run.end {
                if let Some(last) = ranges.last_mut()
                    && last.end == run.start
                    && last.style == style
                {
                    last.end = run.end;
                } else {
                    if !style.gradient.is_none() {
                        self.report.gradients += 1;
                    }
                    ranges.push(TextRange {
                        start: run.start,
                        end: run.end,
                        style,
                    });
                }
            }
        }
        base.options.paragraphs = paragraphs.into_iter().collect();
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
                line_height: base_leading,
                tracking: base.tracking,
                family: base.family.into(),
            },
            paint: first.paint(source),
            mixed_colors,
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
    fn the_builtin_family_uses_the_local_font_name_in_layers_and_ranges() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "type":"text","content":{"type":"root","children":[{"type":"paragraph","children":[
                    {"text":"A","fontId":"sourcesanspro","fontFamily":"sourcesanspro"},
                    {"text":"B","fontFamily":"Source Sans Pro"},
                    {"text":"C","fontFamily":"Custom Sans"}
                ]}]}
            }),
        );
        let label = read(input, None).expect("text");
        let Kind::Text { family, ranges, .. } = &label.document.layer("a").expect("label").kind
        else {
            panic!("expected text")
        };
        assert_eq!(family, "Source Sans Pro");
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0].start, 2);
        assert_eq!(ranges[0].style.family.as_deref(), Some("Custom Sans"));
    }

    #[test]
    fn the_first_text_gradient_and_inline_paints_survive_editing_and_render_as_glyphs() {
        let gradient = |from, to| {
            json!({"fillColorGradient":{"type":"linear","startX":0,"startY":0,"endX":1,"endY":0,
            "stops":[{"offset":0,"color":from},{"offset":1,"color":to}]}})
        };
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "type":"text","width":260,"height":60,"r1":0,"r2":0,"r3":0,"r4":0,
                "content":{"type":"root","children":[{"type":"paragraph","fontSize":36,"children":[
                    {"text":"АА","fills":[gradient("#f00","#800")]},
                    {"text":"ББ","fills":[gradient("#00f","#008")]},
                    {"text":"ВВ","fills":[{"fillColor":"#0f0"}]}
                ]}]}
            }),
        );
        let preview = read(input, None).expect("gradient text");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        let label = doc.layer("a").expect("label");
        assert!(label.gradient.ramp().is_some());
        assert_eq!(label.fill_opacity.to_bits(), 1_f32.to_bits());
        let serialized = serde_json::to_value(&label.kind).expect("ranges");
        let spans = &serialized["ranges"];
        assert_eq!(spans[0]["start"], 2);
        assert_eq!(
            spans[0]["style"]["gradient"]["stops"][0]["color"],
            "#0000ff"
        );
        assert_eq!(spans[1]["style"]["fill"], "#00ff00");
        let edited = doc
            .apply(&[serde_json::from_value(
                json!({"op":"set","id":"a","fields":{"text":"ААББВВ!"}}),
            )
            .expect("edit")])
            .expect("replace");
        let selection = crate::Export {
            page: "p",
            layers: &["a".into()],
            size: crate::Size::Scale(1.),
        };
        let svg = selection.svg(&edited.document).expect("svg");
        assert_eq!(svg.matches("<linearGradient ").count(), 2, "{svg}");
        let pixels = crate::effect_preview(
            &edited.document,
            edited.document.layer("a").expect("label"),
            260 * 60,
        )
        .expect("canvas");
        for channel in 0..3 {
            assert!(
                pixels.rgba.as_chunks::<4>().0.iter().any(|p| p[3] > 170
                    && p[channel] > 110
                    && p[(channel + 1) % 3] < 15
                    && p[(channel + 2) % 3] < 15),
                "missing {channel} in {svg}"
            );
        }
        assert_eq!(pixels.rgba[3], 0);
    }

    /// Самостоятельный SVG сохраняет исходные символы и направление, PNG рисует видимые буквы.
    fn check_rtl_export(changed: &etch_core::document::Document) {
        use etch_core::scene::Scene;
        use std::sync::Arc;
        let export = crate::Export {
            page: "p",
            layers: &["a".into()],
            size: crate::Size::Scale(1.),
        };
        let svg = export.svg(changed).expect("export");
        assert!(
            svg.contains(r#"text-anchor="start" direction="rtl""#),
            "{svg}"
        );
        assert!(
            svg.contains("SKU 12 — מחיר ") && svg.contains(">789</tspan>"),
            "{svg}"
        );
        assert!(!svg.contains("&#x2067;") && !svg.contains("&#x2069;"));
        let image = export
            .render_with_scene(changed, crate::Format::Png, |page| {
                Scene::for_document(changed, page).map(Arc::new)
            })
            .expect("PNG");
        let png = resvg::tiny_skia::Pixmap::decode_png(&image).expect("bitmap");
        assert!(png.pixels().iter().any(|pixel| pixel.alpha() > 0));
    }

    /// Направление участвует в ключе исходных метрик и переживает изменение длины числа.
    #[test]
    fn rtl_paragraph_preserves_logical_ranges_and_direction_across_reflow_and_export() {
        use etch_core::{
            document::Document,
            edit::Operation,
            text::{Align, Direction},
        };
        let text = "SKU 12 — מחיר 34!";
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "type":"text","width":260,"height":120,
                "content":{"type":"root","children":[{"type":"paragraph","textDirection":"rtl",
                    "textAlign":"start","fontSize":18,"children":[
                        {"text":"SKU 12 — מחיר "},{"text":"34","fontWeight":700},{"text":"!"}
                    ]}]},
                "positionData":[{"text":text,"x":242,"y":137,"width":165,"height":22,"rtl":true}]
            }),
        );
        let preview = read(input, None).expect("RTL caption");
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?}",
            preview.report.issues
        );
        let wire = serde_json::to_vec(&preview.document).expect("save");
        let doc: Document = serde_json::from_slice(&wire).expect("open");
        let layer = doc.layer("a").expect("label");
        let Kind::Text {
            options, ranges, ..
        } = &layer.kind
        else {
            panic!("text")
        };
        assert_eq!(options.direction, Direction::Rtl);
        assert_eq!(options.align, Align::Right);
        assert_eq!((ranges[0].start, ranges[0].end), (14, 16));
        let positions = layer.positioned_lines().expect("positions");
        assert_eq!(positions[0].text, text);
        let set = |fields: serde_json::Value| {
            serde_json::from_value::<Operation>(json!({"op":"set","id":"a","fields":fields}))
                .expect("set")
        };
        let flipped = doc
            .apply(&[set(
                json!({"text_options":{"direction":"ltr","align":"right"}}),
            )])
            .expect("flip");
        assert!(
            flipped
                .document
                .layer("a")
                .expect("layer")
                .positioned_lines()
                .is_none()
        );
        let reverted = flipped.document.revert(&flipped.inverse).expect("undo");
        assert_eq!(
            reverted
                .document
                .layer("a")
                .expect("layer")
                .positioned_lines(),
            Some(positions)
        );
        let change = doc
            .apply(&[set(json!({"text":"SKU 12 — מחיר 789!"}))])
            .expect("edit number");
        let changed = &change.document;
        let Kind::Text {
            options, ranges, ..
        } = &changed.layer("a").expect("label").kind
        else {
            panic!("text")
        };
        assert_eq!(options.direction, Direction::Rtl);
        assert_eq!(
            (ranges[0].start, ranges[0].end, ranges[0].style.weight),
            (14, 17, Some(700))
        );
        check_rtl_export(changed);
        let restored = changed.revert(&change.inverse).expect("undo");
        assert_eq!(restored.document, doc);
    }

    /// Реальный редактор сохраняет прежний textAlign на дочернем узле и измеряет слова отдельно.
    #[test]
    fn paragraph_alignment_beats_stale_span_values_after_edit_reopen_and_svg_export() {
        use etch_core::{document::Document, scene::Scene};
        for stale in [1.2, 1.5] {
            let input = archive(
                1,
                &["a", "b"],
                &json!({
                    "type":"text","width":240,"height":110,
                    "content":{"type":"root","children":[{"type":"paragraph-set","children":[
                        {"type":"paragraph","textAlign":"left","fontSize":16,"lineHeight":1.2,
                            "children":[{"text":"Доставка"}]},
                        {"type":"paragraph","textAlign":"center","fontSize":16,"lineHeight":1.5,
                            "children":[{"text":"Срок оплаты","textAlign":"left","lineHeight":stale}]},
                        {"type":"paragraph","textAlign":"left","fontSize":16,"lineHeight":1.2,
                            "children":[{"text":"Итого"}]}
                    ]}]},
                    "positionData":[
                        {"text":"Доставка","x":242,"y":137,"width":72,"height":22},
                        {"text":"Срок","x":313,"y":158,"width":38,"height":22},
                        {"text":" ","x":351,"y":159,"width":3,"height":21},
                        {"text":"оплаты","x":354,"y":158,"width":57,"height":22},
                        {"text":"Итого","x":242,"y":181,"width":45,"height":22}
                    ]
                }),
            );
            let preview = read(input, None).expect("multi");
            assert!(
                preview
                    .report
                    .issues
                    .iter()
                    .all(|i| !i.reason.contains("выравнивани"))
            );
            let doc = &preview.document;
            let stored = doc
                .layer("a")
                .expect("label")
                .positioned_lines()
                .expect("positions");
            assert_eq!(stored.len(), 5);
            let change = serde_json::from_value(
                json!({"op":"set","id":"a","fields":{"text":"Доставка\nСрок заказа\nИтого"}}),
            )
            .expect("set");
            let edited = doc.apply(&[change]).expect("edit");
            let reopened: Document =
                serde_json::from_slice(&serde_json::to_vec(&edited.document).expect("save"))
                    .expect("reopen");
            let scene = Scene::for_document(&reopened, &reopened.pages[0]).expect("layout");
            let lines = scene
                .get("a")
                .expect("label")
                .layer
                .positioned_lines()
                .expect("lines");
            assert_eq!(lines.len(), 3);
            for (index, line) in lines.iter().enumerate() {
                let bounds = line.bounds;
                if index == 1 {
                    assert!((bounds.x + bounds.width / 2. - 120.).abs() < 0.01);
                    assert!((bounds.height - 24.).abs() < 0.01);
                } else {
                    assert!(bounds.x.abs() < 0.01);
                    assert!((bounds.height - 19.2).abs() < 0.01);
                }
            }
            let svg = crate::Export {
                page: "p",
                layers: &["a".into()],
                size: crate::Size::Scale(1.),
            }
            .svg(&reopened)
            .expect("export");
            assert_eq!(svg.matches(r#"text-anchor="middle""#).count(), 1);
            assert_eq!(svg.matches(r#"text-anchor="start""#).count(), 2);
            assert_eq!(
                reopened.revert(&edited.inverse).expect("undo").document,
                *doc
            );
        }
    }

    /// Повторяет выравнивание Penpot, при котором последний пробел переносимой строки выходит за рамку.
    #[test]
    fn justified_paragraphs_keep_natural_letters_and_expand_only_spaces_before_the_last_row() {
        let text =
            "Три заказа прибудут сегодня после семнадцати часов. Срок оплаты заказа изменён.";
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "type":"text","width":240,"height":120,
                "content":{"type":"root","children":[
                    {"type":"paragraph","textAlign":"justify","fontSize":16,"lineHeight":1.2,
                      "children":[{"text":text,"textAlign":"left"}]}
                ]}
            }),
        );
        let original = read(input, None).expect("justified").document;
        let layer = original.layer("a").expect("caption");
        let value = serde_json::to_value(&layer.kind).expect("attributes");
        assert_eq!(value["options"]["align"], "justify");
        let resize = serde_json::from_value(json!({"op":"set","id":"a","fields":{"width":201}}))
            .expect("resize");
        let edit = original.apply(&[resize]).expect("reflow");
        let renewed = edit.document.layer("a").expect("caption");
        let fragments = renewed.layout_lines().expect("positions");
        assert_eq!(
            fragments
                .iter()
                .map(|f| f.text.as_str())
                .collect::<String>(),
            text
        );
        let mut rows = fragments
            .chunk_by(|a, b| (a.bounds.y - b.bounds.y).abs() < 0.01)
            .peekable();
        let mut justified = 0;
        while let Some(row) = rows.next() {
            let first = row.first().expect("line");
            assert!(first.bounds.x.abs() < 0.01);
            let last = row
                .iter()
                .rfind(|f| !f.text.trim().is_empty())
                .expect("word");
            if rows.peek().is_some() {
                if row.len() > 1 {
                    assert!((last.bounds.x + last.bounds.width - 201.).abs() < 0.01);
                    assert!(row.iter().any(|fragment| fragment.text == " "));
                    justified += 1;
                }
            } else {
                assert!(last.bounds.width < 201.);
            }
        }
        assert!(justified >= 2);
        let undo = edit.document.revert(&edit.inverse).expect("undo");
        assert_eq!(undo.document, original);
    }

    /// Изменение ширины разбивает правую подпись на строки, сохраняя слева первую строку заголовка.
    #[test]
    fn resizing_an_imported_caption_preserves_left_and_right_paragraphs_across_soft_wraps() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"text","width":320,"height":120,
                "content":{"type":"root","children":[
                    {"type":"paragraph","textAlign":"left","fontSize":14,"children":[{"text":"Заказ"}]},
                    {"type":"paragraph","textAlign":"right","fontSize":14,
                     "children":[{"text":"Оплатить до конца недели","textAlign":"left"}]}
                ]}
            }),
        );
        let doc = read(input, None).expect("two paragraphs").document;
        let resize = serde_json::from_value(json!({"op":"set","id":"a","fields":{"width":96}}))
            .expect("resize");
        let applied = doc.apply(&[resize]).expect("edit");
        let rows = applied
            .document
            .layer("a")
            .expect("label")
            .layout_lines()
            .expect("layout");
        assert!(rows.len() > 2);
        let (heading, caption) = rows.split_first().expect("header");
        assert_eq!(heading.text, "Заказ");
        assert!(heading.bounds.x.abs() < 0.01);
        for row in caption {
            assert!((row.bounds.x + row.bounds.width - 96.).abs() < 0.01);
        }
        let restored = applied.document.revert(&applied.inverse).expect("undo");
        assert_eq!(restored.document, doc);
    }

    /// Абзац без потомков получает собственный стиль до первого ввода.
    #[test]
    fn empty_paragraph_keeps_alignment_direction_and_height_when_text_is_inserted() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"text","width":240,"height":110,
                "content":{"type":"root","children":[
                    {"type":"paragraph","fontSize":16,"lineHeight":1.2,"children":[{"text":"А"}]},
                    {"type":"paragraph","textDirection":"rtl","textAlign":"start","lineHeight":1.75,"children":[]},
                    {"type":"paragraph","fontSize":16,"lineHeight":1.2,"children":[{"text":"Б"}]}
                ]}
            }),
        );
        let doc = read(input, None).expect("empty paragraph").document;
        let change =
            serde_json::from_value(json!({"op":"set","id":"a","fields":{"text":"А\nמה 12!\nБ"}}))
                .expect("insert");
        let applied = doc.apply(&[change]).expect("edit");
        let rows = applied
            .document
            .layer("a")
            .expect("label")
            .layout_lines()
            .expect("layout");
        assert_eq!(rows.len(), 3);
        assert!((rows[1].bounds.x + rows[1].bounds.width - 240.).abs() < 0.01);
        assert!((rows[1].bounds.height - 28.).abs() < 0.01);
        let svg = crate::Export {
            page: "p",
            layers: &["a".into()],
            size: crate::Size::Scale(1.),
        }
        .svg(&applied.document)
        .expect("export");
        assert_eq!(
            svg.matches(r#"text-anchor="start" direction="rtl""#)
                .count(),
            1
        );
    }

    /// Разные направления переносятся отдельно, предупреждение нужно только для неизвестного значения.
    #[test]
    fn paragraph_directions_preserve_mixed_values_and_accept_the_penpot_reset_state() {
        use etch_core::text::{Align, Direction};
        for (base, next, expected, warning) in [
            ("rtl", "ltr", Direction::Rtl, false),
            ("none", "auto", Direction::Auto, false),
            ("ltr", "ltr", Direction::Ltr, false),
            ("unknown", "ltr", Direction::Ltr, true),
        ] {
            let input = archive(
                1,
                &["a", "b"],
                &json!({
                    "type":"text","width":240,"height":120,
                    "content":{"type":"root","children":[
                        {"type":"paragraph","textDirection":base,"textAlign":"left","children":[{"text":"123"}]},
                        {"type":"paragraph","textDirection":next,"textAlign":"left","children":[{"text":"מ"},{"text":"ה"}]}
                    ]}
                }),
            );
            let preview = read(input, None).expect("directions");
            let Kind::Text { options, text, .. } =
                &preview.document.layer("a").expect("label").kind
            else {
                panic!("text")
            };
            assert_eq!(options.direction, expected);
            assert_eq!(
                options.paragraphs.at(1).direction,
                (base == "rtl").then_some(Direction::Ltr)
            );
            assert_eq!(options.align, Align::Left);
            assert_eq!(text, "123\nמה");
            let issues = preview
                .report
                .issues
                .iter()
                .filter(|issue| issue.reason.contains("направление"))
                .count();
            assert_eq!(issues, usize::from(warning));
        }
    }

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
    fn per_word_positions_preserve_spaces_widths_and_the_following_decoration() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "type":"text","width":264,"height":67,
                "content":{"type":"root","children":[{"type":"paragraph","children":[{"text":"Два  слова","fontSize":24}]}]},
                "positionData":[
                    {"text":"Два","x":240,"y":137,"width":50,"height":31},
                    {"text":"слова","x":305,"y":137,"width":80,"height":31,"textDecoration":"underline"}
                ]
            }),
        );
        let preview = read(input, None).expect("words");
        let layer = preview.document.layer("a").expect("label");
        let lines = layer.positioned_lines().expect("positions");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].bounds.width.to_bits(), 50_f32.to_bits());
        assert_eq!(lines[1].text, "  ");
        assert_eq!(lines[1].bounds.width.to_bits(), 15_f32.to_bits());
        assert_eq!(lines[2].bounds.x.to_bits(), 65_f32.to_bits());
        let Kind::Text { text, ranges, .. } = &layer.kind else {
            panic!("text")
        };
        assert_eq!(text, "Два  слова");
        assert_eq!(ranges.len(), 1);
        assert_eq!((ranges[0].start, ranges[0].end), (5, 10));
        assert_eq!(
            ranges[0].style.decoration,
            Some(etch_core::text::Decoration::Underline)
        );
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
