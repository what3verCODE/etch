//! Подписи и границы Grid хранят размер в экранных пикселях при любом масштабе.
use crate::canvas::{
    Canvas,
    grid_edit::{Axis, Draft, GridEditor, Metrics, Target},
    spacing::Side,
};
use eframe::egui::{
    Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, Ui, epaint::TextShape, pos2, vec2,
};
use etch_core::{document::Bounds, layout::Track, scene::Item};

const PINK: Color32 = Color32::from_rgb(255, 111, 224);
const HEADER: f32 = 40.;
const PLUS_OFFSET: f32 = 50.;
const MIN_LABEL: f32 = 60.;
const MIN_MENU: f32 = 110.;
const EDGE: f32 = 10.;

/// Обе оси используют один набор размеров и зеркально расположенные области взаимодействия.
const fn axis_pos(axis: Axis, along: f32, across: f32) -> Pos2 {
    match axis {
        Axis::Column => pos2(along, across),
        Axis::Row => pos2(across, along),
    }
}

/// Расположение заголовка в пикселях относительно начала доски.
fn header(axis: Axis, start: f32, end: f32) -> Rect {
    Rect::from_two_pos(
        axis_pos(axis, start + 18., -36.),
        axis_pos(axis, end - 18., -5.),
    )
}

/// Троеточие справа от заголовка или сверху от повёрнутого заголовка строки.
fn options(axis: Axis, start: f32, end: f32) -> Option<Rect> {
    if end - start < MIN_MENU {
        return None;
    }
    let along = match axis {
        Axis::Column => end - 30.,
        Axis::Row => start + 30.,
    };
    Some(Rect::from_center_size(
        axis_pos(axis, along, -20.),
        vec2(20., 20.),
    ))
}

/// Центр кнопки продолжения сетки фиксирован относительно конца доски.
fn add(axis: Axis, size: Pos2) -> Rect {
    let length = match axis {
        Axis::Column => size.x,
        Axis::Row => size.y,
    };
    Rect::from_center_size(axis_pos(axis, length + PLUS_OFFSET, -20.), vec2(30., 30.))
}

/// Верхняя и нижняя ручки не выходят за ширину ячейки, боковые не выходят за её высоту.
fn edge(rect: Rect, p: Pos2) -> Option<Side> {
    if rect.y_range().contains(p.y) && (p.x - rect.left()).abs() <= EDGE {
        return Some(Side::Left);
    }
    if rect.x_range().contains(p.x) && (p.y - rect.bottom()).abs() <= EDGE {
        return Some(Side::Bottom);
    }
    if rect.y_range().contains(p.y) && (p.x - rect.right()).abs() <= EDGE {
        return Some(Side::Right);
    }
    if rect.x_range().contains(p.x) && (p.y - rect.top()).abs() <= EDGE {
        return Some(Side::Top);
    }
    None
}

/// Внутренние границы занимают зазор между треками, не расширяя саму ячейку.
fn rect(bounds: Bounds, zoom: f32) -> Rect {
    Rect::from_min_size(
        pos2(bounds.x * zoom, bounds.y * zoom),
        vec2(bounds.width, bounds.height) * zoom,
    )
}

/// Граница дорожки проходит по середине зазора. Края выбранных ячеек доступны по обе стороны.
fn divider(grid: &GridEditor, axis: Axis, p: Pos2, zoom: f32) -> Option<usize> {
    let tracks = grid.metrics.tracks(axis);
    let cross = grid.metrics.tracks(axis.other());
    let start_f = tracks.first()?.0;
    let end_f = tracks.last()?.1;
    let (along, across) = match axis {
        Axis::Column => (p.x, p.y),
        Axis::Row => (p.y, p.x),
    };
    let headers = (-35. ..=-5.).contains(&across);
    let inside = (cross.first()?.0 * zoom..=cross.last()?.1 * zoom).contains(&across);
    if !headers && !inside {
        return None;
    }
    let gap = tracks
        .windows(2)
        .next()
        .map_or(0., |pair| pair[1].0 - pair[0].1);
    let width = (gap.mul_add(zoom, -10.)).max(8.);
    for i in 0..=tracks.len() {
        let line = if i == 0 {
            start_f
        } else if i == tracks.len() {
            end_f
        } else {
            f32::midpoint(tracks[i - 1].1, tracks[i].0)
        };
        let d = line.mul_add(-zoom, along);
        if (headers && d.abs() <= 12.)
            || (inside
                && if i == tracks.len() {
                    (0. ..=width).contains(&d)
                } else {
                    d.abs() <= width * 0.5
                })
        {
            return Some(i);
        }
    }
    None
}

