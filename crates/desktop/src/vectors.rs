//! Build reusable triangle buffers on the document worker, not during navigation.
pub mod fills;
use self::fills::Textures;
use eframe::egui::{
    Color32, Rect,
    epaint::{Mesh, Vertex},
    pos2, vec2,
};
use etch_core::{
    document::{Alignment, Kind, Layer, Pattern, Stroke},
    scene::Scene,
};
use kurbo::{BezPath, PathEl, Point, Shape as _};
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, LineCap, LineJoin,
    StrokeOptions, StrokeTessellator, StrokeVertex, VertexBuffers, math, path::Path,
};
use num_traits::ToPrimitive as _;
use std::{collections::HashMap, sync::Arc};

const MAX_SEGMENTS: usize = 262_144;
type Geometry = VertexBuffers<math::Point, u32>;
pub type Paths = HashMap<String, Arc<Triangles>>;

pub struct Triangles {
    layer: Arc<Layer>,
    texture: Option<Arc<crate::worker::Picture>>,
    texture_side: u16,
    fill: Geometry,
    strokes: Vec<Geometry>,
    rasterize: bool,
}

// Older Etch files can carry a frame around a text box. Plain groups, masks
// and definitions have no outline of their own, regardless of dash style.
pub fn outlines(layer: &Layer) -> impl Iterator<Item = &Stroke> {
    let painted = match layer.kind {
        Kind::SvgDefinitions => false,
        Kind::Group { .. } => layer.path().is_some() && layer.combination.is_boolean(),
        _ => true,
    };
    layer
        .visible_strokes()
        .rev()
        .filter(move |s| painted && s.opacity > 0.)
}

pub fn prepare(scenes: &[Arc<Scene>], previous: Option<&Paths>) -> Result<Paths, String> {
    let mut paths = HashMap::new();
    let mut textures = Textures::for_scenes(scenes);
    for item in scenes.iter().flat_map(|scene| &scene.items) {
        let layer = &item.layer;
        if layer.path().is_none()
            && !fills::textured(layer)
            && layer
                .visible_strokes()
                .all(|s| s.pattern == Pattern::Solid && !s.clip_primitive(layer.bounds))
        {
            continue;
        }
        let geometry = if let Some(old) = previous.and_then(|cache| cache.get(&layer.id))
            && Arc::ptr_eq(layer, &old.layer)
            && (old.texture.is_none() || old.texture_side == textures.side)
        {
            Arc::clone(old)
        } else {
            Arc::new(Triangles::new(layer, &mut textures)?)
        };
        paths.insert(layer.id.clone(), geometry);
    }
    Ok(paths)
}

fn outline(layer: &Layer, offset: f32) -> BezPath {
    let bounds = layer.bounds;
    if let Some(path) = layer.path() {
        return path.placed(layer.path_bounds(etch_core::document::Bounds::new(
            0.,
            0.,
            bounds.width,
            bounds.height,
        )));
    }
    let offset = offset.max(-bounds.width.min(bounds.height) / 2.);
    let rect = kurbo::Rect::new(
        -f64::from(offset),
        -f64::from(offset),
        f64::from(bounds.width + offset),
        f64::from(bounds.height + offset),
    );
    if matches!(layer.kind, Kind::Ellipse) {
        kurbo::Ellipse::from_rect(rect).to_path(0.055)
    } else if layer.radius > 0. || layer.radii.is_some() {
        layer.corner_path(
            etch_core::document::Bounds::new(0., 0., bounds.width, bounds.height),
            offset,
        )
    } else {
        rect.to_path(0.055)
    }
}

