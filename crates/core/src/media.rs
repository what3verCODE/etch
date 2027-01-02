//! Images are validated at the boundary, then referenced by ID from any number of layers.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::io::Cursor;

pub const MAX_BYTES: usize = 12 * 1024 * 1024;
pub const MAX_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;

#[derive(Clone, Debug, Default, PartialEq, Eq, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    #[default]
    Cover,
    Contain,
    Stretch,
    /// Map this rectangle of the original image onto the layer's bounds.
    Crop(Crop),
    /// Прямоугольник размещения в долях рамки слоя. Допускает свободные поля по краям.
    Window {
        bounds: Placement,
        #[serde(default)]
        keep_aspect_ratio: bool,
    },
}

/// Положение фотографии внутри слоя до подрезки краёв.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "crate::document::Bounds")]
pub struct Placement(crate::document::Bounds);

// После проверки границ ни одно поле не может содержать NaN.
impl Eq for Placement {}

impl TryFrom<crate::document::Bounds> for Placement {
    type Error = &'static str;

    /// Проверяет также значения, переданные напрямую через MCP.
    fn try_from(value: crate::document::Bounds) -> Result<Self, Self::Error> {
        const MAX: f32 = 1. / Crop::MIN;
        if !(-MAX..=MAX).contains(&value.x)
            || !(-MAX..=MAX).contains(&value.y)
            || !(Crop::MIN..=MAX).contains(&value.width)
            || !(Crop::MIN..=MAX).contains(&value.height)
        {
            return Err("invalid image placement");
        }
        Ok(Self(value))
    }
}

impl Fit {
    /// Сохраняет простой кадр в долях исходника. Для полей и динамической подгонки оставляет окно.
    ///
    /// # Errors
    /// Возвращает ошибку для вырожденных и слишком больших преобразований.
    pub fn window(
        frame: crate::document::Bounds,
        keep_aspect_ratio: bool,
    ) -> Result<Self, &'static str> {
        use crate::document::Bounds;
        let bounds = Placement::try_from(frame)?;
        if frame == Bounds::new(0., 0., 1., 1.) {
            return Ok(if keep_aspect_ratio {
                Self::Cover
            } else {
                Self::Stretch
            });
        }
        if !keep_aspect_ratio
            && let Ok(crop) = Crop::try_from(Bounds::new(
                -frame.x / frame.width,
                -frame.y / frame.height,
                1. / frame.width,
                1. / frame.height,
            ))
        {
            return Ok(Self::Crop(crop));
        }
        Ok(Self::Window {
            bounds,
            keep_aspect_ratio,
        })
    }

    /// Область вывода до отсечения по слою, в той же системе координат.
    #[must_use]
    pub fn destination(self, layer: crate::document::Bounds) -> crate::document::Bounds {
        let Self::Window { bounds, .. } = self else {
            return layer;
        };
        let frame = bounds.0;
        crate::document::Bounds::new(
            frame.x.mul_add(layer.width, layer.x),
            frame.y.mul_add(layer.height, layer.y),
            frame.width * layer.width,
            frame.height * layer.height,
        )
    }
}

/// Source coordinates as fractions of the original pixels. The rectangle must
/// stay inside the unit square. Each side is at least 1/8192 of the image.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Crop {
    #[schemars(range(min = 0., max = 1.))]
    x: f32,
    #[schemars(range(min = 0., max = 1.))]
    y: f32,
    #[schemars(range(min = Crop::MIN, max = 1.))]
    width: f32,
    #[schemars(range(min = Crop::MIN, max = 1.))]
    height: f32,
}

// Construction rejects NaN and infinity, so equality is reflexive.
impl Eq for Crop {}

impl Crop {
    pub const MIN: f32 = 1. / 8192.;

    #[must_use]
    pub const fn bounds(self) -> crate::document::Bounds {
        crate::document::Bounds::new(self.x, self.y, self.width, self.height)
    }
}

impl TryFrom<crate::document::Bounds> for Crop {
    type Error = &'static str;

    fn try_from(region: crate::document::Bounds) -> Result<Self, Self::Error> {
        let crate::document::Bounds {
            x,
            y,
            width,
            height,
        } = region;
        if !(Self::MIN..=1.).contains(&width)
            || !(Self::MIN..=1.).contains(&height)
            || !(0.0..=1.).contains(&x)
            || !(0.0..=1.).contains(&y)
            || x + width > 1.
            || y + height > 1.
        {
            return Err("crop must stay within the source image, with both sides in [1/8192, 1]");
        }
        Ok(Self {
            x,
            y,
            width,
            height,
        })
    }
}

