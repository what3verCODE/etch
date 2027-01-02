mod connections;
mod controls;
mod inspect;
mod link;
mod motion;
mod picking;
mod scroll;
mod temporary;
mod zoom;

use crate::{Editor, style::slot};
pub use connections::Connection;
use eframe::egui::{self, Color32, CursorIcon, Key, Pos2, Rect, Sense, Ui, Vec2, vec2};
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
    history: Vec<(String, Vec2)>,
    overlays: Vec<Overlay>,
    hover: Option<Hover>,
    pressed: Vec<Click>,
    temporary: temporary::Temporary,
    scroll: f32,
    start: Option<f64>,
    fired: HashSet<String>,
    animation: Option<Animation>,
    inspection: Option<inspect::Inspection>,
    link: Option<link::Preview>,
    prefix: Option<f64>,
    scale: zoom::Scale,
    horizontal: f32,
    highlights: Highlights,
    flash_until: f64,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Highlights {
    #[default]
    OnClick,
    Always,
    Never,
}

#[derive(Clone)]
struct Overlay {
    serial: u64,
    target: String,
    placement: Placement,
    relative_to: Option<String>,
    background: bool,
    close_outside: bool,
    opened: f64,
    phase: Phase,
    scroll: f32,
    horizontal: f32,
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
    enter: Vec<Click>,
    leave: Vec<Click>,
    over: Vec<Click>,
    region: temporary::Region,
}

#[derive(Default)]
struct Events {
    click: Vec<Click>,
    press: Vec<Click>,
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
    highlight: bool,
}

impl Player {
    fn new(id: &str) -> Self {
        Self {
            screen: id.into(),
            ..Self::default()
        }
    }

