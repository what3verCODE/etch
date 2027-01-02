//! Выравнивание по ширине в открытом поле меняет пробелы, оставляя глифы и каретку в одной системе координат.
use eframe::egui;
use num_traits::ToPrimitive as _;
use std::sync::Arc;

/// В последней строке абзаца интервалы остаются исходными.
pub(super) fn expand(placed: &mut egui::epaint::text::PlacedRow, width: f32) {
    let glyphs = &placed.glyphs;
    let Some(last) = glyphs.iter().rposition(|g| !g.chr.is_whitespace()) else {
        return;
    };
    let remaining = width - glyphs[last].max_x();
    if remaining <= 0. {
        return;
    }
    let first = glyphs
        .iter()
        .position(|g| !g.chr.is_whitespace())
        .unwrap_or_default();
    let spaces = glyphs[first..last]
        .iter()
        .filter(|g| g.chr.is_whitespace())
        .count();
    if spaces == 0 {
        return;
    }
    let amount = remaining / spaces.to_f32().unwrap_or(1.);
    let row = Arc::make_mut(&mut placed.row);
    let visual = &mut row.visuals;
    let vertices = &mut visual.mesh.vertices;
    // Подчёркивания и зачёркивания в egui следуют за четырёхугольниками глифов.
    if visual.glyph_vertex_range.end < vertices.len() {
        let ends = row.glyphs[first..last]
            .iter()
            .filter(|g| g.chr.is_whitespace())
            .map(egui::epaint::text::Glyph::max_x)
            .collect::<Vec<_>>();
        for vertex in &mut vertices[visual.glyph_vertex_range.end..] {
            let count = ends.partition_point(|&x| x <= vertex.pos.x);
            vertex.pos.x = amount.mul_add(count.to_f32().unwrap_or_default(), vertex.pos.x);
        }
    }
    let mut shift = 0.;
    for (index, glyph) in row.glyphs.iter_mut().enumerate() {
        glyph.pos.x += shift;
        if !glyph.uv_rect.is_nothing() {
            let start = glyph.first_vertex as usize;
            for vertex in &mut vertices[start..start + 4] {
                vertex.pos.x += shift;
            }
        }
        if (first..last).contains(&index) && glyph.chr.is_whitespace() {
            glyph.advance_width += amount;
            shift += amount;
        }
    }
    row.size.x += shift;
    visual.mesh_bounds = visual.mesh.calc_bounds();
}
