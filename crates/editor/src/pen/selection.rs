use super::{Change, Drag, Editing, Input, Mode, point};
use crate::{After, Editor};
use eframe::egui::{Context, Pos2, Rect};
use etch_core::{
    document::Kind,
    edit::Operation,
    scene::{Item, Scene},
    vector::{NodeId, Nodes, PathEdit},
};
use std::{collections::BTreeSet, sync::Arc};

pub struct Selection {
    id: String,
    parts: Parts,
}

/// Узлы и участки выбираются раздельно. При перемещении общий конец двух участков учитывается один раз.
#[derive(Clone, Default)]
pub(super) struct Parts {
    pub(super) nodes: BTreeSet<NodeId>,
    pub(super) segments: BTreeSet<[NodeId; 2]>,
}

impl Parts {
    pub(super) fn moving_nodes(&self) -> Vec<NodeId> {
        let mut nodes = self.nodes.clone();
        nodes.extend(self.segments.iter().flatten().copied());
        nodes.into_iter().collect()
    }
}

enum Select {
    Replace,
    Add,
    Remove,
}

pub(super) struct Marquee {
    start: Pos2,
    current: Pos2,
    initial: Parts,
    behavior: Select,
}

impl Marquee {
    pub(super) fn begin(edit: &Editing, input: &Input) -> Self {
        let behavior = if !input.modifiers.shift {
            Select::Replace
        } else if input.modifiers.command {
            Select::Remove
        } else {
            Select::Add
        };
        Self {
            start: input.world,
            current: input.world,
            initial: edit.selected.clone(),
            behavior,
        }
    }

    pub(super) fn rect(&self, zoom: f32) -> Option<Rect> {
        let rect = Rect::from_two_pos(self.start, self.current);
        (rect.width().max(rect.height()) * zoom > 10.).then_some(rect)
    }

    pub(super) fn update(
        &mut self,
        current: Pos2,
        zoom: f32,
        item: &Item,
        nodes: &Nodes,
        selected: &mut Parts,
    ) {
        self.current = current;
        if matches!(self.behavior, Select::Replace) {
            *selected = Parts::default();
        } else {
            selected.clone_from(&self.initial);
        }
        let Some(rect) = self.rect(zoom) else {
            return;
        };
        for (part, contour) in nodes.0.iter().enumerate() {
            for (index, node) in contour.nodes.iter().enumerate() {
                let (x, y) = item.world(point(node.point));
                if rect.contains(Pos2::new(x, y)) {
                    match self.behavior {
                        Select::Replace | Select::Add => {
                            selected.nodes.insert([part, index]);
                        }
                        Select::Remove => {
                            selected.nodes.remove(&[part, index]);
                        }
                    }
                }
            }
        }
    }
}

impl Editing {
    pub(super) fn cancel_drag(&mut self) {
        self.marker = None;
        if let Some(Drag::Area(area)) = self.drag.take() {
            self.selected = area.initial;
        }
    }

    fn after(&self, action: &Change) -> Selection {
        let parts = match action {
            Change::Nodes(PathEdit::Insert {
                after: [part, index],
                ..
            }) => Parts {
                nodes: BTreeSet::from([[*part, index + 1]]),
                ..Parts::default()
            },
            Change::Nodes(
                PathEdit::Join { .. } | PathEdit::Separate { .. } | PathEdit::Delete { .. },
            )
            | Change::RemoveSegments(_) => Parts::default(),
            _ => self.selected.clone(),
        };
        Selection {
            id: self.id.clone(),
            parts,
        }
    }
}

