use crate::{
    Editor,
    canvas::grid::{Pattern, visible},
    style::color,
};
use eframe::egui::{Color32, Painter, Rect, Stroke};
use etch_core::{
    document::{Axis, Bounds},
    scene::{Item, Scene},
};

// Safety bounds for documents with many overlapping, densely gridded boards.
const MAX_MARKS: usize = 16_384;
const MAX_PIXEL_MARKS: usize = 4096;

struct Overlay<'a> {
    editor: &'a Editor,
    painter: &'a Painter,
    area: Rect,
    remaining: usize,
}

impl Overlay<'_> {
    fn draw(&mut self, pattern: Pattern, axis: Axis, clip: Bounds, ink: Color32) {
        let canvas = &self.editor.canvas;
        let painter = self.painter.with_clip_rect(canvas.screen(self.area, clip));
        let (from, to) = match axis {
            Axis::X => (clip.x, clip.x + clip.width),
            Axis::Y => (clip.y, clip.y + clip.height),
        };
        for (start, width) in pattern.marks(from, to).take(self.remaining) {
            let bounds = match axis {
                Axis::X => Bounds::new(start, clip.y, width, clip.height),
                Axis::Y => Bounds::new(clip.x, start, clip.width, width),
            };
            let rect = canvas.screen(self.area, bounds);
            if width > 0. {
                painter.rect_filled(rect, 0., ink);
            } else {
                painter.line_segment([rect.min, rect.max], Stroke::new(1., ink));
            }
            self.remaining -= 1;
        }
    }

    fn board(&mut self, scene: &Scene, item: &Item, view: Bounds) {
        let Some(clip) = visible(item, view) else {
            return;
        };
        let canvas = &self.editor.canvas;
        if canvas.preview(scene, item) != item.bounds
            || canvas.orientation(scene, item) != item.transform
        {
            return;
        }
        for grid in &item.layer.grids {
            let Some((hex, opacity)) = grid.ink() else {
                continue;
            };
            let ink = color(hex).gamma_multiply(opacity);
            for axis in [Axis::X, Axis::Y] {
                if let Some(pattern) = Pattern::board(grid, axis, item.bounds, canvas.camera.zoom) {
                    self.draw(pattern, axis, clip, ink);
                }
            }
        }
    }
}

impl Editor {
    pub(super) fn draw_grids(
        &self,
        painter: &Painter,
        area: Rect,
        view: Bounds,
        scene: &Scene,
        boards: &[&Item],
    ) {
        let mut overlay = Overlay {
            editor: self,
            painter,
            area,
            remaining: MAX_MARKS,
        };
        for item in boards {
            if overlay.remaining == 0 {
                break;
            }
            overlay.board(scene, item, view);
        }
        if self.preferences.pixels.visible && self.canvas.camera.zoom >= 8. {
            overlay.remaining = MAX_PIXEL_MARKS;
            let ink = Color32::from_rgb(0, 112, 228).gamma_multiply(0.2);
            overlay.draw(
                Pattern::pixels(view.x, view.x + view.width),
                Axis::X,
                view,
                ink,
            );
            overlay.draw(
                Pattern::pixels(view.y, view.y + view.height),
                Axis::Y,
                view,
                ink,
            );
        }
    }
}