impl<'de> Deserialize<'de> for Crop {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::document::Bounds::deserialize(deserializer)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

/// Кадр и исходные пиксели одного изображения в списке заливок фигуры.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub asset: String,
    #[serde(default)]
    pub fit: Fit,
}

impl Image {
    /// Возвращает источник и преобразование без копирования идентификатора.
    #[must_use]
    pub fn source(&self) -> (&str, Fit) {
        (&self.asset, self.fit)
    }

    /// Отдельный снимок нужен для истории и переноса между заливками.
    #[must_use]
    pub fn copy_of((asset, fit): (&str, Fit)) -> Box<Self> {
        Box::new(Self {
            asset: asset.into(),
            fit,
        })
    }
}

/// Отсутствующее поле оставляет краску без изменений, явный null убирает изображение.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct ImageChange(pub Option<Box<Image>>);

impl ImageChange {
    /// Сохраняет различие между пропущенным полем и удалением изображения.
    pub(crate) fn read<'de, D: serde::Deserializer<'de>>(
        input: D,
    ) -> Result<Option<Self>, D::Error> {
        Self::deserialize(input).map(Some)
    }
}

impl crate::document::Kind {
    /// В Penpot и прямоугольник под фотографией, и однотонная плашка имеют тип rect.
    #[must_use]
    pub const fn shape_type(&self) -> std::mem::Discriminant<Self> {
        std::mem::discriminant(if matches!(self, Self::Image { .. }) {
            &Self::Rectangle
        } else {
            self
        })
    }
}

impl crate::document::Layer {
    /// У прямоугольной фотографии источник уже записан в типе слоя.
    #[must_use]
    pub fn primary_image(&self) -> Option<(&str, Fit)> {
        match &self.kind {
            crate::document::Kind::Image { asset, fit } => Some((asset, *fit)),
            _ => self.fill_image.as_deref().map(Image::source),
        }
    }

    /// Источники в порядке палитры, включая временно прозрачные изображения.
    pub fn fill_images(&self) -> impl Iterator<Item = (&str, Fit)> {
        self.paint_images().flatten()
    }

    /// Возвращает по одному слоту на каждую краску, в том числе под фотографией.
    pub fn paint_images(&self) -> impl DoubleEndedIterator<Item = Option<(&str, Fit)>> {
        std::iter::once(self.primary_image()).chain(
            self.additional_fills
                .iter()
                .map(|fill| fill.image.as_deref().map(Image::source)),
        )
    }

    /// Меняет только основную краску, сохраняя геометрию, маску и дочерние слои.
    pub(crate) fn exchange_picture(&mut self, next: &mut Option<Box<Image>>) {
        use crate::document::Kind;
        if matches!(self.kind, Kind::Rectangle | Kind::Image { .. }) {
            let previous = std::mem::replace(
                &mut self.kind,
                next.take().map_or(Kind::Rectangle, |image| Kind::Image {
                    asset: image.asset,
                    fit: image.fit,
                }),
            );
            if let Kind::Image { asset, fit } = previous {
                *next = Some(Box::new(Image { asset, fit }));
            }
        } else {
            std::mem::swap(&mut self.fill_image, next);
        }
    }

    /// Как у Penpot exportShape в режиме fill, первой считается ближайшая к зрителю фотография.
    pub(crate) fn first_picture_mut(&mut self) -> Option<(&mut String, &mut Fit)> {
        if let crate::document::Kind::Image { asset, fit } = &mut self.kind {
            return Some((asset, fit));
        }
        let photo = self.fill_image.as_deref_mut().or_else(|| {
            self.additional_fills
                .iter_mut()
                .find_map(|fill| fill.image.as_deref_mut())
        })?;
        Some((&mut photo.asset, &mut photo.fit))
    }

    /// Включает скрытые обводки, чтобы их можно было снова показывать после переноса.
    pub fn image_assets(&self) -> impl Iterator<Item = &str> {
        self.fill_images().map(|(asset, _)| asset).chain(
            self.strokes()
                .filter_map(|line| Some(line.image.as_ref()?.asset.as_str())),
        )
    }

