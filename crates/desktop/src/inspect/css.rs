use super::{fills, outlines, paints};
use crate::panels::decimal;
use etch_core::{
    document::{Alignment, Kind, Layer, Pattern},
    effects::Style,
    gradient::Gradient,
    layout::{Align, Direction, Edges, Justify, Layout, Track},
    media::Fit,
    scene::{Item, Scene},
    text::{self, Decoration, LetterCase},
};

pub(super) fn blocks(item: &Item, scene: &Scene) -> [(&'static str, Vec<String>); 4] {
    [
        ("РАЗМЕРЫ И ПОЛОЖЕНИЕ", geometry(item, scene)),
        ("КОМПОНОВКА", layout(&item.layer.layout)),
        ("ОФОРМЛЕНИЕ", appearance(&item.layer)),
        ("ТИПОГРАФИКА", typography(&item.layer)),
    ]
}

fn geometry(item: &Item, scene: &Scene) -> Vec<String> {
    let layer = &item.layer;
    let bounds = layer.bounds;
    let mut css = vec![];
    if item.managed(scene) {
        css.push("position: relative;".into());
        if layer.item.margin != Edges::default() {
            css.push(format!("margin: {};", edges(layer.item.margin)));
        }
        let grid = item
            .parent
            .is_some_and(|parent| matches!(scene.items[parent].layer.layout, Layout::Grid { .. }));
        if let Some(value) = layer.item.align {
            css.push(format!("align-self: {};", alignment(value)));
        }
        if grid && let Some(value) = layer.item.justify {
            css.push(format!("justify-self: {};", alignment(value)));
        }
        if grid && let Some(cell) = layer.item.cell {
            css.push(format!(
                "grid-column: {} / span {};",
                cell.column, cell.column_span
            ));
            css.push(format!("grid-row: {} / span {};", cell.row, cell.row_span));
        }
    } else {
        css.push("position: absolute;".into());
        css.push(format!("left: {}px;", bounds.x));
        css.push(format!("top: {}px;", bounds.y));
    }
    css.push(format!("width: {}px;", bounds.width));
    css.push(format!("height: {}px;", bounds.height));
    for (name, value) in [
        ("min-width", layer.item.min_width),
        ("max-width", layer.item.max_width),
        ("min-height", layer.item.min_height),
        ("max-height", layer.item.max_height),
    ] {
        if let Some(px) = value {
            css.push(format!("{name}: {px}px;"));
        }
    }
    if matches!(layer.kind, Kind::Text { .. })
        || matches!(layer.kind, Kind::Board { .. }) && !layer.show_content
    {
        css.push("overflow: hidden;".into());
    }
    let transform = layer.transform;
    if !transform.is_identity() {
        let mut operations = vec![];
        if transform.rotation != 0. {
            operations.push(format!("rotate({}deg)", transform.rotation));
        }
        if transform.flip_x {
            operations.push("scaleX(-1)".into());
        }
        if transform.flip_y {
            operations.push("scaleY(-1)".into());
        }
        css.push(format!("transform: {};", operations.join(" ")));
    }
    css
}

fn edges(value: Edges) -> String {
    format!(
        "{}px {}px {}px {}px",
        value.top, value.right, value.bottom, value.left
    )
}

fn tracks(values: &[Track]) -> String {
    values
        .iter()
        .map(|track| match track {
            Track::Auto => "auto".into(),
            Track::Fraction { value } => format!("{value}fr"),
            Track::Pixels { value } => format!("{value}px"),
            Track::Percent { value } => format!("{value}%"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

const fn alignment(value: Align) -> &'static str {
    match value {
        Align::Start => "start",
        Align::Center => "center",
        Align::End => "end",
        Align::Stretch => "stretch",
    }
}

const fn justify(value: Justify) -> &'static str {
    match value {
        Justify::Start => "start",
        Justify::Center => "center",
        Justify::End => "end",
        Justify::SpaceBetween => "space-between",
        Justify::SpaceAround => "space-around",
        Justify::SpaceEvenly => "space-evenly",
        Justify::Stretch => "stretch",
    }
}

fn layout(value: &Layout) -> Vec<String> {
    let mut css = vec![];
    let settings = match value {
        Layout::Free => return css,
        Layout::Flex {
            direction,
            wrap,
            settings,
        } => {
            let flow = match direction {
                Direction::Row => "row",
                Direction::RowReverse => "row-reverse",
                Direction::Column => "column",
                Direction::ColumnReverse => "column-reverse",
            };
            css.push("display: flex;".into());
            css.push(format!("flex-direction: {flow};"));
            if *wrap {
                css.push("flex-wrap: wrap;".into());
            }
            settings
        }
        Layout::Grid {
            columns,
            rows,
            settings,
        } => {
            css.push("display: grid;".into());
            css.push(format!("grid-template-columns: {};", tracks(columns)));
            if !rows.is_empty() {
                css.push(format!("grid-template-rows: {};", tracks(rows)));
            }
            if let Some(value) = settings.justify_items {
                css.push(format!("justify-items: {};", alignment(value)));
            }
            settings
        }
    };
    css.push(format!("align-items: {};", alignment(settings.align)));
    css.push(format!("justify-content: {};", justify(settings.justify)));
    css.push(format!("align-content: {};", justify(settings.lines)));
    css.push(format!("padding: {};", edges(settings.padding)));
    css.push(format!(
        "gap: {}px {}px;",
        settings.gap.row, settings.gap.column
    ));
    css
}

fn paint(hex: &str, opacity: f32) -> String {
    if opacity < 1. {
        format!("rgb(from {hex} r g b / {opacity})")
    } else {
        hex.into()
    }
}

fn background(layer: &Layer) -> String {
    let mut active = fills(layer).peekable();
    let mut backgrounds = Vec::new();
    while let Some((color, opacity, gradient)) = active.next() {
        let Some(ramp) = gradient.ramp() else {
            let solid = paint(color, opacity);
            // Only the last active CSS background can be a plain color.
            backgrounds.push(if active.peek().is_some() {
                format!("linear-gradient({solid}, {solid})")
            } else {
                solid
            });
            continue;
        };
        backgrounds.push(background_gradient(
            layer,
            ramp,
            matches!(gradient, Gradient::Linear(_)),
            opacity,
        ));
    }
    if backgrounds.is_empty() {
        "transparent".into()
    } else {
        backgrounds.join(", ")
    }
}

fn background_gradient(
    layer: &Layer,
    ramp: &etch_core::gradient::Ramp,
    linear: bool,
    opacity: f32,
) -> String {
    let [x, y] = ramp.start;
    let [dx, dy] = [ramp.end[0] - x, ramp.end[1] - y];
    let (width, height) = (layer.bounds.width, layer.bounds.height);
    let (header, start, span) = if linear {
        // The design uses normalized box coordinates. CSS runs between the
        // extreme projections of the four corners along the gradient axis.
        let angle = (dx / width)
            .atan2(-dy / height)
            .to_degrees()
            .rem_euclid(360.);
        let length = dx.abs() + dy.abs();
        let offset = dx.mul_add(x, dy * y) - dx.min(0.) - dy.min(0.);
        (
            format!("linear-gradient({}deg", decimal(angle)),
            offset / length,
            dx.mul_add(dx, dy * dy) / length,
        )
    } else {
        let rx = width * dx.hypot(dy * ramp.width);
        let ry = height * dy.hypot(dx * ramp.width);
        (
            format!(
                "radial-gradient(ellipse {}px {}px at {}% {}%",
                decimal(rx),
                decimal(ry),
                decimal(x * 100.),
                decimal(y * 100.)
            ),
            0.,
            1.,
        )
    };
    let stops = ramp
        .stops
        .iter()
        .map(|stop| {
            let color = paint(&stop.color, stop.opacity * opacity);
            let offset = decimal(stop.offset.mul_add(span, start) * 100.);
            format!("{color} {offset}%")
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("{header}, {stops})")
}

fn borders(layer: &Layer, css: &mut Vec<String>) -> Vec<String> {
    let strokes = outlines(layer).collect::<Vec<_>>();
    if let [stroke] = strokes.as_slice() {
        let style = match stroke.pattern {
            Pattern::Dotted => "dotted",
            Pattern::Dashed { .. } | Pattern::Mixed => "dashed",
            Pattern::Solid => "solid",
        };
        let color = paint(&stroke.color, stroke.opacity);
        css.push(format!("border: {}px {style} {color};", stroke.width));
        return Vec::new();
    }
    let mut shadows = Vec::new();
    for (i, stroke) in strokes.into_iter().enumerate() {
        let color = paint(&stroke.color, stroke.opacity);
        if stroke.pattern != Pattern::Solid {
            css.push(format!(
                "/* Обводка {} · {} · {color}. Для точного контура скопируй SVG. */",
                i + 1,
                paints::detail(stroke)
            ));
            continue;
        }
        let spread = if stroke.alignment == Alignment::Center {
            stroke.width / 2.
        } else {
            stroke.width
        };
        if stroke.alignment != Alignment::Outer {
            shadows.push(format!("inset 0 0 0 {spread}px {color}"));
        }
        if stroke.alignment != Alignment::Inner {
            shadows.push(format!("0 0 0 {spread}px {color}"));
        }
    }
    shadows
}

fn effects(layer: &Layer, css: &mut Vec<String>, mut shadows: Vec<String>) {
    shadows.extend(
        layer
            .effects
            .shadows
            .iter()
            .filter(|s| s.visible())
            .map(|s| {
                let inset = if s.style == Style::Inner {
                    "inset "
                } else {
                    ""
                };
                let color = paint(&s.color, s.opacity);
                format!(
                    "{inset}{}px {}px {}px {}px {color}",
                    s.x, s.y, s.blur, s.spread
                )
            }),
    );
    if !shadows.is_empty() {
        css.push(format!("box-shadow: {};", shadows.join(", ")));
    }
    if let Some(blur) = layer
        .effects
        .blur
        .filter(|blur| !blur.hidden && blur.radius > 0.)
    {
        css.push(format!("filter: blur({}px);", blur.radius));
    }
}

fn appearance(layer: &Layer) -> Vec<String> {
    let mut css = vec![];
    match &layer.kind {
        Kind::Text { .. } => css.push(format!(
            "color: {};",
            paint(&layer.fill, layer.fill_opacity)
        )),
        Kind::Image { fit, .. } => {
            if let Fit::Crop(crop) = fit {
                let region = crop.bounds();
                let top = decimal(region.y * 100.);
                let right = decimal((1. - region.x - region.width).max(0.) * 100.);
                let bottom = decimal((1. - region.y - region.height).max(0.) * 100.);
                let left = decimal(region.x * 100.);
                css.push(format!(
                    "object-view-box: inset({top}% {right}% {bottom}% {left}%);"
                ));
            }
            let fit = match fit {
                Fit::Cover => "cover",
                Fit::Contain => "contain",
                Fit::Stretch | Fit::Crop(_) => "fill",
            };
            css.push(format!("object-fit: {fit};"));
        }
        Kind::Group { .. } | Kind::SvgDefinitions if !layer.combination.is_boolean() => (),
        _ => css.push(format!("background: {};", background(layer))),
    }
    if matches!(layer.kind, Kind::Ellipse) {
        css.push("border-radius: 50%;".into());
    } else if let Some([tl, tr, br, bl]) = layer.radii {
        css.push(format!("border-radius: {tl}px {tr}px {br}px {bl}px;"));
    } else if layer.radius > 0. {
        css.push(format!("border-radius: {}px;", layer.radius));
    }
    let shadows = borders(layer, &mut css);
    if !layer.layout.is_free() || outlines(layer).next().is_some() {
        css.push("box-sizing: border-box;".into());
    }
    if layer.opacity < 1. {
        css.push(format!("opacity: {};", layer.opacity));
    }
    effects(layer, &mut css, shadows);
    css
}

fn typography(layer: &Layer) -> Vec<String> {
    let Kind::Text {
        family,
        size,
        weight,
        tracking,
        line_height,
        options,
        ..
    } = &layer.kind
    else {
        return vec![];
    };
    let mut css = vec![];
    if !family.is_empty() {
        let name = family
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('<', "\\3c ");
        css.push(format!("font-family: \"{name}\";"));
    }
    css.push(format!("font-size: {size}px;"));
    css.push(format!("font-weight: {weight};"));
    css.push(format!("line-height: {line_height};"));
    css.push(format!("letter-spacing: {tracking}px;"));
    if options.italic {
        css.push("font-style: italic;".into());
    }
    let align = match options.align {
        text::Align::Left => "left",
        text::Align::Right => "right",
        text::Align::Center => "center",
    };
    css.push(format!("text-align: {align};"));
    match options.vertical_align {
        text::VerticalAlign::Top => (),
        text::VerticalAlign::Center => css.push("align-content: center;".into()),
        text::VerticalAlign::Bottom => css.push("align-content: end;".into()),
    }
    match options.decoration {
        Decoration::Underline => css.push("text-decoration: underline;".into()),
        Decoration::Strikethrough => css.push("text-decoration: line-through;".into()),
        Decoration::None => (),
    }
    match options.case {
        LetterCase::Uppercase => css.push("text-transform: uppercase;".into()),
        LetterCase::Lowercase => css.push("text-transform: lowercase;".into()),
        LetterCase::Capitalize => css.push("text-transform: capitalize;".into()),
        LetterCase::None => (),
    }
    css
}
