//! Screen-space comment pins. Spreading a stack never moves an anchor in the document.
use super::{Discussion, Target, pin_button};
use crate::{
    Editor,
    style::{Palette, font},
};
use eframe::egui::{Align2, Pos2, Rect, Stroke, Ui, Vec2, vec2};
use etch_core::{
    document::{Bounds, Page},
    protocol::{Anchor, Thread},
    scene::Scene,
};
use num_traits::ToPrimitive as _;
use std::{
    collections::HashMap,
    f32::consts::{FRAC_PI_2, TAU},
};

pub(super) const OFFSET: Vec2 = vec2(12., -12.);
const GAP: f32 = 32.;
const RADIUS: f32 = 44.;
const CAPACITY: usize = 18;

pub(super) struct Spread {
    first: String,
    offset: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Pin {
    pub index: usize,
    pub center: Pos2,
    pub expanded: bool,
}

struct Group {
    center: Pos2,
    members: Vec<usize>,
    selected: bool,
}

impl Discussion {
    fn active(&self, page: &str) -> Option<&str> {
        match &self.pages.get(page)?.target {
            Target::Existing(id) => Some(id),
            Target::New(_) => None,
        }
    }
}

#[derive(Default)]
struct Groups {
    groups: Vec<Group>,
    cells: HashMap<(i32, i32), Vec<usize>>,
}

impl Groups {
    // Each group keeps its first pin fixed, even when other pins enter the viewport.
    // Nearby cells only contain group centers, not every message at the same point.
    fn push(&mut self, index: usize, center: Pos2, selected: bool) {
        let (Some(x), Some(y)) = (
            (center.x / GAP).floor().to_i32(),
            (center.y / GAP).floor().to_i32(),
        ) else {
            return;
        };
        for row in y - 1..=y + 1 {
            for col in x - 1..=x + 1 {
                if let Some(neighbors) = self.cells.get(&(col, row)) {
                    for &near in neighbors {
                        let group = &mut self.groups[near];
                        if group.center.distance_sq(center) < GAP * GAP {
                            group.members.push(index);
                            group.selected |= selected;
                            return;
                        }
                    }
                }
            }
        }
        self.cells
            .entry((x, y))
            .or_default()
            .push(self.groups.len());
        self.groups.push(Group {
            center,
            members: vec![index],
            selected,
        });
    }
}

impl Editor {
    fn visible_groups(&self, area: Rect, page: &Page, scene: &Scene) -> Vec<Group> {
        let mut groups = Groups::default();
        let threads = &self.view.state.threads;
        let active = self.discussion.active(&page.id);
        let mut included = false;
        let mut add = |index: usize, thread: &Thread, selected| {
            if matches!(&thread.anchor,Anchor::Point{page:id,..} if id!=&page.id) {
                return;
            }
            if let Some((x, y)) = thread.position(scene) {
                let center = self.canvas.screen(area, Bounds::new(x, y, 0., 0.)).min + OFFSET;
                if area.expand(15.).contains(center) {
                    groups.push(index, center, selected);
                }
            }
        };
        for index in self.discussion.list.threads() {
            let thread = &threads[index];
            let selected = active == Some(&thread.id);
            included |= selected;
            add(index, thread, selected);
        }
        // Keep a newly posted or just resolved thread visible while its detail is open.
        if !included
            && let Some(id) = active
            && let Some((index, t)) = threads.iter().enumerate().find(|(_, t)| t.id == id)
        {
            add(index, t, true);
        }
        groups.groups
    }