fn geometry(commands: impl Iterator<Item = PathEl>) -> Result<Path, String> {
    let project = |p: Point| {
        math::point(
            p.x.to_f32().unwrap_or_default(),
            p.y.to_f32().unwrap_or_default(),
        )
    };
    let mut segments = Path::builder();
    let mut open = false;
    let mut start = None;
    for (index, command) in commands.enumerate() {
        if index >= MAX_SEGMENTS {
            return Err("excessive number of stroke segments".into());
        }
        // After Z the current SVG point is the start of the closed subpath.
        // kurbo can emit a final line to that point for an unbroken dash.
        // Lyon requires a fresh begin before any subsequent edge.
        if !open && !matches!(command, PathEl::MoveTo(_) | PathEl::ClosePath) {
            let origin = start.ok_or("path starts without a move")?;
            if matches!(command,PathEl::LineTo(p) if p==origin) {
                continue;
            }
            segments.begin(project(origin));
            open = true;
        }
        match command {
            PathEl::MoveTo(p) => {
                start = Some(p);
                if open {
                    segments.end(false);
                }
                segments.begin(project(p));
                open = true;
            }
            PathEl::LineTo(p) => {
                segments.line_to(project(p));
            }
            PathEl::QuadTo(a, p) => {
                segments.quadratic_bezier_to(project(a), project(p));
            }
            PathEl::CurveTo(a, b, p) => {
                segments.cubic_bezier_to(project(a), project(b), project(p));
            }
            PathEl::ClosePath => {
                if open {
                    segments.close();
                    open = false;
                }
            }
        }
    }
    if open {
        segments.end(false);
    }
    Ok(segments.build())
}

const TOLERANCE: f32 = 0.075;

