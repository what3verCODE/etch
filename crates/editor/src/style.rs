use eframe::egui::{self, Color32 as Color, FontData, FontDefinitions, FontFamily, FontId, Stroke};
use etch_core::{document::Kind, scene::Scene};
pub use etch_ui::*;
use fontdb::{Family, Query, Style, Weight};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Создаёт новую ось градиента и сохраняет точки цвета при смене его типа.
pub fn gradient(
    color: &str,
    current: &etch_core::gradient::Gradient,
    radial: bool,
) -> etch_core::gradient::Gradient {
    use etch_core::gradient::{Gradient, Ramp, Stop};
    let mut ramp = Ramp {
        start: if radial { [0.5, 0.5] } else { [0., 0.5] },
        end: [1., 0.5],
        width: 1.,
        stops: vec![
            Stop {
                offset: 0.,
                color: color.into(),
                opacity: 1.,
            },
            Stop {
                offset: 1.,
                color: if color.eq_ignore_ascii_case("#FFFFFF") {
                    "#101112"
                } else {
                    "#FFFFFF"
                }
                .into(),
                opacity: 1.,
            },
        ],
    };
    if let Some(previous) = current.ramp() {
        ramp.stops.clone_from(&previous.stops);
    }
    if radial {
        Gradient::Radial(ramp)
    } else {
        Gradient::Linear(ramp)
    }
}

/// Для базового прямого шрифта интерфейс уже загрузил обычную и жирную насыщенность.
const fn uses_document_font(family: &str, weight: u16, italic: bool) -> bool {
    !family.is_empty() || italic || !matches!(weight, 400 | 700)
}

pub struct Fonts {
    requests: BTreeSet<(String, u16, bool)>,
    pub definitions: FontDefinitions,
}

impl Fonts {
    /// Переиспользует загруженные шрифты, пока совпадают гарнитуры, веса и наклоны.
    pub fn for_scenes(
        scenes: &[Arc<Scene>],
        previous: Option<&Arc<Self>>,
    ) -> Result<Arc<Self>, String> {
        let mut names = BTreeSet::new();
        for item in scenes.iter().flat_map(|scene| &scene.items) {
            let Kind::Text {
                family,
                weight,
                options,
                ranges,
                ..
            } = &item.layer.kind
            else {
                continue;
            };
            let base = (family.as_str(), *weight, options.italic);
            let overrides = ranges.iter().map(|range| {
                let local = &range.style;
                (
                    local.family.as_deref().unwrap_or(family),
                    local.weight.unwrap_or(*weight),
                    local.italic.unwrap_or(options.italic),
                )
            });
            names.extend(
                std::iter::once(base)
                    .chain(overrides)
                    .filter(|&(name, weight, italic)| uses_document_font(name, weight, italic)),
            );
        }
        if let Some(old) = previous
            && old
                .requests
                .iter()
                .map(|(family, weight, italic)| (family.as_str(), *weight, *italic))
                .eq(names.iter().copied())
        {
            return Ok(Arc::clone(old));
        }
        let requests = names
            .into_iter()
            .map(|(name, weight, italic)| (name.to_owned(), weight, italic))
            .collect();
        let definitions = fonts(&requests)?;
        Ok(Arc::new(Self {
            requests,
            definitions,
        }))
    }
}

/// Загружает выбранный файл и его индекс в коллекции. При отсутствии курсива fontdb
/// возвращает прямой шрифт, для которого окно сохраняет искусственный наклон.
fn load_face(names: &[&str], weight: Weight, italic: bool) -> Option<(Arc<FontData>, bool)> {
    let db = etch_exchange::fonts::database();
    let families: Vec<_> = names.iter().copied().map(Family::Name).collect();
    let id = db.query(&Query {
        families: &families,
        weight,
        style: if italic { Style::Italic } else { Style::Normal },
        ..Query::default()
    })?;
    let slanted = db.face(id)?.style != Style::Normal;
    db.with_face_data(id, |bytes, index| {
        let mut font = FontData::from_owned(bytes.to_vec());
        font.index = index;
        (Arc::new(font), slanted)
    })
}

