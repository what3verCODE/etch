use super::{Editor, Overlay, Phase, Player, Surface};
use eframe::egui::{Rect, Ui, Vec2, vec2};
use etch_core::prototype::{Animation, Direction, Easing, Effect, Way};
use kurbo::{CubicBez, ParamCurve as _};
use num_traits::ToPrimitive as _;

fn vector(direction: Direction, size: Vec2) -> Vec2 {
    match direction {
        Direction::Left => vec2(-size.x, 0.),
        Direction::Right => vec2(size.x, 0.),
        Direction::Up => vec2(0., -size.y),
        Direction::Down => vec2(0., size.y),
    }
}

pub(super) const fn reverse(mut animation: Animation) -> Animation {
    if let Effect::Slide { direction, .. } = &mut animation.effect {
        *direction = match direction {
            Direction::Left => Direction::Right,
            Direction::Right => Direction::Left,
            Direction::Up => Direction::Down,
            Direction::Down => Direction::Up,
        };
    }
    animation
}

impl Overlay {
    pub(super) fn animate(
        &self,
        ui: &Ui,
        now: f64,
        modal: &mut Surface<'_>,
        base: Rect,
    ) -> Option<bool> {
        let (animation, elapsed, closing) = match self.phase {
            Phase::Open(None) => return Some(true),
            Phase::Open(Some(animation)) => (animation, now - self.opened, false),
            Phase::Closing { animation, start } => (animation, now - start, true),
        };
        let Some(time) = progress(animation, elapsed) else {
            return (!closing).then_some(true);
        };
        ui.ctx().request_repaint();
        let fraction = if closing { time } else { 1. - time };
        if let Effect::Slide { direction, .. } = animation.effect {
            let frame = modal.rect;
            let offset = match (direction, closing) {
                (Direction::Left, true) | (Direction::Right, false) => {
                    vec2(base.left() - frame.right(), 0.)
                }
                (Direction::Right, true) | (Direction::Left, false) => {
                    vec2(base.right() - frame.left(), 0.)
                }
                (Direction::Up, true) | (Direction::Down, false) => {
                    vec2(0., base.top() - frame.bottom())
                }
                (Direction::Down, true) | (Direction::Up, false) => {
                    vec2(0., base.bottom() - frame.top())
                }
            };
            modal.translate(offset * fraction);
        } else {
            modal.opacity = 1. - fraction;
        }
        Some(false)
    }
}

fn progress(animation: Animation, elapsed: f64) -> Option<f32> {
    let time = (elapsed * 1000. / f64::from(animation.duration_ms)).to_f32()?;
    if time >= 1. {
        return None;
    }
    if time <= 0. {
        return Some(0.);
    }
    let (a, b) = match animation.easing {
        Easing::Linear => return Some(time),
        Easing::Ease => ((0.25, 0.1), (0.25, 1.)),
        Easing::EaseIn => ((0.42, 0.), (1., 1.)),
        Easing::EaseOut => ((0., 0.), (0.58, 1.)),
        Easing::EaseInOut => ((0.42, 0.), (0.58, 1.)),
    };
    // CSS easing maps elapsed time on the x axis to progress on the y axis.
    let curve = CubicBez::new((0., 0.), a, b, (1., 1.));
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..24 {
        let t = f64::midpoint(lo, hi);
        if curve.eval(t).x < f64::from(time) {
            lo = t;
        } else {
            hi = t;
        }
    }
    curve.eval(f64::midpoint(lo, hi)).y.to_f32()
}

impl Editor {
    pub(super) fn animate<'a>(
        &'a self,
        ui: &Ui,
        viewport: Rect,
        destination: &mut Surface<'a>,
        player: &Player,
        elapsed: f64,
    ) -> bool {
        let Some(animation) = player.animation else {
            return false;
        };
        let Some(time) = progress(animation, elapsed) else {
            return false;
        };
        let Some((id, offset)) = player.history.last() else {
            return false;
        };
        let Some(mut source) = self.preview_surface(id) else {
            return false;
        };
        source.zoom = player.scale.factor(viewport.size(), source.rect.size());
        source.layout(viewport, offset.y, offset.x);
        let size = source.rect.size().max(destination.rect.size());
        let viewport = viewport.intersect(source.rect.union(destination.rect));
        match animation.effect {
            Effect::Push { direction } => {
                let distance = vector(direction, size);
                source.translate(distance * time);
                destination.translate(distance * (time - 1.));
            }
            Effect::Slide {
                direction,
                way,
                offset_effect,
            } => {
                let (front, behind, fraction) = match way {
                    Way::In => (&mut *destination, &mut source, time - 1.),
                    Way::Out => (&mut source, &mut *destination, time),
                };
                let distance = vector(direction, (front.rect.size() + size) / 2.);
                front.translate(distance * fraction);
                if offset_effect {
                    let shift = if way == Way::In { time } else { time - 1. };
                    behind.translate(distance * (shift * 0.2));
                    behind.opacity = fraction.abs();
                }
                behind.show(self, ui, viewport, None, elapsed);
                front.show(self, ui, viewport, None, elapsed);
                return true;
            }
            Effect::Dissolve => {
                // The outgoing fade starts a third of the way through the transition.
                let delayed = elapsed.mul_add(1.5, -f64::from(animation.duration_ms) / 2000.);
                let fade = progress(animation, delayed).unwrap_or(1.);
                source.opacity = fade.mul_add(-2., 1.).max(0.);
                destination.opacity = (2. * time).min(1.);
            }
        }
        source.show(self, ui, viewport, None, elapsed);
        destination.show(self, ui, viewport, None, elapsed);
        true
    }
}
