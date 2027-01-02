use std::{fmt::Write as _, path::Path, sync::Arc};

use etch_core::{
    document::{Bounds, Document, Kind, Page},
    scene::{Item, Scene},
};
use schemars::JsonSchema;
use serde::Deserialize;

mod book;
mod effects;
mod fills;
mod output;
mod strokes;
mod typography;
pub use book::board_ids;
pub use effects::{EffectPreview, effect_preview};
pub use etch_core::exports::{Format, Size};
pub use output::{ArchiveNames, preset_layers, save_presets};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Region {
    pub document: String,
    pub page: String,
    pub layer: Option<String>,
    pub bounds: Option<Bounds>,
    pub scale: Option<f32>,
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A page or an isolated selection of layers and their descendants.
pub struct Export<'a> {
    pub page: &'a str,
    pub layers: &'a [String],
    pub size: Size,
}

fn raster_pixels(svg: &str) -> Result<([usize; 2], Vec<u8>), String> {
    let pixels = output::render_raster(svg, false)?;
    let size = [pixels.width() as usize, pixels.height() as usize];
    Ok((size, pixels.take_demultiplied()))
}

fn page_bounds(scene: &Scene) -> Bounds {
    scene
        .items
        .iter()
        .filter_map(|item| item.visible_bounds)
        .reduce(Bounds::union)
        .unwrap_or(Bounds::new(0.0, 0.0, 800.0, 600.0))
}

impl Export<'_> {
    fn roots<'a>(&self, scene: &'a Scene) -> Result<Vec<&'a Item>, String> {
        let mut indices = self
            .layers
            .iter()
            .map(|id| {
                scene
                    .index_of(id)
                    .ok_or_else(|| format!("missing layer {id}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        indices.sort_unstable();
        indices.dedup();
        let mut roots = Vec::new();
        for &index in &indices {
            let item = &scene.items[index];
            let mut parents = std::iter::successors(item.parent, |&i| scene.items[i].parent);
            if parents.any(|i| indices.binary_search(&i).is_ok()) {
                continue;
            }
            if item.layer.hidden {
                return Err(format!("layer {} is hidden", item.layer.id));
            }
            roots.push(item);
        }
        Ok(roots)
    }

    /// # Errors
    /// Rejects missing or hidden layers and sizes outside the pixel limits.
    pub fn dimensions(&self, scene: &Scene) -> Result<[u16; 2], String> {
        let area = if let [id] = self.layers {
            let item = scene.get(id).ok_or("missing layer")?;
            if item.layer.hidden {
                return Err("hidden layer".into());
            }
            object_bounds(scene, item)
        } else {
            selection_bounds(scene, &self.roots(scene)?)
        };
        self.size.dimensions(area)
    }

    /// # Errors
    /// Returns selection, layout or rendering errors.
    pub fn svg(&self, document: &Document) -> Result<String, String> {
        Drawing::new(document, self.page)?.export(self, Format::Svg)
    }

    /// Возвращает размер и RGBA-пиксели изолированного выделения для системного буфера.
    ///
    /// # Errors
    /// Возвращает ошибку для недопустимой области, проекции или растеризации.
    pub fn rgba_with_scene(
        &self,
        document: &Document,
        project: impl FnOnce(&Page) -> Result<Arc<Scene>, String>,
    ) -> Result<([usize; 2], Vec<u8>), String> {
        let drawing = Drawing::projected(document, self.page, project)?;
        raster_pixels(&drawing.export(self, Format::Png)?)
    }

    /// Экспортирует выделение без фона и соседей через проекцию нужной ревизии.
    ///
    /// # Errors
    /// Возвращает ошибку проекции, выбора слоёв или кодирования.
    pub fn render_with_scene(
        &self,
        document: &Document,
        format: Format,
        project: impl FnOnce(&Page) -> Result<Arc<Scene>, String>,
    ) -> Result<Vec<u8>, String> {
        let drawing = Drawing::projected(document, self.page, project)?;
        output::encode(format, drawing.export(self, format)?, None)
    }

    /// # Errors
    /// Rejects invalid settings, failed renders and occupied destinations.
    pub fn save(
        &self,
        document: &Document,
        path: &Path,
        quality: Option<u8>,
    ) -> Result<(), String> {
        let format = Format::from_path(path)?;
        let svg = Drawing::new(document, self.page)?.export(self, format)?;
        output::save(path, svg, quality)
    }
}

// Resolve and validate the whole batch before allocating the first raster or PDF page.
fn targets<'a>(
    scene: &'a Scene,
    ids: &[String],
    size: Size,
) -> Result<Vec<(&'a Item, Bounds)>, String> {
    let mut targets = Vec::with_capacity(ids.len());
    for id in ids {
        let item = scene.get(id).ok_or_else(|| format!("missing layer {id}"))?;
        if item.layer.hidden {
            return Err(format!("layer {id} is hidden"));
        }
        let area = object_bounds(scene, item);
        size.dimensions(area)
            .map_err(|why| format!("layer {id}: {why}"))?;
        targets.push((item, area));
    }
    Ok(targets)
}

fn object_bounds(scene: &Scene, item: &Item) -> Bounds {
    let bounds = item.paint_extent();
    if item.layer.combination.is_plain()
        && let Kind::Group { children } = &item.layer.kind
    {
        return children
            .iter()
            .filter(|child| !child.hidden)
            .filter_map(|child| scene.get(&child.id))
            .map(|child| object_bounds(scene, child))
            .fold(bounds, Bounds::union);
    }
    bounds
}

fn selection_bounds(scene: &Scene, roots: &[&Item]) -> Bounds {
    roots
        .iter()
        .map(|item| object_bounds(scene, item))
        .reduce(Bounds::union)
        .unwrap_or_else(|| page_bounds(scene))
}

impl Region {
    /// Saves an isolated layer, or the requested area of the canvas.
    ///
    /// # Errors
    /// Rejects invalid regions, occupied destinations and failed exports.
    pub fn save(&self, document: &Document, path: &Path) -> Result<(), String> {
        if let Some(layer) = &self.layer
            && self.bounds.is_none()
        {
            if self.document != document.id {
                return Err("unexpected document".into());
            }
            return Export {
                page: &self.page,
                layers: std::slice::from_ref(layer),
                size: Size::Scale(self.scale.unwrap_or(1.)),
            }
            .save(document, path, None);
        }
        let svg = self.render(document, Format::from_path(path)?)?;
        output::save(path, svg, None)
    }

    /// Returns the canvas within the requested bounds, including overlapping layers.
    ///
    /// # Errors
    /// Rejects missing regions and allocations outside the export limits.
    pub fn svg(&self, document: &Document) -> Result<String, String> {
        self.render(document, Format::Svg)
    }

    /// Проецирует текущую страницу с учётом формата результата.
    fn render(&self, document: &Document, format: Format) -> Result<String, String> {
        self.canvas(document, format, |page| {
            Scene::for_document(document, page).map(Arc::new)
        })
    }

    fn canvas(
        &self,
        document: &Document,
        format: Format,
        project: impl FnOnce(&Page) -> Result<Arc<Scene>, String>,
    ) -> Result<String, String> {
        if self.document != document.id {
            return Err("unexpected document".into());
        }
        let drawing = Drawing::projected(document, &self.page, project)?;
        let area = match (&self.layer, self.bounds) {
            (Some(_), Some(_)) => return Err("select either layer or bounds".into()),
            (Some(id), None) => drawing.scene.get(id).ok_or("missing layer")?.paint_extent(),
            (None, Some(bounds)) => bounds,
            (None, None) => page_bounds(&drawing.scene),
        };
        drawing.svg(area, Size::Scale(self.scale.unwrap_or(1.)), &[], format)
    }

    /// # Errors
    /// Returns region, rendering, or PNG encoding errors.
    pub fn png(&self, document: &Document) -> Result<Vec<u8>, String> {
        output::png(&self.render(document, Format::Png)?)
    }

    /// Возвращает размер и RGBA-пиксели холста с фоном страницы и перекрывающими слоями.
    /// Проекция должна соответствовать переданной версии документа.
    ///
    /// # Errors
    /// Возвращает ошибку для недопустимой области, проекции или растеризации.
    pub fn rgba_with_scene(
        &self,
        document: &Document,
        project: impl FnOnce(&Page) -> Result<Arc<Scene>, String>,
    ) -> Result<([usize; 2], Vec<u8>), String> {
        let svg = self.canvas(document, Format::Png, project)?;
        raster_pixels(&svg)
    }

    /// Renders the canvas with a reusable projection of the requested page.
    /// The caller must supply the scene for this exact document snapshot.
    ///
    /// # Errors
    /// Returns region, projection, rendering, or PNG encoding errors.
    pub fn png_with_scene(
        &self,
        document: &Document,
        project: impl FnOnce(&Page) -> Result<Arc<Scene>, String>,
    ) -> Result<Vec<u8>, String> {
        self.render_with_scene(document, Format::Png, project)
    }

    /// Возвращает область холста с фоном и перекрывающими слоями без записи на диск.
    ///
    /// # Errors
    /// Возвращает ошибку проекции, выбора области или кодирования.
    pub fn render_with_scene(
        &self,
        document: &Document,
        format: Format,
        project: impl FnOnce(&Page) -> Result<Arc<Scene>, String>,
    ) -> Result<Vec<u8>, String> {
        output::encode(format, self.canvas(document, format, project)?, None)
    }
}

struct Drawing<'a> {
    document: &'a Document,
    page: &'a Page,
    scene: Arc<Scene>,
}