    /// Даёт переназначить локальные идентификаторы при вставке и обновлении библиотеки.
    pub fn image_assets_mut(&mut self) -> impl Iterator<Item = &mut String> {
        let photo = match &mut self.kind {
            crate::document::Kind::Image { asset, .. } => Some(asset),
            _ => None,
        };
        let strokes = std::iter::once(&mut self.stroke).chain(&mut self.additional_strokes);
        photo
            .into_iter()
            .chain(self.fill_image.iter_mut().map(|image| &mut image.asset))
            .chain(
                self.additional_fills
                    .iter_mut()
                    .filter_map(|fill| Some(&mut fill.image.as_mut()?.asset)),
            )
            .chain(strokes.filter_map(|line| Some(&mut line.image.as_mut()?.asset)))
    }
}

/// Base64-encoded PNG, JPEG or WebP. Dimensions are derived from the image.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(with = "String")]
pub struct Raster {
    data: String,
    format: ImageFormat,
    width: u32,
    height: u32,
    alpha: Option<std::sync::Arc<[u8]>>,
}

impl Serialize for Raster {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.data)
    }
}

impl TryFrom<String> for Raster {
    type Error = String;

    fn try_from(data: String) -> Result<Self, Self::Error> {
        if data.len() > MAX_BYTES * 4 / 3 {
            return Err("image exceeds 12 MiB".into());
        }
        let bytes = STANDARD.decode(&data).map_err(|_| "invalid image data")?;
        let format = image::guess_format(&bytes).map_err(|_| "unknown image format")?;
        if !matches!(
            format,
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
        ) {
            return Err("expected PNG, JPEG or WebP".into());
        }
        let decoded = decode(&bytes, format)?;
        Ok(Self {
            data,
            format,
            width: decoded.width(),
            height: decoded.height(),
            alpha: if decoded.color().has_alpha() {
                let rgba = decoded.into_rgba8();
                if rgba.pixels().any(|pixel| pixel[3] != 255) {
                    Some(rgba.pixels().map(|pixel| pixel[3]).collect())
                } else {
                    None
                }
            } else {
                None
            },
        })
    }
}

fn decode(bytes: &[u8], format: ImageFormat) -> Result<image::DynamicImage, String> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(128 * 1024 * 1024);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|e| format!("invalid or oversized image: {e}"))
}

impl Raster {
    /// Encode straight-alpha pixels from a native clipboard, checking size before conversion.
    ///
    /// # Errors
    /// Rejects inconsistent dimensions and images outside the document's pixel or byte budget.
    pub fn from_rgba(
        [width, height]: [usize; 2],
        pixels: impl ExactSizeIterator<Item = [u8; 4]>,
    ) -> Result<Self, String> {
        let dim = |n| {
            u32::try_from(n)
                .ok()
                .filter(|value| (1..=MAX_SIDE).contains(value))
                .ok_or("invalid clipboard image size")
        };
        let (width, height) = (dim(width)?, dim(height)?);
        let count = u64::from(width) * u64::from(height);
        if count > MAX_PIXELS || usize::try_from(count).ok() != Some(pixels.len()) {
            return Err("invalid or oversized clipboard image".into());
        }
        let rgba = pixels.flatten().collect();
        let image =
            image::RgbaImage::from_raw(width, height, rgba).ok_or("inconsistent RGBA image")?;
        let mut png = Cursor::new(Vec::new());
        image
            .write_to(&mut png, ImageFormat::Png)
            .map_err(|why| why.to_string())?;
        Self::from_bytes(png.get_ref())
    }

    /// Hit testing uses the same source frame as SVG and the canvas texture.
    pub(crate) fn contains(
        &self,
        bounds: crate::document::Bounds,
        fit: Fit,
        point: (f32, f32),
    ) -> bool {
        use num_traits::ToPrimitive as _;
        let clip = fit.destination(bounds);
        if point.0 < clip.x
            || point.1 < clip.y
            || point.0 >= clip.x + clip.width
            || point.1 >= clip.y + clip.height
        {
            return false;
        }
        let frame = self.frame(bounds, fit);
        let u = (point.0 - frame.x) / frame.width;
        let v = (point.1 - frame.y) / frame.height;
        if !(0.0..1.).contains(&u) || !(0.0..1.).contains(&v) {
            return false;
        }
        self.alpha.as_deref().is_none_or(|alpha| {
            let [width, height] = self.dimensions();
            let col = (width * u).to_usize().unwrap_or_default();
            let row = (height * v).to_usize().unwrap_or_default();
            alpha
                .get(row * self.width as usize + col)
                .is_some_and(|&value| value > 0)
        })
    }

