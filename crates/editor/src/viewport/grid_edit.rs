//! Изоляция редактирования Grid от перемещения объектов под ячейками.
mod paint;

use crate::{
    After, Editor, Rail, Tool, Zoom,
    canvas::{
        Gesture, Handle,
        grid_edit::{Axis, Block, Draft, GridEditor, Target},
        spacing::Side,
    },
};
use eframe::egui::{
    self, Context, CursorIcon, Key, PointerButton, Popup, Rect, Response, Ui, vec2,
};
use etch_core::{
    document::{Layer, Page, new_id},
    edit::{Operation, Properties},
    layout::{Cell, Layout},
    scene::{Item, Scene},
};

#[derive(Clone, Copy)]
enum Change {
    Duplicate(Block, bool),
    Insert(Axis, i16),
    Reorder(Axis, i16, i16, bool),
    Resize,
}

impl Editor {
    /// Кнопка в настройках сетки открывает режим для одной доступной доски.
    pub(crate) fn open_grid(&mut self, board: &Item) {
        if self.pending.is_some() || board.locked || !self.actor.can_edit() {
            return;
        }
        match GridEditor::open(board, self.view.state.revision) {
            Ok(grid) => {
                self.choose(Tool::Move);
                self.canvas.grid = Some(Box::new(grid));
            }
            Err(error) => self.error = Some(error.into()),
        }
    }

