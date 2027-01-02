use crate::destination::write_new;
use std::{collections::HashMap, io::Write, path::Path, sync::Arc};

use super::{Drawing, Export, Format};
use etch_core::{
    document::{Bounds, Document},
    exports::{Preset, unsafe_filename_char},
    scene::{Item, Scene},
};
use image::{
    ExtendedColorType,
    codecs::{jpeg::JpegEncoder, webp::WebPEncoder},
};
use resvg::{tiny_skia, usvg};
use zip::{ZipWriter, write::SimpleFileOptions};

pub(super) fn encode(format: Format, svg: String, quality: Option<u8>) -> Result<Vec<u8>, String> {
    format.check_quality(quality)?;
    match format {
        Format::Svg => Ok(svg.into_bytes()),
        Format::Png => png(&svg),
        Format::Jpeg => jpeg(
            &raster(&svg)?,
            quality.unwrap_or(Format::DEFAULT_JPEG_QUALITY),
        ),
        Format::Webp => webp(raster(&svg)?, quality),
        Format::Pdf => pdf(&svg),
    }
}

pub(super) fn save(path: &Path, svg: String, quality: Option<u8>) -> Result<(), String> {
    let format = Format::from_path(path)?;
    write_new(path, |file| {
        let data = encode(format, svg, quality)?;
        file.write_all(&data)
            .map_err(|e| format!("writing export: {e}"))
    })
}

impl Export<'_> {
    /// Writes each selected object independently. A failed batch leaves no partial archive.
    ///
    /// # Errors
    /// Rejects empty selections, invalid settings, failed exports or occupied destinations.
    pub fn save_zip(
        &self,
        document: &Document,
        path: &Path,
        format: Format,
        quality: Option<u8>,
        suffix: &str,
    ) -> Result<(), String> {
        if self.layers.is_empty() {
            return Err("select at least one layer for a ZIP archive".into());
        }
        let preset = Preset {
            format,
            size: self.size,
            suffix: suffix.to_owned(),
            quality,
        };
        preset.validate()?;
        let drawing = Drawing::new(document, self.page)?;
        let targets = super::targets(&drawing.scene, self.layers, self.size)?;
        archive(
            path,
            &drawing,
            targets.into_iter().map(|(item, area)| Batch {
                item,
                area,
                presets: std::slice::from_ref(&preset),
            }),
        )
    }
}

/// Visible layers with saved settings, in page order or explicit selection order.
///
/// # Errors
/// Returns an error when an explicit target is missing or hidden.
pub fn preset_layers<'a>(scene: &'a Scene, ids: &[String]) -> Result<Vec<&'a Item>, String> {
    if ids.is_empty() {
        return Ok(scene
            .items
            .iter()
            .filter(|item| item.visible_bounds.is_some() && !item.layer.exports.is_empty())
            .collect());
    }
    let mut items = Vec::new();
    let mut selected = std::collections::HashSet::with_capacity(ids.len());
    for id in ids {
        let item = scene.get(id).ok_or_else(|| format!("missing layer {id}"))?;
        if item.layer.exports.is_empty() || !selected.insert(id) {
            continue;
        }
        if item.hidden() {
            return Err(format!("layer {id} is hidden"));
        }
        items.push(item);
    }
    Ok(items)
}

/// Writes one ZIP entry for every preset on each selected layer. With no
/// selection, uses all visible layers that have presets on this page.
///
/// # Errors
/// Rejects empty batches, invalid or hidden targets, invalid sizes, failed
/// renders and occupied destinations.
pub fn save_presets(
    document: &Document,
    page: &str,
    ids: &[String],
    path: &Path,
) -> Result<(), String> {
    let drawing = Drawing::new(document, page)?;
    let items = preset_layers(&drawing.scene, ids)?;
    if items.is_empty() {
        return Err("no layers with export presets".into());
    }
    let mut batches = Vec::with_capacity(items.len());
    for item in items {
        let area = super::object_bounds(&drawing.scene, item);
        let presets = &item.layer.exports;
        for (index, preset) in presets.iter().enumerate() {
            preset
                .validate()
                .and_then(|()| preset.size.dimensions(area))
                .map_err(|why| format!("export {} on layer {}: {why}", index + 1, item.layer.id))?;
        }
        batches.push(Batch {
            item,
            area,
            presets,
        });
    }
    archive(path, &drawing, batches)
}

struct Batch<'a> {
    item: &'a Item,
    area: Bounds,
    presets: &'a [Preset],
}

