use super::composite::corners;
use crate::{Command, Editor, style::font};
use eframe::egui::{
    self, Color32 as Color, Painter, Pos2, Rect, Response, Shape, Stroke, Ui, vec2,
};
use etch_core::{
    document::Page,
    protocol::{Participant, Pointer, ProjectLocation},
    scene::Scene,
};

#[derive(Default)]
pub struct Presence {
    sent: Option<Pointer>,
    position: Option<(f32, f32)>,
    peers: Vec<Participant>,
}

impl Presence {
    fn on_page(&self, document: &str, page: &str) -> bool {
        self.sent
            .as_ref()
            .is_some_and(|p| p.document == document && p.page == page)
    }

    pub fn update(&mut self, document: &str, page: &str, peers: Vec<Participant>) {
        if self.on_page(document, page) {
            self.peers = peers;
        }
    }
}

impl Editor {
    fn sharing_canvas(&self) -> bool {
        matches!(self.location, ProjectLocation::Named(_))
            && self.actor.can_inspect()
            && self.offline.is_none()
            && self.player.is_none()
            && self.versions.preview.is_none()
            && !self.view.catalog_only
    }

    pub(crate) fn suspend_presence(&mut self) {
        if !self.sharing_canvas() && self.presence.sent.is_some() {
            self.presence = Presence::default();
            self.send(Command::Presence(None));
        }
    }

    pub(crate) fn track_presence(&mut self) {
        if !self.sharing_canvas() {
            self.suspend_presence();
            return;
        }
        let document = &self.view.state.document;
        let page = &document.pages[self.page].id;
        if !self.presence.on_page(&document.id, page) {
            self.presence.peers.clear();
        } else if self
            .presence
            .sent
            .as_ref()
            .is_some_and(|p| p.position == self.presence.position)
        {
            return;
        }
        let pointer = Pointer {
            document: document.id.clone(),
            page: page.clone(),
            position: self.presence.position,
        };
        self.presence.sent = Some(pointer.clone());
        self.send(Command::Presence(Some(pointer)));
    }

    pub(super) fn show_participants(
        &mut self,
        ui: &Ui,
        page: &Page,
        response: &Response,
        toolbar: Rect,
    ) {
        if !self.sharing_canvas() {
            return;
        }
        let area = ui.max_rect();
        let mut canvas = area;
        if self.preferences.panels && self.preferences.rulers {
            canvas.min += vec2(20., 20.);
        }
        let inside =
            |pos| canvas.contains(pos) && (!self.preferences.panels || !toolbar.contains(pos));
        self.presence.position = response
            .hover_pos()
            .filter(|pos| inside(*pos))
            .filter(|_| self.dialog.is_none() && self.documents.is_none())
            .map(|pos| self.canvas.world(area, pos))
            .filter(|(x, y)| x.abs() <= 10_000_000. && y.abs() <= 10_000_000.);
        if !self
            .presence
            .on_page(&self.view.state.document.id, &page.id)
            || self.presence.peers.is_empty()
        {
            return;
        }
        let painter = ui.painter().with_clip_rect(canvas);
        let camera = self.canvas.camera;
        for peer in &self.presence.peers {
            if let Some((x, y)) = peer.position {
                let tip = area.min + vec2(x - camera.x, y - camera.y) * camera.zoom;
                if inside(tip) {
                    let color = participant_color(peer.session);
                    painter.add(Shape::convex_polygon(
                        vec![tip, tip + vec2(5., 18.), tip + vec2(15., 12.)],
                        color,
                        Stroke::new(1.2, Color::WHITE),
                    ));
                    tag(&painter, tip + vec2(12., 15.), &peer.name, color, false);
                }
            }
        }
        let mut row = canvas.right_top() + vec2(-10., 9.);
        if self.preferences.panels && toolbar.right() + 180. > canvas.right() {
            row.y = row.y.max(toolbar.bottom() + 8.);
        }
        for (i, peer) in self.presence.peers.iter().enumerate() {
            let extra = i == 4;
            let rect = if extra {
                tag(
                    &painter,
                    row,
                    &format!("+{}", self.presence.peers.len() - i),
                    Color::from_rgb(61, 71, 84),
                    true,
                )
            } else {
                tag(
                    &painter,
                    row,
                    &peer.name,
                    participant_color(peer.session),
                    true,
                )
            };
            ui.interact(
                rect,
                ui.scope_id().with(("participant", peer.session)),
                egui::Sense::hover(),
            )
            .on_hover_ui(|ui| {
                if extra {
                    for user in &self.presence.peers[i..] {
                        ui.label(&user.name);
                    }
                } else {
                    ui.label(&peer.name);
                }
            });
            if extra {
                break;
            }
            row.y = rect.bottom() + 4.;
        }
    }

    pub(super) fn participant_frames(&self, p: &Painter, area: Rect, page: &Page, scene: &Scene) {
        if !self.sharing_canvas()
            || !self
                .presence
                .on_page(&self.view.state.document.id, &page.id)
        {
            return;
        }
        for peer in &self.presence.peers {
            let color = participant_color(peer.session);
            for id in &peer.layers {
                let Some(item) = scene.get(id) else {
                    continue;
                };
                if item
                    .visible_bounds
                    .is_some_and(|b| self.canvas.screen(area, b).intersects(area))
                {
                    let points = corners(self.canvas.screen(area, item.bounds), item.transform);
                    p.add(Shape::closed_line(points.to_vec(), Stroke::new(1.8, color)));
                }
            }
        }
    }
}

const fn participant_color(id: u64) -> Color {
    const COLORS: [Color; 7] = [
        Color::from_rgb(119, 63, 193),
        Color::from_rgb(173, 46, 103),
        Color::from_rgb(0, 118, 102),
        Color::from_rgb(167, 76, 15),
        Color::from_rgb(59, 85, 180),
        Color::from_rgb(92, 113, 24),
        Color::from_rgb(158, 53, 48),
    ];
    COLORS[id.to_le_bytes()[0] as usize % COLORS.len()]
}

fn tag(p: &Painter, mut point: Pos2, name: &str, color: Color, right: bool) -> Rect {
    let text = p.layout_no_wrap(name.into(), font(11.5, true), Color::WHITE);
    let area = p.clip_rect();
    let size = vec2(
        (text.size().x + 16.).min(164.).min(area.width()),
        text.size().y + 8.,
    );
    if right {
        point.x -= size.x;
    }
    let origin = point.min(area.max - size).max(area.min);
    let rect = Rect::from_min_size(origin, size);
    p.rect_filled(rect, 5, color);
    p.with_clip_rect(rect.shrink(3.))
        .galley(origin + vec2(8., 4.), text, Color::WHITE);
    rect
}
