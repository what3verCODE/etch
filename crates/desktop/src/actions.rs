pub mod alignment;
pub mod layout;
mod shapes;

use eframe::egui::{Context, Event, Key, Modifiers};
use etch_core::{
    combination::Combination,
    document::{Kind, Layer, Page, new_id},
    edit::{Operation, Properties},
    layout::Layout,
    protocol::{Action, Actor, ChangeKind, Snapshot},
    scene::{Camera, Scene},
};
use std::sync::Arc;

use crate::{After, Editor, Library, Rail, Tool, Zoom, style};

pub enum Wrapper {
    Group(Combination),
    Board(Layout),
    Component,
}

/// При дублировании оригинала опорой оверлея остаётся сама кнопка или её контейнер в копии.
pub fn duplicate(layer: &Layer) -> Arc<Layer> {
    copy_original(layer, &mut std::collections::HashMap::new())
}

fn copy_original<'a>(
    layer: &'a Layer,
    ancestors: &mut std::collections::HashMap<&'a str, String>,
) -> Arc<Layer> {
    let mut copy = layer.clone();
    copy.id = new_id();
    ancestors.insert(&layer.id, copy.id.clone());
    if let etch_core::component::Component::Main(main) = &mut copy.component {
        main.id = new_id();
        main.library = None;
    }
    for anchor in copy.overlay_anchors_mut() {
        if let Some(local) = ancestors.get(anchor.as_str()) {
            anchor.clone_from(local);
        }
    }
    if let Kind::Board { children } | Kind::Group { children } = &mut copy.kind {
        for (child, original) in children.iter_mut().zip(layer.children()) {
            *child = copy_original(original, ancestors);
        }
    }
    ancestors.remove(layer.id.as_str());
    Arc::new(copy)
}

