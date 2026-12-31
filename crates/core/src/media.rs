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
        let sx = bounds.width / w;
        let sy = bounds.height / h;
        let scale = match fit {
            Fit::Stretch => return bounds,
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
            Fit::Cover => sx.max(sy),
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

    /// # Errors
    /// Returns an error if decoding fails within the image memory limit.
    pub fn rgba(&self) -> Result<Vec<u8>, String> {
        let bytes = STANDARD
            .decode(&self.data)
            .map_err(|_| "invalid image data")?;
        Ok(decode(&bytes, self.format)?.into_rgba8().into_raw())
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
