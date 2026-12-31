use super::{Drag, Editing, Input, Mode, point};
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
    nodes: BTreeSet<NodeId>,
}

enum Select {
    Replace,
    Add,
    Remove,
}

pub(super) struct Marquee {
    start: Pos2,
    current: Pos2,
    initial: BTreeSet<NodeId>,
    behavior: Select,
    insert: Option<(NodeId, f64)>,
}

impl Marquee {
    pub(super) fn begin(edit: &Editing, nodes: &Nodes, input: &Input) -> Self {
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
            insert: nodes
                .nearest(input.point, input.tolerance)
                .filter(|(_, t)| *t > 0. && *t < 1.),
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
        selected: &mut BTreeSet<NodeId>,
    ) {
        self.current = current;
        if matches!(self.behavior, Select::Replace) {
            selected.clear();
        } else {
            selected.clone_from(&self.initial);
        }
        let Some(rect) = self.rect(zoom) else {
            return;
        };
        // A press on a segment becomes an insertion only if it stays a click.
        self.insert = None;
        for (part, contour) in nodes.0.iter().enumerate() {
            for (index, node) in contour.nodes.iter().enumerate() {
                let (x, y) = item.world(point(node.point));
                if rect.contains(Pos2::new(x, y)) {
                    match self.behavior {
                        Select::Replace | Select::Add => {
                            selected.insert([part, index]);
                        }
                        Select::Remove => {
                            selected.remove(&[part, index]);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn finish(self) -> Option<PathEdit> {
        self.insert.map(|(after, t)| PathEdit::Insert { after, t })
    }
}

impl Editing {
    pub(super) fn cancel_drag(&mut self) {
        if let Some(Drag::Area(area)) = self.drag.take() {
            self.selected = area.initial;
        }
    }

    fn after(&self, action: &PathEdit) -> Selection {
        let nodes = match action {
            PathEdit::Insert {
                after: [part, index],
                ..
            } => BTreeSet::from([[*part, index + 1]]),
            PathEdit::Join { .. } | PathEdit::Separate { .. } | PathEdit::Delete { .. } => {
                BTreeSet::new()
            }
            _ => self.selected.clone(),
        };
        Selection {
            id: self.id.clone(),
            nodes,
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
        let Kind::Path { path } = &item.layer.kind else {
            self.canvas.path = None;
            return;
        };
        if ctx.input(|i| !i.focused || i.pointer.interact_pos().is_none()) {
            edit.cancel_drag();
        }
        if edit.base != self.view.state.revision && !matches!(self.pending, Some(After::Path(_))) {
            let replaced = !Arc::ptr_eq(&edit.source, path) && edit.source != *path;
            let dragging = edit.drag.is_some();
            edit.cancel_drag();
            if replaced {
                edit.selected.clear();
                edit.source = Arc::clone(path);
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
            edit.selected = selection.nodes;
        }
    }

    pub(super) fn send_path(&mut self, scene: &Scene, action: PathEdit) {
        let Some(Mode::Edit(edit)) = &self.canvas.path else {
            return;
        };
        if self.pending.is_some() || edit.base != self.view.state.revision {
            return;
        }
        let Some(mut nodes) = scene
            .get(&edit.id)
            .and_then(|item| Nodes::for_layer(&item.layer))
        else {
            return;
        };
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
        let after = edit.after(&action);
        self.edit_at(
            edit.base,
            "Изменить узлы",
            vec![Operation::EditPath {
                id: edit.id.clone(),
                action,
            }],
            After::Path(after),
        );
    }
}
