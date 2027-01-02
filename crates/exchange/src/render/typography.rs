use super::xml;
use etch_core::text::{Appearance, Decoration, RunCursor, TextRange, Typesetter};
use std::fmt::Write as _;

const fn decoration(kind: Decoration) -> &'static str {
    match kind {
        Decoration::None => "none",
        Decoration::Underline => "underline",
        Decoration::Strikethrough => "line-through",
    }
}

pub fn attributes(
    svg: &mut String,
    style: Appearance<'_>,
    underline: Decoration,
) -> std::fmt::Result {
    let slant = if style.italic { "italic" } else { "normal" };
    let family = if style.family.is_empty() {
        String::new()
    } else {
        format!("{}, ", xml(style.family))
    };
    write!(
        svg,
        r#" font-style="{slant}" text-decoration="{}" font-size="{}" font-weight="{}" letter-spacing="{}" font-family="{family}Segoe UI, Arial, Helvetica, DejaVu Sans, Liberation Sans, Noto Sans, Ubuntu, sans-serif""#,
        decoration(underline),
        style.size,
        style.weight,
        style.tracking
    )
}

/// Пишет только отсутствующие графемы запасным прямым начертанием, оставляя выбор автора на родительском фрагменте.
fn letters(
    svg: &mut String,
    text: &str,
    style: Appearance<'_>,
    fonts: &mut Typesetter,
) -> std::fmt::Result {
    for (part, resolved) in fonts.font_runs(text, style) {
        if resolved.family == style.family {
            svg.push_str(&xml(part));
        } else {
            write!(
                svg,
                r#"<tspan font-family="{}" font-style="normal" font-weight="400">{}</tspan>"#,
                xml(resolved.family),
                xml(part)
            )?;
        }
    }
    Ok(())
}

pub fn content(
    svg: &mut String,
    text: &str,
    base: Appearance<'_>,
    ranges: &[TextRange],
    cursor: &mut RunCursor,
    paint_runs: Option<usize>,
    fonts: &mut Typesetter,
) -> std::fmt::Result {
    let fragment = text.trim_start_matches('\n');
    if ranges.is_empty() {
        return letters(svg, &base.case.render(fragment), base, fonts);
    }
    for (part, style, local) in cursor.line(text, base, ranges) {
        svg.push_str("<tspan");
        attributes(svg, style, style.decoration)?;
        if let (Some(index), Some(range)) = (paint_runs, local) {
            let local = &range.style;
            if !local.gradient.is_none() {
                write!(svg, r#" fill="url(#fillspan{index}-{})""#, range.start)?;
            } else if let Some(color) = &local.fill {
                write!(svg, r#" fill="{}""#, xml(color))?;
            }
            if let Some(alpha) = local.fill_opacity {
                write!(svg, r#" fill-opacity="{alpha}""#)?;
            }
        }
        svg.push('>');
        letters(svg, &part, style, fonts)?;
        svg.push_str("</tspan>");
    }
    Ok(())
}
