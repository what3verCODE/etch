//! Keep a short gesture's start and end on their own hit-test passes.
use eframe::egui::{Context, Event, PointerButton, RawInput};

#[derive(Default)]
pub struct PointerFrames {
    pending: Vec<Event>,
}

impl PointerFrames {
    pub fn prepare(&mut self, ctx: &Context, input: &mut RawInput) {
        if !self.pending.is_empty() {
            self.pending.append(&mut input.events);
            std::mem::swap(&mut self.pending, &mut input.events);
        }
        // egui resolves all hits of one pass at the last pointer position.
        // Leave an earlier press over its actual source. A move after a release
        // belongs to the next gesture, not to the current drop.
        let Some((index, pos, pressed)) =
            input
                .events
                .iter()
                .enumerate()
                .find_map(|(i, event)| match event {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary | PointerButton::Middle,
                        pressed,
                        ..
                    } => Some((i, *pos, *pressed)),
                    _ => None,
                })
        else {
            return;
        };
        let following = &input.events[index + 1..];
        if input.focused
            && following.iter().any(|e| match e {
                Event::PointerMoved(next) => *next != pos,
                Event::PointerButton { .. } => true,
                _ => false,
            })
        {
            self.pending = input.events.split_off(index + 1);
            ctx.request_repaint();
        }
        // A release can be the only event at its final position. The movement
        // gives widget drag detection a chance to disqualify an ordinary click.
        if !pressed
            && !matches!(input.events[..index].last(),Some(Event::PointerMoved(previous)) if *previous==pos)
        {
            input.events.insert(index, Event::PointerMoved(pos));
        }
    }
}
