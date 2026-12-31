pub mod alignment;
mod shapes;

use eframe::egui::{Context, Event, Key, Modifiers};
use etch_core::{
    combination::Combination,
    document::{Kind, Layer, Page, new_id},
    edit::{Operation, Properties},
    layout::Layout,
    protocol::{Action, Actor, ChangeKind, Snapshot},
    scene::Scene,
};
use std::sync::Arc;

use crate::{After, Editor, Library, Rail, Tool, Zoom, style};

pub enum Wrapper {
    Group(Combination),
    Board(Layout),
    Component,
}

pub fn duplicate(layer: &Layer, root: bool) -> Arc<Layer> {
    let mut copy = layer.clone();
    copy.id = new_id();
    if let etch_core::component::Component::Main(main) = &mut copy.component {
        main.id = new_id();
        main.library = None;
    }
    if root {
        copy.bounds.x += 16.0;
        copy.bounds.y += 16.0;
    }
    if let Kind::Board { children } | Kind::Group { children } = &mut copy.kind {
        for child in children {
            *child = duplicate(child, false);
        }
    }
    Arc::new(copy)
}

fn undo_pair(state: &Snapshot, member: Option<&str>) -> (Option<u64>, Option<u64>) {
    use std::collections::BTreeSet;
    let mut active = BTreeSet::new();
    let mut undone = BTreeSet::new();
    for (change, kind) in state.changes() {
        // A specific revision may also have been reverted by someone else.
        if let Some(target) = change.undo_of {
            active.remove(&target);
            undone.remove(&target);
        }
        if change.author != Actor::Agent
            && change.member.as_ref().map(|author| author.id.as_str()) != member
        {
            continue;
        }
        if kind == ChangeKind::Edit {
            undone.clear();
        }
        if kind == ChangeKind::Undo {
            undone.insert(change.revision);
        } else {
            active.insert(change.revision);
        }
    }
    (active.last().copied(), undone.last().copied())
}

impl Editor {
    pub(super) fn undo(&mut self, redo: bool) {
        let (undo, again) = undo_pair(
            &self.view.state,
            self.member.as_ref().map(|m| m.id.as_str()),
        );
        if let Some(revision) = if redo { again } else { undo } {
            self.revert(revision);
        }
    }

    pub(super) fn revert(&mut self, revision: u64) {
        self.submit(
            Action::Undo {
                base: self.view.state.revision,
                revision,
            },
            After::Stay,
        );
    }

    pub(super) fn delete(&mut self, scene: &Scene) {
        let ops = self
            .canvas
            .roots(scene)
            .into_iter()
            .map(|id| Operation::Delete { id })
            .collect();
        self.edit("Удалить слои", ops, After::Select(Vec::new()));
    }

    pub(super) fn group(&mut self, scene: &Scene, page: &Page) {
        self.wrap_layers(scene, page, Wrapper::Group(Combination::Plain));
    }

    pub(crate) fn wrap_component(&mut self, scene: &Scene, page: &Page) {
        self.wrap_layers(scene, page, Wrapper::Component);
    }

