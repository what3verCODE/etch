mod connections;
mod controls;
mod inspect;
mod link;
mod motion;
mod picking;
mod scroll;
mod temporary;

use crate::{
    Editor,
    style::{font, slot},
};
pub use connections::Connection;
use eframe::egui::{self, Align2, Color32, CursorIcon, Key, Pos2, Rect, Sense, Ui, Vec2, vec2};
use etch_core::{
    document::{Click, Page},
    prototype::{Animation, Interaction, Placement},
    scene::Scene,
};
use std::collections::HashSet;
use std::time::Duration;

#[derive(Default)]
pub struct Player {
    pub screen: String,
    history: Vec<(String, f32)>,
    overlays: Vec<Overlay>,
    hover: Option<Hover>,
    pressed: Click,
    temporary: temporary::Temporary,
    scroll: f32,
    start: Option<f64>,
    fired: HashSet<String>,
    animation: Option<Animation>,
    inspection: Option<inspect::Inspection>,
    link: Option<link::Preview>,
    prefix: Option<f64>,
}

#[derive(Clone)]
struct Overlay {
    serial: u64,
    target: String,
    placement: Placement,
    background: bool,
    close_outside: bool,
    opened: f64,
    phase: Phase,
    scroll: f32,
    fired: HashSet<String>,
}

#[derive(Clone, Copy)]
enum Phase {
    Open(Option<Animation>),
    Closing { start: f64, animation: Animation },
}

#[derive(Clone)]
struct Hover {
    id: String,
    enter: Click,
    leave: Click,
    over: Click,
    region: temporary::Region,
}

#[derive(Default)]
struct Events {
    click: Click,
    press: Click,
    hover: Option<Hover>,
    timer: Option<Timeout>,
    hit: Option<usize>,
}

struct Timeout {
    board: String,
    layer: String,
    action: Click,
}

struct Surface<'a> {
    scene: &'a Scene,
    page: usize,
    index: usize,
    rect: Rect,
    zoom: f32,
    opacity: f32,
    pinned: Rect,
    overflow: f32,
}

impl Player {
    fn new(id: &str) -> Self {
        Self {
            screen: id.into(),
            ..Self::default()
        }
    }

    fn close(&mut self, index: usize, animation: Option<Animation>, now: f64) {
        let overlay = &mut self.overlays[index];
        if matches!(overlay.phase, Phase::Closing { .. }) {
            return;
        }
        if let Some(animation) = animation {
            overlay.phase = Phase::Closing {
                start: now,
                animation,
            };
        } else {
            self.overlays.remove(index);
        }
    }

    fn transition(&mut self, screen: String, offset: f32, now: f64) {
        self.screen = screen;
        self.scroll = offset;
        self.overlays.clear();
        self.hover = None;
        self.pressed = Click::None;
        self.temporary = temporary::Temporary::default();
        self.start = Some(now);
        self.animation = None;
        self.fired.clear();
    }

    fn follow(&mut self, editor: &Editor, action: Click, now: f64) {
        match action {
            Click::None => (),
            Click::OpenUrl { url } => {
                self.link = Some(link::Preview::new(url, now));
                self.pressed = Click::None;
            }
            Click::Navigate {
                mut target,
                preserve_scroll,
                animation,
                ..
            } => {
                let Some(next) = editor.navigation_target(&target) else {
                    return;
                };
                if next != target {
                    next.clone_into(&mut target);
                }
                let changed = self.screen != target;
                if changed {
                    self.history
                        .push((std::mem::take(&mut self.screen), self.scroll));
                }
                self.transition(target, if preserve_scroll { self.scroll } else { 0. }, now);
                if changed {
                    self.animation = animation;
                }
            }
            Click::Back => {
                if let Some(top) = self.overlays.last() {
                    self.close(self.overlays.len() - 1, top.exit_animation(), now);
                } else {
                    while let Some((id, scroll)) = self.history.pop() {
                        if editor.navigation_target(&id) == Some(&id) {
                            self.transition(id, scroll, now);
                            break;
                        }
                    }
                }
            }
            Click::OpenOverlay {
                target,
                placement,
                background,
                close_outside,
                toggle,
                animation,
                ..
            } => {
                if target == self.screen || editor.preview_surface(&target).is_none() {
                    return;
                }
                if let Some(index) = self.overlays.iter().position(|o| o.target == target) {
                    if toggle {
                        self.close(index, animation.map(motion::reverse), now);
                    }
                    return;
                }
                self.overlays.push(Overlay {
                    serial: self.temporary.next(),
                    target,
                    placement,
                    background,
                    close_outside,
                    opened: now,
                    phase: Phase::Open(animation),
                    scroll: 0.,
                    fired: HashSet::new(),
                });
            }
            Click::CloseOverlay { target, animation } => {
                if let Some(index) = self
                    .overlays
                    .iter()
                    .rposition(|o| target.as_ref().is_none_or(|id| id == &o.target))
                {
                    self.close(index, animation, now);
                }
            }
        }
    }