/// В окно попадают только варианты, которые использует текущая проекция документа.
fn fonts(requests: &BTreeSet<(String, u16, bool)>) -> Result<FontDefinitions, String> {
    let load = |names: &[&str], weight| load_face(names, weight, false).map(|(font, _)| font);
    let sans = [
        "Segoe UI",
        "Arial",
        "Helvetica",
        "DejaVu Sans",
        "Liberation Sans",
        "Noto Sans",
        "Ubuntu",
    ];
    let normal =
        load(&sans, Weight::NORMAL).ok_or("Установи системный шрифт с поддержкой кириллицы")?;
    let bold = load(&sans, Weight::BOLD).unwrap_or_else(|| Arc::clone(&normal));
    let mono = load(
        &[
            "Cascadia Mono",
            "Consolas",
            "Menlo",
            "DejaVu Sans Mono",
            "Hack",
        ],
        Weight::NORMAL,
    )
    .unwrap_or_else(|| Arc::clone(&normal));
    let mut fonts = FontDefinitions::empty();
    fonts.font_data.insert("ui".into(), normal);
    fonts.font_data.insert("bold".into(), bold);
    fonts.font_data.insert("mono".into(), mono);
    fonts
        .families
        .insert(FontFamily::Proportional, vec!["ui".into()]);
    fonts
        .families
        .insert(FontFamily::Monospace, vec!["mono".into(), "ui".into()]);
    fonts.families.insert(
        FontFamily::Name("strong".into()),
        vec!["bold".into(), "ui".into()],
    );
    // В Penpot к основному начертанию добавляется прямой Noto Sans 400 для кириллицы.
    let replacement = if let Some(face) = load(&["Noto Sans"], Weight::NORMAL) {
        fonts.font_data.insert("fallback".into(), face);
        "fallback"
    } else {
        "ui"
    };
    for (name, weight, italic) in requests {
        let names = if name.is_empty() {
            &sans[..]
        } else {
            &[name.as_str()]
        };
        let face = load_face(names, Weight(*weight), *italic);
        let has_italic = *italic && face.as_ref().is_some_and(|(_, slanted)| *slanted);
        let family = family_id(name, *weight, has_italic);
        let mut order = vec![if *weight >= 600 {
            "bold".to_owned()
        } else {
            "ui".to_owned()
        }];
        if let Some((face, _)) = face {
            if !name.is_empty() && order[0] != replacement {
                order.insert(0, replacement.into());
            }
            fonts.font_data.insert(family.clone(), face);
            order.insert(0, family.clone());
        }
        fonts
            .families
            .insert(FontFamily::Name(family.into()), order);
    }
    if let Some(symbol) = load(
        &["Segoe UI Symbol", "Apple Symbols", "DejaVu Sans"],
        Weight::NORMAL,
    ) {
        fonts.font_data.insert("symbol".into(), symbol);
        for family in fonts.families.values_mut() {
            family.push("symbol".into());
        }
    }
    Ok(fonts)
}

/// Имя в кеше окна отличает реальный курсив от прямого начертания того же веса.
fn family_id(family: &str, weight: u16, italic: bool) -> String {
    let kind = if italic {
        "document-italic"
    } else {
        "document"
    };
    format!("{kind}:{weight}:{family}")
}

/// При ручном вводе раньше загрузки нового начертания можно использовать имеющееся прямое.
pub fn text_font(
    fonts: &Fonts,
    style: etch_core::text::Appearance<'_>,
    scale: f32,
) -> (FontId, bool) {
    let size = (style.size * scale).clamp(0.1, 512.);
    for italic in [true, false] {
        if italic && !style.italic || !uses_document_font(style.family, style.weight, italic) {
            continue;
        }
        let family = FontFamily::Name(family_id(style.family, style.weight, italic).into());
        if fonts.definitions.families.contains_key(&family) {
            return (FontId::new(size, family), style.italic && !italic);
        }
    }
    (font(size, style.weight >= 600), style.italic)
}

/// В egui обратный порядок кластеров нарушает соответствие между символами и глифами.
pub fn append_text(job: &mut egui::text::LayoutJob, text: &str, format: egui::TextFormat) {
    use egui::epaint::text::{ByteIndex, LayoutSection};
    let mut start = ByteIndex(job.text.len());
    job.text.push_str(text);
    if !etch_core::text::Direction::Ltr.needs_reordering(text) {
        job.sections
            .push(LayoutSection::new(start..ByteIndex(job.text.len()), format));
        return;
    }
    // Обычный append склеивает соседние участки одинакового цвета и снова меняет порядок букв.
    for segment in etch_core::text::display_segments(text) {
        let end = start + segment.len();
        job.sections
            .push(LayoutSection::new(start..end, format.clone()));
        start = end;
    }
}

/// Общий способ рисования букв на холсте и в открытом поле.
pub fn text_format(
    fonts: &Fonts,
    style: etch_core::text::Appearance<'_>,
    scale: f32,
    tint: Color,
) -> egui::TextFormat {
    use etch_core::text::Decoration;
    let (font, synthetic_italic) = text_font(fonts, style, scale);
    let size = font.size;
    let mut format = egui::TextFormat::simple(font, tint);
    format.line_height = Some(size * style.line_height);
    format.extra_letter_spacing = style.tracking * scale;
    format.italics = synthetic_italic;
    let line = Stroke::new((size / 15.).max(0.5), tint);
    match style.decoration {
        Decoration::None => (),
        Decoration::Underline => format.underline = line,
        Decoration::Strikethrough => format.strikethrough = line,
    }
    format
}

pub fn color(value: &str) -> Color {
    let [r, g, b] = etch_core::document::rgb(value).unwrap_or([255, 0, 180]);
    Color::from_rgb(r, g, b)
}
