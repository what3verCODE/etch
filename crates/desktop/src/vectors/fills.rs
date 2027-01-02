//! Prepare color fields on the document worker and share equal gradients.
use crate::{style::color, worker::Picture};
use eframe::egui::{Color32, ColorImage};
use etch_core::{document::Layer, gradient::Gradient, scene::Scene};
use std::{collections::HashMap, sync::Arc};

/// Для обычной фотографии уже есть прямой вывод текстуры без триангуляции.
pub(super) fn photo_stack(layer: &Layer) -> bool {
    layer.fill_image.is_some()
        || (!layer.additional_fills.is_empty() && layer.fill_images().next().is_some())
}

pub fn textured(layer: &Layer) -> bool {
    !matches!(layer.kind, etch_core::document::Kind::Text { .. })
        && (photo_stack(layer) || layer.fills().any(|(_, _, g)| !g.is_none()))
}

pub fn solid(layer: &Layer, opacity: f32) -> Color32 {
    if layer.additional_fills.is_empty() {
        return color(&layer.fill).gamma_multiply(layer.fill_opacity * opacity);
    }
    layer
        .fills()
        .rev()
        .fold(Color32::TRANSPARENT, |base, (hex, alpha, _)| {
            base.blend(color(hex).gamma_multiply(alpha))
        })
        .gamma_multiply(opacity)
}

#[derive(PartialEq, Eq, Hash)]
enum Key {
    Single(GradientKey),
    Stack(Vec<Paint>),
}

#[derive(PartialEq, Eq, Hash)]
enum Paint {
    Color(Color32),
    Gradient { key: GradientKey, axes: [u32; 5] },
}

impl Paint {
    fn new((hex, opacity, gradient): (&str, f32, &Gradient)) -> Self {
        let Some(ramp) = gradient.ramp() else {
            return Self::Color(color(hex).gamma_multiply(opacity));
        };
        Self::Gradient {
            key: GradientKey::new(gradient, ramp, opacity),
            axes: [
                ramp.start[0],
                ramp.start[1],
                ramp.end[0],
                ramp.end[1],
                ramp.width,
            ]
            .map(f32::to_bits),
        }
    }

    fn sample(&self, gradient: &Gradient, point: [f32; 2]) -> Color32 {
        match self {
            Self::Color(value) => *value,
            Self::Gradient { key, .. } => {
                let [u, v] = gradient.uv(point);
                key.sample(if key.radial {
                    (u - 0.5).hypot(v - 0.5) * 2.
                } else {
                    u
                })
            }
        }
    }
}

/// Подготавливает точки и прозрачность один раз на фрагмент, как при заполнении векторного контура.
pub fn sampler<'a>(paint: (&str, f32, &'a Gradient)) -> impl Fn([f32; 2]) -> Color32 + use<'a> {
    let gradient = paint.2;
    let field = Paint::new(paint);
    move |point| field.sample(gradient, point)
}

#[derive(PartialEq, Eq, Hash)]
struct GradientKey {
    radial: bool,
    stops: Vec<(u32, Color32)>,
}

impl GradientKey {
    fn new(gradient: &Gradient, ramp: &etch_core::gradient::Ramp, opacity: f32) -> Self {
        Self {
            radial: matches!(gradient, Gradient::Radial(_)),
            stops: ramp
                .stops
                .iter()
                .map(|stop| {
                    (
                        stop.offset.to_bits(),
                        color(&stop.color).gamma_multiply(opacity * stop.opacity),
                    )
                })
                .collect(),
        }
    }

    fn sample(&self, t: f32) -> Color32 {
        let i = self
            .stops
            .partition_point(|(offset, _)| f32::from_bits(*offset) <= t);
        if i == 0 {
            return self.stops[0].1;
        }
        let (start, left) = self.stops[i - 1];
        let Some(&(end, right)) = self.stops.get(i) else {
            return left;
        };
        let lo = f32::from_bits(start);
        left.lerp_to_gamma(right, (t - lo) / (f32::from_bits(end) - lo))
    }
}

/// A single gradient can reuse its ramp across different axes. A stack is
/// sampled in local box coordinates, so all of its axes affect the cache key.
impl Key {
    fn image(&self, layer: &Layer, side: u16) -> ColorImage {
        match self {
            Self::Single(key) if !key.radial => {
                let width = side.saturating_mul(side).min(512);
                let pixels = (0..width)
                    .map(|x| key.sample(f32::from(x) / f32::from(width - 1)))
                    .collect();
                ColorImage::new([width.into(), 1], pixels)
            }
            Self::Single(key) => square(side, |[x, y]| key.sample((x - 0.5).hypot(y - 0.5) * 2.)),
            Self::Stack(key) => {
                let paints: Vec<_> = key
                    .iter()
                    .zip(layer.fills().rev().map(|(_, _, gradient)| gradient))
                    .collect();
                square(side, |p| {
                    paints
                        .iter()
                        .fold(Color32::TRANSPARENT, |base, (paint, gradient)| {
                            base.blend(paint.sample(gradient, p))
                        })
                })
            }
        }
    }
}

fn square(side: u16, sample: impl Fn([f32; 2]) -> Color32) -> ColorImage {
    let fraction = |n: u16| f32::from(n) / f32::from(side - 1);
    let mut pixels = Vec::with_capacity(usize::from(side).pow(2));
    for y in 0..side {
        for x in 0..side {
            pixels.push(sample([fraction(x), fraction(y)]));
        }
    }
    ColorImage::new([side.into(); 2], pixels)
}

pub(super) struct Textures {
    cache: HashMap<Key, Arc<Picture>>,
    pub(super) side: u16,
}

impl Textures {
    pub(super) fn for_scenes(scenes: &[Arc<Scene>]) -> Self {
        // Bound both the CPU staging images and texture uploads even when every
        // gradient is unique. Powers of two keep unrelated edits cacheable.
        let count = scenes
            .iter()
            .flat_map(|scene| &scene.items)
            .map(|item| {
                (if photo_stack(&item.layer) {
                    item.layer.fills().filter(|(_, _, g)| !g.is_none()).count()
                } else {
                    usize::from(textured(&item.layer))
                }) + item
                    .layer
                    .visible_strokes()
                    .filter(|line| !line.gradient.is_none())
                    .count()
            })
            .sum::<usize>();
        let size = (16_777_216_usize / count.max(1)).isqrt().clamp(8, 256);
        Self {
            cache: HashMap::new(),
            side: 1 << size.ilog2(),
        }
    }

    pub(super) fn get(&mut self, layer: &Layer) -> Option<Arc<Picture>> {
        if layer.additional_fills.is_empty() {
            return self.single(layer, &layer.gradient);
        }
        textured(layer).then(|| {
            self.picture(
                layer,
                Key::Stack(layer.fills().rev().map(Paint::new).collect()),
            )
        })
    }

    /// Разные направления обводки и заливки используют одну палитру, координаты задаются вершинами.
    pub(super) fn single(&mut self, layer: &Layer, gradient: &Gradient) -> Option<Arc<Picture>> {
        let key = Key::Single(GradientKey::new(gradient, gradient.ramp()?, 1.));
        Some(self.picture(layer, key))
    }

    fn picture(&mut self, layer: &Layer, key: Key) -> Arc<Picture> {
        let image = self
            .cache
            .entry(key)
            .or_insert_with_key(|k| Arc::new(Picture::from_pixels(k.image(layer, self.side))));
        Arc::clone(image)
    }
}
