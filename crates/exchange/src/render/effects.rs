use etch_core::{
    document::{Bounds, Document, Layer, Page},
    effects::{Shadow, Style},
    scene::Item,
};
use std::fmt::{self, Write as _};

/// Untransformed pixels and a frame relative to the layer origin.
pub struct EffectPreview {
    pub frame: Bounds,
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

/// Renders a projected layer without the opacity and clipping handled by the canvas.
///
/// # Errors
/// Rejects an empty pixel budget or an unrenderable layer.
pub fn effect_preview(
    document: &Document,
    layer: &Layer,
    budget: u32,
) -> Result<EffectPreview, String> {
    use num_traits::ToPrimitive as _;
    if budget == 0 {
        return Err("empty preview budget".into());
    }
    let mut local = layer.clone();
    local.bounds.x = 0.;
    local.bounds.y = 0.;
    local.opacity = 1.;
    local.transform = etch_core::transform::Transform::default();
    // A plain container can also be composited for opacity or borders.
    // Its paint bounds alone omit the overflow that the canvas must retain.
    let frame = if local.children().is_empty() || local.effects.active() {
        local.paint_bounds(local.bounds)
    } else {
        local.subtree_bounds()
    };
    let mut page = Page::new("preview", "Preview");
    page.layers.push(std::sync::Arc::new(local));
    let scene = etch_core::scene::Scene::new(&page);
    let pixels = budget
        .min(1_048_576)
        .to_f32()
        .ok_or("invalid preview budget")?;
    let longest = frame.width.max(frame.height);
    let scale = (pixels / (frame.width * frame.height))
        .sqrt()
        .min(pixels.min(2048.) / longest)
        .min(2.);
    let dimension = |n: f32| {
        (n * scale)
            .floor()
            .max(1.)
            .to_u16()
            .ok_or("invalid preview size")
    };
    let size = [dimension(frame.width)?, dimension(frame.height)?];
    let svg = super::encode_svg(document, &scene, frame, size, None, super::Format::Png)?;
    let pixels = super::output::render_raster(&svg, true)?;
    Ok(EffectPreview {
        frame,
        size: [pixels.width() as usize, pixels.height() as usize],
        rgba: pixels.take_demultiplied(),
    })
}

/// Ограничиваем снимок подложки областью эффекта с запасом на ядро фильтра.
/// Вложенный снимок хранит только пиксели, без рекурсивных ссылок на предыдущие фильтры.
pub(super) fn backdrop(
    painted: &str,
    depth: usize,
    item: &Item,
    index: usize,
    opacity: f32,
) -> Result<String, String> {
    let sigma = item.layer.effects.background_sigma();
    if sigma <= 0. || painted.is_empty() || opacity <= 0. {
        return Ok(String::new());
    }
    let area = item.extent();
    let margin = (sigma * 3.).ceil();
    let x = area.x - margin;
    let y = area.y - margin;
    let width = margin.mul_add(2., area.width);
    let height = margin.mul_add(2., area.height);
    let scale = (1024. / width.max(height)).min(2.);
    let w = (width * scale).round().max(1.);
    let h = (height * scale).round().max(1.);
    let end = "</g>".repeat(depth);
    let source = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="{x} {y} {width} {height}" preserveAspectRatio="none"><filter id="backdrop" filterUnits="userSpaceOnUse" x="{x}" y="{y}" width="{width}" height="{height}" color-interpolation-filters="sRGB"><feGaussianBlur stdDeviation="{sigma}"/></filter><g filter="url(#backdrop)">{painted}{end}</g></svg>"#
    );
    let pixels = super::output::render_raster(&source, true)?;
    let png = pixels.encode_png().map_err(|e| e.to_string())?;
    let image = etch_core::media::Raster::from_bytes(&png)?;
    let mut svg = format!(r#"<clipPath id="glass{index}">"#);
    let transform = super::matrix(item);
    if let Some(path) = item.layer.path() {
        let rule = if path.even_odd() {
            "evenodd"
        } else {
            "nonzero"
        };
        let contour = path.placed(item.layer.path_bounds(item.bounds)).to_svg();
        write!(
            svg,
            r#"<path d="{contour}" clip-rule="{rule}"{transform}/>"#
        )
        .map_err(|e| e.to_string())?;
    } else {
        super::primitive(&mut svg, item, 0., &transform).map_err(|e| e.to_string())?;
    }
    write!(svg, r#"</clipPath><image clip-path="url(#glass{index})" x="{x}" y="{y}" width="{width}" height="{height}" opacity="{opacity}" preserveAspectRatio="none" href="data:image/png;base64,{}"/>"#, image.encoded()).map_err(|e| e.to_string())?;
    Ok(svg)
}

fn shadow(svg: &mut String, s: &Shadow, i: usize) -> fmt::Result {
    let inner = s.style == Style::Inner;
    let mut input = "SourceAlpha".to_owned();
    if s.spread != 0. {
        let operator = if (s.spread > 0.) == inner {
            "erode"
        } else {
            "dilate"
        };
        // A rectangular kernel is separable. Two passes keep the sample count
        // linear in the radius. SVG engines interpret a literal zero as one.
        let radius = s.spread.abs();
        write!(
            svg,
            r#"<feMorphology in="{input}" operator="{operator}" radius="{radius} 0.0000001" result="wide{i}"/><feMorphology in="wide{i}" operator="{operator}" radius="0.0000001 {radius}" result="spread{i}"/>"#
        )?;
        input = format!("spread{i}");
    }
    if s.blur > 0. {
        write!(
            svg,
            r#"<feGaussianBlur in="{input}" stdDeviation="{}" result="soft{i}"/>"#,
            s.sigma()
        )?;
        input = format!("soft{i}");
    }
    write!(
        svg,
        r#"<feOffset in="{input}" dx="{}" dy="{}" result="offset{i}"/>"#,
        s.x, s.y
    )?;
    input = format!("offset{i}");
    if inner {
        write!(
            svg,
            r#"<feComposite in="SourceAlpha" in2="{input}" operator="out" result="inset{i}"/>"#
        )?;
        input = format!("inset{i}");
    }
    write!(
        svg,
        r#"<feFlood flood-color="{}" flood-opacity="{}" result="ink{i}"/><feComposite in="ink{i}" in2="{input}" operator="in" result="shadow{i}"/>"#,
        s.color, s.opacity
    )
}

pub(super) fn filter(svg: &mut String, item: &Item, index: usize) -> Result<String, fmt::Error> {
    let effects = &item.layer.effects;
    if !effects.active() {
        return Ok(String::new());
    }
    let Bounds {
        x,
        y,
        width,
        height,
    } = item.layer.filter_bounds(item.bounds);
    write!(
        svg,
        r#"<defs><filter id="effects{index}" filterUnits="userSpaceOnUse" x="{x}" y="{y}" width="{width}" height="{height}" color-interpolation-filters="sRGB">"#
    )?;
    let stack = effects
        .shadows
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, s)| s.visible());
    for (i, s) in stack.clone() {
        shadow(svg, s, i)?;
    }
    write!(svg, "<feMerge>")?;
    for style in [Style::Drop, Style::Inner] {
        if style == Style::Inner {
            svg.push_str(r#"<feMergeNode in="SourceGraphic"/>"#);
        }
        for (i, _) in stack.clone().filter(|(_, s)| s.style == style) {
            write!(svg, r#"<feMergeNode in="shadow{i}"/>"#)?;
        }
    }
    svg.push_str("</feMerge>");
    let sigma = effects.blur_sigma();
    if sigma > 0. {
        write!(svg, r#"<feGaussianBlur stdDeviation="{sigma}"/>"#)?;
    }
    svg.push_str("</filter></defs>");
    Ok(format!(r#" filter="url(#effects{index})""#))
}

#[cfg(test)]
mod tests {
    use crate::{Export, Size, render::output};
    use etch_core::{
        document::{Bounds, Document, Kind, Layer, Page},
        effects::{Blur, Shadow, Style},
    };
    use std::sync::Arc;

    fn card() -> Layer {
        Layer::new(
            "card",
            "Card",
            Kind::Rectangle,
            Bounds::new(0., 0., 12., 10.),
            "#FF0000",
        )
    }

    fn raster(layer: Layer) -> image::RgbaImage {
        let mut page = Page::new("p", "Page");
        page.layers.push(Arc::new(layer));
        let doc = Document::new("doc", "Document", vec![page]);
        let svg = Export {
            page: "p",
            layers: &["card".into()],
            size: Size::Scale(1.),
        }
        .svg(&doc)
        .expect("export effects");
        let bytes = output::png(&svg).expect("rasterize effects");
        image::load_from_memory(&bytes)
            .expect("read PNG")
            .into_rgba8()
    }

    #[test]
    fn background_blur_softens_only_the_edge_inside_the_translucent_card() {
        for hidden in [false, true] {
            let mut board = card();
            board.bounds = Bounds::new(0., 0., 40., 40.);
            let right = Layer::new(
                "right",
                "Right",
                Kind::Rectangle,
                Bounds::new(20., 0., 20., 40.),
                "#0000FF",
            );
            let mut glass = Layer::new(
                "glass",
                "Glass",
                Kind::Rectangle,
                Bounds::new(8., 8., 24., 24.),
                "#FFFFFF",
            );
            glass.fill_opacity = 0.1;
            glass.effects.background_blur = Some(Blur { radius: 6., hidden });
            board.kind = Kind::Board {
                children: vec![Arc::new(right), Arc::new(glass)],
            };
            let doc = Document::new("doc", "Document", vec![]);
            let preview = super::effect_preview(&doc, &board, 1600).expect("preview");
            let png = raster(board);
            assert_eq!(png.get_pixel(19, 3).0, [255, 0, 0, 255]);
            assert_eq!(png.get_pixel(19, 20).0[2] > 70, !hidden);
            assert_eq!(preview.rgba[(20 * 40 + 19) * 4 + 2] > 70, !hidden);
        }
    }

    #[test]
    fn blends_with_the_board_in_export_and_preview() {
        use etch_core::effects::Blend;
        for (blend, expected) in [
            (Blend::Multiply, [0, 0, 0, 255]),
            (Blend::Screen, [255, 255, 0, 255]),
        ] {
            let mut board = card();
            let mut child = Layer::new("kid", "Child", Kind::Rectangle, board.bounds, "#00FF00");
            child.effects.blend = blend;
            board.kind = Kind::Board {
                children: vec![Arc::new(child)],
            };
            let doc = Document::new("doc", "Document", vec![]);
            let preview = super::effect_preview(&doc, &board, 1024).expect("preview");
            assert_eq!(preview.rgba[..4], expected);
            assert_eq!(raster(board).get_pixel(5, 5).0, expected);
        }
    }

    #[test]
    fn a_group_casts_one_shadow_from_its_children_including_overflow() {
        let mut layer = card();
        let mut child = Layer::new(
            "kid",
            "Child",
            Kind::Rectangle,
            Bounds::new(9., 3., 5., 4.),
            "#00FF00",
        );
        child.effects.shadows.push(Shadow {
            x: 2.,
            y: 0.,
            blur: 0.,
            opacity: 1.,
            color: "#0000FF".into(),
            ..Shadow::default()
        });
        layer.kind = Kind::Group {
            children: vec![Arc::new(child)],
        };
        layer.effects.shadows.push(Shadow {
            x: 6.,
            y: 0.,
            blur: 0.,
            opacity: 1.,
            ..Shadow::default()
        });
        layer.opacity = 0.5;
        let pixels = raster(layer);
        assert_eq!(pixels.dimensions(), (22, 10));
        assert_eq!(pixels.get_pixel(4, 4).0, [0, 0, 0, 0]);
        assert_eq!(pixels.get_pixel(10, 4).0, [0, 255, 0, 128]);
        assert_eq!(pixels.get_pixel(15, 4).0, [0, 0, 255, 128]);
        assert_eq!(pixels.get_pixel(21, 4).0, [0, 0, 0, 128]);
    }

    #[test]
    fn rotation_turns_the_shadow_with_the_layer() {
        let mut layer = card();
        layer.transform.rotation = 90.;
        layer.effects.shadows.push(Shadow {
            x: 4.,
            y: 0.,
            blur: 0.,
            opacity: 1.,
            ..Shadow::default()
        });
        let pixels = raster(layer);
        assert_eq!(pixels.dimensions(), (10, 16));
        assert_eq!(pixels.get_pixel(4, 4).0, [255, 0, 0, 255]);
        assert_eq!(pixels.get_pixel(4, 14).0, [0, 0, 0, 255]);
    }

    #[test]
    fn blur_grows_a_soft_edge_and_hidden_effects_leave_no_padding() {
        let mut layer = card();
        layer.effects.blur = Some(Blur {
            radius: 2.,
            hidden: false,
        });
        layer.effects.shadows.push(Shadow {
            hidden: true,
            x: 100.,
            ..Shadow::default()
        });
        let blurred = raster(layer.clone());
        assert_eq!(blurred.dimensions(), (22, 20));
        let alpha = |x| blurred.get_pixel(x, 10).0[3];
        assert!(alpha(0) < alpha(4) && alpha(4) < alpha(5) && alpha(5) < alpha(10));
        assert!((20..=120).contains(&alpha(4)));
        layer.effects.blur = Some(Blur {
            radius: 2.,
            hidden: true,
        });
        let hidden = raster(layer);
        assert_eq!(hidden.dimensions(), (12, 10));
        assert_eq!(hidden.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn positive_spread_grows_the_drop_shadow_and_the_inner_rim() {
        let mut layer = card();
        layer.effects.shadows = vec![
            Shadow {
                x: 0.,
                y: 0.,
                blur: 0.,
                spread: 2.,
                opacity: 1.,
                ..Shadow::default()
            },
            Shadow {
                style: Style::Inner,
                color: "#00FF00".into(),
                x: 0.,
                y: 0.,
                blur: 0.,
                spread: 2.,
                opacity: 1.,
                ..Shadow::default()
            },
        ];
        let image = raster(layer);
        assert_eq!(image.dimensions(), (16, 14));
        assert_eq!(image.get_pixel(0, 6).0, [0, 0, 0, 255]);
        assert_eq!(image.get_pixel(3, 6).0, [0, 255, 0, 255]);
        assert_eq!(image.get_pixel(4, 6).0, [255, 0, 0, 255]);
    }

    #[test]
    fn an_inner_shadow_alone_has_transparent_samples_beyond_the_edge() {
        let mut layer = card();
        layer.effects.shadows.push(Shadow {
            style: Style::Inner,
            color: "#00FF00".into(),
            x: 0.,
            y: 0.,
            blur: 0.,
            spread: 2.,
            opacity: 1.,
            ..Shadow::default()
        });
        let image = raster(layer);
        assert_eq!(image.dimensions(), (12, 10));
        assert_eq!(image.get_pixel(1, 4).0, [0, 255, 0, 255]);
        assert_eq!(image.get_pixel(2, 4).0, [255, 0, 0, 255]);
    }

    #[test]
    fn preview_includes_overflowing_children_under_both_board_borders_without_a_filter() {
        use etch_core::document::{Alignment, Stroke};
        let document = Document::new("one", "One", vec![]);
        let mut layer = card();
        layer.opacity = 0.25;
        layer.transform.rotation = 90.;
        layer.bounds.x = 100.;
        layer.kind = Kind::Board {
            children: vec![Arc::new(Layer::new(
                "kid",
                "Child",
                Kind::Rectangle,
                Bounds::new(8., 2., 10., 6.),
                "#0000FF",
            ))],
        };
        layer.stroke = Stroke {
            alignment: Alignment::Inner,
            width: 2.,
            color: "#00FF00".to_owned(),
            ..Stroke::default()
        };
        layer.additional_strokes = vec![Stroke {
            alignment: Alignment::Outer,
            width: 2.,
            color: "#FFFF00".to_owned(),
            ..Stroke::default()
        }];
        layer.show_content = true;
        let texture = crate::effect_preview(&document, &layer, 280).expect("overflow");
        assert_eq!(texture.frame, Bounds::new(-2., -2., 20., 14.));
        assert_eq!(texture.size, [20, 14]);
        for (x, rgb) in [
            (6, [255, 0, 0]),
            (11, [0, 0, 255]),
            (12, [0, 255, 0]),
            (14, [255, 255, 0]),
            (18, [0, 0, 255]),
        ] {
            let at = (7 * texture.size[0] + x) * 4;
            assert_eq!(&texture.rgba[at..at + 3], &rgb, "{x}");
            assert_eq!(texture.rgba[at + 3], 255, "{x}");
        }
        layer.show_content = false;
        let clipped = crate::effect_preview(&document, &layer, 224).expect("clipped");
        assert_eq!(clipped.frame, Bounds::new(-2., -2., 16., 14.));
        assert_eq!(clipped.size, [16, 14]);
    }

    #[test]
    fn preview_is_local_bounded_and_leaves_compositing_to_the_canvas() {
        let mut layer = card();
        layer.opacity = 0.25;
        layer.transform.rotation = 90.;
        layer.bounds.x = 100.;
        layer.effects.shadows.push(Shadow {
            x: 4.,
            y: 0.,
            blur: 0.,
            opacity: 1.,
            ..Shadow::default()
        });
        let document = Document::new("one", "One", vec![]);
        let texture = crate::effect_preview(&document, &layer, 160).expect("preview");
        assert_eq!(texture.frame, Bounds::new(0., 0., 16., 10.));
        assert_eq!(texture.size, [16, 10]);
        assert_eq!(&texture.rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&texture.rgba[60..64], &[0, 0, 0, 255]);
        layer.bounds.width = 100_000.;
        layer.bounds.height = 0.01;
        let thin = crate::effect_preview(&document, &layer, 37).expect("thin preview");
        assert!(thin.size[0] * thin.size[1] <= 37);
    }

    #[test]
    fn drop_and_inner_shadows_use_source_alpha_with_opposite_clipping() {
        let mut layer = card();
        layer.effects.shadows = vec![
            Shadow {
                color: "#0000FF".into(),
                x: 4.,
                y: 0.,
                blur: 0.,
                opacity: 0.5,
                ..Shadow::default()
            },
            Shadow {
                style: Style::Inner,
                color: "#00FF00".into(),
                x: 2.,
                y: 0.,
                blur: 0.,
                opacity: 1.,
                ..Shadow::default()
            },
        ];
        let pixels = raster(layer);
        assert_eq!(pixels.dimensions(), (16, 10));
        assert_eq!(pixels.get_pixel(0, 5).0, [0, 255, 0, 255]);
        assert_eq!(pixels.get_pixel(7, 5).0, [255, 0, 0, 255]);
        let [red, green, blue, alpha] = pixels.get_pixel(14, 5).0;
        assert_eq!([red, green, blue], [0, 0, 255]);
        assert!((127..=128).contains(&alpha));
    }
}