impl<'a> Drawing<'a> {
    fn new(document: &'a Document, page: &str) -> Result<Self, String> {
        Self::projected(document, page, |p| {
            Scene::for_document(document, p).map(Arc::new)
        })
    }

    fn projected(
        document: &'a Document,
        page: &str,
        project: impl FnOnce(&Page) -> Result<Arc<Scene>, String>,
    ) -> Result<Self, String> {
        let page = document
            .pages
            .iter()
            .find(|p| p.id == page)
            .ok_or("missing page")?;
        Ok(Self {
            document,
            page,
            scene: project(page)?,
        })
    }

    fn export(&self, request: &Export<'_>, format: Format) -> Result<String, String> {
        let roots = request.roots(&self.scene)?;
        self.svg(
            selection_bounds(&self.scene, &roots),
            request.size,
            &roots,
            format,
        )
    }

    fn svg(
        &self,
        mut area: Bounds,
        size: Size,
        roots: &[&Item],
        format: Format,
    ) -> Result<String, String> {
        let dimensions = size.dimensions(area)?;
        let isolated;
        let scene = if roots.is_empty() {
            self.scene.as_ref()
        } else {
            // Project the resolved subtrees in page coordinates, without the
            // clipping and opacity of containers outside the selection.
            let mut page = Page::new("export", "Export");
            // У resvg точность сглаживания углов зависит от абсолютных координат.
            // Для растра задаём начало отсчёта так же, как в текстуре холста.
            let local = matches!(format, Format::Png | Format::Jpeg | Format::Webp);
            for item in roots {
                let mut layer = Arc::clone(&item.layer);
                if layer.export.hide_fill {
                    let board = Arc::make_mut(&mut layer);
                    board.fill_opacity = 0.;
                    board.additional_fills.clear();
                }
                if local || item.parent.is_some() {
                    let root = Arc::make_mut(&mut layer);
                    root.bounds = item.bounds;
                    if local {
                        root.bounds.x -= area.x;
                        root.bounds.y -= area.y;
                    }
                    root.transform = item.transform;
                }
                page.layers.push(layer);
            }
            if local {
                area.x = 0.;
                area.y = 0.;
            }
            isolated = Scene::new(&page);
            &isolated
        };
        let background = roots.is_empty().then_some(self.page.background.as_str());
        encode_svg(self.document, scene, area, dimensions, background, format)
    }
}

fn encode_svg(
    document: &Document,
    scene: &Scene,
    area: Bounds,
    [width, height]: [u16; 2],
    background: Option<&str>,
    format: Format,
) -> Result<String, String> {
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="{} {} {} {}" preserveAspectRatio="none">"#,
        area.x, area.y, area.width, area.height
    );
    if let Some(color) = background {
        write!(
            svg,
            r#"<rect x="{}" y="{}" width="{}" height="{}" fill="{color}"/>"#,
            area.x, area.y, area.width, area.height
        )
        .map_err(|e| e.to_string())?;
    }
    let mut artwork = Artwork {
        document,
        format,
        pixel: matches!(format, Format::Png | Format::Jpeg | Format::Webp).then(|| {
            [
                area.width / f32::from(width),
                area.height / f32::from(height),
            ]
        }),
        images: std::collections::HashSet::new(),
        fonts: etch_core::text::Typesetter::default(),
        index: 0,
    };
    artwork.paint(&mut svg, scene, area)?;
    svg.push_str("</svg>");
    Ok(svg)
}

struct Artwork<'a> {
    document: &'a Document,
    format: Format,
    pixel: Option<[f32; 2]>,
    images: std::collections::HashSet<String>,
    fonts: etch_core::text::Typesetter,
    index: usize,
}

