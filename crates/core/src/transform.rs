//! Local reflection followed by clockwise rotation about the layer center.
use crate::document::Bounds;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Transform {
    /// Clockwise degrees in the page's downward Y axis.
    pub rotation: f32,
    pub flip_x: bool,
    pub flip_y: bool,
}

impl Transform {
    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.rotation == 0. && !self.flip_x && !self.flip_y
    }

    #[must_use]
    pub fn compose(self, child: Self) -> Self {
        let angle = if self.flip_x == self.flip_y {
            child.rotation
        } else {
            -child.rotation
        };
        Self {
            rotation: (self.rotation + angle) % 360.,
            flip_x: self.flip_x ^ child.flip_x,
            flip_y: self.flip_y ^ child.flip_y,
        }
    }

    #[must_use]
    pub const fn inverse(self) -> Self {
        if self.flip_x == self.flip_y {
            Self {
                rotation: -self.rotation,
                ..self
            }
        } else {
            self
        }
    }

    fn direction(self) -> (f32, f32) {
        if self.rotation == 0. {
            return (0., 1.);
        }
        let (sin, cos) = self.rotation.to_radians().sin_cos();
        // Keep integral corners stable for quarter turns at large page coordinates.
        if self.rotation % 90. == 0. {
            (sin.round(), cos.round())
        } else {
            (sin, cos)
        }
    }

    #[must_use]
    pub fn vector(self, (dx, dy): (f32, f32)) -> (f32, f32) {
        let (sin, cos) = self.direction();
        let x = if self.flip_x { -dx } else { dx };
        let y = if self.flip_y { -dy } else { dy };
        (x.mul_add(cos, -y * sin), x.mul_add(sin, y * cos))
    }

    #[must_use]
    pub fn point(self, frame: Bounds, (x, y): (f32, f32)) -> (f32, f32) {
        if self.is_identity() {
            return (x, y);
        }
        let (cx, cy) = frame.center();
        let (dx, dy) = self.vector((x - cx, y - cy));
        (cx + dx, cy + dy)
    }

    /// Move the center of the unrotated box, retaining its local dimensions.
    #[must_use]
    pub fn place(self, parent: Bounds, mut child: Bounds) -> Bounds {
        if self.is_identity() {
            return child;
        }
        let (x, y) = self.point(parent, child.center());
        child.x = x - child.width / 2.;
        child.y = y - child.height / 2.;
        child
    }

    #[must_use]
    pub fn extent(self, frame: Bounds) -> Bounds {
        if self.rotation % 180. == 0. {
            return frame;
        }
        let (sin, cos) = self.direction();
        let (x, y) = frame.center();
        let width = frame.width.mul_add(cos.abs(), frame.height * sin.abs());
        let height = frame.height.mul_add(cos.abs(), frame.width * sin.abs());
        Bounds::new(x - width / 2., y - height / 2., width, height)
    }

    /// SVG affine matrix in page coordinates, including the center translation.
    #[must_use]
    pub fn matrix(self, frame: Bounds) -> [f32; 6] {
        let (xx, xy) = self.vector((1., 0.));
        let (yx, yy) = self.vector((0., 1.));
        let (tx, ty) = self.point(frame, (0., 0.));
        [xx, xy, yx, yy, tx, ty]
    }
}

impl Bounds {
    #[must_use]
    pub fn center(self) -> (f32, f32) {
        (self.x + self.width / 2., self.y + self.height / 2.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inverse_and_composition_preserve_the_pointer_on_both_axes() {
        let frame = Bounds::new(30., -70., 180., 530.);
        for rotation in [-120., -30., 0., 90., 135., 180., 270., 360.] {
            for (flip_x, flip_y) in [(true, true), (false, true), (true, false), (false, false)] {
                let parent = Transform {
                    rotation,
                    flip_x,
                    flip_y,
                };
                let local = Transform {
                    rotation: -23.,
                    flip_x: true,
                    flip_y: false,
                };
                let full = parent.compose(local);
                let point = (68., 287.);
                let direct = parent.point(frame, local.point(frame, point));
                let composed = full.point(frame, point);
                let restored = full.inverse().point(frame, composed);
                for (expected, actual) in [(direct, composed), (point, restored)] {
                    assert!((expected.0 - actual.0).abs() < 0.0001);
                    assert!((expected.1 - actual.1).abs() < 0.0001);
                }
            }
        }
    }
}
