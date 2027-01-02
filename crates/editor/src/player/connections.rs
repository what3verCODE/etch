mod paint;

use crate::{After, Editor, Rail, Tool};
use eframe::egui::{self, CursorIcon, Key, Pos2, Rect, Response, Ui, vec2};
use etch_core::{
    document::{Bounds, Click, Kind, Layer, Page, new_id},
    edit::{Operation, Properties},
    prototype::{Flow, Interaction, ViewerVisibility},
    scene::{Item, Scene},
};
use std::sync::Arc;

pub struct Connection {
    source: String,
    origin: String,
    trigger: Handle,
    before: Click,
    start: Pos2,
    current: Pos2,
    target: Destination,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(super) enum Trigger {
    Click,
    Enter,
    Leave,
    Press,
    Over,
    Timer,
}

impl Trigger {
    pub(super) const fn event(event: &Interaction) -> Self {
        match event {
            Interaction::Click { .. } => Self::Click,
            Interaction::MouseEnter { .. } => Self::Enter,
            Interaction::MouseLeave { .. } => Self::Leave,
            Interaction::MousePress { .. } => Self::Press,
            Interaction::MouseOver { .. } => Self::Over,
            Interaction::AfterDelay { .. } => Self::Timer,
        }
    }

    fn handle(self, bounds: Rect) -> Pos2 {
        let offset = match self {
            Self::Click => 0.,
            Self::Enter => -22.,
            Self::Leave => 22.,
            Self::Press => -44.,
            Self::Over => -66.,
            Self::Timer => 44.,
        };
        bounds.right_center() + vec2(12., offset)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Handle {
    event: Trigger,
    index: Option<usize>,
    repeat: usize,
}

impl Handle {
    fn handle(self, bounds: Rect) -> Pos2 {
        use num_traits::ToPrimitive as _;
        self.event.handle(bounds) + vec2(22. * self.repeat.to_f32().unwrap_or_default(), 0.)
    }

    fn fields(self, layer: &Layer, action: Click) -> Properties {
        let mut fields = Properties::default();
        if let Some(i) = self.index {
            let mut events = layer.interactions.clone();
            if action.is_none() {
                events.remove(i);
            } else {
                *events[i].action_mut() = action;
            }
            fields.interactions = Some(events);
        } else {
            fields.click = Some(action);
        }
        fields
    }
}

fn links(layer: &Layer) -> impl Iterator<Item = (Handle, &Click)> {
    let first = Handle {
        event: Trigger::Click,
        index: None,
        repeat: 0,
    };
    let mut counts = [0_usize; Trigger::Timer as usize + 1];
    counts[Trigger::Click as usize] = 1;
    std::iter::once((first, &layer.click)).chain(layer.interactions.iter().enumerate().map(
        move |(i, interaction)| {
            let event = Trigger::event(interaction);
            let repeat = counts[event as usize];
            counts[event as usize] += 1;
            (
                Handle {
                    event,
                    index: Some(i),
                    repeat,
                },
                interaction.action(),
            )
        },
    ))
}

pub(super) fn board<'a>(scene: &'a Scene, mut item: &'a Item) -> Option<&'a Item> {
    while let Some(index) = item.parent {
        item = &scene.items[index];
    }
    matches!(item.layer.kind, Kind::Board { .. }).then_some(item)
}

fn connected(scene: &Scene, origin: &str) -> bool {
    scene.items.iter().any(|item| {
        links(&item.layer)
            .filter_map(|(_, action)| action.target())
            .any(|target| {
                target == origin
                    || board(scene, item).is_some_and(|parent| parent.layer.id == origin)
            })
    })
}

fn nearest_board<'a>(scene: &'a Scene, mut item: &'a Item) -> Option<&'a Item> {
    while !matches!(item.layer.kind, Kind::Board { .. }) {
        item = &scene.items[item.parent?];
    }
    Some(item)
}

enum Destination {
    Board { layer: Arc<Layer>, bounds: Rect },
    Empty,
    Invalid,
}

impl Editor {
    pub(super) fn edit_interaction(
        &mut self,
        page: &Page,
        scene: &Scene,
        item: &Item,
        fields: Properties,
        base: u64,
        reveal: Option<&Item>,
    ) {
        let adds_link = fields.click.as_ref().and_then(Click::target).is_some()
            || fields
                .interactions
                .as_ref()
                .is_some_and(|events| events.iter().any(|event| event.action().target().is_some()));
        let mut operations = vec![Operation::set(item.layer.id.clone(), fields)];
        if let Some(target) = reveal {
            if target.locked {
                self.flash("Разблокируй доску, чтобы включить её в просмотр");
                return;
            }
            operations.push(Operation::set(
                target.layer.id.clone(),
                Properties {
                    hide_in_viewer: Some(ViewerVisibility(Some(false))),
                    ..Properties::default()
                },
            ));
        }
        if adds_link
            && let Some(origin) = board(scene, item)
            && !page.flows.iter().any(|flow| flow.start == origin.layer.id)
            && !connected(scene, &origin.layer.id)
        {
            let mut flows = page.flows.clone();
            flows.push(Flow {
                id: new_id(),
                name: origin.layer.name.clone(),
                start: origin.layer.id.clone(),
            });
            operations.push(Operation::SetFlows {
                page: page.id.clone(),
                flows,
            });
        }
        self.edit_at(base, "Взаимодействие", operations, After::Stay);
    }

    fn on_canvas(&self, area: Rect, toolbar: Rect, pos: Pos2) -> bool {
        area.contains(pos)
            && (!self.preferences.panels || !toolbar.contains(pos))
            && self.ruler(area, pos).is_none()
    }

    fn connection_target(
        &self,
        scene: &Scene,
        origin: &str,
        area: Rect,
        toolbar: Rect,
        pos: Pos2,
    ) -> Destination {
        if !self.on_canvas(area, toolbar, pos) {
            return Destination::Invalid;
        }
        let world = self.canvas.world(area, pos);
        let hit = scene
            .visible(Bounds::new(world.0, world.1, 0., 0.))
            .into_iter()
            .rev()
            .find(|item| item.contains(scene, world));
        let Some(item) = hit else {
            return Destination::Empty;
        };
        if let Some(target) = nearest_board(scene, item)
            && target.layer.id != origin
            && target.contains(scene, world)
        {
            Destination::Board {
                layer: Arc::clone(&target.layer),
                bounds: self.canvas.screen(area, target.extent()),
            }
        } else {
            Destination::Invalid
        }
    }

    fn connection_source<'a>(&self, page: &Page, scene: &'a Scene) -> Option<(&'a Item, &'a Item)> {
        if !self.actor.can_edit()
            || page.library.is_some()
            || self.pending.is_some()
            || self.canvas.tool != Tool::Move
            || self.canvas.gesture.is_some()
            || self.canvas.path.is_some()
            || self.inline.is_some()
            || self.documents.is_some()
            || self.dialog.is_some()
            || self.player.is_some()
        {
            return None;
        }
        let item = self
            .selected(scene)
            .filter(|item| !item.locked && item.visible_bounds.is_some())?;
        Some((item, nearest_board(scene, item)?))
    }

    pub(crate) fn connection_pointer(
        &mut self,
        ui: &Ui,
        response: &Response,
        page: &Page,
        scene: &Scene,
        toolbar: Rect,
    ) -> bool {
        if self.rail != Rail::Prototype {
            self.connection = None;
            return false;
        }
        let active = self.connection.take();
        let Some((item, origin)) = self.connection_source(page, scene) else {
            return active.is_some();
        };
        let Some(pos) = ui.input(|input| input.pointer.interact_pos()) else {
            return active.is_some();
        };
        if !ui.input(|input| input.focused) || egui::Popup::is_any_open(ui.ctx()) {
            return active.is_some();
        }
        let area = response.rect;
        let layer = &item.layer;
        let Some(mut drag) = active else {
            if ui.input(|input| input.pointer.primary_pressed() && !input.key_down(Key::Space))
                && self.on_canvas(area, toolbar, pos)
                && let Some((trigger, action)) = links(layer).find(|(trigger, _)| {
                    trigger
                        .handle(self.canvas.screen(area, item.extent()))
                        .distance(pos)
                        <= 10.
                })
            {
                self.connection = Some(Connection {
                    source: layer.id.clone(),
                    origin: origin.layer.id.clone(),
                    trigger,
                    before: action.clone(),
                    start: pos,
                    current: pos,
                    target: Destination::Invalid,
                });
                return true;
            }
            return false;
        };
        if drag.source != layer.id || drag.origin != origin.layer.id {
            return true;
        }
        if !links(layer).any(|(trigger, action)| trigger == drag.trigger && *action == drag.before)
        {
            self.flash("Связь уже изменилась, повтори перетаскивание");
            return true;
        }
        if let Destination::Board { layer: last, .. } = &drag.target
            && scene.get(&last.id).is_none_or(|item| {
                item.layer.hide_in_viewer != last.hide_in_viewer
                    || !item.contains(scene, self.canvas.world(area, drag.current))
            })
        {
            self.flash("Целевая доска изменилась, повтори перетаскивание");
            return true;
        }
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        drag.current = pos;
        drag.target = self.connection_target(scene, &drag.origin, area, toolbar, pos);
        if ui.input(|input| input.pointer.primary_released()) && drag.moved() {
            let reveal = match &drag.target {
                Destination::Board { layer: target, .. } => scene
                    .get(&target.id)
                    .filter(|item| !item.viewer_included(page)),
                Destination::Invalid | Destination::Empty => None,
            };
            if let Some(fields) = drag.finish(layer) {
                self.edit_interaction(page, scene, item, fields, self.view.state.revision, reveal);
            }
        } else if ui.input(|input| input.pointer.primary_down()) {
            self.connection = Some(drag);
        }
        true
    }
}

impl Connection {
    fn moved(&self) -> bool {
        self.start.distance(self.current) > 4.
    }

    fn finish(self, layer: &Layer) -> Option<Properties> {
        let mut action = self.before;
        match self.target {
            Destination::Invalid => return None,
            Destination::Empty if action.is_none() => return None,
            Destination::Empty => action = Click::None,
            Destination::Board {
                layer: target_layer,
                ..
            } => {
                let id = &target_layer.id;
                if action.target() == Some(id.as_str()) {
                    return None;
                }
                if let Click::CloseOverlay { target, .. } = &mut action {
                    *target = Some(id.clone());
                } else {
                    let overlay = matches!(action, Click::OpenOverlay { .. });
                    super::controls::retarget(&mut action, Some(id), None, overlay);
                }
            }
        }
        Some(self.trigger.fields(layer, action))
    }
}
