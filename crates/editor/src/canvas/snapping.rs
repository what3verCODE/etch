mod spacing;

use super::{enclosing_board, grid, has_ancestor, membership};
use eframe::egui::{Pos2, Vec2, pos2, vec2};
use etch_core::{
    document::{Axis, Bounds, Guide, Kind},
    scene::{Item, Scene},
};

#[derive(Clone, Copy, Default)]
pub struct Snapping<'a> {
    pub pixels: bool,
    pub objects: bool,
    pub grids: bool,
    pub guides: &'a [Guide],
    pub viewport: Bounds,
}

#[derive(Clone, Copy)]
pub enum Hint {
    Alignment([Pos2; 2]),
    Spacing([[Pos2; 2]; 2]),
}

pub type Feedback = [Option<Hint>; 2];

#[derive(Clone, Copy)]
struct Span {
    start: f32,
    end: f32,
}

impl Span {
    const fn new(bounds: Bounds, axis: Axis) -> Self {
        match axis {
            Axis::X => Self {
                start: bounds.x,
                end: bounds.x + bounds.width,
            },
            Axis::Y => Self {
                start: bounds.y,
                end: bounds.y + bounds.height,
            },
        }
    }

    const fn points(self) -> [f32; 3] {
        [self.start, f32::midpoint(self.start, self.end), self.end]
    }

    const fn contains(self, point: f32) -> bool {
        point >= self.start && point <= self.end
    }

