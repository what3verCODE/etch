//! Общее место вставки для слоя на холсте и экземпляра из ресурсов.
use super::{Canvas, flex::FlexDrop};
use eframe::egui::{Painter, Rect, Shape, Stroke};
use etch_core::{
    document::{Bounds, Document, Kind, Layer},
    edit::{Operation, Properties},
    layout::{
        Cell, GridCell, GridDirection, GridGeometry, GridPosition, ItemLayout, Layout, Track,
    },
    scene::{Item, Scene},
};
use std::collections::{HashMap, HashSet, VecDeque};

pub enum LayoutDrop {
    Flex(FlexDrop),
    Grid {
        cell: Cell,
        outline: [(f32, f32); 4],
        shifts: GridShift,
    },
}

impl LayoutDrop {
    /// Проверяет доступность верхней доски перед вставкой объекта извне.
    pub fn destination(
        scene: &Scene,
        point: (f32, f32),
        absolute: bool,
    ) -> Result<(Option<&Item>, Option<Self>), &'static str> {
        // За заблокированной доской может быть другая, переносить в неё молча нельзя.
        let board = scene
            .intersecting(Bounds::new(point.0, point.1, 0., 0.))
            .filter(|item| {
                matches!(item.layer.kind, Kind::Board { .. }) && item.contains(scene, point)
            })
            .max_by_key(|item| scene.index_of(&item.layer.id));
        let Some(board) = board else {
            return Ok((None, None));
        };
        if board.locked {
            return Err("Доска заблокирована");
        }
        for item in std::iter::successors(Some(board), |item| item.parent.map(|n| &scene.items[n]))
        {
            if !item.layer.component.is_none() {
                return Err("Внутрь компонента вставить нельзя");
            }
            if !item.layer.combination.is_plain() {
                return Err("Доска внутри маски или объединения");
            }
        }
        let slot = if absolute || board.layer.layout.is_free() {
            None
        } else {
            Some(Self::at(board, point, &[]).ok_or("В сетке нет доступной ячейки")?)
        };
        Ok((Some(board), slot))
    }

    /// Возвращает допустимую позицию в локальных осях родителя и рамку для предварительного просмотра.
    pub fn at(board: &Item, point: (f32, f32), moving: &[&Item]) -> Option<Self> {
        if let Some(slot) = FlexDrop::at(board, point) {
            return Some(Self::Flex(slot));
        }
        let grid = board.layer.grid_geometry()?;
        let (cell, bounds) = grid.hit(board.local(point))?;
        let shifts = shift(&board.layer, &grid, cell, moving)?;
        let Bounds {
            x,
            y,
            width,
            height,
        } = bounds;
        let outline = [
            (x, y),
            (x + width, y),
            (x + width, y + height),
            (x, y + height),
        ]
        .map(|point| board.world(point));
        Some(Self::Grid {
            cell,
            outline,
            shifts,
        })
    }

    /// Импорт файла в Penpot занимает первое свободное место независимо от точки внутри доски.
    pub fn append_grid(
        board: &Layer,
        document: &Document,
    ) -> Result<(Cell, Option<Operation>), &'static str> {
        let Layout::Grid {
            cells, direction, ..
        } = &board.layout
        else {
            return Err("Для добавления ячейки нужна сетка");
        };
        let grid = board.grid_geometry().ok_or("Не удалось рассчитать сетку")?;
        let occupied: HashSet<_> = grid.placements.iter().flatten().copied().collect();
        let free = std::iter::successors(grid.first(), |from| grid.next(*from, *direction))
            .find(|slot| !occupied.contains(slot));
        let mut shift = GridShift::new(board);
        let cell = if let Some(cell) = free {
            if cells
                .iter()
                .any(|area| area.cell == cell && area.position != GridPosition::Auto)
            {
                shift.modes.insert(cell, GridPosition::Auto);
            }
            cell
        } else {
            shift
                .extend(board, &grid, 1)
                .ok_or("В сетке нет доступной ячейки")?;
            shift.extension[0]
        };
        Ok((cell, shift.layout_edit(document)))
    }

    /// В Flex меняется индекс слоя, в Grid его адрес задаётся отдельно.
    pub const fn index(&self) -> Option<usize> {
        match self {
            Self::Flex(slot) => Some(slot.index),
            Self::Grid { .. } => None,
        }
    }

    /// Привязывает вставленный слой к ячейке одной правкой вместе со сдвигом соседей.
    pub fn assign(
        &self,
        operations: &mut Vec<Operation>,
        id: &str,
        item: ItemLayout,
        document: &Document,
    ) {
        if let Self::Grid { cell, shifts, .. } = self {
            shifts.apply(operations, document);
            operations.push(placement(id, item, *cell));
        }
    }

    /// Ширина контура остаётся постоянной при изменении масштаба холста.
    pub fn draw(&self, canvas: &Canvas, painter: &Painter, area: Rect) {
        match self {
            Self::Flex(slot) => slot.draw(canvas, painter, area),
            Self::Grid { outline, .. } => {
                let points =
                    outline.map(|(x, y)| canvas.screen(area, Bounds::new(x, y, 0., 0.)).min);
                painter.add(Shape::closed_line(
                    points.to_vec(),
                    Stroke::new(3., crate::style::ACCENT),
                ));
            }
        }
    }
}