impl Editor {
    pub(crate) fn sync_path(&mut self, scene: &Scene, ctx: &Context) {
        if self.canvas.tool.is_line()
            && let Some(Mode::Draw(draft)) = &self.canvas.path
        {
            let stale = draft.base != self.view.state.revision;
            if stale
                || !self.actor.can_edit()
                || self.pending.is_some()
                || self.dialog.is_some()
                || ctx.input(|input| !input.focused || input.pointer.interact_pos().is_none())
            {
                self.canvas.cancel();
                if stale {
                    self.flash("Макет изменился, проведи линию заново");
                }
            }
            return;
        }
        let Some(Mode::Edit(edit)) = &mut self.canvas.path else {
            return;
        };
        let Some(item) = scene.get(&edit.id).filter(|item| {
            self.actor.can_edit()
                && !item.locked
                && item.visible_bounds.is_some()
                && self.view.state.document.pages[self.page].library.is_none()
                && self.canvas.selection.as_slice() == [edit.id.as_str()]
        }) else {
            self.canvas.path = None;
            return;
        };
        if ctx.input(|i| !i.focused || i.pointer.interact_pos().is_none()) {
            edit.cancel_drag();
        }
        if edit.base != self.view.state.revision && !matches!(self.pending, Some(After::Path(_))) {
            let Ok(path) = item.layer.node_path() else {
                self.canvas.path = None;
                return;
            };
            let replaced = edit.source != path;
            let dragging = edit.drag.is_some();
            edit.cancel_drag();
            if replaced {
                edit.selected = Parts::default();
                edit.source = path;
            }
            edit.base = self.view.state.revision;
            if replaced || dragging {
                self.flash("Макет изменился, проверь выделение узлов");
            }
        }
    }

    pub(crate) fn confirm_path(&mut self, revision: u64, selection: Selection) {
        if let Some(Mode::Edit(edit)) = &mut self.canvas.path
            && edit.id == selection.id
            && self.view.state.revision == revision
            && let Some(item) = self.view.scenes[self.page].get(&edit.id)
            && let Kind::Path { path } = &item.layer.kind
        {
            edit.base = revision;
            edit.source = Arc::clone(path);
            edit.selected = selection.parts;
        }
    }

    pub(super) fn send_path(&mut self, scene: &Scene, action: Change) {
        let Some(Mode::Edit(edit)) = &self.canvas.path else {
            return;
        };
        if self.pending.is_some() || edit.base != self.view.state.revision {
            return;
        }
        let Some(item) = scene.get(&edit.id) else {
            return;
        };
        let mut nodes = Nodes::for_path(&edit.source, item.layer.bounds);
        let after = edit.after(&action);
        let id = edit.id.clone();
        let operation = match action {
            Change::Nodes(action) => {
                if let Err(error) = action.apply(&mut nodes) {
                    match action {
                        PathEdit::Join { .. } => self.flash("Выбери два конца открытых контуров"),
                        PathEdit::Separate { .. } => self.flash(
                            "Выбери внутренний узел или соседние узлы. Нельзя убрать последний сегмент.",
                        ),
                        _ => self.error = Some(error),
                    }
                    return;
                }
                Operation::EditPath { id, action }
            }
            other => {
                match other {
                    Change::Bend(bend) if bend.apply(&mut nodes) => (),
                    Change::RemoveSegments(starts) => {
                        if nodes.remove_segments(starts).is_err() {
                            self.flash("Нельзя убрать последний сегмент");
                            return;
                        }
                    }
                    _ => return,
                }
                // Все изменения сохраняются в общей рамке, без промежуточного сдвига координат.
                match nodes.fields_for(scene, &id) {
                    Ok(fields) => Operation::set(id, fields),
                    Err(error) => {
                        self.error = Some(error);
                        return;
                    }
                }
            }
        };
        // Без правки узлов Enter и Escape не изменяют ни тип фигуры, ни историю.
        let mut operations = Vec::new();
        if !matches!(item.layer.kind, Kind::Path { .. }) {
            operations.push(Operation::Flatten {
                id: edit.id.clone(),
            });
        }
        operations.push(operation);
        self.edit_at(edit.base, "Изменить узлы", operations, After::Path(after));
    }
}