/// На повёрнутых досках и заголовки, и ручки используют локальные оси.
pub(super) fn hit(
    board: &Item,
    grid: &GridEditor,
    (x, y): (f32, f32),
    zoom: f32,
) -> Option<Target> {
    let p = pos2(x * zoom, y * zoom);
    let size = pos2(board.bounds.width * zoom, board.bounds.height * zoom);
    for axis in [Axis::Column, Axis::Row] {
        if grid.draft.count(axis) < 256 && add(axis, size).contains(p) {
            return Some(Target::Add(axis));
        }
        for (i, &(start, end)) in grid.metrics.tracks(axis).iter().enumerate() {
            if (end - start) * zoom >= MIN_LABEL
                && header(axis, start * zoom, end * zoom).contains(p)
            {
                let number = i16::try_from(i + 1).ok()?;
                if options(axis, start * zoom, end * zoom).is_some_and(|rect| rect.contains(p)) {
                    return Some(Target::Options(axis, number));
                }
                return Some(Target::Header(axis, number));
            }
        }
    }
    for axis in [Axis::Row, Axis::Column] {
        if let Some(i) = divider(grid, axis, p, zoom) {
            return Some(Target::Divider(axis, i));
        }
    }
    let mut result = None;
    for slot in grid.draft.cells() {
        let cell = slot.cell;
        let bounds = rect(grid.metrics.bounds(cell)?, zoom);
        if bounds.contains(p) {
            result = Some(Target::Cell(cell));
        }
        if grid.selected.contains(&cell)
            && let Some(side) = edge(bounds, p)
        {
            result = Some(Target::Edge(cell, side));
        }
    }
    result
}

struct Overlay<'a> {
    board: &'a Item,
    painter: &'a Painter,
    frame: Rect,
    hover: Option<Target>,
    zoom: f32,
}