    fn dispatch(&mut self, editor: &Editor, events: Events, clicked: bool, now: f64) {
        if clicked && !events.click.is_none() {
            self.follow(editor, events.click, now);
            return;
        }
        let current = self.hover.as_ref().map(|h| &h.id);
        let next = events.hover.as_ref().map(|h| &h.id);
        if current != next && self.change_hover(editor, events.hover, now) {
            return;
        }
        if let Some(timer) = events.timer {
            if timer.board == self.screen {
                self.fired.insert(timer.layer);
            } else if let Some(overlay) = self.overlays.iter_mut().find(|o| o.target == timer.board)
            {
                overlay.fired.insert(timer.layer);
            } else {
                return;
            }
            self.follow(editor, timer.action, now);
        }
    }
}

impl Overlay {
    fn exit_animation(&self) -> Option<Animation> {
        match self.phase {
            Phase::Open(animation) => animation.map(motion::reverse),
            Phase::Closing { .. } => None,
        }
    }

    fn at(&self, base: &Surface<'_>, viewport: Rect, size: Vec2) -> Rect {
        let frame = if matches!(self.placement, Placement::Manual { .. }) {
            base.rect
        } else {
            base.rect.intersect(viewport)
        };
        let leftover = frame.size() - size;
        let delta = match self.placement {
            Placement::Manual { x, y } => vec2(x, y) * base.zoom,
            Placement::Center => leftover / 2.,
            Placement::TopLeft => Vec2::ZERO,
            Placement::TopCenter => vec2(leftover.x / 2., 0.),
            Placement::TopRight => vec2(leftover.x, 0.),
            Placement::BottomLeft => vec2(0., leftover.y),
            Placement::BottomCenter => vec2(leftover.x / 2., leftover.y),
            Placement::BottomRight => leftover,
        };
        let mut origin = frame.min + delta;
        if size.y > viewport.height() {
            origin.y = viewport.top();
        }
        Rect::from_min_size(origin, size)
    }
}

impl Events {
    fn cover(&mut self, mut top: Self, overlay: &Overlay, inside: bool, hovered: Option<&str>) {
        let close_self = |action: &mut Click| {
            if let Click::CloseOverlay { target, .. } = action
                && target.is_none()
            {
                *target = Some(overlay.target.clone());
            }
        };
        close_self(&mut top.click);
        close_self(&mut top.press);
        if let Some(hover) = &mut top.hover {
            close_self(&mut hover.enter);
            close_self(&mut hover.leave);
            close_self(&mut hover.over);
        }
        if let Some(timeout) = &mut top.timer {
            close_self(&mut timeout.action);
        }
        if inside {
            self.click = top.click;
            self.press = top.press;
        } else if overlay.close_outside {
            self.press = Click::None;
            self.click = Click::CloseOverlay {
                target: Some(overlay.target.clone()),
                animation: overlay.exit_animation(),
            };
        } else if overlay.background {
            self.click = Click::None;
            self.press = Click::None;
        }
        // An overlay on top of its own trigger must not repeatedly leave and re-enter it.
        let trigger = self.hover.as_ref().is_some_and(|h| {
            Some(h.id.as_str()) == hovered
                && matches!(&h.over,Click::OpenOverlay{target,..} if target == &overlay.target)
        });
        if !trigger
            && (top.hover.is_some()
                || ((inside || overlay.background || overlay.close_outside)
                    && self.hover.as_ref().map(|h| h.id.as_str()) != hovered))
        {
            self.hover = top.hover;
        }
        if top.timer.is_some() {
            self.timer = top.timer;
        }
    }
}

