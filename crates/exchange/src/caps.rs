//! Interchange names shared by Penpot stroke ends and editable SVG tips.
use etch_core::stroke::Cap;

pub const fn name(cap: Cap) -> &'static str {
    match cap {
        Cap::Butt => "butt",
        Cap::Square => "square",
        Cap::Round => "round",
        Cap::LineArrow => "line-arrow",
        Cap::TriangleArrow => "triangle-arrow",
        Cap::CircleMarker => "circle-marker",
        Cap::SquareMarker => "square-marker",
        Cap::DiamondMarker => "diamond-marker",
    }
}

pub fn parse(value: &str) -> Option<Cap> {
    [
        Cap::Butt,
        Cap::Round,
        Cap::Square,
        Cap::LineArrow,
        Cap::TriangleArrow,
        Cap::CircleMarker,
        Cap::SquareMarker,
        Cap::DiamondMarker,
    ]
    .into_iter()
    .find(|&cap| name(cap) == value)
}
