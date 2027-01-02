use eframe::egui::{CursorIcon, Modifiers, Pos2, Rect, Vec2, vec2};
use etch_core::{document::Bounds, scene::Item, transform::Transform};

#[derive(Clone, Copy, PartialEq)]
pub struct Frame {
    pub bounds: Bounds,
    pub transform: Transform,
}

#[derive(Clone, Copy)]
pub enum Handle {
    Resize(Vec2),
    Rotate,
}

fn vector(transform: Transform, delta: Vec2) -> Vec2 {
    let (x, y) = transform.vector((delta.x, delta.y));
    vec2(x, y)
}

impl Handle {
    pub fn hit(rect: Rect, transform: Transform, pos: Pos2) -> Option<Self> {
        let local = vector(transform.inverse(), pos - rect.center());
        let distance = local.abs() - rect.size() * 0.5;
        let side = vec2(local.x.signum(), local.y.signum());
        // Small layers keep an interior for moving. The handles extend outwards.
        let shortest = rect.width().min(rect.height());
        let small = shortest < 25.;
        let inside = (shortest * 0.1).min(1.);
        if distance.length() <= 8. && (!small || distance.min_elem() >= -inside) {
            return Some(Self::Resize(side));
        }
        if distance.min_elem() >= 0. && distance.max_elem() < 20. {
            return Some(Self::Rotate);
        }
        let edge = |gap: f32| {
            if small {
                (-inside..=7.).contains(&gap)
            } else {
                gap.abs() <= 4.
            }
        };
        if edge(distance.x) && distance.y < 0. && rect.height() > 10. {
            return Some(Self::Resize(vec2(side.x, 0.)));
        }
        if edge(distance.y) && distance.x < 0. && rect.width() > 10. {
            return Some(Self::Resize(vec2(0., side.y)));
        }
        None
    }

    pub fn cursor(self, transform: Transform) -> CursorIcon {
        let Self::Resize(axis) = self else {
            return CursorIcon::Crosshair;
        };
        let direction = vector(transform, axis);
        let x = direction.x.abs();
        let y = direction.y.abs();
        let boundary = 1. + std::f32::consts::SQRT_2;
        if x > y * boundary {
            CursorIcon::ResizeHorizontal
        } else if y > x * boundary {
            CursorIcon::ResizeVertical
        } else if direction.x.is_sign_positive() == direction.y.is_sign_positive() {
            CursorIcon::ResizeNwSe
        } else {
            CursorIcon::ResizeNeSw
        }
    }
}

impl Frame {
    pub const fn world(item: &Item) -> Self {
        Self {
            bounds: item.bounds,
            transform: item.transform,
        }
    }

    pub fn local(item: &Item) -> Self {
        Self {
            bounds: item.layer.bounds,
            transform: item.layer.transform,
        }
    }

    pub fn child(self, local: Self) -> Self {
        let mut positioned = local.bounds;
        positioned.x += self.bounds.x;
        positioned.y += self.bounds.y;
        Self {
            bounds: self.transform.place(self.bounds, positioned),
            transform: self.transform.compose(local.transform),
        }
    }

    pub fn resized(self, axes: Vec2, delta: Vec2, keys: Modifiers, snap: bool) -> Self {
        let mut change = vector(self.transform.inverse(), delta) * axes;
        if change == Vec2::ZERO {
            return self;
        }
        if keys.alt {
            change *= 2.;
        }
        let original = vec2(self.bounds.width, self.bounds.height);
        let mut size = original + change;
        if snap {
            if axes.x != 0. {
                size.x = size.x.round();
            }
            if axes.y != 0. {
                size.y = size.y.round();
            }
        }
        if keys.shift {
            let ratio = size / original;
            let scale = if axes.x == 0. {
                ratio.y
            } else if axes.y == 0. {
                ratio.x
            } else {
                ratio.max_elem()
            };
            size = original * scale.max(1. / original.min_elem());
        } else {
            size = size.max(axes.abs());
        }
        let offset = if keys.alt {
            Vec2::ZERO
        } else {
            vector(self.transform, (size - original) * axes * 0.5)
        };
        let top_left = offset + (original - size) * 0.5;
        Self {
            bounds: Bounds::new(
                self.bounds.x + top_left.x,
                self.bounds.y + top_left.y,
                size.x,
                size.y,
            ),
            ..self
        }
    }
}

pub fn rotation(start: Vec2, current: Vec2, keys: Modifiers) -> f32 {
    if current.length_sq() < 1. || current == start {
        return 0.;
    }
    let angle = (current.angle() - start.angle()).to_degrees();
    let angle = (angle + 180.).rem_euclid(360.) - 180.;
    let step = if keys.command || keys.ctrl || keys.mac_cmd {
        45.
    } else if keys.shift {
        15.
    } else {
        return angle;
    };
    (angle / step + 0.000_001).floor() * step
}