    #[must_use]
    pub fn frame(&self, bounds: crate::document::Bounds, fit: Fit) -> crate::document::Bounds {
        let [w, h] = self.dimensions();
        let bounds = fit.destination(bounds);
        let sx = bounds.width / w;
        let sy = bounds.height / h;
        let scale = match fit {
            Fit::Stretch
            | Fit::Window {
                keep_aspect_ratio: false,
                ..
            } => return bounds,
            Fit::Crop(source) => {
                let width = bounds.width / source.width;
                let height = bounds.height / source.height;
                return crate::document::Bounds::new(
                    (-source.x).mul_add(width, bounds.x),
                    (-source.y).mul_add(height, bounds.y),
                    width,
                    height,
                );
            }
            Fit::Cover
            | Fit::Window {
                keep_aspect_ratio: true,
                ..
            } => sx.max(sy),
            Fit::Contain => sx.min(sy),
        };
        let width = w * scale;
        let height = h * scale;
        crate::document::Bounds::new(
            bounds.x + (bounds.width - width) / 2.,
            bounds.y + (bounds.height - height) / 2.,
            width,
            height,
        )
    }

    #[must_use]
    pub fn dimensions(&self) -> [f32; 2] {
        self.size()
            .map(|n| f32::from(u16::try_from(n).unwrap_or(u16::MAX)))
    }

