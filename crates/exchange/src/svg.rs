//! Import an SVG as an editable transparent board, preserving the original viewport.
mod clip;
mod filter;
mod geometry;
mod gradient;
mod images;
mod insert;
mod paint;
mod strokes;
mod style;
mod text;
pub(crate) use paint::{opacity, rgb};
use style::{Cascade, Style};

use etch_core::document::{Bounds, Document, Kind, Layer, Page, new_id};
use geometry::Space;
use resvg::usvg::roxmltree::{self, ParsingOptions};
use serde::Serialize;
use std::{collections::HashMap, io::Read, sync::Arc};

const MAX_BYTES: u64 = 18 * 1024 * 1024;
const MAX_LAYERS: usize = 20_000;
const MAX_ISSUES: usize = 100;
const SVG_NS: &str = "http://www.w3.org/2000/svg";
type Element<'a> = roxmltree::Node<'a, 'a>;

#[derive(Debug, Serialize)]
pub struct Issue {
    pub element: String,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub name: String,
    pub page: String,
    pub root: String,
    pub width: f32,
    pub height: f32,
    pub layers: usize,
    pub images: usize,
    pub issues: Vec<Issue>,
}

pub struct Preview {
    pub document: Document,
    pub report: Report,
}

/// Read only the provided byte stream. No image, font or stylesheet resolver is installed.
///
/// # Errors
/// Invalid input, unsafe expansion and unsupported document dimensions reject the whole import.
pub fn read(reader: impl Read, name: &str) -> Result<Preview, String> {
    let mut input = String::new();
    reader
        .take(MAX_BYTES + 1)
        .read_to_string(&mut input)
        .map_err(|why| format!("Не удалось прочитать SVG в UTF-8. {why}"))?;
    if input.len() as u64 > MAX_BYTES {
        return Err("Исходный SVG превышает 18 МиБ".into());
    }
    let xml = roxmltree::Document::parse_with_options(
        &input,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 100_000,
            ..ParsingOptions::default()
        },
    )
    .map_err(|why| format!("Ошибка XML в SVG. {why}"))?;
    let root = xml.root_element();
    if root.tag_name().name() != "svg" || root.tag_name().namespace().is_some_and(|ns| ns != SVG_NS)
    {
        return Err("Ожидался файл SVG".into());
    }
    let (space, bounds) = Space::viewport(root)?;
    let name = label(name, "SVG");
    let mut page = Page::new("svg", &name);
    let id = new_id();
    let report = Report {
        name: name.clone(),
        page: page.id.clone(),
        root: id.clone(),
        width: bounds.width,
        height: bounds.height,
        layers: 1,
        images: 0,
        issues: Vec::new(),
    };
    let mut import = Import::new(root, report)?;
    let style = import.css.resolve(root, &Style::default())?;
    let space = space.typography(&style)?;
    import.report.inspect(root, &style);
    if style.get("clip-path").is_some_and(|s| s != "none") {
        import
            .report
            .warn(root, "Свойство clip-path корневой доски пропущено");
    }
    let children = import.children(painted_children(root), space, &style, 2)?;
    if children.is_empty() {
        import
            .report
            .warn(root, "В SVG нет поддерживаемых видимых элементов");
    }
    let mut board = Layer::new(&id, &name, Kind::Board { children }, bounds, "#FFFFFF");
    board.fill_opacity = 0.;
    import.paint(root, &style, space, &mut board)?;
    // Effects and paint may fall back on unsupported input. Resource limits remain fatal.
    import.check_limits()?;
    let mut report = import.report;
    page.layers.push(Arc::new(board));
    let mut document = Document::new(&new_id(), &name, vec![page]);
    document.images = import.images.assets;
    report.images = document.images.len();
    document.validate()?;
    Ok(Preview { document, report })
}

fn painted_children(node: Element<'_>) -> impl Iterator<Item = Element<'_>> {
    node.children().filter(|child| {
        child.is_element()
            && !matches!(
                child.tag_name().name(),
                "title"
                    | "desc"
                    | "metadata"
                    | "defs"
                    | "style"
                    | "symbol"
                    | "linearGradient"
                    | "radialGradient"
                    | "filter"
                    | "clipPath"
                    | "mask"
            )
    })
}

fn href(node: Element<'_>) -> Option<&str> {
    node.attribute("href")
        .or_else(|| node.attribute(("http://www.w3.org/1999/xlink", "href")))
}

fn label(value: &str, fallback: &str) -> String {
    let text = value.trim();
    if text.is_empty() {
        fallback.to_owned()
    } else {
        text.chars().take(128).collect()
    }
}

fn name(node: Element<'_>) -> String {
    let raw = node
        .children()
        .find(|child| child.has_tag_name("title"))
        .and_then(|child| child.text())
        .or_else(|| node.attribute("aria-label"))
        .or_else(|| node.attribute("id"))
        .unwrap_or_default();
    label(raw, node.tag_name().name())
}

impl Report {
    fn inspect(&mut self, node: Element<'_>, style: &Style<'_>) {
        for attr in node.attributes() {
            if attr
                .name()
                .get(..2)
                .is_some_and(|p| p.eq_ignore_ascii_case("on"))
            {
                self.warn(
                    node,
                    &format!("Обработчик {} пропущен", label(attr.name(), "события")),
                );
            }
        }
        for property in [
            "mask",
            "marker-start",
            "marker-mid",
            "marker-end",
            "mix-blend-mode",
            "paint-order",
            "stroke-dashoffset",
            "transform-origin",
        ] {
            if style
                .get(property)
                .is_some_and(|s| !matches!(s, "none" | "normal" | "0"))
            {
                self.warn(node, &format!("Свойство {property} не поддерживается"));
            }
        }
        let applied = node.attribute("transform").unwrap_or("none").trim();
        if style.get("transform").is_some_and(|css| css != applied) {
            self.warn(node, "Свойство transform из CSS пропущено");
        }
        if node.tag_name().name() == "a" && href(node).is_some() {
            self.warn(node, "Ссылка href пропущена");
        }
    }

    fn warn(&mut self, node: Element<'_>, reason: &str) {
        if self.issues.len() < MAX_ISSUES {
            self.issues.push(Issue {
                element: name(node),
                reason: reason.into(),
            });
        }
    }
}

struct Import<'a> {
    report: Report,
    css: Cascade<'a>,
    families: std::collections::HashSet<&'a str>,
    typesetter: etch_core::text::Typesetter,
    by_id: HashMap<&'a str, Element<'a>>,
    images: images::Images<'a>,
    remaining: usize,
    expanded: usize,
}

impl<'a> Import<'a> {
    fn new(root: Element<'a>, mut report: Report) -> Result<Self, String> {
        let mut by_id = HashMap::new();
        for node in root.descendants().filter(roxmltree::Node::is_element) {
            if node.ancestors().nth(32).is_some() {
                return Err("Слишком глубокое дерево SVG".into());
            }
            if let Some(id) = node.attribute("id")
                && by_id.insert(id, node).is_some()
            {
                return Err("Повторяющийся id в SVG".into());
            }
        }
        let css = Cascade::new(root, &mut report)?;
        Ok(Self {
            report,
            css,
            families: std::collections::HashSet::new(),
            typesetter: etch_core::text::Typesetter::default(),
            by_id,
            images: images::Images::default(),
            remaining: MAX_LAYERS - 1,
            expanded: 0,
        })
    }

    fn children(
        &mut self,
        nodes: impl Iterator<Item = Element<'a>>,
        space: Space,
        inherited: &Style<'a>,
        depth: u8,
    ) -> Result<Vec<Arc<Layer>>, String> {
        let mut children = Vec::new();
        for node in nodes {
            if let Some(child) = self.object(node, space, inherited, depth)? {
                children.push(child);
            }
        }
        Ok(children)
    }

    fn reserve(&mut self, node: Element<'_>, depth: u8) -> Result<(), String> {
        if depth > 24 || self.remaining == 0 {
            return Err("Превышено число или глубина слоёв SVG".into());
        }
        self.remaining -= 1;
        if node.tag_name().name() == "text" {
            self.expanded += node.range().len();
        }
        self.charge(
            node.attributes()
                .map(|attribute| attribute.value().len())
                .sum::<usize>(),
        )
    }

    fn charge(&mut self, bytes: usize) -> Result<(), String> {
        self.expanded = self.expanded.saturating_add(bytes);
        self.check_limits()
    }

    fn check_limits(&self) -> Result<(), String> {
        self.css.check_limit()?;
        if self.expanded > 32 * 1024 * 1024 {
            return Err("Слишком большой объём раскрытых ссылок SVG".into());
        }
        Ok(())
    }