    pub(crate) fn wrap_layers(&mut self, scene: &Scene, page: &Page, wrapper: Wrapper) {
        let ids = self.canvas.roots(scene);
        let mut items: Vec<_> = ids.iter().filter_map(|id| scene.get(id)).collect();
        items.sort_by_key(|item| item.index);
        let Some(top) = items.last() else {
            return;
        };
        if items.iter().any(|item| item.parent != top.parent) {
            self.flash("Выбери слои одного родителя");
            return;
        }
        let parent = top.parent.map_or(&page.id, |i| &scene.items[i].layer.id);
        let board = matches!(&wrapper, Wrapper::Board(Layout::Free));
        let nested = board && crate::canvas::enclosing_board(scene, top).is_some();
        let Some(bounds) = items
            .iter()
            .map(|item| {
                if nested {
                    item.layer.transform.extent(item.layer.bounds)
                } else if board {
                    item.layer.subtree_bounds()
                } else {
                    item.layer.bounds
                }
            })
            .reduce(etch_core::document::Bounds::union)
        else {
            return;
        };
        let id = new_id();
        let (name, kind) = match &wrapper {
            Wrapper::Board(_) => (
                if board {
                    "Доска"
                } else {
                    "Раскладка"
                },
                Kind::Board { children: vec![] },
            ),
            Wrapper::Group(mode) => (shapes::name(*mode), Kind::Group { children: vec![] }),
            Wrapper::Component => ("Компонент", Kind::Board { children: vec![] }),
        };
        let mut group = Layer::new(&id, name, kind, bounds, "#FFFFFF");
        if nested || !board {
            group.fill_opacity = 0.;
        }
        if nested {
            group.hide_in_viewer = Some(true);
            group.show_content = true;
            if items.len() == 1
                && top
                    .parent
                    .is_some_and(|p| !scene.items[p].layer.layout.is_free())
            {
                group.item = top.layer.item;
            }
        }
        match wrapper {
            Wrapper::Board(layout) => group.layout = layout,
            Wrapper::Component => {
                group.component = etch_core::component::Component::Main(Box::new(
                    etch_core::component::Definition {
                        id: new_id(),
                        ..etch_core::component::Definition::default()
                    },
                ));
            }
            Wrapper::Group(mode) => {
                group.combination = mode;
                if mode.is_boolean() {
                    shapes::copy_paint(
                        &mut group,
                        shapes::style(mode, &items[0].layer, &top.layer),
                    );
                }
            }
        }
        let mut ops = vec![Operation::Insert {
            parent: parent.clone(),
            index: Some(top.index + 1),
            layer: Arc::new(group),
        }];
        for item in items {
            ops.push(Operation::Reparent {
                id: item.layer.id.clone(),
                parent: id.clone(),
                index: None,
                x: item.layer.bounds.x - bounds.x,
                y: item.layer.bounds.y - bounds.y,
            });
            if nested
                && item.managed(scene)
                && let Some(size) = shapes::freeze_fill(&item.layer)
            {
                ops.push(size);
            }
        }
        self.layers.expanded.insert(id.clone());
        self.edit(name, ops, After::Select(vec![id]));
    }

    pub(super) fn ungroup(&mut self, scene: &Scene, page: &Page) {
        let Some(item) = self.selected(scene) else {
            return;
        };
        let Kind::Group { children } = &item.layer.kind else {
            return;
        };
        let parent = item.parent.map_or(&page.id, |i| &scene.items[i].layer.id);
        let offset = item.layer.bounds;
        let mut ids = Vec::new();
        let mut ops = Vec::new();
        for (i, child) in children.iter().enumerate() {
            ids.push(child.id.clone());
            let mut bounds = child.bounds;
            bounds.x += offset.x;
            bounds.y += offset.y;
            bounds = item.layer.transform.place(offset, bounds);
            ops.push(Operation::Reparent {
                id: child.id.clone(),
                parent: parent.clone(),
                index: Some(item.index + i),
                x: bounds.x,
                y: bounds.y,
            });
            if !item.layer.transform.is_identity() {
                ops.push(Operation::set(
                    child.id.clone(),
                    Properties {
                        transform: Some(item.layer.transform.compose(child.transform)),
                        ..Properties::default()
                    },
                ));
            }
        }
        ops.push(Operation::Delete {
            id: item.layer.id.clone(),
        });
        self.edit("Разгруппировать", ops, After::Select(ids));
    }

    pub(super) fn reorder(&mut self, scene: &Scene, page: &Page, up: bool, all: bool) {
        let [id] = self.canvas.selection.as_slice() else {
            return;
        };
        let Some(item) = scene.get(id) else {
            return;
        };
        let last = item
            .parent
            .map_or(page.layers.len(), |i| scene.items[i].layer.children().len())
            .saturating_sub(1);
        let index = match (up, all) {
            (true, true) => last,
            (false, true) => 0,
            (true, false) => (item.index + 1).min(last),
            (false, false) => item.index.saturating_sub(1),
        };
        if item.index != index {
            self.edit(
                "Порядок слоёв",
                vec![Operation::Reorder {
                    id: id.clone(),
                    index,
                }],
                After::Stay,
            );
        }
    }

    pub(super) fn choose(&mut self, tool: Tool) {
        if !self.actor.can_edit() && !matches!(tool, Tool::Move | Tool::Pan | Tool::Comment) {
            self.flash("В этом режиме доступен только просмотр");
            return;
        }
        self.canvas.cancel();
        self.connection = None;
        self.canvas.tool = tool;
        if tool == Tool::Comment {
            self.rail = Rail::Comments;
        } else if self.rail == Rail::Comments {
            self.rail = Rail::Design;
        }
    }

