use crate::{Canvas, panels::decimal, style::ACCENT};
use eframe::egui::{Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use etch_core::scene::{Item, Scene};

const DISTANCE: Color32 = Color32::from_rgb(188, 39, 93);

pub fn badge(p: &Painter, center: Pos2, label: String, color: Color32) {
    let galley = p.layout_no_wrap(label, FontId::proportional(11.), Color32::WHITE);
    let size = galley.size() + vec2(12., 5.);
    let clip = p.clip_rect();
    if clip.width() < size.x || clip.height() < size.y {
        return;
    }
    let center = clip.shrink2(size / 2.).clamp(center);
    let bounds = Rect::from_center_size(center, size);
    p.rect_filled(bounds, 4, color);
    p.galley(bounds.min + vec2(6., 2.5), galley, Color32::WHITE);
}

pub fn size_badge(p: &Painter, rect: Rect, zoom: f32) {
    if !p.clip_rect().intersects(rect) {
        return;
    }
    let value = format!(
        "{} × {}",
        decimal(rect.width() / zoom),
        decimal(rect.height() / zoom)
    );
    badge(p, rect.center_bottom() + vec2(0., 18.), value, ACCENT);
}

// Disjoint intervals have one gap. For containment, show both insets.
// If just one edge crosses the selection, measure the protruding side.
fn offsets([a, b]: [f32; 2], [c, d]: [f32; 2]) -> [Option<[f32; 2]>; 2] {
    if b <= c {
        return [Some([b, c]), None];
    }
    if d <= a {
        return [Some([d, a]), None];
    }
    let inside = c >= a && d <= b;
    [
        (c < a || inside).then_some([a, c]),
        (d > b || inside).then_some([b, d]),
    ]
}

pub fn distance_segment(p: &Painter, [a, b]: [Pos2; 2], zoom: f32) {
    let distance = decimal(a.distance(b) / zoom);
    if distance == "0" || !p.clip_rect().intersects(Rect::from_two_pos(a, b)) {
        return;
    }
    p.line_segment([a, b], Stroke::new(1., DISTANCE));
    badge(p, a.lerp(b, 0.5), format!("{distance} px"), DISTANCE);
}

fn rulers(p: &Painter, selected: Rect, target: Rect, zoom: f32) {
    let center = if selected.contains_rect(target) {
        target.center()
    } else {
        selected.center()
    };
    let clip = p.clip_rect();
    for x in [target.left(), target.right()] {
        if clip.x_range().contains(x) {
            p.vline(
                x,
                clip.y_range(),
                Stroke::new(1., DISTANCE.gamma_multiply(0.35)),
            );
        }
    }
    for y in [target.top(), target.bottom()] {
        if clip.y_range().contains(y) {
            p.hline(
                clip.x_range(),
                y,
                Stroke::new(1., DISTANCE.gamma_multiply(0.35)),
            );
        }
    }
    for [a, b] in offsets(
        [selected.left(), selected.right()],
        [target.left(), target.right()],
    )
    .into_iter()
    .flatten()
    {
        distance_segment(p, [pos2(a, center.y), pos2(b, center.y)], zoom);
    }
    for [a, b] in offsets(
        [selected.top(), selected.bottom()],
        [target.top(), target.bottom()],
    )
    .into_iter()
    .flatten()
    {
        distance_segment(p, [pos2(center.x, a), pos2(center.x, b)], zoom);
    }
}

pub fn distances(p: &Painter, area: Rect, scene: &Scene, canvas: &Canvas, hovered: Option<&Item>) {
    let mut selected = canvas
        .selection
        .iter()
        .filter_map(|id| scene.get(id))
        .filter(|item| item.visible_bounds.is_some());
    let Some(first) = selected.next() else {
        return;
    };
    let mut parent = first.parent;
    let bounds = selected.fold(first.extent(), |bounds, item| {
        if item.parent != parent {
            parent = None;
        }
        bounds.union(item.extent())
    });
    let target = hovered
        .filter(|item| !canvas.selection.contains(&item.layer.id))
        .or_else(|| parent.map(|i| &scene.items[i]));
    let Some(target) = target else {
        return;
    };
    let target = canvas.screen(area, target.extent());
    let selected = canvas.screen(area, bounds);
    measured_rects(p, selected, target, canvas.camera.zoom);
}

pub fn measured_rects(p: &Painter, selected: Rect, target: Rect, zoom: f32) {
    p.rect_stroke(target, 0, Stroke::new(1., DISTANCE), StrokeKind::Outside);
    size_badge(p, target, zoom);
    rulers(p, selected, target, zoom);
}
