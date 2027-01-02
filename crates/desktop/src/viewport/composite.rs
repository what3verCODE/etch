//! Keep the scissor fast path for ordinary layers. Only tessellate early if a
//! transform or nonrectangular ancestor requires access to individual vertices.
use crate::Canvas;
use eframe::egui::{
    Color32, Galley, Painter, Pos2, Rect, Shape, Vec2,
    epaint::{ClippedShape, Mesh, Primitive, Vertex},
    vec2,
};
use etch_core::{
    scene::{Item, Scene},
    transform::Transform,
};
use std::sync::Arc;

pub struct Paint {
    pub painter: Painter,
    center: Pos2,
    transform: Transform,
    masks: Vec<Mask>,
}

enum Mask {
    Convex(Vec<Pos2>),
    Triangles(Vec<[Pos2; 3]>),
}

pub(super) fn project(center: Pos2, transform: Transform, point: Pos2) -> Pos2 {
    let (x, y) = transform.vector((point.x - center.x, point.y - center.y));
    center + vec2(x, y)
}

pub fn corners(rect: Rect, transform: Transform) -> [Pos2; 4] {
    super::corners(rect).map(|p| project(rect.center(), transform, p))
}

pub(super) fn outline(rect: Rect, radii: [f32; 4]) -> Vec<Pos2> {
    let edge = [vec2(-1., 0.), vec2(0., -1.), vec2(1., 0.), vec2(0., 1.)];
    let mut points = Vec::with_capacity(36);
    for (index, corner) in super::corners(rect).into_iter().enumerate() {
        let radius = radii[index];
        if radius == 0. {
            points.push(corner);
            continue;
        }
        let start = edge[index];
        let end = edge[(index + 1) % 4];
        let center = corner - (start + end) * radius;
        let steps: u8 = if radius < 32. {
            6
        } else if radius < 160. {
            14
        } else {
            40
        };
        points.push(corner - end * radius);
        for step in 1..steps {
            let angle = f32::from(step) * std::f32::consts::FRAC_PI_2 / f32::from(steps);
            let (sin, cos) = angle.sin_cos();
            points.push(center + (start * cos + end * sin) * radius);
        }
        points.push(corner - start * radius);
    }
    points.dedup();
    if points.first() == points.last() {
        points.pop();
    }
    points
}

fn envelope(rect: Rect, transform: Transform) -> Rect {
    if transform.rotation % 180. == 0. {
        return rect;
    }
    Rect::from_points(&corners(rect, transform))
}

impl Paint {
    pub fn new(
        view: &crate::worker::View,
        canvas: &Canvas,
        p: &Painter,
        area: Rect,
        scene: &Scene,
        item: &Item,
        rect: Rect,
    ) -> Option<Self> {
        let content = view
            .effects
            .layers
            .get(&item.layer.id)
            .map(|texture| texture.rect(rect))
            .or_else(|| {
                let layer = canvas.preview_layer(item);
                (layer.combination.is_boolean()
                    || layer.has_stroke()
                    || matches!(&layer.kind, etch_core::document::Kind::Text {options,..} if options.growth == etch_core::text::Growth::Fixed))
                    .then(|| canvas.screen(area, layer.paint_bounds(canvas.preview(scene, item))))
            });
        let orientation = canvas.orientation(scene, item);
        let extent = content.map_or_else(
            || envelope(rect, orientation),
            |bounds| {
                Rect::from_points(
                    &super::corners(bounds).map(|pos| project(rect.center(), orientation, pos)),
                )
            },
        );
        let mut clip = area.intersect(p.clip_rect());
        let mut masks = Vec::new();
        let lifted = canvas
            .relocation()
            .filter(|drag| drag.contains(scene, item));
        for board in scene.clips(item) {
            if lifted.is_some_and(|drag| !drag.contains(scene, board)) {
                break;
            }
            let bounds = canvas.preview(scene, board);
            let area = canvas.screen(area, bounds);
            let transform = canvas.orientation(scene, board);
            if board.layer.combination.is_mask() {
                let triangles: Vec<_> = view
                    .paths
                    .get(&board.layer.id)?
                    .mask(area)
                    .map(|triangle| {
                        let mut points = triangle.map(|p| project(area.center(), transform, p));
                        if cross(points[0], points[1], points[2]) < 0. {
                            points.swap(0, 1);
                        }
                        points
                    })
                    .filter(|points| Rect::from_points(points).intersects(extent))
                    .collect();
                if triangles.is_empty() {
                    return None;
                }
                masks.push(Mask::Triangles(triangles));
                continue;
            }
            clip = clip.intersect(envelope(area, transform));
            if !clip.intersects(extent) {
                return None;
            }
            let radii = board
                .layer
                .corner_radii(bounds, 0.)
                .map(|r| r * canvas.camera.zoom);
            let radius = radii.into_iter().fold(0., f32::max);
            if transform.rotation % 90. == 0.
                && (radius == 0.
                    || clip.shrink2(vec2(radius, 0.)).contains_rect(extent)
                    || clip.shrink2(vec2(0., radius)).contains_rect(extent))
            {
                continue;
            }
            masks.push(mask(area, radii, transform));
        }
        if !clip.intersects(extent) {
            return None;
        }
        Some(Self {
            painter: p.with_clip_rect(clip),
            center: rect.center(),
            transform: orientation,
            masks,
        })
    }