/// Меняем только адрес, сохраняя отступы, индекс наложения и способы вычисления размера.
fn placement(id: &str, mut item: ItemLayout, cell: Cell) -> Operation {
    item.cell = Some(cell);
    Operation::set(
        id.into(),
        Properties {
            item: Some(item),
            ..Properties::default()
        },
    )
}

/// План пишется один раз при отпускании. Геометрия и привязки остальных свойств берутся из разных представлений доски.
pub struct GridShift {
    board: String,
    placements: Vec<(String, ItemLayout, Cell)>,
    modes: HashMap<Cell, GridPosition>,
    extension: Vec<Cell>,
}

impl GridShift {
    /// Изменения сетки накапливаются отдельно от назначения вставленного слоя.
    fn new(board: &Layer) -> Self {
        Self {
            board: board.id.clone(),
            placements: Vec::new(),
            modes: HashMap::new(),
            extension: Vec::new(),
        }
    }

    /// Позиции вычислены на сцене, а размеры отступов хранятся в исходном документе до разрешения токенов.
    pub(super) fn apply(&self, operations: &mut Vec<Operation>, document: &Document) {
        for (id, item, cell) in &self.placements {
            operations.push(placement(id, *item, *cell));
        }
        operations.extend(self.layout_edit(document));
    }

    /// Создаёт целые полосы. Предельный адрес проверяется до изменения документа.
    fn extend(&mut self, board: &Layer, grid: &GridGeometry<'_>, required: usize) -> Option<()> {
        let Layout::Grid {
            direction,
            rows,
            columns,
            ..
        } = &board.layout
        else {
            return None;
        };
        let first = grid.extension(*direction)?;
        let horizontal = *direction == GridDirection::Row;
        let lines = if horizontal {
            rows.len()
        } else {
            columns.len()
        }
        .max(1);
        for offset in 0..required.div_ceil(lines) {
            let offset = i16::try_from(offset).ok()?;
            for i in 1..=lines {
                let line = i16::try_from(i).ok()?;
                let cell = if horizontal {
                    Cell {
                        row: line,
                        column: first.column.checked_add(offset)?,
                        ..first
                    }
                } else {
                    Cell {
                        column: line,
                        row: first.row.checked_add(offset)?,
                        ..first
                    }
                };
                if !cell.is_valid() {
                    return None;
                }
                self.extension.push(cell);
            }
        }
        Some(())
    }

    /// Дополнение сетки и смена режимов образуют одну правку, включая вставку файла в пустое место.
    fn layout_edit(&self, document: &Document) -> Option<Operation> {
        if self.modes.is_empty() && self.extension.is_empty() {
            return None;
        }
        let board = document.layer(&self.board)?;
        let mut layout = board.layout.clone();
        let Layout::Grid {
            cells,
            rows,
            columns,
            ..
        } = &mut layout
        else {
            return None;
        };
        for slot in cells.iter_mut() {
            if let Some(position) = self.modes.get(&slot.cell) {
                slot.position = *position;
            }
        }
        if let Some(last) = self.extension.last() {
            let track = Track::Fraction { value: 1. };
            rows.resize(rows.len().max(usize::try_from(last.row).ok()?), track);
            columns.resize(columns.len().max(usize::try_from(last.column).ok()?), track);
            if !cells.is_empty() {
                cells.extend(self.extension.iter().map(|&cell| GridCell {
                    cell,
                    position: self.modes.get(&cell).copied().unwrap_or(GridPosition::Auto),
                    area_name: None,
                }));
            }
        }
        Some(Operation::set(
            self.board.clone(),
            Properties {
                layout: Some(layout),
                ..Properties::default()
            },
        ))
    }

