//! Collect prototype targets in the same order as the paint passes.
use super::{Events, Hover, Surface, temporary};
use crate::viewport::Phase;
use eframe::egui::Rect;
use etch_core::{
    document::{Bounds, Kind, Layer},
    prototype::Interaction,
    scene::{Camera, Item, Scene},
};

pub(super) fn painted(scene: &Scene, item: &Item, phase: Phase, point: (f32, f32)) -> bool {
    let layer = &item.layer;
    if phase == Phase::Border {
        return item.contains_board_stroke(scene, point);
    }
    if !item.contains(scene, point) {
        return false;
    }
    // A group delegates its events through the children it wraps. An absent
    // fill has no surface, unlike an existing fill on a zero-opacity layer.
    match layer.kind {
        Kind::SvgDefinitions { .. } => false,
        Kind::Group { .. } if !layer.combination.is_boolean() => false,
        Kind::Board { .. } if !layer.hits_fill() => {
            phase == Phase::Whole && layer.has_stroke() && item.contains_board_stroke(scene, point)
        }
        Kind::Rectangle | Kind::Ellipse if !layer.hits_fill() && !layer.has_stroke() => false,
        _ => true,
    }
}

// While a temporary close hides the overlay there is no paint pass for its
// trigger. Query the original subtree at the pointer, not its bounding box.
pub(super) fn over_trigger(scene: &Scene, trigger: &Item, point: (f32, f32)) -> bool {
    painted(scene, trigger, Phase::Whole, point)
        || !trigger.layer.children().is_empty()
            && scene
                .intersecting(Bounds::new(point.0, point.1, 0., 0.))
                .any(|item| {
                    crate::viewport::inside(scene, item, trigger)
                        && painted(scene, item, Phase::Whole, point)
                })
}

#[derive(Default)]
pub(super) struct Targets {
    pinned: Option<usize>,
    button: Option<usize>,
    hover: Option<usize>,
}

impl Targets {
    pub(super) fn touch(
        &mut self,
        index: usize,
        layer: &Layer,
        pinned: Option<usize>,
        phase: Phase,
    ) {
        // A foreground frame stroke and a fixed subtree both mask controls
        // below them, even if they have no action of their own.
        if self.pinned != pinned || phase == Phase::Border {
            self.pinned = pinned;
            self.button = None;
            self.hover = None;
        }
        self.include(index, layer);
    }

    fn include(&mut self, index: usize, layer: &Layer) {
        if !layer.click.is_none() {
            self.button = self.button.max(Some(index));
        }
        for event in &layer.interactions {
            match event {
                Interaction::Click { .. } | Interaction::MousePress { .. } => {
                    self.button = self.button.max(Some(index));
                }
                Interaction::MouseOver { .. }
                | Interaction::MouseEnter { .. }
                | Interaction::MouseLeave { .. } => self.hover = self.hover.max(Some(index)),
                Interaction::AfterDelay { .. } => (),
            }
        }
    }

    pub(super) fn apply(
        mut self,
        surface: &Surface<'_>,
        events: &mut Events,
        clip: Rect,
        camera: Camera,
    ) {
        // In the SVG viewer a handler on a group or unfilled frame still
        // receives the event from a painted descendant. Prefer the innermost
        // matching handler for each gesture.
        let mut current = events.hit;
        while let Some(index) = current.filter(|&index| index != surface.index) {
            let Some(parent) = surface.scene.items[index].parent else {
                break;
            };
            self.include(parent, &surface.scene.items[parent].layer);
            current = Some(parent);
        }
        if let Some(index) = self.button {
            let layer = &surface.scene.items[index].layer;
            if !layer.click.is_none() {
                events.click.push(layer.click.clone());
            }
            for interaction in &layer.interactions {
                if let Interaction::MousePress { action } = interaction {
                    events.press.push(action.clone());
                } else if let Interaction::Click { action } = interaction {
                    events.click.push(action.clone());
                }
            }
        }
        if let Some(index) = self.hover {
            let item = &surface.scene.items[index];
            let mut hover = Hover {
                id: item.layer.id.clone(),
                enter: Vec::new(),
                leave: Vec::new(),
                over: Vec::new(),
                region: temporary::Region {
                    page: surface.page,
                    area: surface.area_for(&surface.scene.items[self.pinned.unwrap_or(index)]),
                    clip,
                    camera,
                },
            };
            for interaction in &item.layer.interactions {
                match interaction {
                    Interaction::MouseEnter { action } => hover.enter.push(action.clone()),
                    Interaction::MouseLeave { action } => hover.leave.push(action.clone()),
                    Interaction::MouseOver { action } => hover.over.push(action.clone()),
                    _ => (),
                }
            }
            events.hover = Some(hover);
        }
    }
}