    fn object(
        &mut self,
        node: Element<'a>,
        space: Space,
        parent: &Style<'a>,
        depth: u8,
    ) -> Result<Option<Arc<Layer>>, String> {
        self.reserve(node, depth)?;
        let tag = node.tag_name().name();
        if node.tag_name().namespace().is_some_and(|ns| ns != SVG_NS) {
            self.report
                .warn(node, "Элемент другого пространства имён пропущен");
            return Ok(None);
        }
        let style = self.css.resolve(node, parent)?;
        let child = space.child(node)?.typography(&style)?;
        self.report.inspect(node, &style);
        let name = name(node);
        let layer = match tag {
            "g" if node.attribute("data-etch-strokes") == Some("1") => {
                self.stroke_stack(node, child, &style, depth + 1)?
            }
            "g" | "a" | "symbol" => group(
                &name,
                self.children(painted_children(node), child, &style, depth + 1)?,
            ),
            "text" => self.text(node, child, &style, &name)?,
            "rect" | "circle" | "ellipse" => child.primitive(node, &name)?,
            "path"
                if node
                    .attribute("d")
                    .is_none_or(|s| matches!(s.trim(), "" | "none")) =>
            {
                None
            }
            "polygon" | "polyline"
                if node.attribute("points").is_none_or(|s| s.trim().is_empty()) =>
            {
                None
            }
            "path" | "line" | "polygon" | "polyline" => {
                Some(child.path(node, &name, style.get("fill-rule") == Some("evenodd"))?)
            }
            "use" => {
                let Some(&source) = href(node)
                    .and_then(|v| v.strip_prefix('#'))
                    .and_then(|id| self.by_id.get(id))
                else {
                    self.report
                        .warn(node, "Внешняя или неизвестная ссылка href пропущена");
                    return Ok(None);
                };
                let translated = child.reference(node, source)?;
                let item = self.object(source, translated, &style, depth + 1)?;
                group(&name, item.into_iter().collect())
            }
            "image" => self.image(node, child, &name)?,
            _ => {
                self.report
                    .warn(node, &format!("Элемент <{}> пропущен", label(tag, "?")));
                None
            }
        };
        let Some(mut layer) = layer else {
            return Ok(None);
        };
        self.paint(node, &style, child, &mut layer)?;
        if let Some(value) = style.get("clip-path").filter(|s| *s != "none") {
            layer = self.clip(node, value, child, layer)?;
        }
        self.report.layers += 1;
        Ok(Some(Arc::new(layer)))
    }
}