    pub(super) fn toggle_theme(&mut self, ctx: &Context) {
        self.light = !self.light;
        self.colors = style::theme(ctx, self.light);
    }

    fn nudge(&mut self, scene: &Scene, key: Key, fast: bool) {
        let step = if fast { 10.0 } else { 1.0 };
        let (dx, dy) = match key {
            Key::ArrowUp => (0.0, -step),
            Key::ArrowDown => (0.0, step),
            Key::ArrowLeft => (-step, 0.0),
            _ => (step, 0.0),
        };
        let ids = self.canvas.roots(scene);
        let offset = eframe::egui::vec2(dx, dy);
        if let Some(After::Nudge(queued)) = &mut self.pending
            && let Some(crate::canvas::Gesture::Move {
                ids: previous,
                delta,
                ..
            }) = &mut self.canvas.pending
            && *previous == ids
        {
            *delta += offset;
            *queued += offset;
            return;
        }
        self.nudge_by(scene, ids, offset);
    }

    pub(super) fn nudge_by(&mut self, scene: &Scene, ids: Vec<String>, delta: eframe::egui::Vec2) {
        if ids.is_empty() || !self.actor.can_edit() {
            return;
        }
        let operations = ids
            .iter()
            .map(|id| crate::canvas::move_by(scene, id.clone(), delta.x, delta.y))
            .collect();
        if self.pending.is_none() {
            self.canvas.pending = Some(crate::canvas::Gesture::Move {
                ids,
                relocation: None,
                feedback: [None; 2],
                base: self.view.state.revision,
                delta,
                start: eframe::egui::Pos2::ZERO,
            });
        }
        self.edit(
            "Перемещение",
            operations,
            After::Nudge(eframe::egui::Vec2::ZERO),
        );
    }

    fn toggle_flags(&mut self, scene: &Scene, hide: bool) {
        let operations = self
            .canvas
            .selection
            .iter()
            .filter_map(|id| {
                let layer = &scene.get(id)?.layer;
                Some(Operation::set(
                    id.clone(),
                    Properties {
                        hidden: hide.then_some(!layer.hidden),
                        locked: (!hide).then_some(!layer.locked),
                        ..Properties::default()
                    },
                ))
            })
            .collect();
        self.edit("Свойства слоя", operations, After::Stay);
    }

    // Keep the grabbed layers stable and let Escape cancel the move before
    // closing a search. Display and snapping shortcuts remain available.
    fn move_owns_key(&mut self, ctx: &Context) -> bool {
        if !matches!(
            self.canvas.gesture,
            Some(crate::canvas::Gesture::Move { .. })
        ) {
            return false;
        }
        let [cancel, tab, enter] = ctx.input_mut(|input| {
            [Key::Escape, Key::Tab, Key::Enter].map(|key| input.consume_key(Modifiers::NONE, key))
        });
        if cancel {
            self.canvas.gesture = None;
        }
        if tab {
            ctx.memory_mut(|m| m.move_focus(eframe::egui::FocusDirection::None));
        }
        cancel || tab || enter
    }

