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
