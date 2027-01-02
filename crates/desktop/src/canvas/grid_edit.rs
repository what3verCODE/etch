//! Редактор Grid работает с фактическими ячейками, включая пустые и назначенные автоматически.
mod resize;
mod tracks;

use super::{preview::FlowPreview, spacing::Side};
use etch_core::{
    document::{Axis as Dimension, Bounds, Kind, Layer},
    layout::{Cell, GridCell, GridDirection, GridGeometry, GridPosition, Layout, Track},
    scene::{Item, Scene},
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
pub use tracks::{Axis, Block};

const INVALID: &str = "Не удалось определить границы ячеек сетки";
const LIMIT: &str = "В сетке допустимо до 256 строк и колонок";
const LOCKED: &str = "В затронутой ячейке есть заблокированный слой";

#[derive(Clone)]
struct Slot {
    props: GridCell,
    child: Option<usize>,
}

impl Slot {
    /// Пустая ячейка после уменьшения области снова доступна для автоматической раскладки.
    const fn empty(cell: Cell) -> Self {
        Self {
            props: GridCell {
                cell,
                position: GridPosition::Auto,
                area_name: None,
            },
            child: None,
        }
    }
}

#[derive(Clone)]
pub struct Draft {
    columns: Vec<Track>,
    rows: Vec<Track>,
    direction: GridDirection,
    slots: Vec<Slot>,
    pub copies: Vec<(usize, Cell)>,
}

impl Draft {
    /// Привязывает адреса к дочерним слоям. Не правим неоднозначную сетку с наложенными ячейками.
    fn read(board: &Layer, grid: &GridGeometry<'_>) -> Result<Self, &'static str> {
        let Layout::Grid {
            columns,
            rows,
            direction,
            cells,
            ..
        } = &board.layout
        else {
            return Err(INVALID);
        };
        let mut draft = Self {
            columns: columns.clone(),
            rows: rows.clone(),
            direction: *direction,
            slots: cells
                .iter()
                .cloned()
                .map(|props| Slot { props, child: None })
                .collect(),
            copies: Vec::new(),
        };
        let width = grid.tracks(Dimension::X).len();
        let height = grid.tracks(Dimension::Y).len();
        if width > 256 || height > 256 {
            return Err(LIMIT);
        }
        if width < columns.len() || height < rows.len() {
            return Err(INVALID);
        }
        draft.columns.resize(width, Track::Auto);
        draft.rows.resize(height, Track::Auto);
        let mut keys: HashMap<_, _> = cells.iter().enumerate().map(|(i, s)| (s.cell, i)).collect();
        for (index, cell) in grid.placements.iter().enumerate() {
            let Some(cell) = *cell else { continue };
            let pos = *keys.entry(cell).or_insert_with(|| {
                let n = draft.slots.len();
                let mut slot = Slot::empty(cell);
                if board.children()[index].item.cell.is_some() {
                    slot.props.position = GridPosition::Manual;
                }
                draft.slots.push(slot);
                n
            });
            if draft.slots[pos].child.replace(index).is_some() {
                return Err(INVALID);
            }
        }
        draft.complete()?;
        Ok(draft)
    }

    /// Проверяет непересечение областей и добавляет только отсутствующие одиночные ячейки.
    fn complete(&mut self) -> Result<(), &'static str> {
        let width = i16::try_from(self.columns.len()).map_err(|_| LIMIT)?;
        let height = i16::try_from(self.rows.len()).map_err(|_| LIMIT)?;
        let mut taken = HashSet::with_capacity(self.columns.len() * self.rows.len());
        for slot in &self.slots {
            let cell = slot.props.cell;
            if Axis::Column.end(cell) > width || Axis::Row.end(cell) > height {
                return Err(INVALID);
            }
            for row in cell.row..=Axis::Row.end(cell) {
                for column in cell.column..=Axis::Column.end(cell) {
                    if !taken.insert((row, column)) {
                        return Err(INVALID);
                    }
                }
            }
        }
        for row in 1..=height {
            for column in 1..=width {
                if !taken.contains(&(row, column)) {
                    self.slots.push(Slot::empty(Cell {
                        row,
                        column,
                        column_span: 1,
                        row_span: 1,
                    }));
                }
            }
        }
        self.slots
            .sort_unstable_by_key(|s| self.direction.order(s.props.cell));
        Ok(())
    }

    /// Материализует положение каждой карточки в копии доски для предпросмотра и команды.
    pub fn apply(&self, board: &Layer) -> Result<Layer, &'static str> {
        let mut layer = board.clone();
        let Layout::Grid {
            columns,
            rows,
            cells,
            ..
        } = &mut layer.layout
        else {
            return Err(INVALID);
        };
        columns.clone_from(&self.columns);
        rows.clone_from(&self.rows);
        *cells = self.slots.iter().map(|s| s.props.clone()).collect();
        let Kind::Board { children } = &mut layer.kind else {
            return Err(INVALID);
        };
        if children.len() + self.copies.len() > 4096 {
            return Err("На доске с раскладкой допустимо до 4096 слоёв");
        }
        for slot in &self.slots {
            let Some(index) = slot.child else { continue };
            let child = children.get_mut(index).ok_or(INVALID)?;
            if child.item.cell != Some(slot.props.cell) {
                if child.locked {
                    return Err(LOCKED);
                }
                Arc::make_mut(child).item.cell = Some(slot.props.cell);
            }
        }
        Ok(layer)
    }

    /// Строки и колонки используют одинаковую нумерацию с единицы.
    pub fn tracks(&self, axis: Axis) -> &[Track] {
        match axis {
            Axis::Column => &self.columns,
            Axis::Row => &self.rows,
        }
    }

    /// Пустые области должны получать те же рамки и ручки, что и занятые.
    pub fn cells(&self) -> impl Iterator<Item = &GridCell> {
        self.slots.iter().map(|s| &s.props)
    }
}