fn archive<'a>(
    path: &Path,
    drawing: &Drawing<'_>,
    batches: impl IntoIterator<Item = Batch<'a>>,
) -> Result<(), String> {
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
    {
        return Err("expected .zip for separate files".into());
    }
    write_new(path, |file| {
        let mut archive = ZipWriter::new(file);
        let mut names = ArchiveNames::default();
        for Batch {
            item,
            area,
            presets,
        } in batches
        {
            for preset in presets {
                let name = names.reserve(&item.layer.name, preset);
                let data = drawing
                    .svg(area, preset.size, &[item], preset.format)
                    .and_then(|svg| encode(preset.format, svg, preset.quality))
                    .map_err(|why| format!("exporting {name}: {why}"))?;
                archive
                    .start_file(&name, SimpleFileOptions::default())
                    .map_err(|e| format!("creating {name} in ZIP: {e}"))?;
                archive
                    .write_all(&data)
                    .map_err(|e| format!("writing {name} to ZIP: {e}"))?;
            }
        }
        archive
            .finish()
            .map_err(|e| format!("finishing ZIP: {e}"))?;
        Ok(())
    })
}

/// Assigns the same collision-free filenames in the export dialog and archive.
#[derive(Default)]
pub struct ArchiveNames(HashMap<String, usize>);

impl ArchiveNames {
    /// Reserve an entry for a validated preset, in the order of the archive.
    pub fn reserve(&mut self, layer: &str, preset: &Preset) -> String {
        let names = &mut self.0;
        let suffix = &preset.suffix;
        let format = preset.format;
        let clean = layer.replace(unsafe_filename_char, "_");
        let mut stem = clean[..clean.floor_char_boundary(180)]
            .trim_matches([' ', '.'])
            .to_owned();
        if stem.is_empty() {
            stem.push_str("Layer");
        }
        let device = format!("{stem}{suffix}")
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let port = device
            .strip_prefix("COM")
            .or_else(|| device.strip_prefix("LPT"));
        if matches!(
            device.as_str(),
            "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
        ) || port.is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        {
            stem.insert(0, '_');
        }
        let ext = format.extension();
        let name = format!("{stem}{suffix}.{ext}");
        let key = name.to_lowercase();
        let Some(mut count) = names.get(&key).copied() else {
            names.insert(key, 1);
            return name;
        };
        // Continue after the last issued suffix. A literal "Icon (2)" can still
        // occupy a candidate, so reserve generated names in the same table.
        loop {
            count += 1;
            let next = format!("{stem} ({count}){suffix}.{ext}");
            if let std::collections::hash_map::Entry::Vacant(slot) =
                names.entry(next.to_lowercase())
            {
                slot.insert(1);
                names.insert(key, count);
                return next;
            }
        }
    }
}

fn raster(svg: &str) -> Result<tiny_skia::Pixmap, String> {
    render_raster(svg, false)
}

fn raster_filter_scale(group: &usvg::Group) -> f32 {
    let mut limit = 1_f32;
    for filter in group.filters() {
        let Some(bounds) = group.abs_layer_bounding_box() else {
            continue;
        };
        let (sx, sy) = group.abs_transform().get_scale();
        let mut passes = 2.;
        let mut spread = 0.;
        for node in filter.nodes() {
            passes += 1.;
            if let filtra_types::Primitive::Morphology(op) = &node.primitive {
                spread += op.radius_x.mul_add(sx, op.radius_y * sy);
            }
        }
        limit = limit.min(filter_limit(
            bounds.width(),
            bounds.height(),
            passes,
            spread,
        ));
    }
    for node in group.children() {
        if let usvg::Node::Group(child) = node {
            limit = limit.min(raster_filter_scale(child));
        }
    }
    limit
}

pub(super) fn render_raster(svg: &str, preview: bool) -> Result<tiny_skia::Pixmap, String> {
    static FONTS: std::sync::LazyLock<usvg::FontdbResolver> = std::sync::LazyLock::new(|| {
        usvg::FontdbResolver::new(|| Arc::clone(crate::fonts::database()))
    });
    let resolvers = usvg::Resolvers {
        font: &*FONTS,
        ..usvg::Resolvers::default()
    };
    // Холст использует линейную фильтрацию. Бикубическая размывает даже неизменённую ось.
    let options = usvg::Options {
        image_rendering: usvg::ImageRendering::Smooth,
        ..usvg::Options::default()
    };
    let tree =
        usvg::Tree::from_str(svg, &options, &resolvers).map_err(|e| format!("render SVG: {e}"))?;
    let limit = raster_filter_scale(tree.root());
    if limit < 1. && !preview {
        return Err("filter exceeds rendering budget, reduce filter radius or output scale".into());
    }
    let frame = tree.size();
    let size = tiny_skia::Size::from_wh(
        (frame.width() * limit).max(1.),
        (frame.height() * limit).max(1.),
    )
    .ok_or("invalid output size")?
    .to_int_size();
    let transform = tiny_skia::Transform::from_scale(
        size.to_size().width() / frame.width(),
        size.to_size().height() / frame.height(),
    );
    let mut pixels =
        tiny_skia::Pixmap::new(size.width(), size.height()).ok_or("invalid output size")?;
    resvg::render(&tree, transform, &mut pixels.as_mut());
    Ok(pixels)
}

