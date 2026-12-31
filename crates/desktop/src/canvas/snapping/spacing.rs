use super::{Axis, Bounds, Candidate, Search, Source, Span, coordinates, perpendicular};

#[derive(Default)]
struct Neighbors {
    before: [Option<Span>; 2],
    after: [Option<Span>; 2],
}

impl Neighbors {
    fn insert(&mut self, current: Span, other: Span) {
        let (slots, backwards) = if other.end <= current.start {
            (&mut self.before, true)
        } else if other.start >= current.end {
            (&mut self.after, false)
        } else {
            return;
        };
        let key = |span: Span| {
            if backwards {
                (-span.end, -span.start)
            } else {
                (span.start, span.end)
            }
        };
        let mut next = other;
        for slot in slots {
            let Some(saved) = slot else {
                *slot = Some(next);
                return;
            };
            if key(next) < key(*saved) {
                std::mem::swap(saved, &mut next);
            }
        }
    }

    fn gaps(&self, width: f32, mut offer: impl FnMut(f32, [Span; 2])) {
        if let (Some(left), Some(right)) = (self.before[0], self.after[0]) {
            let gap = (right.start - left.end - width) / 2.;
            let start = left.end + gap;
            offer(
                start,
                [
                    Span {
                        start: left.end,
                        end: start,
                    },
                    Span {
                        start: start + width,
                        end: right.start,
                    },
                ],
            );
        }
        if let [Some(near), Some(far)] = self.before {
            let start = near.end + (near.start - far.end);
            offer(
                start,
                [
                    Span {
                        start: far.end,
                        end: near.start,
                    },
                    Span {
                        start: near.end,
                        end: start,
                    },
                ],
            );
        }
        if let [Some(near), Some(far)] = self.after {
            let end = near.start - (far.start - near.end);
            offer(
                end - width,
                [
                    Span {
                        start: end,
                        end: near.start,
                    },
                    Span {
                        start: near.end,
                        end: far.start,
                    },
                ],
            );
        }
    }
}

impl Search<'_> {
    pub(super) fn spacing(&self, axis: Axis, motion: f32, across: f32) -> Option<Candidate> {
        let view = self.settings.viewport;
        let cross = Span::new(self.area, perpendicular(axis)).points()[1] + across;
        if !Span::new(view, perpendicular(axis)).contains(cross) {
            return None;
        }
        // Query the row or column through the selection center. Only the two
        // closest visible neighbors on either side can define adjacent gaps.
        let row = match axis {
            Axis::X => Bounds::new(view.x, cross, view.width, 0.),
            Axis::Y => Bounds::new(cross, view.y, 0., view.height),
        };
        let initial = Span::new(self.area, axis);
        let moved = Span {
            start: initial.start + motion,
            end: initial.end + motion,
        };
        let mut neighbors = Neighbors::default();
        for item in self.scene.intersecting(row) {
            let Some((extent, shown)) = self.shown(item) else {
                continue;
            };
            let span = Span::new(extent, axis);
            let clipped = Span::new(shown, axis);
            if clipped.contains(span.start)
                && clipped.contains(span.end)
                && Span::new(shown, perpendicular(axis)).contains(cross)
                && item.inside_clips(self.scene, coordinates(axis, (span.start, cross)))
                && item.inside_clips(self.scene, coordinates(axis, (span.end, cross)))
            {
                neighbors.insert(moved, span);
            }
        }
        let mut best = None;
        neighbors.gaps(initial.end - initial.start, |position, gaps| {
            let offset = position - initial.start;
            let shift = offset - motion;
            if gaps[0].end > gaps[0].start
                && shift.abs() < self.limit
                && (motion != 0. || shift == 0.)
            {
                let found = Candidate {
                    position,
                    offset,
                    shift,
                    source: Source::Spacing(gaps),
                };
                best = Some(best.map_or(found, |old| found.prefer(old)));
            }
        });
        best
    }
}
