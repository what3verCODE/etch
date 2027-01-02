//! Снимки MCP используют проекцию той же ревизии, что и `get_context`.
use super::{super::Session, read_at};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use etch_core::document::Page;
use etch_exchange::{Export, Format, Region, Size};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_FILL_PIXELS: u64 = 16 * 1024 * 1024;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Image {
    version: Option<u64>,
    /// Require the same geometry revision as the context used to pick this area.
    revision: Option<u64>,
    #[serde(default)]
    mode: Mode,
    #[serde(default)]
    format: Encoding,
    document: String,
    /// Page containing the layer or the requested region.
    page: String,
    layer: Option<String>,
    bounds: Option<etch_core::document::Bounds>,
    scale: Option<f32>,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Canvas,
    Shape,
    Fill,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Encoding {
    #[default]
    Png,
    Svg,
}

/// Слой выбирается в проекции страницы, чтобы учесть компоненты, темы и локальные правки.
pub(super) fn read(session: &mut Session, request: Image) -> Result<Value, String> {
    let state = read_at(
        session,
        &request.document,
        request.version,
        request.revision,
    )?;
    let document = &state.document;
    if matches!(request.mode, Mode::Fill) {
        if !matches!(request.format, Encoding::Png)
            || request
                .scale
                .is_some_and(|s| s.to_bits() != 1_f32.to_bits())
            || request.bounds.is_some()
        {
            return Err("fill requires PNG at original scale without bounds".into());
        }
        let id = request.layer.ok_or("fill requires a layer")?;
        let page = document
            .pages
            .iter()
            .find(|p| p.id == request.page)
            .ok_or("missing page")?;
        let scene = session.scene(&state, page)?;
        let layer = &scene.get(&id).ok_or("missing layer")?.layer;
        let Some((asset, _)) = layer.fill_images().next() else {
            return Err("layer has no image fill".into());
        };
        let source = document.images.get(asset).ok_or("missing image")?;
        if source.pixels() > MAX_FILL_PIXELS {
            return Err("image fill exceeds 16 MP".into());
        }
        return Ok(png(&source.png()?));
    }
    let area = Region {
        document: request.document,
        page: request.page,
        bounds: request.bounds,
        layer: request.layer,
        scale: request.scale,
    };
    let format = match request.format {
        Encoding::Png => Format::Png,
        Encoding::Svg => Format::Svg,
    };
    let project = |page: &Page| session.scene(&state, page);
    let bytes = if matches!(request.mode, Mode::Shape) {
        Export {
            page: &area.page,
            layers: std::slice::from_ref(target(&area)?),
            size: Size::Scale(area.scale.unwrap_or(1.)),
        }
        .render_with_scene(document, format, project)?
    } else {
        area.render_with_scene(document, format, project)?
    };
    match request.format {
        Encoding::Png => Ok(png(&bytes)),
        Encoding::Svg => {
            let svg = String::from_utf8(bytes).map_err(|why| format!("invalid SVG: {why}"))?;
            Ok(json!({"type":"text","text":svg}))
        }
    }
}

/// Кодирует только выбранный ресурс или результат рендера.
fn png(bytes: &[u8]) -> Value {
    json!({"type":"image","mimeType":"image/png","data":STANDARD.encode(bytes)})
}

/// Для изоляции и доступа к оригиналу нужен ровно один слой.
fn target(area: &Region) -> Result<&String, String> {
    area.layer
        .as_ref()
        .filter(|_| area.bounds.is_none())
        .ok_or_else(|| "expected layer without bounds".into())
}