fn filled(outline: &BezPath, rule: FillRule) -> Result<Geometry, String> {
    let options = FillOptions::default()
        .with_fill_rule(rule)
        .with_tolerance(TOLERANCE);
    let mut ink = Geometry::new();
    FillTessellator::new()
        .tessellate_path(
            &geometry(outline.iter())?,
            &options,
            &mut BuffersBuilder::new(&mut ink, |vertex: FillVertex<'_>| vertex.position()),
        )
        .map_err(|e| format!("fill: {e}"))?;
    Ok(ink)
}

fn rule(layer: &Layer) -> FillRule {
    if layer
        .path()
        .is_some_and(etch_core::vector::Vector::even_odd)
    {
        FillRule::EvenOdd
    } else {
        FillRule::NonZero
    }
}

fn dash(border: &BezPath, stroke: &Stroke) -> Result<BezPath, String> {
    let lengths: Vec<_> = stroke
        .pattern
        .lengths(stroke.width)
        .into_iter()
        .map(f64::from)
        .collect();
    if lengths.is_empty() {
        return Ok(border.clone());
    }
    let dashed: BezPath = kurbo::dash(border.iter(), 0., &lengths)
        .take(MAX_SEGMENTS + 1)
        .collect();
    if dashed.elements().len() > MAX_SEGMENTS {
        return Err("excessive number of stroke segments".into());
    }
    Ok(dashed)
}

// Resolve markers together with the shaft so translucent tips never double
// the opacity. Inner and outer edges are cut out of a double-width outline.
fn stroke_shape(
    border: &BezPath,
    line: &Stroke,
    side: Alignment,
    mut markers: BezPath,
) -> Result<BezPath, String> {
    let cap = match line.line_cap() {
        etch_core::stroke::Cap::Round => kurbo::Cap::Round,
        etch_core::stroke::Cap::Square => kurbo::Cap::Square,
        _ => kurbo::Cap::Butt,
    };
    let width = f64::from(line.width) * if side == Alignment::Center { 1. } else { 2. };
    let style = kurbo::Stroke::new(width)
        .with_caps(cap)
        .with_join(kurbo::Join::Round);
    let shaft = kurbo::stroke(
        dash(border, line)?.iter(),
        &style,
        &kurbo::StrokeOpts::default(),
        f64::from(TOLERANCE),
    );
    if markers.is_empty() {
        return Ok(shaft);
    }
    if shaft.area() < 0. {
        markers.extend(shaft.reverse_subpaths().iter());
    } else {
        markers.extend(shaft.iter());
    }
    Ok(markers)
}

fn stroke_mesh(layer: &Layer, line: &Stroke) -> Result<Geometry, String> {
    let (side, offset) = layer.path().map_or_else(
        || {
            if line.clip_primitive(layer.bounds) {
                (line.alignment, 0.)
            } else {
                (Alignment::Center, line.offset())
            }
        },
        |path| (line.path_alignment(path), 0.),
    );
    let border = outline(layer, offset);
    let markers = line.markers(&border);
    if side != Alignment::Center || !markers.is_empty() {
        let path = stroke_shape(&border, line, side, markers)?;
        let clipped = etch_core::combination::clip_stroke(
            path,
            &border,
            rule(layer) == FillRule::EvenOdd,
            side,
        )?;
        return filled(&clipped, FillRule::NonZero);
    }

    let shape = if line.pattern == Pattern::Solid {
        geometry(border.iter())?
    } else {
        geometry(dash(&border, line)?.iter())?
    };
    let cap = match line.line_cap() {
        etch_core::stroke::Cap::Round => LineCap::Round,
        etch_core::stroke::Cap::Square => LineCap::Square,
        _ => LineCap::Butt,
    };
    let options = StrokeOptions::default()
        .with_line_cap(cap)
        .with_line_join(LineJoin::Round)
        .with_line_width(line.width)
        .with_tolerance(TOLERANCE);
    let mut ink = Geometry::new();
    StrokeTessellator::new()
        .tessellate_path(
            &shape,
            &options,
            &mut BuffersBuilder::new(&mut ink, |vertex: StrokeVertex<'_, '_>| vertex.position()),
        )
        .map_err(|e| format!("stroke: {e}"))?;
    Ok(ink)
}

impl Triangles {
    fn new(layer: &Arc<Layer>, textures: &mut Textures) -> Result<Self, String> {
        let texture = textures.get(layer);
        let fill = if layer.combination.is_mask()
            || ((layer.path().is_some() || texture.is_some()) && layer.has_fill())
        {
            filled(&outline(layer, 0.), rule(layer))
                .map_err(|e| format!("path {} {e}", layer.id))?
        } else {
            Geometry::new()
        };
        let mut strokes = Vec::new();
        let mut rasterize = false;
        for line in outlines(layer) {
            let Ok(mesh) = stroke_mesh(layer, line) else {
                // A very complex outline can exceed the boolean budget.
                // Keep the layer editable and draw the original SVG on the worker.
                rasterize = true;
                break;
            };
            strokes.push(mesh);
        }
        Ok(Self {
            layer: Arc::clone(layer),
            texture,
            texture_side: textures.side,
            fill,
            strokes,
            rasterize,
        })
    }

    pub const fn needs_texture(&self) -> bool {
        self.rasterize
    }

    pub fn mask(&self, rect: Rect) -> impl Iterator<Item = [eframe::egui::Pos2; 3]> {
        let frame = self.layer.bounds;
        let scale = vec2(rect.width() / frame.width, rect.height() / frame.height);
        self.fill
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(move |indices| {
                indices.map(|index| {
                    let point = self.fill.vertices[index as usize];
                    rect.min + vec2(point.x, point.y) * scale
                })
            })
    }

    pub fn paint(
        &self,
        paint: &crate::viewport::composite::Paint,
        rect: Rect,
        phase: crate::viewport::Phase,
        opacity: f32,
    ) {
        use crate::viewport::Phase;
        let size = self.layer.bounds;
        let scale = vec2(rect.width() / size.width, rect.height() / size.height);
        let fill = (phase != Phase::Border && !self.fill.indices.is_empty()).then(|| {
            let texture = self
                .texture
                .as_ref()
                .and_then(|picture| picture.texture(paint.painter.ctx()));
            (&self.fill, fills::solid(&self.layer, opacity), texture)
        });
        let lines = outlines(&self.layer);
        let strokes = self.strokes.iter().zip(lines).map(|(geometry, stroke)| {
            let ink = crate::style::color(&stroke.color).gamma_multiply(opacity * stroke.opacity);
            (geometry, ink, None)
        });
        for (triangles, color, texture) in fill
            .into_iter()
            .chain(strokes.take_while(|_| phase != Phase::Body))
        {
            if triangles.indices.is_empty() {
                continue;
            }
            let vertices = triangles
                .vertices
                .iter()
                .map(|point| {
                    let pos = rect.min + vec2(point.x, point.y) * scale;
                    if texture.is_some() {
                        let local = [point.x / size.width, point.y / size.height];
                        let ([u, v], alpha) = if self.layer.additional_fills.is_empty() {
                            (
                                self.layer.gradient.uv(local),
                                opacity * self.layer.fill_opacity,
                            )
                        } else {
                            (local, opacity)
                        };
                        Vertex {
                            pos,
                            uv: pos2(u, v),
                            color: Color32::WHITE.gamma_multiply(alpha),
                        }
                    } else {
                        Vertex::untextured(pos, color)
                    }
                })
                .collect();
            paint.mesh(Mesh {
                indices: triangles.indices.clone(),
                vertices,
                texture_id: texture.unwrap_or_default(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paint_below_a_solid_keeps_its_own_gradient_axes_and_is_blended_once() {
        use eframe::egui;
        let layer:Layer=serde_json::from_value(serde_json::json!({
            "id":"a","name":"Overprint","kind":{"type":"rectangle"},
            "bounds":{"x":20,"y":20,"width":200,"height":120},
            "fill":"#FF0000","fill_opacity":0.5,"opacity":0.25,
            "additional_fills":[
                {"color":"#FFFFFF","opacity":0.5,"gradient":{"type":"linear","start":[0,0],"end":[0,1],
                    "stops":[{"offset":0,"color":"#00FF00"},{"offset":1,"color":"#000000"}]}},
                {"color":"#FFFFFF","gradient":{"type":"linear","start":[1,0],"end":[0,0],
                    "stops":[{"offset":0,"color":"#000000"},{"offset":1,"color":"#0000FF"}]}}
            ]
        })).expect("layer");
        let ctx = egui::Context::default();
        let geometry =
            Triangles::new(&Arc::new(layer), &mut Textures::for_scenes(&[])).expect("mesh");
        let area: f32 = geometry
            .fill
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|triangle| {
                let [a, b, c] = triangle.map(|index| geometry.fill.vertices[index as usize]);
                (b - a).cross(c - a).abs() / 2.
            })
            .sum();
        assert!((area - 24_000.).abs() < 0.001);
        let picture = geometry.texture.expect("paint");
        let mut actual = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            actual = picture.texture(ui.ctx());
        });
        let delta = output
            .textures_delta
            .set
            .get(&actual.expect("valid"))
            .expect("uploaded");
        let egui::ImageData::Color(image) = &delta[0].image;
        let [w, h] = image.resolution();
        for (x, y, green, blue) in [
            (0, 0, 64, 64),
            (w - 1, 0, 64, 0),
            (0, h - 1, 0, 64),
            (w - 1, h - 1, 0, 0),
        ] {
            let value = image[(x, y)];
            assert_eq!(value.a(), 255);
            assert!(
                value.r().abs_diff(128) <= 1
                    && value.g().abs_diff(green) <= 1
                    && value.b().abs_diff(blue) <= 1,
                "{value:?}"
            );
        }
        output.textures_delta.clear();
    }

    #[test]
    fn a_translucent_arrow_paints_its_shaft_and_markers_once() {
        let layer:Layer=serde_json::from_value(serde_json::json!({
            "id":"edge","name":"Arrow","kind":{"type":"path","path":{"d":"M0 10 H100","view_box":{"x":0,"y":0,"width":100,"height":20}}},
            "bounds":{"x":20,"y":20,"width":100,"height":20},"fill":"#778899","fill_opacity":0,
            "stroke":{"width":2,"opacity":0.5,"cap_start":"circle_marker","cap_end":"triangle_arrow"}
        })).expect("arrow");
        let arrow =
            Triangles::new(&Arc::new(layer), &mut Textures::for_scenes(&[])).expect("tessellated");
        let [stroke] = &arrow.strokes[..] else {
            panic!("one arrow expected")
        };
        for x in [-1.25, 1.38, 50.7, 98.32, 101.91] {
            let point = math::point(x, 10.36);
            let painted = stroke
                .indices
                .as_chunks::<3>()
                .0
                .iter()
                .filter(|indices| {
                    let [a, b, c] = indices.map(|i| stroke.vertices[i as usize]);
                    let same_side = |a: math::Point, b: math::Point| (b - a).cross(point - a) > 0.;
                    same_side(a, b) == same_side(b, c) && same_side(a, b) == same_side(c, a)
                })
                .count();
            assert_eq!(painted, 1, "overlap at {point:?}");
        }
    }
}
