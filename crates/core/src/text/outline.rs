//! Glyph curves for editable text used as a shape or mask.
use super::{Typesetter, reflow};
use crate::document::{Kind, Layer};
use harfrust::{
    Font, GlyphId,
    font::glyph::outline::{DrawMemory, DrawOptions, PathElement},
};
use kurbo::{Affine, BezPath, Point};

pub fn outline(layer: &Layer) -> Result<BezPath, String> {
    let Kind::Text {
        ranges, options, ..
    } = &layer.kind
    else {
        return Err("invalid text operand".into());
    };
    let base = layer.text_style().ok_or("invalid text operand")?;
    let ranges = super::ranges::metric_ranges(layer, ranges);
    let mut typesetter = Typesetter::default();
    let lines = layer.layout_lines()?;
    let mut result = BezPath::new();
    let mut runs = super::RunCursor::default();
    let mut paragraph = 0;
    for line in lines.iter() {
        let (_, direction) = options.line_options(line, &mut paragraph);
        let mut path = BezPath::new();
        let mut width = 0.;
        for run in runs.visual_line(&line.text, base, &ranges, direction) {
            let mut pieces = typesetter.font_runs(&run.text, run.style);
            while let Some((part, style)) = if run.rtl {
                pieces.next_back()
            } else {
                pieces.next()
            } {
                let font = typesetter
                    .cached_font(style)
                    .ok_or("no available outline font")?;
                let scale = f64::from(style.size) / f64::from(font.units_per_em());
                let descent =
                    f64::from(reflow::line_metrics(font).map_or(0., |(_, bottom)| bottom)) * scale;
                let (letters, advance) =
                    glyphs(font, part, run.rtl, scale, f64::from(style.tracking))?;
                if letters.elements().len() + path.elements().len() + result.elements().len()
                    > 16384
                {
                    return Err("text mask is too complex".into());
                }
                path.extend((Affine::translate((width, descent)) * letters).iter());
                width += advance;
            }
        }
        let fit = if width > 0. {
            f64::from(line.bounds.width) / width
        } else {
            1.
        };
        let offset = Affine::translate((
            f64::from(layer.bounds.x + line.bounds.x),
            f64::from(layer.bounds.y + line.bounds.y),
        ));
        result.extend((offset * Affine::scale_non_uniform(fit, 1.) * path).iter());
    }
    Ok(result)
}

fn glyphs(
    font: &Font,
    text: &str,
    rtl: bool,
    scale: f64,
    tracking: f64,
) -> Result<(BezPath, f64), String> {
    let direction = if rtl {
        harfrust::Direction::RightToLeft
    } else {
        harfrust::Direction::LeftToRight
    };
    let shaped = reflow::shape(font, text, direction)?;
    let positions = shaped.glyph_positions();
    let advance = |dx: i32| f64::from(dx).mul_add(scale, tracking);
    let collection = font.outline_glyphs();
    let mut path = BezPath::new();
    let mut cursor = 0.;
    let mut elements = Vec::new();
    for (glyph, pos) in shaped.glyph_infos().iter().zip(positions) {
        let shape = collection
            .get(GlyphId::new(glyph.glyph_id))
            .ok_or("missing glyph outline")?;
        elements.clear();
        shape
            .draw(&DrawOptions::new(), DrawMemory::Scratch, &mut elements)
            .map_err(|error| format!("could not trace glyph: {error:?}"))?;
        if elements.len() + path.elements().len() > 16384 {
            return Err("text mask is too complex".into());
        }
        let point = |x: f32, y: f32| {
            Point::new(
                (f64::from(x) + f64::from(pos.x_offset)).mul_add(scale, cursor),
                -(f64::from(y) + f64::from(pos.y_offset)) * scale,
            )
        };
        for &element in &elements {
            match element {
                PathElement::MoveTo { x, y } => path.move_to(point(x, y)),
                PathElement::LineTo { x, y } => path.line_to(point(x, y)),
                PathElement::QuadTo { cx0, cy0, x, y } => {
                    path.quad_to(point(cx0, cy0), point(x, y));
                }
                PathElement::CurveTo {
                    cx0,
                    cy0,
                    cx1,
                    cy1,
                    x,
                    y,
                } => path.curve_to(point(cx0, cy0), point(cx1, cy1), point(x, y)),
                PathElement::Close => path.close_path(),
            }
        }
        cursor += advance(pos.x_advance);
    }
    Ok((path, cursor))
}
