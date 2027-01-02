use super::{Events, Hover, Overlay, Phase, Player, motion};
use crate::Editor;
use eframe::egui::{Pos2, Rect, Response, Ui};
use etch_core::{document::Click, prototype::Animation, scene::Camera};

/// An overlay can hide its own trigger. Keep the shape and its original
/// viewport mapping available until the pointer leaves the trigger.
#[derive(Clone, Copy)]
pub(super) struct Region {
    pub page: usize,
    pub area: Rect,
    pub clip: Rect,
    pub camera: Camera,
}

impl Hover {
    fn contains(&self, editor: &Editor, point: Pos2) -> bool {
        let region = self.region;
        let delta = point - region.area.min;
        region.clip.contains(point)
            && editor.view.scenes.get(region.page).is_some_and(|scene| {
                scene.get(&self.id).is_some_and(|item| {
                    let world = region.camera.world(delta.x, delta.y);
                    super::picking::over_trigger(scene, item, world)
                })
            })
    }
}

enum Undo {
    Remove {
        serial: u64,
        animation: Option<Animation>,
    },
    Restore {
        index: usize,
        overlay: Box<Overlay>,
        animation: Option<Animation>,
    },
}

#[derive(Default)]
pub(super) struct Temporary {
    revision: Option<u64>,
    press: Vec<Undo>,
    hover: Vec<Undo>,
    serial: u64,
}

impl Temporary {
    pub(super) const fn next(&mut self) -> u64 {
        self.serial = self.serial.wrapping_add(1);
        self.serial
    }
}

const fn navigates(action: &Click) -> bool {
    matches!(
        action,
        Click::Navigate {
            target: Some(_),
            ..
        } | Click::Back
            | Click::OpenUrl { .. }
    )
}

impl Player {
    fn temporary_action(&mut self, editor: &Editor, action: Click, now: f64) -> Option<Undo> {
        let target = match &action {
            Click::OpenOverlay {
                target: Some(target),
                ..
            } => Some(target.as_str()),
            Click::CloseOverlay { target, .. } => target.as_deref(),
            _ => {
                self.follow(editor, action, now);
                return None;
            }
        };
        let existing = self
            .overlays
            .iter()
            .rposition(|o| target.is_none_or(|id| id == o.target));
        let animation = action.animation();
        if let Some(index) = existing {
            if matches!(action, Click::OpenOverlay { toggle: false, .. })
                || matches!(self.overlays[index].phase, Phase::Closing { .. })
            {
                return None;
            }
            let overlay = Box::new(self.overlays[index].clone());
            self.follow(editor, action, now);
            return Some(Undo::Restore {
                index,
                overlay,
                animation,
            });
        }
        let count = self.overlays.len();
        let toggle = matches!(action, Click::OpenOverlay { toggle: true, .. });
        self.follow(editor, action, now);
        self.overlays.get(count).map(|overlay| Undo::Remove {
            serial: overlay.serial,
            animation: if toggle {
                animation.map(motion::reverse)
            } else {
                None
            },
        })
    }

    fn release(&mut self, actions: Vec<Undo>, now: f64, stale: bool) {
        for undo in actions.into_iter().rev() {
            self.release_action(undo, now, stale);
        }
    }

    fn release_action(&mut self, undo: Undo, now: f64, stale: bool) {
        match undo {
            Undo::Remove { serial, animation } => {
                // A second gesture may be temporarily hiding this very overlay.
                for other in [&mut self.temporary.press, &mut self.temporary.hover] {
                    other.retain(|entry| !matches!(entry,Undo::Restore{overlay,..} if overlay.serial == serial));
                }
                if let Some(index) = self.overlays.iter().position(|o| o.serial == serial) {
                    self.close(index, animation.filter(|_| !stale), now);
                }
            }
            Undo::Restore {
                index,
                mut overlay,
                animation,
            } if !stale => {
                if let Some(active) = self
                    .overlays
                    .iter()
                    .position(|o| o.target == overlay.target)
                {
                    if self.overlays[active].serial != overlay.serial {
                        return;
                    }
                    self.overlays.remove(active);
                }
                overlay.opened = now;
                overlay.phase = Phase::Open(animation);
                self.overlays
                    .insert(index.min(self.overlays.len()), *overlay);
            }
            Undo::Restore { .. } => (),
        }
    }

    pub(super) fn synchronize_pointer(&mut self, ui: &Ui, revision: u64, now: f64) {
        let stale = self
            .temporary
            .revision
            .replace(revision)
            .is_some_and(|last| last != revision);
        let (focused, down) = ui.input(|input| (input.focused, input.pointer.primary_down()));
        if !focused || stale || !down {
            let press = std::mem::take(&mut self.temporary.press);
            self.release(press, now, stale);
        }
        if !focused || stale {
            let over = std::mem::take(&mut self.temporary.hover);
            self.release(over, now, stale);
            self.pressed.clear();
            if !focused {
                self.hover = None;
            } else if let Some(old) = &mut self.hover {
                old.leave.clear();
            }
        }
    }

    pub(super) fn press_triggered(
        &mut self,
        editor: &Editor,
        ui: &Ui,
        response: &Response,
        events: &mut Events,
        now: f64,
    ) -> bool {
        let pointer = ui.input(|i| i.pointer.hover_pos());
        if self
            .temporary
            .hover
            .iter()
            .any(|entry| matches!(entry, Undo::Restore { .. }))
            && let Some(old) = self.hover.as_ref()
            && pointer.is_some_and(|p| old.contains(editor, p))
        {
            events.hover = Some(old.clone());
        }
        if !response.contains_pointer() || !ui.input(|i| i.pointer.primary_pressed()) {
            return false;
        }
        if events.press.is_empty() {
            self.pressed.clone_from(&events.click);
            return false;
        }
        self.pressed.clear();
        let changed = events.press.iter().any(navigates);
        self.temporary.press = events
            .press
            .drain(..)
            .filter_map(|action| self.temporary_action(editor, action, now))
            .collect();
        if !changed {
            for action in events.click.drain(..) {
                self.follow(editor, action, now);
            }
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            let press = std::mem::take(&mut self.temporary.press);
            self.release(press, now, false);
        }
        true
    }

    pub(super) fn change_hover(&mut self, editor: &Editor, hover: Option<Hover>, now: f64) -> bool {
        if let Some(old) = self.hover.take() {
            let navigating = old.leave.iter().any(navigates);
            for action in old.leave {
                self.follow(editor, action, now);
            }
            let held = std::mem::take(&mut self.temporary.hover);
            self.release(held, now, false);
            if navigating {
                return true;
            }
        }
        let Some(new) = hover else {
            return false;
        };
        let enter = new.enter.clone();
        let over = new.over.clone();
        let triggered = !enter.is_empty() || !over.is_empty();
        self.hover = Some(new);
        for action in enter {
            self.follow(editor, action, now);
        }
        if self.hover.is_some() && self.link.is_none() {
            self.temporary.hover = over
                .into_iter()
                .filter_map(|action| self.temporary_action(editor, action, now))
                .collect();
        }
        triggered
    }
}
