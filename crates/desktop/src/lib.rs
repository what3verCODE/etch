//! Native editing window. All I/O runs on a worker.
mod actions;
mod canvas;
mod clipboard;
mod discussion;
mod effects;
mod files;
mod input;
mod inspect;
mod measure;
mod open;
mod panels;
mod pen;
mod player;
mod style;
mod team;
mod text_edit;
mod vectors;
mod versions;
mod viewport;
mod worker;
mod workspace;

use canvas::{Canvas, Tool};
use discussion::Discussion;
use eframe::egui::{
    self, Color32 as Color, Context, FontId, Rect, Ui, UiBuilder, ViewportCommand, vec2,
};
use etch_core::{
    document::new_id,
    edit::{Operation, Properties},
    protocol::{Action, Actor, ProjectLocation, Selection, Summary, Write},
    team::{Identity, Member},
    transport::Client,
};
pub use measure::Measurement;
pub use open::{Focus, WorkspaceLink};
use panels::Inspector;
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use style::{Palette, slot};
pub use team::Invite;
use text_edit::TextDraft;
use worker::{Command, Event, View, Worker};
pub use workspace::last_document;

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Rail {
    #[default]
    Design,
    Inspect,
    Comments,
    History,
    Prototype,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Library {
    #[default]
    Layers,
    Assets,
}

#[derive(Default)]
enum After {
    Tokens,
    #[default]
    Stay,
    Select(Vec<String>),
    Images {
        id: String,
        next: Box<files::Batch>,
    },
    Duplicate {
        source: String,
        ids: Vec<String>,
        select: bool,
    },
    Path(pen::Selection),
    Page(String),
    EditText(String),
    SaveText(TextDraft),
    SavedVersion,
    Restored,
    Nudge(egui::Vec2),
    Comment,
}

enum Zoom {
    Fit,
    All,
    Isolation,
    Step(f32),
    Restore(workspace::Position),
    Selected,
    Exact(f32),
    Center(f32, f32),
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Guides {
    visible: bool,
    snap: bool,
    grids: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Pixels {
    visible: bool,
    snap: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Preferences {
    panels: bool,
    sidebar_width: Option<u16>,
    rulers: bool,
    guides: Guides,
    pixels: Pixels,
    dynamic: bool,
}

struct Editor {
    view: Arc<View>,
    worker: Worker,
    actor: Actor,
    member: Option<Member>,
    page: usize,
    page_list: panels::Pages,
    canvas: Canvas,
    drawn_layers: Option<viewport::Layers>,
    picker: Option<viewport::Picker>,
    isolation: Option<viewport::Isolation>,
    cameras: HashMap<String, workspace::Position>,
    local: Option<workspace::Local>,
    colors: Palette,
    light: bool,
    preferences: Preferences,
    sidebar: panels::Sidebar,
    rail: Rail,
    player: Option<player::Player>,
    connection: Option<player::Connection>,
    prefix: Option<Instant>,
    library: Library,
    assets: panels::Assets,
    layers: panels::Layers,
    documents: Option<Vec<Summary>>,
    opening: bool,
    browser: panels::Browser,
    projects: team::Projects,
    location: ProjectLocation,
    team: Option<team::Panel>,
    dialog: Option<files::Dialog>,
    imported: Option<(String, Arc<etch_exchange::penpot::Report>)>,
    pending: Option<After>,
    error: Option<String>,
    offline: Option<String>,
    toast: Option<(String, Instant)>,
    zoom: Option<Zoom>,
    viewport: Option<Rect>,
    clipboard: Option<clipboard::Pending>,
    last_duplicate: Option<clipboard::Duplicate>,
    last_selection: Option<Selection>,
    pending_selection: Option<actions::SelectionChange>,
    selection_history: BTreeMap<u64, actions::SelectionChange>,
    presence: viewport::Presence,
    discussion: Discussion,
    inspector: Inspector,
    versions: versions::Versions,
    inline: Option<TextDraft>,
    saved_text: HashMap<(String, String), TextDraft>,
    closing: bool,
    route: Option<measure::Route>,
    pointer_frames: input::PointerFrames,
}

impl Editor {
    fn new(worker: Worker, state: Arc<View>, ctx: &Context, actor: Actor) -> Self {
        let mut editor = Self {
            view: state,
            worker,
            actor,
            member: None,
            page: 0,
            page_list: panels::Pages::default(),
            canvas: Canvas::default(),
            drawn_layers: None,
            picker: None,
            isolation: None,
            cameras: HashMap::new(),
            local: None,
            colors: style::theme(ctx, false),
            light: false,
            preferences: Preferences::default(),
            sidebar: panels::Sidebar::default(),
            rail: Rail::Design,
            player: None,
            connection: None,
            prefix: None,
            library: Library::Layers,
            assets: panels::Assets::default(),
            layers: panels::Layers::default(),
            documents: None,
            opening: false,
            browser: panels::Browser::default(),
            projects: team::Projects::default(),
            location: ProjectLocation::Drafts,
            team: None,
            dialog: None,
            imported: None,
            pending: None,
            error: None,
            offline: None,
            toast: None,
            zoom: Some(Zoom::Fit),
            viewport: None,
            clipboard: None,
            last_duplicate: None,
            last_selection: None,
            pending_selection: None,
            selection_history: BTreeMap::new(),
            presence: viewport::Presence::default(),
            discussion: Discussion::default(),
            inspector: Inspector::default(),
            versions: versions::Versions::default(),
            inline: None,
            saved_text: HashMap::new(),
            closing: false,
            route: None,
            pointer_frames: input::PointerFrames::default(),
        };
        editor.update_rows();
        editor
    }

    fn send(&mut self, command: Command) {
        let opening = self.view.catalog_only && matches!(command, Command::Open(_));
        if opening && self.opening {
            return;
        }
        if let Err(error) = self.worker.send(command) {
            self.error = Some(error);
            self.write_failed();
        } else if opening {
            self.opening = true;
            self.error = None;
        }
    }

    fn submit(&mut self, action: Action, after: After) {
        if self.view.catalog_only && !matches!(action, Action::Create { .. }) {
            self.flash("Сначала открой документ");
            return;
        }
        if !action.permitted(self.actor) {
            self.flash("Нет прав на это действие");
            return;
        }
        if self.pending.is_some() {
            self.error = Some("Предыдущая правка ещё сохраняется".into());
            return;
        }
        let document = if let Action::Create { document, .. } = &action {
            &document.id
        } else {
            &self.view.state.document.id
        };
        self.pending_selection = self.selection_change(&action, &after);
        let write = Write {
            document: document.clone(),
            key: new_id(),
            action,
        };
        self.pending = Some(after);
        self.error = None;
        self.send(Command::Write(write));
    }

    fn edit(&mut self, label: &str, operations: Vec<Operation>, after: After) {
        self.edit_at(self.view.state.revision, label, operations, after);
    }

    fn edit_at(&mut self, base: u64, label: &str, operations: Vec<Operation>, after: After) {
        if operations.is_empty() {
            return;
        }
        self.submit(
            Action::Edit {
                base,
                label: label.into(),
                operations,
            },
            after,
        );
    }

    fn set(&mut self, id: &str, fields: Properties) {
        self.edit(
            "Свойства слоя",
            vec![Operation::set(id.into(), fields)],
            After::Stay,
        );
    }

    fn flash(&mut self, text: &str) {
        self.toast = Some((text.to_owned(), Instant::now()));
    }

    fn interrupt_gestures(&mut self) {
        self.picker = None;
        self.canvas.cancel();
        self.canvas.pending = None;
        self.connection = None;
        self.layers.cancel_drag();
        self.assets.drag = None;
        self.page_list.cancel_drag();
        self.discussion.cancel_placement();
    }

    fn set_access(&mut self, user: Identity, ctx: &Context) {
        self.browser = panels::Browser::default();
        self.projects = team::Projects::default();
        self.actor = user.role;
        self.member = user.member;
        if !team::owner(self.actor, self.member.as_ref()) {
            self.team = None;
        }
        if !self.actor.can_edit() {
            self.interrupt_gestures();
            self.rail = Rail::Inspect;
        }
        if !self.actor.can_inspect() {
            self.last_selection = None;
            self.player = None;
            self.dialog = None;
            self.documents = None;
            self.prefix = None;
            if self.versions.preview.is_some() {
                self.close_preview(ctx);
            }
        }
        self.flash("Права доступа изменились");
    }

    fn failed_edit(&mut self, error: String) {
        self.error = Some(error);
        self.write_failed();
        self.canvas.pending = None;
        self.closing = false;
    }

    fn receive(&mut self, ctx: &Context) {
        while let Ok(event) = self.worker.events.try_recv() {
            match event {
                Event::Access(user) => self.set_access(user, ctx),
                Event::Updated(next) => self.replace_view(next, ctx),
                Event::Created(next) => self.created_document(next, ctx),
                Event::RevealOriginal(component) => self.reveal_original(&component),
                Event::LibraryPreview(update) => {
                    self.browser.update = self.documents.as_ref().map(|_| update);
                }
                Event::Location(location) => self.location = location,
                Event::Participants {
                    document,
                    page,
                    peers,
                } => {
                    self.presence.update(&document, &page, peers);
                }
                Event::Preview(view) => self.view_version(ctx, view),
                Event::Notice(error) => self.notice(error),
                Event::Failed(error) => self.failed_edit(error),
                Event::Committed(receipt) => {
                    let preview = self.canvas.pending.take();
                    match self.committed_action(&receipt) {
                        After::Select(ids) => self.confirm_selection(ids, None),
                        After::Images { id, next } => {
                            self.confirm_selection(vec![id], None);
                            next.insert(self);
                        }
                        After::Duplicate { source, ids, .. } => {
                            if self.view.state.document.id == receipt.document {
                                self.confirm_selection(ids, Some(source));
                            }
                        }
                        After::Nudge(delta) => {
                            if delta != egui::Vec2::ZERO
                                && let Some(canvas::Gesture::Move { ids, .. }) = preview
                            {
                                let scene = Arc::clone(&self.view.scenes[self.page]);
                                if self.view.state.revision == receipt.revision
                                    && self.view.state.document.id == receipt.document
                                    && ids
                                        .iter()
                                        .all(|id| scene.get(id).is_some_and(|item| !item.locked))
                                {
                                    self.nudge_by(&scene, ids, delta);
                                } else {
                                    self.error =
                                        Some("Макет изменился, повторные нажатия отменены".into());
                                    self.closing = false;
                                }
                            }
                        }
                        After::Page(id) => self.go_to(&id),
                        After::Path(selection) => self.confirm_path(receipt.revision, selection),
                        After::SavedVersion => {
                            self.versions.name.clear();
                            self.flash("Версия сохранена");
                        }
                        After::Restored => self.close_preview(ctx),
                        After::Comment => self.discussion.posted(receipt.thread),
                        After::EditText(id) => {
                            if self.view.state.document.id == receipt.document
                                && self.view.state.revision == receipt.revision
                                && self.view.scenes[self.page].get(&id).is_some()
                                && self.inline.is_none()
                            {
                                self.canvas.selection = vec![id];
                                self.start_new_text(ctx);
                            }
                        }
                        After::Tokens => {
                            if matches!(self.dialog, Some(files::Dialog::Tokens(_))) {
                                self.dialog = None;
                            }
                        }
                        After::Stay | After::SaveText(_) => (),
                    }
                    if self.closing && self.pending.is_none() && !self.team_pending() {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                }
                Event::Catalog(catalog) => {
                    self.documents = Some(catalog);
                    self.catalog_changed();
                }
                Event::CatalogRefresh(directory) => self.refresh_catalog(directory),
                Event::Projects(projects) => {
                    self.projects = team::Projects::new(projects);
                    self.browser.invalidate();
                }
                Event::Team(response) => self.team_result(response, ctx),
                Event::Offline(reason) => self.lost_connection(reason),
                Event::Online => {
                    self.offline = None;
                    self.last_selection = None;
                }
            }
        }
    }

    fn access_revoked(&self) -> bool {
        self.member.is_some()
            && self
                .offline
                .as_deref()
                .is_some_and(|s| s.contains("forbidden:"))
    }

    fn notice(&mut self, error: String) {
        if std::mem::take(&mut self.opening) {
            self.error = Some(format!("Не удалось открыть документ. {error}"));
            if self.documents.is_none() {
                self.send(Command::Catalog);
            }
        } else {
            self.error = Some(error);
        }
    }

    fn lost_connection(&mut self, reason: String) {
        // A later network outage must not reveal a document after access was denied.
        if self.access_revoked() {
            return;
        }
        self.offline = Some(reason);
        self.presence = viewport::Presence::default();
        if self.access_revoked() {
            self.interrupt_gestures();
            self.location = ProjectLocation::Shared;
            if self.documents.is_some() {
                self.dismiss_catalog();
            }
            self.projects = team::Projects::default();
        }
    }

    fn replace_view(&mut self, next: Arc<View>, ctx: &Context) {
        let changed = self.view.state.document.id != next.state.document.id;
        if changed {
            self.save_workspace();
            self.selection_history.clear();
        }
        if self.versions.preview.is_none() && !Arc::ptr_eq(&next.fonts, &self.view.fonts) {
            ctx.set_fonts(next.fonts.definitions.clone());
        }
        let current = &self.view.state.document;
        let document = &next.state.document;
        let previous_page = self.page;
        let id = &current.pages[previous_page].id;
        let target = document.pages.iter().position(|p| &p.id == id);
        if changed {
            if self.view.catalog_only {
                self.opening = false;
                self.documents = None;
                self.browser = panels::Browser::default();
            }
            if self.versions.preview.is_some() {
                ctx.set_fonts(next.fonts.definitions.clone());
            }
            self.versions = versions::Versions::default();
            self.discussion = Discussion::default();
            self.assets = panels::Assets::default();
        }
        if changed || target.is_none() {
            self.assets.drag = None;
            self.canvas = Canvas::default();
            self.last_duplicate = None;
            self.isolation = None;
            if changed {
                self.cameras.clear();
            } else {
                self.cameras.remove(id);
            }
            self.layers = panels::Layers::default();
            self.rail = Rail::Design;
            self.player = None;
            self.connection = None;
            self.zoom = Some(Zoom::Fit);
            self.inspector = Inspector::default();
            self.page_list = panels::Pages::default();
            self.page = 0;
        } else if let Some(i) = target {
            self.page = i;
            self.canvas
                .selection
                .retain(|id| next.scenes[i].get(id).is_some());
        }
        if changed || current.name != document.name {
            ctx.send_viewport_cmd(ViewportCommand::Title(format!("{} — Etch", document.name)));
        }
        let update = changed || next.state.revision != self.view.state.revision;
        let switch = changed || target.is_none();
        // Освобождение индекса и геометрии большой страницы может занять целый кадр.
        self.drawn_layers = None;
        let previous = std::mem::replace(&mut self.view, next);
        if switch {
            if changed {
                self.restore_document();
            } else {
                self.restore_page();
            }
            self.switch_text();
        }
        if update {
            self.prune_selection_history(previous.state.revision);
            if let Some(isolation) = self.isolation.take() {
                self.isolation = isolation.refresh(
                    &previous.scenes[previous_page],
                    &self.view.scenes[self.page],
                );
                if self.isolation.is_none() {
                    self.restore_page();
                }
            }
            if self.canvas.pending.is_some() && self.canvas.relocation().is_some() {
                self.layers
                    .follow(&self.view.scenes[self.page], &self.canvas.selection);
            }
            self.canvas.discard_move_preview();
            self.update_rows();
        }
        self.send(Command::Release(previous));
    }

    fn go_to(&mut self, id: &str) {
        let pages = &self.view.state.document.pages;
        if let Some(i) = pages.iter().position(|p| p.id == id)
            && i != self.page
        {
            self.remember_page();
            self.isolation = None;
            self.page = i;
            self.last_duplicate = None;
            self.assets.drag = None;
            self.canvas.cancel();
            self.canvas.discard_move_preview();
            self.connection = None;
            if self.rail == Rail::Comments {
                self.canvas.tool = Tool::Comment;
                self.discussion.resume(id);
            }
            self.canvas.selection.clear();
            self.switch_text();
            self.inspector = Inspector::default();
            self.restore_page();
            self.update_rows();
        }
    }

    fn track_selection(&mut self) {
        if let Some(mode) = &self.isolation
            && self
                .canvas
                .selection
                .iter()
                .any(|id| mode.scene.get(id).is_none())
        {
            self.isolation = None;
            self.update_rows();
        }
        let document = &self.view.state.document;
        let page = &document.pages[self.page].id;
        if self.last_selection.as_ref().is_some_and(|s| {
            s.document == document.id && &s.page == page && s.layers == self.canvas.selection
        }) {
            return;
        }
        let selection = Selection {
            document: document.id.clone(),
            page: page.clone(),
            layers: self.canvas.selection.clone(),
        };
        self.last_selection = Some(selection.clone());
        self.send(Command::Select(selection));
        if self
            .layers
            .follow(&self.view.scenes[self.page], &self.canvas.selection)
        {
            self.update_rows();
        }
    }

    fn workspace(&mut self, ui: &mut Ui) {
        if let Some(route) = &mut self.route {
            self.preferences.panels = route.tick(
                ui.ctx(),
                &self.view.state,
                self.page,
                &self.canvas.selection,
            );
        }
        self.poll_clipboard(ui.ctx());
        self.suspend_presence();
        let area = ui.max_rect();
        let colors = self.colors;
        ui.painter().rect_filled(area, 0, colors.panel);
        if self.access_revoked() {
            ui.vertical_centered(|ui| {
                ui.add_space(area.height() * 0.4);
                ui.heading("Доступ к документу закрыт");
                if ui.button("Другие документы").clicked() {
                    self.send(Command::Catalog);
                }
            });
            self.catalog(ui.ctx());
            self.status(ui, area);
            return;
        }
        if self.view.catalog_only {
            self.welcome(ui);
            if !self.opening {
                self.files(ui.ctx());
            }
            self.status(ui, area);
            return;
        }
        if !self.actor.can_inspect() {
            self.spectate(ui);
            self.status(ui, area);
            return;
        }
        if self.versions.preview.is_some() {
            self.preview_workspace(ui);
            self.status(ui, area);
            return;
        }
        let view = Arc::clone(&self.view);
        let page = &view.state.document.pages[self.page];
        if self.player.is_some() {
            self.playback(ui);
            self.status(ui, area);
            return;
        }
        if !self.confirm_exclusion(ui) {
            let active = self.active_scene();
            self.shortcuts(ui.ctx(), &active, page);
        }
        let (left_width, right_width) = self.panel_widths(area.width());
        let center = slot(
            area,
            left_width,
            0.,
            (area.width() - right_width - left_width).max(0.),
            area.height(),
        );
        if self.preferences.panels {
            if left_width > 0. {
                let left = slot(area, 0., 0., left_width, area.height());
                self.left(&mut section(ui, left, "left"), page, &self.active_scene());
            }
            let right = slot(
                area,
                area.width() - right_width,
                0.,
                right_width,
                area.height(),
            );
            self.right(
                &mut section(ui, right, "right"),
                &view.state.document.pages[self.page],
                &view.scenes[self.page],
            );
        }
        self.surface(
            &mut section(ui, center, "surface"),
            &view.state.document.pages[self.page],
            &self.active_scene(),
        );
        self.sidebar_handle(ui, center);
        self.catalog(ui.ctx());
        self.files(ui.ctx());
        self.track_selection();
        self.track_presence();
        self.status(ui, center);
    }

    fn status(&mut self, ui: &Ui, area: Rect) {
        if let Some((_, time)) = &self.toast {
            let duration = Duration::from_secs(3);
            if time.elapsed() >= duration {
                self.toast = None;
            } else {
                ui.ctx()
                    .request_repaint_after(duration.saturating_sub(time.elapsed()));
            }
        }
        let message = self
            .offline
            .as_deref()
            .or(self.error.as_deref())
            .or_else(|| self.toast.as_ref().map(|t| t.0.as_str()));
        if let Some(text) = message {
            let color = if self.error.is_some() || self.offline.is_some() {
                Color::from_rgb(255, 155, 135)
            } else {
                self.colors.accent
            };
            let galley = ui.painter().layout(
                text.into(),
                FontId::proportional(14.0),
                color,
                (area.width() - 80.0).max(100.0),
            );
            let bounds = Rect::from_center_size(
                area.center_bottom() - vec2(0., 42.),
                galley.size() + vec2(36., 20.),
            );
            ui.painter().rect_filled(bounds, 8, self.colors.panel);
            ui.painter()
                .galley(bounds.min + vec2(18., 10.), galley, color);
            if style::hit(ui, bounds, "status", "Закрыть сообщение").clicked() {
                self.error = None;
                self.toast = None;
            }
        }
    }
}

fn section(ui: &mut Ui, area: Rect, id: &str) -> Ui {
    let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(area));
    child.set_clip_rect(area.intersect(ui.clip_rect()));
    child
}

impl eframe::App for Editor {
    fn on_exit(&mut self) {
        self.save_workspace();
        self.local = None;
    }

    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.receive(ctx);
        if ctx.input(|i| i.viewport().close_requested())
            && (self.pending.is_some() || self.team_pending())
        {
            self.closing = true;
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
    }

    fn raw_input_hook(&mut self, ctx: &Context, input: &mut egui::RawInput) {
        if let Some(route) = &mut self.route {
            route.input(input);
        } else {
            self.pointer_frames.prepare(ctx, input);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.workspace(ui);
    }
}

/// # Errors
/// Returns connection, font or GPU initialization errors before entering the editor.
pub fn run(
    mut client: Client,
    id: Option<&str>,
    identity: Identity,
    last: PathBuf,
    measure: Option<Measurement>,
    focus: Focus,
    invite: Box<Invite>,
) -> Result<(), String> {
    let (view, location) = match id {
        Some(id) => {
            let (snapshot, location) = client.read_with_location(id)?;
            (View::build(snapshot, None)?, location)
        }
        None if measure.is_some() => return Err("no available documents".into()),
        None => (View::welcome()?, ProjectLocation::Drafts),
    };
    let view = Arc::new(view);
    let navigation = matches!(measure, Some(Measurement::Navigation(_)));
    if navigation
        && matches!(focus, Focus::Document)
        && view.state.document != etch_core::document::Document::benchmark()
    {
        return Err("benchmark was edited, use a fresh --profile for measurements".into());
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    let name = format!("{} — Etch", view.state.document.name);
    let (finished, saved) = std::sync::mpsc::channel();
    let local = workspace::Local::load(&last, &focus, measure.is_some(), identity.role, finished);
    let destination = focus.resolve(&view)?;
    let route = measure.map(|mode| {
        let mut route =
            measure::Route::new(mode, destination.center(), view.state.revision, sender);
        route.interact &= matches!(
            destination,
            open::Destination::Document | open::Destination::Page(_)
        );
        route
    });
    if local.is_some()
        && matches!(destination, open::Destination::Document)
        && let Some(id) = id
        && let Err(error) = workspace::remember_last(&last, id)
    {
        eprintln!("Не запомнил открытый документ. {error}");
    }
    if measure.is_some() && id == Some("benchmark") {
        eprintln!(
            "Source Sans Pro available: {}",
            etch_exchange::fonts::available("Source Sans Pro")
        );
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(name)
            .with_inner_size([1600., 1000.])
            .with_min_inner_size([940., 640.])
            .with_icon(style::icon()),
        centered: true,
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        "Etch",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_fonts(view.fonts.definitions.clone());
            let worker = Worker::start(
                client,
                Arc::clone(&view),
                location.clone(),
                cc.egui_ctx.clone(),
                local.as_ref().map(|_| last),
                identity.clone(),
                invite,
            );
            let mut editor = Editor::new(worker, view, &cc.egui_ctx, identity.role);
            editor.location = location;
            editor.member = identity.member;
            editor.load_workspace(local, &cc.egui_ctx);
            if editor.view.catalog_only && !matches!(destination, open::Destination::Resume(_)) {
                editor.send(Command::Catalog);
            }
            destination.show(&mut editor, navigation, &cc.egui_ctx);
            editor.route = route;
            Ok(Box::new(editor))
        }),
    )
    .map_err(|e| format!("Не удалось открыть Etch. {e}"))?;
    // The UI is gone. Allow the worker to finish its final atomic replacement.
    if matches!(
        saved.recv_timeout(Duration::from_secs(1)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ) {
        eprintln!("Не дождался сохранения настроек Etch.");
    }
    if measure.is_some() {
        receiver
            .try_recv()
            .map_err(|_| "measurement interrupted")?
            .print()?;
    }
    Ok(())
}