pub(super) fn png(svg: &str) -> Result<Vec<u8>, String> {
    raster(svg)?
        .encode_png()
        .map_err(|e| format!("encoding PNG: {e}"))
}

fn jpeg(pixels: &tiny_skia::Pixmap, quality: u8) -> Result<Vec<u8>, String> {
    // Pixmap channels already include alpha. Composite onto white before dropping alpha.
    let rgb: Vec<u8> = pixels
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let white = 255 - pixel.alpha();
            [
                pixel.red() + white,
                pixel.green() + white,
                pixel.blue() + white,
            ]
        })
        .collect();
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, quality)
        .encode(
            &rgb,
            pixels.width(),
            pixels.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|e| format!("encoding JPEG: {e}"))?;
    Ok(bytes)
}

fn webp(pixels: tiny_skia::Pixmap, quality: Option<u8>) -> Result<Vec<u8>, String> {
    let (width, height) = (pixels.width(), pixels.height());
    let rgba = pixels.take_demultiplied();
    if let Some(q) = quality {
        let config = webp_lossy::Config::new(f32::from(q));
        return webp_lossy::Encoder::new(config)
            .encode_rgba(width, height, &rgba)
            .map_err(|e| format!("encoding WebP: {e}"));
    }
    let mut bytes = Vec::new();
    WebPEncoder::new_lossless(&mut bytes)
        .encode(&rgba, width, height, ExtendedColorType::Rgba8)
        .map_err(|e| format!("encoding WebP: {e}"))?;
    Ok(bytes)
}

// A filter keeps its intermediate RGBA surfaces alive until the stack is merged.
// Bound both the number of pixels retained and the samples in the spread passes.
fn filter_limit(width: f32, height: f32, passes: f32, spread: f32) -> f32 {
    let pixels = width * height;
    let surfaces = (134_217_728. / (pixels * passes)).sqrt();
    let samples = (134_217_728. / (pixels * spread)).cbrt();
    surfaces.min(samples).min(8192. / width.max(height))
}

fn pdf_filter_scale(group: &svg2pdf::usvg::Group, oversampling: f32) -> Result<f32, String> {
    use svg2pdf::usvg::{Node, filter::Kind};
    let mut limit = f32::INFINITY;
    for filter in group.filters() {
        // svg2pdf allocates the filter surface in local units before the page
        // transform. A small PDF of a large board must not allocate the original.
        let bounds = group
            .layer_bounding_box()
            .transform(group.transform())
            .ok_or("invalid PDF filter bounds")?;
        let (sx, sy) = group.abs_transform().get_scale();
        let mut passes = 2.;
        let mut spread = 0.;
        for primitive in filter.primitives() {
            passes += 1.;
            if let Kind::Morphology(op) = primitive.kind() {
                spread += op.radius_x().get() + op.radius_y().get();
            }
        }
        let safe = filter_limit(bounds.width(), bounds.height(), passes, spread);
        limit = limit.min(safe).min(oversampling * sx.max(sy));
    }
    for node in group.children() {
        if let Node::Group(child) = node {
            limit = limit.min(pdf_filter_scale(child, oversampling)?);
        }
    }
    Ok(limit)
}

pub(super) fn pdf_source(
    svg: &str,
) -> Result<(svg2pdf::usvg::Tree, svg2pdf::ConversionOptions), String> {
    use std::sync::OnceLock;
    use svg2pdf::{ConversionOptions, usvg as pdf_svg};

    // svg2pdf uses an earlier fontdb. Reuse Etch's font sources, including profile fonts.
    static FONTS: OnceLock<Arc<pdf_svg::fontdb::Database>> = OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        use pdf_svg::fontdb::{Database, Source};
        use usvg::fontdb::Source as Original;
        let mut db = Database::new();
        for face in crate::fonts::database()
            .faces()
            .filter(|face| face.index == 0)
        {
            let source = match &face.source {
                Original::File(path) => Source::File(path.clone()),
                Original::SharedFile(_, data) | Original::Binary(data) => {
                    Source::Binary(Arc::clone(data))
                }
            };
            db.load_font_source(source);
        }
        Arc::new(db)
    });
    let options = pdf_svg::Options {
        fontdb: Arc::clone(fonts),
        ..pdf_svg::Options::default()
    };
    let tree =
        pdf_svg::Tree::from_str(svg, &options).map_err(|e| format!("parsing SVG for PDF: {e}"))?;
    let mut conversion = ConversionOptions::default();
    let scale = pdf_filter_scale(tree.root(), conversion.raster_scale)?;
    if scale.is_finite() {
        conversion.raster_scale = scale;
    }
    Ok((tree, conversion))
}