impl Surface<'_> {
    fn paging(&self, ui: &mut Ui, area: Rect, page: &Page) -> Click {
        let visible = |item: &&etch_core::scene::Item| item.viewer_screen(page);
        let previous = self.scene.items[..self.index].iter().rev().find(visible);
        let next = self.scene.items[self.index + 1..].iter().find(visible);
        let step = ui.input(|input| {
            if input.modifiers.command || input.modifiers.alt || input.modifiers.ctrl {
                return None;
            }
            if input.key_pressed(Key::Space) || input.key_pressed(Key::Enter) {
                return Some(!input.modifiers.shift);
            }
            if [Key::ArrowRight, Key::ArrowDown, Key::PageDown]
                .iter()
                .any(|k| input.key_pressed(*k))
            {
                return Some(true);
            }
            [Key::ArrowLeft, Key::ArrowUp, Key::PageUp]
                .iter()
                .any(|k| input.key_pressed(*k))
                .then_some(false)
        });
        for (target, forward, right, label) in [
            (previous, false, 321., "← Пред."),
            (next, true, 235., "След. →"),
        ] {
            let Some(target) = target else {
                continue;
            };
            let rect = slot(area, area.width() - right, 10., 80., 32.);
            if ui.put(rect, egui::Button::new(label)).clicked() || step == Some(forward) {
                return Click::Navigate {
                    target: target.layer.id.clone(),
                    page: None,
                    preserve_scroll: false,
                    animation: None,
                };
            }
        }
        Click::None
    }

    fn layout(&mut self, viewport: Rect, scroll: f32) -> f32 {
        let bounds = self.scene.items[self.index].bounds;
        self.zoom = ((viewport.width() - 32.) / bounds.width).clamp(0.001, 1.);
        let size = vec2(bounds.width, bounds.height) * self.zoom;
        let extent = (size.y - viewport.height()).max(0.);
        let offset = scroll.clamp(0., extent);
        self.overflow = extent;
        self.pinned = Rect::from_center_size(viewport.center() + vec2(0., extent / 2.), size);
        self.rect = self.pinned.translate(vec2(0., -offset));
        offset
    }

    fn show(
        &self,
        editor: &Editor,
        ui: &Ui,
        viewport: Rect,
        fired: Option<&HashSet<String>>,
        elapsed: f64,
    ) -> Events {
        let board = &self.scene.items[self.index];
        let canvas = self.canvas();
        let clip = self.rect.intersect(viewport);
        let pointer = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|p| clip.contains(*p));
        let mut paint = ui.painter().with_clip_rect(clip);
        paint.multiply_opacity(self.opacity);
        let mut events = Events::default();
        let mut targets = picking::Targets::default();
        let layers = self.layers().map(|meta| (&self.scene.items[meta.0], meta));
        for (item, (index, area, pinned), phase) in crate::viewport::paint_order(self.scene, layers)
        {
            editor.paint_layer(&canvas, &paint, area, self.scene, item, phase);
            let layer = &item.layer;
            if pointer
                .is_some_and(|p| picking::painted(self.scene, item, phase, canvas.world(area, p)))
            {
                events.hit = Some(index);
                if fired.is_some() {
                    targets.touch(index, layer, pinned, phase);
                }
            }
            if phase == crate::viewport::Phase::Border {
                continue;
            }
            let Some(fired) = fired else { continue };
            for event in &layer.interactions {
                if let Interaction::AfterDelay { delay_ms, action } = event
                    && !fired.contains(&layer.id)
                {
                    let wait = f64::from(*delay_ms) / 1000. - elapsed;
                    if wait > 0. {
                        ui.ctx()
                            .request_repaint_after(Duration::from_secs_f64(wait));
                    } else if events.timer.is_none() {
                        events.timer = Some(Timeout {
                            board: board.layer.id.clone(),
                            layer: layer.id.clone(),
                            action: action.clone(),
                        });
                    }
                }
            }
        }
        if fired.is_some() {
            targets.apply(self, &mut events, clip, canvas.camera);
        }
        events
    }
}