    fn restart(&mut self, id: &str) {
        *self = Self {
            scale: self.scale,
            highlights: self.highlights,
            ..Self::new(id)
        };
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

    fn transition(&mut self, screen: String, offset: Vec2, now: f64) {
        self.screen = screen;
        self.horizontal = offset.x;
        self.flash_until = 0.;
        self.scroll = offset.y;
        self.overlays.clear();
        self.hover = None;
        self.pressed.clear();
        self.temporary = temporary::Temporary::default();
        self.start = Some(now);
        self.animation = None;
        self.fired.clear();
    }

    fn follow(&mut self, editor: &Editor, action: Click, now: f64) {
        match action {
            Click::None
            | Click::Navigate { target: None, .. }
            | Click::OpenOverlay { target: None, .. } => (),
            Click::OpenUrl { url } => {
                self.link = Some(link::Preview::new(url, now));
                self.pressed.clear();
            }
            Click::Navigate {
                target: Some(mut target),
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
                let offset = vec2(self.horizontal, self.scroll);
                if changed {
                    self.history
                        .push((std::mem::take(&mut self.screen), offset));
                }
                self.transition(
                    target,
                    if preserve_scroll { offset } else { Vec2::ZERO },
                    now,
                );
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
                target: Some(target),
                placement,
                relative_to,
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
                    relative_to,
                    background,
                    close_outside,
                    opened: now,
                    phase: Phase::Open(animation),
                    scroll: 0.,
                    horizontal: 0.,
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
        if clicked && !events.click.is_empty() {
            for action in events.click {
                self.follow(editor, action, now);
            }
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
        let board = &base.scene.items[base.index];
        let anchor = self
            .relative_to
            .as_deref()
            .and_then(|id| base.scene.get(id))
            .filter(|item| crate::viewport::inside(base.scene, item, board));
        let frame = anchor.map_or_else(
            || {
                if matches!(self.placement, Placement::Manual { .. }) {
                    base.rect
                } else {
                    base.rect.intersect(viewport)
                }
            },
            |item| {
                let origin = base.area_for(item).min
                    + vec2(
                        item.bounds.x - board.bounds.x,
                        item.bounds.y - board.bounds.y,
                    ) * base.zoom;
                Rect::from_min_size(
                    origin,
                    vec2(item.bounds.width, item.bounds.height) * base.zoom,
                )
            },
        );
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
        if size.x > viewport.width() {
            let limit = (size.x - viewport.width()) / 2.;
            origin.x = viewport.center().x - size.x / 2. + self.horizontal.clamp(-limit, limit);
        }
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
        for action in top.click.iter_mut().chain(&mut top.press) {
            close_self(action);
        }
        if let Some(hover) = &mut top.hover {
            for action in hover
                .enter
                .iter_mut()
                .chain(&mut hover.leave)
                .chain(&mut hover.over)
            {
                close_self(action);
            }
        }
        if let Some(timeout) = &mut top.timer {
            close_self(&mut timeout.action);
        }
        if inside {
            self.click = top.click;
            self.press = top.press;
        } else if overlay.close_outside {
            self.press.clear();
            self.click = vec![Click::CloseOverlay {
                target: Some(overlay.target.clone()),
                animation: overlay.exit_animation(),
            }];
        } else if overlay.background {
            self.click.clear();
            self.press.clear();
        }
        // An overlay on top of its own trigger must not repeatedly leave and re-enter it.
        let trigger = self.hover.as_ref().is_some_and(|h| {
            Some(h.id.as_str()) == hovered
                && h.over.iter().any(|a|matches!(a,Click::OpenOverlay{target:Some(target),..} if target == &overlay.target))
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
    fn boards(&self, ui: &mut Ui, page: &Page) -> Option<String> {
        let area = ui.max_rect();
        let start = 256. + flow_width(area);
        let width = (area.width() - start - 488.).clamp(82., 420.);
        let title = slot(
            area,
            (area.width() - width).mul_add(0.5, -18.).max(start),
            10.,
            width,
            32.,
        );
        let mut menu = crate::section(ui, title, "boards");
        menu.spacing_mut().interact_size.y = title.height();
        let mut chosen = None;
        let current = &self.scene.items[self.index].layer;
        egui::ComboBox::from_id_salt("board")
            .width(width)
            .truncate()
            .selected_text(&current.name)
            .show_ui(&mut menu, |ui| {
                for item in self
                    .scene
                    .items
                    .iter()
                    .filter(|item| item.viewer_screen(page))
                {
                    let is_current = item.layer.id == current.id;
                    if ui.selectable_label(is_current, &item.layer.name).clicked() {
                        if !is_current {
                            chosen = Some(item.layer.id.clone());
                        }
                        ui.close();
                    }
                }
            });
        chosen
    }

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
                    target: Some(target.layer.id.clone()),
                    page: None,
                    preserve_scroll: false,
                    animation: None,
                };
            }
        }
        Click::None
    }

    fn layout(&mut self, viewport: Rect, scroll: f32, horizontal: f32) -> f32 {
        let bounds = self.scene.items[self.index].bounds;
        let limit = (bounds.width.mul_add(self.zoom, -viewport.width()) / 2.).max(0.);
        let size = vec2(bounds.width, bounds.height) * self.zoom;
        let extent = (size.y - viewport.height()).max(0.);
        let offset = scroll.clamp(0., extent);
        self.overflow = extent;
        self.pinned = Rect::from_center_size(
            viewport.center() + vec2(horizontal.clamp(-limit, limit), extent / 2.),
            size,
        );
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
            // Таймеры работают и вне кадра. Для составных групп оставляем выступающее содержимое.
            if !item.layer.children().is_empty()
                || item
                    .visible_bounds
                    .is_some_and(|bounds| canvas.screen(area, bounds).intersects(clip))
            {
                editor.paint_layer(&canvas, &paint, area, self.scene, item, phase);
            }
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
            for (slot, event) in layer.interactions.iter().enumerate() {
                if let Interaction::AfterDelay { delay_ms, action } = event
                    && !fired.contains(&format!("{}:{slot}", layer.id))
                {
                    let wait = f64::from(*delay_ms) / 1000. - elapsed;
                    if wait > 0. {
                        ui.ctx()
                            .request_repaint_after(Duration::from_secs_f64(wait));
                    } else if events.timer.is_none() {
                        events.timer = Some(Timeout {
                            board: board.layer.id.clone(),
                            layer: format!("{}:{slot}", layer.id),
                            action: action.clone(),
                        });
                    }
                }
            }
        }
        if self.highlight {
            for (index, area, _) in self.layers() {
                let item = &self.scene.items[index];
                if (!item.layer.click.is_none()
                    || item
                        .layer
                        .interactions
                        .iter()
                        .any(|event| !matches!(event, Interaction::AfterDelay { .. })))
                    && let Some(bounds) = item.visible_bounds
                {
                    let rect = canvas.screen(area, item.bounds);
                    let corners = crate::viewport::composite::corners(rect, item.transform);
                    paint.with_clip_rect(canvas.screen(area, bounds)).add(
                        egui::Shape::convex_polygon(
                            corners.to_vec(),
                            crate::style::ACCENT.gamma_multiply(0.24),
                            egui::Stroke::new(1., crate::style::ACCENT),
                        ),
                    );
                }
            }
        }
        if fired.is_some() {
            targets.apply(self, &mut events, clip, canvas.camera);
        }
        events
    }
}

fn flow_width(area: Rect) -> f32 {
    (area.width() - 846.).clamp(94., 190.)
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
        let Some(surface) = self.preview_surface(&player.screen) else {
            return;
        };
        let pages = &self.view.state.document.pages;
        let page = &pages[surface.page];
        let flows = page.flows.iter().filter(|flow| {
            surface
                .scene
                .get(&flow.start)
                .is_some_and(|item| item.viewer_screen(page))
        });
        let start = player
            .history
            .iter()
            .rev()
            .take_while(|(id, _)| surface.scene.get(id).is_some())
            .last()
            .map_or(&player.screen, |(id, _)| id);
        let current = flows.clone().find(|f| &f.start == start);
        let label = current.map_or(&page.name, |f| &f.name);
        let bounds = slot(ui.max_rect(), 138., 10., flow_width(ui.max_rect()), 32.);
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
                        player.restart(&flow.start);
                        ui.close();
                    }
                }
                ui.separator();
                ui.weak("Страницы");
                for (other, scene) in pages.iter().zip(&self.view.scenes) {
                    if let Some(id) = start_screen(other, scene)
                        && ui
                            .selectable_label(other.id == page.id, &other.name)
                            .clicked()
                    {
                        player.restart(id);
                        ui.close();
                    }
                }
            });
    }

    fn preview_surface(&self, id: &str) -> Option<Surface<'_>> {
        Self::preview_in(&self.view, id)
    }

    fn preview_in<'a>(view: &'a crate::worker::View, id: &str) -> Option<Surface<'a>> {
        let (page, scene, index) = view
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
            highlight: false,
        })
    }

    fn scroll_preview(
        &self,
        player: &mut Player,
        base: &mut Surface<'_>,
        viewport: Rect,
        pointer: Pos2,
        wheel: Vec2,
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
                let limit = ((size.x - viewport.width()) / 2.).max(0.);
                overlay.horizontal = (overlay.horizontal + wheel.x).clamp(-limit, limit);
                overlay.scroll =
                    (overlay.scroll - wheel.y).clamp(0., (size.y - viewport.height()).max(0.));
                return;
            }
        }
        let limit = ((base.rect.width() - viewport.width()) / 2.).max(0.);
        player.horizontal = (player.horizontal + wheel.x).clamp(-limit, limit);
        player.scroll = base.layout(viewport, player.scroll - wheel.y, player.horizontal);
    }

    fn viewer_header(
        &self,
        ui: &mut Ui,
        player: &Player,
        base: &Surface<'_>,
        menu_open: bool,
    ) -> Option<Click> {
        let area = ui.max_rect();
        let page = &self.view.state.document.pages[base.page];
        let chosen = base.boards(ui, page);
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
        let step = base.paging(ui, area, page);
        Some(if back {
            Click::Back
        } else if let Some(target) = chosen {
            Click::Navigate {
                target: Some(target),
                page: None,
                preserve_scroll: false,
                animation: None,
            }
        } else if menu_open {
            Click::None
        } else {
            step
        })
    }

    fn viewer_shortcuts(&mut self, ui: &Ui) {
        let (fullscreen, theme) = ui.input(|i| {
            let mods = i.modifiers;
            let toggle = (mods == egui::Modifiers::SHIFT && i.key_pressed(Key::F))
                || (mods == egui::Modifiers::ALT && i.key_pressed(Key::Enter));
            (
                (i.focused && toggle).then(|| !i.viewport().fullscreen.unwrap_or(false)),
                i.focused && mods == egui::Modifiers::ALT && i.key_pressed(Key::M),
            )
        });
        if let Some(full) = fullscreen {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(full));
        }
        if theme {
            self.toggle_theme(ui.ctx());
        }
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
            player.restart(current);
        }
        let area = ui.max_rect();
        let now = ui.input(|input| input.time);
        player.synchronize_pointer(ui, self.view.state.revision, now);
        let menu_open = egui::Popup::is_any_open(ui.ctx()) || ui.ctx().egui_wants_keyboard_input();
        let mode = player.mode();
        if player.link.is_none() {
            if !menu_open {
                self.viewer_shortcuts(ui);
            }
            self.flow_menu(ui, &mut player);
        }
        if player.link.is_none() && self.actor.can_inspect() {
            if let Some(previous) = mode
                && player.inspection.is_none()
            {
                player.pause(now, previous, None);
            }
            if matches!(
                self.dialog,
                Some(crate::files::Dialog::Waiting { preview: false, .. })
            ) {
                self.files(ui.ctx());
            }
            if let Some(tool) = player.mode_button(ui, now, menu_open, self.colors) {
                if let Some(target) = self.preview_surface(player.inspected_screen()) {
                    let page = self.view.state.document.pages[target.page].id.clone();
                    self.go_to(&page);
                    self.choose(tool);
                    self.preferences.panels = true;
                    self.canvas.select(player.inspected_screen(), false);
                    self.zoom = Some(crate::Zoom::Selected);
                }
                ui.ctx().request_repaint();
                return;
            }
        }
        let screen = if player.inspection.is_some() {
            player.inspected_screen()
        } else {
            &player.screen
        };
        let view = std::sync::Arc::clone(&self.view);
        let Some(mut base) = Self::preview_in(&view, screen) else {
            self.flash("Доска недоступна");
            ui.ctx().request_repaint();
            return;
        };
        let viewport = slot(area, 0., 52., area.width(), area.height() - 52.);
        let visible = player
            .mode()
            .map_or(viewport, |mode| inspect::split(viewport, mode).0);
        if player.link.is_none() {
            player.zoom_menu(ui, visible, base.rect.size(), menu_open);
        }
        base.zoom = player.scale.factor(visible.size(), base.rect.size());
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
                    Some(inspect::Result::Svg(page, ids)) => self.copy_svg(ui.ctx(), page, ids),
                    None => (),
                }
            } else {
                let previous = state.mode;
                player.resume(now);
                if command != Click::Back || player.overlays.pop().is_none() {
                    player.follow(self, command, now);
                }
                player.pause(now, previous, None);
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
        player.scroll = base.layout(viewport, player.scroll, player.horizontal);
        let wheel = ui.input(|i| i.smooth_scroll_delta);
        if wheel != Vec2::ZERO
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
        if player.highlights == Highlights::OnClick && response.clicked() && player.link.is_none() {
            player.flash_until = now + 0.5;
        }
        base.highlight = match player.highlights {
            Highlights::OnClick if now < player.flash_until => {
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f64(player.flash_until - now));
                true
            }
            Highlights::Always => true,
            _ => false,
        };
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
            modal.highlight = base.highlight;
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
        if (!events.click.is_empty() || !events.press.is_empty()) && response.hovered() {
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
