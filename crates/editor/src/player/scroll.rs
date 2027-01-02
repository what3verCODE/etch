use super::Surface;
use eframe::egui::{Rect, Vec2, vec2};
use etch_core::{constraints::Vertical, document::Kind, scene::Item};
use std::collections::VecDeque;

impl Surface<'_> {
    pub(super) fn translate(&mut self, offset: Vec2) {
        self.rect = self.rect.translate(offset);
        self.pinned = self.pinned.translate(offset);
    }

    fn pin(&self, item: &Item) -> Option<Rect> {
        if !item.layer.scrolling.fixed
            || !matches!(
                self.scene.items[item.parent?].layer.kind,
                Kind::Board { .. }
            )
        {
            return None;
        }
        Some(if item.layer.constraints_v == Vertical::Bottom {
            self.pinned.translate(vec2(0., -self.overflow))
        } else {
            self.pinned
        })
    }

    pub(super) fn area_for(&self, item: &Item) -> Rect {
        let mut current = item;
        let mut area = self.rect;
        while current.depth > self.scene.items[self.index].depth {
            let Some(parent) = current.parent else {
                break;
            };
            area = self.pin(current).unwrap_or(area);
            current = &self.scene.items[parent];
        }
        area
    }

    // Fixed children are painted above the scrolling content, along with their
    // entire subtree. Picking uses the very same order and projected frames.
    pub(super) fn layers(&self) -> impl Iterator<Item = (usize, Rect, Option<usize>)> + '_ {
        let board = &self.scene.items[self.index];
        let mut layers = self
            .scene
            .items
            .iter()
            .enumerate()
            .skip(self.index)
            .take_while(|(z, item)| item.depth > board.depth || *z == self.index);
        let mut pinned = VecDeque::new();
        let mut root: Option<(Rect, usize, u16)> = None;
        std::iter::from_fn(move || {
            for (z, item) in layers.by_ref() {
                if z != self.index && root.is_none_or(|(_, _, depth)| item.depth <= depth) {
                    root = self.pin(item).map(|area| (area, z, item.depth));
                }
                if item.visible_bounds.is_none() {
                    continue;
                }
                if let Some((area, index, _)) = root {
                    pinned.push_back((z, area, Some(index)));
                } else {
                    return Some((z, self.rect, None));
                }
            }
            pinned.pop_front()
        })
    }
}