    pub fn crop_text(&mut self, rect: Rect) {
        if self.transform.rotation % 90. == 0. {
            self.painter = self.painter.with_clip_rect(envelope(rect, self.transform));
        } else {
            self.masks.push(mask(rect, [0.; 4], self.transform));
        }
    }

    pub fn cropped_image(&mut self, bounds: Rect, radii: [f32; 4], shape: Shape) {
        self.masks.push(mask(bounds, radii, self.transform));
        self.add(shape);
        self.masks.pop();
    }

    pub fn text(&self, origin: Pos2, mut galley: Arc<Galley>, fill: Color32, factors: Vec2) {
        let scale = (factors - Vec2::splat(1.)).abs().max_elem() > f32::EPSILON;
        if self.transform.is_identity() && self.masks.is_empty() && !scale {
            self.painter.galley(origin, galley, fill);
            return;
        }
        // Keep UVs in texels. Egui can grow its glyph atlas until the last label
        // in a frame is laid out, so only the final tessellator knows its size.
        let text = Arc::make_mut(&mut galley);
        text.mesh_bounds = Rect::NOTHING;
        text.num_vertices = 0;
        text.num_indices = 0;
        for placed in &mut text.rows {
            let row = Arc::make_mut(&mut placed.row);
            let mesh = &mut row.visuals.mesh;
            for vertex in &mut mesh.vertices {
                let pos = origin + (placed.pos.to_vec2() + vertex.pos.to_vec2()) * factors;
                vertex.pos = project(self.center, self.transform, pos);
            }
            if !self.masks.is_empty() {
                // Clipping changes vertex indices. Preserve the color glyph's
                // original alpha before losing the per-glyph vertex ranges.
                for glyph in row.glyphs.iter_mut().filter(|glyph| glyph.is_color) {
                    if !glyph.uv_rect.is_nothing() {
                        let start = glyph.first_vertex as usize;
                        for vertex in &mut mesh.vertices[start..start + 4] {
                            vertex.color = Color32::from_white_alpha(vertex.color.a());
                        }
                    }
                    glyph.is_color = false;
                }
                *mesh = clipped(std::mem::take(mesh), &self.masks);
            }
            placed.pos = Pos2::ZERO;
            row.visuals.mesh_bounds = mesh.calc_bounds();
            text.mesh_bounds = text.mesh_bounds.union(row.visuals.mesh_bounds);
            text.num_vertices += mesh.vertices.len();
            text.num_indices += mesh.indices.len();
        }
        self.painter.galley(Pos2::ZERO, galley, fill);
    }

    pub fn add(&self, shape: impl Into<Shape>) {
        if self.transform.is_identity() && self.masks.is_empty() {
            self.painter.add(shape);
            return;
        }
        let ctx = self.painter.ctx();
        let meshes = ctx.tessellate(
            vec![ClippedShape::new(Rect::EVERYTHING, shape.into())],
            ctx.pixels_per_point(),
        );
        for primitive in meshes {
            if let Primitive::Mesh(mesh) = primitive.primitive {
                self.mesh(mesh);
            }
        }
    }

    /// Подрезает края фотографии до поворота слоя и применения масок родителей.
    pub fn windowed_mesh(&self, mesh: Mesh, rect: Rect) {
        if rect.is_positive() {
            self.mesh(clip_mask(mesh, &mask(rect, [0.; 4], Transform::default())));
        }
    }

    pub fn mesh(&self, mut mesh: Mesh) {
        if !self.transform.is_identity() {
            for vertex in &mut mesh.vertices {
                vertex.pos = project(self.center, self.transform, vertex.pos);
            }
        }
        if !self.masks.is_empty() {
            mesh = clipped(mesh, &self.masks);
        }
        if !mesh.indices.is_empty() {
            self.painter.add(mesh);
        }
    }
}

