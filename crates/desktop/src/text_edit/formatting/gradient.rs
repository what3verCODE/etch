//! Заливка глифов во время ввода использует координаты рамки, включая переносы и смещения абзацев.
use super::Attributes;
use crate::vectors::fills;
use eframe::egui::{Align2, Galley, Pos2, Rect, Vec2};
use etch_core::text::{Appearance, Growth, spans};
use std::sync::Arc;

impl Attributes {
    /// Цвет вычисляется после размещения глифов. Кэш egui для других слоёв остаётся неизменным.
    pub(in crate::text_edit) fn gradients(
        &self,
        galley: &mut Arc<Galley>,
        base: Appearance<'_>,
        align: Align2,
        frame: Vec2,
    ) {
        if base.gradient.is_none() && self.ranges.iter().all(|span| span.style.gradient.is_none()) {
            return;
        }
        let size = match self.growth {
            Growth::AutoWidth => galley.size(),
            Growth::AutoHeight => Vec2::new(frame.x, galley.size().y),
            Growth::Fixed => frame,
        }
        .max(Vec2::splat(0.01));
        let offset = align
            .align_size_within_rect(galley.size(), Rect::from_min_size(Pos2::ZERO, size))
            .min
            - galley.rect.min;
        let job = Arc::clone(&galley.job);
        let mut end = 0;
        let mut styles = spans(&job.text, &self.ranges, 0)
            .map(|(part, local)| {
                end += part.chars().count();
                let style = base.with(local);
                let sample = (!style.gradient.is_none())
                    .then(|| fills::sampler((style.fill, style.fill_opacity, style.gradient)));
                (end, sample)
            })
            .peekable();
        let mut index = 0;
        for placed in &mut Arc::make_mut(galley).rows {
            let origin = placed.pos + offset;
            let row = Arc::make_mut(&mut placed.row);
            for glyph in &row.glyphs {
                while styles.next_if(|(end, _)| *end <= index).is_some() {}
                index += 1;
                if glyph.is_color || glyph.uv_rect.is_nothing() {
                    continue;
                }
                let Some((_, Some(sample))) = styles.peek() else {
                    continue;
                };
                let start = glyph.first_vertex as usize;
                for vertex in &mut row.visuals.mesh.vertices[start..start + 4] {
                    let point = (origin.to_vec2() + vertex.pos.to_vec2()) / size;
                    vertex.color = sample(point.into());
                }
            }
            index += usize::from(placed.ends_with_newline);
        }
    }
}