fn in_undo_history(change: &etch_core::protocol::Change, member: Option<&str>) -> bool {
    change.author == Actor::Agent
        || change.member.as_ref().map(|author| author.id.as_str()) == member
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
        if !in_undo_history(change, member) {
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

/// Выделение относится к конкретной правке в открытом документе и не попадает в общий файл.
pub struct SelectionChange {
    page: String,
    before: Vec<String>,
    after: Vec<String>,
    reverted: bool,
}

impl Editor {
    /// При повторе восстанавливаем результат исходной правки, даже если перед отменой выбрали другой слой.
    pub(super) fn selection_change(
        &self,
        action: &Action,
        after: &After,
    ) -> Option<SelectionChange> {
        if let Action::Undo { revision, .. } = action {
            let previous = self.selection_history.get(revision)?;
            return Some(SelectionChange {
                page: previous.page.clone(),
                before: previous.after.clone(),
                after: previous.before.clone(),
                reverted: !previous.reverted,
            });
        }
        let ids = match after {
            After::Select(ids) | After::Duplicate { ids, .. } => ids.clone(),
            After::Images { id, .. } => vec![id.clone()],
            _ => return None,
        };
        Some(SelectionChange {
            page: self.view.state.document.pages[self.page].id.clone(),
            before: self.canvas.selection.clone(),
            after: ids,
            reverted: false,
        })
    }

    /// Подтверждение записи связывает локальную историю выбора с действительной ревизией.
    pub(super) fn committed_action(&mut self, receipt: &etch_core::protocol::Receipt) -> After {
        const MAX_UNDO_SIZE: usize = 50;
        let after = self.pending.take().unwrap_or_default();
        let Some(change) = self.pending_selection.take() else {
            return after;
        };
        let current = self.view.state.document.id == receipt.document
            && self.view.state.revision == receipt.revision;
        let here = current && self.view.state.document.pages[self.page].id == change.page;
        let result = if here {
            match after {
                After::Stay => After::Select(change.after.clone()),
                // После Escape сохраняем копию для повтора, но сразу снимаем выделение.
                After::Duplicate { select: false, .. } => After::Select(Vec::new()),
                action => action,
            }
        } else {
            if matches!(after, After::Images { .. }) {
                self.error =
                    Some("Макет изменился. Добавление оставшихся изображений остановлено.".into());
            }
            After::Stay
        };
        if current {
            self.selection_history.insert(receipt.revision, change);
            if self.selection_history.len() > MAX_UNDO_SIZE {
                self.selection_history.pop_first();
            }
        }
        result
    }

    /// Новая правка оставляет прежние действия доступными для отмены, но отбрасывает ветку повтора.
    pub(super) fn prune_selection_history(&mut self, previous: u64) {
        if self.selection_history.is_empty() {
            return;
        }
        let state = &self.view.state;
        if state.revision < previous {
            self.selection_history.clear();
            return;
        }
        let member = self.member.as_ref().map(|author| author.id.as_str());
        let next = state
            .history
            .partition_point(|change| change.revision <= previous);
        for change in &state.history[next..] {
            if let Some(target) = change.undo_of {
                self.selection_history.remove(&target);
            } else if in_undo_history(change, member) {
                self.selection_history.retain(|_, saved| !saved.reverted);
            }
        }
    }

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
            .map(|id| {
                if scene.get(&id).is_some_and(|item| {
                    item.layer
                        .component
                        .definition()
                        .is_some_and(|d| d.library.is_none())
                        && !std::iter::successors(item.parent, |&i| scene.items[i].parent)
                            .any(|i| scene.items[i].layer.component.definition().is_some())
                }) {
                    Operation::ArchiveComponent { id }
                } else {
                    Operation::Delete { id }
                }
            })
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
        let placements = layout::wrap(&mut group, &items, scene, nested);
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
        }
        ops.extend(placements);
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
        let mut orders = std::collections::BTreeMap::new();
        let mut operations = Vec::new();
        for (rank, item) in self.canvas.root_items(scene).enumerate() {
            if item
                .parent
                .is_some_and(|p| scene.items[p].layer.component.source().is_some())
            {
                continue;
            }
            // Penpot берёт границу из исходного дерева, а вставляет уже после перестановок предыдущих слоёв.
            let order = orders.entry(item.parent).or_insert_with(|| {
                let count = item
                    .parent
                    .map_or(page.layers.len(), |i| scene.items[i].layer.children().len());
                (0..count).collect::<Vec<_>>()
            });
            let Some(current) = order.iter().position(|&i| i == item.index) else {
                continue;
            };
            let gap = match (up, all) {
                (true, true) => order.len(),
                (false, true) => rank,
                (true, false) => item.index + 2,
                (false, false) => item.index.saturating_sub(1),
            }
            .min(order.len());
            let index = gap - usize::from(current < gap);
            if current != index {
                order.remove(current);
                order.insert(index, item.index);
                operations.push(Operation::Reorder {
                    id: item.layer.id.clone(),
                    index,
                });
            }
        }
        if !operations.is_empty() {
            self.edit("Порядок слоёв", operations, After::Stay);
        }
    }

    pub(super) fn choose(&mut self, tool: Tool) {
        if !self.actor.can_edit() && !matches!(tool, Tool::Move | Tool::Pan | Tool::Comment) {
            self.flash("В этом режиме доступен только просмотр");
            return;
        }
        self.canvas.cancel();
        self.connection = None;
        self.picker = None;
        self.canvas.tool = tool;
        if !matches!(tool, Tool::Move | Tool::Pan | Tool::Comment) {
            self.canvas.scale_content = false;
        }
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
        let managed = self
            .canvas
            .root_items(scene)
            .any(|item| item.managed(scene));
        let step = if fast && !managed { 10.0 } else { 1.0 };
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
            if !managed {
                *delta += offset;
            }
            *queued += offset;
            return;
        }
        self.nudge_by(scene, ids, offset);
    }

    pub(super) fn nudge_by(&mut self, scene: &Scene, ids: Vec<String>, delta: eframe::egui::Vec2) {
        if ids.is_empty() || !self.actor.can_edit() {
            return;
        }
        let managed = ids
            .iter()
            .any(|id| scene.get(id).is_some_and(|item| item.managed(scene)));
        let operations = if managed {
            layout::steps(scene, &ids, delta)
        } else {
            ids.iter()
                .map(|id| crate::canvas::move_by(scene, id.clone(), delta.x, delta.y))
                .collect()
        };
        if operations.is_empty() {
            return;
        }
        if self.pending.is_none() {
            self.canvas.pending = Some(crate::canvas::Gesture::Move {
                ids,
                relocation: None,
                feedback: [None; 2],
                base: self.view.state.revision,
                delta: if managed {
                    eframe::egui::Vec2::ZERO
                } else {
                    delta
                },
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
    fn move_owns_key(&mut self, ctx: &Context, scene: &Scene) -> bool {
        if !matches!(
            self.canvas.gesture,
            Some(crate::canvas::Gesture::Move { .. })
        ) {
            return false;
        }
        // Alt+Escape оставляет перенос активным, одиночный Escape после отпускания Alt завершает его.
        if self
            .canvas
            .relocation()
            .is_some_and(crate::canvas::Relocation::copying)
            && ctx.input_mut(|input| input.consume_key(input.modifiers, Key::Escape))
        {
            if !ctx.input(|input| input.modifiers.alt) {
                self.finish_move(scene, false);
            }
            return true;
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
        if self.picker_shortcuts(ctx) || eframe::egui::Popup::is_any_open(ctx) {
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
            || self.move_owns_key(ctx, scene)
            || matches!(
                self.canvas.gesture,
                Some(crate::canvas::Gesture::Transform(_) | crate::canvas::Gesture::Spacing(_))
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
            || self.blur_swap_search(ctx)
            || self.grid_shortcuts(ctx, scene, page)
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
                repeat,
                ..
            } = event
                && (self.path_key(scene, key, modifiers)
                    || (repeat && key == Key::K && modifiers.is_none())
                    || (!repeat && self.clipboard_key(ctx, key, modifiers)))
            {
                continue;
            }
            match event {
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
                Event::Paste(text) => self.paste_clipboard(ctx, text, false),
                Event::PasteImage(image) => self.paste_image(ctx, image),
                _ => (),
            }
        }
    }

    /// Обрабатывает сочетания, которые egui не переводит в события копирования и вставки.
    fn clipboard_key(&mut self, ctx: &Context, key: Key, modifiers: Modifiers) -> bool {
        if key == Key::C && modifiers == Modifiers::ALT | Modifiers::SHIFT {
            self.copy_workspace_link(ctx);
            return true;
        }
        if !modifiers.command {
            return false;
        }
        match (key, modifiers.alt, modifiers.shift) {
            (Key::C, true, false) => self.copy_properties(ctx),
            (Key::V, true, false) => self.request_properties(ctx),
            (Key::V, false, true) => self.request_replace_paste(ctx),
            _ => return false,
        }
        true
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
            Key::Plus | Key::Equals => self.zoom = Some(Zoom::Step(Camera::STEP)),
            Key::Minus => self.zoom = Some(Zoom::Step(1. / Camera::STEP)),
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
            Key::K if self.actor.can_edit() && page.library.is_none() => {
                self.canvas.scale_content = !self.canvas.scale_content;
            }
            Key::V | Key::I | Key::D if go => self.go_shortcut(ctx, key, scene, page),
            Key::I if m.is_none() => self.begin_picker(ctx, page),
            Key::F if !m.shift => self.toggle_isolation(scene),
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
            Key::Num1 if m.shift => self.zoom = Some(Zoom::All),
            Key::Num2 if m.shift => self.zoom = Some(Zoom::Selected),
            Key::Equals | Key::Plus => self.zoom = Some(Zoom::Step(Camera::STEP)),
            Key::Minus => self.zoom = Some(Zoom::Step(1. / Camera::STEP)),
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