fn first_screen<'a>(page: &Page, scene: &'a Scene) -> Option<&'a str> {
    scene
        .items
        .iter()
        .find(|item| item.viewer_screen(page))
        .map(|item| item.layer.id.as_str())
}

fn start_screen<'a>(page: &Page, scene: &'a Scene) -> Option<&'a str> {
    page.flows
        .iter()
        .filter_map(|flow| scene.get(&flow.start))
        .find(|item| item.viewer_screen(page))
        .map(|item| item.layer.id.as_str())
        .or_else(|| first_screen(page, scene))
}

impl Editor {
    // Imported or remote links can still point at an excluded board. Penpot's
    // normal navigation falls back to the first listed screen of the destination page.
    fn navigation_target(&self, id: &str) -> Option<&str> {
        let (page, scene, item) = self.view.scenes.iter().enumerate().find_map(|(i, scene)| {
            Some((&self.view.state.document.pages[i], scene, scene.get(id)?))
        })?;
        if item.viewer_screen(page) {
            Some(&item.layer.id)
        } else {
            first_screen(page, scene)
        }
    }

    pub(super) fn spectate(&mut self, ui: &mut Ui) {
        if self.player.is_none() {
            let pages = &self.view.state.document.pages;
            let start = pages.iter().enumerate().find_map(|(page, data)| {
                let id = start_screen(data, &self.view.scenes[page])?;
                Some((page, Player::new(id)))
            });
            let Some((page, player)) = start else {
                ui.centered_and_justified(|ui| ui.label("Нет доступных досок для просмотра"));
                return;
            };
            if self.page != page {
                self.go_to(&pages[page].id.clone());
            }
            self.player = Some(player);
        }
        self.playback(ui);
    }

    pub(super) fn play(&mut self, page: &Page, scene: &Scene) {
        let selected = self
            .selected(scene)
            .and_then(|mut item| {
                while !item.viewer_screen(page) {
                    item = &scene.items[item.parent?];
                }
                Some(item.layer.id.as_str())
            })
            .or_else(|| start_screen(page, scene));
        if let Some(id) = selected {
            self.start_flow(id);
        } else {
            self.flash("Добавь на страницу видимую доску");
        }
    }

    fn start_flow(&mut self, id: &str) {
        self.connection = None;
        self.canvas.gesture = None;
        self.player = Some(Player::new(id));
    }

    fn flow_menu(&self, ui: &mut Ui, player: &mut Player) {
        let page = &self.view.state.document.pages[self.page];
        let flows = page.flows.iter().filter(|flow| {
            self.view.scenes[self.page]
                .get(&flow.start)
                .is_some_and(|item| item.viewer_screen(page))
        });
        if flows.clone().next().is_none() {
            return;
        }
        let start = player.history.first().map_or(&player.screen, |(id, _)| id);
        let current = flows.clone().find(|f| &f.start == start);
        let label = current.map_or("Потоки", |f| &f.name);
        let bounds = slot(ui.max_rect(), 138., 10., 190., 32.);
        let mut menu = crate::section(ui, bounds, "flows");
        menu.spacing_mut().interact_size.y = bounds.height();
        egui::ComboBox::from_id_salt("start")
            .width(bounds.width())
            .truncate()
            .selected_text(label)
            .show_ui(&mut menu, |ui| {
                for flow in flows {
                    let choice = egui::Button::selectable(current == Some(flow), &flow.name);
                    if ui.add(choice).clicked() {
                        *player = Player::new(&flow.start);
                    }
                }
            });
    }