pub struct Metrics {
    columns: Vec<(f32, f32)>,
    rows: Vec<(f32, f32)>,
}

impl Metrics {
    /// Считывает рассчитанные Taffy треки один раз для данной геометрии.
    fn new(grid: &GridGeometry<'_>) -> Self {
        Self {
            columns: grid.tracks(Dimension::X).collect(),
            rows: grid.tracks(Dimension::Y).collect(),
        }
    }

    /// Внешний зазор и промежутки не входят в отрезок дорожки.
    pub fn tracks(&self, axis: Axis) -> &[(f32, f32)] {
        match axis {
            Axis::Column => &self.columns,
            Axis::Row => &self.rows,
        }
    }

    /// Возвращает рамку с внутренними зазорами всех треков области.
    pub fn bounds(&self, cell: Cell) -> Option<Bounds> {
        let extent = |axis: Axis| {
            let range = self.tracks(axis);
            let start = range.get(usize::try_from(axis.start(cell) - 1).ok()?)?.0;
            let end = range.get(usize::try_from(axis.end(cell) - 1).ok()?)?.1;
            Some((start, end - start))
        };
        let (x, width) = extent(Axis::Column)?;
        let (y, height) = extent(Axis::Row)?;
        Some(Bounds::new(x, y, width, height))
    }

    /// Положение края привязывается к ближайшему треку исходной разметки.
    fn nearest(&self, axis: Axis, value: f32) -> Option<i16> {
        let distance = |(a, b): &(f32, f32)| (*a - value).max(value - *b).max(0.);
        let (index, _) = self
            .tracks(axis)
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))?;
        i16::try_from(index + 1).ok()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Cell(Cell),
    Edge(Cell, Side),
    Divider(Axis, usize),
    Header(Axis, i16),
    Options(Axis, i16),
    Add(Axis),
}

pub struct GridEditor {
    pub id: String,
    pub base: u64,
    pub draft: Draft,
    pub metrics: Metrics,
    pub selected: HashSet<Cell>,
    pub copied: Option<Block>,
    pub menu: Option<Target>,
    pub drag: Option<Target>,
    pub origin: (f32, f32),
    pub insertion: Option<i16>,
    pub preview: Option<Preview>,
    pub(super) flow: FlowPreview,
}

pub struct Preview {
    pub cell: Option<Cell>,
    pub draft: Draft,
    pub metrics: Metrics,
}

