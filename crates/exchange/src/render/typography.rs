use super::xml;
use etch_core::text::{Appearance, Decoration, RunCursor, TextRange};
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
        r#" font-style="{slant}" text-decoration="{}" font-size="{}" font-weight="{}" letter-spacing="{}" font-family="{family}Segoe UI, Arial, Helvetica, DejaVu Sans, sans-serif""#,
        decoration(underline),
        style.size,
        style.weight,
        style.tracking
    )
}

pub fn content(
    svg: &mut String,
    text: &str,
    base: Appearance<'_>,
    ranges: &[TextRange],
    cursor: &mut RunCursor,
) -> std::fmt::Result {
    let fragment = text.trim_start_matches('\n');
    if ranges.is_empty() {
        svg.push_str(&xml(&base.case.render(fragment)));
        return Ok(());
    }
    for (part, style, local) in cursor.line(text, base, ranges) {
        svg.push_str("<tspan");
        attributes(svg, style, style.decoration)?;
        if let Some(local) = local {
            if let Some(color) = &local.fill {
                write!(svg, r#" fill="{}""#, xml(color))?;
            }
            if let Some(alpha) = local.fill_opacity {
                write!(svg, r#" fill-opacity="{alpha}""#)?;
            }
        }
        write!(svg, ">{}</tspan>", xml(&part))?;
    }
    Ok(())
}