    pub(super) fn shortcuts(&mut self, ctx: &Context, scene: &Scene, page: &Page) {
        self.sync_path(scene, ctx);
        if eframe::egui::Popup::is_any_open(ctx) {
            return;
        }
        if self.rail == Rail::Comments
            && self.pending.is_none()
            && self.documents.is_none()
            && self.dialog.is_none()
            && ctx.input(|i| i.key_pressed(Key::Escape))
            && self.discussion.cancel_edit(&page.id)
        {
            return;
        }
        if self.layers.dragging() || self.assets.drag.is_some() {
            return;
        }
        if self.connection.is_some()
            || self.move_owns_key(ctx)
            || matches!(
                self.canvas.gesture,
                Some(crate::canvas::Gesture::Transform(_))
            )
        {
            if ctx.input(|input| input.key_pressed(Key::Escape)) {
                self.connection = None;
                self.canvas.gesture = None;
            }
            return;
        }
        if self.documents.is_some()
            || self.dialog.is_some()
            || self.inline.is_some()
            || ctx.egui_wants_keyboard_input()
        {
            return;
        }
        let events = ctx.input(|input| input.events.clone());
        for mut event in events {
            // Shift changes punctuation on common layouts. Match the physical
            // grid shortcut only here, after the text-input focus guard.
            if let Event::Key {
                key,
                physical_key: Some(physical),
                modifiers,
                ..
            } = &mut event
                && ((*physical == Key::Quote && modifiers.command)
                    || (*physical == Key::Comma && modifiers.shift))
            {
                *key = *physical;
            }
            if let Event::Key {
                key,
                modifiers,
                pressed: true,
                ..
            } = event
                && self.path_key(scene, key, modifiers)
            {
                continue;
            }
            match event {
                Event::Key {
                    key: key @ (Key::C | Key::V),
                    modifiers,
                    pressed: true,
                    repeat: false,
                    ..
                } if modifiers.command && modifiers.alt && !modifiers.shift => {
                    if key == Key::C {
                        self.copy_properties(ctx);
                    } else {
                        self.request_properties(ctx);
                    }
                }
                Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } if modifiers.command => self.command(key, modifiers, scene, page),
                Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } => self.key(ctx, key, modifiers, scene, page),
                Event::Copy => self.copy_layers(ctx, scene, page, false),
                Event::Cut => self.copy_layers(ctx, scene, page, true),
                Event::Paste(text) => self.paste_clipboard(ctx, scene, page, text),
                Event::PasteImage(image) => self.paste_image(ctx, scene, page, image),
                _ => (),
            }
        }
    }

    pub(super) fn command(&mut self, key: Key, m: Modifiers, scene: &Scene, page: &Page) {
        match key {
            Key::M if m.shift => self.combine(scene, page, Combination::Plain),
            Key::M => self.combine(scene, page, Combination::Mask),
            Key::U if m.alt => self.combine(scene, page, Combination::Union),
            Key::D if m.alt => self.combine(scene, page, Combination::Difference),
            Key::I if m.alt => self.combine(scene, page, Combination::Intersection),
            Key::E if m.alt => self.combine(scene, page, Combination::Exclude),
            Key::Z => self.undo(m.shift),
            Key::O => self.open_import(),
            Key::E if m.shift => self.open_export(),
            Key::S if m.shift => self.open_copy(),
            Key::Y => self.undo(true),
            Key::K => self.component_action(scene, page, m.shift),
            Key::A if m.shift => self.toggle_layout(scene, page, true),
            Key::A => self.select_all_layers(scene, page),
            Key::D => self.duplicate(scene, page),
            Key::G if m.shift => self.preferences.guides.snap = !self.preferences.guides.snap,
            Key::G if m.alt => self.wrap_layers(scene, page, Wrapper::Board(Layout::Free)),
            Key::G => self.group(scene, page),
            Key::F if self.preferences.panels && self.library == Library::Assets => {
                self.assets.focus();
            }
            Key::F => self.open_layer_search(false),
            Key::H | Key::V if m.alt && m.shift => self.distribute(scene, key == Key::H),
            Key::H if m.alt => {
                self.rail = if self.preferences.panels && self.rail == Rail::History {
                    Rail::Design
                } else {
                    Rail::History
                };
                self.preferences.panels = true;
            }
            Key::H | Key::L if m.shift => self.toggle_flags(scene, key == Key::H),
            Key::H => self.open_layer_search(true),
            Key::R if m.shift => self.preferences.rulers = !self.preferences.rulers,
            Key::Quote if m.shift => self.preferences.guides.grids = !self.preferences.guides.grids,
            Key::Quote => self.preferences.guides.visible = !self.preferences.guides.visible,
            Key::Backslash if m.shift => {
                self.preferences.guides.visible = !self.preferences.guides.visible;
            }
            Key::Backslash => self.preferences.dynamic = !self.preferences.dynamic,
            Key::ArrowUp | Key::ArrowDown => {
                self.reorder(scene, page, key == Key::ArrowUp, m.shift);
            }
            Key::Plus | Key::Equals => self.zoom = Some(Zoom::Exact(self.canvas.camera.zoom * 1.2)),
            Key::Minus => self.zoom = Some(Zoom::Exact(self.canvas.camera.zoom / 1.2)),
            _ => (),
        }
    }

    pub(super) fn go_shortcut(&mut self, ctx: &Context, key: Key, scene: &Scene, page: &Page) {
        match key {
            Key::V => self.play(page, scene),
            Key::I => self.inspect_player(page, scene, ctx.input(|input| input.time)),
            Key::D => self.send(crate::Command::Catalog),
            _ => (),
        }
    }

    pub(super) fn key(
        &mut self,
        ctx: &Context,
        key: Key,
        m: Modifiers,
        scene: &Scene,
        page: &Page,
    ) {
        if m.alt {
            match key {
                Key::M => self.toggle_theme(ctx),
                Key::N => self.rename_selected(scene),
                Key::L | Key::I => {
                    self.preferences.panels = true;
                    self.library = if key == Key::L {
                        Library::Layers
                    } else {
                        Library::Assets
                    };
                    if self.rail == Rail::History {
                        self.rail = Rail::Design;
                    }
                }
                Key::A | Key::D | Key::W | Key::S | Key::H | Key::V => self.align(scene, key),
                _ => (),
            }
            return;
        }
        let go = self
            .prefix
            .take()
            .is_some_and(|time| time.elapsed().as_millis() < 1200);
        match key {
            Key::A if m.shift => self.toggle_layout(scene, page, false),
            Key::H | Key::V if m.shift => self.mirror(scene, key == Key::H),
            Key::G if m.shift => self.ungroup(scene, page),
            Key::G => self.prefix = Some(std::time::Instant::now()),
            Key::K if m.shift => self.open_import(),
            Key::V | Key::I | Key::D if go => self.go_shortcut(ctx, key, scene, page),
            Key::F1 | Key::Questionmark => self.show_shortcuts(),
            Key::Slash if m.shift => self.show_shortcuts(),
            Key::Escape if self.close_layer_search() => (),
            Key::Escape => {
                if self.canvas.gesture.is_none() && self.canvas.tool == Tool::Move {
                    self.canvas.selection.clear();
                }
                self.canvas.cancel();
                self.error = None;
                self.rail = Rail::Design;
            }
            Key::Backslash => self.preferences.panels = !self.preferences.panels,
            Key::Comma if m.shift => {
                self.preferences.pixels.visible = !self.preferences.pixels.visible;
            }
            Key::Comma => self.preferences.pixels.snap = !self.preferences.pixels.snap,
            Key::V => self.choose(Tool::Move),
            Key::B => self.choose(Tool::Board),
            Key::R => self.choose(Tool::Rectangle),
            Key::E => self.choose(Tool::Ellipse),
            Key::L if m.shift => self.choose(Tool::Arrow),
            Key::L => self.choose(Tool::Line),
            Key::P => self.choose(Tool::Pen),
            Key::C if m.shift => self.choose(Tool::Pencil),
            Key::T => self.choose(Tool::Text),
            Key::C => self.choose(Tool::Comment),
            Key::H => self.choose(Tool::Pan),
            Key::Delete | Key::Backspace => self.delete(scene),
            Key::Enter => self.enter_layer(scene, page, m.shift),
            Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight => {
                self.nudge(scene, key, m.shift);
            }
            Key::Num0 if m.shift => self.zoom = Some(Zoom::Exact(1.0)),
            Key::Num1 if m.shift => self.zoom = Some(Zoom::Fit),
            Key::Num2 if m.shift => self.zoom = Some(Zoom::Selected),
            Key::Equals | Key::Plus => self.zoom = Some(Zoom::Exact(self.canvas.camera.zoom * 1.2)),
            Key::Minus => self.zoom = Some(Zoom::Exact(self.canvas.camera.zoom / 1.2)),
            Key::Tab => {
                // Tab already moves through layers when the canvas owns the keyboard.
                ctx.memory_mut(|m| m.move_focus(eframe::egui::FocusDirection::None));
                if self.filtering_layers() {
                    self.navigate_matches(scene, m.shift);
                } else {
                    self.canvas.cycle(scene, page, m.shift);
                }
            }
            _ => (),
        }
    }

    fn enter_layer(&mut self, scene: &Scene, page: &Page, up: bool) {
        if !up
            && let Some(item) = self.selected(scene)
            && item.layer.children().is_empty()
        {
            if page.library.is_none() && crate::canvas::selectable(item) {
                self.edit_content(scene);
            }
        } else if let Err(message) = self.canvas.select_level(scene, up) {
            self.flash(message);
        }
    }

    pub(super) fn selected<'a>(&self, scene: &'a Scene) -> Option<&'a etch_core::scene::Item> {
        let [id] = self.canvas.selection.as_slice() else {
            return None;
        };
        scene.get(id)
    }
}