    const fn union(self, other: Self) -> Self {
        Self {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

const fn perpendicular(axis: Axis) -> Axis {
    match axis {
        Axis::X => Axis::Y,
        Axis::Y => Axis::X,
    }
}

const fn coordinates(axis: Axis, (first, second): (f32, f32)) -> (f32, f32) {
    match axis {
        Axis::X => (first, second),
        Axis::Y => (second, first),
    }
}

#[derive(Clone, Copy)]
enum Source {
    Guide,
    Grid,
    Shape(Span),
    Spacing([Span; 2]),
}

impl Source {
    const fn rank(self) -> u8 {
        match self {
            Self::Guide => 0,
            Self::Grid => 1,
            Self::Shape(_) => 2,
            Self::Spacing(_) => 3,
        }
    }
}

#[derive(Clone, Copy)]
struct Candidate {
    position: f32,
    offset: f32,
    shift: f32,
    source: Source,
}

impl Candidate {
    fn hint(self, axis: Axis, moved: Bounds) -> Hint {
        let own = Span::new(moved, perpendicular(axis));
        let span = match self.source {
            Source::Guide | Source::Grid => own,
            Source::Shape(other) => own.union(other),
            Source::Spacing(gaps) => {
                let center = own.points()[1];
                return Hint::Spacing(gaps.map(|gap| match axis {
                    Axis::X => [pos2(gap.start, center), pos2(gap.end, center)],
                    Axis::Y => [pos2(center, gap.start), pos2(center, gap.end)],
                }));
            }
        };
        Hint::Alignment(match axis {
            Axis::X => [
                pos2(self.position, span.start),
                pos2(self.position, span.end),
            ],
            Axis::Y => [
                pos2(span.start, self.position),
                pos2(span.end, self.position),
            ],
        })
    }

    fn prefer(self, old: Self) -> Self {
        // Equal-distance matches must not depend on R-tree traversal order.
        let order = self
            .shift
            .abs()
            .total_cmp(&old.shift.abs())
            .then(self.source.rank().cmp(&old.source.rank()))
            .then(self.position.total_cmp(&old.position))
            .then(self.shift.total_cmp(&old.shift));
        if order.is_eq()
            && let (Source::Shape(a), Source::Shape(b)) = (self.source, old.source)
        {
            Self {
                source: Source::Shape(a.union(b)),
                ..self
            }
        } else if order.is_lt() {
            self
        } else {
            old
        }
    }
}

struct Search<'a> {
    scene: &'a Scene,
    settings: Snapping<'a>,
    frame: Option<&'a str>,
    selected: &'a dyn Fn(&str) -> bool,
    area: Bounds,
    limit: f32,
    zoom: f32,
}

impl Search<'_> {
    fn eligible(&self, item: &Item) -> bool {
        !item.locked
            && item.opacity > 0.
            && !matches!(item.layer.kind, Kind::SvgDefinitions { .. })
            && !(self.selected)(&item.layer.id)
            && !has_ancestor(self.scene, item, self.selected)
            && (Some(item.layer.id.as_str()) == self.frame
                || enclosing_board(self.scene, item) == self.frame)
    }

    fn shown(&self, item: &Item) -> Option<(Bounds, Bounds)> {
        if !self.eligible(item) {
            return None;
        }
        let extent = item.extent();
        let shown = item
            .visible_bounds?
            .intersect(extent)?
            .intersect(self.settings.viewport)?;
        Some((extent, shown))
    }

    fn stripe(&self, axis: Axis, point: f32) -> Bounds {
        let view = self.settings.viewport;
        let size = self.limit * 2.;
        match axis {
            Axis::X => Bounds::new(point - self.limit, view.y, size, view.height),
            Axis::Y => Bounds::new(view.x, point - self.limit, view.width, size),
        }
    }

    fn targets(&self, item: &Item, axis: Axis, point: f32, mut offer: impl FnMut(f32, Span)) {
        let Some((extent, shown)) = self.shown(item) else {
            return;
        };
        if item.transform.rotation % 90. != 0. && !matches!(item.layer.kind, Kind::Board { .. }) {
            // Projected corners can differ from their computed envelope by an
            // ulp. Test the actual point against the viewport and clipping path.
            let across_view = Span::new(self.settings.viewport, perpendicular(axis));
            let frame = item.bounds;
            for target in [
                item.world((0., 0.)),
                item.world((frame.width, 0.)),
                item.world((frame.width, frame.height)),
                item.world((0., frame.height)),
                frame.center(),
            ] {
                let (position, across) = coordinates(axis, target);
                if (position - point).abs() < self.limit
                    && across_view.contains(across)
                    && item.inside_clips(self.scene, target)
                {
                    offer(
                        position,
                        Span {
                            start: across,
                            end: across,
                        },
                    );
                }
            }
            return;
        }
        let along = Span::new(shown, axis);
        let cross = Span::new(shown, perpendicular(axis));
        for position in Span::new(extent, axis)
            .points()
            .into_iter()
            .filter(|&p| along.contains(p) && (p - point).abs() < self.limit)
        {
            let mut shown = cross.points().into_iter().filter(|&across| {
                item.inside_clips(self.scene, coordinates(axis, (position, across)))
            });
            if let Some(start) = shown.next() {
                let end = shown.next_back().unwrap_or(start);
                offer(position, Span { start, end });
            }
        }
    }

    fn grid_targets(
        &self,
        axis: Axis,
        motion: f32,
        across: f32,
        mut offer: impl FnMut(f32, f32, Source),
    ) {
        let Some(board) = self.frame.and_then(|id| self.scene.get(id)) else {
            return;
        };
        let Some(shown) = grid::visible(board, self.settings.viewport) else {
            return;
        };
        let cross = Span::new(shown, perpendicular(axis));
        let layer = Span::new(self.area, perpendicular(axis));
        if layer.end + across < cross.start || layer.start + across > cross.end {
            return;
        }
        let along = Span::new(shown, axis);
        for grid in board.layer.grids.iter().filter(|grid| grid.ink().is_some()) {
            let Some(pattern) = grid::Pattern::board(grid, axis, board.bounds, self.zoom) else {
                continue;
            };
            for point in Span::new(self.area, axis).points() {
                let center = point + motion;
                for (start, width) in pattern.marks(center - self.limit, center + self.limit) {
                    if along.contains(start) {
                        offer(point, start, Source::Grid);
                    }
                    if width > 0. && along.contains(start + width) {
                        offer(point, start + width, Source::Grid);
                    }
                }
            }
        }
    }

    fn nearest(&self, axis: Axis, motion: f32, across: f32) -> Option<Candidate> {
        let visible = Span::new(self.settings.viewport, axis);
        let mut best = None;
        let mut offer = |from: f32, position: f32, source: Source| {
            // Compute the final delta from the original point. Adding a correction
            // to a rounded pointer position would lose fractional guide coordinates.
            let offset = position - from;
            let shift = offset - motion;
            if shift.abs() < self.limit
                && (motion != 0. || shift == 0.)
                && visible.contains(position)
            {
                let found = Candidate {
                    position,
                    offset,
                    shift,
                    source,
                };
                best = Some(best.map_or(found, |old| found.prefer(old)));
            }
        };
        let points = Span::new(self.area, axis).points();
        for guide in self.settings.guides {
            if guide.axis != axis
                || guide
                    .board
                    .as_deref()
                    .is_some_and(|id| Some(id) != self.frame)
            {
                continue;
            }
            if let Some(position) = guide.coordinate(self.scene) {
                for point in points {
                    offer(point, position, Source::Guide);
                }
            }
        }
        if self.settings.grids {
            self.grid_targets(axis, motion, across, &mut offer);
        }
        if self.settings.objects {
            for point in points {
                for item in self.scene.intersecting(self.stripe(axis, point + motion)) {
                    self.targets(item, axis, point + motion, |position, cross| {
                        offer(point, position, Source::Shape(cross));
                    });
                }
            }
            if best.is_none_or(|hit| hit.shift != 0.)
                && let Some(spacing) = self.spacing(axis, motion, across)
            {
                best = Some(best.map_or(spacing, |old| spacing.prefer(old)));
            }
        }
        best
    }
}

impl Snapping<'_> {
    pub(super) fn translate(
        self,
        scene: &Scene,
        ids: &[String],
        delta: Vec2,
        zoom: f32,
        target: Option<&str>,
        copying: bool,
    ) -> (Vec2, Feedback) {
        let fallback = if self.pixels {
            vec2(delta.x.round(), delta.y.round())
        } else {
            delta
        };
        if delta == Vec2::ZERO || (!self.objects && !self.grids && self.guides.is_empty()) {
            return (fallback, [None; 2]);
        }
        let items = ids.iter().filter_map(|id| scene.get(id));
        let Some(mut area) = items.clone().map(Item::extent).reduce(Bounds::union) else {
            return (delta, [None; 2]);
        };
        let frame = target.map_or_else(
            || {
                items
                    .map(|item| enclosing_board(scene, item))
                    .reduce(|first, next| if first == next { first } else { None })
                    .flatten()
            },
            |id| scene.get(id).map(|item| item.layer.id.as_str()),
        );
        let selected = membership(if copying { &[] } else { ids });
        let search = Search {
            scene,
            settings: self,
            frame,
            selected: &selected,
            area,
            limit: 4. / zoom,
            zoom,
        };
        let x = search.nearest(Axis::X, delta.x, delta.y);
        let y = search.nearest(Axis::Y, delta.y, delta.x);
        let offset = vec2(
            x.map_or(fallback.x, |hit| hit.offset),
            y.map_or(fallback.y, |hit| hit.offset),
        );
        area.x += offset.x;
        area.y += offset.y;
        (
            offset,
            [
                x.map(|hit| hit.hint(Axis::X, area)),
                y.map(|hit| hit.hint(Axis::Y, area)),
            ],
        )
    }
}