fn mask(rect: Rect, radii: [f32; 4], transform: Transform) -> Mask {
    let mut hull = outline(rect, radii);
    for pos in &mut hull {
        *pos = project(rect.center(), transform, *pos);
    }
    if transform.flip_x != transform.flip_y {
        hull.reverse();
    }
    Mask::Convex(hull)
}

fn cross(origin: Pos2, first: Pos2, second: Pos2) -> f32 {
    let a = first - origin;
    let b = second - origin;
    a.x.mul_add(b.y, -a.y * b.x)
}

fn clipped(mut mesh: Mesh, masks: &[Mask]) -> Mesh {
    for mask in masks {
        if mesh.indices.is_empty() {
            break;
        }
        mesh = clip_mask(mesh, mask);
    }
    mesh
}

/// Для выпуклой маски каждый бит отмечает сторону, за которую вышла вершина.
/// Общие вершины соседних треугольников проверяются один раз.
fn outside_edges(mask: &Mask, mesh: &Mesh) -> Vec<u64> {
    let Mask::Convex(hull) = mask else {
        return Vec::new();
    };
    // Для сложных контуров используем обычное отсечение по всем сторонам.
    if hull.len() > u64::BITS as usize {
        return Vec::new();
    }
    let bounds = mesh.calc_bounds();
    let mut outside = vec![0; mesh.vertices.len()];
    for (i, (&from, &to)) in hull.iter().zip(hull.iter().cycle().skip(1)).enumerate() {
        // Проверяем угол рамки с минимальным знаковым расстоянием до прямой.
        let corner = Pos2::new(
            if to.y > from.y {
                bounds.max.x
            } else {
                bounds.min.x
            },
            if to.x > from.x {
                bounds.min.y
            } else {
                bounds.max.y
            },
        );
        if cross(from, to, corner) >= 0. {
            continue;
        }
        let bit = 1 << i;
        for (code, vertex) in outside.iter_mut().zip(&mesh.vertices) {
            if cross(from, to, vertex.pos) < 0. {
                *code |= bit;
            }
        }
    }
    outside
}

/// Полностью видимые треугольники сохраняем без пересчёта координат и цвета.
fn clip_mask(mesh: Mesh, mask: &Mask) -> Mesh {
    let outside = outside_edges(mask, &mesh);
    if !outside.is_empty() && outside.iter().all(|&bits| bits == 0) {
        return mesh;
    }
    let mut out = Mesh::with_texture(mesh.texture_id);
    let mut polygon = Vec::with_capacity(8);
    let mut scratch = Vec::with_capacity(8);
    for indices in mesh.triangles() {
        let triangle = indices.map(|i| mesh.vertices[i as usize]);
        let mut part = |hull: &[Pos2]| {
            polygon.clear();
            polygon.extend(triangle);
            for (&from, &to) in hull.iter().zip(hull.iter().cycle().skip(1)) {
                if polygon.len() < 3 {
                    break;
                }
                clip_edge(&polygon, &mut scratch, from, to);
                std::mem::swap(&mut polygon, &mut scratch);
            }
            if polygon.len() >= 3
                && let (Ok(first), Ok(count)) = (
                    u32::try_from(out.vertices.len()),
                    u32::try_from(polygon.len()),
                )
            {
                out.vertices.extend_from_slice(&polygon);
                for offset in 2..count {
                    out.add_triangle(first, first + offset - 1, first + offset);
                }
            }
        };
        match mask {
            Mask::Convex(hull) if !outside.is_empty() => {
                let [a, b, c] = indices.map(|i| outside[i as usize]);
                // Если все вершины за одной стороной, пересечения нет.
                if a & b & c == 0 {
                    part(if a | b | c == 0 { &[] } else { hull });
                }
            }
            Mask::Convex(hull) => part(hull),
            Mask::Triangles(triangles) => {
                let bounds = Rect::from_points(&triangle.map(|v| v.pos));
                for points in triangles {
                    if bounds.intersects(Rect::from_points(points)) {
                        part(points);
                    }
                }
            }
        }
    }
    out
}