fn pdf(svg: &str) -> Result<Vec<u8>, String> {
    let (tree, conversion) = pdf_source(svg)?;
    svg2pdf::to_pdf(&tree, conversion, svg2pdf::PageOptions::default())
        .map_err(|e| format!("encoding PDF: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_presets_share_an_archive_in_paint_and_preset_order_without_overwriting_names() {
        use etch_core::document::{Bounds, Kind, Layer, Page};
        use std::io::Read as _;
        let mut page = Page::new("one", "Icons");
        for (id, name) in [
            ("a", "Icon"),
            ("b", "Unmarked"),
            ("c", "icon"),
            ("d", "Hidden"),
        ] {
            let mut layer = Layer::new(
                id,
                name,
                Kind::Rectangle,
                Bounds::new(0., 0., 20., 10.),
                "#aa3344",
            );
            layer.exports = match id {
                "a" => serde_json::from_value(serde_json::json!([
                    {"format":"png","size":{"width":80},"suffix":"-x"},
                    {"format":"png","size":{"exact":[8,9]},"suffix":"-x"},
                    {"format":"jpeg","quality":82},
                    {"format":"webp","quality":75},
                    {"format":"pdf"}
                ]))
                .expect("multiple settings"),
                "b" => vec![],
                _ => serde_json::from_value(serde_json::json!([
                    {"format":"png","suffix":"-x"},
                    {"format":"svg","size":{"height":30},"suffix":"-свет"}
                ]))
                .expect("simple settings"),
            };
            layer.hidden = id == "d";
            page.layers.push(Arc::new(layer));
        }
        let doc = Document::new("test", "Icons", vec![page]);
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("assets.zip");
        save_presets(&doc, "one", &[], &path).expect("page settings");
        let bytes = std::fs::read(&path).expect("ZIP");
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).expect("archive");
        assert_eq!(archive.len(), 7);
        for (index, expected) in [
            "Icon-x.png",
            "Icon (2)-x.png",
            "Icon.jpg",
            "Icon.webp",
            "Icon.pdf",
            "icon (3)-x.png",
            "icon-свет.svg",
        ]
        .into_iter()
        .enumerate()
        {
            let mut input = archive.by_index(index).expect("entry");
            assert_eq!(input.name().expect("name"), expected);
            let mut data = vec![];
            input.read_to_end(&mut data).expect("content");
            match index {
                2 => assert!(data.starts_with(&[255, 216])),
                3 => assert_eq!(&data[8..12], b"WEBP"),
                4 => assert!(data.starts_with(b"%PDF-")),
                6 => assert!(
                    String::from_utf8(data)
                        .expect("svg")
                        .contains("width=\"60\" height=\"30\"")
                ),
                _ => {
                    let raster = tiny_skia::Pixmap::decode_png(&data).expect("png");
                    let size = match index {
                        0 => (80, 40),
                        1 => (8, 9),
                        _ => (20, 10),
                    };
                    assert_eq!((raster.width(), raster.height()), size);
                }
            }
        }
        assert!(save_presets(&doc, "one", &["c".into()], &path).is_err());
        assert_eq!(std::fs::read(&path).expect("preserved"), bytes);
        let selection = dir.path().join("selection.zip");
        save_presets(&doc, "one", &["b".into(), "c".into()], &selection).expect("only marked");
        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(&selection).expect("zip")).expect("read");
        assert_eq!(archive.len(), 2);
        assert!(archive.by_name("icon-x.png").is_ok());
    }

    #[test]
    fn saved_presets_reject_empty_or_incomplete_batches_without_publishing_any_files() {
        use etch_core::edit::Operation;
        let edit: Operation = serde_json::from_value(serde_json::json!({
            "op":"set","id":"a","fields":{"exports":[
                {"format":"png","size":{"width":128}},
                {"format":"png","size":{"scale":1_000_000.0}}
            ]}
        }))
        .expect("scale is independent of geometry");
        let doc = Document::starter().apply(&[edit]).expect("marked").document;
        let page = &doc.pages[1].id;
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("assets.zip");
        for (ids, reason) in [
            (vec!["board".to_owned()], "no layers with export presets"),
            (vec!["missing".to_owned()], "missing layer"),
            (vec!["a".to_owned()], "export 2 on layer a"),
        ] {
            let error = save_presets(&doc, page, &ids, &path).expect_err("no archive");
            assert!(error.contains(reason), "{error}");
            assert_eq!(
                std::fs::read_dir(dir.path()).expect("read folder").count(),
                0
            );
        }
        let blank = Document::starter();
        let error = save_presets(&blank, page, &[], &path).expect_err("no presets");
        assert!(error.contains("no layers with export presets"), "{error}");
        assert!(!path.exists());
    }

    #[test]
    fn numbered_archive_names_reserve_existing_and_generated_names_after_normalisation() {
        use etch_core::document::{Bounds, Kind, Layer, Page};
        let mut page = Page::new("one", "Icons");
        let mut ids = Vec::new();
        for name in ["Icon", "icon (2)", "icon", "Icon", "Icon (3)", "ICON (2)"] {
            let id = format!("asset-{}", ids.len());
            page.layers.push(Arc::new(Layer::new(
                &id,
                name,
                Kind::Rectangle,
                Bounds::new(0., 0., 16., 16.),
                "#FFFFFF",
            )));
            ids.push(id);
        }
        let doc = Document::new("test", "Icons", vec![page]);
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("assets.zip");
        Export {
            page: "one",
            layers: &ids,
            size: super::super::Size::Scale(2.),
        }
        .save_zip(&doc, &path, Format::Svg, None, "@2x")
        .expect("archive");
        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(&path).expect("zip")).expect("read");
        for (index, expected) in [
            "Icon@2x.svg",
            "icon (2)@2x.svg",
            "icon (3)@2x.svg",
            "Icon (4)@2x.svg",
            "Icon (3) (2)@2x.svg",
            "ICON (2) (2)@2x.svg",
        ]
        .into_iter()
        .enumerate()
        {
            let file = archive.by_index(index).expect("entry");
            assert_eq!(file.name().expect("filename"), expected);
        }
    }

    /// У штатного Papyrus в macOS нет кириллицы. Раньше она становилась курсивом даже в прямом начертании.
    #[cfg(target_os = "macos")]
    #[test]
    fn cyrillic_missing_from_a_latin_face_uses_the_same_regular_glyphs_in_png_pdf_and_layout() {
        use etch_core::document::{Layer, Page};
        use etch_core::text::Typesetter;
        let source = ["Papyrus", "Futura", "Zapfino"]
            .into_iter()
            .find(|f| crate::fonts::available(f))
            .expect("Latin family");
        let replacement = ["Noto Sans", "Segoe UI", "Arial", "Helvetica"]
            .into_iter()
            .find(|family| crate::fonts::available(family))
            .expect("Cyrillic family");
        let draw = |family: &str| {
            let kind=serde_json::from_value(serde_json::json!({
                "type":"text","text":"Цена","size":28,"line_height":1.25,"family":family,"weight":400,
                "options":{"growth":"auto_width"}
            })).expect("caption");
            let mut layer = Layer::new(
                "price",
                "Price",
                kind,
                Bounds::new(0., 0., 190., 44.),
                "#1972E2",
            );
            Typesetter::default()
                .measure_within(&mut layer)
                .expect("advance");
            let advance = layer.positioned_lines().expect("measured")[0].bounds.width;
            let mut page = Page::new("one", "Caption");
            page.layers.push(Arc::new(layer));
            let doc = Document::new("doc", "Document", vec![page]);
            let export = Export {
                page: "one",
                layers: &["price".into()],
                size: super::super::Size::default(),
            };
            let drawing = Drawing::new(&doc, "one").expect("visible layers");
            let svg = export.svg(&doc).expect("visible text");
            assert!(svg.contains(family), "{svg}");
            let raster = drawing.export(&export, Format::Png).expect("raster layout");
            let png = png(&raster).expect("image");
            let vector = drawing.export(&export, Format::Pdf).expect("print layout");
            let pdf = pdf(&vector).expect("print");
            let names = String::from_utf8_lossy(&pdf)
                .lines()
                .filter(|line| line.contains("/BaseFont"))
                .collect::<String>();
            assert_ne!(names, "");
            (advance, png, names)
        };
        let (width, rendered, fonts) = draw(source);
        let (reference, expected, actual) = draw(replacement);
        assert!(
            rendered == expected,
            "unexpected substitute in raster output"
        );
        assert_eq!(fonts, actual);
        assert!((width - reference).abs() < 0.01, "{width}, {reference}");
    }

    /// В смешанной подписи замена покрывает целую русскую графему, но соседние цифры сохраняют исходный курсив.
    #[cfg(target_os = "macos")]
    #[test]
    fn exporting_a_mixed_italic_caption_only_substitutes_the_missing_cyrillic_word() {
        use etch_core::document::{Layer, Page};
        let primary = ["Futura", "Zapfino"]
            .into_iter()
            .find(|f| crate::fonts::available(f))
            .expect("Latin italic");
        let replacement = crate::fonts::fallback_family().expect("Cyrillic family");
        let kind = serde_json::from_value(serde_json::json!({
            "type":"text","text":"Е́жик 199","weight":700,"family":primary,"size":20,
            "options":{"italic":true},"ranges":[{"start":0,"end":5,"style":{"fill":"#1378FA"}}]
        }))
        .expect("caption");
        let mut page = Page::new("one", "Caption");
        page.layers.push(Arc::new(Layer::new(
            "price",
            "Price",
            kind,
            Bounds::new(0., 0., 240., 50.),
            "#111111",
        )));
        let doc = Document::new("doc", "Document", vec![page]);
        let export = Export {
            page: "one",
            layers: &["price".into()],
            size: super::super::Size::default(),
        };
        let svg = export.svg(&doc).expect("mixed");
        let tree = usvg::roxmltree::Document::parse(&svg).expect("xml");
        let word = tree
            .descendants()
            .find(|n| n.is_element() && n.text() == Some("Е́жик"))
            .expect("accented word");
        assert_eq!(word.attribute("font-family"), Some(replacement));
        assert_eq!(word.attribute("font-style"), Some("normal"));
        assert_eq!(word.attribute("font-weight"), Some("400"));
        assert_eq!(
            word.parent_element().and_then(|n| n.attribute("fill")),
            Some("#1378FA")
        );
        let digits = tree
            .descendants()
            .find(|n| n.is_element() && n.text() == Some(" 199"))
            .expect("price");
        assert_eq!(digits.attribute("font-style"), Some("italic"));
        assert_eq!(digits.attribute("font-weight"), Some("700"));
        assert!(
            digits
                .attribute("font-family")
                .is_some_and(|s| s.starts_with(primary))
        );
        let original = doc
            .layer("price")
            .expect("price")
            .text_style()
            .expect("source");
        assert_eq!(
            (original.family, original.weight, original.italic),
            (primary, 700, true)
        );
    }

    /// В экспорте видны и верхняя, и нижняя строка, даже если исходная рамка ниже текста.
    #[test]
    fn fixed_text_overflow_is_visible_in_svg_png_and_pdf_but_respects_the_parent_clip() {
        use etch_core::document::{Kind, Layer, Page};
        let kind = serde_json::from_value(serde_json::json!({
            "type":"text","text":"Заказ\nДрузья","size":20,"line_height":1.5,
            "options":{"align":"right","growth":"fixed"},
            "ranges":[{"start":6,"end":12,"style":{"fill":"#0000FF"}}]
        }))
        .expect("caption");
        let text = Layer::new(
            "label",
            "Caption",
            kind,
            Bounds::new(0., 0., 170., 30.),
            "#FF0000",
        );
        let mut page = Page::new("one", "Caption");
        page.layers.push(Arc::new(Layer::new(
            "card",
            "Card",
            Kind::Board {
                children: vec![Arc::new(text)],
            },
            Bounds::new(32., 40., 200., 30.),
            "#FFFFFF",
        )));
        let doc = Document::new("doc", "Document", vec![page]);
        let render = |layer: &str| {
            let layers = [layer.to_string()];
            let export = Export {
                page: "one",
                layers: &layers,
                size: super::super::Size::default(),
            };
            let drawing = Drawing::new(&doc, "one").expect("visible layers");
            let svg = export.svg(&doc).expect("svg");
            let pixels = drawing.export(&export, Format::Png).expect("raster layout");
            let bitmap = tiny_skia::Pixmap::decode_png(&png(&pixels).expect("png")).expect("image");
            let vector = drawing.export(&export, Format::Pdf).expect("print layout");
            let pdf = pdf(&vector).expect("pdf");
            (svg, bitmap, pdf)
        };
        let blue = |p: &tiny_skia::PremultipliedColorU8| p.blue() > 90 && p.red() < 50;
        let (svg, png, pdf) = render("label");
        assert!(svg.contains("Друзья"));
        assert_eq!(png.height(), 60, "{svg}");
        assert!(png.pixels().iter().any(blue));
        assert!(png.pixels().iter().any(|p| p.red() > 90 && p.blue() < 50));
        assert!(String::from_utf8_lossy(&pdf).contains(&format!(
            "/MediaBox [0 0 {} {}]",
            png.width(),
            png.height()
        )));
        let (_, board, _) = render("card");
        assert_eq!(board.height(), 30);
        assert!(board.pixels().iter().all(|p| !blue(p)));
    }

    #[test]
    fn vertical_alignment_moves_both_svg_baselines_without_hiding_fixed_overflow_in_png() {
        use etch_core::document::{Kind, Layer, Page};
        let draw = |align: &str, height: f32| {
            let kind: Kind = serde_json::from_value(serde_json::json!({
                "type":"text","text":"АБ\nВГ","size":24,"line_height":1.5,
                "options":{"vertical_align":align},
                "ranges":[
                    {"start":1,"end":2,"style":{"size":32,"weight":700}},
                    {"start":3,"end":5,"style":{"fill":"#0000FF"}}
                ]
            }))
            .expect("text");
            let mut page = Page::new("one", "Caption");
            page.layers.push(Arc::new(Layer::new(
                "label",
                "Label",
                kind,
                Bounds::new(0., 0., 240., height),
                "#FF0000",
            )));
            let doc = Document::new("doc", "Title", vec![page]);
            let svg = Export {
                page: "one",
                layers: &["label".into()],
                size: super::super::Size::default(),
            }
            .svg(&doc)
            .expect("svg");
            let tree = usvg::roxmltree::Document::parse(&svg).expect("open SVG");
            let positions = tree
                .descendants()
                .filter(|n| n.has_tag_name("text"))
                .map(|n| {
                    n.attribute("y")
                        .expect("baseline")
                        .parse::<f32>()
                        .expect("number")
                })
                .collect::<Vec<_>>();
            assert_eq!(positions.len(), 2, "{svg}");
            let raster = tiny_skia::Pixmap::decode_png(&png(&svg).expect("PNG")).expect("image");
            let row = |red: bool| {
                (0..raster.height()).find(|&y| {
                    (0..raster.width()).any(|x| {
                        let pixel = raster.pixel(x, y).expect("pixel");
                        pixel.alpha() > 64
                            && if red {
                                pixel.red() > pixel.blue()
                            } else {
                                pixel.blue() > pixel.red()
                            }
                    })
                })
            };
            (positions, row(true), row(false))
        };
        let (top, red, blue) = draw("top", 164.);
        for (alignment, offset) in [("center", 40_u16), ("bottom", 80)] {
            let (lines, first, second) = draw(alignment, 164.);
            for (value, reference) in lines.iter().zip(&top) {
                assert!((*value - *reference - f32::from(offset)).abs() < 0.001);
            }
            assert_eq!(first, Some(red.expect("first row") + u32::from(offset)));
            assert_eq!(second, Some(blue.expect("second row") + u32::from(offset)));
        }
        let (_, first, last) = draw("bottom", 36.);
        assert!(first.expect("above frame") < last.expect("inside frame"));
    }

    #[test]
    fn vertical_alignment_matches_on_a_plain_page_before_and_after_measurement() {
        use etch_core::document::{Layer, Page};
        let kind = serde_json::from_value(serde_json::json!({
            "type":"text","text":"АБ\nВГ","size":24,"line_height":1.5,
            "options":{"vertical_align":"bottom","align":"right"},
            "ranges":[{"start":1,"end":2,"style":{"size":32,"weight":700}}]
        }))
        .expect("text");
        let mut page = Page::new("one", "Caption");
        let frame = Bounds::new(0., 0., 240., 164.);
        page.layers.push(Arc::new(Layer::new(
            "label", "Label", kind, frame, "#000000",
        )));
        let doc = Document::new("doc", "Title", vec![page]);
        let region = super::super::Region {
            document: "doc".into(),
            page: "one".into(),
            layer: None,
            bounds: Some(frame),
            scale: None,
        };
        let expected = region.png(&doc).expect("projected");
        let plain = region
            .png_with_scene(&doc, |page| Ok(Arc::new(Scene::new(page))))
            .expect("unmeasured page");
        assert!(
            plain == expected,
            "unmeasured text changed its baseline or advance"
        );
    }

    #[test]
    fn underline_and_strike_draw_on_the_correct_fragments_and_leave_the_middle_clear() {
        use etch_core::{
            document::{Bounds, Page},
            edit::Operation,
            text::PositionedLine,
        };
        let edit: Operation = serde_json::from_value(serde_json::json!({
            "op":"set", "id":"print-a", "fields":{
                "text":"IIIIIIIIIIII","size":36,"weight":400,"fill":"#050505",
                "text_options":{"decoration":"underline"},
                "ranges":[
                    {"start":4,"end":8,"style":{"decoration":"none"}},
                    {"start":8,"end":12,"style":{"decoration":"strikethrough"}}
                ]
            }
        }))
        .expect("line decoration");
        let doc = Document::starter()
            .apply(&[edit])
            .expect("formatted")
            .document;
        let mut layer = doc.layer("print-a").expect("label").clone();
        layer.bounds = Bounds::new(0., 0., 270., 70.);
        layer.remember_lines(
            [5., 95., 185.]
                .into_iter()
                .map(|x| PositionedLine {
                    text: "IIII".into(),
                    bounds: Bounds::new(x, 56., 70., 45.),
                })
                .collect(),
        );
        let mut page = Page::new("one", "Title");
        page.layers.push(Arc::new(layer));
        let doc = Document::new("doc", "Title", vec![page]);
        let svg = Export {
            page: "one",
            layers: &["print-a".into()],
            size: super::super::Size::Scale(1.),
        }
        .svg(&doc)
        .expect("selection");
        let raster = tiny_skia::Pixmap::decode_png(&png(&svg).expect("PNG")).expect("image");
        let line = |left| {
            (0..raster.height()).find(|&y| {
                let mut width = 0;
                (left..left + 90).any(|x| {
                    if raster.pixel(x, y).expect("inside").alpha() >= 64 {
                        width += 1;
                    } else {
                        width = 0;
                    }
                    width >= 25
                })
            })
        };
        let underline = line(0).expect("underline");
        assert_eq!(line(90), None, "{svg}");
        let strike = line(180).expect("strike");
        assert!(strike < underline, "{svg}");
        let bytes = pdf(&svg).expect("PDF");
        let content = String::from_utf8_lossy(&bytes);
        assert!(content.contains("/Font") && !content.contains("/Subtype /Image"));
    }

    #[test]
    fn inline_font_and_fill_runs_survive_svg_raster_and_vector_pdf_export() {
        use etch_core::{
            document::{Bounds, Page},
            edit::Operation,
        };
        let edit: Operation = serde_json::from_value(serde_json::json!({"op":"set","id":"print-a",
        "fields":{"text":"ммММ\n&<>","fill":"#FF0000","size":26,"weight":400,"ranges":[
            {"start":2,"end":4,"style":{"size":37,"weight":700,
            "italic":true,"family":"Unavailable & face","decoration":"underline",
            "fill":"#0000FF","fill_opacity":0.5}},
            {"start":5,"end":8,"style":{"fill":"#00FF00"}}
        ]}}))
        .expect("inline styles");
        let doc = Document::starter()
            .apply(&[edit])
            .expect("formatted")
            .document;
        let mut layer = doc.layer("print-a").expect("label").clone();
        layer.bounds = Bounds::new(0., 0., 240., 140.);
        let mut page = Page::new("one", "Title");
        page.layers.push(Arc::new(layer));
        let doc = Document::new("doc", "Title", vec![page]);
        let svg = Export {
            page: "one",
            layers: &["print-a".into()],
            size: super::super::Size::Scale(1.),
        }
        .svg(&doc)
        .expect("selection");
        for expected in [
            r#"font-weight="700""#,
            r#"font-size="37""#,
            r#"font-style="italic""#,
            r#"text-decoration="underline""#,
            r#"fill-opacity="0.5""#,
            "Unavailable &amp; face",
            "&amp;&lt;&gt;",
        ] {
            assert!(svg.contains(expected), "{expected} missing from {svg}");
        }
        let raster = tiny_skia::Pixmap::decode_png(&png(&svg).expect("PNG")).expect("image");
        assert!(
            raster
                .pixels()
                .iter()
                .any(|p| p.red() > 200 && p.blue() < 10)
        );
        assert!(
            raster
                .pixels()
                .iter()
                .any(|p| p.blue() >= 112 && p.red() < 10 && p.alpha() <= 130)
        );
        assert!(
            raster
                .pixels()
                .iter()
                .any(|p| p.green() > 200 && p.red() < 10)
        );
        let bytes = pdf(&svg).expect("PDF");
        let content = String::from_utf8_lossy(&bytes);
        assert!(content.contains("/Font") && !content.contains("/Subtype /Image"));
    }

    #[test]
    fn a_tiny_export_cannot_request_an_arbitrarily_large_filter_surface() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32">
            <defs><filter id="huge" filterUnits="userSpaceOnUse" x="0" y="0" width="100000" height="100000">
                <feGaussianBlur stdDeviation="1"/>
            </filter></defs>
            <g filter="url(#huge)"><rect width="30" height="30" fill="red"/></g>
        </svg>"#;
        let error = png(svg).expect_err("oversized filter");
        assert!(error.contains("filter"), "{error}");
    }

    #[test]
    fn pdf_scales_filtered_groups_to_the_requested_page_not_the_design_units() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20" viewBox="0 0 200 100">
            <defs><filter id="soft" filterUnits="userSpaceOnUse" x="0" y="0" width="100" height="100">
                <feGaussianBlur stdDeviation="1"/>
            </filter></defs>
            <g filter="url(#soft)"><rect x="10" y="10" width="80" height="80" fill="red"/></g>
            <circle cx="150" cy="50" r="25" fill="blue"/>
        </svg>"#;
        let bytes = pdf(svg).expect("filtered PDF");
        let content = String::from_utf8_lossy(&bytes);
        assert!(content.contains("/MediaBox [0 0 40 20]"));
        assert!(content.contains("/Subtype /Image"));
        assert!(content.contains("/Width 30") && content.contains("/Height 30"));
        assert!(!content.contains("/Width 150"));
    }
}
