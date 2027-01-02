//! Подбирает замену отсутствующим буквам без изменения гарнитуры в документе.
use super::{Appearance, Typesetter};
use harfrust::{Font, ShaperFont};
use unicode_segmentation::UnicodeSegmentation as _;

/// Разделяет текст только между графемами, сохраняя пары букв для кернинга и лигатур.
fn segments<'a>(
    text: &'a str,
    style: Appearance<'a>,
    family: &'a str,
    substitute: impl Fn(&str) -> bool,
) -> Vec<(&'a str, Appearance<'a>)> {
    let mut parts = Vec::new();
    let mut current = style;
    let mut start = 0;
    for (index, grapheme) in text.grapheme_indices(true) {
        let next = if substitute(grapheme) {
            family
        } else {
            style.family
        };
        if next != current.family {
            if index != start {
                parts.push((&text[start..index], current));
            }
            start = index;
            current = if next == style.family {
                style
            } else {
                regular(style, family)
            };
        }
    }
    parts.push((&text[start..], current));
    parts
}

/// Запасное начертание Penpot загружает отдельно в обычной насыщенности и без наклона.
const fn regular<'a>(style: Appearance<'a>, family: &'a str) -> Appearance<'a> {
    Appearance {
        family,
        weight: 400,
        italic: false,
        ..style
    }
}

/// Проверяет в карте шрифта все символы одной графемы, в том числе комбинируемые знаки.
fn covers(face: &ShaperFont<'_, '_>, text: &str) -> bool {
    text.chars()
        .all(|c| face.nominal_glyph(u32::from(c)).is_some())
}

impl Typesetter {
    /// Не загружает запасную гарнитуру, если все глифы доступны в запрошенном начертании.
    fn substitute(
        &mut self,
        text: &str,
        style: Appearance<'_>,
    ) -> Option<(Font, Font, &'static str)> {
        if style.family.is_empty() || text.is_ascii() || !crate::fonts::available(style.family) {
            return None;
        }
        let font = self.cached_font(style)?;
        if covers(&ShaperFont::new(font), text) {
            return None;
        }
        let primary = font.clone();
        let family = crate::fonts::fallback_family().filter(|name| *name != style.family)?;
        let replacement = self.cached_font(regular(style, family))?;
        Some((primary, replacement.clone(), family))
    }

    /// Разрешает только недостающие глифы для измерения, контуров и печати.
    pub fn font_runs<'a>(
        &mut self,
        text: &'a str,
        style: Appearance<'a>,
    ) -> impl DoubleEndedIterator<Item = (&'a str, Appearance<'a>)> + use<'a> {
        let resolved = self
            .substitute(text, style)
            .map(|(primary, replacement, family)| {
                let original = ShaperFont::new(&primary);
                let fallback = ShaperFont::new(&replacement);
                segments(text, style, family, |part| {
                    !covers(&original, part) && covers(&fallback, part)
                })
            });
        let plain = resolved.is_none().then_some((text, style));
        resolved.into_iter().flatten().chain(plain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Bounds, Layer};

    /// Создаёт подпись с ударением в середине латинского текста.
    fn caption(family: &str) -> Layer {
        let kind = serde_json::from_value(serde_json::json!({
            "type":"text","text":"office Е́жик 199","family":family,"size":18,"weight":700,
            "options":{"italic":true}
        }))
        .expect("caption");
        Layer::new(
            "caption",
            "Caption",
            kind,
            Bounds::new(0., 0., 240., 50.),
            "#1368BF",
        )
    }

    /// Соседние цифры и неподдерживаемые обеими гарнитурами эмодзи остаются в исходном оформлении.
    #[cfg(target_os = "macos")]
    #[test]
    fn fallback_preserves_italic_digits_and_leaves_unavailable_emoji_for_the_renderer() {
        let primary = ["Futura", "Zapfino"]
            .into_iter()
            .find(|f| crate::fonts::available(f))
            .expect("Latin italic");
        let replacement = crate::fonts::fallback_family().expect("Cyrillic regular");
        let layer = caption(primary);
        let style = layer.text_style().expect("text");
        let mut editor = Typesetter::default();
        let parts = editor
            .font_runs("office Е́жик 199 🚲", style)
            .map(|(text, resolved)| (text, resolved.family, resolved.weight, resolved.italic))
            .collect::<Vec<_>>();
        assert_eq!(
            parts,
            [
                ("office ", primary, 700, true),
                ("Е́жик", replacement, 400, false),
                (" 199 🚲", primary, 700, true)
            ]
        );
    }

    /// Независимо от набора шрифтов в системе графема с ударением остаётся целой.
    #[test]
    fn fallback_keeps_graphemes_and_leaves_latin_ligatures_and_price_digits_together() {
        let layer = caption("Latin");
        let style = layer.text_style().expect("text");
        let parts = segments("office Е́жик 199", style, "Cyrillic", |grapheme| {
            grapheme.starts_with(|c: char| ('А'..='я').contains(&c))
        });
        assert_eq!(
            parts
                .iter()
                .map(|(text, style)| (*text, style.family, style.weight, style.italic))
                .collect::<Vec<_>>(),
            [
                ("office ", "Latin", 700, true),
                ("Е́жик", "Cyrillic", 400, false),
                (" 199", "Latin", 700, true)
            ]
        );
        assert!(parts.iter().all(|(_, style)| style.fill == "#1368BF"));
        assert_eq!(layer.text_style().expect("unchanged").family, "Latin");
    }
}