impl Artwork<'_> {
    /// Отдельный ресурс SVG на одно видимое изображение, в том числе для общих обводок.
    fn embed(&mut self, svg: &mut String, asset: &str) -> Result<(), String> {
        if self.images.insert(asset.to_owned()) {
            let picture = self.document.images.get(asset).ok_or("missing image")?;
            svg.push_str("<defs>");
            embed_photo(svg, asset, picture).map_err(|e| e.to_string())?;
            svg.push_str("</defs>");
        }
        Ok(())
    }

    fn paint(&mut self, svg: &mut String, scene: &Scene, area: Bounds) -> Result<(), String> {
        let start = svg.len();
        let mut containers: Vec<strokes::Container<'_>> = Vec::new();
        for item in scene.visible(area) {
            if item.under_effect {
                continue;
            }
            if !containers.is_empty() {
                let z = scene
                    .index_of(&item.layer.id)
                    .ok_or("missing visible layer")?;
                strokes::Container::close_before(&mut containers, svg, scene, self.document, z)?;
            }
            let mut opacity = containers
                .last()
                .map_or(item.opacity, |container| container.opacity(item));
            // В растровом экспорте Penpot смешивает слой с фоном после округления альфы до байта.
            // Относительную непрозрачность дочернего слоя вычисляем до этого округления.
            if self.pixel.is_some() {
                opacity = etch_core::scene::raster_opacity(opacity);
            }
            let index = self.index;
            self.index += 1;
            let composite = item.layer.effects.active() && !item.layer.children().is_empty();
            if !composite && strokes::split(item) {
                containers.push(strokes::Container::open(svg, item, index, scene, opacity)?);
                opacity = 1.;
            }
            let backdrop =
                effects::backdrop(&svg[start..], containers.len(), item, index, opacity)?;
            let mask = item.layer.image_mask();
            if !matches!(self.format, Format::Svg) || mask.is_some() {
                for (asset, _) in mask.unwrap_or(&item.layer).fill_images() {
                    self.embed(svg, asset)?;
                }
            }
            if !composite {
                for (slot, line) in item.layer.visible_strokes().rev().enumerate() {
                    if let Some(ink) = &line.image {
                        self.embed(svg, &ink.asset)?;
                        let photo = self
                            .document
                            .images
                            .get(&ink.asset)
                            .ok_or("missing image")?;
                        strokes::image_pattern(svg, item.bounds, (index, slot), line, ink, photo)
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
            let clips = clip(svg, item, index, scene, self.document).map_err(|e| e.to_string())?;
            svg.push_str(&backdrop);
            let blend = item.layer.effects.blend;
            if !blend.normal() {
                write!(svg, r#"<g style="mix-blend-mode:{}">"#, blend.css())
                    .map_err(|e| e.to_string())?;
            }
            if composite {
                self.composite(svg, item, index, opacity)?;
            } else {
                append(svg, item, index, self, opacity).map_err(|e| e.to_string())?;
            }
            for _ in 0..clips + usize::from(!blend.normal()) {
                svg.push_str("</g>");
            }
        }
        strokes::Container::close_before(&mut containers, svg, scene, self.document, usize::MAX)
    }

    fn composite(
        &mut self,
        svg: &mut String,
        item: &Item,
        index: usize,
        opacity: f32,
    ) -> Result<(), String> {
        // Build the filter source before applying the container's own transform,
        // ancestor clips and opacity. Children's masks remain inside the filter.
        let mut layer = item.layer.as_ref().clone();
        layer.bounds = item.bounds;
        layer.transform = etch_core::transform::Transform::default();
        layer.opacity = 1.;
        layer.effects = etch_core::effects::Effects::default();
        let mut page = Page::new("source", "Filter source");
        page.layers.push(Arc::new(layer));
        let scene = Scene::new(&page);
        let filter = effects::filter(svg, item, index).map_err(|e| e.to_string())?;
        write!(svg, r#"<g opacity="{opacity}"{}{filter}>"#, matrix(item))
            .map_err(|e| e.to_string())?;
        self.paint(svg, &scene, item.layer.paint_bounds(item.bounds))?;
        svg.push_str("</g>");
        Ok(())
    }
}

fn matrix(item: &Item) -> String {
    if item.transform.is_identity() {
        return String::new();
    }
    let [xx, xy, yx, yy, tx, ty] = item.transform.matrix(item.bounds);
    format!(r#" transform="matrix({xx} {xy} {yx} {yy} {tx} {ty})""#)
}

/// Записывает исходные пиксели один раз. Размер и положение определяет использующая их группа.
fn embed_photo(
    svg: &mut String,
    asset: &str,
    picture: &etch_core::media::Raster,
) -> std::fmt::Result {
    write!(
        svg,
        r#"<image id="asset-{asset}" width="1" height="1" preserveAspectRatio="none" href="data:{};base64,{}"/>"#,
        picture.mime(),
        picture.encoded()
    )
}

/// Одинаково ограничивает фотографию в слое и в альфа-маске.
/// При подгонке по пропорциям края снимка могут выходить за область размещения.
fn image_use(
    svg: &mut String,
    document: &Document,
    inline: Option<&mut std::collections::HashSet<String>>,
    (asset, fit): (&str, etch_core::media::Fit),
    bounds: Bounds,
    opacity: f32,
    key: impl std::fmt::Display,
) -> std::fmt::Result {
    let picture = document.images.get(asset).ok_or(std::fmt::Error)?;
    let frame = picture.frame(bounds, fit);
    let slice = matches!(
        fit,
        etch_core::media::Fit::Window {
            keep_aspect_ratio: true,
            ..
        }
    );
    if slice {
        let Bounds {
            x,
            y,
            width,
            height,
        } = fit.destination(bounds);
        write!(
            svg,
            r#"<clipPath id="window-{key}"><rect x="{x}" y="{y}" width="{width}" height="{height}"/></clipPath><g clip-path="url(#window-{key})">"#
        )?;
    }
    if let Some(embedded) = inline {
        // Penpot воспринимает отдельный image внутри defs как ещё один слой в начале координат.
        // Первая заливка содержит исходник, последующие ссылаются только на его пиксели.
        let sizing = match fit {
            etch_core::media::Fit::Cover => r#" data-etch-fit="cover""#,
            etch_core::media::Fit::Contain => r#" data-etch-fit="contain""#,
            _ => "",
        };
        write!(
            svg,
            r#"<g fill="none" fill-opacity="1" opacity="{opacity}"{sizing} transform="translate({} {}) scale({} {})">"#,
            frame.x, frame.y, frame.width, frame.height
        )?;
        if embedded.insert(asset.to_owned()) {
            embed_photo(svg, asset, picture)?;
        } else {
            // При раскрытии use редактор наследует opacity группы второй раз без явного значения.
            write!(svg, r##"<use href="#asset-{asset}" opacity="1"/>"##)?;
        }
        svg.push_str("</g>");
    } else {
        write!(
            svg,
            r##"<use href="#asset-{asset}" opacity="{opacity}" transform="translate({} {}) scale({} {})"/>"##,
            frame.x, frame.y, frame.width, frame.height
        )?;
    }
    if slice {
        svg.push_str("</g>");
    }
    Ok(())
}

fn clip(
    svg: &mut String,
    item: &Item,
    index: impl std::fmt::Display,
    scene: &Scene,
    document: &Document,
) -> Result<usize, std::fmt::Error> {
    let mut groups = 0;
    let extent = item.paint_extent();
    for board in scene.clips(item) {
        let key = format!("clip{index}-{groups}");
        if board.layer.combination.is_mask() {
            let path = board.layer.path().ok_or(std::fmt::Error)?;
            if let Some(layer) = board.layer.image_mask()
                && let Kind::Image { asset, fit } = &layer.kind
            {
                let mask = scene.get(&layer.id).ok_or(std::fmt::Error)?;
                let Bounds {
                    x,
                    y,
                    width,
                    height,
                } = mask.extent();
                write!(
                    svg,
                    r#"<defs><mask id="alpha{key}" mask-type="alpha" maskUnits="userSpaceOnUse" x="{x}" y="{y}" width="{width}" height="{height}"><g{}>"#,
                    matrix(mask),
                )?;
                image_use(
                    svg,
                    document,
                    None,
                    (asset, *fit),
                    mask.bounds,
                    layer.opacity * layer.fill_opacity,
                    &key,
                )?;
                write!(svg, r#"</g></mask></defs><g mask="url(#alpha{key})">"#)?;
                groups += 1;
            }
            let data = path.placed(board.layer.path_bounds(board.bounds)).to_svg();
            write!(
                svg,
                r#"<clipPath id="{key}"><path d="{data}"{}/></clipPath><g clip-path="url(#{key})">"#,
                matrix(board)
            )?;
            groups += 1;
            continue;
        }
        if board.layer.radius == 0.
            && board.layer.radii.is_none()
            && board.transform.rotation % 90. == 0.
            && board.extent().intersect(extent) == Some(extent)
            && !item.layer.has_stroke()
        {
            continue;
        }
        write!(svg, r#"<clipPath id="{key}">"#)?;
        rectangle(svg, board, 0., &matrix(board))?;
        write!(svg, r#"</clipPath><g clip-path="url(#{key})">"#)?;
        groups += 1;
    }
    Ok(groups)
}

fn append(
    svg: &mut String,
    item: &Item,
    index: usize,
    artwork: &mut Artwork<'_>,
    opacity: f32,
) -> std::fmt::Result {
    let mut groups = 1;
    let layer = &item.layer;
    let fill = fills::paint(svg, item.bounds, index, &layer.fill, &layer.gradient)?;
    let filter = effects::filter(svg, item, index)?;
    let stack = if layer.has_stroke()
        && !strokes::split(item)
        && (matches!(
            layer.kind,
            Kind::Rectangle | Kind::Ellipse | Kind::Path { .. } | Kind::Board { .. }
        ) || layer.combination.is_boolean())
    {
        r#" data-etch-strokes="1""#
    } else {
        ""
    };
    write!(
        svg,
        r#"<g id="layer-{}" fill="{}" fill-opacity="{}" opacity="{opacity}"{}{filter}{stack}>"#,
        xml(&layer.id),
        fill,
        layer.fill_opacity,
        matrix(item)
    )?;
    if matches!(layer.kind, Kind::Text { .. }) {
        let contour = strokes::contour(item, index);
        if layer.text_overflow(item.bounds).is_none() {
            write!(svg, r#"<clipPath id="text{index}">"#)?;
            rectangle(svg, item, 0., &contour)?;
            write!(svg, r#"</clipPath><g clip-path="url(#text{index})">"#)?;
            groups += 1;
        } else if !contour.is_empty() {
            // Отдельная обводка старой рамки использует её контур и не обрезает сами буквы.
            svg.push_str("<defs>");
            rectangle(svg, item, 0., &contour)?;
            svg.push_str("</defs>");
        }
    }
    draw(svg, item, index, artwork)?;
    for _ in 0..groups {
        svg.push_str("</g>");
    }
    Ok(())
}

fn append_text(
    svg: &mut String,
    item: &Item,
    paint_runs: Option<usize>,
    artwork: &mut Artwork<'_>,
) -> std::fmt::Result {
    use etch_core::text::{Align, Decoration};
    let Kind::Text {
        options, ranges, ..
    } = &item.layer.kind
    else {
        return Ok(());
    };
    let Bounds { x, y, .. } = item.bounds;
    let style = item.layer.text_style().ok_or(std::fmt::Error)?;
    let decoration = if ranges.is_empty() {
        style.decoration
    } else {
        Decoration::None
    };
    if let Some(index) = paint_runs {
        for range in ranges.iter().filter(|r| !r.style.gradient.is_none()) {
            let _paint = fills::paint(
                svg,
                item.bounds,
                format_args!("span{index}-{}", range.start),
                &item.layer.fill,
                &range.style.gradient,
            )?;
        }
    }
    svg.push_str("<g");
    typography::attributes(svg, style, decoration)?;
    svg.push_str(r#" xml:space="preserve">"#);
    let mut cursor = etch_core::text::RunCursor::default();
    let lines = item.layer.layout_lines().map_err(|_| std::fmt::Error)?;
    let mut paragraph = 0;
    for line in lines.iter() {
        let (align, reading) = options.line_options(line, &mut paragraph);
        let rtl = reading.right_to_left(line.text.trim_start_matches('\n'));
        let native = rtl && matches!(artwork.format, Format::Svg);
        let direction = if native { r#" direction="rtl""# } else { "" };
        let (anchor, offset) = match align {
            Align::Left | Align::Justify => (if native { "end" } else { "start" }, 0.),
            Align::Center => ("middle", line.bounds.width / 2.),
            Align::Right => (if native { "start" } else { "end" }, line.bounds.width),
        };
        write!(
            svg,
            r#"<text x="{}" y="{}" text-anchor="{anchor}"{direction} dominant-baseline="ideographic" textLength="{}" lengthAdjust="spacingAndGlyphs">"#,
            x + line.bounds.x + offset,
            y + line.bounds.y,
            line.bounds.width,
        )?;
        // usvg задаёт абзацу направление LTR. Только для внутреннего преобразования
        // изолируем исходную строку в RTL, сохраняя текст в самостоятельном SVG без вставок.
        if rtl && !native {
            svg.push_str("&#x2067;");
        }
        typography::content(
            svg,
            &line.text,
            style,
            ranges,
            &mut cursor,
            paint_runs,
            &mut artwork.fonts,
        )?;
        if rtl && !native {
            svg.push_str("&#x2069;");
        }
        svg.push_str("</text>");
    }
    svg.push_str("</g>");
    Ok(())
}

fn rectangle(svg: &mut String, item: &Item, offset: f32, attrs: &str) -> std::fmt::Result {
    let bounds = item.bounds;
    if let Some([tl, tr, br, bl]) = item.layer.radii {
        let path = item.layer.corner_path(bounds, offset).to_svg();
        if offset == 0. {
            let Bounds {
                x,
                y,
                width,
                height,
            } = bounds;
            return write!(
                svg,
                r#"<path d="{path}" data-etch-corners="{x} {y} {width} {height} {tl} {tr} {br} {bl}"{attrs}/>"#
            );
        }
        return write!(svg, r#"<path d="{path}"{attrs}/>"#);
    }
    let radius = item.layer.corner_radii(bounds, offset)[0];
    write!(
        svg,
        r#"<rect x="{}" y="{}" width="{}" height="{}" rx="{radius}"{attrs}/>"#,
        bounds.x - offset,
        bounds.y - offset,
        offset.mul_add(2., bounds.width),
        offset.mul_add(2., bounds.height)
    )
}

fn draw(
    svg: &mut String,
    item: &Item,
    index: usize,
    artwork: &mut Artwork<'_>,
) -> std::fmt::Result {
    let layer = &item.layer;
    match &layer.kind {
        Kind::SvgDefinitions { .. } => svg.push_str("<defs/>"),
        Kind::Group { .. } => {
            if layer.combination.is_boolean()
                && let Some(path) = layer.path()
            {
                strokes::path(svg, item, index, path, artwork)?;
            }
        }
        Kind::Path { path } => strokes::path(svg, item, index, path, artwork)?,
        Kind::Rectangle | Kind::Board { .. } | Kind::Ellipse | Kind::Image { .. } => {
            let contour = strokes::contour(item, index);
            if let Some(pixel) = artwork.pixel
                && layer.inset_fill()
            {
                // Маска второй обводки использует исходные границы фигуры.
                if !contour.is_empty() {
                    svg.push_str("<defs>");
                    primitive(svg, item, 0., &contour)?;
                    svg.push_str("</defs>");
                }
                let path = layer.raster_fill_path(item.bounds, pixel);
                if !path.is_empty() {
                    fills::stack(svg, item, index, artwork, |out| {
                        write!(out, r#"<path d="{}"/>"#, path.to_svg())
                    })?;
                }
            } else {
                fills::stack(svg, item, index, artwork, |out| {
                    primitive(out, item, 0., &contour)
                })?;
            }
        }
        Kind::Text { .. } => {
            append_text(svg, item, Some(index), artwork)?;
            if layer.visible_strokes().any(|s| s.glyphs) {
                strokes::glyph_masks(svg, item, index, artwork)?;
            }
        }
    }
    if !matches!(layer.kind, Kind::Path { .. } | Kind::Group { .. }) && !strokes::split(item) {
        strokes::outline(svg, item, index)?;
    }
    Ok(())
}

fn primitive(svg: &mut String, item: &Item, offset: f32, attributes: &str) -> std::fmt::Result {
    let Bounds {
        x,
        y,
        width,
        height,
    } = item.bounds;
    if matches!(item.layer.kind, Kind::Ellipse) {
        write!(
            svg,
            r#"<ellipse cx="{}" cy="{}" rx="{}" ry="{}"{attributes}/>"#,
            x + width / 2.,
            y + height / 2.,
            width / 2. + offset,
            height / 2. + offset
        )
    } else {
        rectangle(svg, item, offset, attributes)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use etch_core::document::Layer;
    use resvg::tiny_skia;

    /// На краях 8-битной альфы проверяем смешивание со светлой и тёмной подложкой.
    #[test]
    fn raster_opacity_uses_byte_alpha_without_rounding_the_stored_or_vector_value() {
        let mut page = Page::new("one", "Swatches");
        for (index, (x, ink, opacity, paper)) in [
            (0., "#B1B2B5", 0.83, Some("#FFFFFF")),
            (8., "#B1B2B5", 0.83, Some("#202848")),
            (16., "#7F8081", 0.5, Some("#000000")),
            (24., "#B1B2B5", 0.83, None),
        ]
        .into_iter()
        .enumerate()
        {
            let frame = Bounds::new(x, 0., 8., 8.);
            if let Some(color) = paper {
                page.layers.push(Arc::new(Layer::new(
                    &format!("paper{index}"),
                    "Paper",
                    Kind::Rectangle,
                    frame,
                    color,
                )));
            }
            let mut plate = Layer::new(&format!("ink{index}"), "Ink", Kind::Rectangle, frame, ink);
            plate.opacity = opacity;
            page.layers.push(Arc::new(plate));
        }
        let doc = Document::new("doc", "Opacity", vec![page]);
        let request = Region {
            document: "doc".into(),
            page: "one".into(),
            layer: None,
            bounds: Some(Bounds::new(0., 0., 32., 8.)),
            scale: Some(1.),
        };
        let svg = request.svg(&doc).expect("vector");
        assert!(svg.contains(r#" opacity="0.83""#));
        let raster =
            tiny_skia::Pixmap::decode_png(&request.png(&doc).expect("PNG")).expect("image");
        for (x, expected) in [
            (4, [190, 191, 193, 255]),
            (12, [153, 155, 163, 255]),
            (20, [64, 64, 65, 255]),
            // Область холста сохраняет фон страницы.
            (28, [186, 187, 190, 255]),
        ] {
            let pixel = raster.pixel(x, 4).expect("swatch");
            assert_eq!(
                [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()],
                expected,
                "at {x}"
            );
        }
        let isolated = Export {
            page: "one",
            layers: &["ink3".into()],
            size: Size::Scale(1.),
        }
        .render_with_scene(&doc, Format::Png, |page| {
            Scene::for_document(&doc, page).map(Arc::new)
        })
        .expect("isolated");
        let tile = tiny_skia::Pixmap::decode_png(&isolated).expect("image");
        let pixel = tile.pixel(4, 4).expect("transparent paper");
        assert_eq!(
            [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()],
            [147, 148, 150, 212]
        );
        assert_eq!(
            doc.layer("ink0").expect("ink").opacity.to_bits(),
            0.83_f32.to_bits()
        );
    }

    #[test]
    fn isolated_arrows_have_complete_ink_bounds_and_consistent_svg_png_and_hit_testing() {
        let mut page = Page::new("one", "Arrows");
        let layer:Layer=serde_json::from_value(serde_json::json!({
            "id":"edge","name":"Arrow","kind":{"type":"path","path":{"d":"M0 10 H100","view_box":{"x":0,"y":0,"width":100,"height":20}}},
            "bounds":{"x":20,"y":20,"width":100,"height":20},"fill":"#778899","fill_opacity":0,
            "stroke":{"width":2,"color":"#EE5533","cap_start":"circle_marker","cap_end":"triangle_arrow"}
        })).expect("arrow");
        page.layers.push(Arc::new(layer));
        let doc = Document::new("ink", "Arrows", vec![page]);
        let export = Export {
            page: "one",
            layers: &["edge".into()],
            size: Size::Scale(1.),
        };
        let scene = Scene::for_document(&doc, &doc.pages[0]).expect("scene");
        assert_eq!(export.dimensions(&scene).expect("ink area"), [108, 16]);
        let svg = export.svg(&doc).expect("svg");
        assert!(!svg.contains("<image"));
        let png =
            tiny_skia::Pixmap::decode_png(&output::png(&svg).expect("raster")).expect("image");
        for (x, y, inside) in [
            (1_u16, 8_u16, true),
            (2, 2, false),
            (60, 7, true),
            (60, 5, false),
            (101, 13, true),
            (106, 12, false),
            (105, 8, true),
        ] {
            let pixel = png.pixel(x.into(), y.into()).expect("sample");
            let point = (f32::from(x) + 16.5, f32::from(y) + 22.5);
            assert_eq!(scene.hit(point).is_some(), inside, "{point:?}");
            assert_eq!(pixel.alpha() > 200, inside, "{point:?} {pixel:?}");
            if inside {
                assert_eq!(pixel.red(), 238);
            }
        }
        let translucent = doc.apply(&[
            serde_json::from_value(serde_json::json!({"op":"set","id":"edge","fields":{
                "stroke":{"width":2,"opacity":0.5,"cap_start":"circle_marker","cap_end":"triangle_arrow"}
            }})).expect("stroke")
        ]).expect("half opacity").document;
        let svg = export.svg(&translucent).expect("half-transparent arrow");
        let png =
            tiny_skia::Pixmap::decode_png(&output::png(&svg).expect("raster")).expect("image");
        for x in [2, 5, 65, 102, 105] {
            let alpha = png.pixel(x, 8).expect("sample").alpha();
            assert!(
                (127..=128).contains(&alpha),
                "stroke opacity at {x} was {alpha}"
            );
        }
    }

    #[test]
    fn both_simple_square_caps_use_scalable_vectors_and_round_caps_are_still_compatible() {
        for (settings, expected) in [
            (
                serde_json::json!({"width":4,"cap_start":"square","cap_end":"square"}),
                "square",
            ),
            (serde_json::json!({"width":4,"round":true}), "round"),
        ] {
            let mut page = Page::new("one", "Lines");
            let layer:Layer=serde_json::from_value(serde_json::json!({
                "id":"line","name":"Line","kind":{"type":"path","path":{"d":"M0 10 H100","view_box":{"x":0,"y":0,"width":100,"height":20}}},
                "bounds":{"x":20,"y":20,"width":100,"height":20},"fill":"#887766","fill_opacity":0,"stroke":settings
            })).expect("line");
            page.layers.push(Arc::new(layer));
            let doc = Document::new("ink", "Line", vec![page]);
            let export = Export {
                page: "one",
                layers: &["line".into()],
                size: Size::Scale(1.),
            };
            let svg = export.svg(&doc).expect("svg");
            assert!(
                svg.contains(&format!("stroke-linecap=\"{expected}\"")),
                "{svg}"
            );
            let png =
                tiny_skia::Pixmap::decode_png(&output::png(&svg).expect("raster")).expect("image");
            assert_eq!((png.width(), png.height()), (104, 4));
            assert_eq!(
                png.pixel(0, 0).expect("tip").alpha() == 255,
                expected == "square"
            );
        }
    }

    #[test]
    fn paint_boundaries_do_not_turn_parts_of_words_into_capitals() {
        let doc = Document::starter()
            .apply(&[serde_json::from_value(serde_json::json!({
                "op":"set","id":"print-a",
                "fields":{"text":"снова мы","width":200,"height":120,"size":22,
                    "text_options":{"case":"capitalize"},
                    "ranges":[{"start":2,"end":7,"style":{"fill":"#FD4C8A"}}]}
            }))
            .expect("set")])
            .expect("formatted")
            .document;
        let svg = Export {
            page: "posters",
            layers: &["print-a".into()],
            size: Size::Scale(1.),
        }
        .svg(&doc)
        .expect("selection");
        assert!(
            svg.contains(">Сн</tspan>")
                && svg.contains(">ова М</tspan>")
                && svg.contains(">ы</tspan>"),
            "{svg}"
        );
    }

    #[test]
    fn stacked_fills_share_one_contour_one_stroke_and_one_layer_opacity_in_svg_and_png() {
        use etch_core::gradient::{Fill, Gradient};
        use etch_core::vector::Vector;
        let frame = Bounds::new(73., 29., 80., 40.);
        let ring = Vector::new(
            "M0,0 H80 V40 H0 Z M20,10 H60 V30 H20 Z".into(),
            Bounds::new(0., 0., 80., 40.),
            true,
        )
        .expect("hole");
        let paint = |color: &str, opacity| Fill {
            image: None,
            color: color.into(),
            opacity,
            gradient: Gradient::None,
        };
        for kind in [
            Kind::Ellipse,
            Kind::Rectangle,
            Kind::Board { children: vec![] },
            Kind::Path {
                path: Arc::new(ring),
            },
        ] {
            let mut plate = Layer::new("plate", "Plate", kind, frame, "#FF0000");
            plate.fill_opacity = 0.25;
            plate.opacity = 0.5;
            plate.additional_fills = vec![paint("#00FF00", 0.5), paint("#0000FF", 1.)];
            plate.stroke.width = 4.;
            plate.stroke.opacity = 0.5;
            plate.stroke.color = "#FFD600".into();
            let hole = plate.path().is_some();
            if !hole && !matches!(plate.kind, Kind::Ellipse) {
                plate.radius = 9.;
            }
            let mut page = Page::new("page", "Page");
            page.layers.push(Arc::new(plate));
            let doc = Document::new("doc", "Test", vec![page]);
            let svg = Export {
                page: "page",
                layers: &["plate".into()],
                size: Size::Scale(1.),
            }
            .svg(&doc)
            .expect("export");
            assert_eq!(svg.matches(r##"stroke="#FFD600""##).count(), 1, "{svg}");
            let raster =
                tiny_skia::Pixmap::decode_png(&output::png(&svg).expect("png")).expect("image");
            assert_eq!((raster.width(), raster.height()), (84, 44));
            let inside = raster.pixel(12, 22).expect("interior");
            for (actual, expected) in [
                (inside.red(), 32),
                (inside.green(), 48),
                (inside.blue(), 48),
                (inside.alpha(), 128),
            ] {
                assert!(actual.abs_diff(expected) <= 1, "{inside:?} from {svg}");
            }
            let edge = raster.pixel(1, 22).expect("stroke");
            assert!(edge.alpha().abs_diff(64) <= 1, "{edge:?} from {svg}");
            assert_eq!(raster.pixel(42, 22).expect("center").alpha() == 0, hole);
            if !hole {
                assert_eq!(raster.pixel(1, 1).expect("corner").alpha(), 0);
            }
        }
    }

    #[test]
    fn transparent_primary_fill_keeps_stacked_fills_on_nested_boards_and_boolean_results() {
        use etch_core::combination::Combination;
        use etch_core::gradient::{Fill, Gradient};
        let paint = |id: &str, kind, bounds, color: &str| {
            let mut layer = Layer::new(id, id, kind, bounds, "#FF0000");
            layer.fill_opacity = 0.;
            layer.additional_fills.push(Fill {
                image: None,
                color: color.to_owned(),
                opacity: 1.,
                gradient: Gradient::None,
            });
            layer.export.hide_fill = matches!(layer.kind, Kind::Board { .. });
            Arc::new(layer)
        };
        let block = |id: &str, x| {
            Arc::new(Layer::new(
                id,
                id,
                Kind::Rectangle,
                Bounds::new(x, 0., 20., 20.),
                "#FFFFFF",
            ))
        };
        let mut cut = paint(
            "cut",
            Kind::Group {
                children: vec![block("left", 0.), block("right", 10.)],
            },
            Bounds::new(8., 8., 30., 20.),
            "#0000FF",
        );
        Arc::make_mut(&mut cut).combination = Combination::Difference;
        let inside = paint(
            "inside",
            Kind::Board {
                children: vec![cut],
            },
            Bounds::new(10., 10., 40., 40.),
            "#00FF00",
        );
        let outside = paint(
            "outside",
            Kind::Board {
                children: vec![inside],
            },
            Bounds::new(15., 25., 60., 60.),
            "#FF00FF",
        );
        let mut page = Page::new("one", "Boards");
        page.layers.push(outside);
        let doc = Document::new("doc", "Boards", vec![page]);
        let render = |id: &str| {
            let svg = Export {
                page: "one",
                layers: &[id.to_owned()],
                size: Size::Scale(1.),
            }
            .svg(&doc)
            .expect("selection");
            tiny_skia::Pixmap::decode_png(&output::png(&svg).expect("png")).expect("image")
        };
        let outer = render("outside");
        assert_eq!(outer.pixel(2, 2).expect("hidden stack").alpha(), 0);
        assert_eq!(outer.pixel(12, 12).expect("nested board").green(), 255);
        assert_eq!(outer.pixel(22, 22).expect("boolean paint").blue(), 255);
        assert_eq!(outer.pixel(32, 22).expect("cut-out").green(), 255);
        assert_eq!(render("inside").pixel(2, 2).expect("new root").alpha(), 0);
        let canvas = Region {
            document: "doc".into(),
            page: "one".into(),
            layer: Some("outside".into()),
            bounds: None,
            scale: None,
        };
        let actual =
            tiny_skia::Pixmap::decode_png(&canvas.png(&doc).expect("canvas")).expect("image");
        assert_eq!(actual.pixel(2, 2).expect("visible on canvas").blue(), 255);
        assert_eq!(actual.pixel(2, 2).expect("visible on canvas").green(), 0);
    }

    #[test]
    fn exporting_a_board_can_omit_its_own_fill_without_changing_the_canvas_or_child_boards() {
        use etch_core::edit::{Operation, Properties};
        let shape = |id: &str, bounds, children, color: &str| {
            Arc::new(Layer::new(id, id, Kind::Board { children }, bounds, color))
        };
        let inner = shape("inner", Bounds::new(8., 8., 12., 12.), vec![], "#00AA00");
        let outer = shape(
            "outer",
            Bounds::new(4., 4., 32., 32.),
            vec![inner],
            "#AA0000",
        );
        let mut page = Page::new("one", "Boards");
        page.layers.push(outer);
        let doc = Document::new("doc", "Export test", vec![page]);
        let hide = |id: &str| {
            let properties: Properties =
                serde_json::from_value(serde_json::json!({"hide_fill_on_export":true}))
                    .expect("export setting");
            Operation::set(id.to_owned(), properties)
        };
        let hide_both = doc
            .apply(&[hide("outer"), hide("inner")])
            .expect("two toggles");
        let render = |doc: &Document, id: &str| {
            let svg = Export {
                page: "one",
                layers: &[id.to_owned()],
                size: Size::Scale(1.),
            }
            .svg(doc)
            .expect("selection");
            tiny_skia::Pixmap::decode_png(&output::png(&svg).expect("export")).expect("image")
        };
        let png = render(&hide_both.document, "outer");
        assert_eq!(png.pixel(0, 0).expect("frame").alpha(), 0);
        assert_eq!(png.pixel(10, 10).expect("nested board").green(), 170);
        let nested = render(&hide_both.document, "inner");
        assert_eq!(nested.pixel(3, 3).expect("own fill").alpha(), 0);
        let snapshot = Region {
            document: "doc".into(),
            page: "one".into(),
            layer: Some("outer".into()),
            bounds: None,
            scale: None,
        };
        assert_eq!(snapshot.png(&doc), snapshot.png(&hide_both.document));
        let undo = hide_both
            .document
            .revert(&hide_both.inverse)
            .expect("restore fills");
        assert_eq!(
            render(&undo.document, "outer")
                .pixel(0, 0)
                .expect("restored")
                .red(),
            170
        );
    }

    #[test]
    fn reflected_independent_corners_clip_children_the_same_way_in_svg_and_hit_testing() {
        let bounds = Bounds::new(0., 0., 100., 80.);
        let child = Layer::new("card", "Card", Kind::Rectangle, bounds, "#FF2200");
        let mut board = Layer::new(
            "board",
            "Board",
            Kind::Board {
                children: vec![Arc::new(child)],
            },
            bounds,
            "#00FF00",
        );
        board.radii = Some([100., 0., 0., 0.]);
        board.transform.flip_x = true;
        let mut page = Page::new("one", "Corners");
        page.layers.push(Arc::new(board));
        let doc = Document::new("doc", "Document", vec![page]);
        let export = Export {
            page: "one",
            layers: &["board".into()],
            size: Size::Scale(1.),
        };
        let svg = export.svg(&doc).expect("svg");
        let png = tiny_skia::Pixmap::decode_png(&output::png(&svg).expect("render")).expect("png");
        let scene = Scene::for_document(&doc, &doc.pages[0]).expect("scene");
        for (x, y, inside) in [
            (1u16, 1u16, true),
            (65, 2, false),
            (99, 45, false),
            (1, 78, true),
            (98, 78, true),
        ] {
            let pixel = png.pixel(x.into(), y.into()).expect("pixel");
            let hit = scene.hit((f32::from(x) + 0.5, f32::from(y) + 0.5));
            assert_eq!(hit.is_some(), inside, "{x},{y}");
            assert_eq!(pixel.alpha(), if inside { 255 } else { 0 }, "{x},{y}");
            assert_eq!(pixel.red(), pixel.alpha(), "{x},{y}");
        }
    }

    #[test]
    fn masked_layers_and_boolean_results_export_as_clipped_vectors_without_the_operands() {
        use etch_core::combination::Combination;
        use etch_core::vector::Vector;
        let mut page = Page::new("one", "Shapes");
        let bounds = Bounds::new(0., 0., 80., 80.);
        let ring =
            Vector::new("M0,0 H80 V80 H0Z M20,20 H60 V60 H20Z".into(), bounds, true).expect("hole");
        let shape = Layer::new(
            "ring",
            "Ring",
            Kind::Path {
                path: Arc::new(ring),
            },
            bounds,
            "#0000FF",
        );
        let content = Layer::new(
            "color",
            "Color",
            Kind::Rectangle,
            Bounds::new(0., 0., 70., 100.),
            "#FF0000",
        );
        let mut group = Layer::new(
            "g",
            "Group",
            Kind::Group {
                children: vec![Arc::new(shape), Arc::new(content)],
            },
            bounds,
            "#00FF00",
        );
        group.combination = Combination::Mask;
        page.layers.push(Arc::new(group));
        let mut doc = Document::new("example", "Example", vec![page]);
        let dir = tempfile::tempdir().expect("directory");
        let export = Export {
            page: "one",
            layers: &["g".to_owned()],
            size: Size::Scale(1.),
        };
        let render = |doc: &Document, name: &str| {
            let path = dir.path().join(name);
            export.save(doc, &path, None).expect("render");
            tiny_skia::Pixmap::load_png(path).expect("decode")
        };
        let png = render(&doc, "mask.png");
        assert_eq!((png.width(), png.height()), (80, 80));
        assert_eq!(png.pixel(5, 5).expect("ink").red(), 255);
        assert_eq!(png.pixel(40, 40).expect("hole").alpha(), 0);
        assert_eq!(png.pixel(75, 5).expect("mask is not painted").alpha(), 0);
        Arc::make_mut(&mut doc.pages[0].layers[0]).combination = Combination::Difference;
        let png = render(&doc, "cut.png");
        assert_eq!((png.width(), png.height()), (10, 80));
        assert_eq!(png.pixel(2, 5).expect("boolean paint").green(), 255);
    }

    /// При сжатии по горизонтали граница между строками исходника остаётся резкой.
    #[test]
    fn scaling_an_image_on_one_axis_preserves_the_pixels_of_the_other() {
        use etch_core::media::{Fit, Raster};
        let pixels = (0..170 * 85).map(|i| {
            let (x, y) = (i % 170, i / 170);
            if (5..165).contains(&x) && (5..80).contains(&y) {
                [177, 178, 181, 255]
            } else {
                [0, 0, 0, 255]
            }
        });
        let photo = Raster::from_rgba([170, 85], pixels).expect("photo");
        let mut page = Page::new("one", "Shapes");
        let shape = Layer::new(
            "sample",
            "Sample",
            Kind::Image {
                asset: "asset".into(),
                fit: Fit::Stretch,
            },
            Bounds::new(247., 296., 85., 85.),
            "#FFFFFF",
        );
        page.layers.push(Arc::new(shape));
        let mut doc = Document::new("test", "Test", vec![page]);
        doc.images.insert("asset".into(), Arc::new(photo));
        let request = Export {
            page: "one",
            layers: &["sample".into()],
            size: Size::default(),
        };
        let raw = request
            .render_with_scene(&doc, Format::Png, |p| Ok(Arc::new(Scene::new(p))))
            .expect("render");
        let img = tiny_skia::Pixmap::decode_png(&raw).expect("png");
        assert_eq!((img.width(), img.height()), (85, 85));
        // Экспортёр SVG Penpot округляет полутона к чётному, WebAssembly — вверх.
        let mut wasm_diff = 0;
        for (i, pixel) in img.pixels().iter().enumerate() {
            let (x, y) = (i % 85, i / 85);
            let black = !(5..80).contains(&y) || !(2..83).contains(&x);
            let (svg, wasm) = if black {
                ([0, 0, 0, 255], [0, 0, 0, 255])
            } else if x == 2 || x == 82 {
                ([88, 89, 90, 255], [89, 89, 91, 255])
            } else {
                ([177, 178, 181, 255], [177, 178, 181, 255])
            };
            let actual = [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()];
            assert_eq!(actual, svg, "({x},{y})");
            wasm_diff += usize::from(actual != wasm);
        }
        assert_eq!(wasm_diff, 150);
    }

    #[test]
    fn raster_mask_preserves_transparency_in_export_and_canvas_hit_testing() {
        use etch_core::combination::Combination;
        use etch_core::media::{Fit, Raster};
        let mut pixels = tiny_skia::Pixmap::new(80, 40).expect("mask");
        pixels.fill(tiny_skia::Color::BLACK);
        for row in pixels.pixels_mut().as_chunks_mut::<80>().0 {
            row[..20].fill(tiny_skia::PremultipliedColorU8::TRANSPARENT);
            row[40..60]
                .fill(tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, 127).expect("alpha"));
        }
        let mut page = Page::new("one", "Shapes");
        let bounds = Bounds::new(0., 0., 80., 80.);
        let shape = Layer::new(
            "image",
            "Image",
            Kind::Image {
                asset: "cut".into(),
                fit: Fit::Contain,
            },
            bounds,
            "#111111",
        );
        let content = Layer::new("blue", "Ink", Kind::Rectangle, bounds, "#0000FF");
        let mut group = Layer::new(
            "g",
            "Group",
            Kind::Group {
                children: vec![Arc::new(shape), Arc::new(content)],
            },
            bounds,
            "#00FF00",
        );
        group.combination = Combination::Mask;
        group.transform.rotation = 90.;
        page.layers.push(Arc::new(group));
        let mut doc = Document::new("example", "Example", vec![page]);
        let picture = Raster::from_bytes(&pixels.encode_png().expect("png")).expect("raster");
        doc.images.insert("cut".to_owned(), Arc::new(picture));
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("mask.png");
        let export = Export {
            page: "one",
            layers: &["g".to_owned()],
            size: Size::Scale(1.),
        };
        export.save(&doc, &path, None).expect("render");
        let png = tiny_skia::Pixmap::load_png(path).expect("decode");
        let scene = Scene::for_document(&doc, &doc.pages[0]).expect("scene");
        for (x, y, alpha) in [
            (40u16, 10u16, 0u8),
            (40, 30, 255),
            (40, 50, 127),
            (5, 30, 0),
        ] {
            let pixel = png.pixel(x.into(), y.into()).expect("inside");
            assert!(
                pixel.alpha().abs_diff(alpha) <= 1,
                "wrong opacity at {x},{y}: {pixel:?}"
            );
            let hit = scene
                .hit((x.into(), y.into()))
                .map(|item| item.layer.id.as_str());
            assert_eq!(hit, (alpha > 0).then_some("blue"));
        }
        let change = serde_json::from_value(serde_json::json!({
            "op":"set", "id":"image", "fields":{
                "fit":{"crop":{"x":0.125,"y":0,"width":0.5,"height":1}}
            }
        }))
        .expect("source crop");
        let cropped = doc.apply(&[change]).expect("crop mask").document;
        let path = dir.path().join("crop.png");
        export.save(&cropped, &path, None).expect("render crop");
        let png = tiny_skia::Pixmap::load_png(path).expect("decode crop");
        let scene = Scene::for_document(&cropped, &cropped.pages[0]).expect("crop scene");
        for (x, y, alpha) in [
            (40u16, 10u16, 0u8),
            (5, 30, 255),
            (40, 50, 255),
            (40, 70, 127),
        ] {
            let pixel = png.pixel(x.into(), y.into()).expect("inside crop");
            assert!(
                pixel.alpha().abs_diff(alpha) <= 1,
                "wrong crop at {x},{y}: {pixel:?}"
            );
            let hit = scene
                .hit((x.into(), y.into()))
                .map(|item| item.layer.id.as_str());
            assert_eq!(hit, (alpha > 0).then_some("blue"));
        }
    }

    #[test]
    fn a_rotated_group_extends_to_visible_children_but_ignores_hidden_siblings() {
        let mut page = Page::new("one", "Shapes");
        let visible = Layer::new(
            "visible",
            "Child",
            Kind::Rectangle,
            Bounds::new(8., 1., 12., 5.),
            "#0011FF",
        );
        let mut hidden = Layer::new(
            "hidden",
            "Hidden",
            Kind::Rectangle,
            Bounds::new(40., 1., 8., 5.),
            "#FF0000",
        );
        hidden.hidden = true;
        let mut group = Layer::new(
            "group",
            "Group",
            Kind::Group {
                children: vec![Arc::new(visible), Arc::new(hidden)],
            },
            Bounds::new(20., 10., 10., 8.),
            "#FFFFFF",
        );
        group.transform.rotation = 90.;
        page.layers.push(Arc::new(group));
        let scene = Scene::new(&page);
        let doc = Document::new("test", "Shapes", vec![page]);
        let export = Export {
            page: "one",
            layers: &["group".into()],
            size: Size::Scale(1.),
        };
        assert_eq!(export.dimensions(&scene).expect("preview"), [8, 20]);
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("group.png");
        export.save(&doc, &path, None).expect("save");
        let png = tiny_skia::Pixmap::load_png(path).expect("png");
        assert_eq!((png.width(), png.height()), (8, 20));
        assert_eq!(png.pixel(4, 18).expect("overflow").blue(), 255);
    }

    #[test]
    fn an_isolated_child_has_its_full_stroke_without_ancestor_clipping_or_opacity() {
        let mut page = Page::new("one", "Shapes");
        let mut child = Layer::new(
            "card",
            "Card",
            Kind::Rectangle,
            Bounds::new(-8., 4., 20., 12.),
            "#00FF00",
        );
        child.stroke.width = 2.;
        child.stroke.alignment = etch_core::document::Alignment::Outer;
        child.stroke.color = "#0000FF".into();
        let mut board = Layer::new(
            "board",
            "Board",
            Kind::Board {
                children: vec![Arc::new(child)],
            },
            Bounds::new(20., 10., 20., 20.),
            "#FFFFFF",
        );
        board.opacity = 0.25;
        page.layers.push(Arc::new(board));
        let doc = Document::new("test", "Shapes", vec![page]);
        let dir = tempfile::tempdir().expect("directory");
        let render = |id: &str| {
            let path = dir.path().join(format!("{id}.png"));
            Export {
                page: "one",
                layers: &[id.to_owned()],
                size: Size::Scale(1.),
            }
            .save(&doc, &path, None)
            .expect("save");
            tiny_skia::Pixmap::load_png(path).expect("decode")
        };
        let card = render("card");
        assert_eq!((card.width(), card.height()), (24, 16));
        assert_eq!(card.pixel(0, 7).expect("stroke").blue(), 255);
        assert_eq!(card.pixel(5, 7).expect("outside board").green(), 255);
        let board = render("board");
        assert_eq!((board.width(), board.height()), (20, 20));
        assert!(board.pixel(1, 7).expect("child").alpha() < 128);
    }

    #[test]
    fn invalid_sizes_and_quality_fail_without_creating_a_destination() {
        let doc = Document::starter();
        let dir = tempfile::tempdir().expect("directory");
        let mut export = Export {
            page: "sample",
            layers: &["a".into()],
            size: Size::Scale(1.),
        };
        for (name, quality) in [
            ("bad.jpg", 0),
            ("bad.webp", 101),
            ("bad.png", 50),
            ("bad.pdf", 90),
        ] {
            assert!(
                export
                    .save(&doc, &dir.path().join(name), Some(quality))
                    .is_err()
            );
        }
        for size in [
            Size::Scale(f32::NAN),
            Size::Scale(f32::INFINITY),
            Size::Scale(-1.),
            Size::Width(0),
            Size::Height(0),
            Size::Exact(8193, 10),
            Size::Exact(10, 8193),
            Size::Exact(4097, 4096),
        ] {
            export.size = size;
            assert!(
                export
                    .save(&doc, &dir.path().join("bad.svg"), None)
                    .is_err(),
                "{size:?}"
            );
        }
        assert_eq!(
            std::fs::read_dir(dir.path())
                .expect("clean directory")
                .count(),
            0
        );
        for size in [
            Size::Exact(8192, 1),
            Size::Exact(1, 8192),
            Size::Exact(4096, 4096),
        ] {
            export.size = size;
            assert!(export.svg(&doc).is_ok(), "{size:?}");
        }
    }

    #[test]
    fn archive_names_cannot_form_device_paths_by_appending_a_suffix() {
        let mut page = Page::new("one", "Shapes");
        page.layers.push(Arc::new(Layer::new(
            "id",
            "COM",
            Kind::Rectangle,
            Bounds::new(0., 0., 6., 6.),
            "#FFFFFF",
        )));
        let doc = Document::new("test", "Shapes", vec![page]);
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("assets.zip");
        let export = Export {
            page: "one",
            layers: &["id".into()],
            size: Size::Scale(1.),
        };
        export
            .save_zip(&doc, &path, Format::Svg, None, "1")
            .expect("save");
        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(path).expect("zip")).expect("read");
        let file = archive.by_index(0).expect("shape");
        let name = file.name().expect("filename");
        assert_ne!(name, "COM1.svg");
        assert!(name.ends_with("1.svg"));
    }

    #[test]
    fn archive_keeps_duplicate_layer_names_separate_and_never_publishes_partial_work() {
        use std::{fs, io::Read as _};
        let mut page = Page::new("one", "Shapes");
        for (id, name, color) in [
            ("red", "../Иконка", "#FF0000"),
            ("green", "..\\иконка", "#00FF00"),
            ("blue", "NUL", "#0000FF"),
        ] {
            page.layers.push(Arc::new(Layer::new(
                id,
                name,
                Kind::Rectangle,
                Bounds::new(0., 0., 12., 8.),
                color,
            )));
        }
        let doc = Document::new("test", "Shapes", vec![page]);
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("assets.zip");
        let save = |layers: &[String], suffix: &str| {
            Export {
                page: "one",
                layers,
                size: Size::Scale(2.),
            }
            .save_zip(&doc, &path, Format::Png, None, suffix)
        };
        let layers = ["red".into(), "green".into(), "blue".into()];
        assert!(save(&[], "").is_err());
        assert!(save(&["red".into(), "missing".into()], "").is_err());
        assert!(save(&layers, "../bad").is_err());
        assert_eq!(
            fs::read_dir(dir.path()).expect("clean directory").count(),
            0
        );
        save(&layers, "@2x").expect("zip");
        let bytes = fs::read(&path).expect("archive");
        assert!(save(&layers, "@3x").is_err());
        assert_eq!(fs::read(path).expect("original archive"), bytes);
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("decode zip");
        assert_eq!(zip.len(), 3);
        let mut names = std::collections::HashSet::new();
        for i in 0..3 {
            let mut file = zip.by_index(i).expect("entry");
            let name = file.name().expect("entry name");
            assert!(names.insert(name.to_lowercase()));
            assert!(name.ends_with("@2x.png"));
            assert!(!name.contains(['/', '\\']));
            let mut png = Vec::new();
            file.read_to_end(&mut png).expect("entry data");
            let image = tiny_skia::Pixmap::decode_png(&png).expect("image");
            assert_eq!((image.width(), image.height()), (24, 16));
            let pixel = image.pixel(10, 10).expect("layer");
            assert_eq!([pixel.red(), pixel.green(), pixel.blue()][i], 255);
        }
    }

    #[test]
    fn pdf_embeds_text_and_the_original_raster_on_a_sized_vector_page() {
        use etch_core::media::{Fit, Raster};
        let mut doc = Document::starter();
        let mut image = tiny_skia::Pixmap::new(4, 3).expect("image");
        image.fill(tiny_skia::Color::from_rgba8(241, 150, 85, 255));
        let raster = Raster::from_bytes(&image.encode_png().expect("png")).expect("image");
        doc.images.insert("photo".into(), Arc::new(raster));
        doc.pages[0].layers.push(Arc::new(Layer::new(
            "picture",
            "Picture",
            Kind::Image {
                asset: "photo".into(),
                fit: Fit::Contain,
            },
            Bounds::new(160., 50., 64., 48.),
            "#FFFFFF",
        )));
        let export = Export {
            page: "posters",
            layers: &["headline".into(), "picture".into()],
            size: Size::Exact(217, 93),
        };
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("poster.PDF");
        export.save(&doc, &path, None).expect("save");
        let bytes = std::fs::read(path).expect("read");
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(pdf.starts_with("%PDF-") && pdf.trim_end().ends_with("%%EOF"));
        assert!(pdf.contains("/MediaBox [0 0 217 93]"));
        assert!(pdf.contains("/FontFile") && pdf.contains("/ToUnicode"));
        assert!(pdf.contains("/Subtype /Image"));
        assert!(pdf.contains("/Width 4") && pdf.contains("/Height 3"));
        assert!(!pdf.contains("/Width 217"));
    }

    #[test]
    fn jpeg_and_webp_encode_odd_dimensions_quality_and_transparency() {
        let mut page = Page::new("one", "Shapes");
        let mut dot = Layer::new(
            "dot",
            "Dot",
            Kind::Ellipse,
            Bounds::new(1., 1., 33., 29.),
            "#FF0000",
        );
        dot.opacity = 0.5;
        page.layers.push(Arc::new(dot));
        let doc = Document::new("test", "Shapes", vec![page]);
        let export = Export {
            page: "one",
            layers: &["dot".into()],
            size: Size::Scale(1.),
        };
        let dir = tempfile::tempdir().expect("directory");
        let render = |name, quality| {
            let path = dir.path().join(name);
            export.save(&doc, &path, quality).expect("save");
            let bytes = std::fs::read(path).expect("read");
            let image = image::load_from_memory(&bytes).expect("decode").to_rgba8();
            assert_eq!(image.dimensions(), (33, 29));
            (image, bytes)
        };
        assert_eq!(
            render("default.jpg", None).1,
            render("quality-95.jpg", Some(95)).1
        );
        let (jpeg, best) = render("best.JPG", Some(100));
        assert_eq!(
            image::guess_format(&best).expect("format"),
            image::ImageFormat::Jpeg
        );
        assert!(jpeg.get_pixel(0, 0).0.iter().all(|&v| v >= 245));
        let [red, green, blue, _] = jpeg.get_pixel(16, 14).0;
        assert!(red > 248 && green.abs_diff(128) < 5 && blue.abs_diff(128) < 5);
        assert_ne!(best, render("small.jpeg", Some(10)).1);
        let (lossless, data) = render("exact.webp", None);
        assert_eq!(
            image::guess_format(&data).expect("format"),
            image::ImageFormat::WebP
        );
        assert_eq!(lossless.get_pixel(16, 14).0, [255, 0, 0, 128]);
        let (lossy, best) = render("best.WEBP", Some(95));
        assert_eq!(lossy.get_pixel(0, 0).0[3], 0);
        assert_eq!(lossy.get_pixel(16, 14).0[3], 128);
        assert_ne!(best, render("small.webp", Some(10)).1);
    }

    #[test]
    fn selected_layers_share_one_scaled_viewbox_in_paint_order_without_their_board() {
        let doc = Document::starter();
        let layers = ["b".to_owned(), "a".to_owned()];
        let mut export = Export {
            page: "sample",
            layers: &layers,
            size: Size::Width(240),
        };
        let svg = export.svg(&doc).expect("selection");
        assert!(svg.contains(r#"width="240" height="90" viewBox="80 90 480 180""#));
        assert!(svg.find("layer-a").expect("first") < svg.find("layer-b").expect("second"));
        assert!(!svg.contains("layer-board"));
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("both.png");
        export.size = Size::Height(45);
        export.save(&doc, &path, None).expect("save");
        let image = tiny_skia::Pixmap::load_png(path).expect("png");
        assert_eq!((image.width(), image.height()), (120, 45));
        assert_eq!(image.pixel(60, 10).expect("gap").alpha(), 0);
        export.size = Size::Exact(131, 57);
        let nested = ["board".to_owned(), "a".to_owned()];
        export.layers = &nested;
        let svg = export.svg(&doc).expect("parent and child");
        assert!(svg.contains(r#"width="131" height="57""#));
        assert_eq!(svg.matches("layer-a").count(), 1);
        assert!(svg.contains("layer-b"));
    }

    #[test]
    fn saving_a_layer_excludes_overlapping_siblings_but_canvas_snapshots_include_them() {
        let mut page = Page::new("one", "Shapes");
        let shape = |id, kind, color| {
            Arc::new(Layer::new(
                id,
                id,
                kind,
                Bounds::new(8., 4., 20., 20.),
                color,
            ))
        };
        page.layers = vec![
            shape("dot", Kind::Ellipse, "#00FF00"),
            shape("cover", Kind::Rectangle, "#FF0000"),
        ];
        let doc = Document::new("test", "Shapes", vec![page]);
        let region = Region {
            document: doc.id.clone(),
            page: "one".into(),
            layer: Some("dot".into()),
            bounds: None,
            scale: None,
        };
        let canvas = tiny_skia::Pixmap::decode_png(&region.png(&doc).expect("snapshot"))
            .expect("decode snapshot");
        assert_eq!(canvas.pixel(10, 10).expect("cover").red(), 255);
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("dot.png");
        region.save(&doc, &path).expect("save");
        let dot = tiny_skia::Pixmap::load_png(path).expect("decode export");
        assert_eq!(dot.pixel(10, 10).expect("dot").green(), 255);
        assert_eq!(dot.pixel(0, 0).expect("empty corner").alpha(), 0);
    }

    #[test]
    fn horizontal_strokes_are_selectable_and_can_be_exported_on_their_own() {
        let doc = Document::starter();
        let data = serde_json::json!({"op":"insert","parent":"board","layer":{
            "id":"rule","name":"Line","kind":{"type":"path","path":{"d":"M0 0L100 0","view_box":{"x":0,"y":-0.005,"width":100,"height":0.01}}},
            "bounds":{"x":20,"y":34.995,"width":100,"height":0.01},"fill":"#FFFFFF","fill_opacity":0,
            "stroke":{"color":"#235577","width":6}
        }});
        let edit = serde_json::from_value(data).expect("line");
        let applied = doc.apply(&[edit]).expect("draw");
        let scene =
            Scene::for_document(&applied.document, &applied.document.pages[1]).expect("layout");
        assert_eq!(scene.hit((50., 37.)).expect("stroke").layer.id, "rule");
        assert_eq!(scene.hit((50., 38.5)).expect("outside").layer.id, "board");
        let region = Region {
            document: doc.id,
            page: "sample".into(),
            layer: Some("rule".into()),
            bounds: None,
            scale: None,
        };
        let pixels = tiny_skia::Pixmap::decode_png(&region.png(&applied.document).expect("image"))
            .expect("png");
        assert!(pixels.height() >= 6);
        assert_eq!(pixels.pixel(42, 3).expect("line").red(), 35);
    }

    #[test]
    fn saves_a_scaled_region_without_replacing_an_existing_file() {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("card.png");
        let doc = Document::starter();
        let mut region = Region {
            document: doc.id.clone(),
            page: "sample".into(),
            layer: Some("a".into()),
            bounds: None,
            scale: Some(2.),
        };
        region.save(&doc, &path).expect("write PNG");
        let data = std::fs::read(&path).expect("image");
        let pixmap = tiny_skia::Pixmap::decode_png(&data).expect("png");
        assert_eq!((pixmap.width(), pixmap.height()), (400, 360));
        region.layer = Some("b".into());
        assert!(region.save(&doc, &path).is_err());
        assert_eq!(std::fs::read(&path).expect("original image"), data);
        assert!(region.save(&doc, &dir.path().join("bad.txt")).is_err());
    }
}