impl GridEditor {
    /// Для одного режима редактирования выбор и буфер дорожек принадлежат конкретной доске.
    pub fn open(item: &Item, base: u64) -> Result<Self, &'static str> {
        let grid = item.layer.grid_geometry().ok_or(INVALID)?;
        Ok(Self {
            id: item.layer.id.clone(),
            base,
            draft: Draft::read(&item.layer, &grid)?,
            metrics: Metrics::new(&grid),
            selected: HashSet::new(),
            copied: None,
            menu: None,
            drag: None,
            origin: (0., 0.),
            insertion: None,
            preview: None,
            flow: FlowPreview::default(),
        })
    }

    /// Обновляет сетку после применения, отмены и чужой ревизии без переноса незавершённого жеста.
    pub fn refresh(&mut self, item: &Item, base: u64) -> Result<(), &'static str> {
        if self.base == base {
            return Ok(());
        }
        let mut next = Self::open(item, base)?;
        next.selected.extend(
            next.draft
                .cells()
                .filter_map(|s| self.selected.contains(&s.cell).then_some(s.cell)),
        );
        next.copied = self.copied.filter(|range| range.valid(&next.draft));
        *self = next;
        Ok(())
    }

    /// Простое нажатие заменяет выбор, Cmd переключает ячейку, Shift захватывает прямоугольник.
    pub fn select(&mut self, cell: Cell, command: bool, shift: bool) {
        if (command || shift) && self.selected.remove(&cell) {
            return;
        }
        if !command && !shift {
            self.selected.clear();
        }
        self.selected.insert(cell);
        if shift && !command {
            let rows = Block::cover(Axis::Row, &self.selected);
            let cols = Block::cover(Axis::Column, &self.selected);
            self.selected.extend(self.draft.cells().filter_map(|s| {
                (rows.intersects(s.cell) && cols.intersects(s.cell)).then_some(s.cell)
            }));
        }
    }

    /// Рамка корня во время предварительного изменения размеров.
    pub fn bounds(&self, item: &Item) -> Bounds {
        self.flow.bounds(item).unwrap_or(item.bounds)
    }

    /// Стирает только локальное изменение, документ ещё не затронут.
    pub fn cancel(&mut self) {
        self.drag = None;
        self.insertion = None;
        self.preview = None;
        self.flow.clear();
    }

    /// Повторное движение внутри того же трека не требует измерять дочерние слои.
    pub fn resize(
        &mut self,
        scene: &Scene,
        item: &Item,
        original: Cell,
        edge: Side,
        point: (f32, f32),
    ) -> Result<(), String> {
        let (axis, coordinate) = match edge {
            Side::Top | Side::Bottom => (Axis::Row, point.1),
            Side::Left | Side::Right => (Axis::Column, point.0),
        };
        let value = self.metrics.nearest(axis, coordinate).ok_or(INVALID)?;
        let mut target = original;
        let (start, end) = (axis.start(original), axis.end(original));
        if matches!(edge, Side::Left | Side::Top) {
            axis.set(&mut target, value.min(end), end);
        } else {
            axis.set(&mut target, start, value.max(start));
        }
        if self
            .preview
            .as_ref()
            .and_then(|preview| preview.cell)
            .unwrap_or(original)
            == target
        {
            return Ok(());
        }
        self.preview = None;
        self.flow.clear();
        if target == original {
            return Ok(());
        }
        let mut draft = self.draft.clone();
        draft.resize(original, target)?;
        let layer = draft.apply(&item.layer)?;
        self.preview(scene, item, layer, draft, Some(target))
    }

    /// Превращает одну или две соседние дорожки в фиксированные размеры, как при сдвиге маркера.
    pub fn divider(
        &mut self,
        scene: &Scene,
        item: &Item,
        point: (f32, f32),
        snap: bool,
    ) -> Result<(), String> {
        let Some(Target::Divider(axis, index)) = self.drag else {
            return Ok(());
        };
        let delta = match axis {
            Axis::Column => point.0 - self.origin.0,
            Axis::Row => point.1 - self.origin.1,
        };
        if delta.abs() < f32::EPSILON {
            self.preview = None;
            self.flow.clear();
            return Ok(());
        }
        let mut draft = self.draft.clone();
        let metrics = self.metrics.tracks(axis);
        for (i, d) in [(index.checked_sub(1), delta), (Some(index), -delta)] {
            if let Some(i) = i
                && let Some(&(start, end)) = metrics.get(i)
            {
                let size = (end - start + d).max(0.);
                let value = if snap { size.round() } else { size };
                let track = Track::Pixels { value };
                if !track.is_valid() {
                    return Err("Размер дорожки больше 100000 px".into());
                }
                draft.tracks_mut(axis)[i] = track;
            }
        }
        if self
            .preview
            .as_ref()
            .is_some_and(|p| p.draft.tracks(axis) == draft.tracks(axis))
        {
            return Ok(());
        }
        let mut layer = (*item.layer).clone();
        layer.layout = draft.resized_layout(&layer.layout, axis)?;
        self.preview(scene, item, layer, draft, None)
    }

    /// Содержимое холста и сетка маркеров получают один и тот же кадр после измерения текста.
    fn preview(
        &mut self,
        scene: &Scene,
        item: &Item,
        layer: Layer,
        draft: Draft,
        cell: Option<Cell>,
    ) -> Result<(), String> {
        self.flow.clear();
        let root = self.flow.arrange(scene, item, layer.preview_layout()?)?;
        let metrics = Metrics::new(&root.grid_geometry().ok_or(INVALID)?);
        self.preview = Some(Preview {
            cell,
            draft,
            metrics,
        });
        Ok(())
    }
}