    pub(super) fn pins(&mut self, ui: &Ui, page: &Page, scene: &Scene) -> Vec<Pin> {
        let groups = self.visible_groups(ui.max_rect(), page, scene);
        let mut pins = Vec::with_capacity(groups.len());
        let mut expansion = self.discussion.spread.take();
        let mut open = None;
        for group in groups {
            let index = group.members[0];
            if group.members.len() == 1 {
                pins.push(Pin {
                    index,
                    center: group.center,
                    expanded: false,
                });
                continue;
            }
            let first = &self.view.state.threads[index].id;
            if expansion.as_ref().is_some_and(|s| s.first == *first) {
                open = Some(group);
            } else if group.badge(ui, first, self.colors, self.discussion.placement.is_none()) {
                self.discussion.spread = Some(Spread {
                    first: first.clone(),
                    offset: 0,
                });
            }
        }
        if let (Some(group), Some(mut spread)) = (open, expansion.take()) {
            let keep = group.expand(ui, &mut pins, self.colors, &mut spread);
            if keep && self.discussion.spread.is_none() {
                self.discussion.spread = Some(spread);
            }
        }
        pins
    }
}

impl Group {
    fn badge(&self, ui: &Ui, first: &str, colors: Palette, interactive: bool) -> bool {
        let count = self.members.len();
        let rect = Rect::from_center_size(self.center, vec2(34., 34.));
        let button = interactive.then(|| {
            pin_button(
                ui,
                rect,
                ("comment-group", first),
                &format!("Раскрыть обсуждения · {count}"),
            )
        });
        let bright = self.selected
            || button
                .as_ref()
                .is_some_and(|r| r.hovered() || r.has_focus());
        let ink = if bright { colors.accent } else { colors.text };
        ui.painter()
            .circle(self.center, 16., colors.well, Stroke::new(1.5, ink));
        ui.painter().circle_filled(self.center, 13., ink);
        ui.painter().text(
            self.center,
            Align2::CENTER_CENTER,
            format!("×{count}"),
            font(
                if count < 10 {
                    12.
                } else if count < 100 {
                    10.
                } else {
                    8.
                },
                true,
            ),
            colors.well,
        );
        button.is_some_and(|r| r.on_hover_text("Показать метки по отдельности").clicked())
    }

    fn expand(&self, ui: &Ui, pins: &mut Vec<Pin>, colors: Palette, spread: &mut Spread) -> bool {
        let area = ui.max_rect();
        let room = Rect::from_min_max(area.min + vec2(24., 92.), area.max - vec2(6., 6.));
        let total = self.members.len();
        let radius = RADIUS * if total <= 6 { 1. } else { 2. };
        let safe = room.shrink(radius + 17.);
        let center = if safe.is_positive() {
            safe.clamp(self.center)
        } else {
            room.center()
        };
        spread.offset = spread.offset.min((total - 1) / CAPACITY * CAPACITY);
        let next = (spread.offset + CAPACITY).min(total);
        let segment = &self.members[spread.offset..next];
        let painter = ui.painter();
        let line = Stroke::new(1., colors.dim);
        painter.line_segment([self.center, center], line);
        for (i, &index) in segment.iter().enumerate() {
            let pos = center + ring(i, segment.len());
            painter.line_segment([center, pos], line);
            pins.push(Pin {
                index,
                center: pos,
                expanded: true,
            });
        }
        let more = next < total;
        let label = if more {
            "Следующие обсуждения"
        } else {
            "Свернуть обсуждения"
        };
        let button = pin_button(
            ui,
            Rect::from_center_size(center, vec2(34., 34.)),
            ("spread", &spread.first),
            label,
        );
        painter.circle(center, 16., colors.well, Stroke::new(1.5, colors.accent));
        let title = if more {
            format!("{next}…")
        } else {
            "×".to_owned()
        };
        painter.text(
            center,
            Align2::CENTER_CENTER,
            title,
            font(if more { 12. } else { 18. }, true),
            colors.accent,
        );
        if button.on_hover_text(label).clicked() {
            spread.offset = next;
            return more;
        }
        true
    }
}

fn ring(i: usize, count: usize) -> Vec2 {
    let (slot, slots, radius) = if i < 6 {
        (i, count.min(6), RADIUS)
    } else {
        (i - 6, count - 6, 2. * RADIUS)
    };
    let step = TAU / slots.to_f32().unwrap_or(1.);
    let angle = slot.to_f32().unwrap_or_default().mul_add(step, -FRAC_PI_2);
    Vec2::angled(angle) * radius
}
