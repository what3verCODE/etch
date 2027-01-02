use super::{fills, primitive};
use etch_core::{
    document::{Alignment, Kind, Stroke},
    scene::Item,
    vector::Vector,
};
use std::fmt::{self, Write as _};

/// Область источника определяется пропорциями фигуры до расширения под внешнюю обводку.
pub(super) fn image_pattern(
    svg: &mut String,
    bounds: etch_core::document::Bounds,
    (index, slot): (usize, usize),
    line: &Stroke,
    ink: &etch_core::stroke::Image,
    photo: &etch_core::media::Raster,
) -> fmt::Result {
    let [u, v, sw, sh] = ink.source(photo, bounds);
    let dest = line.image_bounds(bounds);
    write!(
        svg,
        r##"<defs><pattern id="ink{index}-{slot}" patternUnits="userSpaceOnUse" x="{}" y="{}" width="{}" height="{}" viewBox="{u} {v} {sw} {sh}" preserveAspectRatio="none" data-etch-cover="{}"><use href="#asset-{}"/></pattern></defs>"##,
        dest.x, dest.y, dest.width, dest.height, ink.keep_aspect_ratio, ink.asset
    )
}

/// Все части одного контура, включая наконечники, используют общие координаты краски.
fn paint<'a>(
    svg: &mut String,
    item: &Item,
    index: usize,
    slot: usize,
    style: &'a Stroke,
) -> Result<std::borrow::Cow<'a, str>, fmt::Error> {
    if style.image.is_some() {
        return Ok(std::borrow::Cow::Owned(format!("url(#ink{index}-{slot})")));
    }
    fills::paint(
        svg,
        item.bounds,
        format_args!("stroke{index}-{slot}"),
        &style.color,
        &style.gradient,
    )
}

fn pattern(style: &Stroke) -> String {
    use etch_core::stroke::Cap;
    let lengths = style.pattern.lengths(style.width);
    let mut result = match style.line_cap() {
        Cap::Round => " stroke-linecap=\"round\"".to_owned(),
        Cap::Square => " stroke-linecap=\"square\"".to_owned(),
        _ => String::new(),
    };
    if !lengths.is_empty() {
        let list = lengths
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" ");
        result.push_str(" stroke-dasharray=\"");
        result.push_str(&list);
        result.push('"');
    }
    result.push_str(match style.alignment {
        Alignment::Center => r#" data-etch-align="center""#,
        Alignment::Inner => r#" data-etch-align="inner""#,
        Alignment::Outer => r#" data-etch-align="outer""#,
    });
    result
}

fn sides(
    svg: &mut String,
    item: &Item,
    index: usize,
    mut alignment: impl FnMut(&Stroke) -> Alignment,
) -> fmt::Result {
    let (mut inside, mut outside) = (false, false);
    for line in item.layer.visible_strokes() {
        match alignment(line) {
            Alignment::Inner => inside = true,
            Alignment::Outer => outside = true,
            Alignment::Center => {}
        }
    }
    if inside {
        write!(
            svg,
            r##"<clipPath id="inside{index}"><use href="#contour{index}"/></clipPath>"##
        )?;
    }
    if outside {
        // A luminance mask preserves non-zero winding and nested holes.
        let b = item.layer.paint_bounds(item.bounds);
        let area = format!(
            r#"x="{}" y="{}" width="{}" height="{}""#,
            b.x - 1.,
            b.y - 1.,
            b.width + 2.,
            b.height + 2.
        );
        write!(
            svg,
            r##"<defs><mask id="outside{index}" mask-type="luminance" maskUnits="userSpaceOnUse" {area}><rect {area} fill="white" fill-opacity="1"/><use href="#contour{index}" fill="black" fill-opacity="1"/></mask></defs>"##
        )?;
    }
    Ok(())
}

