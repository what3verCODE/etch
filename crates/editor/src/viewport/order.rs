use etch_core::{
    document::Kind,
    scene::{Item, Scene},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Whole,
    Body,
    Border,
}

pub fn inside<'a>(scene: &'a Scene, mut item: &'a Item, board: &Item) -> bool {
    while item.depth > board.depth {
        let Some(parent) = item.parent else {
            return false;
        };
        let ancestor = &scene.items[parent];
        if std::ptr::eq(ancestor, board) {
            return true;
        }
        item = ancestor;
    }
    false
}

/// Yield a board's border after its visible children. Some ancestors and even
/// entire subtrees can be culled, so depth alone cannot identify the next sibling.
pub fn paint_order<'a, T: Copy + 'a>(
    scene: &'a Scene,
    layers: impl Iterator<Item = (&'a Item, T)> + 'a,
) -> impl Iterator<Item = (&'a Item, T, Phase)> + 'a {
    let mut pending = Vec::<(&Item, T)>::new();
    let mut layers = layers.peekable();
    std::iter::from_fn(move || {
        if let Some(&(parent, data)) = pending.last()
            && layers
                .peek()
                .is_none_or(|(item, _)| !inside(scene, item, parent))
        {
            pending.pop();
            return Some((parent, data, Phase::Border));
        }
        let (item, data) = layers.next()?;
        let phase = if matches!(&item.layer.kind, Kind::Board { children } if !children.is_empty())
            && item.layer.has_stroke()
        {
            pending.push((item, data));
            Phase::Body
        } else {
            Phase::Whole
        };
        Some((item, data, phase))
    })
}