    fn preview_surface(&self, id: &str) -> Option<Surface<'_>> {
        let (page, scene, index) = self
            .view
            .scenes
            .iter()
            .enumerate()
            .find_map(|(page, scene)| Some((page, scene, scene.index_of(id)?)))?;
        let board = &scene.items[index];
        if !board.viewer_surface() {
            return None;
        }
        let size = vec2(board.bounds.width, board.bounds.height);
        Some(Surface {
            scene,
            page,
            index,
            rect: Rect::from_min_size(Pos2::ZERO, size),
            zoom: 1.,
            opacity: 1.,
            pinned: Rect::from_min_size(Pos2::ZERO, size),
            overflow: 0.,
        })
    }

    fn scroll_preview(
        &self,
        player: &mut Player,
        base: &mut Surface<'_>,
        viewport: Rect,
        pointer: Pos2,
        wheel: f32,
    ) {
        for overlay in player.overlays.iter_mut().rev() {
            let Some(modal) = self.preview_surface(&overlay.target) else {
                continue;
            };
            let size = modal.rect.size() * base.zoom;
            if overlay.background
                || overlay.close_outside
                || overlay.at(base, viewport, size).contains(pointer)
            {
                overlay.scroll =
                    (overlay.scroll - wheel).clamp(0., (size.y - viewport.height()).max(0.));
                return;
            }
        }
        player.scroll = base.layout(viewport, player.scroll - wheel);
    }

    fn viewer_header(
        &self,
        ui: &mut Ui,
        player: &Player,
        base: &Surface<'_>,
        menu_open: bool,
    ) -> Option<Click> {
        let area = ui.max_rect();
        let title = slot(area, 334., 0., area.width() - 784., 52.);
        ui.painter().with_clip_rect(title).text(
            title.center(),
            Align2::CENTER_CENTER,
            &base.scene.items[base.index].layer.name,
            font(14., true),
            self.colors.text,
        );
        let escape = !menu_open && ui.input(|i| i.key_pressed(Key::Escape));
        let back = ui
            .put(
                slot(area, 14., 10., 112., 32.),
                egui::Button::new("←  Назад"),
            )
            .clicked()
            || (!menu_open && ui.input(|i| i.key_pressed(Key::Backspace)))
            || (escape && !player.overlays.is_empty());
        if self.actor.can_inspect()
            && (ui
                .put(
                    slot(area, area.width() - 142., 10., 130., 32.),
                    egui::Button::new("Закрыть    Esc"),
                )
                .clicked()
                || (escape && player.overlays.is_empty()))
        {
            return None;
        }
        let step = base.paging(ui, area, &self.view.state.document.pages[base.page]);
        Some(if back {
            Click::Back
        } else if menu_open {
            Click::None
        } else {
            step
        })
    }

    pub(super) fn playback(&mut self, ui: &mut Ui) {
        let Some(mut player) = self.player.take() else {
            return;
        };
        let Some(current) = self.navigation_target(&player.screen) else {
            self.flash("Доска недоступна");
            ui.ctx().request_repaint();
            return;
        };
        if current != player.screen {
            player = Player::new(current);
        }
        let area = ui.max_rect();
        let now = ui.input(|input| input.time);
        player.synchronize_pointer(ui, self.view.state.revision, now);
        let menu_open = egui::Popup::is_any_open(ui.ctx());
        let inspecting = player.inspection.is_some();
        if player.link.is_none() {
            self.flow_menu(ui, &mut player);
        }
        if player.link.is_none() && self.actor.can_inspect() {
            if inspecting && player.inspection.is_none() {
                player.pause(now, None);
            }
            if matches!(
                self.dialog,
                Some(crate::files::Dialog::Waiting { preview: false, .. })
            ) {
                self.files(ui.ctx());
            }
            player.mode_button(ui, now);
        }
        let screen = if player.inspection.is_some() {
            player.inspected_screen()
        } else {
            &player.screen
        };
        let Some(mut base) = self.preview_surface(screen) else {
            self.flash("Доска недоступна");
            ui.ctx().request_repaint();
            return;
        };
        let viewport = slot(area, 0., 52., area.width(), area.height() - 52.);
        ui.painter().rect_filled(viewport, 0, self.colors.well);
        if let Some(opened) = player.link.as_ref().map(|link| link.opened) {
            self.interact(ui, viewport, &mut player, &mut base, Click::None, opened);
            player.show_link(ui, self.actor.can_inspect(), now);
            self.player = Some(player);
            return;
        }
        let Some(command) = self.viewer_header(ui, &player, &base, menu_open) else {
            return;
        };
        if let Some(state) = &mut player.inspection {
            if command.is_none() {
                match self.handoff(ui, viewport, &mut base, state) {
                    Some(inspect::Result::Message(message)) => self.flash(message),
                    Some(inspect::Result::Svg(page, id)) => self.copy_svg(ui.ctx(), page, vec![id]),
                    None => (),
                }
            } else {
                player.resume(now);
                if command != Click::Back || player.overlays.pop().is_none() {
                    player.follow(self, command, now);
                }
                player.pause(now, None);
                ui.ctx().request_repaint();
            }
        } else {
            self.interact(ui, viewport, &mut player, &mut base, command, now);
        }
        self.player = Some(player);
    }

    fn interact<'a>(
        &'a self,
        ui: &Ui,
        viewport: Rect,
        player: &mut Player,
        base: &mut Surface<'a>,
        command: Click,
        now: f64,
    ) {
        let response = ui.interact(viewport, ui.scope_id().with("preview"), Sense::click());
        player.scroll = base.layout(viewport, player.scroll);
        let wheel = ui.input(|i| i.smooth_scroll_delta.y);
        if wheel != 0.
            && player.link.is_none()
            && player.animation.is_none()
            && let Some(pointer) = response.hover_pos()
        {
            self.scroll_preview(player, base, viewport, pointer, wheel);
        }
        let elapsed = now - *player.start.get_or_insert(now);
        if command.is_none() && self.animate(ui, viewport, base, player, elapsed) {
            ui.ctx().request_repaint();
            return;
        }
        player.animation = None;
        let mut events = base.show(self, ui, viewport, Some(&player.fired), elapsed);
        let pointer = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|p| viewport.contains(*p));
        let hovered = player.hover.as_ref().map(|h| h.id.as_str());
        player.overlays.retain_mut(|overlay| {
            let Some(mut modal) = self.preview_surface(&overlay.target) else {
                return false;
            };
            modal.zoom = base.zoom;
            let size = modal.rect.size() * modal.zoom;
            modal.overflow = (size.y - viewport.height()).max(0.);
            overlay.scroll = overlay.scroll.min(modal.overflow);
            modal.pinned = overlay.at(base, viewport, size);
            modal.rect = modal.pinned.translate(vec2(0., -overlay.scroll));
            let clip = viewport.intersect(base.rect.union(modal.rect));
            let Some(interactive) = overlay.animate(ui, now, &mut modal, base.rect) else {
                return false;
            };
            if overlay.background {
                ui.painter()
                    .rect_filled(viewport, 0, Color32::from_black_alpha(140));
            }
            let inside = pointer.is_some_and(|p| clip.contains(p) && modal.rect.contains(p));
            let fired = interactive.then_some(&overlay.fired);
            let top = modal.show(self, ui, clip, fired, now - overlay.opened);
            events.cover(top, overlay, inside, hovered);
            true
        });
        if player.link.is_some() || !ui.input(|i| i.focused) {
            return;
        }
        if (!events.click.is_none() || !events.press.is_none()) && response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if command.is_none() && player.press_triggered(self, ui, &response, &mut events, now) {
            ui.ctx().request_repaint();
            return;
        }
        let clicked = response.clicked() && std::mem::take(&mut player.pressed) == events.click;
        let changed = !command.is_none()
            || clicked
            || events.timer.is_some()
            || player.hover.as_ref().map(|h| &h.id) != events.hover.as_ref().map(|h| &h.id);
        if command.is_none() {
            player.dispatch(self, events, clicked, now);
        } else {
            player.follow(self, command, now);
        }
        if changed {
            ui.ctx().request_repaint();
        }
    }
}