fn clip_edge(input: &[Vertex], out: &mut Vec<Vertex>, from: Pos2, to: Pos2) {
    out.clear();
    let dir = to - from;
    let distance = |pos: Pos2| dir.x.mul_add(pos.y - from.y, -dir.y * (pos.x - from.x));
    let Some(mut last) = input.last().copied() else {
        return;
    };
    let mut prev = distance(last.pos);
    for &vertex in input {
        let dist = distance(vertex.pos);
        if (dist < 0.) != (prev < 0.) {
            let t = prev / (prev - dist);
            out.push(Vertex {
                pos: last.pos.lerp(vertex.pos, t),
                uv: last.uv.lerp(vertex.uv, t),
                color: last.color.lerp_to_gamma(vertex.color, t),
            });
        }
        if dist >= 0. {
            out.push(vertex);
        }
        prev = dist;
        last = vertex;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Color32, TextureId, pos2};

    /// Внутренние текстурированные квадраты сохраняют общие вершины даже у границы маски.
    #[test]
    fn clipping_keeps_a_shared_quad_intact_and_rejects_an_entirely_outside_mesh() {
        let bounds = Rect::from_min_max(pos2(0., 0.), pos2(100., 80.));
        let mut mesh = Mesh::with_texture(TextureId::User(11));
        mesh.add_rect_with_uv(
            bounds,
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::BLUE,
        );
        let contour = mask(bounds, [0.; 4], Transform::default());
        let visible = clip_mask(mesh.clone(), &contour);
        assert_eq!(visible.vertices, mesh.vertices);
        assert_eq!(visible.indices, mesh.indices);
        assert_eq!(visible.texture_id, mesh.texture_id);

        for delta in [
            vec2(0., 81.),
            vec2(101., 0.),
            vec2(0., -81.),
            vec2(-101., 0.),
        ] {
            let frame = mask(bounds.translate(delta), [0.; 4], Transform::default());
            let invisible = clip_mask(mesh.clone(), &frame);
            assert_eq!(invisible.indices.len(), 0);
            assert_eq!(invisible.vertices.len(), 0);
        }
    }

    /// На сильно скруглённых досках число рёбер выходит за пределы битовой маски.
    #[test]
    fn clipping_against_a_large_rounded_board_preserves_the_last_curved_edge() {
        let bounds = Rect::from_min_max(pos2(0., 0.), pos2(500., 500.));
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));
        let mut mesh = Mesh::with_texture(TextureId::User(11));
        mesh.add_rect_with_uv(bounds, uv, Color32::WHITE);
        let clipped = clip_mask(mesh, &mask(bounds, [170.; 4], Transform::default()));
        assert!(clipped.is_valid());
        assert_eq!(clipped.texture_id, TextureId::User(11));
        let mut area = 0.;
        for face in clipped.triangles() {
            let [a, b, c] = face.map(|i| clipped.vertices[i as usize].pos);
            area = cross(a, b, c).abs().mul_add(0.5, area);
        }
        let expected = ((4. - std::f32::consts::PI) * 170.).mul_add(-170., 500. * 500.);
        assert!((area - expected).abs() < 27., "area {area}");
        for vertex in &clipped.vertices {
            let center = pos2(
                vertex.pos.x.clamp(170., 330.),
                vertex.pos.y.clamp(170., 330.),
            );
            assert!(vertex.pos.distance(center) <= 170.001);
            assert!(vertex.uv.distance(vertex.pos / 500.) < 0.0001);
        }
    }

    /// Проверяем площадь, цвет и UV при прохождении сетки через границы выпуклой маски.
    #[test]
    fn clipped_grid_preserves_the_mask_area_and_interpolated_texture() {
        let mut source = Mesh::with_texture(TextureId::User(3));
        for row in 0..=20_u8 {
            for column in 0..=20_u8 {
                let pos = pos2(f32::from(column), f32::from(row));
                source.vertices.push(Vertex {
                    pos,
                    uv: pos / 20.,
                    color: Color32::BLUE,
                });
            }
        }
        for y in 0..20 {
            for x in 0..20 {
                let a = y * 21 + x;
                source.add_triangle(a, a + 1, a + 21);
                source.add_triangle(a + 1, a + 22, a + 21);
            }
        }
        let area = Rect::from_min_max(pos2(3.2, 4.1), pos2(16.8, 15.9));
        let transform = Transform {
            rotation: 12.,
            flip_x: true,
            flip_y: false,
        };
        let contour = mask(area, [3., 1., 5., 0.], transform);
        let Mask::Convex(border) = &contour else {
            panic!("convex rectangle")
        };
        let expected = border
            .iter()
            .zip(border.iter().cycle().skip(1))
            .map(|(&from, &to)| cross(area.center(), from, to) / 2.)
            .sum::<f32>();
        let result = clipped(source, &[contour]);
        let actual: f32 = result
            .triangles()
            .map(|ids| {
                let [a, b, c] = ids.map(|i| result.vertices[i as usize].pos);
                cross(a, b, c).abs() * 0.5
            })
            .sum();
        assert!(
            (actual - expected).abs() < 0.001,
            "area {actual} vs {expected}"
        );
        assert_eq!(result.texture_id, TextureId::User(3));
        assert!(
            result
                .vertices
                .iter()
                .all(|v| v.color == Color32::BLUE && v.uv.distance(v.pos / 20.) < 0.0001)
        );
    }

    #[test]
    fn asymmetric_image_clips_keep_texture_coordinates_and_follow_reflections() {
        let bounds = Rect::from_min_max(pos2(0., 0.), pos2(100., 80.));
        for (flip_x, flip_y) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut source = Mesh::with_texture(TextureId::User(11));
            source.add_rect_with_uv(
                bounds,
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
            let transform = Transform {
                flip_x,
                flip_y,
                rotation: 0.,
            };
            let mask = mask(bounds, [80., 0., 0., 0.], transform);
            let result = clipped(source, &[mask]);
            assert!(result.is_valid());
            assert_eq!(result.texture_id, TextureId::User(11));
            let center = project(bounds.center(), transform, pos2(80., 80.));
            let square = project(bounds.center(), transform, pos2(100., 0.));
            assert!(
                result
                    .vertices
                    .iter()
                    .any(|v| v.pos.distance(square) < 0.001)
            );
            for vertex in &result.vertices {
                assert!(
                    vertex.pos.distance(center) <= 80.001
                        || (vertex.pos.x - center.x).abs() <= 20.001
                );
                assert!(
                    vertex
                        .uv
                        .distance(pos2(vertex.pos.x / 100., vertex.pos.y / 80.))
                        < 0.0001
                );
            }
            let area: f32 = result
                .triangles()
                .map(|ids| {
                    let [a, b, c] = ids.map(|id| result.vertices[id as usize].pos);
                    cross(a, b, c).abs() * 0.5
                })
                .sum();
            let expected = 1600. * (1. + std::f32::consts::PI);
            assert!((area - expected).abs() < 12., "area {area}");
        }
    }

    #[test]
    fn disconnected_mask_is_the_union_of_its_triangles_before_parent_clipping() {
        let mut source = Mesh::with_texture(TextureId::User(9));
        source.add_rect_with_uv(
            Rect::from_min_max(pos2(0., 0.), pos2(100., 100.)),
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::WHITE,
        );
        let lobes = Mask::Triangles(vec![
            [pos2(0., 0.), pos2(40., 0.), pos2(0., 40.)],
            [pos2(60., 100.), pos2(100., 60.), pos2(100., 100.)],
        ]);
        let outer = mask(
            Rect::from_min_max(pos2(10., 0.), pos2(90., 100.)),
            [0.; 4],
            Transform::default(),
        );
        let result = clipped(source, &[lobes, outer]);
        let area: f32 = result
            .triangles()
            .map(|ids| {
                let [a, b, c] = ids.map(|i| result.vertices[i as usize].pos);
                cross(a, b, c).abs() * 0.5
            })
            .sum();
        assert!((area - 900.).abs() < 0.005, "{area}");
        assert!(
            result
                .vertices
                .iter()
                .all(|v| v.uv.distance(pos2(v.pos.x / 100., v.pos.y / 100.)) < 0.0001)
        );
    }

    #[test]
    fn intersecting_clips_preserve_the_position_in_a_cropped_texture() {
        let mut source = Mesh::with_texture(TextureId::User(3));
        source.add_rect_with_uv(
            Rect::from_min_max(pos2(0., 0.), pos2(100., 100.)),
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::WHITE,
        );
        let masks = [
            mask(
                Rect::from_min_max(pos2(25., 0.), pos2(100., 80.)),
                [0.; 4],
                Transform::default(),
            ),
            mask(
                Rect::from_min_max(pos2(0., 15.), pos2(40., 100.)),
                [0.; 4],
                Transform::default(),
            ),
        ];
        let texture_id = source.texture_id;
        let result = clipped(source, &masks);
        assert!(result.is_valid());
        assert_eq!(result.texture_id, texture_id);
        let mut bounds = Rect::NOTHING;
        for v in result.vertices {
            bounds.extend_with(v.pos);
            assert!(v.uv.distance(pos2(v.pos.x / 100., v.pos.y / 100.)) < 0.0001);
        }
        assert!(bounds.min.distance(pos2(25., 15.)) < 0.0001);
        assert!(bounds.max.distance(pos2(40., 80.)) < 0.0001);
    }
}