impl Overlay<'_> {
    /// Поворачивает уже масштабированные локальные координаты вокруг центра доски.
    fn screen(&self, p: Pos2) -> Pos2 {
        let d = p - self.frame.size() * 0.5;
        let (x, y) = self.board.transform.vector((d.x, d.y));
        self.frame.center() + vec2(x, y)
    }

    /// Пропускает невидимые элементы, в том числе на больших пустых сетках.
    fn box_shape(&self, local: Rect, fill: Color32, line: Stroke) {
        let points = super::super::corners(local).map(|p| self.screen(p));
        if self.painter.is_visible()
            && self
                .painter
                .clip_rect()
                .intersects(Rect::from_points(&points))
        {
            self.painter
                .add(Shape::convex_polygon(points.to_vec(), fill, line));
        }
    }

    /// Подпись строк читается снизу вверх, как в редакторе Penpot.
    fn label(&self, axis: Axis, position: Pos2, value: String, color: Color32) {
        let center = self.screen(position);
        let text = self
            .painter
            .layout_no_wrap(value, FontId::proportional(11.), color);
        let (x, y) = self.board.transform.vector(match axis {
            Axis::Column => (1., 0.),
            Axis::Row => (0., -1.),
        });
        let shape = TextShape::new(center - text.size() * 0.5, text, color)
            .with_angle_and_anchor(y.atan2(x), Align2::CENTER_CENTER);
        self.painter.add(shape);
    }

    /// Маркер указывает границу дорожек, а не порядковый номер ячейки.
    fn marker(&self, axis: Axis, along: f32, number: usize) {
        let center = axis_pos(axis, along, -20.);
        let points = [(-12., -15.), (12., -15.), (12., 5.), (0., 15.), (-12., 5.)]
            .map(|(x, y)| self.screen(center + axis_pos(axis, x, y).to_vec2()));
        self.painter
            .add(Shape::convex_polygon(points.to_vec(), PINK, Stroke::NONE));
        self.label(
            axis,
            center + axis_pos(axis, 0., -2.).to_vec2(),
            number.to_string(),
            Color32::WHITE,
        );
    }

    /// Значения и длина линии вставки следуют текущим размерам треков.
    fn headers(&self, draft: &Draft, metrics: &Metrics, axis: Axis, insertion: Option<i16>) {
        let size = self.frame.size().to_pos2();
        let columns = axis == Axis::Column;
        let edge = if columns { size.x } else { size.y };
        let rect = Rect::from_two_pos(
            axis_pos(axis, -HEADER, -HEADER),
            axis_pos(axis, edge + 70., 0.),
        );
        self.box_shape(rect, PINK.gamma_multiply(0.1), Stroke::NONE);
        let tracks = metrics.tracks(axis);
        let mut last = None;
        for (i, &(start, end)) in tracks.iter().enumerate() {
            let (start, end) = (start * self.zoom, end * self.zoom);
            let line = last.map_or(start, |prev| f32::midpoint(prev, start));
            last = Some(end);
            self.marker(axis, line, i + 1);
            if end - start >= MIN_LABEL
                && let Some(track) = draft.tracks(axis).get(i)
            {
                let bounds = header(axis, start, end);
                if matches!(self.hover, Some(Target::Header(a, n) | Target::Options(a, n)) if a == axis && usize::try_from(n) == Ok(i + 1))
                {
                    self.box_shape(bounds, PINK.gamma_multiply(0.2), Stroke::NONE);
                    if let Some(menu) = options(axis, start, end) {
                        for dy in [-4., 0., 4.] {
                            self.painter.circle_filled(
                                self.screen(menu.center() + axis_pos(axis, 0., dy).to_vec2()),
                                1.2,
                                PINK,
                            );
                        }
                    }
                }
                let text = match track {
                    Track::Fraction { value } => format!("{value}FR"),
                    Track::Percent { value } => format!("{value}%"),
                    Track::Pixels { value } => format!("{value}PX"),
                    Track::Auto => "AUTO".to_owned(),
                };
                self.label(axis, bounds.center(), text, PINK);
            }
        }
        if let Some(end) = last {
            self.marker(axis, end, tracks.len() + 1);
        }
        if let Some(index) = insertion.and_then(|n| usize::try_from(n - 1).ok()) {
            let from = tracks
                .get(index)
                .map_or_else(|| last.unwrap_or(edge), |(start, _)| start * self.zoom);
            let across = metrics.tracks(axis.other());
            if let (Some((top, _)), Some((_, bottom))) = (across.first(), across.last()) {
                self.box_shape(
                    Rect::from_two_pos(
                        axis_pos(axis, from - 6., top * self.zoom),
                        axis_pos(axis, from + 4., bottom * self.zoom),
                    ),
                    PINK,
                    Stroke::NONE,
                );
            }
        }
        if draft.count(axis) < 256 {
            let bounds = add(axis, size);
            let color = if self.hover == Some(Target::Add(axis)) {
                PINK
            } else {
                PINK.gamma_multiply(0.5)
            };
            self.box_shape(bounds, color, Stroke::NONE);
            let center = bounds.center();
            for delta in [vec2(7., 0.), vec2(0., 7.)] {
                self.painter.line_segment(
                    [self.screen(center - delta), self.screen(center + delta)],
                    Stroke::new(1.7, Color32::WHITE),
                );
            }
        }
    }

    /// У выделенной ячейки и под указателем граница вдвое толще.
    fn cells(&self, grid: &GridEditor, draft: &Draft, metrics: &Metrics) {
        for slot in draft.cells() {
            let cell = slot.cell;
            let Some(bounds) = metrics.bounds(cell) else {
                continue;
            };
            let hovered = matches!(self.hover,Some(Target::Cell(current)|Target::Edge(current,_)) if current==cell);
            let selected = grid
                .preview
                .as_ref()
                .and_then(|preview| preview.cell)
                .map_or_else(|| grid.selected.contains(&cell), |current| current == cell);
            let line = if selected || hovered {
                Stroke::new(2., PINK)
            } else {
                Stroke::new(1., PINK.gamma_multiply(0.5))
            };
            let local = rect(bounds, self.zoom);
            self.box_shape(local, Color32::TRANSPARENT, line);
            if let Some(name) = &slot.area_name {
                let width = self
                    .painter
                    .layout_no_wrap(name.clone(), FontId::proportional(11.), PINK)
                    .size()
                    .x
                    + 12.;
                if width <= local.width() && local.height() >= 24. {
                    let label =
                        Rect::from_min_size(local.right_top() - vec2(width, 0.), vec2(width, 24.));
                    self.box_shape(label, PINK.gamma_multiply(0.2), Stroke::NONE);
                    self.label(Axis::Column, label.center(), name.clone(), PINK);
                }
            }
        }
    }
}

/// Рамки и содержимое меняются одновременно, но адрес под указателем относится к исходной сетке.
pub(super) fn draw(ui: &Ui, canvas: &Canvas, board: &Item, grid: &GridEditor) {
    let area = ui.max_rect();
    let zoom = canvas.camera.zoom;
    let hover = ui
        .input(|i| i.pointer.hover_pos())
        .and_then(|pos| hit(board, grid, board.local(canvas.world(area, pos)), zoom));
    let frame = canvas.screen(area, grid.bounds(board));
    let overlay = Overlay {
        board,
        painter: ui.painter(),
        frame,
        hover,
        zoom,
    };
    let (draft, metrics) = grid
        .preview
        .as_ref()
        .map_or((&grid.draft, &grid.metrics), |preview| {
            (&preview.draft, &preview.metrics)
        });
    for axis in [Axis::Column, Axis::Row] {
        let insertion = if matches!(grid.drag,Some(Target::Header(a,_))if a==axis) {
            grid.insertion
        } else {
            None
        };
        overlay.headers(draft, metrics, axis, insertion);
    }
    overlay.cells(grid, draft, metrics);
}