    /// # Errors
    /// Rejects unreadable, unsupported or oversized image data.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err("image exceeds 12 MiB".into());
        }
        Self::try_from(STANDARD.encode(bytes))
    }

    #[must_use]
    pub const fn size(&self) -> [u32; 2] {
        [self.width, self.height]
    }

    #[must_use]
    pub fn pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    #[must_use]
    pub fn encoded(&self) -> &str {
        &self.data
    }

    #[must_use]
    pub fn mime(&self) -> &'static str {
        self.format.to_mime_type()
    }

    /// Исходные пиксели до обрезки и трансформаций. Готовый PNG сохраняет все исходные байты.
    ///
    /// # Errors
    /// Возвращает ошибку чтения оригинала или кодирования PNG.
    pub fn png(&self) -> Result<Vec<u8>, String> {
        let bytes = self.bytes()?;
        if self.format == ImageFormat::Png {
            return Ok(bytes);
        }
        let mut png = Cursor::new(Vec::new());
        decode(&bytes, self.format)?
            .write_to(&mut png, ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        Ok(png.into_inner())
    }

    /// # Errors
    /// Returns an error if decoding fails within the image memory limit.
    pub fn rgba(&self) -> Result<Vec<u8>, String> {
        Ok(decode(&self.bytes()?, self.format)?.into_rgba8().into_raw())
    }

    /// Преобразует сохранённое представление в байты исходного файла.
    fn bytes(&self) -> Result<Vec<u8>, String> {
        STANDARD
            .decode(&self.data)
            .map_err(|_| "invalid image data".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::{Bounds, Document, Kind},
        edit::Operation,
    };
    use serde_json::json;

    /// Изображения всех поддерживаемых форматов читаются в исходном размере без наложения на фон.
    #[test]
    fn fill_export_keeps_original_png_bytes_and_decodes_other_formats_without_resampling() {
        let photo = image::RgbImage::from_fn(3, 2, |x, y| {
            image::Rgb([
                if x == 0 { 255 } else { 25 },
                9,
                if y == 0 { 80 } else { 255 },
            ])
        });
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let mut source = Cursor::new(Vec::new());
            photo.write_to(&mut source, format).expect("fixture");
            let original = Raster::from_bytes(source.get_ref()).expect("read source");
            let encoded = original.png().expect("original fill");
            if format == ImageFormat::Png {
                assert_eq!(&encoded, source.get_ref());
            }
            let exported = Raster::from_bytes(&encoded).expect("read result");
            assert_eq!(exported.size(), [3, 2]);
            assert_eq!(exported.mime(), "image/png");
            assert_eq!(
                exported.rgba().expect("export"),
                original.rgba().expect("source")
            );
        }
    }

    #[test]
    fn native_pixels_must_match_size_and_fit_the_image_budget() {
        let pixel = [42, 17, 8, 151];
        let image = Raster::from_rgba([1, 1], [pixel].into_iter()).expect("one pixel");
        assert_eq!(image.mime(), "image/png");
        assert_eq!(image.rgba().expect("straight alpha"), pixel);
        for size in [[0, 1], [1, 0], [1, 2], [usize::MAX, 1], [8193, 1]] {
            assert!(Raster::from_rgba(size, [pixel].into_iter()).is_err());
        }
        let oversized = std::iter::repeat_n(pixel, 8192 * 4097);
        assert!(Raster::from_rgba([8192, 4097], oversized).is_err());
    }

    fn image() -> Raster {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbaImage::new(8, 4)
            .write_to(&mut bytes, ImageFormat::Png)
            .expect("fixture");
        Raster::from_bytes(bytes.get_ref()).expect("raster")
    }

    #[test]
    fn source_crop_translates_and_scales_the_original_without_disturbing_legacy_modes() {
        let raster = image();
        let frame = Bounds::new(12., 22., 100., 100.);
        for (fit, expected) in [
            (json!("cover"), Bounds::new(-38., 22., 200., 100.)),
            (json!("contain"), Bounds::new(12., 47., 100., 50.)),
            (json!("stretch"), frame),
            (
                json!({"crop":{"x":0.625,"y":0.25,"width":0.25,"height":0.5}}),
                Bounds::new(-238., -28., 400., 200.),
            ),
        ] {
            let mode = serde_json::from_value(fit.clone()).expect("valid fit");
            assert_eq!(raster.frame(frame, mode), expected);
            assert_eq!(serde_json::to_value(mode).expect("persisted"), fit);
        }
    }

    #[test]
    fn crop_must_be_nonempty_finite_and_inside_the_original() {
        assert!(Crop::try_from(Bounds::new(0.2, 0.1, 0.8, 0.9)).is_ok());
        assert!(Crop::try_from(Bounds::new(0.0, 0.0, Crop::MIN, Crop::MIN)).is_ok());
        assert!(Crop::try_from(Bounds::new(f32::NAN, 0., 0.5, 1.)).is_err());
        assert!(Crop::try_from(Bounds::new(0., 0., 1., f32::INFINITY)).is_err());
        for (x, y, w, h) in [
            (-0.1, 0., 0.5, 1.),
            (0., -0.1, 0.5, 1.),
            (0., 0., 0., 1.),
            (0., 0., 1., 0.),
            (0.6, 0., 0.5, 1.),
            (0., 0.7, 1., 0.5),
            (0., 0., 1e-20, 1.),
            (0., 0., 1., 1e-20),
        ] {
            let fit = json!({"crop":{"x":x,"y":y,"width":w,"height":h}});
            assert!(serde_json::from_value::<Fit>(fit.clone()).is_err(), "{fit}");
        }
        assert!(
            serde_json::from_value::<Fit>(json!({"crop":{
                "x":0,"y":0,"width":1,"height":1,"rotation":90
            }}))
            .is_err()
        );
    }

    /// При выходе за край кадра изображение и непрозрачная маска оставляют одинаковые поля.
    #[test]
    fn expanding_a_photo_preserves_the_window_and_its_mask_after_reopening() {
        let photo =
            Raster::from_rgba([8, 4], std::iter::repeat_n([126, 28, 30, 255], 32)).expect("photo");
        let layer = Bounds::new(10., 20., 120., 160.);
        let window = Fit::window(Bounds::new(0.25, 0.125, 0.5, 0.75), true).expect("position");
        let data = serde_json::to_value(window).expect("persist");
        let restored: Fit = serde_json::from_value(data).expect("reload");
        assert_eq!(
            restored.destination(layer),
            Bounds::new(40., 40., 60., 120.)
        );
        assert_eq!(
            photo.frame(layer, restored),
            Bounds::new(-50., 40., 240., 120.)
        );
        assert!(photo.contains(layer, restored, (40., 40.)));
        assert!(photo.contains(layer, restored, (99., 159.)));
        for point in [(39., 70.), (41., 39.), (100., 50.), (50., 160.)] {
            assert!(!photo.contains(layer, restored, point));
        }
        let stretched = Fit::window(Bounds::new(0.25, 0.125, 0.5, 0.75), false).expect("stretch");
        assert_eq!(
            photo.frame(layer, stretched),
            Bounds::new(40., 40., 60., 120.)
        );
        let inner = Fit::window(Bounds::new(-0.5, -1., 2., 4.), false).expect("crop");
        assert_eq!(
            inner,
            Fit::Crop(Crop::try_from(Bounds::new(0.25, 0.25, 0.5, 0.25)).expect("inside"))
        );
        let original = Bounds::new(0., 0., 1., 1.);
        assert_eq!(Fit::window(original, true), Ok(Fit::Cover));
        assert_eq!(Fit::window(original, false), Ok(Fit::Stretch));
    }

    /// Повреждённое размещение не должно превращаться в бесконечный масштаб после загрузки.
    #[test]
    fn invalid_image_windows_are_rejected_before_rendering() {
        for frame in [
            Bounds::new(-8193., 0., 1., 1.),
            Bounds::new(0., 8193., 1., 1.),
            Bounds::new(0., 0., 0., 1.),
            Bounds::new(0., 0., 1., 0.),
        ] {
            assert!(Fit::window(frame, true).is_err());
            let saved = json!({"window":{"bounds":frame}});
            assert!(serde_json::from_value::<Fit>(saved).is_err());
        }
    }

    #[test]
    fn alpha_hit_testing_uses_the_cropped_region_in_image_masks() {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbaImage::from_fn(8, 4, |x, y| {
            image::Rgba([255, 0, 0, if x >= 6 && y < 2 { 255 } else { 0 }])
        })
        .write_to(&mut bytes, ImageFormat::Png)
        .expect("mask fixture");
        let raster = Raster::from_bytes(bytes.get_ref()).expect("raster");
        let frame = Bounds::new(10., 20., 100., 100.);
        let crop = Fit::Crop(Crop::try_from(Bounds::new(0.5, 0., 0.5, 1.)).expect("crop"));
        assert!(raster.contains(frame, crop, (85., 45.)));
        assert!(!raster.contains(frame, crop, (35., 45.)));
        assert!(!raster.contains(frame, crop, (85., 95.)));
        assert!(!raster.contains(frame, Fit::Cover, (85., 45.)));
    }

    #[test]
    fn changing_the_crop_uses_one_reversible_edit_and_preserves_every_shared_pixel() {
        let insert = |id| {
            json!({"op":"insert","parent":"board","layer":{
                "id":id,"name":"Фото","kind":{"type":"image","asset":"photo"},
                "bounds":{"x":2,"y":3,"width":200,"height":120},"fill":"#FFFFFF"
            }})
        };
        let setup = serde_json::from_value::<Vec<Operation>>(json!([
            {"op":"add_image","id":"photo","image":image()},insert("one"),insert("two")
        ]))
        .expect("shared image");
        let base = Document::starter().apply(&setup).expect("placed").document;
        let edit = serde_json::from_value(json!({"op":"set","id":"one","fields":{
            "fit":{"crop":{"x":0.25,"y":0,"width":0.5,"height":1}}
        }}))
        .expect("crop");
        let changed = base.apply(&[edit]).expect("applied");
        let doc = &changed.document;
        assert_eq!(doc.layer("two"), base.layer("two"));
        assert!(std::sync::Arc::ptr_eq(
            &doc.images["photo"],
            &base.images["photo"]
        ));
        assert_eq!(
            doc.layer("one").expect("image").bounds,
            Bounds::new(2., 3., 200., 120.)
        );
        let roundtrip = serde_json::from_slice::<Document>(&serde_json::to_vec(doc).expect("save"))
            .expect("read");
        assert_eq!(roundtrip, *doc);
        let restored = roundtrip.revert(&changed.inverse).expect("undo");
        assert!(matches!(
            restored.document.layer("one").expect("restored").kind,
            Kind::Image {
                fit: Fit::Cover,
                ..
            }
        ));
        assert_eq!(restored.document, base);
        assert_eq!(
            restored
                .document
                .revert(&restored.inverse)
                .expect("redo")
                .document,
            *doc
        );
    }
}