    /// В режиме Grid остаются история и масштаб. Буфер дорожек доступен из меню ячеек.
    pub(crate) fn grid_shortcuts(&mut self, ctx: &Context, scene: &Scene, page: &Page) -> bool {
        if self.canvas.grid.is_none() {
            return false;
        }
        if let Some((key, keys)) = ctx.input(|i| {
            i.events.iter().find_map(|event| match event {
                egui::Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } => Some((*key, *modifiers)),
                _ => None,
            })
        }) {
            match key {
                Key::Escape | Key::Enter | Key::V if !keys.command => self.canvas.cancel(),
                Key::Z | Key::Y if keys.command => self.undo(key == Key::Y || keys.shift),
                Key::Num0 | Key::Num1 | Key::Num2 if keys.shift => {
                    self.key(ctx, key, keys, scene, page);
                }
                Key::Equals | Key::Plus | Key::Minus => self.key(ctx, key, keys, scene, page),
                _ => (),
            }
        }
        true
    }

    /// Проверяет права и ревизию до обработки нового кадра жеста.
    pub(super) fn grid_pointer(
        &mut self,
        ui: &Ui,
        response: &Response,
        scene: &Scene,
        page: &Page,
        toolbar: Rect,
    ) -> bool {
        let Some(mut grid) = self.canvas.grid.take() else {
            return false;
        };
        let Some(board) = self.selected(scene).filter(|item| item.layer.id == grid.id) else {
            return false;
        };
        if self.rail != Rail::Design
            || !self.actor.can_edit()
            || page.library.is_some()
            || board.locked
            || self.canvas.tool != Tool::Move
            || self.assets.drag.is_some()
            || !matches!(board.layer.layout, Layout::Grid { .. })
        {
            return false;
        }
        if let Err(error) = grid.refresh(board, self.view.state.revision) {
            self.error = Some(error.into());
            return false;
        }
        if self.pending.is_none()
            && self.dialog.is_none()
            && self.documents.is_none()
            && !Popup::is_any_open(ui.ctx())
        {
            let input = GridInput {
                ui,
                response,
                board,
                scene,
                page,
                toolbar,
            };
            if let Err(error) = self.grid_interact(&mut grid, &input) {
                self.error = Some(error);
                grid.cancel();
            }
        }
        self.canvas.grid = Some(grid);
        true
    }

    /// Изменение охвата использует исходные треки до отпускания, даже если изменился размер сетки.
    fn grid_interact(
        &mut self,
        grid: &mut GridEditor,
        input: &GridInput<'_>,
    ) -> Result<(), String> {
        let ui = input.ui;
        let response = input.response;
        let area = response.rect;
        let board = input.board;
        let Some(pos) = ui.input(|i| i.pointer.interact_pos()) else {
            grid.cancel();
            return Ok(());
        };
        let over = response.contains_pointer()
            && (!self.preferences.panels || !input.toolbar.contains(pos));
        let (pressed, released, down, pan, keys) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.pointer.primary_down(),
                i.pointer.button_pressed(PointerButton::Middle)
                    || (i.key_down(Key::Space) && i.pointer.primary_pressed()),
                i.modifiers,
            )
        });
        if over && grid.drag.is_none() {
            self.navigate_canvas(ui, pos - area.min);
            if pan {
                self.canvas.gesture = Some(Gesture::Pan { last: pos });
            }
        }
        if self.canvas.gesture.is_some() {
            self.drag_pointer(ui, input.page, input.scene, area, pos);
            return Ok(());
        }
        if !over && grid.drag.is_none() {
            return Ok(());
        }
        let point = board.local(self.canvas.world(area, pos));
        let target = paint::hit(board, grid, point, self.canvas.camera.zoom);
        if response.secondary_clicked() {
            grid.menu = target;
            if let Some(Target::Cell(cell) | Target::Edge(cell, _)) = target
                && !grid.selected.contains(&cell)
            {
                grid.select(cell, false, false);
            }
            return Ok(());
        }
        if pressed && response.is_pointer_button_down_on() {
            grid.menu = None;
            grid.origin = point;
            match target {
                Some(Target::Cell(cell)) => grid.select(cell, keys.command, keys.shift),
                Some(
                    Target::Divider(..)
                    | Target::Edge(..)
                    | Target::Header(..)
                    | Target::Add(_)
                    | Target::Options(..),
                ) => grid.drag = target,
                None => grid.selected.clear(),
            }
        }
        ui.ctx()
            .set_cursor_icon(cursor(board, grid.drag.or(target)));
        if !down && !released {
            grid.cancel();
            return Ok(());
        }
        let change = self.grid_motion(grid, input, point, target)?;
        if let Some(change) = change {
            self.apply_grid(grid, board, input.page, change)?;
        }
        if released && self.pending.is_some() {
            grid.drag = None;
            grid.insertion = None;
        } else if released {
            grid.cancel();
        }
        Ok(())
    }

    /// При отпускании только один из перекрывающихся обработчиков создаёт правку.
    fn grid_motion(
        &self,
        grid: &mut GridEditor,
        input: &GridInput<'_>,
        point: (f32, f32),
        target: Option<Target>,
    ) -> Result<Option<Change>, String> {
        let (released, keys) = input
            .ui
            .input(|i| (i.pointer.primary_released(), i.modifiers));
        let change = match grid.drag {
            Some(Target::Divider(..)) => {
                grid.divider(
                    input.scene,
                    input.board,
                    point,
                    self.preferences.pixels.snap,
                )?;
                released.then_some(Change::Resize)
            }
            Some(Target::Edge(original, edge)) => {
                grid.resize(input.scene, input.board, original, edge, point)?;
                released.then_some(Change::Resize)
            }
            Some(Target::Header(axis, from)) => {
                let value = match axis {
                    Axis::Row => point.1,
                    Axis::Column => point.0,
                };
                let index = grid
                    .metrics
                    .tracks(axis)
                    .partition_point(|(start, end)| value > f32::midpoint(*start, *end));
                let before = i16::try_from(index + 1).map_err(|_| "Номер трека слишком велик")?;
                grid.insertion = (![from, from + 1].contains(&before)).then_some(before);
                grid.insertion
                    .filter(|_| released)
                    .map(|to| Change::Reorder(axis, from, to, !keys.command))
            }
            Some(Target::Options(..)) if released && target == grid.drag => {
                grid.menu = target;
                None
            }
            Some(Target::Add(axis)) if released && target == grid.drag => {
                Some(Change::Insert(axis, grid.draft.count(axis) + 1))
            }
            _ => None,
        };
        Ok(change)
    }

    /// Версия с разрешёнными привязками нужна только для геометрии, исходные значения берём из документа.
    fn grid_address(&self, child: &Layer, id: String, cell: Cell) -> Operation {
        let mut item = self
            .view
            .state
            .document
            .layer(&child.id)
            .map_or(child.item, |layer| self.view.components.item(layer));
        item.cell = Some(cell);
        Operation::set(
            id,
            Properties {
                item: Some(item),
                ..Properties::default()
            },
        )
    }

    /// Дубликаты получают новые идентификаторы до назначения адресов и сохраняют внутренние ссылки.
    fn grid_operations(
        &self,
        draft: &Draft,
        board: &Layer,
        page: &Page,
    ) -> Result<Vec<Operation>, String> {
        let next = draft.apply(board)?;
        let mut operations = Vec::new();
        if !draft.copies.is_empty() {
            let mut copies = std::collections::BTreeMap::new();
            for &(index, cell) in &draft.copies {
                let child = &board.children()[index];
                if child.locked {
                    return Err("В сетке есть заблокированный слой".into());
                }
                let id = new_id();
                copies.insert(child.id.clone(), id.clone());
                operations.push(self.grid_address(child, id, cell));
            }
            operations.insert(
                0,
                Operation::DuplicateLayers {
                    page: page.id.clone(),
                    copies,
                    dx: 0.,
                    dy: 0.,
                },
            );
        }
        for (child, source) in next.children().iter().zip(board.children()) {
            if child.item.cell != source.item.cell
                && let Some(cell) = child.item.cell
            {
                operations.push(self.grid_address(source, source.id.clone(), cell));
            }
        }
        if next.layout != board.layout {
            operations.push(self.spacing_edit(board, next.layout, &[]));
        }
        Ok(operations)
    }

    /// Изменение раскладки и все назначения ячеек записываются с одной общей отменой.
    fn apply_grid(
        &mut self,
        grid: &mut GridEditor,
        board: &Item,
        page: &Page,
        change: Change,
    ) -> Result<(), String> {
        if self.pending.is_some() || self.view.state.revision != grid.base {
            return Ok(());
        }
        let mut draft = grid.draft.clone();
        let label = match change {
            Change::Insert(axis, at) => {
                draft.insert(axis, at)?;
                "Добавить дорожку сетки"
            }
            Change::Duplicate(block, append) => {
                draft.duplicate(block, append)?;
                if append {
                    "Вставить дорожки сетки"
                } else {
                    "Дублировать дорожку сетки"
                }
            }
            Change::Reorder(axis, from, before, with_content) => {
                draft.reorder(axis, from, before, with_content)?;
                if draft.tracks(axis) == grid.draft.tracks(axis) && !with_content {
                    return Ok(());
                }
                "Переместить дорожку сетки"
            }
            Change::Resize => {
                let Some(preview) = grid.preview.as_ref() else {
                    return Ok(());
                };
                if let Some(Target::Divider(axis, _)) = grid.drag {
                    let layout = preview.draft.resized_layout(&board.layer.layout, axis)?;
                    if layout != board.layer.layout {
                        let operation = self.spacing_edit(&board.layer, layout, &[]);
                        self.edit_at(
                            grid.base,
                            "Изменить размер дорожки",
                            vec![operation],
                            After::Stay,
                        );
                    }
                    return Ok(());
                }
                draft.clone_from(&preview.draft);
                grid.selected.clear();
                grid.selected.extend(preview.cell);
                "Изменить ячейку сетки"
            }
        };
        let operations = self.grid_operations(&draft, &board.layer, page)?;
        self.edit_at(grid.base, label, operations, After::Stay);
        Ok(())
    }

    /// Контекстное меню не должно передавать нажатия фигурам под сеткой.
    pub(super) fn grid_overlay(
        &mut self,
        ui: &Ui,
        response: &Response,
        scene: &Scene,
        page: &Page,
    ) {
        let Some(mut grid) = self.canvas.grid.take() else {
            return;
        };
        if let Some(board) = scene.get(&grid.id) {
            paint::draw(ui, &self.canvas, board, &grid);
            if let Some(target) = grid.menu {
                let popup = Popup::context_menu(response);
                let popup = if matches!(target, Target::Options(..)) && response.clicked() {
                    popup.open_memory(egui::SetOpenCommand::Bool(true))
                } else {
                    popup
                };
                popup.show(|ui| {
                    if let Some(change) = menu(ui, &mut grid, target) {
                        ui.close();
                        if let Err(error) = self.apply_grid(&mut grid, board, page, change) {
                            self.error = Some(error);
                        }
                    }
                });
            }
        }
        self.canvas.grid = Some(grid);
    }

    /// Поиск доски центрирует вид без изменения масштаба.
    pub(super) fn grid_actions(&mut self, ui: &mut Ui, area: Rect, scene: &Scene) {
        let Some(board) = self.selected(scene) else {
            return;
        };
        let bounds = board.bounds;
        let area = area.shrink2(vec2(0., 5.));
        ui.painter().rect_filled(area, 10, self.colors.panel);
        let button =
            |x, width| Rect::from_min_size(area.right_top() + vec2(x, 8.), vec2(width, 32.));
        if ui
            .put(button(-90., 80.), egui::Button::new("Готово"))
            .clicked()
        {
            self.canvas.cancel();
        }
        if ui
            .put(button(-235., 137.), egui::Button::new("Найти доску"))
            .clicked()
        {
            let (x, y) = bounds.center();
            self.zoom = Some(Zoom::Center(x, y));
        }
        let label = Rect::from_min_max(
            area.min + vec2(12., 8.),
            area.right_bottom() - vec2(244., 8.),
        );
        ui.put(
            label,
            egui::Label::new(format!("Сетка   {}", board.layer.name)).truncate(),
        );
    }
}