fn trace(
    svg: &mut String,
    index: usize,
    style: &Stroke,
    color: &str,
    side: Alignment,
    opacity: f32,
) -> fmt::Result {
    write!(
        svg,
        r##"<use href="#contour{index}" fill="none" stroke="{}" stroke-opacity="{opacity}" stroke-linejoin="round"{}"##,
        color,
        pattern(style)
    )?;
    let width = match side {
        Alignment::Center => style.width,
        Alignment::Inner => {
            write!(svg, r#" clip-path="url(#inside{index})""#)?;
            2. * style.width
        }
        Alignment::Outer => {
            write!(svg, r#" mask="url(#outside{index})""#)?;
            2. * style.width
        }
    };
    write!(svg, r#" stroke-width="{width}"/>"#)
}

pub(super) fn path(
    svg: &mut String,
    item: &Item,
    index: usize,
    path: &Vector,
    artwork: &mut super::Artwork<'_>,
) -> fmt::Result {
    let layer = &item.layer;
    let rule = if path.even_odd() {
        "evenodd"
    } else {
        "nonzero"
    };
    let positioned = path.placed(layer.path_bounds(item.bounds));
    let path_data = positioned.to_svg();
    fills::stack(svg, item, index, artwork, |out| {
        write!(
            out,
            r#"<path id="contour{index}" fill-rule="{rule}" clip-rule="{rule}" d="{path_data}"/>"#
        )
    })?;
    sides(svg, item, index, |style| style.path_alignment(path))?;
    for (slot, style) in layer.visible_strokes().rev().enumerate() {
        let color = paint(svg, item, index, slot, style)?;
        let marks = style.markers(&positioned);
        // Composite a translucent line and its tips together, once per stroke.
        if !marks.is_empty() {
            let [start, end] = style.caps().map(crate::caps::name);
            write!(
                svg,
                r#"<g fill="none" opacity="{}" data-etch-start="{start}" data-etch-end="{end}">"#,
                style.opacity
            )?;
        }
        trace(
            svg,
            index,
            style,
            &color,
            style.path_alignment(path),
            if marks.is_empty() { style.opacity } else { 1. },
        )?;
        if !marks.is_empty() {
            write!(
                svg,
                r#"<path fill="{}" fill-opacity="1" stroke="none" d="{}"/></g>"#,
                color,
                marks.to_svg()
            )?;
        }
    }
    Ok(())
}

pub(super) fn contour(item: &Item, index: usize) -> String {
    if item
        .layer
        .visible_strokes()
        .any(|s| !s.glyphs && s.clip_primitive(item.bounds))
    {
        format!(r#" id="contour{index}""#)
    } else {
        String::new()
    }
}

/// Разметка одинакова для цвета и контура. Локальные заливки фрагментов не перекрывают линию.
pub(super) fn glyph_masks(
    svg: &mut String,
    item: &Item,
    index: usize,
    artwork: &mut super::Artwork<'_>,
) -> fmt::Result {
    let b = item.layer.paint_bounds(item.bounds);
    write!(svg, r#"<defs><g id="letters{index}">"#)?;
    super::append_text(svg, item, None, artwork)?;
    svg.push_str("</g>");
    for (side, name, ink) in [
        (Alignment::Inner, "in", "white"),
        (Alignment::Outer, "out", "black"),
    ] {
        if !item
            .layer
            .visible_strokes()
            .any(|s| s.glyphs && s.alignment == side)
        {
            continue;
        }
        let area = format!(
            r#"x="{}" y="{}" width="{}" height="{}""#,
            b.x, b.y, b.width, b.height
        );
        write!(
            svg,
            r#"<mask id="letters-{name}{index}" mask-type="luminance" maskUnits="userSpaceOnUse" {area}>"#
        )?;
        if side == Alignment::Outer {
            write!(svg, r#"<rect {area} fill="white" fill-opacity="1"/>"#)?;
        }
        write!(
            svg,
            r##"<use href="#letters{index}" fill="{ink}" fill-opacity="1" stroke="none"/></mask>"##
        )?;
    }
    svg.push_str("</defs>");
    Ok(())
}

fn glyph_trace(svg: &mut String, index: usize, style: &Stroke, color: &str) -> fmt::Result {
    let width = if style.alignment == Alignment::Center {
        style.width
    } else {
        2. * style.width
    };
    write!(
        svg,
        r##"<use href="#letters{index}" fill="none" stroke="{color}" stroke-width="{width}" stroke-opacity="{}" stroke-linejoin="round"{}"##,
        style.opacity,
        pattern(style)
    )?;
    match style.alignment {
        Alignment::Inner => write!(svg, r#" mask="url(#letters-in{index})"/>"#),
        Alignment::Outer => write!(svg, r#" mask="url(#letters-out{index})"/>"#),
        Alignment::Center => write!(svg, "/>"),
    }
}

pub(super) fn outline(svg: &mut String, item: &Item, index: usize) -> fmt::Result {
    sides(svg, item, index, |style| {
        if !style.glyphs && style.clip_primitive(item.bounds) {
            style.alignment
        } else {
            Alignment::Center
        }
    })?;
    for (slot, style) in item.layer.visible_strokes().rev().enumerate() {
        let color = paint(svg, item, index, slot, style)?;
        if style.glyphs {
            glyph_trace(svg, index, style, &color)?;
        } else if let Some(band) = style.band(&item.layer, item.bounds) {
            let [top, right, bottom, left] = style.widths();
            // При разной толщине автоматический шаг каждой стороны зависит от её ширины.
            let runs = if style.pattern == etch_core::document::Pattern::Solid {
                String::new()
            } else {
                let pattern = serde_json::to_string(&style.pattern).map_err(|_| fmt::Error)?;
                format!(r#" data-etch-pattern="{}""#, super::xml(&pattern))
            };
            write!(
                svg,
                r#"<path data-etch-sides="{top} {right} {bottom} {left}"{runs} fill="{color}" fill-opacity="{}" fill-rule="evenodd" stroke="none" d="{}"{}/>"#,
                style.opacity,
                band.to_svg(),
                pattern(style)
            )?;
        } else if style.clip_primitive(item.bounds) {
            trace(svg, index, style, &color, style.alignment, style.opacity)?;
        } else {
            let attributes = format!(
                r#" fill="none" stroke="{}" stroke-opacity="{}" stroke-width="{}"{}"#,
                color,
                style.opacity,
                style.width,
                pattern(style)
            );
            primitive(svg, item, style.offset(), &attributes)?;
        }
    }
    Ok(())
}

/// Board backgrounds precede descendants, but their borders follow them.
/// The flattened scene uses page coordinates, so the common group carries
/// opacity only. Each part keeps its own transform and ancestor clips.
pub(super) struct Container<'a> {
    item: &'a Item,
    index: usize,
    last: usize,
}

pub(super) fn split(item: &Item) -> bool {
    let layer = &item.layer;
    !layer.children().is_empty()
        && layer.combination.is_plain()
        && (layer.opacity < 1. || matches!(layer.kind, Kind::Board { .. }) && layer.has_stroke())
}

impl<'a> Container<'a> {
    pub(super) fn open(
        svg: &mut String,
        item: &'a Item,
        index: usize,
        scene: &super::Scene,
        opacity: f32,
    ) -> Result<Self, String> {
        let mut last = &item.layer;
        // В раскладке порядок рисования учитывает направление потока и Z-index.
        while let Some(child) = if last.layout.is_free() {
            last.children().last()
        } else {
            last.children()
                .iter()
                .max_by_key(|child| scene.index_of(&child.id))
        } {
            last = child;
        }
        let last = scene
            .index_of(&last.id)
            .ok_or("missing container descendant")?;
        write!(svg, r#"<g opacity="{opacity}">"#).map_err(|e| e.to_string())?;
        Ok(Self { item, index, last })
    }

    pub(super) fn opacity(&self, item: &Item) -> f32 {
        if self.item.opacity > 0. {
            (item.opacity / self.item.opacity).min(1.)
        } else {
            0.
        }
    }

    fn finish(
        self,
        svg: &mut String,
        scene: &super::Scene,
        document: &super::Document,
    ) -> fmt::Result {
        if matches!(self.item.layer.kind, Kind::Board { .. }) && self.item.layer.has_stroke() {
            let clips = super::clip(
                svg,
                self.item,
                format_args!("edge{}", self.index),
                scene,
                document,
            )?;
            write!(svg, "<g{}>", super::matrix(self.item))?;
            outline(svg, self.item, self.index)?;
            for _ in 0..=clips {
                svg.push_str("</g>");
            }
        }
        svg.push_str("</g>");
        Ok(())
    }

    pub(super) fn close_before(
        stack: &mut Vec<Self>,
        svg: &mut String,
        scene: &super::Scene,
        document: &super::Document,
        z: usize,
    ) -> Result<(), String> {
        while stack.last().is_some_and(|container| container.last < z)
            && let Some(container) = stack.pop()
        {
            container
                .finish(svg, scene, document)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{Export, Size};
    use etch_core::document::{Alignment, Bounds, Document, Kind, Layer, Page, Stroke};
    use resvg::tiny_skia;
    use std::sync::Arc;

    fn sample(layer: Layer) -> (String, tiny_skia::Pixmap) {
        let selection = [layer.id.clone()];
        let mut page = Page::new("one", "Frame");
        page.layers.push(Arc::new(layer));
        let doc = Document::new("d", "File", vec![page]);
        let request = Export {
            page: "one",
            layers: &selection,
            size: Size::Scale(1.),
        };

        let svg = request.svg(&doc).expect("selection");
        let raster = tiny_skia::Pixmap::decode_png(&super::super::output::png(&svg).expect("png"))
            .expect("image");
        (svg, raster)
    }

    fn ink(width: f32, alignment: Alignment, color: &str) -> Stroke {
        Stroke {
            width,
            alignment,
            color: color.to_owned(),
            ..Stroke::default()
        }
    }

    #[test]
    fn a_per_side_inner_stroke_insets_only_the_raster_fill_by_one_output_pixel() {
        let bounds = Bounds::new(0., 0., 80., 40.);
        let mut layer = Layer::new("card", "Card", Kind::Rectangle, bounds, "#FF0000");
        layer.stroke = ink(5., Alignment::Inner, "#000000");
        layer.stroke.opacity = 0.5;
        layer.stroke.set_widths([5., 12., 16., 3.]);
        let mut page = Page::new("one", "Frame");
        page.layers.push(Arc::new(layer));
        let doc = Document::new("d", "File", vec![page]);
        let temp = tempfile::tempdir().expect("directory");
        for (i, scale) in [0.75, 1., 1.25, 1.3, 2.].into_iter().enumerate() {
            let path = temp.path().join(format!("{i}.png"));
            let export = Export {
                page: "one",
                layers: &["card".to_owned()],
                size: Size::Scale(scale),
            };
            export.save(&doc, &path, None).expect("selection");
            let pixels = tiny_skia::Pixmap::load_png(&path).expect("PNG");
            let width = pixels.width();
            let height = pixels.height();
            let middle = width / 2;
            let center = height / 2;
            for (x, y) in [
                (0, center),
                (width - 1, center),
                (middle, 0),
                (middle, height - 1),
            ] {
                let edge = pixels.pixel(x, y).expect("edge");
                assert!(
                    (127..=128).contains(&edge.alpha()),
                    "{scale} {x} {y} {edge:?}"
                );
                assert_eq!(edge.red(), 0);
            }
            let inside = pixels.pixel(middle, 1).expect("ink over fill");
            assert_eq!(inside.alpha(), 255);
            assert!((127..=128).contains(&inside.red()));
            let region = super::super::Region {
                document: "d".into(),
                page: "one".into(),
                layer: None,
                bounds: Some(bounds),
                scale: Some(scale),
            };
            let png = region.png(&doc).expect("region");
            let projected = region
                .png_with_scene(&doc, |p| Ok(Arc::new(etch_core::scene::Scene::new(p))))
                .expect("cached region");
            assert!(png == projected);
            let area = tiny_skia::Pixmap::decode_png(&png).expect("canvas");
            assert_eq!(area.pixel(middle, 0), area.pixel(0, center));
            assert_ne!(area.pixel(middle, 0), area.pixel(middle, 1));
            let svg = export.svg(&doc).expect("SVG");
            let full = tiny_skia::Pixmap::decode_png(
                &super::super::output::png(&svg).expect("svg pixels"),
            )
            .expect("image");
            assert_eq!(full.pixel(middle, 0), full.pixel(middle, 1));
            assert_eq!(full.pixel(middle, 0), Some(inside));
        }
    }

    #[test]
    fn stacked_strokes_follow_both_sides_of_a_hole_with_and_without_stacked_fills() {
        for stacked in [false, true] {
            let frame = Bounds::new(0., 0., 100., 60.);
            let path = etch_core::vector::Vector::new(
                "M0 0 H100 V60 H0 Z M30 12 H70 V48 H30 Z".to_owned(),
                frame,
                true,
            )
            .expect("ring");
            let mut plate = Layer::new(
                "plate",
                "Sample",
                Kind::Path {
                    path: Arc::new(path),
                },
                Bounds::new(73., 29., 100., 60.),
                "#FF0000",
            );
            if stacked {
                plate.additional_fills.push(plate.primary_fill());
            }
            plate.stroke = ink(3., Alignment::Inner, "#00FF00");
            plate.additional_strokes = vec![
                ink(6., Alignment::Outer, "#FFFF00"),
                ink(4., Alignment::Center, "#0000FF"),
            ];
            let (svg, png) = sample(plate);
            assert_eq!((png.width(), png.height()), (112, 72), "{svg}");
            for (x, rgba) in [
                (1, [255, 255, 0, 255]),
                (7, [0, 255, 0, 255]),
                (11, [255, 0, 0, 255]),
                (34, [0, 255, 0, 255]),
                (38, [255, 255, 0, 255]),
                (44, [0, 0, 0, 0]),
            ] {
                let p = png.pixel(x, 36).expect("sample");
                assert_eq!(
                    [p.red(), p.green(), p.blue(), p.alpha()],
                    rgba,
                    "{x} from {svg}"
                );
            }
            assert_eq!(svg.matches(" d=\"").count(), 1, "{svg}");
        }
    }

    #[test]
    fn stacked_strokes_keep_wide_inner_and_dotted_outer_lines_on_tiny_primitives() {
        for kind in [Kind::Ellipse, Kind::Rectangle] {
            let mut plate = Layer::new(
                "plate",
                "Sample",
                kind,
                Bounds::new(73., 29., 42., 12.),
                "#FF0000",
            );
            plate.stroke = ink(15., Alignment::Inner, "#00FF00");
            plate.additional_strokes = vec![Stroke {
                pattern: etch_core::document::Pattern::Dotted,
                ..ink(5., Alignment::Outer, "#0000FF")
            }];
            let (svg, png) = sample(plate);
            assert_eq!((png.width(), png.height()), (52, 22), "{svg}");
            let mid = png.pixel(26, 11).expect("center");
            assert_eq!(
                [mid.red(), mid.green(), mid.blue(), mid.alpha()],
                [0, 255, 0, 255],
                "{svg}"
            );
            assert!(png.pixels().iter().any(|p| p.blue() > 240), "{svg}");
            assert!(svg.contains(r#"stroke-dasharray="0 10""#), "{svg}");
        }
    }

    /// Рамка и прозрачность охватывают верхний элемент даже при обратном порядке отрисовки.
    #[test]
    fn a_flex_board_applies_its_stroke_and_opacity_after_the_top_item() {
        let local = Bounds::new(0., 0., 40., 24.);
        let child = |id: &str, fill: &str| {
            let mut layer = Layer::new(id, id, Kind::Rectangle, local, fill);
            layer.item.absolute = true;
            Arc::new(layer)
        };
        let mut board = Layer::new(
            "panel",
            "Panel",
            Kind::Board {
                children: vec![child("blue", "#0000FF"), child("red", "#FF0000")],
            },
            local,
            "#000000",
        );
        board.layout = serde_json::from_str(r#"{"type":"flex"}"#).expect("flex");
        board.stroke = ink(3., Alignment::Inner, "#00FF00");
        board.opacity = 0.5;
        let (_, png) = sample(board);
        let edge = png.pixel(1, 12).expect("stroke");
        assert_eq!(edge.green(), edge.alpha());
        let center = png.pixel(10, 12).expect("top layer");
        assert_eq!(center.blue(), center.alpha());
        assert!((127..=128).contains(&center.alpha()));
    }

    #[test]
    fn stacked_strokes_surround_the_children_before_opacity_is_applied_to_the_board() {
        let local = Bounds::new(0., 0., 40., 24.);
        let child = Layer::new("card", "Card", Kind::Rectangle, local, "#0000FF");
        let mut inner = Layer::new(
            "content",
            "Content",
            Kind::Board {
                children: vec![Arc::new(child)],
            },
            local,
            "#000000",
        );
        inner.opacity = 0.5;
        inner.stroke = ink(6., Alignment::Inner, "#FFFF00");
        inner.additional_strokes = vec![ink(9., Alignment::Inner, "#00FF00")];
        let mut outer = Layer::new(
            "panel",
            "Panel",
            Kind::Board {
                children: vec![Arc::new(inner)],
            },
            Bounds::new(23., 44., 40., 24.),
            "#FF0000",
        );
        outer.opacity = 0.5;
        outer.stroke = ink(3., Alignment::Inner, "#FFFFFF");
        outer.additional_strokes = vec![ink(2., Alignment::Outer, "#000000")];
        let (svg, png) = sample(outer);
        assert_eq!((png.width(), png.height()), (44, 28), "{svg}");
        for (x, rgb) in [
            (0, [0, 0, 0]),
            (3, [128, 128, 128]),
            (6, [128, 64, 0]),
            (9, [64, 64, 0]),
            (20, [64, 0, 64]),
        ] {
            let p = png.pixel(x, 14).expect("sample");
            assert!(p.alpha().abs_diff(128) <= 1, "{x} {p:?} from {svg}");
            assert!(
                [p.red(), p.green(), p.blue()]
                    .into_iter()
                    .zip(rgb)
                    .all(|(a, b)| a.abs_diff(b) <= 1),
                "{x} {p:?} from {svg}"
            );
        }
    }

    #[test]
    fn stacked_strokes_keep_open_paths_centered_and_their_tips_editable_with_shared_opacity() {
        use etch_core::stroke::Cap;
        let mut layer:Layer=serde_json::from_value(serde_json::json!({
            "id":"edge","name":"Arrow","kind":{"type":"path","path":{"d":"M0 10 H100","view_box":{"x":0,"y":0,"width":100,"height":20}}},
            "bounds":{"x":20,"y":20,"width":100,"height":20},"fill":"#778899","fill_opacity":0,
            "stroke":{"width":2,"alignment":"inner","opacity":0.5,"color":"#00ff00","cap_start":"circle_marker","cap_end":"triangle_arrow"}
        })).expect("arrow");
        layer.additional_strokes = vec![ink(6., Alignment::Outer, "#0000FF")];
        let (svg, png) = sample(layer);
        assert_eq!((png.width(), png.height()), (108, 16), "{svg}");
        for (x, y, rgba) in [
            (1, 8, [0, 128, 0, 128]),
            (5, 8, [0, 128, 127, 255]),
            (45, 8, [0, 128, 127, 255]),
            (50, 5, [0, 0, 255, 255]),
            (101, 13, [0, 128, 0, 128]),
        ] {
            let p = png.pixel(x, y).expect("sample");
            assert!(
                [p.red(), p.green(), p.blue(), p.alpha()]
                    .into_iter()
                    .zip(rgba)
                    .all(|(a, b)| a.abs_diff(b) <= 1),
                "{x} {y} {p:?} from {svg}"
            );
        }
        let preview = crate::svg::read(svg.as_bytes(), "edge").expect("import");
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?} for {svg}",
            preview.report.issues
        );
        let edge = &preview.document.pages[0].layers[0].children()[0];
        assert!(matches!(edge.kind, Kind::Path { .. }));
        assert_eq!(edge.stroke.caps(), [Cap::CircleMarker, Cap::TriangleArrow]);
        assert!((edge.stroke.opacity - 0.5).abs() < 0.001);
        assert_eq!(edge.stroke.alignment, Alignment::Inner);
        assert_eq!(edge.additional_strokes[0].alignment, Alignment::Outer);
    }

    fn overflow(view: Kind) -> (tiny_skia::Pixmap, tiny_skia::Pixmap) {
        let mut layer = Layer::new(
            "plate",
            "Outside",
            view,
            Bounds::new(0., 0., 20., 30.),
            "#333333",
        );
        layer.opacity = 0.5;
        layer.show_content = matches!(layer.kind, Kind::Board { .. });
        layer.stroke = ink(3., Alignment::Inner, "#00FF00");
        layer.additional_strokes = vec![ink(2., Alignment::Outer, "#000000")];
        let mut page = Page::new("one", "Frame");
        page.background = "#FFFFFF".to_owned();
        page.layers.push(Arc::new(layer));
        page.layers.push(Arc::new(Layer::new(
            "other",
            "Sibling",
            Kind::Rectangle,
            Bounds::new(30., 10., 10., 10.),
            "#112233",
        )));
        let doc = Document::new("d", "File", vec![page]);
        let region = |bounds| {
            let bytes = crate::Region {
                document: "d".to_owned(),
                page: "one".to_owned(),
                layer: None,
                bounds: Some(bounds),
                scale: Some(1.),
            }
            .png(&doc)
            .expect("region");
            tiny_skia::Pixmap::decode_png(&bytes).expect("pixels")
        };
        (
            region(Bounds::new(0., 0., 100., 40.)),
            region(Bounds::new(64., 14., 8., 8.)),
        )
    }

    #[test]
    fn stacked_strokes_keep_overflow_opacity_outside_boards_and_groups() {
        let local = Bounds::new(60., 10., 20., 20.);
        let child = |id, color| Arc::new(Layer::new(id, "Child", Kind::Rectangle, local, color));
        let children = vec![child("red", "#FF0000"), child("blue", "#0000FF")];
        for kind in [
            Kind::Board {
                children: children.clone(),
            },
            Kind::Group { children },
        ] {
            let frame = matches!(kind, Kind::Board { .. });
            let (wide, narrow) = overflow(kind);
            let expected = wide.pixel(68, 18).expect("outside container");
            // В WebAssembly Penpot половинная непрозрачность даёт 128/255, фону остаётся 127/255.
            assert_eq!(
                [expected.red(), expected.green(), expected.blue()],
                [127, 127, 255]
            );
            assert_eq!(narrow.pixel(4, 4), Some(expected));
            let corner = wide.pixel(1, 1).expect("border");
            let rgb = [corner.red(), corner.green(), corner.blue()];
            assert_eq!(
                rgb,
                if frame {
                    [127, 255, 127]
                } else {
                    [255, 255, 255]
                }
            );
            let other = wide.pixel(32, 12).expect("unrelated sibling");
            assert_eq!([other.red(), other.green(), other.blue()], [17, 34, 51]);
        }
    }

    #[test]
    fn glyph_strokes_obey_both_sides_of_letters_without_painting_the_text_box() {
        let kind = serde_json::from_value(
            serde_json::json!({"type":"text","text":"О","size":68,"weight":700}),
        )
        .expect("glyph");
        let mut layer = Layer::new(
            "text",
            "Letter",
            kind,
            Bounds::new(0., 0., 142., 100.),
            "#FF0000",
        );
        let (_, fill) = sample(layer.clone());
        layer.fill_opacity = 0.;
        let mut painted = Vec::new();
        for alignment in [Alignment::Inner, Alignment::Center, Alignment::Outer] {
            layer.stroke = Stroke {
                glyphs: true,
                ..ink(3., alignment, "#0000FF")
            };
            let (svg, png) = sample(layer.clone());
            assert_eq!(png.pixel(141, 50).expect("edge").alpha(), 0);
            let mut inside = 0;
            let mut outside = 0;
            for (p, letter) in png.pixels().iter().zip(fill.pixels()) {
                if p.blue() < 192 {
                    continue;
                }
                if letter.alpha() > 192 {
                    inside += 1;
                }
                if letter.alpha() < 64 {
                    outside += 1;
                }
            }
            painted.push((inside, outside));
            assert!(inside + outside > 40, "{alignment:?} {svg}");
        }
        assert!(painted[0].0 > 40 && painted[0].1 == 0, "{painted:?}");
        assert!(painted[1].0 > 10 && painted[1].1 > 10, "{painted:?}");
        assert!(painted[2].0 == 0 && painted[2].1 > 40, "{painted:?}");
    }

    #[test]
    fn image_strokes_crop_or_stretch_once_per_line_and_reopen_from_svg() {
        use etch_core::media::Raster;
        let pixels = (0..256).map(|i| {
            if i % 32 < 8 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            }
        });
        let raster = Arc::new(Raster::from_rgba([32, 8], pixels).expect("raster"));
        let mut plate = Layer::new(
            "plate",
            "Plate",
            Kind::Rectangle,
            Bounds::new(70., 42., 100., 100.),
            "#FFFFFF",
        );
        plate.fill_opacity = 0.;
        let line = |width, keep_aspect_ratio, opacity| Stroke {
            image: Some(Box::new(etch_core::stroke::Image {
                asset: "ink".into(),
                keep_aspect_ratio,
            })),
            opacity,
            ..ink(width, Alignment::Inner, "#001100")
        };
        plate.stroke = line(6., false, 1.);
        plate.additional_strokes = vec![line(16., true, 0.5)];
        let mut page = Page::new("one", "Frame");
        page.layers.push(Arc::new(plate));
        let mut doc = Document::new("d", "File", vec![page]);
        doc.images.insert("ink".into(), raster.clone());
        let request = Export {
            page: "one",
            layers: &["plate".into()],
            size: Size::Scale(1.),
        };
        let svg = request.svg(&doc).expect("selection");
        assert_eq!(svg.matches("data:image/").count(), 1);
        let png = tiny_skia::Pixmap::decode_png(&super::super::output::png(&svg).expect("png"))
            .expect("image");
        let p = |x, y| png.pixel(x, y).expect("pixel");
        assert_eq!(p(12, 2).red(), 255, "{svg}");
        assert_eq!(p(82, 2).blue(), 255);
        assert_eq!(p(12, 11).red(), 0);
        assert!((126..=129).contains(&p(12, 11).blue()));
        assert_eq!(p(50, 50).alpha(), 0);
        let restored = crate::svg::read(svg.as_bytes(), "textured").expect("import");
        assert!(
            restored.report.issues.is_empty(),
            "{:?}",
            restored.report.issues
        );
        let shape = &restored.document.pages[0].layers[0].children()[0];
        let upper = shape.stroke.image.as_ref().expect("upper");
        let lower = shape.additional_strokes[0].image.as_ref().expect("lower");
        assert!(!upper.keep_aspect_ratio);
        assert!(lower.keep_aspect_ratio);
        assert_eq!(upper.asset, lower.asset);
        assert_eq!(restored.document.images[&upper.asset], raster);
    }

    #[test]
    fn legacy_text_frame_strokes_and_stacked_strokes_on_rasters_keep_their_own_clip_geometry() {
        use etch_core::media::{Fit, Raster};
        let mut doc=Document::starter().apply(&[serde_json::from_value(serde_json::json!({
            "op":"set","id":"print-a","fields":{"width":42,"height":12,"stroke":{"color":"#00FF00","width":15,"alignment":"inner"}}
        })).expect("set text frame")]).expect("legacy frame").document;
        let mut image = tiny_skia::Pixmap::new(4, 3).expect("image");
        image.fill(tiny_skia::Color::from_rgba8(247, 23, 5, 255));
        doc.images.insert(
            "photo".into(),
            Arc::new(Raster::from_bytes(&image.encode_png().expect("png")).expect("raster")),
        );
        let mut photo = Layer::new(
            "picture",
            "Picture",
            Kind::Image {
                asset: "photo".into(),
                fit: Fit::Contain,
            },
            Bounds::new(20., 40., 32., 24.),
            "#FFFFFF",
        );
        photo.stroke = ink(3., Alignment::Inner, "#00FF00");
        photo.additional_strokes = vec![ink(4., Alignment::Outer, "#0000FF")];
        doc.pages[0].layers.push(Arc::new(photo));
        let paint = |id: &str| {
            let svg = Export {
                page: "posters",
                layers: &[id.to_owned()],
                size: Size::Scale(1.),
            }
            .svg(&doc)
            .expect("export");
            let pixels =
                tiny_skia::Pixmap::decode_png(&super::super::output::png(&svg).expect("render"))
                    .expect("image");
            (svg, pixels)
        };
        let (svg, png) = paint("picture");
        assert_eq!(svg.matches("data:image/").count(), 1);
        for (x, rgb) in [(1, [0, 0, 255]), (5, [0, 255, 0]), (20, [247, 23, 5])] {
            let p = png.pixel(x, 16).expect("photo");
            assert_eq!([p.red(), p.green(), p.blue()], rgb, "{svg}");
        }
        let (svg, png) = paint("print-a");
        let p = png.pixel(21, 6).expect("frame");
        assert_eq!(
            [p.red(), p.green(), p.blue(), p.alpha()],
            [0, 255, 0, 255],
            "{svg}"
        );
    }

    #[test]
    fn stacked_strokes_composite_inside_center_and_outside_once_over_rounded_geometry() {
        for kind in [
            Kind::Rectangle,
            Kind::Ellipse,
            Kind::Board { children: vec![] },
        ] {
            let mut plate = Layer::new(
                "plate",
                "Sample",
                kind,
                Bounds::new(73., 29., 42., 26.),
                "#FF0000",
            );
            plate.opacity = 0.5;
            if !matches!(plate.kind, Kind::Ellipse) {
                plate.radii = Some([6., 3., 1., 0.]);
            }
            plate.stroke = ink(3., Alignment::Inner, "#00FF00");
            plate.additional_strokes = vec![
                ink(12., Alignment::Center, "#0000FF"),
                ink(9., Alignment::Outer, "#FFFF00"),
                Stroke {
                    hidden: true,
                    ..ink(100., Alignment::Outer, "#000000")
                },
            ];
            let (svg, png) = sample(plate);
            assert_eq!((png.width(), png.height()), (60, 44), "{svg}");
            for (x, rgb) in [
                (1, [128, 128, 0]),
                (4, [0, 0, 128]),
                (10, [0, 128, 0]),
                (13, [0, 0, 128]),
                (26, [128, 0, 0]),
            ] {
                let p = png.pixel(x, 22).expect("sample");
                assert!(p.alpha().abs_diff(128) <= 1, "{x} {p:?} from {svg}");
                assert!(
                    [p.red(), p.green(), p.blue()]
                        .into_iter()
                        .zip(rgb)
                        .all(|(a, b)| a.abs_diff(b) <= 1),
                    "{x} {p:?} from {svg}"
                );
            }
            assert_eq!(png.pixel(0, 0).expect("corner").alpha(), 0);
            let bytes = super::super::output::pdf_source(&svg).expect("vector PDF");
            let rendered = svg2pdf::to_pdf(&bytes.0, bytes.1, svg2pdf::PageOptions::default())
                .expect("encode");
            let pdf = String::from_utf8_lossy(&rendered);
            assert!(pdf.contains("/MediaBox [0 0 60 44]") && !pdf.contains("/Subtype /Image"));
        }
    }
}
