//! Only inline raster data is resolved. No file names, URLs or nested SVG images.
use super::{Element, Import, geometry::Space, href};
use etch_core::{
    document::{Kind, Layer, new_id},
    media::{Fit, MAX_BYTES, MAX_PIXELS, Raster},
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};
use svgtypes::{Align, AspectRatio};

#[derive(Default)]
pub(super) struct Images<'a> {
    known: HashMap<&'a str, String>,
    pub assets: BTreeMap<String, Arc<Raster>>,
    bytes: usize,
    pixels: u64,
}

impl<'a> Images<'a> {
    fn load(&mut self, uri: &'a str) -> Result<(String, [f32; 2]), String> {
        if let Some(id) = self.known.get(uri) {
            return Ok((id.clone(), self.assets[id].dimensions()));
        }
        let (header, payload) = uri.split_once(',').ok_or("Внешняя ссылка href пропущена")?;
        let mime = match header {
            "data:image/png;base64" => "image/png",
            "data:image/jpeg;base64" | "data:image/jpg;base64" => "image/jpeg",
            "data:image/webp;base64" => "image/webp",
            _ => return Err("Внешняя или неподдерживаемая ссылка href пропущена".into()),
        };
        let data: String = payload
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        if self.bytes + data.len() > MAX_BYTES * 4 / 3 {
            return Err("Объём изображений превышает 12 МиБ".into());
        }
        let image =
            Raster::try_from(data).map_err(|why| format!("Изображение пропущено. {why}"))?;
        if image.mime() != mime || self.pixels + image.pixels() > MAX_PIXELS {
            return Err("Неверный формат изображения или превышен лимит 32 Мп".into());
        }
        let size = image.dimensions();
        let id = new_id();
        self.pixels += image.pixels();
        self.bytes += image.encoded().len();
        self.known.insert(uri, id.clone());
        self.assets.insert(id.clone(), Arc::new(image));
        Ok((id, size))
    }
}

impl<'a> Import<'a> {
    /// Восстанавливает только одиночное встроенное изображение с исходным кадрированием Etch.
    pub(super) fn stroke_image(
        &mut self,
        pattern: Element<'a>,
        bounds: etch_core::document::Bounds,
    ) -> Result<Box<etch_core::stroke::Image>, String> {
        self.charge(pattern.range().len())?;
        let incompatible = "Изменённый образец обводки SVG не поддерживается";
        let keep_aspect_ratio = match pattern.attribute("data-etch-cover") {
            Some("true") => true,
            Some("false") => false,
            _ => return Err(incompatible.into()),
        };
        let mut children = pattern
            .children()
            .filter(super::roxmltree::Node::is_element);
        let tile = children.next().ok_or(incompatible)?;
        if children.next().is_some()
            || !tile.has_tag_name("use")
            || pattern.has_attribute("patternTransform")
            || pattern.attribute("patternUnits") != Some("userSpaceOnUse")
            || pattern.attribute("preserveAspectRatio") != Some("none")
            || tile.attributes().any(|a| a.name() != "href")
        {
            return Err(incompatible.into());
        }
        let target = href(tile)
            .and_then(|v| v.strip_prefix('#'))
            .and_then(|id| self.by_id.get(id))
            .copied()
            .ok_or(incompatible)?;
        if !target.has_tag_name("image")
            || target.attribute("width") != Some("1")
            || target.attribute("height") != Some("1")
            || target.attribute("preserveAspectRatio") != Some("none")
            || target.attributes().any(|a| {
                !matches!(
                    a.name(),
                    "id" | "href" | "width" | "height" | "preserveAspectRatio"
                )
            })
        {
            return Err(incompatible.into());
        }
        let (asset, _) = self.images.load(href(target).ok_or(incompatible)?)?;
        let ink = Box::new(etch_core::stroke::Image {
            asset,
            keep_aspect_ratio,
        });
        let photo = self.images.assets.get(&ink.asset).ok_or(incompatible)?;
        let mut coords = pattern
            .attribute("viewBox")
            .ok_or(incompatible)?
            .split_ascii_whitespace();
        if !ink.source(photo, bounds).iter().all(|expected| {
            coords
                .next()
                .and_then(|v| v.parse::<f32>().ok())
                .is_some_and(|v| (v - expected).abs() <= 0.00001)
        }) || coords.next().is_some()
        {
            return Err(incompatible.into());
        }
        Ok(ink)
    }

    pub(super) fn image(
        &mut self,
        node: Element<'a>,
        space: Space,
        name: &str,
    ) -> Result<Option<Layer>, String> {
        let uri = href(node).unwrap_or_default().trim();
        let (asset, [width, height]) = match self.images.load(uri) {
            Ok(data) => data,
            Err(reason) => {
                self.report.warn(node, &reason);
                return Ok(None);
            }
        };
        let aspect = node
            .attribute("preserveAspectRatio")
            .map(str::parse::<AspectRatio>)
            .transpose()
            .map_err(|_| "Недопустимое соотношение сторон изображения")?
            .unwrap_or_default();
        if !matches!(aspect.align, Align::None | Align::XMidYMid) {
            self.report.warn(node, "Изображение выровнено по центру");
        }
        let fit = if aspect.align == Align::None {
            Fit::Stretch
        } else if aspect.slice {
            Fit::Cover
        } else {
            Fit::Contain
        };
        if space.skewed() {
            self.report
                .warn(node, "Наклон изображения заменён поворотом");
        }
        let rect = space.rect(node, f64::from(width), f64::from(height))?;
        space
            .layer(rect, Kind::Image { asset, fit }, name)
            .map(Some)
    }
}