    /// Вставляемый из панели экземпляр и новая фигура получают идентификатор только после отпускания.
    fn assign(&mut self, cell: Cell, pending: &Pending<'_>, slot: Option<GridPosition>) {
        if let Some(layer) = pending.layer {
            self.placements.push((layer.id.clone(), layer.item, cell));
        }
        if slot.is_some_and(|position| position != pending.position) {
            self.modes.insert(cell, pending.position);
        }
    }
}

/// Слой, адрес которого определяется при сдвиге карточек.
struct Pending<'a> {
    layer: Option<&'a Layer>,
    position: GridPosition,
    index: usize,
}

/// Внутри сетки порядок задают текущие адреса. Из другой доски слои входят в порядке дерева.
fn incoming<'a>(
    moving: &[&'a Item],
    origins: &HashMap<&str, Cell>,
    direction: GridDirection,
) -> VecDeque<Pending<'a>> {
    let mut items = moving.to_vec();
    if origins.is_empty() {
        items.sort_unstable_by_key(|item| item.index);
    } else {
        items.sort_unstable_by_key(|item| {
            origins
                .get(item.layer.id.as_str())
                .map(|cell| direction.order(*cell))
        });
    }
    let mut queue = VecDeque::new();
    for item in items {
        queue.push_back(Pending {
            layer: Some(&item.layer),
            position: GridPosition::Manual,
            index: usize::MAX,
        });
    }
    if queue.is_empty() {
        queue.push_back(Pending {
            layer: None,
            position: GridPosition::Manual,
            index: usize::MAX,
        });
    }

    queue
}

/// Освобождает выбранную ячейку до ближайшего пропуска в потоке, не вытесняя заблокированные слои.
fn shift(
    board: &Layer,
    grid: &GridGeometry<'_>,
    start: Cell,
    moving: &[&Item],
) -> Option<GridShift> {
    let Layout::Grid {
        cells, direction, ..
    } = &board.layout
    else {
        return None;
    };
    let modes: HashMap<_, _> = cells
        .iter()
        .map(|slot| (slot.cell, slot.position))
        .collect();
    let mut occupied = HashMap::new();
    let ids: HashSet<_> = moving.iter().map(|item| item.layer.id.as_str()).collect();
    let mut origins = HashMap::new();
    for (index, (child, assigned)) in board.children().iter().zip(&grid.placements).enumerate() {
        let Some(address) = assigned else {
            continue;
        };
        if ids.contains(child.id.as_str()) {
            origins.insert(child.id.as_str(), *address);
        } else if occupied.insert(*address, index).is_some() {
            // Для перекрывающихся назначений нет однозначной перестановки.
            return None;
        }
    }
    let mut queue = incoming(moving, &origins, *direction);
    let mut plan = GridShift::new(board);
    for cell in std::iter::successors(Some(start), |from| grid.next(*from, *direction)) {
        let Some(current) = queue.pop_front() else {
            break;
        };
        let mode = modes.get(&cell).copied();
        if let Some(&index) = occupied.get(&cell) {
            let child = &board.children()[index];
            if child.locked || child.hidden {
                return None;
            }
            queue.push_back(Pending {
                layer: Some(child),
                position: mode.unwrap_or(GridPosition::Manual),
                index,
            });
        }
        plan.assign(cell, &current, mode);
    }
    if !queue.is_empty() {
        // Вытесненные за последнюю ячейку карточки Penpot заново назначает в порядке дерева.
        let mut free: Vec<_> =
            std::iter::successors(grid.first(), |from| grid.next(*from, *direction))
                .take_while(|slot| *slot != start)
                .filter(|slot| !occupied.contains_key(slot))
                .take(queue.len())
                .collect();
        if free.len() < queue.len() {
            plan.extend(board, grid, queue.len() - free.len())?;
            free.extend(&plan.extension);
            free.sort_unstable_by_key(|cell| direction.order(*cell));
        }
        queue.make_contiguous().sort_by_key(|pending| pending.index);
        for (cell, mut pending) in free.into_iter().zip(queue) {
            if origins.values().any(|from| *from == cell)
                && direction.order(cell) < direction.order(start)
            {
                pending.position = GridPosition::Auto;
            }
            let mode = modes
                .get(&cell)
                .copied()
                .or_else(|| plan.extension.contains(&cell).then_some(GridPosition::Auto));
            plan.assign(cell, &pending, mode);
        }
    }
    plan.placements
        .retain(|(id, _, cell)| origins.get(id.as_str()) != Some(cell));
    (!plan.placements.is_empty() || moving.is_empty()).then_some(plan)
}
