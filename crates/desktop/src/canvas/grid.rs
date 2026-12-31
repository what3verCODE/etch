//! Arithmetic progressions shared by the canvas overlay and drag snapping.
//! Restrict a query to the viewport or a few points around a moving edge.
use etch_core::{
    document::{Axis, Bounds},
    grid::{Align, Bands, Grid},
    scene::Item,
};
use num_traits::ToPrimitive as _;

pub fn visible(item: &Item, view: Bounds) -> Option<Bounds> {
    if item.layer.grids.is_empty() || item.opacity <= 0. || item.transform.rotation % 360. != 0. {
        return None;
    }
    item.bounds.intersect(item.visible_bounds?)?.intersect(view)
}

/// Every mark is either a line (width zero) or a strip between two gutters.
#[derive(Clone, Copy)]
pub struct Pattern {
    start: f32,
    pitch: f32,
    width: f32,
    count: f32,
}

impl Pattern {
    fn bands(length: f32, bands: &Bands) -> Option<Self> {
        let available = bands.margin.mul_add(-2., length);
        let count = match bands.size {
            Some(count) => f32::from(count),
            None => ((available + bands.gutter) / (bands.item_length? + bands.gutter)).floor(),
        };
        if count < 1. {
            return None;
        }
        let gaps = count - 1.;
        let width = bands
            .item_length
            .unwrap_or_else(|| (-gaps).mul_add(bands.gutter, available) / count);
        if width <= 0. {
            return None;
        }
        let remainder = (-count).mul_add(width, length);
        let free = (-gaps).mul_add(bands.gutter, remainder);
        let start = match bands.align {
            Align::Left | Align::Stretch => bands.margin,
            Align::Center => free / 2.,
            Align::Right => free - bands.margin,
        };
        let gutter = if bands.align == Align::Stretch && gaps > 0. && bands.item_length.is_some() {
            bands.gutter.max((-count).mul_add(width, available) / gaps)
        } else {
            bands.gutter
        };
        if gutter == 0. {
            Some(Self {
                start,
                pitch: width,
                width: 0.,
                count: count + 1.,
            })
        } else {
            Some(Self {
                start,
                pitch: width + gutter,
                width,
                count,
            })
        }
    }

    pub fn board(grid: &Grid, axis: Axis, bounds: Bounds, zoom: f32) -> Option<Self> {
        let (origin, length) = match axis {
            Axis::X => (bounds.x, bounds.width),
            Axis::Y => (bounds.y, bounds.height),
        };
        let mut pattern = match (grid, axis) {
            (Grid::Square(square), _) => Self {
                start: square.size,
                pitch: square.size,
                width: 0.,
                count: (length / square.size).ceil() - 1.,
            },
            (Grid::Column(bands), Axis::X) | (Grid::Row(bands), Axis::Y) => {
                Self::bands(length, bands)?
            }
            _ => return None,
        };
        pattern.start += origin;
        // A denser pattern would be an almost solid fill at this zoom.
        (pattern.pitch * zoom >= 2. && pattern.count > 0.).then_some(pattern)
    }

    pub fn pixels(from: f32, to: f32) -> Self {
        Self {
            start: from.ceil(),
            pitch: 1.,
            width: 0.,
            count: to.floor() - from.ceil() + 1.,
        }
    }

