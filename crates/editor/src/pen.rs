//! Vector tools keep their drag previews private to the window. Each release is one edit.
mod bending;
mod drawing;
mod editing;
mod paint;
mod segment;
mod selection;

use crate::{Editor, Tool};
use eframe::egui::{CursorIcon, Key, Modifiers, Pos2, Response, Ui};
use etch_core::{
    document::Page,
    scene::Scene,
    vector::{Contour, Control, Node, NodeId, PathEdit, Vector},
};
use kurbo::Point;
use num_traits::ToPrimitive as _;
pub use selection::Selection;
use std::sync::Arc;

pub enum Mode {
    Draw(Drawing),
    Edit(Editing),
}

pub struct Drawing {
    base: u64,
    parent: String,
    contour: Contour,
    redo: Vec<Node>,
    start: Option<Point>,
}

pub struct Editing {
    id: String,
    base: u64,
    source: Arc<Vector>,
    selected: selection::Parts,
    marker: Option<Point>,
    drag: Option<Drag>,
}

enum Change {
    Nodes(PathEdit),
    RemoveSegments(Vec<NodeId>),
    Bend(bending::Bend),
}

enum Drag {
    Node(NodeDrag),
    Segment(segment::Segment),
    Bend(bending::Bend),
    Area(selection::Marquee),
}

struct NodeDrag {
    start: Point,
    node: NodeId,
    control: Option<Control>,
    preview: Option<PathEdit>,
}

#[derive(PartialEq, Eq)]
enum Phase {
    Press,
    Motion,
    Release,
    Hover,
}

struct Input {
    point: Point,
    world: Pos2,
    phase: Phase,
    modifiers: Modifiers,
    tolerance: f64,
}

impl Input {
    /// Захват участка и изгиб начинаются после смещения на пять экранных пикселей.
    fn drag_target(&self, start: Pos2, pixels: bool, zoom: f32, dragging: bool) -> Option<Point> {
        let snapped = |pos: Pos2| {
            let at = Point::new(f64::from(pos.x), f64::from(pos.y));
            if pixels {
                drawing::snap_pixel(at, f64::from(zoom))
            } else {
                at
            }
        };
        let current = snapped(self.world);
        (dragging || snapped(start).distance(current) * f64::from(zoom) >= 5.).then_some(current)
    }
}

fn point(pt: Point) -> (f32, f32) {
    (
        pt.x.to_f32().unwrap_or_default(),
        pt.y.to_f32().unwrap_or_default(),
    )
}

impl Editor {
    pub(super) fn edit_content(&mut self, scene: &Scene) {
        if let Some(item) = self.selected(scene)
            && !item.locked
            && self.actor.can_edit()
            && self.view.state.document.pages[self.page].library.is_none()
            && item.visible_bounds.is_some()
            && let Ok(path) = item.layer.node_path()
        {
            self.canvas.cancel();
            self.canvas.path = Some(Mode::Edit(Editing {
                id: item.layer.id.clone(),
                base: self.view.state.revision,
                source: path,
                selected: selection::Parts::default(),
                marker: None,
                drag: None,
            }));
        } else {
            self.start_text();
        }
    }

    pub(super) fn path_pointer(
        &mut self,
        ui: &Ui,
        response: &Response,
        scene: &Scene,
        page: &Page,
        over: bool,
    ) -> bool {
        if !self.actor.can_edit()
            || page.library.is_some()
            || (self.canvas.path.is_none()
                && !matches!(self.canvas.tool, Tool::Pen | Tool::Pencil)
                && !self.canvas.tool.is_line())
        {
            return false;
        }
        let Some(pos) = ui.input(|i| i.pointer.interact_pos()) else {
            return true;
        };
        let phase = ui.input(|i| {
            if over && i.pointer.primary_pressed() && response.is_pointer_button_down_on() {
                Phase::Press
            } else if i.pointer.primary_released() {
                Phase::Release
            } else if i.pointer.primary_down() {
                Phase::Motion
            } else {
                Phase::Hover
            }
        });
        if over {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }
        let world = self.canvas.world(response.rect, pos);
        let mut input = Input {
            point: Point::new(f64::from(world.0), f64::from(world.1)),
            world: Pos2::new(world.0, world.1),
            phase,
            modifiers: ui.input(|i| i.modifiers),
            tolerance: 6. / f64::from(self.canvas.camera.zoom),
        };
        match self.canvas.path.take() {
            Some(Mode::Edit(mut edit)) => {
                let Some(item) = scene
                    .get(&edit.id)
                    .filter(|item| !item.locked && item.layer.can_edit_nodes())
                else {
                    return true;
                };
                if self.canvas.selection.as_slice() != [edit.id.as_str()] {
                    return false;
                }
                let (x, y) = item.local(world);
                input.point = Point::new(f64::from(x), f64::from(y));
                let action = if self.pending.is_some() || (!over && input.phase == Phase::Hover) {
                    edit.cancel_drag();
                    None
                } else {
                    edit.node_input(
                        item,
                        &input,
                        self.preferences.pixels.snap,
                        self.canvas.camera.zoom,
                    )
                };
                self.canvas.path = Some(Mode::Edit(edit));
                if let Some(action) = action {
                    self.send_path(scene, action);
                }
            }
            Some(Mode::Draw(drawing)) => self.pen_input(drawing, &input, scene),
            None if input.phase == Phase::Press => {
                let parent = if self.canvas.tool.is_line() {
                    crate::canvas::containing_board(scene, world)
                        .map_or_else(|| page.id.clone(), |item| item.layer.id.clone())
                } else {
                    self.canvas.selection.clear();
                    crate::canvas::board_at(scene, world, &page.id).to_owned()
                };
                self.pen_input(
                    Drawing {
                        base: self.view.state.revision,
                        parent,
                        contour: Contour::default(),
                        redo: vec![],
                        start: None,
                    },
                    &input,
                    scene,
                );
            }
            None => (),
        }
        true
    }

    pub(super) fn path_key(&mut self, scene: &Scene, key: Key, modifiers: Modifiers) -> bool {
        let Some(mode) = &mut self.canvas.path else {
            return false;
        };
        if key == Key::Escape
            && let Mode::Edit(edit) = mode
            && edit.drag.is_some()
        {
            edit.cancel_drag();
            return true;
        }
        if key == Key::Escape || (key == Key::V && !modifiers.command) {
            self.canvas.cancel();
            return true;
        }
        match mode {
            Mode::Draw(draft) => match key {
                Key::Enter => self.finish_drawing(scene),
                Key::Z if modifiers.command && modifiers.shift => {
                    if let Some(node) = draft.redo.pop() {
                        draft.contour.nodes.push(node);
                    }
                }
                Key::Backspace | Key::Delete | Key::Z if key != Key::Z || modifiers.command => {
                    if let Some(node) = draft.contour.nodes.pop() {
                        draft.redo.push(node);
                    }
                }
                _ => return false,
            },
            Mode::Edit(edit) => {
                if edit.drag.is_some() {
                    return true;
                }
                if modifiers.command {
                    return false;
                }
                if key == Key::Enter {
                    self.canvas.cancel();
                    return true;
                }
                match edit.key(key, modifiers) {
                    editing::Command::Skip => return false,
                    editing::Command::Handled => (),
                    editing::Command::Hint(message) => self.flash(message),
                    editing::Command::Apply(action) => self.send_path(scene, action),
                }
            }
        }
        true
    }
}
