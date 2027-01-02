use super::Event;
use etch_core::protocol::{Participant, Pointer, Reply, Request, Selection};
use std::time::Duration;
use web_time::Instant;

#[derive(Default)]
pub(super) struct Presence {
    selection: Option<Selection>,
    pointer: Option<Pointer>,
    participants: Vec<Participant>,
    last: Option<Instant>,
    moved: bool,
}

impl Presence {
    pub(super) fn select(&mut self, selection: Selection) {
        if self
            .pointer
            .as_ref()
            .is_some_and(|p| p.document != selection.document || p.page != selection.page)
        {
            self.leave();
        }
        self.selection = Some(selection);
    }

    pub(super) fn point(&mut self, pointer: Pointer) {
        self.pointer = Some(pointer);
        self.moved = true;
    }

    pub(super) fn leave(&mut self) -> bool {
        self.last = None;
        self.moved = false;
        self.participants.clear();
        self.pointer.take().is_some()
    }

    pub(super) fn delay(&self, now: Instant) -> Option<Duration> {
        self.pointer.as_ref()?;
        let interval = if self.moved {
            Duration::from_millis(50)
        } else if self.participants.is_empty() {
            Duration::from_millis(500)
        } else {
            Duration::from_millis(100)
        };
        Some(self.last.map_or(Duration::ZERO, |last| {
            (last + interval).saturating_duration_since(now)
        }))
    }

    #[cfg_attr(not(target_arch = "wasm32"), maybe_async::must_be_sync)]
    pub(super) async fn poll(
        &mut self,
        now: Instant,
        #[cfg(not(target_arch = "wasm32"))] mut request: impl FnMut(Request) -> Result<Reply, String>,
        #[cfg(target_arch = "wasm32")] mut request: impl AsyncFnMut(Request) -> Result<Reply, String>,
    ) -> Result<Option<Event>, String> {
        let Some(pointer) = &self.pointer else {
            return Ok(None);
        };
        let pulse = || Request::Presence(Some(pointer.clone()));
        self.last = Some(now);
        self.moved = false;
        let mut reply = request(pulse()).await?;
        if matches!(reply, Reply::Presence(None)) {
            // Transparent transport reconnection opens a new server-side window.
            let Some(selection) = self.selection.as_ref().filter(|selection| {
                selection.document == pointer.document && selection.page == pointer.page
            }) else {
                return Ok(None);
            };
            let selected = request(Request::Select(selection.clone())).await?;
            if !matches!(selected, Reply::Selected) {
                return Err("Не удалось восстановить выделение".into());
            }
            reply = request(pulse()).await?;
        }
        let Reply::Presence(Some(peers)) = reply else {
            return Err("Не удалось получить активные окна".into());
        };
        if peers == self.participants {
            return Ok(None);
        }
        self.participants.clone_from(&peers);
        Ok(Some(Event::Participants {
            document: pointer.document.clone(),
            page: pointer.page.clone(),
            peers,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pointer(x: f32) -> Pointer {
        Pointer {
            document: "studio".into(),
            page: "sample".into(),
            position: Some((x, 20.)),
        }
    }

    fn selected() -> Selection {
        Selection {
            document: "studio".into(),
            page: "sample".into(),
            layers: vec!["a".into()],
        }
    }

    #[test]
    fn cursor_movements_coalesce_and_an_inactive_window_never_polls() {
        let now = Instant::now();
        let mut presence = Presence::default();
        presence.select(selected());
        assert_eq!(presence.delay(now), None);
        presence.point(pointer(1.));
        assert_eq!(presence.delay(now), Some(Duration::ZERO));
        assert!(
            presence
                .poll(now, |_| Ok(Reply::Presence(Some(Vec::new()))))
                .expect("join")
                .is_none()
        );
        assert_eq!(presence.delay(now), Some(Duration::from_millis(500)));
        for i in 2u8..=100 {
            presence.point(pointer(f32::from(i)));
        }
        let wait = Duration::from_millis(50);
        assert_eq!(presence.delay(now), Some(wait));
        let next = now + wait;
        assert_eq!(presence.delay(next), Some(Duration::ZERO));
        presence
            .poll(next, |request| {
                assert!(
                    matches!(request, Request::Presence(Some(current)) if current == pointer(100.))
                );
                Ok(Reply::Presence(Some(Vec::new())))
            })
            .expect("one cursor packet");
        assert!(presence.leave());
        assert!(!presence.leave());
        assert_eq!(presence.delay(next), None);
    }

    #[test]
    fn a_reconnected_socket_registers_the_selection_again_and_only_changed_peers_repaint() {
        let mut presence = Presence::default();
        presence.select(selected());
        presence.point(pointer(20.));
        let now = Instant::now();
        let peer = Participant {
            session: 8,
            name: "Катя".into(),
            position: None,
            layers: vec!["b".into()],
        };
        let mut calls = 0;
        let result = presence
            .poll(now, |request| {
                calls += 1;
                match (calls, request) {
                    (1, Request::Presence(Some(cursor))) if cursor == pointer(20.) => {
                        Ok(Reply::Presence(None))
                    }
                    (2, Request::Select(selection)) if selection == selected() => {
                        Ok(Reply::Selected)
                    }
                    (3, Request::Presence(Some(cursor))) if cursor == pointer(20.) => {
                        Ok(Reply::Presence(Some(vec![peer.clone()])))
                    }
                    _ => panic!("unexpected request during reconnect"),
                }
            })
            .expect("reconnect");
        assert!(
            matches!(result, Some(Event::Participants { document, page, peers }) if document == "studio" && page == "sample" && peers == [peer.clone()])
        );
        let same = presence
            .poll(now, |_| Ok(Reply::Presence(Some(vec![peer.clone()]))))
            .expect("unchanged");
        assert!(same.is_none());
        let gone = presence
            .poll(now, |_| Ok(Reply::Presence(Some(Vec::new()))))
            .expect("leave");
        assert!(matches!(gone, Some(Event::Participants { peers, .. }) if peers.is_empty()));
    }
}