    pub fn marks(self, from: f32, to: f32) -> impl Iterator<Item = (f32, f32)> {
        // Include one neighbor on either side to avoid losing boundary lines
        // through f32 cancellation, then check the actual coordinates.
        let first = ((from - self.start - self.width) / self.pitch)
            .floor()
            .max(0.);
        let end = (((to - self.start) / self.pitch).ceil() + 1.)
            .min(self.count)
            .max(0.);
        let indices = first.to_u32().unwrap_or(u32::MAX)..end.to_u32().unwrap_or(0);
        indices.filter_map(move |index| {
            let position = index.to_f32()?.mul_add(self.pitch, self.start);
            (position + self.width >= from && position <= to).then_some((position, self.width))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Axis, Bands, Bounds, Grid, Pattern};
    use etch_core::grid::{Align, Square};

    #[test]
    fn left_center_right_stretch_and_auto_fit_resolve_the_same_band_edges_for_both_axes() {
        let frame = Bounds::new(120., 40., 200., 200.);
        for (align, expected) in [
            (Align::Left, vec![10., 40., 70.]),
            (Align::Center, vec![60., 90., 120.]),
            (Align::Right, vec![110., 140., 170.]),
            (Align::Stretch, vec![10., 90., 170.]),
        ] {
            let settings = Bands {
                size: Some(3),
                align,
                item_length: Some(20.),
                margin: 10.,
                gutter: 10.,
                ..Bands::default()
            };
            for (grid, axis, origin) in [
                (Grid::Column(settings.clone()), Axis::X, 120.),
                (Grid::Row(settings), Axis::Y, 40.),
            ] {
                let pattern = Pattern::board(&grid, axis, frame, 0.875).expect("bands");
                let marks = pattern.marks(origin, origin + 200.).collect::<Vec<_>>();
                assert_eq!(
                    marks,
                    expected
                        .iter()
                        .map(|n| (n + origin, 20.))
                        .collect::<Vec<_>>()
                );
            }
        }
        let auto = Grid::Column(Bands {
            size: None,
            item_length: Some(30.),
            margin: 10.,
            gutter: 10.,
            align: Align::Right,
            ..Bands::default()
        });
        let marks = Pattern::board(&auto, Axis::X, frame, 1.).expect("auto");
        assert_eq!(
            marks.marks(0., 320.).collect::<Vec<_>>(),
            [(160., 30.), (200., 30.), (240., 30.), (280., 30.)]
        );
        assert_eq!(marks.marks(229.5, 238.).collect::<Vec<_>>(), [(200., 30.)]);
    }

    #[test]
    fn no_gutter_means_dividers_and_too_little_space_never_draws_inverted_bands() {
        let frame = Bounds::new(-100., -40., 50., 50.);
        let grid = Grid::Row(Bands {
            size: Some(4),
            margin: 5.,
            gutter: 0.,
            ..Bands::default()
        });
        let rows = Pattern::board(&grid, Axis::Y, frame, 0.5).expect("dividers");
        assert_eq!(
            rows.marks(-40., 10.).collect::<Vec<_>>(),
            [(-35., 0.), (-25., 0.), (-15., 0.), (-5., 0.), (5., 0.)]
        );
        assert!(Pattern::board(&grid, Axis::X, frame, 1.).is_none());
        let impossible = Grid::Row(Bands {
            size: Some(3),
            gutter: 30.,
            ..Bands::default()
        });
        assert!(Pattern::board(&impossible, Axis::Y, frame, 1.).is_none());
        let one = Grid::Column(Bands {
            size: Some(1),
            item_length: Some(30.),
            margin: 10.,
            ..Bands::default()
        });
        assert_eq!(
            Pattern::board(&one, Axis::X, frame, 1.)
                .expect("one strip")
                .marks(-100., -50.)
                .collect::<Vec<_>>(),
            [(-90., 30.)]
        );
    }

    #[test]
    fn the_visible_slice_of_a_million_unit_grid_stays_local_at_maximum_zoom() {
        let frame = Bounds::new(-110., -70., 1_000_000., 1_000_000.);
        let normal = Grid::Square(Square {
            size: 0.125,
            ..Square::default()
        });
        let slice = Pattern::board(&normal, Axis::X, frame, 64.).expect("visible");
        assert_eq!(slice.marks(999_800., 999_820.).count(), 161);
        assert!(Pattern::board(&normal, Axis::X, frame, 0.01).is_none());
        let tiny = Grid::Square(Square {
            size: 0.01,
            ..Square::default()
        });
        assert!(Pattern::board(&tiny, Axis::X, frame, 64.).is_none());
        assert_eq!(
            Pattern::pixels(-1.5, 1.8)
                .marks(-1.5, 1.8)
                .collect::<Vec<_>>(),
            [(-1., 0.), (0., 0.), (1., 0.)]
        );
    }
}
