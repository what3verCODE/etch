use etch_core::{document::Bounds, gradient::Gradient, scene::Item};
use std::borrow::Cow;
use std::fmt::{self, Write as _};

pub(super) fn paint<'a>(
    svg: &mut String,
    bounds: Bounds,
    index: impl fmt::Display,
    color: &'a str,
    gradient: &Gradient,
) -> Result<Cow<'a, str>, fmt::Error> {
    let Some(ramp) = gradient.ramp() else {
        return Ok(Cow::Borrowed(color));
    };
    let [xx, xy, yx, yy, tx, ty] = ramp.matrix(bounds);
    let (tag, attrs) = if matches!(gradient, Gradient::Radial(_)) {
        ("radialGradient", r#"cx="0" cy="0" r="1""#)
    } else {
        ("linearGradient", r#"x1="0" y1="0" x2="1" y2="0""#)
    };
    write!(
        svg,
        r#"<defs><{tag} id="fill{index}" {attrs} gradientUnits="userSpaceOnUse" gradientTransform="matrix({xx} {xy} {yx} {yy} {tx} {ty})">"#
    )?;
    for stop in &ramp.stops {
        write!(
            svg,
            r#"<stop offset="{}" stop-color="{}" stop-opacity="{}"/>"#,
            stop.offset, stop.color, stop.opacity
        )?;
    }
    write!(svg, "</{tag}></defs>")?;
    Ok(Cow::Owned(format!("url(#fill{index})")))
}

/// Compositing the colors before clipping keeps antialiased edges from building
/// up alpha. The primary paint is inherited from the layer's outer group.
pub(super) fn stack(
    svg: &mut String,
    item: &Item,
    index: usize,
    artwork: &mut super::Artwork<'_>,
    shape: impl FnOnce(&mut String) -> fmt::Result,
) -> fmt::Result {
    let extra = &item.layer.additional_fills;
    let primary = item.layer.primary_image();
    if extra.is_empty() && primary.is_none() {
        return shape(svg);
    }
    write!(svg, r#"<clipPath id="paints{index}">"#)?;
    shape(svg)?;
    let mut inline = matches!(artwork.format, super::Format::Svg).then_some(&mut artwork.images);
    write!(
        svg,
        r#"</clipPath><g data-etch-fills="1" clip-path="url(#paints{index})">"#
    )?;
    let b = item.layer.paint_bounds(item.bounds);
    // Keep the edge coverage of each paint rectangle outside the clip.
    let area = format!(
        r#"x="{}" y="{}" width="{}" height="{}""#,
        b.x - 1.,
        b.y - 1.,
        b.width + 2.,
        b.height + 2.
    );
    for (slot, fill) in extra.iter().enumerate().rev() {
        if let Some(photo) = &fill.image {
            super::image_use(
                svg,
                artwork.document,
                inline.as_deref_mut(),
                photo.source(),
                item.bounds,
                fill.opacity,
                format_args!("{index}-{slot}"),
            )?;
            continue;
        }
        let color = paint(
            svg,
            item.bounds,
            format_args!("{index}-{slot}"),
            &fill.color,
            &fill.gradient,
        )?;
        write!(
            svg,
            r#"<rect {area} fill="{color}" fill-opacity="{}"/>"#,
            fill.opacity
        )?;
    }
    if let Some((asset, fit)) = primary {
        super::image_use(
            svg,
            artwork.document,
            inline,
            (asset, fit),
            item.bounds,
            item.layer.fill_opacity,
            index,
        )?;
    } else {
        write!(svg, "<rect {area}/>")?;
    }
    svg.push_str("</g>");
    Ok(())
}