/// Курсор ориентируется по фактической оси изменяемого края доски.
fn cursor(board: &Item, target: Option<Target>) -> CursorIcon {
    match target {
        Some(Target::Edge(_, side)) => {
            let direction = if matches!(side, Side::Left | Side::Right) {
                vec2(1., 0.)
            } else {
                vec2(0., 1.)
            };
            Handle::Resize(direction).cursor(board.transform)
        }
        Some(Target::Divider(axis, _)) => {
            let vector = if axis == Axis::Column {
                vec2(1., 0.)
            } else {
                vec2(0., 1.)
            };
            Handle::Resize(vector).cursor(board.transform)
        }
        Some(Target::Header(..)) => CursorIcon::Grab,
        Some(Target::Options(..) | Target::Add(_)) => CursorIcon::PointingHand,
        _ => CursorIcon::Default,
    }
}

struct GridInput<'a> {
    ui: &'a Ui,
    response: &'a Response,
    board: &'a Item,
    scene: &'a Scene,
    page: &'a Page,
    toolbar: Rect,
}

/// Заголовок работает с одной дорожкой, меню ячеек с прямоугольником выделения.
fn menu(ui: &mut Ui, grid: &mut GridEditor, target: Target) -> Option<Change> {
    match target {
        Target::Header(axis, index) | Target::Options(axis, index) => {
            let labels = match axis {
                Axis::Column => [
                    "Дублировать колонку",
                    "Добавить колонку слева",
                    "Добавить колонку справа",
                ],
                Axis::Row => [
                    "Дублировать строку",
                    "Добавить строку выше",
                    "Добавить строку ниже",
                ],
            };
            let mut action = None;
            ui.add_enabled_ui(grid.draft.count(axis) < 256, |ui| {
                if ui.button(labels[0]).clicked() {
                    action = Some(Change::Duplicate(Block::one(axis, index), false));
                }
                if ui.button(labels[1]).clicked() {
                    action = Some(Change::Insert(axis, index));
                }
                if ui.button(labels[2]).clicked() {
                    action = Some(Change::Insert(axis, index + 1));
                }
            });
            action
        }
        Target::Cell(_) | Target::Edge(..) => {
            for (axis, label) in [
                (Axis::Row, "Копировать строки"),
                (Axis::Column, "Копировать колонки"),
            ] {
                let block = Block::selection(axis, &grid.selected, &grid.draft);
                if ui
                    .add_enabled(block.is_some(), egui::Button::new(label))
                    .clicked()
                {
                    grid.copied = block;
                    ui.close();
                }
            }
            if ui
                .add_enabled(grid.copied.is_some(), egui::Button::new("Вставить"))
                .clicked()
            {
                return grid.copied.map(|range| Change::Duplicate(range, true));
            }
            None
        }
        Target::Add(_) | Target::Divider(..) => None,
    }
}