fn group(name: &str, mut children: Vec<Arc<Layer>>) -> Option<Layer> {
    let bounds = children
        .iter()
        .map(|layer| layer.transform.extent(layer.bounds))
        .reduce(Bounds::union)?;
    for item in &mut children {
        let child = Arc::make_mut(item);
        child.bounds.x -= bounds.x;
        child.bounds.y -= bounds.y;
    }
    let mut result = Layer::new(&new_id(), name, Kind::Group { children }, bounds, "#FFFFFF");
    result.fill_opacity = 0.;
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use etch_core::document::Pattern;
    use etch_core::scene::Scene;

    fn parse(source: &str) -> Preview {
        read(source.as_bytes(), "Логотип").expect("SVG")
    }

    #[test]
    fn unsafe_links_unknown_filters_and_scripts_are_not_executed_or_lost_silently() {
        use etch_core::media::Raster;
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("local.png");
        let image = Raster::from_rgba([1, 1], [[1, 2, 3, 255]].into_iter()).expect("fixture");
        let bytes = resvg::tiny_skia::Pixmap::new(1, 1)
            .expect("pixel")
            .encode_png()
            .expect("png");
        std::fs::write(&path, bytes).expect("local resource");
        let source = format!(
            r#"<svg viewBox="0 0 32 32" onload="handler()">
          <style>@import 'external.css';</style>
          <rect width="8" height="8" filter="url(#unsupported)"/>
          <image href="{}" width="4" height="4"/>
          <image href="https://invalid.invalid/not-loaded.png" width="4" height="4"/>
          <script>handler()</script>
          <foreignObject><p>ignored</p></foreignObject>
          <use href="external.svg#target"/>
          <image href="data:image/svg+xml;base64,{}" width="4" height="4"/>
        </svg>"#,
            path.display(),
            image.encoded()
        );
        let preview = parse(&source);
        assert_eq!(preview.document.images.len(), 0);
        assert_eq!(preview.document.pages[0].layers[0].children().len(), 1);
        let warnings = preview
            .report
            .issues
            .iter()
            .map(|issue| issue.reason.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for feature in ["CSS", "filter", "script", "foreignObject", "onload", "href"] {
            assert!(
                warnings.contains(feature),
                "{feature} missing from {warnings}"
            );
        }
        for bad in [
            r#"<!DOCTYPE svg [<!ENTITY ext SYSTEM "file:///ignored">]><svg><text>&ext;</text></svg>"#,
            r#"<svg width="2.5vw" height="16"/>"#,
            r#"<svg viewBox="0 0 -10 3"/>"#,
            r"<html><svg/></html>",
            r"<svg><rect></svg>",
        ] {
            assert!(
                read(bad.as_bytes(), "bad").is_err(),
                "unexpectedly accepted {bad}"
            );
        }
    }

    #[test]
    fn editable_paths_keep_curves_holes_polygons_and_zero_height_lines() {
        use kurbo::PathEl;
        let preview = parse(
            r#"<svg viewBox="0 0 160 80">
            <path id="ring" d="M5 10C10 0 20 0 25 10L25 20H5ZM10 12H20V17H10Z" fill-rule="evenodd"/>
            <line x1="30" x2="80" y1="40" y2="40" stroke="red" stroke-width="2"/>
            <polygon points="5,60 10,55 15,60"/>
            <polyline points="20,60 25,55 30,60" stroke="blue" fill="none"/>
            <rect x="2" y="2" width="12" height="14" transform="translate(80 10) skewX(30)"/>
            <ellipse rx="12" ry="3" cx="30" cy="10" transform="rotate(90 30 10)"/>
        </svg>"#,
        );
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let [ring, line, polygon, polyline, skew, ellipse] =
            preview.document.pages[0].layers[0].children()
        else {
            panic!("six objects")
        };
        let Kind::Path { path } = &ring.kind else {
            panic!("curve")
        };
        assert!(path.even_odd());
        assert!(
            path.outline()
                .elements()
                .iter()
                .any(|el| matches!(el, PathEl::CurveTo(..)))
        );
        assert_eq!(
            path.outline()
                .elements()
                .iter()
                .filter(|el| matches!(el, PathEl::ClosePath))
                .count(),
            2
        );
        assert!(matches!(line.kind, Kind::Path { .. }));
        assert_eq!(line.bounds.center(), (55., 40.));
        assert_eq!(line.stroke.color, "#FF0000");
        assert_eq!(line.stroke.width.to_bits(), 2_f32.to_bits());
        for (layer, closed) in [(polygon, true), (polyline, false)] {
            let Kind::Path { path } = &layer.kind else {
                panic!("line path")
            };
            assert_eq!(
                matches!(path.outline().elements().last(), Some(PathEl::ClosePath)),
                closed
            );
        }
        assert!(matches!(skew.kind, Kind::Path { .. }));
        assert!(skew.bounds.width > 20.);
        assert_eq!(ellipse.transform.rotation.to_bits(), 90_f32.to_bits());
        assert_eq!(ellipse.bounds.center(), (30., 10.));
    }

    #[test]
    fn local_use_creates_independent_objects_with_scoped_style_and_transform() {
        let source = r##"<svg viewBox="0 0 160 60" xmlns:xlink="http://www.w3.org/1999/xlink">
            <defs>
                <g id="mark"><rect x="2" y="3" width="12" height="10"/></g>
                <symbol id="icon" viewBox="0 0 10 10"><circle r="4" cx="5" cy="5"/></symbol>
            </defs>
            <use href="#mark" fill="#115533" x="5" y="10"/>
            <use xlink:href="#mark" fill="red" x="60" y="20"/>
            <use href="#icon" width="30" height="30" x="110" y="15"/>
        </svg>"##;
        let preview = parse(source);
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let scene = Scene::new(&preview.document.pages[0]);
        let rects: Vec<_> = scene
            .items
            .iter()
            .filter(|i| matches!(i.layer.kind, Kind::Rectangle))
            .collect();
        let [a, b] = rects.as_slice() else {
            panic!("two refs")
        };
        assert_ne!(a.layer.id, b.layer.id);
        assert_eq!(a.layer.fill, "#115533");
        assert_eq!(b.layer.fill, "#FF0000");
        assert_eq!(a.bounds, Bounds::new(7., 13., 12., 10.));
        assert_eq!(b.bounds, Bounds::new(62., 23., 12., 10.));
        let circle = scene
            .items
            .iter()
            .find(|i| matches!(i.layer.kind, Kind::Ellipse))
            .expect("symbol");
        assert_eq!(circle.bounds, Bounds::new(113., 18., 24., 24.));
    }

    #[test]
    fn recursive_use_and_excessive_depth_or_size_fail_before_insertion() {
        let recursive =
            r##"<svg><defs><g id="x"><use href="#x"/></g></defs><use href="#x"/></svg>"##;
        let deep = format!(
            "<svg>{}<rect width='2' height='2'/>{}</svg>",
            "<g>".repeat(24),
            "</g>".repeat(24)
        );
        let expanded = format!(
            r#"<svg><defs><path id="p" d="M0 0L1 1"/></defs>{}</svg>"#,
            r##"<use href="#p"/>"##.repeat(MAX_LAYERS)
        );
        for raw in [recursive, &deep, &expanded] {
            assert!(
                read(raw.as_bytes(), "bad").is_err(),
                "unexpectedly imported {} bytes",
                raw.len()
            );
        }
        let huge = std::io::repeat(b' ').take(MAX_BYTES + 1);
        let error = read(huge, "huge").err().expect("size error");
        assert!(error.contains("18 МиБ"));
    }

    #[test]
    fn shared_inline_images_remain_editable_and_only_their_bytes_are_loaded() {
        use etch_core::media::{Fit, Raster};
        let raster =
            Raster::from_rgba([2, 1], [[1, 2, 3, 255], [0, 0, 0, 0]].into_iter()).expect("fixture");
        let source = format!(
            r#"<svg width="100" height="100">
            <image x="2" y="5" width="60" height="20" href="data:image/png;base64,{}"/>
            <image href="data:image/png;base64,{}" preserveAspectRatio="none" width="22" height="44"/>
            <image href="data:image/png;base64,invalid"/>
        </svg>"#,
            raster.encoded(),
            raster.encoded()
        );
        let preview = parse(&source);
        assert_eq!(preview.report.images, 1);
        assert_eq!(preview.report.issues.len(), 1);
        let [a, b] = preview.document.pages[0].layers[0].children() else {
            panic!("two embedded images")
        };
        let Kind::Image {
            asset,
            fit: Fit::Contain,
        } = &a.kind
        else {
            panic!("aspect fit")
        };
        assert!(matches!(&b.kind,Kind::Image{asset:id,fit:Fit::Stretch} if id==asset));
        assert_eq!(a.bounds, Bounds::new(2., 5., 60., 20.));
        assert_eq!(preview.document.images[asset].encoded(), raster.encoded());
    }

    #[test]
    fn inline_svg_style_stays_editable_for_coloured_and_decorated_words() {
        use etch_core::text::Decoration;

        let preview = parse(
            r#"<svg width="320" height="80">
              <style>.price { fill:#ff3077; font-weight:700; font-size:150%; text-decoration:line-through }</style>
              <text x="10" y="46" font-size="20" textLength="250" text-decoration="underline">
                Цена <tspan class="price">1<tspan style="font-style:italic;fill-opacity:.5">99</tspan></tspan>
                <tspan text-decoration="none">RUB</tspan>
              </text>
            </svg>"#,
        );
        let label = &preview.document.pages[0].layers[0].children()[0];
        let Kind::Text {
            text,
            ranges,
            options,
            ..
        } = &label.kind
        else {
            panic!("editable label")
        };
        assert_eq!(text, "Цена 199 RUB");
        assert_eq!(options.decoration, Decoration::Underline);
        let [first, italic, off] = ranges.as_slice() else {
            panic!("expected three spans, got {ranges:?}")
        };
        assert_eq!((first.start, first.end), (5, 6));
        assert_eq!((italic.start, italic.end), (6, 8));
        for part in [first, italic] {
            assert_eq!(part.style.weight, Some(700));
            assert_eq!(part.style.size.map(f32::to_bits), Some(30_f32.to_bits()));
            assert_eq!(part.style.fill.as_deref(), Some("#FF3077"));
            assert_eq!(part.style.decoration, Some(Decoration::Strikethrough));
        }
        assert_eq!(italic.style.italic, Some(true));
        assert_eq!(
            italic.style.fill_opacity.map(f32::to_bits),
            Some(0.5_f32.to_bits())
        );
        assert_eq!((off.start, off.end), (9, 12));
        assert_eq!(off.style.decoration, Some(Decoration::None));
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?}",
            preview.report.issues
        );
    }

    #[test]
    fn etch_svg_round_trips_one_line_with_preserved_spaces_large_letters_and_a_fixed_baseline() {
        use crate::{Export, Size};
        use etch_core::{
            edit::Operation,
            text::{Decoration, PositionedLine},
        };

        let edit: Operation = serde_json::from_value(serde_json::json!({
            "op":"set", "id":"print-a", "fields":{
                "text":" A  Ёж OK ", "size":16, "weight":400, "fill":"#313131", "family":"sans-serif",
                "text_options":{"decoration":"underline"},
                "ranges":[
                    {"start":4,"end":6,"style":{"decoration":"strikethrough","family":"monospace",
                        "weight":700,"size":38,"fill":"#1234AA","fill_opacity":0.65,"italic":true}},
                    {"start":7,"end":9,"style":{"decoration":"none"}}
                ]
            }
        }))
        .expect("line");
        let doc = Document::starter()
            .apply(&[edit])
            .expect("formatted")
            .document;
        let mut layer = doc.layer("print-a").expect("label").clone();
        layer.bounds = Bounds::new(0., 0., 250., 75.);
        layer.remember_lines(vec![PositionedLine {
            text: " A  Ёж OK ".into(),
            bounds: Bounds::new(12., 50., 200., 55.),
        }]);
        let mut page = Page::new("one", "Title");
        page.layers.push(Arc::new(layer));
        let doc = Document::new("doc", "Title", vec![page]);
        let svg = Export {
            page: "one",
            layers: &["print-a".into()],
            size: Size::Scale(1.),
        }
        .svg(&doc)
        .expect("export");

        let preview = parse(&svg);
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?}",
            preview.report.issues
        );
        let scene = Scene::new(&preview.document.pages[0]);
        let mut labels = scene
            .items
            .iter()
            .filter(|item| matches!(item.layer.kind, Kind::Text { .. }));
        let label = labels.next().expect("imported label");
        assert!(labels.next().is_none());
        let Kind::Text { text, ranges, .. } = &label.layer.kind else {
            panic!("text")
        };
        assert_eq!(text, " A  Ёж OK ");
        let base = label.layer.text_style().expect("text");
        let at = |index: usize| {
            base.with(
                ranges
                    .iter()
                    .find(|r| (r.start..r.end).contains(&index))
                    .map(|r| &r.style),
            )
        };
        assert_eq!(at(1).decoration, Decoration::Underline);
        let large = at(5);
        assert_eq!(large.decoration, Decoration::Strikethrough);
        assert_eq!(large.fill, "#1234AA");
        assert_eq!(large.family, "monospace");
        assert!(large.italic);
        assert_eq!(large.size.to_bits(), 38_f32.to_bits());
        assert_eq!(large.fill_opacity.to_bits(), 0.65_f32.to_bits());
        assert_eq!(at(7).decoration, Decoration::None);
        let line = &label.layer.positioned_lines().expect("metrics")[0];
        let x = label.bounds.x + line.bounds.x;
        let y = label.bounds.y + line.bounds.y;
        assert_eq!(
            (x.to_bits(), y.to_bits()),
            (12_f32.to_bits(), 50_f32.to_bits())
        );
        assert_eq!(line.bounds.width.to_bits(), 200_f32.to_bits());
        assert!(
            line.bounds.y >= large.size,
            "large glyphs must fit above the baseline"
        );
    }

    #[test]
    fn split_svg_graphemes_keep_the_first_style_without_losing_a_joiner_or_a_mark() {
        let preview = parse(
            r#"<svg width="230" height="52"><text x="0" y="36" textLength="198"><tspan fill="red">👩</tspan>‍💻 Е<tspan font-style="italic">&#x308;шь</tspan></text></svg>"#,
        );
        let label = &preview.document.pages[0].layers[0].children()[0];
        let Kind::Text { text, ranges, .. } = &label.kind else {
            panic!("editable label")
        };
        assert_eq!(text, "👩‍💻 Е\u{308}шь");
        let [emoji, rest] = ranges.as_slice() else {
            panic!("two valid styles, got {ranges:?}")
        };
        assert_eq!((emoji.start, emoji.end), (0, 3));
        assert_eq!(emoji.style.fill.as_deref(), Some("#FF0000"));
        assert_eq!((rest.start, rest.end), (6, 8));
        assert_eq!(rest.style.italic, Some(true));
        assert!(
            preview
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("графем"))
        );
    }

    #[test]
    fn first_tspan_position_sets_the_origin_and_individual_offsets_and_paints_are_reported() {
        let preview = parse(
            r#"<svg width="320" height="100">
             <text font-size="16" textLength="130">
               <tspan x="12" y="55" dx="2">A </tspan><tspan dx="22" baseline-shift="super" fill="url(#unknown)">Б</tspan>
               <textPath href="https://invalid.invalid/path"> city</textPath>
             </text>
            </svg>"#,
        );
        let label = &preview.document.pages[0].layers[0].children()[0];
        let Kind::Text { text, .. } = &label.kind else {
            panic!("text")
        };
        assert_eq!(text, "A Б city");
        let line = &label.positioned_lines().expect("fixed advance")[0];
        assert_eq!((label.bounds.x + line.bounds.x).to_bits(), 14_f32.to_bits());
        assert_eq!((label.bounds.y + line.bounds.y).to_bits(), 55_f32.to_bits());
        for attr in ["dx", "baseline-shift", "fill", "textPath"] {
            assert!(
                preview
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.reason.contains(attr)),
                "missing {attr} in {:?}",
                preview.report.issues
            );
        }
    }

    #[test]
    fn unavailable_fonts_are_named_once_kept_on_their_runs_and_never_resolved_from_a_url() {
        let preview = parse(
            r#"<svg width="250" height="70">
                <style>@font-face { font-family:MissingTitleXYZ; src:url(file:///not-read.ttf); }</style>
                <text x="0" y="35" textLength="213" font-family="MissingTitleXYZ">A<tspan font-family="MissingLabelXYZ">Б</tspan>C<tspan font-family="MissingLabelXYZ">D</tspan></text>
            </svg>"#,
        );
        let label = &preview.document.pages[0].layers[0].children()[0];
        let Kind::Text {
            family,
            text,
            ranges,
            ..
        } = &label.kind
        else {
            panic!("text")
        };
        assert_eq!(text, "AБCD");
        assert_eq!(family, "MissingTitleXYZ");
        assert_eq!(ranges.len(), 2);
        for run in ranges {
            assert_eq!(run.style.family.as_deref(), Some("MissingLabelXYZ"));
        }
        for feature in ["CSS", "MissingTitleXYZ", "MissingLabelXYZ"] {
            assert_eq!(
                preview
                    .report
                    .issues
                    .iter()
                    .filter(|issue| issue.reason.contains(feature))
                    .count(),
                1,
                "{feature}: {:?}",
                preview.report.issues
            );
        }
    }

    #[test]
    fn natural_size_uses_the_shaped_mixed_line_and_preserves_a_centered_anchor() {
        let preview = parse(
            r#"<svg width="320" height="130" viewBox="0 0 160 65">
              <text font-size="12" text-anchor="middle" x="80" y="46">Mix <tspan font-size="22">Слово</tspan></text>
            </svg>"#,
        );
        let label = &preview.document.pages[0].layers[0].children()[0];
        let lines = label.positioned_lines().expect("shaped line");
        let [line] = lines else {
            panic!("one text line")
        };
        assert_eq!(line.text, "Mix Слово");
        let center = line
            .bounds
            .width
            .mul_add(0.5, label.bounds.x + line.bounds.x);
        assert!((center - 160.).abs() < 0.01, "anchor {center}");
        assert!((label.bounds.y + line.bounds.y - 92.).abs() < 0.01);
        assert!(line.bounds.width > 0. && line.bounds.width <= label.bounds.width);
        assert!((label.bounds.width - line.bounds.width).abs() < 0.01);
        assert!(
            preview
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("Габариты"))
        );
    }

    #[test]
    fn relative_css_sizes_compound_only_when_declared_and_hidden_words_keep_their_space() {
        let preview = parse(
            r#"<svg width="300" height="90">
              <style>.larger {font-size:150%}</style>
              <g font-size="12" letter-spacing=".25em"><text x="10" y="46" textLength="250"><tspan class="larger">A<tspan class="larger">Б</tspan><tspan style="font-size:inherit">C</tspan><tspan visibility="hidden">Д</tspan><tspan display="none">Не видно</tspan>E</tspan></text></g>
            </svg>"#,
        );
        let label = &preview.document.pages[0].layers[0].children()[0].children()[0];
        let Kind::Text { text, ranges, .. } = &label.kind else {
            panic!("text")
        };
        assert_eq!(text, "AБCДE");
        let base = label.text_style().expect("text");
        for (index, size) in [18_f32, 27., 18., 18., 18.].into_iter().enumerate() {
            let local = ranges.iter().find(|r| (r.start..r.end).contains(&index));
            let part = base.with(local.map(|r| &r.style));
            assert_eq!(part.size.to_bits(), size.to_bits(), "letter {index}");
            assert_eq!(part.tracking.to_bits(), 3_f32.to_bits(), "space {index}");
            assert_eq!(
                part.fill_opacity.to_bits(),
                if index == 3 { 0_f32 } else { 1. }.to_bits()
            );
        }
    }

    #[test]
    fn text_children_skip_foreign_elements_and_report_discarded_markup_or_glyph_placement() {
        let preview = parse(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:other="urn:other" width="270" height="75">
              <text x="12 34" y="50" textLength="180" rotate="5">С<other:tspan>Не текст</other:tspan><script>skip()</script><tspan onclick="skip()" font-style="unknown" font-weight="heavy">лово</tspan></text>
            </svg>"#,
        );
        let label = &preview.document.pages[0].layers[0].children()[0];
        let Kind::Text { text, .. } = &label.kind else {
            panic!("text")
        };
        assert_eq!(text, "Слово");
        for feature in [
            "списке x",
            "rotate",
            "пространства",
            "script",
            "onclick",
            "font-style",
            "font-weight",
        ] {
            assert!(
                preview
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.reason.contains(feature)),
                "expected {feature}, got {:?}",
                preview.report.issues
            );
        }
    }

    #[test]
    fn utf8_text_stays_editable_with_font_metrics_alignment_and_visible_content() {
        use etch_core::text::{Align, Decoration};
        let preview = parse(
            r##"<svg width="240" height="100" viewBox="0 0 120 50">
           <g font-family="'Inter', sans-serif" font-size="10" color="#204060">
             <text id="Heading" x="60" y="23" textLength="76" font-weight="700"
                  style="font-style:italic;letter-spacing:1px;text-anchor:middle;text-decoration:underline;fill:currentColor">Афиша &amp; <tspan>Etch</tspan></text>
             <text x="10" y="36">Вторая <tspan rotate="5" style="font-weight:bold">строка</tspan></text>
           </g>
        </svg>"##,
        );
        let group = &preview.document.pages[0].layers[0].children()[0];
        let [heading, body] = group.children() else {
            panic!("text children")
        };
        let Kind::Text {
            text,
            size,
            weight,
            family,
            options,
            tracking,
            ..
        } = &heading.kind
        else {
            panic!("heading text")
        };
        assert_eq!(text, "Афиша & Etch");
        assert_eq!(size.to_bits(), 20_f32.to_bits());
        assert_eq!(*weight, 700);
        assert_eq!(family, "Inter");
        assert_eq!(tracking.to_bits(), 2_f32.to_bits());
        assert_eq!(options.align, Align::Center);
        assert!(options.italic);
        assert_eq!(options.decoration, Decoration::Underline);
        assert_eq!(heading.fill, "#204060");
        let Kind::Text { text, ranges, .. } = &body.kind else {
            panic!("body text")
        };
        assert_eq!(text, "Вторая строка");
        assert_eq!(ranges[0].style.weight, Some(700));
        let scene = Scene::new(&preview.document.pages[0]);
        let frame = scene.get(&heading.id).expect("heading").bounds;
        assert_eq!(frame.width.to_bits(), 152_f32.to_bits());
        assert_eq!(frame.center().0.to_bits(), 120_f32.to_bits());
        assert!(
            preview
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("tspan") && issue.reason.contains("rotate"))
        );
    }

    #[test]
    fn gradients_remain_editable_with_referenced_stops_and_both_coordinate_systems() {
        use etch_core::gradient::Gradient;
        let preview = parse(
            r##"<svg viewBox="0 0 200 100">
          <defs>
            <linearGradient id="base"><stop offset="0" stop-color="#EF4567"/>
              <stop offset="100%" style="stop-color:blue;stop-opacity:0.4"/></linearGradient>
            <linearGradient id="line" href="#base" gradientUnits="userSpaceOnUse" x1="20" y1="30" x2="60" y2="30"/>
            <radialGradient id="spot" href="#base" cx="30%" cy="40%" r="25%"/>
          </defs>
          <rect x="10" y="10" width="100" height="50" fill="url(#line)"/>
          <circle cx="150" cy="50" r="20" fill="url(#spot)"/>
        </svg>"##,
        );
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let [a, b] = preview.document.pages[0].layers[0].children() else {
            panic!("two shapes")
        };
        let Gradient::Linear(line) = &a.gradient else {
            panic!("linear")
        };
        let Gradient::Radial(spot) = &b.gradient else {
            panic!("radial")
        };
        assert_eq!(line.stops, spot.stops);
        assert_eq!(line.stops[0].color, "#EF4567");
        assert_eq!(line.stops[1].opacity.to_bits(), 0.4_f32.to_bits());
        assert!((line.start[0] - 0.1).abs() < 0.001 && (line.end[0] - 0.5).abs() < 0.001);
        assert!((spot.start[0] - 0.3).abs() < 0.001 && (spot.start[1] - 0.4).abs() < 0.001);
        let [u, v] = b.gradient.uv([0.55, 0.4]);
        assert!((u - 0.5).hypot(v - 0.5) > 0.499);
    }

    #[test]
    fn svg_filters_transfer_supported_shadows_and_blur_and_report_composite_chains() {
        let preview = parse(
            r##"<svg width="200" height="160" viewBox="0 0 100 80">
            <defs>
              <filter id="shadow"><feDropShadow dx="-2" dy="4" stdDeviation="3" flood-color="#415273" flood-opacity="60%"/></filter>
              <filter id="blur"><feGaussianBlur stdDeviation="2.5 2.5"/></filter>
              <filter id="chain"><feGaussianBlur stdDeviation="8"/><feOffset dx="6" dy="4"/></filter>
            </defs>
            <rect x="5" y="12" width="50" height="20" style="filter:url(#shadow)"/>
            <g filter="url(#blur)"><circle r="8" cx="70" cy="50"/></g>
            <circle r="4" cx="95" cy="12" filter="url(#chain)"/>
        </svg>"##,
        );
        let [a, b, c] = preview.document.pages[0].layers[0].children() else {
            panic!("three layers")
        };
        let [shadow] = a.effects.shadows.as_slice() else {
            panic!("one shadow")
        };
        assert_eq!((shadow.x, shadow.y), (-4., 8.));
        assert_eq!(shadow.color, "#415273");
        assert!((shadow.opacity - 0.6).abs() < 0.0001);
        assert!((shadow.sigma() - 6.).abs() < 0.0001);
        assert!((b.effects.blur_sigma() - 5.).abs() < 0.0001);
        assert!(c.effects.is_empty());
        assert_eq!(preview.report.issues.len(), 1);
        assert!(preview.report.issues[0].reason.contains("filter"));
    }

    #[test]
    fn etch_svg_restores_editable_stacked_fills_and_keeps_a_modified_stack_as_a_mask() {
        use crate::{Export, Size};
        use etch_core::gradient::{Fill, Gradient};
        use serde_json::json;
        let mut layer = Layer::new(
            "disk",
            "Disk",
            Kind::Ellipse,
            Bounds::new(73., 29., 80., 40.),
            "#FC1010",
        );
        layer.fill_opacity = 0.25;
        layer.opacity = 0.75;
        layer.additional_fills = vec![
            Fill {
                image: None,
                color: "#000000".into(),
                opacity: 0.5,
                gradient: serde_json::from_value(json!({
                    "type":"linear","start":[0.,0.],"end":[1.,0.],
                    "stops":[{"color":"#000000","offset":0.},{"color":"#00FF00","offset":1.}]
                }))
                .expect("linear ramp"),
            },
            Fill {
                image: None,
                color: "#0000FF".into(),
                opacity: 1.,
                gradient: Gradient::None,
            },
        ];
        let mut page = Page::new("one", "Page");
        page.layers.push(Arc::new(layer));
        let doc = Document::new("doc", "Disk", vec![page]);
        let request = Export {
            page: "one",
            layers: &["disk".into()],
            size: Size::Scale(1.),
        };
        let svg = request.svg(&doc).expect("export");
        let preview = parse(&svg);
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?}",
            preview.report.issues
        );
        let scene =
            Scene::for_document(&preview.document, &preview.document.pages[0]).expect("scene");
        let restored = scene
            .items
            .iter()
            .find(|item| matches!(item.layer.kind, Kind::Ellipse))
            .expect("original shape");
        let shape = &restored.layer;
        assert_eq!(shape.fill, "#FC1010");
        assert!((shape.fill_opacity - 0.25).abs() < 0.001);
        assert_eq!(shape.additional_fills.len(), 2);
        let middle = &shape.additional_fills[0];
        let Gradient::Linear(ramp) = &middle.gradient else {
            panic!("editable gradient")
        };
        assert!(ramp.start[0].abs() < 0.001 && (ramp.end[0] - 1.).abs() < 0.001);
        assert!((middle.opacity - 0.5).abs() < 0.001);
        assert_eq!(shape.additional_fills[1].color, "#0000FF");
        assert_eq!(preview.report.layers, scene.items.len());
        let modified = parse(&svg.replacen("<rect ", r#"<rect opacity="0.5" "#, 1));
        assert!(
            modified
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("маск"))
        );
        let scene =
            Scene::for_document(&modified.document, &modified.document.pages[0]).expect("edited");
        assert!(
            scene
                .items
                .iter()
                .any(|item| item.layer.combination.is_mask())
        );
    }

    /// При передаче аватара в SVG обе фотографии остаются заливками одного редактируемого эллипса.
    #[test]
    fn reopening_a_cropped_avatar_keeps_its_photos_in_order_with_their_own_frames() {
        use etch_core::gradient::{Fill, Gradient};
        use etch_core::media::{Fit, Image, Raster};
        let front = Fit::window(Bounds::new(-0.25, 0., 1.25, 1.), true).expect("frame");
        let back = Fit::window(Bounds::new(-0.5, 0., 1.5, 1.), false).expect("crop");
        let mut layer = Layer::new(
            "avatar",
            "Аватар",
            Kind::Ellipse,
            Bounds::new(72., 64., 60., 96.),
            "#FFFFFF",
        );
        layer.fill_image = Some(Image::copy_of(("face", front)));
        layer.fill_opacity = 0.35;
        layer.additional_fills.push(Fill {
            image: Some(Image::copy_of(("wall", back))),
            color: "#FFFFFF".to_owned(),
            opacity: 0.75,
            gradient: Gradient::None,
        });
        let mut page = Page::new("one", "Страница");
        page.layers.push(Arc::new(layer));
        let mut doc = Document::new("doc", "Фото", vec![page]);
        for (id, pixel) in [("face", [255, 0, 0, 255]), ("wall", [0, 0, 255, 255])] {
            let raster =
                Raster::from_rgba([2, 1], [pixel, [0, 255, 0, 255]].into_iter()).expect("raster");
            doc.images.insert(id.into(), Arc::new(raster));
        }
        let area = crate::Region {
            document: doc.id.clone(),
            page: "one".into(),
            layer: Some("avatar".into()),
            bounds: None,
            scale: None,
        };
        let svg = area.svg(&doc).expect("export");
        let preview = parse(&svg);
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.images, 2);
        let scene =
            Scene::for_document(&preview.document, &preview.document.pages[0]).expect("scene");
        assert_eq!(preview.report.layers, scene.items.len());
        let shape = &scene
            .items
            .iter()
            .find(|item| matches!(item.layer.kind, Kind::Ellipse))
            .expect("ellipse")
            .layer;
        let photos = shape.fill_images().collect::<Vec<_>>();
        let [(first, crop), (second, tail)] = photos.as_slice() else {
            panic!("two editable photographs")
        };
        assert_eq!(
            preview.document.images[*first].encoded(),
            doc.images["face"].encoded()
        );
        assert_eq!(
            preview.document.images[*second].encoded(),
            doc.images["wall"].encoded()
        );
        assert_eq!((*crop, *tail), (front, back));
        assert_eq!(
            (shape.fill_opacity, shape.additional_fills[0].opacity),
            (0.35, 0.75)
        );
        let after = crate::Region {
            document: preview.document.id.clone(),
            page: preview.report.page,
            layer: Some(preview.report.root),
            bounds: None,
            scale: None,
        };
        // Импорт создаёт доску в начале координат. Сравниваем сглаживание в исходной позиции.
        let mut imported = preview.document;
        let board = Arc::make_mut(&mut imported.pages[0].layers[0]);
        board.bounds.x = doc.pages[0].layers[0].bounds.x;
        board.bounds.y = doc.pages[0].layers[0].bounds.y;
        assert!(area.png(&doc).expect("before") == after.png(&imported).expect("after"));
    }

    /// Из одного файла собираем аватар с обрезкой и логотип, целиком вписанный рядом.
    #[test]
    fn one_embedded_photo_reopens_with_independent_cover_and_contain_sizing() {
        use etch_core::media::{Fit, Image, Raster};
        let raster = Raster::from_rgba([2, 1], [[255, 0, 0, 255], [0, 255, 0, 255]].into_iter())
            .expect("raster");
        let mut page = Page::new("one", "Страница");
        let mut avatar = Layer::new(
            "avatar",
            "Фото",
            Kind::Ellipse,
            Bounds::new(25., 40., 80., 80.),
            "#FF4400",
        );
        avatar.fill_image = Some(Image::copy_of(("face", Fit::Cover)));
        avatar.fill_opacity = 0.6;
        page.layers.push(Arc::new(avatar));
        let logo = Layer::new(
            "logo",
            "Знак",
            Kind::Image {
                asset: "face".into(),
                fit: Fit::Contain,
            },
            Bounds::new(120., 40., 80., 80.),
            "#FFFFFF",
        );
        page.layers.push(Arc::new(logo));
        let mut doc = Document::new("doc", "Фото", vec![page]);
        doc.images.insert("face".into(), Arc::new(raster));
        let request = crate::Export {
            page: "one",
            layers: &["avatar".into(), "logo".into()],
            size: crate::Size::Scale(1.),
        };
        let svg = request.svg(&doc).expect("export");
        let preview = parse(&svg);
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.images, 1);
        let scene =
            Scene::for_document(&preview.document, &preview.document.pages[0]).expect("scene");
        assert_eq!(preview.report.layers, scene.items.len());
        let photos = scene
            .items
            .iter()
            .filter_map(|item| {
                item.layer
                    .primary_image()
                    .map(|(asset, fit)| (asset, fit, item.layer.fill_opacity))
            })
            .collect::<Vec<_>>();
        let [(first, crop, opacity), (next, fit, _)] = photos.as_slice() else {
            panic!("two shapes")
        };
        assert_eq!(first, next);
        assert_eq!((*crop, *fit, *opacity), (Fit::Cover, Fit::Contain, 0.6));

        // У сдвинутого в стороннем редакторе снимка поведение Cover уже не соответствует рисунку.
        let edited = svg.replacen("translate(-15 40)", "translate(-10 40)", 1);
        assert_ne!(svg, edited);
        let changed = parse(&edited);
        assert!(
            changed
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("маск"))
        );
        let scene =
            Scene::for_document(&changed.document, &changed.document.pages[0]).expect("edited");
        assert!(
            scene
                .items
                .iter()
                .any(|item| item.layer.combination.is_mask())
        );
        assert_eq!(scene.items.len(), changed.report.layers);
    }

    #[test]
    fn nested_stacked_fills_do_not_discard_the_inner_back_paint() {
        let preview = parse(
            r##"<svg width="20" height="20">
            <clipPath id="outer"><rect width="20" height="20"/></clipPath>
            <clipPath id="inner"><rect width="20" height="20"/></clipPath>
            <g data-etch-fills="1" clip-path="url(#outer)">
                <rect width="20" height="20" fill="#00f"/>
                <g data-etch-fills="1" clip-path="url(#inner)">
                    <rect width="20" height="20" fill="#0f0"/>
                    <rect width="20" height="20" fill="#f00" fill-opacity="0"/>
                </g>
            </g>
        </svg>"##,
        );
        let region = crate::Region {
            document: preview.document.id.clone(),
            page: preview.report.page,
            layer: Some(preview.report.root),
            bounds: None,
            scale: None,
        };
        let raster =
            resvg::tiny_skia::Pixmap::decode_png(&region.png(&preview.document).expect("canvas"))
                .expect("image");
        assert_eq!(raster.pixel(10, 10).expect("inner paint").green(), 255);
        assert!(
            preview
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("маск"))
        );
    }

    #[test]
    fn patterned_sides_preserve_automatic_runs_paint_and_editability() {
        use etch_core::document::Pattern;
        for pattern in [
            Pattern::Dashed {
                dash: None,
                gap: None,
            },
            Pattern::Dashed {
                dash: Some(7.),
                gap: None,
            },
            Pattern::Dashed {
                dash: None,
                gap: Some(4.),
            },
            Pattern::Dashed {
                dash: Some(7.),
                gap: Some(4.),
            },
            Pattern::Dotted,
            Pattern::Mixed,
        ] {
            let mut plate = Layer::new(
                "plate",
                "Plate",
                Kind::Rectangle,
                Bounds::new(0., 0., 170., 85.),
                "#FFFFFF",
            );
            plate.fill_opacity = 0.;
            plate.stroke.set_widths([5., 12., 16., 3.]);
            plate.stroke.pattern = pattern;
            plate.stroke.opacity = 0.5;
            plate.stroke.alignment = etch_core::document::Alignment::Inner;
            let mut page = Page::new("one", "Frame");
            page.layers.push(Arc::new(plate.clone()));
            let doc = Document::new("d", "File", vec![page]);
            let request = crate::Export {
                page: "one",
                layers: &["plate".into()],
                size: crate::Size::Scale(1.),
            };
            let dir = tempfile::tempdir().expect("directory");
            let path = dir.path().join("sides.png");
            request.save(&doc, &path, None).expect("png");
            let pixels = resvg::tiny_skia::Pixmap::load_png(&path).expect("pixels");
            let row = (0..170)
                .map(|x| pixels.pixel(x, 3).expect("pixel").alpha())
                .collect::<Vec<_>>();
            assert!(row.contains(&0), "{pattern:?}");
            assert!(row.iter().all(|alpha| *alpha <= 129));
            assert!(row.iter().any(|alpha| *alpha >= 126));
            let svg = request.svg(&doc).expect("svg");
            let restored = parse(&svg);
            assert!(
                restored.report.issues.is_empty(),
                "{pattern:?} {:?}",
                restored.report.issues
            );
            let shape = &restored.document.pages[0].layers[0].children()[0];
            assert_eq!(shape.stroke, plate.stroke);
            let edited = parse(&svg.replace(
                "data-etch-sides=\"5 12 16 3\"",
                "data-etch-sides=\"5 7 19 3\"",
            ));
            assert!(!edited.report.issues.is_empty());
        }
    }

    #[test]
    fn asymmetric_outlines_match_png_and_reopen_only_when_the_path_matches() {
        for radii in [None, Some([17., 0., 12., 6.])] {
            let frame = Bounds::new(73., 29., 100., 60.);
            let mut plate = Layer::new("plate", "Plate", Kind::Rectangle, frame, "#FFFFFF");
            plate.radii = radii;
            plate.fill_opacity = 0.;
            plate.stroke=serde_json::from_value(serde_json::json!({
                "width":0,"color":"#0000FF","alignment":"outer","sides":{"right":3,"bottom":8,"left":12},
                "opacity":0.5, "pattern":{"type":"mixed"}
            })).expect("stroke");
            let mut page = Page::new("one", "Frame");
            page.layers.push(Arc::new(plate.clone()));
            let doc = Document::new("d", "File", vec![page]);
            doc.validate().expect("document");
            let request = crate::Export {
                page: "one",
                layers: &["plate".into()],
                size: crate::Size::Scale(1.),
            };
            let dir = tempfile::tempdir().expect("directory");
            let target = dir.path().join("edges.png");
            request.save(&doc, &target, None).expect("png");
            let raster = resvg::tiny_skia::Pixmap::load_png(target).expect("raster");
            assert_eq!((raster.width(), raster.height()), (115, 68));
            for (x, y) in [(0, 30), (11, 30), (114, 30), (56, 67)] {
                let px = raster.pixel(x, y).expect("border");
                assert!(
                    (126..=129).contains(&px.alpha()) && px.blue() == px.alpha(),
                    "{x} {y} {px:?}"
                );
            }
            for (x, y) in [(12, 30), (111, 30), (50, 59), (50, 0), (46, 67)] {
                assert_eq!(raster.pixel(x, y).expect("clear").alpha(), 0);
            }
            if radii.is_some() {
                assert_eq!(raster.pixel(0, 0).expect("round corner").alpha(), 0);
            }
            let svg = request.svg(&doc).expect("svg");
            let restored = parse(&svg);
            assert!(
                restored.report.issues.is_empty(),
                "{:?} {svg}",
                restored.report.issues
            );
            let shape = &restored.document.pages[0].layers[0].children()[0];
            assert_eq!(shape.stroke, plate.stroke);
            assert_eq!(shape.radii, plate.radii);
            let edited = parse(&svg.replace(
                "data-etch-sides=\"0 3 8 12\"",
                "data-etch-sides=\"0 3 8 30\"",
            ));
            assert!(
                edited
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.reason.contains("отдельными фигурами"))
            );
        }
    }

    #[test]
    fn gradient_strokes_survive_svg_and_render_on_the_correct_edge() {
        let ramp = |kind, start, end| {
            serde_json::json!({
                "type":kind,"start":start,"end":end,
                "stops":[{"offset":0,"color":"#FF0000"},{"offset":1,"color":"#0000FF"}]
            })
        };
        let plate: Layer = serde_json::from_value(serde_json::json!({
            "id":"plate","name":"Plate","kind":{"type":"rectangle"},
            "bounds":{"x":73,"y":29,"width":100,"height":60},
            "fill":"#FFFFFF","fill_opacity":0,
            "stroke":{"width":4,"color":"#FF0000","alignment":"inner",
                "gradient":ramp("linear",[0.,0.5],[1.,0.5])},
            "additional_strokes":[{"width":9,"color":"#FF0000","alignment":"inner",
                "gradient":ramp("radial",[0.5,0.5],[1.,0.5]),"opacity":0.5}]
        }))
        .expect("plate");
        let mut page = Page::new("one", "Frame");
        page.layers.push(Arc::new(plate.clone()));
        let doc = Document::new("d", "File", vec![page]);
        doc.validate().expect("document");
        let request = crate::Export {
            page: "one",
            layers: &["plate".into()],
            size: crate::Size::Scale(1.),
        };
        let dir = tempfile::tempdir().expect("directory");
        let target = dir.path().join("gradient.png");
        request.save(&doc, &target, None).expect("png");
        let pdf = dir.path().join("gradient.pdf");
        request.save(&doc, &pdf, None).expect("pdf");
        let vector = std::fs::read(pdf).expect("pdf data");
        assert!(vector.windows(9).any(|w| w == b"/ShadingT"));
        let raster = resvg::tiny_skia::Pixmap::load_png(target).expect("raster");
        assert!(raster.pixel(6, 2).expect("left").red() > 220);
        assert!(raster.pixel(94, 2).expect("right").blue() > 220);
        let bottom = raster.pixel(50, 6).expect("radial");
        assert!(
            (126..=129).contains(&bottom.alpha()) && bottom.blue() > 90,
            "{bottom:?}"
        );
        assert_eq!(raster.pixel(50, 30).expect("center").alpha(), 0);
        let svg = request.svg(&doc).expect("selection");
        let restored = parse(&svg);
        assert!(
            restored.report.issues.is_empty(),
            "{:?} for {svg}",
            restored.report.issues
        );
        let shape = &restored.document.pages[0].layers[0].children()[0];
        assert_eq!(shape.stroke, plate.stroke, "{svg}");
        assert_eq!(shape.additional_strokes, plate.additional_strokes);
    }

    #[test]
    fn span_gradients_override_text_ink_without_changing_grapheme_boundaries() {
        let input = parse(
            r##"<svg width="200" height="80">
        <defs>
            <linearGradient id="warm"><stop stop-color="#f00"/><stop offset="1" stop-color="#800"/></linearGradient>
            <linearGradient id="cold" gradientUnits="userSpaceOnUse" x1="20" x2="140"><stop stop-color="#00f"/><stop offset="1" stop-color="#008"/></linearGradient>
        </defs>
        <text x="20" y="46" textLength="120" fill="url(#warm)">А<tspan fill="url(#cold)" fill-opacity=".5">БВ</tspan><tspan fill="green">Г</tspan><tspan font-weight="700">Д</tspan></text>
        </svg>"##,
        );
        assert!(input.report.issues.is_empty(), "{:?}", input.report.issues);
        let text = &input.document.pages[0].layers[0].children()[0];
        let Kind::Text { ranges, .. } = &text.kind else {
            panic!("text")
        };
        let base = text.text_style().expect("text");
        let [first, solid, last] = ranges.as_slice() else {
            panic!("{ranges:?}")
        };
        assert_eq!((first.start, first.end), (1, 3));
        let color = base.with(Some(&first.style));
        let ramp = color.gradient.ramp().expect("span");
        assert_eq!(ramp.stops[0].color, "#0000FF");
        assert!((ramp.end[0] - 1.).abs() < 0.0001);
        assert_eq!(color.fill_opacity.to_bits(), 0.5_f32.to_bits());
        assert!(base.with(Some(&solid.style)).gradient.is_none());
        assert_eq!(base.with(Some(&last.style)).gradient, base.gradient);
        assert_eq!(
            base.gradient.ramp().expect("base").stops[0].color,
            "#FF0000"
        );
    }

    #[test]
    fn gradient_strokes_on_text_are_attached_to_the_glyphs() {
        let input = parse(
            r##"<svg width="100" height="80">
        <defs><linearGradient id="ink"><stop stop-color="#f00"/><stop offset="1" stop-color="#00f"/></linearGradient></defs>
        <text x="10" y="46" textLength="40" stroke="url(#ink) green" stroke-width="2">Д</text>
        </svg>"##,
        );
        assert!(input.report.issues.is_empty(), "{:?}", input.report.issues);
        let text = &input.document.pages[0].layers[0].children()[0];
        assert!(text.stroke.glyphs);
        assert_eq!(text.stroke.color, "#FF0000");
        assert!(text.stroke.gradient.ramp().is_some());
        assert_eq!(text.stroke.width.to_bits(), 2_f32.to_bits());
    }

    #[test]
    fn gradient_strokes_use_the_declared_svg_fallback_only_for_broken_links() {
        let svg = r##"<svg width="100" height="80">
        <defs><linearGradient id="ink"><stop stop-color="#f00"/><stop offset="1" stop-color="#00f"/></linearGradient></defs>
        <rect width="100" height="40" stroke="url(#ink) green" stroke-width="2"/>
        <ellipse cx="50" cy="60" rx="50" ry="20" stroke="url(#missing) green" stroke-width="3"/>
        </svg>"##;
        let input = parse(svg);
        assert_eq!(input.report.issues.len(), 1, "{:?}", input.report.issues);
        let layers = input.document.pages[0].layers[0].children();
        let top = serde_json::to_value(&layers[0].stroke).expect("stroke");
        assert_eq!(top["gradient"]["type"], "linear");
        assert_eq!(layers[1].stroke.color, "#008000");
        assert_eq!(layers[1].stroke.width.to_bits(), 3_f32.to_bits());
    }

    #[test]
    fn stacked_strokes_keep_mixed_dashes_when_reopened_as_vectors() {
        let input = r#"<svg width="100" height="60">
            <path d="M5 10 H95" stroke="red" stroke-width="2" stroke-dasharray="7 7 3 7"/>
            <path d="M5 30 H95" stroke="blue" stroke-width="2" stroke-dasharray="0 7" stroke-linecap="round"/>
            <path d="M5 50 H95" stroke="blue" stroke-width="2" stroke-dasharray="7 7 3 7 3 7"/>
        </svg>"#;
        let restored = parse(input);
        let lines = restored.document.pages[0].layers[0].children();
        assert_eq!(lines[0].stroke.pattern, Pattern::Mixed);
        assert_eq!(lines[1].stroke.pattern, Pattern::Dotted);
        assert_eq!(lines[2].stroke.pattern, Pattern::Solid);
        assert_eq!(
            restored.report.issues.len(),
            1,
            "{:?}",
            restored.report.issues
        );
        assert!(restored.report.issues[0].reason.contains("пунктир"));
    }

    #[test]
    fn stacked_strokes_in_an_etch_svg_reopen_as_one_editable_contour_with_its_inks() {
        use etch_core::document::{Alignment, Pattern, Stroke};
        let frame = Bounds::new(73., 29., 100., 60.);
        let ring = etch_core::vector::Vector::new(
            "M73 29 H173 V89 H73 Z M103 41 H143 V77 H103 Z".to_owned(),
            frame,
            true,
        )
        .expect("ring");
        for kind in [
            Kind::Ellipse,
            Kind::Rectangle,
            Kind::Path {
                path: Arc::new(ring),
            },
        ] {
            let mut plate = Layer::new("plate", "Sample", kind, frame, "#FF0000");
            plate.opacity = 0.5;
            plate.additional_fills.push(plate.primary_fill());
            plate.stroke = Stroke {
                color: "#00FF00".to_owned(),
                width: 3.,
                alignment: Alignment::Inner,
                pattern: Pattern::Mixed,
                ..Stroke::default()
            };
            plate.additional_strokes = vec![
                Stroke {
                    color: "#FFFF00".to_owned(),
                    width: 6.,
                    alignment: Alignment::Outer,
                    opacity: 0.4,
                    ..Stroke::default()
                },
                Stroke {
                    color: "#0000FF".to_owned(),
                    width: 4.,
                    ..Stroke::default()
                },
            ];
            let mut page = Page::new("one", "Frame");
            page.layers.push(Arc::new(plate.clone()));
            let doc = Document::new("d", "File", vec![page]);
            let request = crate::Export {
                page: "one",
                layers: &["plate".to_owned()],
                size: crate::Size::Scale(1.),
            };
            let svg = request.svg(&doc).expect("selection");
            let restored = parse(&svg);
            assert_eq!(
                restored.report.issues.len(),
                0,
                "{:?} for {svg}",
                restored.report.issues
            );
            let scene = Scene::new(&restored.document.pages[0]);
            assert_eq!(restored.report.layers, scene.items.len());
            assert_eq!(scene.items.len(), 2, "{svg}");
            let shape = &scene.items[1].layer;
            assert_eq!(
                std::mem::discriminant(&shape.kind),
                std::mem::discriminant(&plate.kind),
                "{svg}"
            );
            if let Some(path) = shape.path() {
                assert!(path.even_odd());
            }
            assert_eq!(shape.primary_fill(), plate.primary_fill());
            assert_eq!(shape.additional_fills, plate.additional_fills);
            assert!((shape.opacity - 0.5).abs() < 0.001);
            assert_eq!(shape.stroke, plate.stroke, "{svg}");
            assert_eq!(shape.additional_strokes, plate.additional_strokes);
        }
    }

    #[test]
    fn stacked_strokes_keep_independent_corner_radii_but_a_shifted_contour_is_not_merged() {
        use etch_core::document::{Alignment, Stroke};
        let mut plate = Layer::new(
            "plate",
            "Sample",
            Kind::Rectangle,
            Bounds::new(73., 29., 100., 60.),
            "#FF0000",
        );
        plate.radii = Some([0., 6., 14., 55.]);
        plate.stroke = Stroke {
            color: "#00FF00".to_owned(),
            width: 3.,
            alignment: Alignment::Inner,
            pattern: etch_core::document::Pattern::Mixed,
            ..Stroke::default()
        };
        plate.additional_strokes = vec![Stroke {
            color: "#FFFF00".to_owned(),
            width: 6.,
            alignment: Alignment::Outer,
            ..Stroke::default()
        }];
        plate.additional_fills.push(plate.primary_fill());
        let mut page = Page::new("one", "Frame");
        page.layers.push(Arc::new(plate));
        let doc = Document::new("d", "File", vec![page]);
        let request = crate::Export {
            page: "one",
            layers: &["plate".to_owned()],
            size: crate::Size::Scale(2.),
        };
        let svg = request.svg(&doc).expect("selection");
        let preview = parse(&svg);
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?} for {svg}",
            preview.report.issues
        );
        let shape = &preview.document.pages[0].layers[0].children()[0];
        assert_eq!(shape.kind, Kind::Rectangle);
        assert_eq!(shape.radii, Some([0., 12., 28., 110.]));
        assert_eq!(shape.stroke.pattern, etch_core::document::Pattern::Mixed);
        assert!((shape.stroke.width - 6.).abs() < 0.001);
        assert_eq!(shape.additional_strokes[0].alignment, Alignment::Outer);
        assert!((shape.additional_strokes[0].width - 12.).abs() < 0.001);
        let masked = parse(&svg.replacen("<rect ", r#"<rect opacity="0.5" "#, 1));
        let scene = Scene::new(&masked.document.pages[0]);
        assert_eq!(masked.report.layers, scene.items.len());
        assert_eq!(
            scene
                .items
                .iter()
                .filter(|item| item.layer.combination.is_mask())
                .count(),
            1
        );
        assert_eq!(
            masked
                .report
                .issues
                .iter()
                .filter(|e| e.reason.contains("маск"))
                .count(),
            1
        );

        let mut moved = svg;
        let edge = moved.rfind("<path ").expect("inner contour");
        moved.insert_str(edge + 6, r#"transform="translate(2 3)" "#);
        let preview = parse(&moved);
        assert!(
            preview
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("обводки"))
        );
        let scene = Scene::new(&preview.document.pages[0]);
        assert_eq!(preview.report.layers, scene.items.len());
        assert_eq!(
            scene
                .items
                .iter()
                .filter(|item| item.layer.has_stroke())
                .count(),
            2
        );
    }

    #[test]
    fn stacked_strokes_respect_repainted_svg_and_reject_removed_masks_or_edited_coverage() {
        let source = r##"<svg width="50" height="50">
            <g data-etch-strokes="1" opacity="0.5" fill="#222222">
                <path id="contour0" d="M10 10 H40 V40 H10 Z" fill="#FF00FF"/>
                <clipPath id="inside0"><use href="#contour0"/></clipPath>
                <use href="#contour0" fill="none" stroke="#009900" data-etch-align="inner" stroke-width="8" clip-path="url(#inside0)"/>
            </g>
        </svg>"##;
        let normal = parse(source);
        assert_eq!(normal.report.issues.len(), 0);
        let shape = &normal.document.pages[0].layers[0].children()[0];
        assert_eq!(shape.fill, "#FF00FF");
        assert_eq!(shape.stroke.color, "#009900");
        assert!((shape.stroke.width - 4.).abs() < 0.001);
        assert!((shape.opacity - 0.5).abs() < 0.001);
        for changed in [
            source.replace(r#" clip-path="url(#inside0)""#, ""),
            source.replace("<clipPath ", r#"<clipPath transform="translate(2 0)" "#),
            source.replace("<use ", r#"<use style="opacity:0.1" "#),
            source.replace(r##"fill="#FF00FF""##, r##"fill="#FF00FF" opacity="0.25""##),
        ] {
            let altered = parse(&changed);
            assert!(
                altered
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.reason.contains("обводки")),
                "{changed}"
            );
            let scene = Scene::new(&altered.document.pages[0]);
            assert_eq!(scene.items.len(), altered.report.layers, "{changed}");
        }
    }

    #[test]
    fn editable_clip_paths_keep_local_and_object_coordinates_after_a_roundtrip() {
        use crate::{Export, Size};
        let preview = parse(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 40">
            <defs>
              <clipPath id="window" transform="translate(4 0)"><circle cx="10" cy="10" r="8"/></clipPath>
              <clipPath id="half" clipPathUnits="objectBoundingBox"><rect width="50%" height="1"/></clipPath>
            </defs>
            <g transform="translate(6 10)" clip-path="url(#window)">
               <rect width="40" height="20" fill="red"/>
            </g>
            <rect x="50" y="10" width="40" height="20" fill="blue" clip-path="url(#half)"/>
        </svg>"#,
        );
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.layers, 8);
        let doc = &preview.document;
        let [a, b] = doc.pages[0].layers[0].children() else {
            panic!("two clips")
        };
        assert!(a.combination.is_mask() && b.combination.is_mask());
        assert!(matches!(a.children()[0].kind, Kind::Ellipse));
        assert!(matches!(b.children()[0].kind, Kind::Rectangle));
        let export = Export {
            page: &preview.report.page,
            layers: &[preview.report.root],
            size: Size::Scale(1.),
        };
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("clipped.png");
        export.save(doc, &path, None).expect("render");
        let png = resvg::tiny_skia::Pixmap::load_png(path).expect("png");
        assert_eq!((png.width(), png.height()), (96, 40));
        assert_eq!(png.pixel(20, 20).expect("red").red(), 255);
        assert_eq!(png.pixel(30, 20).expect("circle edge").alpha(), 0);
        assert_eq!(png.pixel(69, 20).expect("left side").blue(), 255);
        assert_eq!(png.pixel(70, 20).expect("right side").alpha(), 0);
    }

    #[test]
    fn empty_shapes_are_ignored_and_a_broken_gradient_keeps_its_explicit_fallback() {
        let preview = parse(
            r##"<svg viewBox="0 0 40 40">
          <defs><linearGradient id="a" href="#b"/><linearGradient id="b" href="#a"/></defs>
          <rect width="0" height="10"/><ellipse rx="0" ry="5"/><path d=" "/><polygon points=""/>
          <circle r="3" cx="10" cy="10" fill="url(#a) #43156f"/>
          <rect width="6" height="6" fill="url(#absent) none"/>
        </svg>"##,
        );
        let [a, b] = preview.document.pages[0].layers[0].children() else {
            panic!("two visible shapes")
        };
        assert_eq!(a.fill, "#43156F");
        assert_eq!(b.fill_opacity.to_bits(), 0_f32.to_bits());
        assert_eq!(preview.report.issues.len(), 2);
        assert!(
            preview
                .report
                .issues
                .iter()
                .all(|i| i.reason.contains("градиент"))
        );
        for bad in [
            r#"<svg><rect width="-3" height="8"/></svg>"#,
            r#"<svg><path d="M5 invalid"/></svg>"#,
        ] {
            assert!(
                read(bad.as_bytes(), "bad").is_err(),
                "unexpectedly accepted {bad}"
            );
        }
    }

    #[test]
    fn the_css_work_limit_includes_each_declaration_applied_to_repeated_shapes() {
        let source = format!(
            "<svg><style>rect{{{}}}</style>{}</svg>",
            "fill:red;".repeat(4096),
            "<rect width='1' height='1'/>".repeat(1000)
        );
        let error = read(source.as_bytes(), "shared").err().expect("CSS limit");
        assert!(error.contains("CSS"), "{error}");
    }

    #[test]
    fn the_text_limit_applies_before_line_breaks_and_whitespace_are_collapsed() {
        let source = format!("<svg><text>{}ok</text></svg>", "\n".repeat(65_536));
        let error = read(source.as_bytes(), "lines").err().expect("text limit");
        assert!(error.contains("64 КиБ"), "{error}");
    }

    #[test]
    fn css_transforms_that_cannot_be_applied_are_reported_without_flagging_svg_transforms() {
        let source = r#"<svg><style>.right { transform: translateX(100px); }</style>
            <rect id="css" width="10" height="10" class="right"/>
            <rect id="svg" width="10" height="10" transform="translate(20)"/>
        </svg>"#;
        let preview = parse(source);
        assert_eq!(preview.report.issues.len(), 1);
        let issue = &preview.report.issues[0];
        assert_eq!(issue.element, "css");
        assert!(issue.reason.contains("transform"));
    }

    #[test]
    fn square_svg_line_caps_preserve_the_extended_ink_and_reexport_as_square() {
        let preview = parse(
            r#"<svg width="100" height="60"><line x1="20" y1="30" x2="80" y2="30" stroke="red" stroke-width="4" stroke-linecap="square" /></svg>"#,
        );
        let page = &preview.document.pages[0];
        let edge = &page.layers[0].children()[0];
        let scene = Scene::new(page);
        let item = scene.get(&edge.id).expect("line");
        assert!(item.contains(&scene, (18.25, 28.25)));
        assert!(!item.contains(&scene, (17.5, 30.)));
        let svg = crate::render::Export {
            page: &page.id,
            layers: std::slice::from_ref(&edge.id),
            size: crate::render::Size::Scale(1.),
        }
        .svg(&preview.document)
        .expect("svg");
        assert!(svg.contains("stroke-linecap=\"square\""), "{svg}");
    }

    #[test]
    fn editable_shapes_keep_inherited_paint_and_rounded_geometry() {
        let preview = parse(
            r#"<svg width="2in" height="96px" viewBox="0 0 96 48">
          <style>.badge {fill: #ffcc88; stroke: #112233; stroke-width: 1.5px}
            g.badge > rect {fill: #FF0000} #button {fill: currentColor}</style>
          <g id="mark" class="badge" color="rgb(31, 82, 199)" opacity="0.5">
            <rect id="button" x="10" y="12" width="32" height="16" rx="3"
              style="stroke-linecap:round;stroke-dasharray:3,2;fill-opacity:50%"/>
            <ellipse cx="70" cy="24" rx="10" ry="15" style="fill: none; stroke: olive"/>
          </g>
        </svg>"#,
        );
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let board = &preview.document.pages[0].layers[0];
        let group = &board.children()[0];
        assert_eq!(group.name, "mark");
        assert_eq!(group.opacity.to_bits(), 0.5_f32.to_bits());
        let [button, oval] = group.children() else {
            panic!("button and ellipse")
        };
        assert!(matches!(button.kind, Kind::Rectangle));
        assert_eq!(button.radius.to_bits(), 6_f32.to_bits());
        assert_eq!(button.fill, "#1F52C7");
        assert_eq!(button.fill_opacity.to_bits(), 0.5_f32.to_bits());
        assert_eq!(button.stroke.color, "#112233");
        assert_eq!(button.stroke.width.to_bits(), 3_f32.to_bits());
        assert!(button.stroke.round);
        assert_eq!(
            button.stroke.pattern,
            Pattern::Dashed {
                dash: Some(6.),
                gap: Some(4.)
            }
        );
        assert!(matches!(oval.kind, Kind::Ellipse));
        assert_eq!(oval.fill_opacity.to_bits(), 0_f32.to_bits());
        assert_eq!(oval.stroke.color, "#808000");
        let scene = Scene::new(&preview.document.pages[0]);
        assert_eq!(
            scene.get(&button.id).expect("button").bounds,
            Bounds::new(20., 24., 64., 32.)
        );
    }
}
