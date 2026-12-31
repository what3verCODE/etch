mod presence;
mod templates;

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use eframe::egui;
use etch_core::{
    protocol::{
        Action, Participant, Pointer, ProjectLocation, Receipt, Reply, Request, Selection,
        Snapshot, Summary, Write,
    },
    scene::Scene,
    team::Identity,
    transport::Client,
};

pub struct View {
    pub catalog_only: bool,
    pub components: etch_core::component::Components,
    templates: Arc<templates::Sizes>,
    pub tokens: Arc<etch_core::tokens::Resolved>,
    pub state: Arc<Snapshot>,
    pub scenes: Vec<Arc<Scene>>,
    pub fonts: Arc<crate::style::Fonts>,
    pub images: std::collections::HashMap<String, Arc<Picture>>,
    pub paths: crate::vectors::Paths,
    pub effects: crate::effects::Textures,
}

pub struct Picture {
    pixels: Arc<egui::ColorImage>,
    texture: std::sync::OnceLock<egui::TextureHandle>,
}

impl Picture {
    fn new(image: &etch_core::media::Raster) -> Result<Self, String> {
        let size = image.size().map(|n| n as usize);
        let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &image.rgba()?);
        Ok(Self::from_pixels(pixels))
    }

    pub fn from_pixels(pixels: egui::ColorImage) -> Self {
        Self {
            pixels: Arc::new(pixels),
            texture: std::sync::OnceLock::new(),
        }
    }

    pub fn texture(&self, ctx: &egui::Context) -> Option<egui::TextureId> {
        let max_side = ctx.input(|i| i.max_texture_side);
        if self.pixels.resolution().iter().any(|side| *side > max_side) {
            return None;
        }
        let handle = self.texture.get_or_init(|| {
            ctx.load_texture(
                "image",
                egui::ImageData::Color(Arc::clone(&self.pixels)),
                egui::TextureOptions::LINEAR,
            )
        });
        Some(handle.id())
    }
}

impl View {
    pub fn welcome() -> Result<Self, String> {
        use etch_core::document::{Document, Page, new_id};
        let document = Document::new(
            &new_id(),
            "Документы",
            vec![Page::new(&new_id(), "Черновик")],
        );
        let mut view = Self::build(Arc::new(Snapshot::new(document)), None)?;
        view.catalog_only = true;
        Ok(view)
    }

    pub fn build(state: Arc<Snapshot>, previous: Option<&Self>) -> Result<Self, String> {
        let components = etch_core::component::Components::collect(&state.document)?;
        let unchanged = previous.filter(|view| {
            components.same_sources(&view.components)
                && Arc::ptr_eq(
                    &view.state.document.typographies,
                    &state.document.typographies,
                )
                && Arc::ptr_eq(&view.state.document.tokens, &state.document.tokens)
        });
        let tokens = if let Some(view) = previous
            && Arc::ptr_eq(&view.state.document.tokens, &state.document.tokens)
        {
            Arc::clone(&view.tokens)
        } else {
            Arc::new(state.document.tokens.resolve()?)
        };
        let scenes: Vec<_> = state
            .document
            .pages
            .iter()
            .enumerate()
            .map(|(i, page)| {
                if let Some(view) = unchanged
                    && let Some(old) = view.state.document.pages.get(i)
                    && old.id == page.id
                    && page.layers.len() == old.layers.len()
                    && page
                        .layers
                        .iter()
                        .zip(&old.layers)
                        .all(|(a, b)| Arc::ptr_eq(a, b))
                {
                    return Ok(Arc::clone(&view.scenes[i]));
                }
                Scene::resolved(page, &tokens, &components, &state.document).map(Arc::new)
            })
            .collect::<Result<_, String>>()?;
        let templates = if let Some(view) = unchanged {
            Arc::clone(&view.templates)
        } else {
            Arc::new(templates::measure(
                &state.document,
                &components,
                &tokens,
                &scenes,
            )?)
        };
        let fonts = crate::style::Fonts::for_scenes(&scenes, previous.map(|view| &view.fonts))?;
        let paths = crate::vectors::prepare(&scenes, previous.map(|view| &view.paths))?;
        let effects =
            crate::effects::Textures::prepare(&state.document, &scenes, &paths, previous)?;
        let mut images = std::collections::HashMap::new();
        for (id, source) in &state.document.images {
            let image = if let Some(view) = previous
                && view
                    .state
                    .document
                    .images
                    .get(id)
                    .is_some_and(|old| Arc::ptr_eq(old, source))
                && let Some(picture) = view.images.get(id)
            {
                Arc::clone(picture)
            } else {
                Arc::new(Picture::new(source)?)
            };
            images.insert(id.clone(), image);
        }
        Ok(Self {
            catalog_only: false,
            components,
            templates,
            tokens,
            state,
            scenes,
            fonts,
            images,
            paths,
            effects,
        })
    }
}

pub enum Command {
    Refresh,
    Preview { document: String, version: u64 },
    Write(Write),
    Select(Selection),
    Presence(Option<Pointer>),
    Open(String),
    Catalog,
    CloseCatalog,
    Workspace(Box<crate::workspace::Save>),
    Projects,
    Team(crate::team::Task),
}

pub enum Event {
    Access(Identity),
    Updated(Arc<View>),
    Created(Arc<View>),
    Location(ProjectLocation),
    Participants {
        document: String,
        page: String,
        peers: Vec<Participant>,
    },
    Preview(Arc<View>),
    Committed(Receipt),
    Failed(String),
    Notice(String),
    Catalog(Vec<Summary>),
    CatalogRefresh(Directory),
    Projects(BTreeMap<String, String>),
    Team(Result<crate::team::Update, String>),
    Offline(String),
    Online,
}

pub struct Worker {
    commands: Arc<Sender<Command>>,
    pub events: Receiver<Event>,
}

impl Worker {
    pub fn start(
        client: Client,
        view: Arc<View>,
        location: ProjectLocation,
        ctx: egui::Context,
        last: Option<PathBuf>,
        identity: Identity,
        invite: Box<crate::Invite>,
    ) -> Self {
        let (commands, receiver) = mpsc::channel();
        let commands = Arc::new(commands);
        let weak = Arc::downgrade(&commands);
        let (sender, events) = mpsc::channel();
        thread::spawn(move || {
            let mut session = Session {
                waiting: None,
                presence: presence::Presence::default(),
                location: Some(location),
                client,
                view,
                last,
                identity,
                invite,
            };
            thread::spawn({
                let watch = session.client.fork();
                move || listen(watch, &weak)
            });
            let mut offline = None;
            let mut refresh = Instant::now() + Duration::from_secs(1);
            loop {
                let now = Instant::now();
                let wait = refresh.saturating_duration_since(now);
                let pulse = session.presence.delay(now).unwrap_or(wait);
                // Drain queued edits before a cursor poll, even on a slow connection.
                let command = if wait.is_zero() {
                    Err(RecvTimeoutError::Timeout)
                } else {
                    receiver.recv_timeout(wait.min(pulse))
                };
                let messages = match command {
                    Err(RecvTimeoutError::Timeout) if pulse < wait => {
                        match session
                            .presence
                            .poll(Instant::now(), |request| session.client.request(request))
                        {
                            Ok(event) => event.into_iter().collect(),
                            Err(reason) => {
                                refresh = Instant::now();
                                vec![Event::Offline(reason)]
                            }
                        }
                    }
                    Ok(Command::Refresh) | Err(RecvTimeoutError::Timeout) => {
                        let updates = session.sync();
                        refresh = Instant::now() + Duration::from_secs(1);
                        match updates {
                            Ok(mut messages) => {
                                if offline.is_some()
                                    && !matches!(messages.last(), Some(Event::Online))
                                {
                                    messages.push(Event::Online);
                                }
                                messages
                            }
                            Err(e) if offline.as_ref() != Some(&e) => vec![Event::Offline(e)],
                            Err(_) => Vec::new(),
                        }
                    }
                    Ok(command) => session.dispatch(command),
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                if !messages.is_empty() {
                    for message in messages {
                        match &message {
                            Event::Offline(reason) => {
                                session.set_location(None);
                                offline = Some(reason.clone());
                            }
                            Event::Online => offline = None,
                            _ => (),
                        }
                        if sender.send(message).is_err() {
                            // The window can close with a final workspace save still queued.
                            break;
                        }
                    }
                    ctx.request_repaint();
                }
            }
        });
        Self { commands, events }
    }

    pub fn send(&self, command: Command) -> Result<(), String> {
        self.commands
            .send(command)
            .map_err(|_| "Соединение с редактором закрыто".into())
    }
}

fn listen(client: Result<Client, String>, commands: &std::sync::Weak<Sender<Command>>) {
    let mut watch = match client {
        Ok(watch) => watch,
        Err(e) => {
            eprintln!("Etch notifications unavailable, using periodic sync: {e}");
            return;
        }
    };
    let mut observed = u64::MAX;
    while commands.strong_count() > 0 {
        match watch.request(Request::Watch { observed }) {
            Ok(Reply::Cursor(cursor)) => {
                if cursor != observed {
                    let Some(sender) = commands.upgrade() else {
                        break;
                    };
                    if sender.send(Command::Refresh).is_err() {
                        break;
                    }
                    observed = cursor;
                }
            }
            Ok(_) => {
                eprintln!("Etch service returned an invalid notification");
                break;
            }
            Err(error) if error.contains("forbidden:") => break,
            Err(error) => {
                eprintln!("Etch notifications interrupted: {error}");
                thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Directory {
    pub documents: Vec<Summary>,
    pub projects: BTreeMap<String, String>,
}

struct Session {
    waiting: Option<Directory>,
    presence: presence::Presence,
    location: Option<ProjectLocation>,
    client: Client,
    view: Arc<View>,
    last: Option<PathBuf>,
    identity: Identity,
    invite: Box<crate::Invite>,
}

impl Session {
    const fn in_project(&self) -> bool {
        self.identity.role.can_inspect() && matches!(self.location, Some(ProjectLocation::Named(_)))
    }

    fn set_location(&mut self, location: Option<ProjectLocation>) {
        self.location = location;
        if !self.in_project() {
            self.presence.leave();
        }
    }

    fn directory(&mut self, role: etch_core::protocol::Actor) -> Result<Directory, String> {
        Ok(Directory {
            documents: self.client.list()?,
            projects: if role.can_edit() {
                self.client.projects()?
            } else {
                BTreeMap::new()
            },
        })
    }

    fn sync(&mut self) -> Result<Vec<Event>, String> {
        let mut state = Arc::clone(&self.view.state);
        let mut messages = vec![];
        // After any failed read the next successful reply must republish its location.
        let previous = self.location.take();
        let mut next = None;
        let mut project = None;
        if !self.view.catalog_only {
            let (changed, location) = self.client.sync_with_location(&mut state)?;
            project = Some(location);
            if changed {
                next = Some(Arc::new(View::build(state, Some(&self.view))?));
            }
        }
        let user = if self.identity.member.is_some() {
            self.client.identity()?
        } else {
            self.identity.clone()
        };
        let changed = user != self.identity;
        if changed {
            messages.push(Event::Access(user.clone()));
        }
        if self.view.catalog_only || (self.waiting.is_some() && user.role.can_inspect()) {
            let directory = self.directory(user.role)?;
            // A move may have landed between Read and List, even if the catalog
            // ended up exactly as it was before this refresh.
            if !self.view.catalog_only {
                let current = directory
                    .documents
                    .iter()
                    .find(|row| row.id == self.view.state.document.id);
                match current {
                    Some(row) => project = Some(row.location.clone()),
                    None if user.member.is_some() => return Err(etch_core::team::DENIED.into()),
                    None => (),
                }
            }
            if changed || self.waiting.as_ref() != Some(&directory) {
                self.waiting = Some(directory.clone());
                messages.push(Event::CatalogRefresh(directory));
            }
        } else {
            self.waiting = None;
        }
        self.identity = user;
        if let Some(view) = next {
            self.view = Arc::clone(&view);
            messages.push(Event::Updated(view));
        }
        if previous != project
            && let Some(location) = &project
        {
            messages.push(Event::Location(location.clone()));
        }
        self.set_location(project);
        if self.client.take_session_change() {
            messages.push(Event::Online);
        }
        Ok(messages)
    }

    fn open(&mut self, id: &str, fresh: bool) -> Result<Vec<Event>, String> {
        let (state, location) = self.client.read_with_location(id)?;
        let next = Arc::new(View::build(state, Some(&self.view))?);
        if next.state.document.id != self.view.state.document.id {
            self.presence.leave();
        }
        self.view = next;
        self.set_location(Some(location.clone()));
        self.waiting = None;
        let mut messages = vec![
            if fresh {
                Event::Created(Arc::clone(&self.view))
            } else {
                Event::Updated(Arc::clone(&self.view))
            },
            Event::Location(location),
            Event::Online,
        ];
        if self.identity.role.can_inspect()
            && let Some(path) = &self.last
            && let Err(e) = crate::workspace::remember_last(path, id)
        {
            messages.push(Event::Notice(format!("Не запомнил открытый документ. {e}")));
        }
        Ok(messages)
    }

    fn dispatch(&mut self, command: Command) -> Vec<Event> {
        let current = &self.view.state.document.id;
        let active = match &command {
            Command::Write(write) => &write.document == current,
            Command::Select(selection) => &selection.document == current,
            Command::Open(id) | Command::Preview { document: id, .. } => id == current,
            _ => false,
        };
        let write = matches!(command, Command::Write(_));
        self.handle(command).unwrap_or_else(|error| {
            let mut messages = Vec::new();
            // A subsequent refresh might lose the network before it can confirm revocation.
            if active && self.identity.member.is_some() && error.contains(etch_core::team::DENIED) {
                messages.push(Event::Offline(error.clone()));
            }
            messages.push(if write {
                Event::Failed(error)
            } else {
                Event::Notice(error)
            });
            messages
        })
    }

    fn handle(&mut self, command: Command) -> Result<Vec<Event>, String> {
        match command {
            Command::Refresh => self.sync(),
            Command::Preview { document, version } => {
                let Reply::Snapshot(state, location) = self
                    .client
                    .request(Request::Version { document, version })?
                else {
                    return Err("Не удалось получить версию".into());
                };
                let view = View::build(state, Some(&self.view))?;
                let current = view.state.document.id == self.view.state.document.id;
                let mut messages = vec![Event::Preview(Arc::new(view))];
                if current {
                    self.set_location(Some(location.clone()));
                    messages.push(Event::Location(location));
                }
                Ok(messages)
            }
            Command::Write(write) => {
                let creating = matches!(write.action, Action::Create { .. });
                let receipt = self.client.write(write)?;
                let result = if creating {
                    self.open(&receipt.document, true)
                } else {
                    self.sync()
                };
                let mut messages = result.unwrap_or_else(|e| vec![Event::Offline(e)]);
                messages.push(Event::Committed(receipt));
                Ok(messages)
            }
            Command::Select(selection) => {
                self.client.request(Request::Select(selection.clone()))?;
                self.presence.select(selection);
                Ok(Vec::new())
            }
            Command::Presence(pointer) => {
                if let Some(point) = pointer
                    && self.in_project()
                    && self.view.state.document.id == point.document
                {
                    self.presence.point(point);
                } else if self.presence.leave() && self.in_project() {
                    self.client.request(Request::Presence(None))?;
                }
                Ok(Vec::new())
            }
            Command::Open(id) => self.open(&id, false),
            Command::Workspace(job) => {
                if let Some(path) = &self.last
                    && let Err(error) = job.save(path)
                {
                    eprintln!("Не удалось сохранить настройки Etch. {error}");
                }
                Ok(Vec::new())
            }
            Command::Catalog => {
                let directory = self.directory(self.identity.role)?;
                self.waiting = Some(directory.clone());
                Ok(vec![
                    Event::Catalog(directory.documents),
                    Event::Projects(directory.projects),
                ])
            }
            Command::CloseCatalog => {
                self.waiting = None;
                Ok(Vec::new())
            }
            Command::Projects => Ok(vec![Event::Projects(self.client.projects()?)]),
            Command::Team(task) => Ok(vec![Event::Team(task.execute(
                &self.identity,
                |request| self.client.request(request),
                self.invite.as_ref(),
            ))]),
        }
    }
}
#[cfg(test)]
mod tests {
    mod layer_tree {
        #[test]
        fn holding_near_the_edge_scrolls_the_layer_list_without_losing_the_drag() {
            let mut window = grid();
            let start = window.controls["Board 100"];
            assert!(!window.controls.contains_key("Board 78"));
            let edge = egui::pos2(start.x, 995.);
            window.draw(event(start, true, Modifiers::NONE));
            window.draw(vec![egui::Event::PointerMoved(edge)]);
            for _ in 0..28 {
                window.draw(vec![]);
            }
            let target = window.controls["Board 78"] - egui::vec2(0., 12.);
            window.draw(event(target, false, Modifiers::NONE));
            window.commit();
            assert_eq!(
                window.editor.view.state.document.pages[0].layers[78].id,
                "b100"
            );
        }

        fn event(pos: egui::Pos2, pressed: bool, modifiers: Modifiers) -> Vec<egui::Event> {
            vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers,
                },
            ]
        }

        #[test]
        fn shift_selects_a_visible_range_and_command_toggles_just_one_row() {
            let mut window = grid();
            window.button("Board 100");
            for pressed in [true, false] {
                window.draw(event(
                    window.controls["Board 97"],
                    pressed,
                    Modifiers::SHIFT,
                ));
            }
            assert_eq!(
                window.editor.canvas.selection,
                ["b100", "b99", "b98", "b97"]
            );
            for pressed in [true, false] {
                window.draw(event(
                    window.controls["Board 99"],
                    pressed,
                    Modifiers::COMMAND,
                ));
            }
            assert_eq!(window.editor.canvas.selection, ["b100", "b98", "b97"]);
            let end = window.controls["Board 96"] + egui::vec2(0., 12.);
            window.drag(window.controls["Board 98"], end);
            window.commit();
            let page = &window.editor.view.state.document.pages[0];
            assert_eq!(
                page.layers[95..]
                    .iter()
                    .map(|l| l.id.as_str())
                    .collect::<Vec<_>>(),
                ["b97", "b98", "b100", "b96", "b99"]
            );
        }

        #[test]
        fn escape_during_layer_drag_keeps_selection_and_a_concurrent_change_cancels_the_drop() {
            let mut window = sample();
            let start = window.controls["a"];
            let end = window.controls["b"] - egui::vec2(0., 12.);
            for cancel in [true, false] {
                window.draw(event(start, true, Modifiers::NONE));
                window.draw(vec![egui::Event::PointerMoved(end)]);
                if cancel {
                    window.press(Key::Escape);
                } else {
                    window.remote(&[Operation::Delete { id: "b".into() }]);
                }
                window.draw(event(end, false, Modifiers::NONE));
                assert_eq!(window.editor.canvas.selection, ["a"]);
                assert!(
                    !window
                        .commands
                        .try_iter()
                        .any(|cmd| matches!(cmd, super::Command::Write(_)))
                );
            }
        }

        #[test]
        fn dropping_two_layers_into_a_mirrored_board_keeps_their_world_geometry_and_paint_order() {
            use etch_core::document::{Bounds, Kind, Layer};
            use etch_core::transform::Transform;
            let mut window = sample();
            let board = Kind::Board {
                children: Vec::new(),
            };
            let mut other = Layer::new(
                "other",
                "Other",
                board,
                Bounds::new(-40., -20., 720., 400.),
                "#FFFFFF",
            );
            other.transform = Transform {
                rotation: 30.,
                flip_x: true,
                flip_y: false,
            };
            window.remote(&[Operation::Insert {
                parent: "sample".into(),
                index: None,
                layer: Arc::new(other),
            }]);
            window.editor.canvas.selection = vec!["b".into(), "a".into()];
            window.draw(vec![]);
            let a = window.controls["a"];
            let destination = window.controls["Other"];
            window.drag(a, destination);
            window.commit();
            let scene = &window.editor.view.scenes[1];
            let parent = scene.get("other").expect("new board");
            assert_eq!(
                parent
                    .layer
                    .children()
                    .iter()
                    .map(|s| s.id.as_str())
                    .collect::<Vec<_>>(),
                ["a", "b"]
            );
            for (id, x) in [("a", 80.), ("b", 360.)] {
                let item = scene.get(id).expect("moved");
                let (left, top) = item.world((0., 0.));
                assert!(
                    (left - x).abs() < 0.001 && (top - 90.).abs() < 0.001,
                    "{left}, {top}"
                );
                assert!(item.transform.is_identity());
            }
            window.draw(vec![]);
            assert!(window.controls.contains_key("a"));
            let above = window.controls["Other"] - egui::vec2(0., 14.);
            window.drag(window.controls["a"], above);
            window.commit();
            let page = &window.editor.view.state.document.pages[1];
            assert_eq!(
                page.layers
                    .iter()
                    .map(|l| l.id.as_str())
                    .collect::<Vec<_>>(),
                ["board", "other", "a", "b"]
            );
            assert!((page.layers[2].bounds.x - 80.).abs() < 0.001);
            assert!(page.layers[2].transform.is_identity());
        }

        #[test]
        fn dropping_above_a_sibling_brings_the_layer_forward_in_a_single_edit() {
            let mut window = sample();
            let start = window.controls["a"];
            let above = window.controls["b"] - egui::vec2(0., 12.);
            window.drag(start, above);
            window.commit();
            let board = window
                .editor
                .view
                .state
                .document
                .layer("board")
                .expect("board");
            assert_eq!(board.children()[1].id, "a");
            assert_eq!(board.children()[1].bounds.x, 80.);
            assert_eq!(window.editor.canvas.selection, ["a"]);
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, super::Command::Write(_)))
            );
        }

        use eframe::egui::{self, Key, Modifiers};
        use etch_core::edit::{Operation, Properties};

        fn sample() -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            window.draw(vec![]);
            window.draw(vec![]);
            window
        }

        #[test]
        fn rename_in_the_tree_rebases_over_an_unrelated_change_but_never_overwrites_a_new_name() {
            let mut window = sample();
            window.chord(Key::N, Modifiers::ALT);
            assert!(window.controls.contains_key("Имя слоя"));
            window.draw(vec![egui::Event::Text("Первый".into())]);
            window.remote(&[Operation::Move {
                id: "b".into(),
                dx: 1.,
                dy: 0.,
            }]);
            window.press(Key::Enter);
            window.commit();
            assert_eq!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer("a")
                    .expect("layer")
                    .name,
                "Первый"
            );
            window.button("Первый");
            window.button("Первый");
            window.draw(vec![]);
            assert!(window.controls.contains_key("Имя слоя"));
            window.draw(vec![egui::Event::Text("Второй".into())]);
            window.remote(&[Operation::set(
                "a".into(),
                Properties {
                    name: Some("Чужая правка".into()),
                    ..Properties::default()
                },
            )]);
            window.press(Key::Enter);
            assert!(
                window
                    .editor
                    .error
                    .as_deref()
                    .is_some_and(|s| s.contains("Имя слоя"))
            );
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, super::Command::Write(_)))
            );
            assert_eq!(window.editor.canvas.selection, ["a"]);
        }

        use super::{Document, Event, Snapshot, View, Window};
        use std::sync::Arc;

        fn grid() -> Window {
            let mut window = Window::new();
            let state = Arc::new(Snapshot::new(Document::benchmark()));
            window
                .updates
                .send(Event::Updated(Arc::new(
                    View::build(state, None).expect("benchmark"),
                )))
                .expect("open");
            window.draw(vec![]);
            window
        }

        fn matching_layers() -> Window {
            use etch_core::document::{Bounds, Kind, Layer};
            let mut window = sample();
            let name = |id: &str, name: &str| {
                Operation::set(
                    id.into(),
                    Properties {
                        name: Some(name.into()),
                        ..Properties::default()
                    },
                )
            };
            window.remote(&[
                name("a", "Метка А"),
                name("b", "Метка Б"),
                Operation::Insert {
                    parent: "board".into(),
                    index: Some(1),
                    layer: Arc::new(Layer::new(
                        "other",
                        "Посторонний",
                        Kind::Rectangle,
                        Bounds::new(0., 0., 20., 20.),
                        "#446688",
                    )),
                },
            ]);
            window.editor.canvas.selection.clear();
            window.chord(Key::F, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("мЕткА".into())]);
            window.draw(vec![]);
            assert!(window.controls.contains_key("Метка А"));
            assert!(window.controls.contains_key("Метка Б"));
            assert!(!window.controls.contains_key("Посторонний"));
            window
        }

        #[test]
        fn tab_and_select_all_from_a_search_result_only_visit_matching_layers() {
            let mut window = matching_layers();
            window.button("Метка Б");
            window.press(Key::Tab);
            assert_eq!(window.editor.canvas.selection, ["a"]);
            window.press(Key::Tab);
            assert_eq!(window.editor.canvas.selection, ["b"]);
            window.press(Key::Tab);
            assert_eq!(window.editor.canvas.selection, ["a"]);
            window.chord(Key::Tab, Modifiers::SHIFT);
            assert_eq!(window.editor.canvas.selection, ["b"]);
            window.chord(Key::A, Modifiers::COMMAND);
            assert_eq!(window.editor.canvas.selection, ["b", "a"]);
            window.press(Key::Escape);
            assert!(window.controls.contains_key("Посторонний"));
            assert_eq!(window.editor.canvas.selection, ["b", "a"]);
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, super::Command::Write(_)))
            );
        }

        #[test]
        fn enter_visits_matches_without_stealing_text_focus_or_editing_the_layer() {
            let mut window = matching_layers();
            window.press(Key::Enter);
            assert_eq!(window.editor.canvas.selection, ["b"]);
            assert!(window.ctx.egui_wants_keyboard_input());
            window.chord(Key::Enter, Modifiers::SHIFT);
            assert_eq!(window.editor.canvas.selection, ["a"]);
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("посторонний".into())]);
            window.draw(vec![]);
            assert!(window.controls.contains_key("Посторонний"));
            assert!(!window.controls.contains_key("Метка А"));
            assert_eq!(window.editor.canvas.selection, ["a"]);
            window.press(Key::Enter);
            assert_eq!(window.editor.canvas.selection, ["other"]);
            window.press(Key::Escape);
            assert_eq!(window.editor.canvas.selection, ["other"]);
            assert!(!window.ctx.egui_wants_keyboard_input());
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, super::Command::Write(_)))
            );
        }

        #[test]
        fn selecting_all_search_results_skips_locked_and_hidden_matches() {
            let mut window = matching_layers();
            window.remote(&[
                Operation::set(
                    "a".into(),
                    Properties {
                        locked: Some(true),
                        ..Properties::default()
                    },
                ),
                Operation::set(
                    "other".into(),
                    Properties {
                        name: Some("Метка В".into()),
                        hidden: Some(true),
                        ..Properties::default()
                    },
                ),
            ]);
            window.button("Метка Б");
            window.chord(Key::A, Modifiers::COMMAND);
            assert_eq!(window.editor.canvas.selection, ["b"]);
        }

        #[test]
        fn an_overlarge_filtered_selection_keeps_the_previously_selected_result() {
            let mut window = large_tree();
            window.chord(Key::F, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("КАРТОЧКА".into())]);
            window.draw(vec![]);
            window.button("Карточка 42228");
            window.chord(Key::A, Modifiers::COMMAND);
            assert_eq!(window.editor.canvas.selection, ["c42228"]);
            assert!(!window.commands.try_iter().any(|message| matches!(message, super::Command::Select(selection) if selection.layers.len() > 4096)));
        }

        fn replacement_window() -> Window {
            use etch_core::text::{InlineStyle, TextRange};
            let mut window = Window::new();
            let text = |id: &str, contents: &str, locked: bool| {
                Operation::set(
                    id.into(),
                    Properties {
                        name: Some(format!("Кот {id}")),
                        text: Some(contents.into()),
                        locked: Some(locked),
                        ranges: (id == "event1").then(|| {
                            vec![
                                TextRange {
                                    start: 0,
                                    end: 3,
                                    style: InlineStyle {
                                        weight: Some(700),
                                        ..InlineStyle::default()
                                    },
                                },
                                TextRange {
                                    start: 4,
                                    end: 5,
                                    style: InlineStyle {
                                        italic: Some(true),
                                        ..InlineStyle::default()
                                    },
                                },
                                TextRange {
                                    start: 6,
                                    end: 9,
                                    style: InlineStyle {
                                        fill: Some("#123456".into()),
                                        ..InlineStyle::default()
                                    },
                                },
                            ]
                        }),
                        ..Properties::default()
                    },
                )
            };
            window.remote(&[
                text("event1", "Кот и кОт", false),
                text("event2", "КОТ!", false),
                text("headline", "Кот", true),
            ]);
            window.chord(Key::H, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("КОТ".into())]);
            window.button("Текст");
            window.button("Заменить на");
            window.draw(vec![egui::Event::Text("Пёсик".into())]);
            window.draw(vec![]);
            window
        }

        fn review(window: &mut Window, expected: &[&str]) {
            let nodes = super::inspect_frame(window, vec![])
                .platform_output
                .accesskit_update
                .expect("review")
                .nodes;
            let labels: Vec<_> = nodes
                .iter()
                .filter_map(|(_, node)| node.label().or_else(|| node.value()))
                .collect();
            for label in expected {
                assert!(labels.contains(label), "{label} in {labels:?}");
            }
        }

        #[test]
        fn replace_all_text_keeps_inline_styles_names_and_locked_layers_in_one_undo() {
            use etch_core::{
                document::Kind,
                protocol::{Action, Write},
            };
            let mut window = replacement_window();
            window.button("Заменить все");
            review(
                &mut window,
                &["Текст · эта страница", "Замен 3 · слоёв 2", "Пропущено 1"],
            );
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, super::Command::Write(_)))
            );
            window.button("Применить");
            let mut writes = window.commands.try_iter().filter_map(|cmd| match cmd {
                super::Command::Write(Write {
                    action:
                        Action::Edit {
                            base, operations, ..
                        },
                    ..
                }) => Some((base, operations)),
                _ => None,
            });
            let (base, operations) = writes.next().expect("single write");
            assert!(writes.next().is_none());
            let state = &window.editor.view.state;
            assert_eq!(base, state.revision);
            let applied = state.document.apply(&operations).expect("replacement");
            let before = state.document.layer("event1").expect("old");
            let after = applied.document.layer("event1").expect("new");
            let (Kind::Text { ranges: old, .. }, Kind::Text { text, ranges, .. }) =
                (&before.kind, &after.kind)
            else {
                panic!("text layer")
            };
            assert_eq!(text, "Пёсик и Пёсик");
            assert_eq!(before.name, after.name);
            assert_eq!(
                ranges.iter().map(|r| (r.start, r.end)).collect::<Vec<_>>(),
                [(0, 5), (6, 7), (8, 13)]
            );
            assert!(ranges.iter().zip(old).all(|(a, b)| a.style == b.style));
            assert!(
                matches!(&applied.document.layer("event2").expect("second").kind,Kind::Text{text,..} if text=="Пёсик!")
            );
            assert_eq!(
                applied.document.layer("headline"),
                state.document.layer("headline")
            );
            assert_eq!(
                applied
                    .document
                    .revert(&applied.inverse)
                    .expect("undo")
                    .document,
                state.document
            );
        }

        #[test]
        fn replacing_a_selected_name_preserves_its_content_and_other_results() {
            let mut window = replacement_window();
            window.button("Имена");
            window.button("Кот event2");
            window.button("Заменить");
            review(
                &mut window,
                &["Имена · выбранный слой", "Замен 1 · слоёв 1"],
            );
            window.button("Применить");
            window.commit();
            let doc = &window.editor.view.state.document;
            assert_eq!(doc.layer("event1").expect("first").name, "Кот event1");
            assert_eq!(doc.layer("event2").expect("second").name, "Пёсик event2");
            assert_eq!(window.text("event2"), "КОТ!");
            assert_eq!(window.editor.canvas.selection, ["event2"]);
        }

        #[test]
        fn a_changed_page_invalidates_the_plan_without_dropping_the_replacement_draft() {
            let mut window = replacement_window();
            window.button("Заменить все");
            window.remote(&[Operation::set(
                "event2".into(),
                Properties {
                    text: Some("Чужая правка".into()),
                    ..Properties::default()
                },
            )]);
            window.draw(vec![]);
            assert!(!window.controls.contains_key("Применить"));
            window.button("Заменить все");
            review(&mut window, &["Замен 2 · слоёв 1"]);
            window.button("Применить");
            window.commit();
            assert_eq!(window.text("event1"), "Пёсик и Пёсик");
            assert_eq!(window.text("event2"), "Чужая правка");
        }

        #[test]
        fn control_h_works_inside_the_search_and_escape_cancels_review_before_closing() {
            let mut window = matching_layers();
            window.chord(Key::H, Modifiers::COMMAND);
            window.button("Заменить на");
            window.draw(vec![egui::Event::Text("Ярлык".into())]);
            window.button("Заменить все");
            assert!(window.controls.contains_key("Применить"));
            window.press(Key::Escape);
            assert!(window.controls.contains_key("Заменить все"));
            assert!(window.controls.contains_key("Метка А"));
            window.press(Key::Escape);
            assert!(!window.controls.contains_key("Заменить на"));
            assert!(window.controls.contains_key("Посторонний"));
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, super::Command::Write(_)))
            );
        }

        #[test]
        fn replacing_a_main_keeps_inheriting_copies_and_their_own_inline_ranges() {
            use etch_core::{
                component::{Attribute, Component},
                document::Kind,
                text::{InlineStyle, TextRange},
            };
            let mut window = sample();
            let ops=serde_json::from_value::<Vec<Operation>>(serde_json::json!([
                {"op":"set_typography","id":"labelstyle","style":{"name":"Label","family":"Inter","size":32,"weight":700,"line_height":1.4,"tracking":0}},
                {"op":"insert","parent":"board","layer":{
                    "id":"caption","name":"Caption","bounds":{"x":10,"y":12,"width":200,"height":52},
                    "kind":{"type":"text","text":"Кот и кот","size":18,
                            "ranges":[{"start":0,"end":3,"style":{"typography":"labelstyle"}}]},
                    "fill":"#353535"
                }},
                {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
                {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":600,"y":0}
            ])).expect("main with inherited styles");
            window.remote(&ops);
            let copy = window
                .editor
                .view
                .state
                .document
                .layer("copy")
                .expect("instance")
                .children()[2]
                .id
                .clone();
            let style = InlineStyle {
                italic: Some(true),
                ..InlineStyle::default()
            };
            window.remote(&[Operation::set(
                copy.clone(),
                Properties {
                    ranges: Some(vec![TextRange {
                        start: 4,
                        end: 5,
                        style: style.clone(),
                    }]),
                    ..Properties::default()
                },
            )]);
            window.chord(Key::H, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("Кот".into())]);
            window.button("Текст");
            window.button("Заменить на");
            window.draw(vec![egui::Event::Text("Пёсик".into())]);
            window.button("Заменить все");
            review(&mut window, &["Замен 4 · слоёв 2"]);
            window.button("Применить");
            window.commit();
            let doc = &window.editor.view.state.document;
            let source = doc.layer("caption").expect("main child");
            let Kind::Text { ranges, .. } = &source.kind else {
                panic!("text")
            };
            assert_eq!(
                ranges[0],
                TextRange {
                    start: 0,
                    end: 5,
                    style: InlineStyle {
                        typography: Some("labelstyle".into()),
                        ..InlineStyle::default()
                    }
                }
            );
            let child = doc.layer(&copy).expect("copy child");
            let Component::Instance { overrides, .. } = &child.component else {
                panic!("instance")
            };
            assert!(!overrides.contains(&Attribute::Text));
            let Kind::Text { ranges, .. } = &child.kind else {
                panic!("text")
            };
            assert_eq!(
                ranges,
                [TextRange {
                    start: 6,
                    end: 7,
                    style
                }]
                .as_slice()
            );
            window.remote(&[Operation::set(
                "caption".into(),
                Properties {
                    text: Some("Новый заголовок".into()),
                    ..Properties::default()
                },
            )]);
            let resolved = window.editor.view.scenes[window.editor.page]
                .get(&copy)
                .expect("copy");
            assert!(matches!(&resolved.layer.kind,Kind::Text{text,..} if text=="Новый заголовок"));
        }

        #[test]
        fn replace_all_excludes_imported_mains_and_sources_of_locked_instances() {
            let mut window = sample();
            let ops=serde_json::from_value::<Vec<Operation>>(serde_json::json!([
                {"op":"set","id":"a","fields":{"name":"Метка основы"}},
                {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
                {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":600,"y":0},
                {"op":"set","id":"copy","fields":{"locked":true}},
                {"op":"insert","parent":"sample","layer":{
                    "id":"foreign","name":"Библиотека","bounds":{"x":100,"y":500,"width":200,"height":240},
                    "component":{"type":"main","id":"foreign_card","library":"external"},
                    "kind":{"type":"board","children":[{"id":"foreign_label","name":"Метка извне","bounds":{"x":0,"y":0,"width":100,"height":100},"kind":{"type":"rectangle"},"fill":"#353535"}]},
                    "fill":"#eeeeee"
                }},
                {"op":"insert","parent":"sample","layer":{
                    "id":"free","name":"Метка своя","bounds":{"x":600,"y":500,"width":200,"height":52},
                    "kind":{"type":"rectangle"},"fill":"#123456"
                }}
            ])).expect("protected matches");
            window.remote(&ops);
            window.chord(Key::H, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("Метка".into())]);
            window.button("Заменить на");
            window.draw(vec![egui::Event::Text("Надпись".into())]);
            window.button("Заменить все");
            review(&mut window, &["Замен 1 · слоёв 1", "Пропущено 3"]);
            window.button("Применить");
            window.commit();
            let doc = &window.editor.view.state.document;
            assert_eq!(
                doc.layer("free").expect("independent layer").name,
                "Надпись своя"
            );
            assert_eq!(doc.layer("a").expect("main").name, "Метка основы");
            assert_eq!(
                doc.layer("foreign_label").expect("foreign").name,
                "Метка извне"
            );
        }

        #[test]
        fn a_viewer_can_still_search_inside_text_but_cannot_replace_it() {
            let mut window = Window::new();
            window.editor.actor = etch_core::protocol::Actor::Viewer;
            window.chord(Key::H, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("Волна".into())]);
            window.button("Текст");
            assert!(window.controls.contains_key("Новая волна"));
            assert!(!window.controls.contains_key("Замена"));
            assert!(!window.controls.contains_key("Заменить на"));
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, super::Command::Write(_)))
            );
        }

        #[test]
        fn a_large_replace_all_is_never_split_and_can_be_narrowed_then_undone() {
            let mut window = large_tree();
            window.chord(Key::H, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("КАРТОЧКА".into())]);
            window.button("Заменить на");
            window.draw(vec![egui::Event::Text("Метка".into())]);
            window.button("Заменить все");
            assert!(!window.controls.contains_key("Применить"));
            assert!(
                window
                    .editor
                    .toast
                    .as_ref()
                    .is_some_and(|(text, _)| text.contains("4096"))
            );
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, super::Command::Write(_)))
            );
            window.chord(Key::F, Modifiers::COMMAND);
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("КАРТОЧКА 4".into())]);
            window.button("Заменить все");
            review(&mut window, &["Замен 2229 · слоёв 2229"]);
            window.button("Применить");
            let operations = window
                .commands
                .try_iter()
                .find_map(|cmd| match cmd {
                    super::Command::Write(super::Write {
                        action: super::Action::Edit { operations, .. },
                        ..
                    }) => Some(operations),
                    _ => None,
                })
                .expect("one write");
            assert_eq!(operations.len(), 2229);
            let doc = &window.editor.view.state.document;
            let applied = doc.apply(&operations).expect("bulk edit");
            assert_eq!(
                applied.document.layer("c40001").expect("result").name,
                "Метка0001"
            );
            assert_eq!(applied.document.layer("c39999"), doc.layer("c39999"));
            let restored = applied.document.revert(&applied.inverse).expect("undo");
            assert_eq!(&restored.document, doc);
        }

        #[test]
        fn nudging_the_last_4096_layers_in_a_large_tree_is_one_reversible_edit() {
            let mut window = large_tree();
            window.editor.canvas.selection = (38_133..42_229).map(|i| format!("c{i}")).collect();
            window.draw(vec![]);
            window.press(Key::ArrowRight);
            let operations = window
                .commands
                .try_iter()
                .find_map(|cmd| match cmd {
                    super::Command::Write(super::Write {
                        action: super::Action::Edit { operations, .. },
                        ..
                    }) => Some(operations),
                    _ => None,
                })
                .expect("one write");
            assert_eq!(operations.len(), 4096);
            let doc = &window.editor.view.state.document;
            let applied = doc.apply(&operations).expect("bulk move");
            for id in ["c38133", "c42228"] {
                assert_eq!(
                    applied.document.layer(id).expect("new").bounds.x.to_bits(),
                    (doc.layer(id).expect("old").bounds.x + 1.).to_bits()
                );
            }
            assert_eq!(applied.document.layer("c38132"), doc.layer("c38132"));
            let restored = applied.document.revert(&applied.inverse).expect("undo");
            assert_eq!(&restored.document, doc);
        }

        #[test]
        fn a_locked_text_override_cannot_lose_inherited_inline_styles_to_replace_all() {
            let mut window = replacement_window();
            let ops=serde_json::from_value::<Vec<Operation>>(serde_json::json!([
                {"op":"set","id":"listing","fields":{"component":{"type":"main","id":"poster"}}},
                {"op":"instantiate","component":"poster","parent":"posters","id":"copy","x":900,"y":0}
            ])).expect("a main and a copy");
            window.remote(&ops);
            let copy = window
                .editor
                .view
                .state
                .document
                .layer("copy")
                .expect("instance")
                .children()
                .iter()
                .find(|child| child.component.source() == Some("event1"))
                .expect("caption")
                .id
                .clone();
            window.remote(&[Operation::set(
                copy.clone(),
                Properties {
                    text: Some("Кот и лис".into()),
                    locked: Some(true),
                    ..Properties::default()
                },
            )]);
            let current = |w: &Window| {
                Arc::clone(
                    &w.editor.view.scenes[w.editor.page]
                        .get(&copy)
                        .expect("visible copy")
                        .layer,
                )
            };
            let before = current(&window);
            window.button("Заменить все");
            window.button("Применить");
            window.commit();
            assert_eq!(window.text("event2"), "Пёсик!");
            assert_eq!(current(&window).kind, before.kind);
            assert_eq!(window.text("event1"), "Кот и кОт");
        }

        fn large_tree() -> Window {
            use etch_core::document::{Bounds, Kind, Layer, Page};
            let mut page = Page::new("canvas", "Большая страница");
            let mut total = 0;
            for board in 0u16..143 {
                let mut children = vec![];
                for item in 0u16..295 + u16::from(board < 44) {
                    children.push(Arc::new(Layer::new(
                        &format!("c{total}"),
                        &format!("Карточка {total:05}"),
                        Kind::Rectangle,
                        Bounds::new(
                            f32::from(item % 20) * 55.,
                            f32::from(item / 20) * 50.,
                            50.,
                            40.,
                        ),
                        "#335577",
                    )));
                    total += 1;
                }
                page.layers.push(Arc::new(Layer::new(
                    &format!("b{board}"),
                    &format!("Доска {board}"),
                    Kind::Board { children },
                    Bounds::new(
                        f32::from(board % 13) * 1300.,
                        f32::from(board / 13) * 1000.,
                        1200.,
                        860.,
                    ),
                    "#EEEEEE",
                )));
            }
            let state = Arc::new(Snapshot::new(Document::new("big", "Сцена", vec![page])));
            let mut window = Window::new();
            let view = Arc::new(View::build(state, None).expect("large scene"));
            assert_eq!(view.scenes[0].items.len(), 42_372);
            window.editor.replace_view(view, &window.ctx);
            window.editor.zoom = None;
            window.draw(vec![]);
            window.draw(vec![]);
            window
        }

        #[test]
        fn restoring_one_to_one_after_fit_keeps_the_center_of_the_benchmark() {
            let mut window = grid();
            window.chord(eframe::egui::Key::Num0, eframe::egui::Modifiers::SHIFT);
            let area = window.editor.viewport.expect("visible");
            let (x, y) = window.editor.canvas.world(area, area.center());
            assert!(
                (x - 4160.).abs() < 0.01 && (y - 2560.).abs() < 0.01,
                "{x} {y}"
            );
        }

        #[test]
        fn clicking_a_nested_shape_reveals_its_actual_row_even_below_the_fold() {
            let mut window = grid();
            assert!(!window.controls.contains_key("Text 2"));
            let scene = &window.editor.view.scenes[0];
            let item = scene.get("b56-2").expect("text");
            let area = window.editor.viewport.expect("visible");
            let point = window.editor.canvas.screen(area, item.bounds).center();
            window.click(point.x, point.y);
            window.draw(vec![]);
            assert_eq!(window.editor.canvas.selection, ["b56-2"]);
            let row = window.controls.get("Text 2").expect("reveal selected text");
            assert!(row.x < 318. && (355. ..=980.).contains(&row.y), "{row:?}");
            window.editor.canvas.select("b99", false);
            window.draw(vec![]);
            window.draw(vec![]);
            assert!(window.controls.contains_key("Board 99"));
        }
    }

    mod collaboration {
        use super::{Action, Actor, Command, Event, View, Window, Write};
        use eframe::egui::{Key, Modifiers};
        use etch_core::{protocol::Change, team::Member};
        use std::sync::Arc;

        fn member(id: &str) -> Member {
            Member {
                id: id.into(),
                name: "Редактор".into(),
            }
        }

        fn shortcut(changes: &[(&str, Option<u64>)], redo: bool) -> Option<(u64, u64)> {
            let mut window = Window::new();
            window.editor.member = Some(member("me"));
            let mut state = (*window.editor.view.state).clone();
            for &(id, target) in changes {
                state.revision += 1;
                state.sequence += 1;
                state.history.push(Change {
                    label: "Правка".into(),
                    author: if id == "agent" {
                        Actor::Agent
                    } else {
                        Actor::Designer
                    },
                    member: Some(member(id)),
                    revision: state.revision,
                    sequence: state.sequence,
                    timestamp_ms: 1,
                    undo_of: target,
                });
            }
            window
                .updates
                .send(Event::Updated(Arc::new(
                    View::build(Arc::new(state), Some(&window.editor.view)).expect("view"),
                )))
                .expect("history");
            window.chord(if redo { Key::Y } else { Key::Z }, Modifiers::COMMAND);
            window
                .commands
                .try_iter()
                .find_map(|command| match command {
                    Command::Write(Write {
                        action: Action::Undo { base, revision },
                        ..
                    }) => Some((base, revision)),
                    _ => None,
                })
        }

        #[test]
        fn undo_skips_another_designers_later_edit_even_with_the_same_display_name() {
            assert_eq!(
                shortcut(&[("me", None), ("other", None)], false),
                Some((2, 1))
            );
            assert_eq!(shortcut(&[("other", None)], false), None);
            assert_eq!(
                shortcut(&[("me", None), ("agent", None), ("other", None)], false),
                Some((3, 2))
            );
        }

        #[test]
        fn redo_survives_the_other_designers_edit_but_tracks_their_explicit_reversion() {
            let actions = [("me", None), ("me", Some(1)), ("other", None)];
            assert_eq!(shortcut(&actions, true), Some((3, 2)));
            assert_eq!(shortcut(&[("me", None), ("other", Some(1))], false), None);
            assert_eq!(shortcut(&[("me", None), ("other", Some(1))], true), None);
            assert_eq!(
                shortcut(&[("me", None), ("me", Some(1)), ("other", Some(2))], true),
                None
            );
        }
    }

    mod workspace {
        use super::Window;
        use eframe::egui::Key;

        fn position(window: &Window) -> (f32, f32, f32) {
            let camera = window.editor.canvas.camera;
            let area = window.editor.viewport.expect("visible canvas");
            let (x, y) = camera.world(area.width() / 2., area.height() / 2.);
            (x, y, camera.zoom)
        }

        fn check_position(window: &Window, expected: (f32, f32, f32)) {
            let current = position(window);
            assert!(
                (current.0 - expected.0).abs() < 0.01
                    && (current.1 - expected.1).abs() < 0.01
                    && (current.2 - expected.2).abs() < 0.0001,
                "{current:?} != {expected:?}"
            );
        }

        struct Profile(std::path::PathBuf);

        impl Profile {
            fn new() -> Self {
                let folder = std::env::temp_dir()
                    .join(format!("etch-workspace-{}", etch_core::document::new_id()));
                std::fs::create_dir(&folder).expect("empty test folder");
                Self(folder)
            }

            fn last(&self) -> std::path::PathBuf {
                self.0.join("last-document")
            }

            fn launch(&self, focus: crate::Focus, measure: bool) -> Window {
                let mut window = Window::new();
                self.apply(&mut window, focus, measure);
                window
            }

            fn apply(&self, window: &mut Window, focus: crate::Focus, measure: bool) {
                let (done, _) = std::sync::mpsc::channel();
                let local = crate::workspace::Local::load(
                    &self.last(),
                    &focus,
                    measure,
                    window.editor.actor,
                    done,
                );
                let target = focus.resolve(&window.editor.view).expect("target");
                window.editor.viewport = None;
                window.editor.zoom = Some(crate::Zoom::Fit);
                window.editor.load_workspace(local, &window.ctx);
                target.show(&mut window.editor, false, &window.ctx);
                window.draw(vec![]);
            }

            fn close(&self, window: &mut Window) -> usize {
                use eframe::App as _;
                window.editor.on_exit();
                let mut writes = 0;
                for command in window.commands.try_iter() {
                    if let super::Command::Workspace(job) = command {
                        job.save(&self.last()).expect("persist");
                        writes += 1;
                    }
                }
                writes
            }
        }

        impl Drop for Profile {
            fn drop(&mut self) {
                for name in ["last-document", "workspace.json", "workspace.lock"] {
                    let path = self.0.join(name);
                    if path.is_file() {
                        std::fs::remove_file(path).expect("test file");
                    }
                }
                std::fs::remove_dir(&self.0).expect("no stray temporary files");
            }
        }

        #[test]
        fn closing_and_reopening_restores_cameras_and_preferences_but_no_transient_data() {
            let profile = Profile::new();
            let mut first = profile.launch(crate::Focus::Document, false);
            let page = first.editor.view.state.document.pages[0].id.clone();
            first.editor.canvas.camera.pan(152., -83.);
            let original = position(&first);
            first.editor.go_to("sample");
            first.draw(vec![]);
            first.editor.canvas.camera.zoom_at(210., 354., 1.75);
            first.editor.canvas.camera.pan(83., -492.);
            first.chord(Key::M, eframe::egui::Modifiers::ALT);
            first.press(Key::Comma);
            first.chord(Key::Comma, eframe::egui::Modifiers::SHIFT);
            first.editor.preferences.dynamic = false;
            first.editor.preferences.guides.snap = false;
            first.editor.preferences.guides.grids = false;
            first.editor.canvas.select("a", false);
            first.editor.member = Some(etch_core::team::Member {
                id: "hidden-id".into(),
                name: "private-name".into(),
            });
            first.draw(vec![]);
            let current = position(&first);
            assert_eq!(profile.close(&mut first), 1);
            let bytes = std::fs::read_to_string(profile.0.join("workspace.json")).expect("file");
            for private in [
                "hidden-id",
                "private-name",
                "Прямоугольник",
                "Два прямоугольника",
                "selection",
                "members",
            ] {
                assert!(!bytes.contains(private), "{bytes}");
            }
            let mut reopened = profile.launch(crate::Focus::Document, false);
            assert_eq!(reopened.editor.page, 1);
            assert!(reopened.editor.light);
            assert!(!reopened.editor.preferences.dynamic);
            assert!(!reopened.editor.preferences.guides.snap);
            assert!(!reopened.editor.preferences.guides.grids);
            assert!(!reopened.editor.preferences.pixels.snap);
            assert!(!reopened.editor.preferences.pixels.visible);
            assert_eq!(reopened.editor.canvas.selection.len(), 0);
            check_position(&reopened, current);
            reopened.editor.go_to(&page);
            reopened.draw(vec![]);
            check_position(&reopened, original);
        }

        fn show(window: &mut Window, id: &str, fresh: bool, delete_sample: bool) {
            let mut doc = super::Document::starter();
            doc.id = id.into();
            if delete_sample {
                doc.pages.retain(|page| page.id != "sample");
            }
            let state = std::sync::Arc::new(super::Snapshot::new(doc));
            let view = std::sync::Arc::new(super::View::build(state, None).expect("document"));
            let event = if fresh {
                super::Event::Created(view)
            } else {
                super::Event::Updated(view)
            };
            window.updates.send(event).expect("new view");
            window.draw(vec![]);
        }

        #[test]
        fn each_document_keeps_its_page_but_a_new_document_cannot_inherit_an_old_position() {
            let profile = Profile::new();
            let mut window = profile.launch(crate::Focus::Document, false);
            window.editor.go_to("sample");
            window.draw(vec![]);
            window.editor.canvas.camera.pan(222., -16.);
            let first = position(&window);
            show(&mut window, "copy", false, false);
            assert_eq!(window.editor.page, 0);
            let default = position(&window);
            window.editor.canvas.camera.pan(811., 64.);
            let second = position(&window);
            show(&mut window, "studio", false, false);
            assert_eq!(window.editor.page, 1);
            check_position(&window, first);
            profile.close(&mut window);
            let mut restored = profile.launch(crate::Focus::Document, false);
            assert_eq!(restored.editor.page, 1);
            check_position(&restored, first);
            show(&mut restored, "copy", false, false);
            assert_eq!(restored.editor.page, 0);
            check_position(&restored, second);
            show(&mut restored, "studio", false, true);
            assert_eq!(restored.editor.page, 0);
            show(&mut restored, "copy", true, false);
            assert_eq!(restored.editor.page, 0);
            check_position(&restored, default);
        }

        #[test]
        fn explicit_layers_pages_and_measurements_leave_the_original_camera_and_settings_alone() {
            let profile = Profile::new();
            let mut normal = profile.launch(crate::Focus::Document, false);
            let cover = normal.editor.view.state.document.pages[0].id.clone();
            normal.editor.go_to("sample");
            normal.draw(vec![]);
            normal.editor.canvas.camera.pan(642., 73.);
            normal.chord(Key::M, eframe::egui::Modifiers::ALT);
            normal.press(Key::Backslash);
            let saved = position(&normal);
            profile.close(&mut normal);
            let mut page = profile.launch(crate::Focus::Page(cover), false);
            assert_eq!(page.editor.page, 0);
            assert!(page.editor.preferences.panels);
            assert_eq!(profile.close(&mut page), 0);
            let mut layer = profile.launch(crate::Focus::Layer("a".into()), false);
            assert_eq!(layer.editor.page, 1);
            assert_eq!(layer.editor.canvas.selection, ["a"]);
            assert!(layer.editor.preferences.panels);
            let center = position(&layer);
            assert!((center.0 - 180.).abs() < 0.01);
            assert_eq!(profile.close(&mut layer), 0);
            let mut measurement = profile.launch(crate::Focus::Document, true);
            assert_eq!(measurement.editor.page, 0);
            assert!(!measurement.editor.light);
            assert!(measurement.editor.preferences.panels);
            assert_eq!(profile.close(&mut measurement), 0);
            let restored = profile.launch(crate::Focus::Document, false);
            assert!(restored.editor.light);
            assert!(!restored.editor.preferences.panels);
            check_position(&restored, saved);
        }

        #[test]
        fn a_presentation_or_revoked_guest_does_not_save_a_new_camera() {
            let profile = Profile::new();
            let mut first = profile.launch(crate::Focus::Document, false);
            let original = position(&first);
            profile.close(&mut first);
            for denied in [false, true] {
                let mut window = profile.launch(crate::Focus::Document, false);
                window.editor.canvas.camera.pan(323., -42.);
                let event = if denied {
                    window.editor.member = Some(etch_core::team::Member {
                        id: "guest".into(),
                        name: "guest".into(),
                    });
                    super::Event::Offline(etch_core::team::DENIED.into())
                } else {
                    super::Event::Access(super::Actor::Spectator.into())
                };
                window.updates.send(event).expect("role");
                window.draw(vec![]);
                assert_eq!(profile.close(&mut window), 0);
                let current = profile.launch(crate::Focus::Document, false);
                check_position(&current, original);
            }
        }

        #[test]
        fn closing_a_stale_second_window_does_not_replace_another_windows_view_or_theme() {
            let profile = Profile::new();
            let mut initial = profile.launch(crate::Focus::Document, false);
            profile.close(&mut initial);
            let mut first = profile.launch(crate::Focus::Document, false);
            let mut second = profile.launch(crate::Focus::Document, false);
            first.chord(Key::M, eframe::egui::Modifiers::ALT);
            first.editor.go_to("sample");
            first.draw(vec![]);
            first.editor.canvas.camera.pan(83., -32.);
            let expected = position(&first);
            profile.close(&mut first);
            second.press(Key::Comma);
            profile.close(&mut second);
            let restored = profile.launch(crate::Focus::Document, false);
            assert_eq!(restored.editor.page, 1);
            check_position(&restored, expected);
            assert!(restored.editor.light);
            assert!(!restored.editor.preferences.pixels.snap);
        }

        #[test]
        fn a_thread_link_centers_its_marker_and_leaves_the_normal_page_untouched() {
            use etch_core::protocol::{Anchor, Comment, Thread};
            use std::sync::Arc;
            let profile = Profile::new();
            let mut first = profile.launch(crate::Focus::Document, false);
            first.editor.canvas.camera.pan(120., 16.);
            let cover = position(&first);
            profile.close(&mut first);
            let mut window = Window::new();
            let mut state = (*window.editor.view.state).clone();
            let note = Thread {
                id: "note".into(),
                page: "sample".into(),
                anchor: Anchor::Layer {
                    id: "a".into(),
                    dx: 14.,
                    dy: 22.,
                },
                messages: vec![Comment {
                    author: super::Actor::Designer,
                    member: None,
                    text: "Проверка".into(),
                    timestamp_ms: 1,
                    edited_at_ms: None,
                }],
                resolved: false,
            };
            let target = note.position(&window.editor.view.scenes[1]).expect("pin");
            state.threads.push(note);
            let view = super::View::build(Arc::new(state), None).expect("document");
            window
                .updates
                .send(super::Event::Updated(Arc::new(view)))
                .expect("update");
            window.draw(vec![]);
            let address = "etch://document/studio/page/sample/thread/note"
                .parse()
                .expect("link");
            profile.apply(&mut window, crate::Focus::Thread(address), false);
            assert_eq!(window.editor.page, 1);
            let center = position(&window);
            assert!((center.0 - target.0).abs() < 0.01 && (center.1 - target.1).abs() < 0.01);
            assert!(window.controls.contains_key("Скопировать ссылку для Codex"));
            assert_eq!(profile.close(&mut window), 0);
            let reopened = profile.launch(crate::Focus::Document, false);
            assert_eq!(reopened.editor.page, 0);
            check_position(&reopened, cover);
        }

        #[test]
        fn a_corrupt_camera_does_not_discard_the_page_and_invalid_files_fall_back_to_defaults() {
            use std::fs;
            let profile = Profile::new();
            let file = profile.0.join("workspace.json");
            for bytes in [vec![0xff], vec![b'a'; 129], b"../other".to_vec()] {
                fs::write(profile.last(), bytes).expect("invalid marker");
                assert_eq!(crate::last_document(&profile.last()), None);
            }
            crate::workspace::remember_last(&profile.last(), "studio").expect("save");
            assert_eq!(
                crate::last_document(&profile.last()).as_deref(),
                Some("studio")
            );
            let mut first = profile.launch(crate::Focus::Document, false);
            first.editor.go_to("sample");
            first.draw(vec![]);
            let fitted = position(&first);
            first.editor.canvas.camera.pan(360., -24.);
            first.chord(Key::M, eframe::egui::Modifiers::ALT);
            profile.close(&mut first);
            let mut data: serde_json::Value =
                serde_json::from_slice(&fs::read(&file).expect("settings")).expect("json");
            for (field, invalid) in [("zoom", 0.), ("zoom", 64.01), ("x", 1e20), ("height", -50.)] {
                let value = &mut data["recent"][0]["cameras"]["sample"][field];
                let valid = std::mem::replace(value, invalid.into());
                fs::write(&file, serde_json::to_vec(&data).expect("json")).expect("bad camera");
                let window = profile.launch(crate::Focus::Document, false);
                assert!(window.editor.light);
                assert_eq!(window.editor.page, 1);
                check_position(&window, fitted);
                data["recent"][0]["cameras"]["sample"][field] = valid;
            }
            for bytes in [b"{".to_vec(), vec![b' '; 1_048_577]] {
                fs::write(&file, bytes).expect("bad workspace");
                let mut window = profile.launch(crate::Focus::Document, false);
                assert!(!window.editor.light);
                assert_eq!(window.editor.page, 0);
                window.editor.go_to("sample");
                window.draw(vec![]);
                assert_eq!(profile.close(&mut window), 1);
                assert_eq!(profile.launch(crate::Focus::Document, false).editor.page, 1);
            }
        }

        #[test]
        fn a_settings_write_failure_leaves_the_previous_session_usable() {
            use eframe::App as _;
            use std::fs;
            let profile = Profile::new();
            let mut first = profile.launch(crate::Focus::Document, false);
            first.editor.canvas.camera.pan(120., 16.);
            let previous = position(&first);
            profile.close(&mut first);
            let mut second = profile.launch(crate::Focus::Document, false);
            second.editor.go_to("sample");
            second.draw(vec![]);
            second.editor.on_exit();
            let update = second
                .commands
                .try_iter()
                .find_map(|command| match command {
                    super::Command::Workspace(job) => Some(job),
                    _ => None,
                })
                .expect("queued save");
            let lock = profile.0.join("workspace.lock");
            fs::remove_file(&lock).expect("remove fixture lock");
            fs::create_dir(&lock).expect("simulate unavailable path");
            let result = update.save(&profile.last());
            fs::remove_dir(lock).expect("remove blocked path");
            assert!(result.is_err());
            let restored = profile.launch(crate::Focus::Document, false);
            assert_eq!(restored.editor.page, 0);
            check_position(&restored, previous);
        }

        #[test]
        fn closing_on_an_unchanged_document_still_waits_for_the_previous_queued_save() {
            use eframe::App as _;
            use std::sync::mpsc::{self, TryRecvError};
            let profile = Profile::new();
            let mut initial = profile.launch(crate::Focus::Document, false);
            show(&mut initial, "copy", false, false);
            profile.close(&mut initial);

            let mut window = Window::new();
            let (done, saved) = mpsc::channel();
            let local = crate::workspace::Local::load(
                &profile.last(),
                &crate::Focus::Document,
                false,
                window.editor.actor,
                done,
            );
            window.editor.load_workspace(local, &window.ctx);
            window.draw(vec![]);
            window.editor.canvas.camera.pan(120., 60.);
            let expected = position(&window);
            show(&mut window, "copy", false, false);
            window.editor.on_exit();
            assert_eq!(saved.try_recv(), Err(TryRecvError::Empty));
            for command in window.commands.try_iter() {
                if let super::Command::Workspace(job) = command {
                    job.save(&profile.last()).expect("flush");
                }
            }
            assert_eq!(saved.try_recv(), Err(TryRecvError::Disconnected));
            let reopened = profile.launch(crate::Focus::Document, false);
            check_position(&reopened, expected);
        }

        #[test]
        fn restoring_a_page_after_hiding_panels_keeps_the_same_world_center() {
            let mut window = Window::new();
            let first = window.editor.view.state.document.pages[0].id.clone();
            window.editor.canvas.camera.pan(248., 129.);
            let before = position(&window);
            window.editor.go_to("sample");
            window.draw(vec![]);
            window.press(Key::Backslash);
            window.editor.go_to(&first);
            window.draw(vec![]);
            check_position(&window, before);
        }
    }

    mod document_catalog {
        use super::{Action, Actor, Command, Event, ProjectLocation, Summary, Window, Write};
        use eframe::egui::{self, Key};

        fn entry(id: &str, title: &str, project: Option<(&str, &str)>) -> Summary {
            Summary {
                id: id.into(),
                name: title.into(),
                revision: 3,
                pages: 2,
                project: project.map(|(id, _)| id.to_owned()),
                project_name: project.map(|(_, title)| title.to_owned()),
                location: project.map_or(ProjectLocation::Drafts, |(_, title)| {
                    ProjectLocation::Named(title.into())
                }),
            }
        }

        fn files() -> Vec<Summary> {
            vec![
                entry("studio", "Летний плакат", None),
                entry("01234567-A", "Афиша", Some(("orange", "Студия"))),
                entry("01234567-B", "Афиша", Some(("blue", "Студия"))),
                entry("summer-final", "Фестиваль", Some(("blue", "Студия"))),
            ]
        }

        fn open() -> Window {
            let mut w = Window::new();
            w.updates.send(Event::Catalog(files())).expect("summaries");
            w.updates
                .send(Event::Projects(
                    [
                        ("blue".into(), "Студия".into()),
                        ("orange".into(), "Студия".into()),
                        ("empty".into(), "Пустой".into()),
                    ]
                    .into(),
                ))
                .expect("destinations");
            w.draw(vec![]);
            w.draw(vec![]);
            w
        }

        fn row(w: &Window, fragment: &str) -> Option<String> {
            w.controls
                .keys()
                .find(|label| label.contains("стр.") && label.contains(fragment))
                .cloned()
        }

        #[test]
        fn opening_from_the_welcome_screen_never_loses_the_catalog_after_a_load_error() {
            let mut w = Window::new();
            let document = std::sync::Arc::clone(&w.editor.view);
            w.updates
                .send(Event::Updated(std::sync::Arc::new(
                    super::View::welcome().expect("welcome"),
                )))
                .expect("welcome view");
            w.updates.send(Event::Catalog(files())).expect("directory");
            w.draw(vec![]);
            w.draw(vec![]);
            let broken = row(&w, "Летний плакат").expect("first");
            w.button(&broken);
            w.draw(vec![]);
            assert!(
                !w.controls.contains_key("+   Новый документ"),
                "cannot start a second operation while opening"
            );
            assert!(row(&w, "Афиша").is_none());
            w.updates
                .send(Event::CatalogRefresh(crate::worker::Directory {
                    documents: files(),
                    projects: std::collections::BTreeMap::new(),
                }))
                .expect("directory refreshed before the open reply");
            w.draw(vec![]);
            assert!(row(&w, "Афиша").is_none());
            w.updates
                .send(Event::Notice("Ошибка чтения".into()))
                .expect("failed to open");
            w.draw(vec![]);
            w.draw(vec![]);
            assert!(
                w.editor
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("Ошибка чтения"))
            );
            assert!(w.controls.contains_key("+   Новый документ"));
            let healthy = row(&w, "[01234567-A]").expect("unaffected title");
            w.button(&healthy);
            w.updates.send(Event::Updated(document)).expect("document");
            w.draw(vec![]);
            w.draw(vec![]);
            assert!(!w.editor.view.catalog_only);
            assert!(w.editor.error.is_none());
            assert!(w.controls.contains_key("Афиша"));
            assert_eq!(
                w.commands
                    .try_iter()
                    .filter(|cmd| matches!(cmd, Command::Open(_)))
                    .count(),
                2
            );
        }

        #[test]

        fn automatic_resume_reaches_the_directory_even_if_open_fails_before_the_first_refresh() {
            let mut w = Window::new();
            w.updates
                .send(Event::Updated(std::sync::Arc::new(
                    super::View::welcome().expect("welcome"),
                )))
                .expect("welcome");
            w.draw(vec![]);
            w.commands.try_iter().for_each(drop);
            let start = crate::Focus::Resume("last-good-id".into())
                .resolve(&w.editor.view)
                .expect("deferred open");
            start.show(&mut w.editor, false, &w.ctx);
            w.draw(vec![]);
            assert!(matches!(w.commands.try_recv(),Ok(Command::Open(id)) if id=="last-good-id"));
            assert!(!w.controls.contains_key("+   Новый документ"));
            w.updates
                .send(Event::Notice("inconsistent checkpoint".into()))
                .expect("notice");
            w.draw(vec![]);
            assert!(matches!(w.commands.try_recv(), Ok(Command::Catalog)));
            w.updates.send(Event::Catalog(files())).expect("fallback");
            w.draw(vec![]);
            w.draw(vec![]);
            assert!(row(&w, "Летний плакат").is_some());
            assert!(w.editor.error.as_deref().is_some_and(|s| {
                s.contains("Не удалось открыть документ") && s.contains("checkpoint")
            }));
            assert!(w.editor.view.catalog_only);
            assert!(
                !w.commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, Command::Write(_) | Command::Open(_)))
            );
        }

        #[test]

        fn the_catalog_finds_a_title_or_partial_id_and_opens_the_exact_collision() {
            let mut w = open();
            assert!(
                row(&w, "Летний плакат")
                    .expect("draft")
                    .contains("Черновики")
            );
            assert!(
                row(&w, "[01234567-A]")
                    .expect("orange")
                    .contains("Студия [orange]")
            );
            assert!(
                row(&w, "[01234567-B]")
                    .expect("blue")
                    .contains("Студия [blue]")
            );
            w.button("Поиск документов");
            w.draw(vec![egui::Event::Text(" лЕТНИ ".into())]);
            assert!(row(&w, "Летний").is_some());
            assert!(row(&w, "Афиша").is_none());
            w.chord(Key::A, egui::Modifiers::COMMAND);
            w.draw(vec![egui::Event::Text("567-b".into())]);
            let found = row(&w, "[01234567-B]").expect("partial ID");
            assert!(row(&w, "[01234567-A]").is_none());
            assert!(row(&w, "Летний").is_none());
            w.button(&found);
            assert!(
                w.commands
                    .try_iter()
                    .any(|cmd| matches!(cmd,Command::Open(id) if id=="01234567-B"))
            );
        }

        #[test]
        fn project_filter_includes_empty_projects_but_never_changes_the_create_destination() {
            let mut w = open();
            w.button("Черновики");
            w.button("Студия · orange");
            w.button("Фильтр по проекту");
            w.button("Пустой");
            assert!(row(&w, "Афиша").is_none());
            w.button("Фильтр по проекту");
            w.button("Черновики");
            assert!(row(&w, "Летний").is_some());
            assert!(row(&w, "Фестиваль").is_none());
            w.button("Фильтр по проекту");
            w.button("Студия [blue]");
            assert!(row(&w, "Фестиваль").is_some());
            assert!(row(&w, "Летний").is_none());
            assert!(row(&w, "[01234567-A]").is_none());
            w.button("Фильтр по проекту");
            w.button("Все");
            assert!(row(&w, "[01234567-A]").is_some());
            w.button("+   Новый документ");
            assert!(w.commands.try_iter().any(|cmd| matches!(cmd,
                Command::Write(Write{action:Action::Create{project:Some(id),..},..}) if id=="orange"
            )));
        }

        #[test]
        fn the_catalog_fits_a_compact_window_with_long_names_and_a_creation_project() {
            let mut w = Window::new();
            let title = "Очень длинное название проекта ".repeat(4);
            let documents = (0..60)
                .map(|i| {
                    entry(
                        &format!("item{i}"),
                        &"Макет афиши ".repeat(12),
                        Some(("long", &title)),
                    )
                })
                .collect();
            w.updates.send(Event::Catalog(documents)).expect("catalog");
            w.updates
                .send(Event::Projects([("long".into(), title)].into()))
                .expect("projects");
            w.draw(vec![]);
            w.editor.projects.selected = Some("long".into());
            let mut output = None;
            for _ in 0..4 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(940., 640.),
                    )),
                    ..egui::RawInput::default()
                };
                let mut frame = w.ctx.run_ui(input, |ui| w.editor.workspace(ui));
                frame.textures_delta.clear();
                output = Some(frame);
            }
            let nodes = output
                .expect("window")
                .platform_output
                .accesskit_update
                .expect("controls")
                .nodes;
            for label in [
                "+   Новый документ",
                "Поиск документов",
                "Фильтр по проекту",
                "Команда и проекты",
            ] {
                let rect = nodes
                    .iter()
                    .find_map(|(_, node)| {
                        (node.label() == Some(label))
                            .then(|| node.bounds())
                            .flatten()
                    })
                    .unwrap_or_else(|| panic!("missing {label}"));
                assert!(
                    rect.x0 >= 0. && rect.x1 <= 940. && rect.y0 >= 0. && rect.y1 <= 640.,
                    "{label} {rect:?}"
                );
            }
            let visible = nodes
                .iter()
                .filter(|(_, node)| node.label().is_some_and(|s| s.contains("Макет афиши")))
                .count();
            assert!((3..15).contains(&visible), "{visible} rendered documents");
        }

        #[test]
        fn a_vanished_project_resets_the_filter_and_keeps_the_search_text() {
            let mut w = open();
            w.button("Фильтр по проекту");
            w.button("Студия [orange]");
            w.button("Поиск документов");
            w.draw(vec![egui::Event::Text("Афиша".into())]);
            assert!(row(&w, "[01234567-A]").is_some());
            assert!(row(&w, "[01234567-B]").is_none());
            let mut documents = files();
            documents.remove(1);
            w.updates
                .send(Event::CatalogRefresh(crate::worker::Directory {
                    documents,
                    projects: [("blue".into(), "Студия".into())].into(),
                }))
                .expect("removal");
            w.draw(vec![]);
            assert!(row(&w, "Афиша").expect("visible match").contains("Студия"));
            assert!(row(&w, "Летний плакат").is_none());
            assert!(w.ctx.egui_wants_keyboard_input());
            w.button("Фильтр по проекту");
            assert!(w.controls.contains_key("Все"));
            assert!(!w.controls.contains_key("Студия [orange]"));
        }

        #[test]
        fn rejecting_a_dropped_image_does_not_leave_the_welcome_screen_loading() {
            use std::{path::Path, sync::Arc};
            #[derive(Debug)]
            struct Image;

            impl egui::DroppedFile for Image {
                fn path(&self) -> &Path {
                    Path::new("unsupported.png")
                }

                fn bytes(&self) -> Result<Vec<u8>, String> {
                    panic!("an unopened image must not be read")
                }
            }
            let mut w = Window::new();
            w.updates
                .send(Event::Updated(Arc::new(
                    super::View::welcome().expect("welcome"),
                )))
                .expect("view");
            w.updates.send(Event::Catalog(Vec::new())).expect("empty");
            w.draw(vec![]);
            assert!(w.controls.contains_key("+   Новый документ"));
            let input = egui::RawInput {
                dropped_files: vec![Arc::new(Image)],
                ..egui::RawInput::default()
            };
            let mut frame = w.ctx.run_ui(input, |ui| w.editor.workspace(ui));
            frame.textures_delta.clear();
            w.draw(vec![]);
            assert!(
                w.editor
                    .error
                    .as_deref()
                    .is_some_and(|s| s.contains("Открой документ"))
            );
            assert!(w.controls.contains_key("+   Новый документ"));
        }

        #[test]
        fn direct_guests_never_see_project_choices_or_a_private_document_as_their_draft() {
            use etch_core::team::{Identity, Member};
            let mut w = Window::new();
            w.updates
                .send(Event::Access(Identity {
                    role: Actor::Viewer,
                    member: Some(Member {
                        id: "guest".into(),
                        name: "Аня".into(),
                    }),
                }))
                .expect("direct guest");
            let mut doc = entry("shared", "По ссылке", None);
            doc.location = ProjectLocation::Shared;
            w.updates
                .send(Event::Catalog(vec![doc]))
                .expect("visible document");
            w.draw(vec![]);
            w.draw(vec![]);
            assert!(
                row(&w, "По ссылке")
                    .expect("guest")
                    .contains("Общий доступ")
            );
            w.button("Фильтр по проекту");
            assert!(w.controls.contains_key("Все"));
            assert!(!w.controls.contains_key("Черновики"));
            assert!(!w.controls.contains_key("Команда и проекты"));
            for _ in 0..8 {
                w.draw(vec![]);
            }
            assert!(
                !w.commands
                    .try_iter()
                    .any(|msg| matches!(msg, Command::Catalog | Command::Projects))
            );
        }
    }

    mod team_management {
        #[test]
        fn a_guest_in_an_empty_project_can_create_without_implicitly_publishing_a_starter() {
            let identity = Identity {
                role: Actor::Designer,
                member: Some(Member {
                    id: "anna".into(),
                    name: "Анна".into(),
                }),
            };
            let mut window = catalog(identity);
            window
                .updates
                .send(Event::Updated(std::sync::Arc::new(
                    super::View::welcome().expect("welcome"),
                )))
                .expect("view");
            window
                .updates
                .send(Event::Catalog(Vec::new()))
                .expect("empty");
            window
                .updates
                .send(Event::Projects([("cards".into(), "Плакаты".into())].into()))
                .expect("project");
            window.draw(vec![]);
            window.draw(vec![]);
            assert!(!window.controls.contains_key("Афиша"));
            assert!(window.controls.contains_key("+   Новый документ"));
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, Command::Write(_)))
            );
            window.button("+   Новый документ");
            let document = window
                .commands
                .try_iter()
                .find_map(|message| match message {
                    Command::Write(super::Write {
                        action: super::Action::Create { document, .. },
                        ..
                    }) => Some(document),
                    _ => None,
                })
                .expect("one explicit document creation");
            assert_eq!(document.pages.len(), 1);
            assert_eq!(document.pages[0].layers.len(), 0);
            let state = std::sync::Arc::new(super::Snapshot::new(document));
            let view = super::View::build(state, None).expect("document");
            window
                .updates
                .send(Event::Updated(std::sync::Arc::new(view)))
                .expect("delivery");
            window.draw(vec![]);
            window.draw(vec![]);
            assert!(window.controls.contains_key("Страница 1"));
        }

        #[test]
        fn an_empty_project_in_viewer_mode_can_open_a_document_added_by_another_client() {
            let mut window = catalog(Actor::Viewer.into());
            window
                .updates
                .send(Event::Updated(std::sync::Arc::new(
                    super::View::welcome().expect("welcome"),
                )))
                .expect("view");
            window
                .updates
                .send(Event::Catalog(Vec::new()))
                .expect("empty");
            window.draw(vec![]);
            window.draw(vec![]);
            assert!(!window.controls.contains_key("Афиша"));
            assert!(!window.controls.contains_key("+   Новый документ"));
            window
                .updates
                .send(Event::Catalog(vec![Summary {
                    id: "first".into(),
                    name: "Плакат".into(),
                    location: super::ProjectLocation::Named("Дизайн".into()),
                    project: Some("cards".into()),
                    project_name: Some("Дизайн".into()),
                    pages: 2,
                    revision: 0,
                }]))
                .expect("new document");
            window.draw(vec![]);
            window.draw(vec![]);
            let name = window
                .controls
                .keys()
                .find(|label| label.contains("Плакат"))
                .expect("new title")
                .clone();
            assert!(name.contains("Дизайн"));
            assert!(!name.contains("cards"));
            window.button(&name);
            assert!(
                window
                    .commands
                    .try_iter()
                    .any(|c| matches!(c,Command::Open(id) if id=="first"))
            );
        }

        use super::{Actor, Command, Event, Identity, Reply, Request, Summary, Window};
        use crate::team::{Change, Task, Update};
        use eframe::egui::{self, Key};
        use etch_core::team::{Access, Management, Member, Scope, Team};

        fn catalog(identity: Identity) -> Window {
            let mut window = Window::new();
            window
                .updates
                .send(Event::Access(identity))
                .expect("access");
            window
                .updates
                .send(Event::Catalog(vec![Summary {
                    id: "studio".into(),
                    name: "Макет".into(),
                    location: super::ProjectLocation::Drafts,
                    revision: 1,
                    pages: 1,
                    project: None,
                    project_name: None,
                }]))
                .expect("catalog");
            window.draw(vec![]);
            window.draw(vec![]);
            window
        }

        #[test]
        fn same_named_documents_are_distinct_when_opening_and_granting_access() {
            let mut window = catalog(Actor::Designer.into());
            let mut team = sample();
            let documents = [
                "studio",
                "01234567-A",
                "01234567-B",
                "abcde123-4567",
                "other",
            ]
            .map(|id| {
                team.documents.insert(id.into(), "cards".into());
                Summary {
                    id: id.into(),
                    name: if id == "other" {
                        "Визитка"
                    } else {
                        "Афиша"
                    }
                    .into(),
                    revision: 1,
                    pages: 1,
                    location: super::ProjectLocation::Named("Карточки".into()),
                    project: Some("cards".into()),
                    project_name: Some("Карточки".into()),
                }
            });
            window
                .updates
                .send(Event::Catalog(documents.into()))
                .expect("catalog");
            let check_labels =
                |window: &mut Window| {
                    let labels: Vec<_> = super::inspect_frame(window, vec![])
                        .platform_output
                        .accesskit_update
                        .expect("window")
                        .nodes
                        .into_iter()
                        .filter_map(|(_, node)| {
                            node.label().or_else(|| node.value()).map(str::to_owned)
                        })
                        .collect();
                    for tag in ["studio", "01234567-A", "01234567-B", "abcde123"] {
                        assert!(
                            labels.iter().any(|label| label.contains("Афиша")
                                && label.contains(&format!("[{tag}]"))),
                            "{tag} in {labels:?}"
                        );
                    }
                    assert!(
                        labels
                            .iter()
                            .any(|label| label.contains("Визитка") && !label.contains("other"))
                    );
                };
            window.draw(vec![]);
            window.draw(vec![]);
            check_labels(&mut window);
            window.button("Команда и проекты");
            updated(&mut window, team);
            window.button("Назначения");
            check_labels(&mut window);
            window.button("К документам");
            window.draw(vec![]);
            let copy = window
                .controls
                .keys()
                .find(|label| label.contains("[01234567-B]"))
                .expect("copy")
                .clone();
            window.button(&copy);
            assert!(
                window
                    .commands
                    .try_iter()
                    .any(|command| matches!(command, Command::Open(id) if id == "01234567-B"))
            );
        }

        #[test]
        fn only_the_local_designer_has_access_to_team_management() {
            let owner = catalog(Actor::Designer.into());
            assert!(owner.controls.contains_key("Команда и проекты"));
            let guest = Identity {
                role: Actor::Designer,
                member: Some(Member {
                    id: "guest".into(),
                    name: "Гость".into(),
                }),
            };
            for identity in [
                guest,
                Actor::Agent.into(),
                Actor::Viewer.into(),
                Actor::Commenter.into(),
            ] {
                let window = catalog(identity);
                assert!(!window.controls.contains_key("Команда и проекты"));
            }
        }

        fn sample() -> Team {
            let member = Member {
                id: "guest".into(),
                name: "Анна".into(),
            };
            Team {
                name: "Студия".into(),
                projects: [
                    ("cards".into(), "Карточки".into()),
                    ("posters".into(), "Афиши".into()),
                ]
                .into(),
                documents: [("studio".into(), "cards".into())].into(),
                members: [(
                    member.id.clone(),
                    Access {
                        member,
                        role: Actor::Viewer,
                        scope: Scope::Document("studio".into()),
                    },
                )]
                .into(),
            }
        }

        fn requests(window: &Window) -> Vec<Task> {
            window
                .commands
                .try_iter()
                .filter_map(|cmd| match cmd {
                    Command::Team(task) => Some(task),
                    Command::Write(_) => panic!("a team action must not edit a document"),
                    _ => None,
                })
                .collect()
        }

        fn change(window: &Window) -> Change {
            let [Task::Change { change, .. }] = <[_; 1]>::try_from(requests(window))
                .ok()
                .expect("one team operation")
            else {
                panic!("unexpected team reload");
            };
            change
        }

        fn updated(window: &mut Window, team: Team) {
            window
                .updates
                .send(Event::Team(Ok(Update {
                    team,
                    catalog: None,
                    message: String::new(),
                })))
                .expect("team");
            window.draw(vec![]);
            window.draw(vec![]);
        }

        fn open(team: Team) -> Window {
            let mut window = catalog(Actor::Designer.into());
            window.button("Команда и проекты");
            assert!(matches!(&requests(&window)[..], [Task::Load]));
            updated(&mut window, team);
            window
        }

        #[test]
        fn owner_creates_a_team_and_a_named_project_without_editing_the_document() {
            let mut window = open(Team::default());
            window.draw(vec![egui::Event::Text("Студия".into())]);
            window.button("Создать команду");
            assert!(
                matches!(change(&window), Change::Manage(Management::Init { name }) if name == "Студия")
            );
            updated(
                &mut window,
                Team {
                    name: "Студия".into(),
                    ..Team::default()
                },
            );
            window.button("Новый проект");
            window.draw(vec![egui::Event::Text("Афиши".into())]);
            window.button("Идентификатор проекта");
            window.draw(vec![egui::Event::Text("posters".into())]);
            window.button("Создать проект");
            assert!(
                matches!(change(&window), Change::Manage(Management::Project { id, name }) if id == "posters" && name == "Афиши")
            );
            assert!(window.editor.pending.is_none());
        }

        #[test]
        fn refreshing_assignments_includes_documents_created_while_the_panel_was_open() {
            use num_traits::ToPrimitive as _;

            let mut window = open(sample());
            window.button("Обновить список");
            let load = requests(&window).pop().expect("reload");
            let mut team = sample();
            team.documents.insert("guest-file".into(), "posters".into());
            let mut documents = window.editor.documents.clone().expect("catalog");
            documents.push(Summary {
                id: "guest-file".into(),
                name: "Макет Анны".into(),
                location: super::ProjectLocation::Named("Афиши".into()),
                revision: 1,
                pages: 2,
                project: Some("posters".into()),
                project_name: Some("Афиши".into()),
            });
            let update = load
                .execute(
                    &Actor::Designer.into(),
                    |request| match request {
                        Request::List => Ok(Reply::Catalog(documents.clone())),
                        Request::Manage(Management::List) => Ok(Reply::Team(team.clone())),
                        _ => panic!("a refresh cannot edit the team"),
                    },
                    &|_, _, _, _, _| panic!("unexpected invitation"),
                )
                .expect("reload");
            window
                .updates
                .send(Event::Team(Ok(update)))
                .expect("delivery");
            window.draw(vec![]);
            window.draw(vec![]);
            window.button("Назначения");
            let nodes = super::inspect_frame(&mut window, vec![])
                .platform_output
                .accesskit_update
                .expect("assignments")
                .nodes;
            let title = nodes
                .iter()
                .find_map(|(_, node)| {
                    let label = node.label().or_else(|| node.value())?;
                    label
                        .contains("Макет Анны")
                        .then(|| node.bounds())
                        .flatten()
                })
                .expect("refreshed document");
            let share = nodes
                .iter()
                .find_map(|(_, node)| {
                    let button = node.bounds()?;
                    (node.label() == Some("Дать доступ…")
                        && button.y0 < title.y1
                        && button.y1 > title.y0)
                        .then_some(button)
                })
                .expect("access button on the same row");
            window.click(
                f64::midpoint(share.x0, share.x1).to_f32().expect("x"),
                f64::midpoint(share.y0, share.y1).to_f32().expect("y"),
            );
            window.draw(vec![egui::Event::Text("Коля".into())]);
            window.button("Путь к новому файлу");
            window.draw(vec![egui::Event::Text("reader.etchinvite".into())]);
            window.button("Сохранить приглашение");
            assert!(
                matches!(change(&window), Change::Invite { scope: Scope::Document(id), .. } if id == "guest-file")
            );
        }

        #[test]
        fn moving_a_document_requires_confirmation_and_refreshes_the_assignment_and_revocations() {
            let mut window = open(sample());
            window.button("Назначения");
            window.button("Переместить…");
            window.button("Афиши · posters");
            window.press(Key::Escape);
            assert!(requests(&window).is_empty());
            window.button("Переместить…");
            window.button("Афиши · posters");
            assert!(requests(&window).is_empty());
            window.button("Подтвердить перенос");
            assert!(
                matches!(change(&window), Change::Manage(Management::Move { document, project }) if document == "studio" && project == "posters")
            );
            let mut team = sample();
            team.members.clear();
            team.documents.insert("studio".into(), "posters".into());
            updated(&mut window, team);
            window.button("Участники");
            assert!(!window.controls.contains_key("Отозвать…"));
            window.button("К документам");
            assert_eq!(
                window.editor.documents.as_ref().expect("catalog")[0]
                    .project
                    .as_deref(),
                Some("posters")
            );
        }

        #[test]
        fn document_roles_are_limited_and_neither_role_nor_revocation_is_immediate() {
            let mut window = open(sample());
            window.button("Участники");
            window.button("Изменить роль…");
            assert!(!window.controls.contains_key("Дизайнер"));
            assert!(!window.controls.contains_key("Агент"));
            window.button("Комментатор");
            assert!(requests(&window).is_empty());
            window.button("Подтвердить смену роли");
            assert!(
                matches!(change(&window), Change::Manage(Management::Role { id, role: Actor::Commenter }) if id == "guest")
            );
            let mut team = sample();
            team.members.get_mut("guest").expect("guest").role = Actor::Commenter;
            updated(&mut window, team);
            window.button("Отозвать…");
            window.button("Отмена");
            window.button("Отозвать…");
            assert!(requests(&window).is_empty());
            window.button("Подтвердить отзыв доступа");
            assert!(
                matches!(change(&window), Change::Manage(Management::Revoke { id }) if id == "guest")
            );
        }

        #[test]
        fn document_invitation_preserves_the_path_and_role_after_a_failed_save() {
            let mut window = open(sample());
            window.button("Назначения");
            window.button("Дать доступ…");
            assert!(!window.controls.contains_key("Дизайнер"));
            window.draw(vec![egui::Event::Text("Борис".into())]);
            window.button("Комментатор");
            assert!(window.controls.contains_key("Обзор…"));
            window.button("Путь к новому файлу");
            window.draw(vec![egui::Event::Text("guest.etchinvite".into())]);
            for error in [
                "start a persistent team host before inviting guests",
                "invitation destination already exists",
            ] {
                window.button("Сохранить приглашение");
                assert!(
                    matches!(change(&window), Change::Invite { scope: Scope::Document(id), name, role: Actor::Commenter, path } if id == "studio" && name == "Борис" && path == std::path::Path::new("guest.etchinvite"))
                );
                window
                    .updates
                    .send(Event::Team(Err(error.into())))
                    .expect("error");
                window.draw(vec![]);
                window.draw(vec![]);
            }
            window.button("Отмена");
            window.button("Проекты");
            window.button("Пригласить в проект");
            assert!(window.controls.contains_key("Дизайнер"));
            assert!(window.controls.contains_key("Агент"));
        }

        #[test]
        fn a_late_response_cannot_restore_the_panel_after_a_change_of_identity() {
            let mut window = open(sample());
            window.button("Обновить список");
            assert!(matches!(&requests(&window)[..], [Task::Load]));
            window
                .updates
                .send(Event::Access(Actor::Viewer.into()))
                .expect("change");
            updated(&mut window, sample());
            assert!(!window.controls.contains_key("Команда и проекты"));
            assert!(!window.controls.contains_key("Участники"));
            assert!(!window.controls.contains_key("Новый проект"));
            assert!(requests(&window).is_empty());
        }

        #[test]
        fn a_new_document_grant_after_confirmation_cancels_the_move() {
            let mut initial = sample();
            initial.members.clear();
            let mut window = open(initial);
            window.button("Назначения");
            window.button("Переместить…");
            window.button("Афиши · posters");
            window.button("Подтвердить перенос");
            let task = requests(&window).pop().expect("pending move");
            let update = task
                .execute(
                    &Actor::Designer.into(),
                    |request| match request {
                        Request::ManageAt {
                            before,
                            operation: Management::Move { document, project },
                        } if before.members.is_empty()
                            && document == "studio"
                            && project == "posters" =>
                        {
                            Err(etch_core::team::CONFLICT.into())
                        }
                        Request::List => Ok(Reply::Catalog(
                            window.editor.documents.clone().expect("catalog"),
                        )),
                        Request::Manage(Management::List) => Ok(Reply::Team(sample())),
                        _ => panic!("a new invitation was about to be revoked"),
                    },
                    &|_, _, _, _, _| panic!("unexpected invitation"),
                )
                .expect("reload");
            assert!(update.message.contains("Проверь данные и повтори действие"));
            assert_eq!(update.team, sample());
            window
                .updates
                .send(Event::Team(Ok(update)))
                .expect("response");
            window.draw(vec![]);
            window.draw(vec![]);
            window.button("Участники");
            assert!(window.controls.contains_key("Изменить роль…"));
        }

        #[test]
        fn the_worker_refuses_team_requests_from_guests_even_when_their_role_is_designer() {
            let guest = Identity {
                role: Actor::Designer,
                member: Some(Member {
                    id: "guest".into(),
                    name: "Гость".into(),
                }),
            };
            for identity in [guest, Actor::Agent.into(), Actor::Viewer.into()] {
                let result = Task::Load.execute(
                    &identity,
                    |_| panic!("request from a guest"),
                    &|_, _, _, _, _| panic!("invitation from a guest"),
                );
                assert!(result.is_err());
            }
        }

        #[test]
        fn saving_a_project_invitation_updates_the_public_directory_without_another_request() {
            use std::path::Path;

            let mut team = sample();
            team.projects.remove("posters");
            let mut window = open(team.clone());
            window.button("Пригласить в проект");
            window.draw(vec![egui::Event::Text("Ольга".into())]);
            window.button("Дизайнер");
            window.button("Путь к новому файлу");
            window.draw(vec![egui::Event::Text("designer.etchinvite".into())]);
            window.button("Сохранить приглашение");
            let task = requests(&window).pop().expect("pending invitation");
            let update = task
                .execute(
                    &Actor::Designer.into(),
                    |_| panic!("the executable owns the secret"),
                    &move |before, scope, role, name, path| {
                        assert_eq!(*before, team);
                        assert_eq!(scope, Scope::Project("cards".into()));
                        assert_eq!(role, Actor::Designer);
                        assert_eq!(path, Path::new("designer.etchinvite"));
                        let mut updated = team.clone();
                        let member = Member {
                            id: "new".into(),
                            name,
                        };
                        updated.members.insert(
                            member.id.clone(),
                            Access {
                                member,
                                scope,
                                role,
                            },
                        );
                        Ok(updated)
                    },
                )
                .expect("saved owner invitation");
            assert_eq!(update.team.members["new"].member.name, "Ольга");
            assert_eq!(update.team.members["new"].role, Actor::Designer);
            assert_eq!(
                update.team.members["new"].scope,
                Scope::Project("cards".into())
            );
            assert!(update.message.contains("designer.etchinvite"));
        }
    }

    mod presence {
        use super::{Actor, Command, Event, Window};
        use eframe::egui::{self, Key, Modifiers, Shape, vec2};
        use etch_core::protocol::{Participant, Pointer, ProjectLocation};

        fn cursors(window: &Window) -> Vec<Option<Pointer>> {
            window
                .commands
                .try_iter()
                .filter_map(|command| match command {
                    Command::Presence(pointer) => Some(pointer),
                    Command::Write(_) => panic!("presence must not edit a document"),
                    _ => None,
                })
                .collect()
        }

        fn project() -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window
                .updates
                .send(Event::Location(ProjectLocation::Named("Студия".into())))
                .expect("project");
            window.draw(vec![]);
            assert!(matches!(&cursors(&window)[..], [Some(pointer)] if pointer.page == "sample"));
            window
        }

        fn participants(page: &str) -> Event {
            Event::Participants {
                document: "studio".into(),
                page: page.into(),
                peers: vec![Participant {
                    session: 8,
                    name: "Катя".into(),
                    position: Some((85., 92.)),
                    layers: vec!["a".into()],
                }],
            }
        }

        fn paint(window: &mut Window) -> Vec<Shape> {
            window.editor.receive(&window.ctx);
            let mut output = window
                .ctx
                .run_ui(egui::RawInput::default(), |ui| window.editor.workspace(ui));
            output.textures_delta.clear();
            output.shapes.into_iter().map(|item| item.shape).collect()
        }

        fn captions(shapes: &[Shape]) -> usize {
            shapes
                .iter()
                .filter(|shape| matches!(shape, Shape::Text(text) if text.galley.text() == "Катя"))
                .count()
        }

        #[test]
        fn only_a_project_canvas_sends_world_coordinates_and_changing_pages_hides_old_cursors() {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.draw(vec![]);
            let area = window.editor.viewport.expect("canvas");
            let pos = area.center() + vec2(49., 61.);
            let movement = egui::Event::PointerMoved(pos);
            window.draw(vec![movement.clone()]);
            assert_eq!(cursors(&window).len(), 0);
            window
                .updates
                .send(Event::Location(ProjectLocation::Shared))
                .expect("direct link");
            window.draw(vec![movement.clone()]);
            assert_eq!(cursors(&window).len(), 0);
            window
                .updates
                .send(Event::Location(ProjectLocation::Named("Студия".into())))
                .expect("project");
            window.draw(vec![movement]);
            let expected = window.editor.canvas.world(area, pos);
            assert!(matches!(&cursors(&window)[..], [Some(p)] if p.position == Some(expected)));
            window.draw(vec![egui::Event::PointerMoved(egui::pos2(45., 45.))]);
            assert!(matches!(&cursors(&window)[..], [Some(p)] if p.position.is_none()));
            window.updates.send(participants("sample")).expect("peer");
            assert!(captions(&paint(&mut window)) > 0);
            let first = window.editor.view.state.document.pages[0].id.clone();
            window.editor.go_to(&first);
            window
                .updates
                .send(participants("sample"))
                .expect("late event");
            assert_eq!(captions(&paint(&mut window)), 0);
            assert!(matches!(&cursors(&window)[..], [Some(p)] if p.page == first));
            window
                .updates
                .send(Event::Access(Actor::Spectator.into()))
                .expect("playback only");
            window.draw(vec![]);
            assert_eq!(cursors(&window), [None]);
        }

        #[test]
        fn two_windows_with_different_cameras_agree_on_the_cursor_and_hide_it_during_playback() {
            let mut first = project();
            let mut other = project();
            let area = first.editor.viewport.expect("canvas");
            let pos = area.center() + vec2(56., 37.);
            first.editor.canvas.select("a", false);
            first.draw(vec![egui::Event::PointerMoved(pos)]);
            let mut cursor = None;
            let mut layers = None;
            for command in first.commands.try_iter() {
                match command {
                    Command::Presence(point) => cursor = point,
                    Command::Select(selection) => layers = Some(selection.layers),
                    _ => (),
                }
            }
            let Pointer {
                document,
                page,
                position,
            } = cursor.expect("first window");
            let camera = &mut other.editor.canvas.camera;
            camera.zoom_at(area.width() / 2., area.height() / 2., camera.zoom * 2.);
            let peer = Participant {
                session: 8,
                name: "Катя".into(),
                position,
                layers: layers.expect("selected"),
            };
            other
                .updates
                .send(Event::Participants {
                    document,
                    page,
                    peers: vec![peer],
                })
                .expect("delivery");
            let expected = area.center() + (pos - area.center()) * 2.;
            let shapes = paint(&mut other);
            assert!(shapes.iter().any(|s| matches!(s, Shape::Path(p)
                if p.closed && p.points.len() == 3 && p.points[0].distance(expected) < 0.01)));
            assert_eq!(captions(&shapes), 2);
            other.editor.canvas.camera.pan(area.width() * 2., 0.);
            assert_eq!(captions(&paint(&mut other)), 1);
            cursors(&other);
            let view = std::sync::Arc::clone(&other.editor.view);
            other
                .editor
                .play(&view.state.document.pages[1], &view.scenes[1]);
            assert_eq!(captions(&paint(&mut other)), 0);
            assert_eq!(cursors(&other), [None]);
        }

        #[test]
        fn a_colleague_draws_a_frame_without_stealing_my_selection_or_the_inspector_draft() {
            let mut window = project();
            window.editor.canvas.select("b", false);
            window.draw(vec![]);
            window.button("Имя");
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("Мой слой".into())]);
            let area = window.editor.viewport.expect("area");
            let selected = window.editor.view.scenes[1]
                .get("a")
                .expect("peer selection");
            let expected = window.editor.canvas.screen(area, selected.bounds);
            let border = |s: &Shape| matches!(s, Shape::Path(p) if p.closed && p.points.len() == 4 && p.points.contains(&expected.left_top()) && p.points.contains(&expected.right_bottom()));
            assert!(!paint(&mut window).iter().any(border));
            window.updates.send(participants("sample")).expect("peer");
            let shapes = paint(&mut window);
            assert!(shapes.iter().any(border));
            assert_eq!(captions(&shapes), 2);
            assert_eq!(window.editor.canvas.selection, ["b"]);
            assert!(window.ctx.egui_wants_keyboard_input());
            assert_eq!(cursors(&window).len(), 0);
            window.press(Key::Enter);
            window.commit();
            assert_eq!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer("b")
                    .expect("own layer")
                    .name,
                "Мой слой"
            );
            window
                .updates
                .send(Event::Offline("lost".into()))
                .expect("disconnect");
            let shapes = paint(&mut window);
            assert_eq!(captions(&shapes), 0);
            assert!(!shapes.iter().any(border));
        }
    }

    mod project_headers {
        use super::{Actor, Command, Event, Reply, Request, Session, Window};
        use etch_core::{
            protocol::ProjectLocation,
            transport::{Client, read_packet, write_packet},
        };
        use std::{
            net::{Ipv4Addr, TcpListener, TcpStream},
            sync::Arc,
            time::Duration,
        };

        fn receive(window: &mut Window, event: Event) {
            window.updates.send(event).expect("delivery");
            window.draw(vec![]);
        }

        fn connection(window: &Window) -> (Session, TcpStream, TcpListener) {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("local test service");
            let address = listener.local_addr().expect("address");
            let timeout = Duration::from_secs(2);
            let client = Client::open(move || {
                let stream =
                    TcpStream::connect_timeout(&address, timeout).map_err(|e| e.to_string())?;
                stream
                    .set_read_timeout(Some(timeout))
                    .map_err(|e| e.to_string())?;
                Ok(stream)
            })
            .expect("connect");
            let (service, _) = listener.accept().expect("client");
            service.set_read_timeout(Some(timeout)).expect("timeout");
            let session = Session {
                waiting: None,
                presence: super::super::presence::Presence::default(),
                location: Some(ProjectLocation::Drafts),
                client,
                view: Arc::clone(&window.editor.view),
                last: None,
                identity: Actor::Designer.into(),
                invite: Box::new(|_, _, _, _, _| panic!("unexpected invitation")),
            };
            (session, service, listener)
        }

        #[test]
        fn a_denied_edit_hides_the_guest_document_even_if_the_next_refresh_cannot_connect() {
            use etch_core::team::{Identity, Member};
            let mut window = Window::new();
            let (mut session, mut service, _) = connection(&window);
            session.identity = Identity {
                role: Actor::Designer,
                member: Some(Member {
                    id: "guest".into(),
                    name: "Анна".into(),
                }),
            };
            receive(&mut window, Event::Access(session.identity.clone()));
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            let denied = Err::<Reply, String>(etch_core::team::DENIED.into());
            write_packet(&mut service, &denied).expect("other document restricted");
            let events = session.dispatch(Command::Open("private".into()));
            assert!(
                matches!(read_packet::<Request>(&mut service), Ok(Request::Read {document,..}) if document == "private")
            );
            for event in events {
                receive(&mut window, event);
            }
            assert!(window.controls.contains_key("Два прямоугольника"));
            window.press(eframe::egui::Key::ArrowRight);
            window.press(eframe::egui::Key::ArrowRight);
            let command = window
                .commands
                .try_iter()
                .find(|command| matches!(command, Command::Write(_)))
                .expect("move");
            write_packet(&mut service, &denied).expect("revoked");
            let events = session.dispatch(command);
            assert!(matches!(
                read_packet::<Request>(&mut service),
                Ok(Request::Write(_))
            ));
            drop(service);
            for event in events {
                window.updates.send(event).expect("deliver");
            }
            receive(&mut window, Event::Offline("connection lost".into()));
            assert!(window.controls.contains_key("Другие документы"));
            assert!(!window.controls.contains_key("Два прямоугольника"));
            receive(&mut window, Event::Online);
            assert!(window.controls.contains_key("Два прямоугольника"));
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, Command::Write(_)))
            );
            window.press(eframe::egui::Key::ArrowRight);
            window.commit();
            assert_eq!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer("a")
                    .expect("moved")
                    .bounds
                    .x
                    .to_bits(),
                81f32.to_bits()
            );
        }

        #[test]
        fn a_restored_role_shares_selection_again_only_after_leaving_presentation() {
            let mut window = Window::new();
            window.commands.try_iter().for_each(drop);
            window.editor.canvas.select("event", false);
            window.draw(vec![]);
            let shared = |window: &Window| {
                window
                    .commands
                    .try_iter()
                    .filter(|message| matches!(message, Command::Select(_)))
                    .count()
            };
            assert_eq!(shared(&window), 1);
            receive(&mut window, Event::Access(Actor::Spectator.into()));
            assert_eq!(shared(&window), 0);
            receive(&mut window, Event::Access(Actor::Viewer.into()));
            assert_eq!(shared(&window), 0);
            window.press(eframe::egui::Key::Escape);
            assert_eq!(shared(&window), 1);
            window.draw(vec![]);
            assert_eq!(shared(&window), 0);
        }

        #[test]
        fn a_reconnected_draft_republishes_its_selection_once_without_cursor_traffic() {
            let mut window = Window::new();
            let (mut session, mut service, listener) = connection(&window);
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            window.draw(vec![]);
            let register = |window: &Window, session: &mut Session, stream: &mut TcpStream| {
                let selection = window
                    .commands
                    .try_iter()
                    .filter_map(|command| {
                        if let Command::Select(selection) = command {
                            Some(selection)
                        } else {
                            None
                        }
                    })
                    .last()
                    .expect("MCP selection published");
                assert_eq!(selection.layers, ["a"]);
                write_packet(stream, &Ok::<_, String>(Reply::Selected)).expect("ack");
                session
                    .handle(Command::Select(selection.clone()))
                    .expect("select");
                assert!(
                    matches!(read_packet::<Request>(stream),Ok(Request::Select(sent)) if sent == selection)
                );
            };
            register(&window, &mut session, &mut service);
            drop(service);
            let unchanged = || Ok::<_, String>(Reply::Updates(vec![], ProjectLocation::Drafts));
            let replacement = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("reconnected");
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("timeout");
                assert!(
                    matches!(read_packet::<Request>(&mut stream),Ok(Request::Read{document,..}) if document == "studio")
                );
                write_packet(&mut stream, &unchanged()).expect("unchanged");
                stream
            });
            for event in session.sync().expect("transparent reconnect") {
                window.updates.send(event).expect("deliver");
            }
            let mut service = replacement.join().expect("service");
            window.draw(vec![]);
            register(&window, &mut session, &mut service);
            write_packet(&mut service, &unchanged()).expect("idle sync");
            for event in session.sync().expect("idle") {
                window.updates.send(event).expect("deliver");
            }
            window.draw(vec![]);
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, Command::Select(_) | Command::Presence(_)))
            );
        }

        #[test]
        fn losing_a_guest_document_between_read_and_list_hides_the_document_immediately() {
            use etch_core::team::{DENIED, Identity, Member};
            let mut window = Window::new();
            let (mut session, mut service, _) = connection(&window);
            session.identity = Identity {
                role: Actor::Viewer,
                member: Some(Member {
                    id: "guest".into(),
                    name: "Аня".into(),
                }),
            };
            receive(&mut window, Event::Access(session.identity.clone()));
            let title = ProjectLocation::Named("Студия".into());
            let row = etch_core::protocol::Summary {
                id: "studio".into(),
                name: "Афиша".into(),
                pages: 2,
                revision: 1,
                location: title.clone(),
                project: Some("design".into()),
                project_name: Some("Студия".into()),
            };
            for reply in [
                Reply::Catalog(vec![row]),
                Reply::Updates(Vec::new(), title),
                Reply::Identity(session.identity.clone()),
                Reply::Catalog(Vec::new()),
            ] {
                write_packet(&mut service, &Ok::<_, String>(reply)).expect("response");
            }
            for event in session.handle(Command::Catalog).expect("open") {
                receive(&mut window, event);
            }
            assert!(window.controls.contains_key("Студия"));
            let reason = session
                .sync()
                .err()
                .expect("revoked while the read was in flight");
            assert_eq!(reason, DENIED);
            receive(&mut window, Event::Offline(reason));
            assert!(window.controls.contains_key("Другие документы"));
            assert!(!window.controls.contains_key("Студия"));
            assert!(!window.controls.contains_key("Поиск документов"));
        }

        #[test]
        fn the_welcome_screen_follows_guest_roles_without_polling_for_unavailable_projects() {
            use etch_core::team::{Identity, Member};
            let mut window = Window::new();
            let (mut session, mut service, _) = connection(&window);
            session.view = Arc::new(super::View::welcome().expect("welcome"));
            let identity = |role| Identity {
                role,
                member: Some(Member {
                    id: "guest".into(),
                    name: "Аня".into(),
                }),
            };
            session.identity = identity(Actor::Designer);
            receive(&mut window, Event::Updated(Arc::clone(&session.view)));
            receive(&mut window, Event::Access(session.identity.clone()));
            let mut update = |window: &mut Window, role: Actor| {
                let mut replies = vec![Reply::Identity(identity(role)), Reply::Catalog(Vec::new())];
                if role.can_edit() {
                    replies.push(Reply::Projects([("cards".into(), "Плакаты".into())].into()));
                }
                for reply in replies {
                    write_packet(&mut service, &Ok::<_, String>(reply)).expect("response");
                }
                for event in session.sync().expect("refresh") {
                    receive(window, event);
                }
                assert!(matches!(
                    read_packet::<Request>(&mut service),
                    Ok(Request::Identity)
                ));
                assert!(matches!(
                    read_packet::<Request>(&mut service),
                    Ok(Request::List)
                ));
                if role.can_edit() {
                    assert!(matches!(
                        read_packet::<Request>(&mut service),
                        Ok(Request::Projects)
                    ));
                }
            };
            for role in [Actor::Designer, Actor::Viewer, Actor::Designer] {
                update(&mut window, role);
                assert_eq!(
                    window.controls.contains_key("+   Новый документ"),
                    role.can_edit()
                );
                let drawn = super::inspect_frame(&mut window, vec![]).shapes.iter().any(|entry| {
                    matches!(&entry.shape, eframe::egui::Shape::Text(text) if text.galley.text() == "Проект · Плакаты")
                });
                assert_eq!(drawn, role.can_edit());
            }
        }

        #[test]
        fn an_open_catalog_tracks_project_moves_and_late_results_do_not_reopen_it() {
            use etch_core::protocol::Summary;
            let mut w = Window::new();
            let (mut session, mut service, _) = connection(&w);
            let send = |service: &mut TcpStream, reply: Reply| {
                write_packet(service, &Ok::<_, String>(reply)).expect("response");
            };
            let catalog = |project: &str, title: &str| {
                Reply::Catalog(vec![Summary {
                    id: "studio".into(),
                    name: "Плакат".into(),
                    revision: 0,
                    pages: 2,
                    project: Some(project.into()),
                    project_name: Some(title.into()),
                    location: ProjectLocation::Named(title.into()),
                }])
            };
            let projects = || {
                Reply::Projects(
                    [
                        ("blue".into(), "Витрина".into()),
                        ("archive".into(), "Архив".into()),
                    ]
                    .into(),
                )
            };
            let check = |service: &mut TcpStream| {
                assert!(matches!(read_packet::<Request>(service), Ok(Request::List)));
                assert!(matches!(
                    read_packet::<Request>(service),
                    Ok(Request::Projects)
                ));
            };
            send(&mut service, catalog("blue", "Витрина"));
            send(&mut service, projects());
            for event in session.handle(Command::Catalog).expect("open") {
                receive(&mut w, event);
            }
            check(&mut service);
            w.draw(vec![]);
            w.button("Черновики");
            w.button("Витрина · blue");
            w.button("Поиск документов");
            w.draw(vec![eframe::egui::Event::Text("Плак".into())]);
            let mut refresh = |service: &mut TcpStream, read: &str, id: &str, title: &str| {
                send(
                    service,
                    Reply::Updates(vec![], ProjectLocation::Named(read.into())),
                );
                send(service, catalog(id, title));
                send(service, projects());
                let events = session.sync().expect("refresh");
                assert!(matches!(
                    read_packet::<Request>(service),
                    Ok(Request::Read { .. })
                ));
                check(service);
                events
            };
            // A second move between the two replies returns the file to its old project.
            for event in refresh(&mut service, "Архив", "blue", "Витрина") {
                receive(&mut w, event);
            }
            assert!(w.controls.contains_key("Витрина"));
            for event in refresh(&mut service, "Архив", "archive", "Архив") {
                receive(&mut w, event);
            }
            assert!(
                w.controls
                    .keys()
                    .any(|label| label.contains("Плакат") && label.contains("Архив"))
            );
            assert!(w.controls.contains_key("Архив"));
            assert!(w.controls.contains_key("Витрина · blue"));
            assert!(w.ctx.egui_wants_keyboard_input());
            let delayed = refresh(&mut service, "Витрина", "blue", "Витрина");
            w.press(eframe::egui::Key::Escape);
            assert!(w.controls.contains_key("Поиск документов"));
            w.press(eframe::egui::Key::Escape);
            for command in w.commands.try_iter() {
                if !matches!(command, Command::Select(_) | Command::Presence(_)) {
                    session.handle(command).expect("close");
                }
            }
            for event in delayed {
                receive(&mut w, event);
            }
            assert!(!w.controls.contains_key("Поиск документов"));
            assert!(w.controls.contains_key("Витрина"));
            send(
                &mut service,
                Reply::Updates(vec![], ProjectLocation::Named("Витрина".into())),
            );
            assert!(session.sync().expect("closed").is_empty());
            assert!(matches!(
                read_packet::<Request>(&mut service),
                Ok(Request::Read { .. })
            ));
        }

        #[test]
        fn idle_sync_receives_project_changes_without_requesting_the_catalog_or_rebuilding_a_scene()
        {
            let window = Window::new();
            let (mut session, mut service, _) = connection(&window);
            let location = ProjectLocation::Named("Студия".into());
            let update = || Ok::<_, String>(Reply::Updates(Vec::new(), location.clone()));
            let mut sync = |session: &mut Session, response| {
                write_packet(&mut service, &response).expect("reply");
                let delivered = session.handle(Command::Refresh);
                assert!(matches!(
                    read_packet::<Request>(&mut service).expect("request"),
                    Request::Read { document, after: Some(sequence) }
                        if document == "studio" && sequence == window.editor.view.state.sequence
                ));
                delivered
            };
            assert!(
                matches!(&sync(&mut session, update()).expect("moved")[..], [Event::Location(current)] if current == &location)
            );
            assert!(
                sync(&mut session, update())
                    .expect("same location")
                    .is_empty()
            );
            assert!(sync(&mut session, Err("forbidden: access revoked".into())).is_err());
            assert!(
                matches!(&sync(&mut session, update()).expect("access restored")[..], [Event::Location(current)] if current == &location)
            );
            let cursor = Command::Presence(Some(etch_core::protocol::Pointer {
                document: "studio".into(),
                page: "sample".into(),
                position: Some((14., 12.)),
            }));
            session.handle(cursor).expect("join project");
            let now = std::time::Instant::now();
            assert_eq!(session.presence.delay(now), Some(Duration::ZERO));
            let detached = Ok(Reply::Updates(Vec::new(), ProjectLocation::Drafts));
            assert!(matches!(
                &sync(&mut session, detached).expect("left project")[..],
                [Event::Location(ProjectLocation::Drafts)]
            ));
            assert_eq!(session.presence.delay(now), None);
            assert!(Arc::ptr_eq(&session.view, &window.editor.view));
        }

        #[test]
        fn moving_a_document_updates_its_header_without_replacing_the_view_or_selection() {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            window.draw(vec![]);
            assert!(window.controls.contains_key("ЧЕРНОВИКИ"));
            let view = Arc::clone(&window.editor.view);
            let long = "Витрина цифровых продуктов для интернет-магазина";
            receive(
                &mut window,
                Event::Location(ProjectLocation::Named(long.into())),
            );
            assert!(window.controls.contains_key(long));
            assert!(!window.controls.contains_key("ЧЕРНОВИКИ"));
            assert!(Arc::ptr_eq(&view, &window.editor.view));
            assert_eq!(window.editor.canvas.selection, ["a"]);
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, Command::Catalog))
            );
            window.button(long);
            assert!(
                window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, Command::Catalog))
            );
        }

        #[test]
        fn an_interrupted_connection_preserves_the_last_location_but_revocation_hides_it() {
            let mut window = Window::new();
            receive(
                &mut window,
                Event::Access(etch_core::team::Identity {
                    role: Actor::Viewer,
                    member: Some(etch_core::team::Member {
                        id: "reader".into(),
                        name: "Анна".into(),
                    }),
                }),
            );
            receive(
                &mut window,
                Event::Location(ProjectLocation::Named("Студия".into())),
            );
            receive(&mut window, Event::Offline("connection lost".into()));
            assert!(window.controls.contains_key("Студия"));
            receive(
                &mut window,
                Event::Offline("forbidden: access revoked".into()),
            );
            assert!(!window.controls.contains_key("Студия"));
            receive(&mut window, Event::Offline("connection lost".into()));
            assert!(!window.controls.contains_key("Студия"));
            assert!(window.controls.contains_key("Другие документы"));
            assert!(!window.controls.contains_key("Открыть документы"));
            receive(&mut window, Event::Location(ProjectLocation::Shared));
            receive(&mut window, Event::Online);
            assert!(window.controls.contains_key("ОБЩИЙ ДОСТУП"));
            assert!(!window.controls.contains_key("ЧЕРНОВИКИ"));
            receive(
                &mut window,
                Event::Location(ProjectLocation::Named("Макеты".into())),
            );
            assert!(window.controls.contains_key("Макеты"));
        }
    }

    mod rounded_corners {
        use super::{Actor, Command, Event, Window, copied};
        use eframe::egui::{self, Key, Modifiers};
        use etch_core::{edit::Operation, tokens::Slot};
        use serde_json::{Value, json};

        fn sample(id: &str, data: Value) -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            let ops = serde_json::from_value::<Vec<Operation>>(data).expect("fixture");
            window.remote(&ops);
            window.editor.canvas.select(id, false);
            window.draw(vec![]);
            window
        }

        fn type_text(window: &mut Window, name: &str, text: &str) {
            window.button(name);
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text(text.into())]);
        }

        #[test]
        fn editing_one_reflected_corner_keeps_the_other_three_and_publishes_clockwise_css() {
            let mut window = sample(
                "a",
                json!([
                    {"op":"set","id":"a","fields":{"radii":[4,8,12,16],"transform":{"flip_x":true}}}
                ]),
            );
            type_text(&mut window, "Верхний левый угол", "7,5");
            window.press(Key::Enter);
            window.commit();
            let layer = window.editor.view.state.document.layer("a").expect("raw");
            assert_eq!(
                layer.corner_values().map(f32::to_bits),
                [4., 7.5, 12., 16.].map(f32::to_bits)
            );
            window
                .updates
                .send(Event::Access(Actor::Viewer.into()))
                .expect("viewer");
            window.draw(vec![]);
            assert!(
                copied(&mut window, "Скопировать CSS")
                    .contains("border-radius: 4px 7.5px 12px 16px;")
            );
        }

        #[test]
        fn a_mixed_selection_can_replace_all_radii_even_when_the_first_corner_already_matches() {
            let mut window = sample(
                "a",
                json!([
                    {"op":"set","id":"a","fields":{"radii":[4,8,12,16]}},
                    {"op":"set","id":"b","fields":{"radius":4}}
                ]),
            );
            window.editor.canvas.selection = vec!["a".into(), "b".into()];
            window.draw(vec![]);
            type_text(&mut window, "Радиус", "4");
            window.press(Key::Enter);
            window.commit();
            for id in ["a", "b"] {
                let layer = window.editor.view.state.document.layer(id).expect("layer");
                assert!(layer.radii.is_none());
                assert_eq!(layer.radius.to_bits(), 4f32.to_bits());
            }
        }

        #[test]
        fn editing_a_corner_cannot_silently_remove_a_new_token_with_the_same_value() {
            let mut window = sample(
                "a",
                json!([
                    {"op":"set_tokens","library":{"sets":[{"name":"Base","tokens":{
                        "Акцент":{"type":"color","value":"#122233"},"Плакат":{"type":"color","value":"#778899"},
                        "first":{"type":"number","value":12},"other":{"type":"number","value":12}
                    }}],"themes":[{"name":"Day","sets":["Base"]}],"active":"Day"}},
                    {"op":"set","id":"a","fields":{"radii":[4,8,12,16],"bindings":{"radius_bottom_right":"first"}}}
                ]),
            );
            type_text(&mut window, "Нижний правый угол", "25");
            window.remote(
                &[serde_json::from_value(json!({"op":"set","id":"a","fields":{
                    "bindings":{"radius_bottom_right":"other"}
                }}))
                .expect("rebound")],
            );
            window.press(Key::Enter);
            assert!(
                window
                    .editor
                    .error
                    .as_deref()
                    .is_some_and(|text| text.contains("уже изменилось"))
            );
            assert!(
                window
                    .commands
                    .try_iter()
                    .all(|c| !matches!(c, Command::Write(_)))
            );
        }

        #[test]
        fn detaching_a_shared_radius_keeps_local_corners_and_unrelated_inherited_tokens() {
            let mut window = sample(
                "copy",
                json!([
                    {"op":"set_tokens","library":{"sets":[{"name":"Base","tokens":{
                        "Акцент":{"type":"color","value":"#122233"},"Плакат":{"type":"color","value":"#778899"},
                        "round":{"type":"number","value":18},"local":{"type":"number","value":7}
                    }}],"themes":[{"name":"Day","sets":["Base"]}],"active":"Day"}},
                    {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"},"radius":2}},
                    {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":750,"y":0},
                    {"op":"set","id":"board","fields":{"bindings":{"radius":"round","radius_top_left":"local","fill":"Акцент"}}},
                    {"op":"set","id":"copy","fields":{"transform":{"flip_x":true}}}
                ]),
            );
            window.button("Отвязать · Радиус");
            window.commit();
            let view = &window.editor.view;
            let shown = &view.scenes[1].get("copy").expect("resolved").layer;
            assert_eq!(
                shown.corner_values().map(f32::to_bits),
                [7., 18., 18., 18.].map(f32::to_bits)
            );
            let raw = view.state.document.layer("copy").expect("instance");
            assert_eq!(
                raw.corner_values().map(f32::to_bits),
                [2., 18., 18., 18.].map(f32::to_bits)
            );
            assert_eq!(raw.bindings.len(), 1);
            assert_eq!(raw.bindings[&Slot::RadiusTopLeft].name(), "local");
            window.button("Отвязать · Верхний правый угол");
            window.commit();
            let view = &window.editor.view;
            let raw = view.state.document.layer("copy").expect("instance");
            assert!(raw.bindings.is_empty());
            assert_eq!(
                raw.corner_values().map(f32::to_bits),
                [7., 18., 18., 18.].map(f32::to_bits)
            );
            assert_eq!(
                view.scenes[1].get("copy").expect("resolved").layer.fill,
                "#122233"
            );
        }

        #[test]
        fn a_single_corner_preserves_the_remaining_inherited_references_and_raw_fallbacks() {
            let mut window = sample(
                "copy",
                json!([
                    {"op":"set_tokens","library":{"sets":[{"name":"Base","tokens":{
                    "Акцент":{"type":"color","value":"#122233"},"Плакат":{"type":"color","value":"#778899"},
                    "round":{"type":"number","value":18},"paint":{"type":"color","value":"#778899"}
                    }}],"themes":[{"name":"Day","sets":["Base"]}],"active":"Day"}},
                    {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"},"radius":2}},
                    {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":750,"y":0},
                    {"op":"set","id":"board","fields":{"bindings":{"radius":"round","fill":"paint"}}}
                ]),
            );
            window.button("По углам");
            type_text(&mut window, "Нижний левый угол", "7");
            window.press(Key::Enter);
            window.commit();
            let view = &window.editor.view;
            let raw = view.state.document.layer("copy").expect("instance");
            assert_eq!(
                raw.corner_values().map(f32::to_bits),
                [2., 2., 2., 7.].map(f32::to_bits)
            );
            assert_eq!(raw.bindings.len(), 3);
            assert!(!raw.bindings.contains_key(&Slot::RadiusBottomLeft));
            let shown = &view.scenes[1].get("copy").expect("resolved").layer;
            assert_eq!(
                shown.corner_values().map(f32::to_bits),
                [18., 18., 18., 7.].map(f32::to_bits)
            );
            assert_eq!(shown.fill, "#778899");
            type_text(&mut window, "Радиус", "9");
            window.press(Key::Enter);
            window.commit();
            let uniform = &window.editor.view.scenes[1]
                .get("copy")
                .expect("uniform")
                .layer;
            assert_eq!(
                uniform.corner_values().map(f32::to_bits),
                [9.; 4].map(f32::to_bits)
            );
            assert!(uniform.radii.is_none());
            assert_eq!(uniform.bindings.len(), 1);
        }

        #[test]
        fn a_parallel_corner_change_preserves_unrelated_input_and_rejects_a_collision() {
            let mut window = sample(
                "a",
                json!([{"op":"set","id":"a","fields":{"radii":[1,2,3,4]}}]),
            );
            type_text(&mut window, "Нижний правый угол", "24");
            window.remote(&[serde_json::from_value(
                json!({"op":"set","id":"a","fields":{"radii":[1,12,3,4]}}),
            )
            .expect("other corner")]);
            window.press(Key::Enter);
            window.commit();
            let raw = window
                .editor
                .view
                .state
                .document
                .layer("a")
                .expect("merged");
            assert_eq!(
                raw.corner_values().map(f32::to_bits),
                [1., 12., 24., 4.].map(f32::to_bits)
            );
            type_text(&mut window, "Нижний правый угол", "2");
            window.remote(&[serde_json::from_value(
                json!({"op":"set","id":"a","fields":{"radii":[1,12,11,4]}}),
            )
            .expect("same corner")]);
            window.press(Key::Enter);
            assert!(
                window
                    .editor
                    .error
                    .as_deref()
                    .is_some_and(|text| text.contains("уже изменилось"))
            );
            assert!(
                window
                    .commands
                    .try_iter()
                    .all(|c| !matches!(c, Command::Write(_)))
            );
        }
    }

    mod responsive_layout {
        use super::{Action, Command, Window, Write};
        use eframe::egui::{Event, Key, Modifiers};
        use etch_core::{
            document::Document,
            edit::{Operation, Properties},
            layout::{Cell, Layout, Track},
            scene::Scene,
            tokens::Slot,
        };
        use serde_json::{Value, json};

        fn sample(id: &str, data: Value) -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            let ops = serde_json::from_value::<Vec<Operation>>(data).expect("fixture");
            window.remote(&ops);
            window.editor.canvas.select(id, false);
            window.draw(Vec::new());
            window
        }

        fn grid(id: &str) -> Window {
            sample(
                id,
                json!([
                    {"op":"set","id":"board","fields":{"layout":{"type":"grid",
                        "columns":[{"type":"fraction","value":1},{"type":"fraction","value":1}],
                        "rows":[{"type":"pixels","value":120},{"type":"pixels","value":240}]}}},
                    {"op":"set","id":"a","fields":{"item":{"width":"fill","height":"fill"}}},
                    {"op":"set","id":"b","fields":{"hidden":true}}
                ]),
            )
        }

        fn type_text(window: &mut Window, key: &str, text: &str) {
            window.button(key);
            window.chord(Key::A, Modifiers::COMMAND);
            if text.is_empty() {
                window.press(Key::Backspace);
            } else {
                window.draw(vec![Event::Text(text.into())]);
            }
        }

        fn enter(window: &mut Window, key: &str, text: &str) {
            type_text(window, key, text);
            window.press(Key::Enter);
        }

        fn no_write(window: &Window) {
            assert!(
                window
                    .commands
                    .try_iter()
                    .all(|c| !matches!(c, Command::Write(_)))
            );
            assert!(window.editor.pending.is_none());
        }

        fn edit(window: &Window) -> Vec<Operation> {
            let operations = window
                .commands
                .try_iter()
                .find_map(|command| {
                    if let Command::Write(Write {
                        action:
                            Action::Edit {
                                base, operations, ..
                            },
                        ..
                    }) = command
                    {
                        assert_eq!(base, window.editor.view.state.revision);
                        Some(operations)
                    } else {
                        None
                    }
                })
                .expect("one layout change");
            assert!(
                window
                    .commands
                    .try_iter()
                    .all(|c| !matches!(c, Command::Write(_)))
            );
            operations
        }

        fn scene(doc: &Document) -> Scene {
            Scene::for_document(doc, &doc.pages[1]).expect("layout")
        }

        #[test]
        fn removing_a_middle_track_repositions_cells_and_restores_every_span_in_one_undo() {
            let mut window = sample(
                "board",
                json!([
                    {"op":"set","id":"board","fields":{"layout":{"type":"grid",
                        "columns":[{"type":"pixels","value":100},{"type":"pixels","value":80},{"type":"fraction","value":1}]}}},
                    {"op":"set","id":"a","fields":{"item":{"width":"fill","cell":{"column":1,"row":1,"column_span":2}}}},
                    {"op":"set","id":"b","fields":{"item":{"width":"fill","cell":{"column":3,"row":1}}}}
                ]),
            );
            window.button("Удалить колонку 2");
            let before = &window.editor.view.state.document;
            let changed = before.apply(&edit(&window)).expect("remove column");
            let view = scene(&changed.document);
            let first = view.get("a").expect("first");
            let second = view.get("b").expect("second");
            assert_eq!(first.layer.item.cell.expect("cell").column_span, 1);
            assert_eq!(second.layer.item.cell.expect("cell").column, 2);
            assert_eq!(
                (first.bounds.width, second.bounds.x, second.bounds.width),
                (100., 100., 540.)
            );
            assert_eq!(
                &changed
                    .document
                    .revert(&changed.inverse)
                    .expect("undo")
                    .document,
                before
            );
        }

        #[test]
        fn overriding_an_instances_padding_detaches_only_that_slot_and_keeps_inherited_token_values()
         {
            let mut window = sample(
                "copy",
                json!([
                    {"op":"set_tokens","library":{"sets":[{"name":"Base","tokens":{
                        "Акцент":{"type":"color","value":"#122233"},"Плакат":{"type":"color","value":"#778899"},
                        "space":{"type":"number","value":20},"inset":{"type":"number","value":4}
                    }}],"themes":[{"name":"Day","sets":["Base"]}],"active":"Day"}},
                    {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"},
                        "layout":{"type":"flex","settings":{"gap":{"column":7},"padding":{"left":9}}}}},
                    {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":750,"y":0},
                    {"op":"set","id":"board","fields":{"bindings":{"column_gap":"space","padding_left":"inset"}}}
                ]),
            );
            let labels = super::inspect_frame(&mut window, Vec::new())
                .platform_output
                .accesskit_update
                .expect("inspector")
                .nodes;
            for edge in ["Слева", "Справа", "Сверху", "Снизу"] {
                assert_eq!(
                    labels
                        .iter()
                        .filter(|(_, node)| node.label() == Some(edge))
                        .count(),
                    1,
                    "{edge}"
                );
            }
            enter(&mut window, "Слева", "31");
            let before = &window.editor.view.state.document;
            let changed = before.apply(&edit(&window)).expect("override");
            let copy = changed.document.layer("copy").expect("raw copy");
            assert_eq!(copy.bindings[&Slot::ColumnGap].name(), "space");
            assert!(!copy.bindings.contains_key(&Slot::PaddingLeft));
            assert_eq!(copy.layout.settings().expect("fallback").gap.column, 7.);
            let view = scene(&changed.document);
            let current = view
                .get("copy")
                .expect("copy")
                .layer
                .layout
                .settings()
                .expect("flex");
            assert_eq!((current.padding.left, current.gap.column), (31., 20.));
            assert_eq!(
                view.get("board")
                    .expect("main")
                    .layer
                    .layout
                    .settings()
                    .expect("flex")
                    .padding
                    .left,
                4.
            );
            assert_eq!(
                &changed
                    .document
                    .revert(&changed.inverse)
                    .expect("undo")
                    .document,
                before
            );
        }

        #[test]
        fn explicit_cell_alignment_is_visible_in_the_scene_and_the_copied_css() {
            let mut window = sample(
                "a",
                json!([
                    {"op":"set","id":"board","fields":{"layout":{"type":"grid",
                        "columns":[{"type":"fraction","value":1}],"rows":[{"type":"pixels","value":360}],
                        "settings":{"justify_items":"center"}}}},
                    {"op":"set","id":"a","fields":{"item":{"cell":{"column":1,"row":1},"align":"end"}}},
                    {"op":"set","id":"b","fields":{"hidden":true}}
                ]),
            );
            window.button("В ячейке по X");
            window.button("В конце");
            window.commit();
            let child = window.editor.view.scenes[1].get("a").expect("a");
            assert_eq!((child.bounds.x, child.bounds.y), (440., 180.));
            window.button("ОСМОТР");
            let css = super::copied(&mut window, "Скопировать CSS");
            assert!(
                css.contains("align-self: end;") && css.contains("justify-self: end;"),
                "{css}"
            );
            window.editor.canvas.select("board", false);
            window.draw(Vec::new());
            let css = super::copied(&mut window, "Скопировать CSS");
            assert!(css.contains("justify-items: center;"), "{css}");
        }

        #[test]
        fn board_grid_controls_add_hide_edit_switch_and_remove_an_overlay_without_moving_children()
        {
            let mut window = sample(
                "board",
                json!([
                    {"op":"set","id":"board","fields":{"name":"Сетки"}}
                ]),
            );
            let original = window.editor.view.state.document.clone();
            window.button("+ Сетка");
            window.commit();
            let board = |window: &Window| {
                serde_json::to_value(
                    window
                        .editor
                        .view
                        .state
                        .document
                        .layer("board")
                        .expect("board"),
                )
                .expect("board data")
            };
            assert_eq!(board(&window)["grids"][0]["size"], 16.);
            enter(&mut window, "Шаг сетки", "18,75");
            window.commit();
            assert_eq!(board(&window)["grids"][0]["size"], 18.75);
            window.button("Показать сетку");
            window.commit();
            assert_eq!(board(&window)["grids"][0]["display"], false);
            window.button("Показать сетку");
            window.commit();
            window.button("Вид сетки");
            window.button("Колонки");
            window.commit();
            enter(&mut window, "Количество", "5");
            window.commit();
            enter(&mut window, "Поле сетки", "12,5");
            window.commit();
            enter(&mut window, "Интервал сетки", "4");
            window.commit();
            let columns = &board(&window)["grids"][0];
            assert_eq!(columns["type"], "column");
            assert_eq!(columns["size"], 5);
            assert_eq!(columns["margin"], 12.5);
            assert_eq!(columns["gutter"], 4.);
            assert_eq!(
                window.editor.view.state.document.layer("a"),
                original.layer("a")
            );
            window.button("Убрать сетку");
            window.commit();
            assert_eq!(window.editor.view.state.document, original);
        }

        #[test]
        fn board_grid_controls_reject_invalid_sizes_and_a_remote_replacement_of_the_same_slot() {
            let mut window = sample(
                "board",
                json!([
                    {"op":"set","id":"board","fields":{"grids":[{"type":"square","size":20}]}}
                ]),
            );
            enter(&mut window, "Шаг сетки", "0");
            no_write(&window);
            type_text(&mut window, "Шаг сетки", "27");
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"board","fields":{"grids":[{"type":"square","size":46}]}}
                ]))
                .expect("other editor"),
            );
            window.press(Key::Enter);
            no_write(&window);
            let current = &window
                .editor
                .view
                .state
                .document
                .layer("board")
                .expect("board")
                .grids;
            assert_eq!(serde_json::to_value(current).expect("grid")[0]["size"], 46.);
            enter(&mut window, "Шаг сетки", "32");
            window.commit();
        }

        #[test]
        fn grid_track_edits_reflow_a_nested_flex_at_three_widths_without_detaching_tokens() {
            let mut window = sample(
                "board",
                json!([
                    {"op":"set_tokens","library":{"sets":[{"name":"Base","tokens":{
                        "Акцент":{"type":"color","value":"#122233"},"Плакат":{"type":"color","value":"#778899"},
                        "space":{"type":"number","value":20}
                    }}],"themes":[{"name":"Day","sets":["Base"]}],"active":"Day"}},
                    {"op":"set","id":"board","fields":{"layout":{"type":"grid",
                        "columns":[{"type":"fraction","value":1},{"type":"fraction","value":1}],
                        "rows":[{"type":"pixels","value":220}],"settings":{"gap":{"column":6}}},
                        "bindings":{"column_gap":"space"}}},
                    {"op":"set","id":"a","fields":{"item":{"width":"fill","cell":{"column":1,"row":1}}}},
                    {"op":"set","id":"b","fields":{"hidden":true}},
                    {"op":"insert","parent":"board","layer":{"id":"toolbar","name":"Toolbar","kind":{"type":"board","children":[
                        {"id":"right","name":"Right","kind":{"type":"rectangle"},"bounds":{"x":0,"y":0,"width":110,"height":24},"fill":"#2255FF"},
                        {"id":"left","name":"Left","kind":{"type":"rectangle"},"bounds":{"x":0,"y":0,"width":110,"height":24},"fill":"#2255FF"}
                    ]},"bounds":{"x":0,"y":0,"width":100,"height":80},"fill":"#FEFEFE","layout":{"type":"flex","wrap":true,
                    "settings":{"gap":{"column":12,"row":8},"lines":"start"}},
                    "item":{"width":"fill","cell":{"column":2,"row":1}}}}
                ]),
            );
            enter(&mut window, "Колонка 1", "25%");
            let before = &window.editor.view.state.document;
            let changed = before.apply(&edit(&window)).expect("grid track");
            let board = changed.document.layer("board").expect("board");
            assert_eq!(board.bindings[&Slot::ColumnGap].name(), "space");
            assert_eq!(board.layout.settings().expect("settings").gap.column, 6.);
            for (width, extent, top) in [(240., 160., 32.), (400., 280., 0.), (720., 520., 0.)] {
                let doc = changed
                    .document
                    .apply(&[Operation::set(
                        "board".into(),
                        Properties {
                            width: Some(width),
                            ..Properties::default()
                        },
                    )])
                    .expect("resize")
                    .document;
                let view = scene(&doc);
                assert!(
                    (view.get("toolbar").expect("toolbar").bounds.width - extent).abs() < 0.001
                );
                assert!((view.get("right").expect("right").bounds.y - top).abs() < 0.001);
            }
            assert_eq!(
                &changed
                    .document
                    .revert(&changed.inverse)
                    .expect("undo")
                    .document,
                before
            );
            assert_eq!(window.editor.canvas.selection, ["board"]);
        }

        #[test]
        fn track_units_and_invalid_sizes_use_document_limits() {
            let mut window = grid("board");
            for (key, value) in [
                ("Колонка 1", "84px"),
                ("Колонка 2", "2,5fr"),
                ("Строка 1", "auto"),
                ("Строка 2", "50%"),
            ] {
                enter(&mut window, key, value);
                window.commit();
            }
            let board = window
                .editor
                .view
                .state
                .document
                .layer("board")
                .expect("board");
            let Layout::Grid { columns, rows, .. } = &board.layout else {
                panic!("grid")
            };
            assert_eq!(
                columns,
                &[Track::Pixels { value: 84. }, Track::Fraction { value: 2.5 }]
            );
            assert_eq!(rows, &[Track::Auto, Track::Percent { value: 50. }]);
            for invalid in ["0fr", "101%", "-1px", "inf", "1em", "100001px"] {
                enter(&mut window, "Колонка 1", invalid);
                no_write(&window);
                assert!(window.editor.error.is_some(), "{invalid}");
            }
            type_text(&mut window, "Колонка 1", "90px");
            window.press(Key::Escape);
            no_write(&window);
        }

        #[test]
        fn grid_cell_coordinates_and_spans_can_return_to_automatic_placement() {
            let mut window = grid("a");
            window.button("Задать ячейку");
            window.commit();
            for (key, value) in [("Строка", "2"), ("Колонок", "2")] {
                enter(&mut window, key, value);
                window.commit();
            }
            let child = window.editor.view.scenes[1].get("a").expect("a");
            assert_eq!(
                child.layer.item.cell,
                Some(Cell {
                    column: 1,
                    row: 2,
                    column_span: 2,
                    row_span: 1
                })
            );
            assert_eq!(
                (child.bounds.y, child.bounds.width, child.bounds.height),
                (120., 640., 240.)
            );
            for invalid in ["0", "257", "1.5"] {
                enter(&mut window, "Строк", invalid);
                no_write(&window);
            }
            window.button("Задать ячейку");
            window.commit();
            let child = window.editor.view.scenes[1].get("a").expect("auto");
            assert!(child.layer.item.cell.is_none());
            assert_eq!(
                (child.bounds.y, child.bounds.width, child.bounds.height),
                (0., 320., 120.)
            );
        }

        #[test]
        fn a_rebound_gap_conflicts_even_if_the_new_token_resolves_to_the_same_number() {
            let mut window = sample(
                "board",
                json!([
                    {"op":"set_tokens","library":{"sets":[{"name":"Base","tokens":{
                        "Акцент":{"type":"color","value":"#122233"},"Плакат":{"type":"color","value":"#778899"},
                        "before":{"type":"number","value":12},"after":{"type":"number","value":12}
                    }}],"themes":[{"name":"Day","sets":["Base"]}],"active":"Day"}},
                    {"op":"set","id":"board","fields":{"layout":{"type":"flex"},"bindings":{"column_gap":"before"}}}
                ]),
            );
            type_text(&mut window, "По X", "18");
            let remote =
                serde_json::from_value::<Operation>(json!({"op":"set","id":"board","fields":{
                    "bindings":{"column_gap":"after"}
                }}))
                .expect("rebind");
            window.remote(&[remote]);
            window.press(Key::Enter);
            no_write(&window);
            assert!(
                window
                    .editor
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("По X"))
            );
        }

        #[test]
        fn switching_arrangement_preserves_both_gaps_padding_and_alignment() {
            let mut window = sample(
                "board",
                json!([
                    {"op":"set","id":"board","fields":{"layout":{"type":"flex","settings":{
                        "padding":{"left":8,"right":27,"bottom":2,"top":5},"gap":{"column":22,"row":5},
                        "align":"center","justify":"space_between","lines":"end"
                    }}}}
                ]),
            );
            let expected = window
                .editor
                .view
                .state
                .document
                .layer("board")
                .expect("board")
                .layout
                .settings()
                .copied();
            for mode in ["Grid", "Flex"] {
                window.button(mode);
                window.commit();
                let board = window
                    .editor
                    .view
                    .state
                    .document
                    .layer("board")
                    .expect("board");
                assert_eq!(board.layout.settings().copied(), expected);
            }
        }

        #[test]
        fn edits_to_a_stale_track_never_replace_an_agents_layout() {
            let mut window = grid("board");
            type_text(&mut window, "Колонка 1", "100px");
            let update=serde_json::from_value::<Operation>(json!({"op":"set","id":"board","fields":{
                    "layout":{"type":"grid","columns":[{"type":"pixels","value":80},{"type":"fraction","value":1}]}
                }})).expect("agent");
            window.remote(&[update]);
            window.press(Key::Enter);
            no_write(&window);
            assert!(
                window
                    .editor
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("Колонка 1"))
            );
        }

        #[test]
        fn flex_limits_and_margins_survive_an_unrelated_change_and_accept_clearing() {
            let mut window = sample(
                "a",
                json!([
                    {"op":"set","id":"board","fields":{"layout":{"type":"flex"}}},
                    {"op":"set","id":"a","fields":{"item":{"width":"fill","min_width":70}}},
                    {"op":"set","id":"b","fields":{"hidden":true}}
                ]),
            );
            type_text(&mut window, "Макс. ширина", "240");
            let update =
                serde_json::from_value::<Operation>(json!({"op":"set","id":"a","fields":{"item":{
                    "width":"fill","min_width":80,"margin":{"left":11}
                }}}))
                .expect("agent");
            window.remote(&[update]);
            window.press(Key::Enter);
            window.commit();
            enter(&mut window, "Отступ сверху", "13,5");
            window.commit();
            let layer = window.editor.view.scenes[1].get("a").expect("constrained");
            assert_eq!(
                (layer.bounds.x, layer.bounds.y, layer.bounds.width),
                (11., 13.5, 240.)
            );
            assert_eq!(layer.layer.item.min_width, Some(80.));
            enter(&mut window, "Мин. ширина", "300");
            no_write(&window);
            assert!(window.editor.error.is_some());
            enter(&mut window, "Макс. ширина", "");
            window.commit();
            let layer = window.editor.view.scenes[1].get("a").expect("clear");
            assert_eq!(layer.bounds.width, 629.);
            assert!(layer.layer.item.max_width.is_none());
        }
    }

    mod pages {
        use super::{Command, Window};
        use eframe::egui::{self, Key, Modifiers, PointerButton};
        use etch_core::{document::Page, edit::Operation, protocol::Actor};

        const POSTERS: &str = "Афиша";
        const SAMPLE: &str = "Два прямоугольника";

        fn context(window: &mut Window, label: &str) {
            let pos = window.controls[label];
            for pressed in [true, false] {
                window.draw(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Secondary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]);
            }
            window.draw(vec![]);
        }

        fn more(window: &mut Window) {
            let edits = (1..=15)
                .map(|i| Operation::AddPage {
                    page: Page::new(&format!("extra{i}"), &format!("Доски {i}")),
                    index: None,
                })
                .collect::<Vec<_>>();
            window.remote(&edits);
        }

        fn visible(window: &Window, label: &str) {
            let row = window.controls[label];
            assert!(
                (136. ..=288.).contains(&row.y) && row.x < 318.,
                "{label} {row:?}"
            );
        }

        fn no_write(window: &Window) {
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, Command::Write(_)))
            );
        }

        #[test]
        fn duplicate_from_an_inactive_page_opens_the_copy_without_redirecting_the_source() {
            let mut window = Window::new();
            window.editor.canvas.select("cover", false);
            window.draw(vec![]);
            context(&mut window, SAMPLE);
            window.button("Дублировать страницу");
            window.commit();
            let doc = &window.editor.view.state.document;
            assert_eq!(doc.pages.len(), 3);
            assert_eq!(window.editor.page, 2);
            assert_ne!(doc.pages[2].id, "sample");
            assert_ne!(doc.pages[2].layers[0].id, "board");
            assert_eq!(doc.pages[1].layers[0].id, "board");
            assert_eq!(window.editor.canvas.selection.len(), 0);
            visible(&window, &doc.pages[2].name);
        }

        #[test]
        fn context_moves_and_dragging_keep_the_active_page_and_selection() {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            window.draw(vec![]);
            context(&mut window, SAMPLE);
            window.button("Переместить выше");
            window.commit();
            assert_eq!(window.editor.page, 0);
            assert_eq!(window.editor.canvas.selection, ["a"]);
            let from = window.controls[SAMPLE];
            let to = window.controls[POSTERS] + egui::vec2(0., 8.);
            window.drag(from, to);
            window.commit();
            assert_eq!(window.editor.view.state.document.pages[0].id, "posters");
            assert_eq!(window.editor.page, 1);
            assert_eq!(window.editor.canvas.selection, ["a"]);
            let from = window.controls[SAMPLE];
            let to = window.controls[POSTERS] - egui::vec2(0., 8.);
            window.drag(from, to);
            window.commit();
            assert_eq!(window.editor.page, 0);
            assert_eq!(window.editor.canvas.selection, ["a"]);
        }

        #[test]
        fn changing_active_page_scrolls_the_virtual_list_without_making_an_edit() {
            let mut window = Window::new();
            more(&mut window);
            window.editor.go_to("extra15");
            window.draw(vec![]);
            visible(&window, "Доски 15");
            window.button("Предыдущая страница");
            assert_eq!(window.editor.page, 15);
            visible(&window, "Доски 14");
            window.button("Следующая страница");
            assert_eq!(window.editor.page, 16);
            window.editor.go_to("posters");
            window.draw(vec![]);
            visible(&window, POSTERS);
            window.remote(&[serde_json::from_value(
                serde_json::json!({"op":"reorder_page","id":"posters","index":16}),
            )
            .expect("move")]);
            visible(&window, POSTERS);
            assert_eq!(window.editor.page, 16);
            no_write(&window);
        }

        #[test]
        fn context_rename_accepts_enter_and_escapes_without_renaming_another_page() {
            let mut window = Window::new();
            context(&mut window, SAMPLE);
            window.button("Переименовать страницу");
            window.draw(vec![egui::Event::Text("  Обложки ".into())]);
            window.press(Key::Enter);
            window.commit();
            assert_eq!(window.editor.view.state.document.pages[1].name, "Обложки");
            assert_eq!(window.editor.page, 0);
            // Separate the menu item click from the double click on the page.
            let now = window.ctx.input(|input| input.time);
            window.draw_at(vec![], Some(now + 1.));
            window.button("Обложки");
            window.button("Обложки");
            assert!(window.ctx.egui_wants_keyboard_input());
            window.draw(vec![egui::Event::Text("Отмена".into())]);
            window.press(Key::Escape);
            assert_eq!(window.editor.page, 1);
            no_write(&window);
        }

        #[test]
        fn a_concurrent_rename_does_not_get_overwritten_when_the_field_loses_focus() {
            let mut window = Window::new();
            context(&mut window, SAMPLE);
            window.button("Переименовать страницу");
            window.draw(vec![egui::Event::Text("Черновик".into())]);
            window.remote(&[Operation::RenamePage {
                id: "sample".into(),
                name: "От команды".into(),
            }]);
            window.press(Key::Enter);
            no_write(&window);
            assert_eq!(
                window.editor.view.state.document.pages[1].name,
                "От команды"
            );
            assert!(
                window
                    .editor
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("уже изменилось"))
            );
        }

        #[test]
        fn a_concurrent_page_change_cancels_the_drag_and_keeps_navigation_available() {
            let mut window = Window::new();
            let start = window.controls[SAMPLE];
            let end = window.controls[POSTERS] - egui::vec2(0., 6.);
            let button = |pressed, pos| egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            window.draw(vec![egui::Event::PointerMoved(start), button(true, start)]);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            window.remote(&[Operation::AddPage {
                page: Page::new("third", "Ещё одна"),
                index: Some(1),
            }]);
            window.draw(vec![button(false, end)]);
            no_write(&window);
            window.button("Следующая страница");
            assert_eq!(
                window.editor.view.state.document.pages[window.editor.page].id,
                "third"
            );
        }

        #[test]
        fn following_a_thread_reveals_its_page_even_after_a_remote_reorder() {
            let mut window = Window::new();
            more(&mut window);
            window.remote(&[serde_json::from_value(
                serde_json::json!({"op":"reorder_page","id":"sample","index":16}),
            )
            .expect("reorder")]);
            let thread = etch_core::protocol::Thread {
                id: "note".into(),
                page: "sample".into(),
                anchor: etch_core::protocol::Anchor::Layer {
                    id: "a".into(),
                    dx: 14.,
                    dy: 22.,
                },
                messages: vec![etch_core::protocol::Comment {
                    author: Actor::Designer,
                    member: None,
                    text: "Проверка".into(),
                    timestamp_ms: 1,
                    edited_at_ms: None,
                }],
                resolved: false,
            };
            window.editor.visit(&thread);
            window.draw(vec![]);
            visible(&window, SAMPLE);
            assert_eq!(window.editor.page, 16);
            let area = window.editor.viewport.expect("visible");
            let center = window.editor.canvas.world(area, area.center());
            assert_eq!(
                Some(center),
                thread.position(&window.editor.view.scenes[16])
            );
            no_write(&window);
        }

        #[test]
        fn dragging_to_the_edge_scrolls_to_an_offscreen_destination() {
            let mut window = Window::new();
            more(&mut window);
            let start = window.controls[POSTERS];
            let end = egui::pos2(start.x, 284.);
            let button = |pressed, pos| egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            window.draw(vec![egui::Event::PointerMoved(start), button(true, start)]);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let now = window.ctx.input(|input| input.time);
            for frame in 1..=70 {
                window.draw_at(vec![], Some(now + f64::from(frame) / 60.));
            }
            visible(&window, "Доски 15");
            window.draw(vec![button(false, end)]);
            window.commit();
            assert_eq!(window.editor.page, 16);
            assert_eq!(window.editor.view.state.document.pages[16].id, "posters");
            visible(&window, POSTERS);
        }

        #[test]
        fn the_linked_library_remains_navigable_but_has_no_page_actions() {
            use etch_core::library::{Mode, sync};
            use std::sync::Arc;
            let mut window = Window::new();
            let mut state = (*window.editor.view.state).clone();
            let mut master = state
                .document
                .apply(
                    &serde_json::from_value::<Vec<Operation>>(serde_json::json!([
                        {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}}
                    ]))
                    .expect("component"),
                )
                .expect("main")
                .document;
            "library".clone_into(&mut master.id);
            "Карточки".clone_into(&mut master.name);
            state.document = sync(&state.document, &master, 1, Mode::Link)
                .expect("link")
                .document;
            state.revision += 1;
            let view = super::View::build(Arc::new(state), Some(&window.editor.view))
                .expect("linked view");
            window
                .updates
                .send(super::Event::Updated(Arc::new(view)))
                .expect("delivery");
            window.draw(vec![]);
            context(&mut window, "Карточки");
            for label in [
                "Переместить выше",
                "Дублировать страницу",
                "Удалить страницу",
                "Переименовать страницу",
            ] {
                assert!(!window.controls.contains_key(label));
            }
            window.drag(window.controls["Карточки"], window.controls[POSTERS]);
            window.button("Карточки");
            assert_eq!(window.editor.page, 2);
            assert!(!window.controls.contains_key("Имя страницы"));
            no_write(&window);
        }

        #[test]
        fn viewer_can_switch_pages_but_cannot_edit_or_drag_them() {
            let mut window = Window::new();
            window
                .updates
                .send(super::Event::Access(Actor::Viewer.into()))
                .expect("viewer");
            window.draw(vec![]);
            context(&mut window, SAMPLE);
            for label in [
                "Дублировать страницу",
                "Удалить страницу",
                "Переименовать страницу",
            ] {
                assert!(!window.controls.contains_key(label));
            }
            window.drag(
                window.controls[SAMPLE],
                window.controls[POSTERS] - egui::vec2(0., 9.),
            );
            window.button(SAMPLE);
            assert_eq!(window.editor.page, 1);
            no_write(&window);
        }
    }

    fn scroll_inspector(window: &mut Window) {
        use eframe::egui::{self, Event, Modifiers, pos2, vec2};
        window.draw(vec![
            Event::PointerMoved(pos2(1470., 610.)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., -1800.),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: Modifiers::NONE,
            },
        ]);
        for _ in 0..6 {
            window.draw(Vec::new());
        }
    }

    mod export_presets {
        use super::{Window, scroll_inspector};
        use eframe::egui::{Event, Key, Modifiers};
        use etch_core::exports::{Format, Preset, Size};

        fn sample() -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            window.draw(vec![]);
            scroll_inspector(&mut window);
            window
        }

        fn presets(window: &Window) -> &[Preset] {
            &window
                .editor
                .view
                .state
                .document
                .layer("a")
                .expect("selected")
                .exports
        }

        fn type_text(window: &mut Window, key: &str, text: &str) {
            window.button(key);
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![Event::Text(text.into())]);
        }

        fn enter(window: &mut Window, key: &str, text: &str) {
            type_text(window, key, text);
            window.press(Key::Enter);
            window.commit();
        }

        #[test]
        fn invalid_or_concurrently_replaced_settings_do_not_overwrite_the_other_edit() {
            let mut window = sample();
            window.button("+ Формат");
            window.commit();
            scroll_inspector(&mut window);
            type_text(&mut window, "Суффикс", "../logo");
            window.press(Key::Enter);
            assert!(window.editor.pending.is_none());
            assert_eq!(presets(&window)[0].suffix, "");
            type_text(&mut window, "Суффикс", "-old");
            let change: etch_core::edit::Operation = serde_json::from_value(serde_json::json!({
                "op":"set","id":"a","fields":{"exports":[{"format":"svg","suffix":"-new"}]}
            }))
            .expect("other editor");
            window.remote(&[change]);
            window.press(Key::Enter);
            assert!(window.editor.pending.is_none());
            assert_eq!(presets(&window)[0].suffix, "-new");
            assert_eq!(presets(&window)[0].format, Format::Svg);
            assert!(
                window
                    .commands
                    .try_iter()
                    .all(|message| !matches!(message, super::Command::Write(_)))
            );
            window
                .updates
                .send(super::Event::Access(
                    etch_core::protocol::Actor::Viewer.into(),
                ))
                .expect("view only");
            window.draw(vec![]);
            assert!(!window.controls.contains_key("+ Формат"));
            assert!(window.controls.contains_key("По настройкам слоёв…"));
        }

        #[test]
        fn the_inspector_adds_and_edits_multiple_outputs_without_applying_them_to_neighbors() {
            let mut window = sample();
            window.button("+ Формат");
            window.commit();
            assert_eq!(presets(&window).len(), 1);
            assert_eq!(presets(&window)[0].format, Format::Png);
            assert_eq!(presets(&window)[0].size, Size::Scale(1.));
            scroll_inspector(&mut window);
            enter(&mut window, "Суффикс", "@1.5x");
            enter(&mut window, "Масштаб, ×", "1,5");
            window.button("Формат файла");
            window.button("JPEG");
            window.commit();
            scroll_inspector(&mut window);
            enter(&mut window, "Качество, %", "81");
            assert_eq!(presets(&window)[0].suffix, "@1.5x");
            assert_eq!(presets(&window)[0].quality, Some(81));
            assert_eq!(presets(&window)[0].size, Size::Scale(1.5));
            window.button("+ Формат");
            window.commit();
            scroll_inspector(&mut window);
            assert_eq!(presets(&window).len(), 2);
            window.button("Размер файла №2");
            window.button("Точно");
            window.commit();
            enter(&mut window, "Ширина, px №2", "64");
            enter(&mut window, "Высота, px №2", "72");
            assert_eq!(presets(&window)[1].size, Size::Exact(64, 72));
            window.button("Удалить формат №2");
            window.commit();
            assert_eq!(presets(&window).len(), 1);
            assert_eq!(presets(&window)[0].quality, Some(81));
            assert_eq!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer("b")
                    .expect("other")
                    .exports
                    .len(),
                0
            );
        }
    }

    mod file_dialogs {
        use super::{Command, Window};
        use crate::files::Dialog;
        use etch_core::{
            document::new_id,
            protocol::{Action, Write},
        };
        use serde_json::{Value, json};
        use std::{
            fs,
            path::PathBuf,
            time::{Duration, Instant},
        };
        use zip::{ZipWriter, write::SimpleFileOptions};

        struct Fixture(PathBuf);

        impl Drop for Fixture {
            fn drop(&mut self) {
                fs::remove_file(&self.0).expect("release temporary archive");
            }
        }

        fn two_files() -> Fixture {
            let path = std::env::temp_dir().join(format!("etch-{}.penpot", new_id()));
            let mut zip = ZipWriter::new(fs::File::create_new(&path).expect("archive"));
            let mut write = |path: &str, value: &Value| {
                zip.start_file(path, SimpleFileOptions::default())
                    .expect("zip entry");
                serde_json::to_writer(&mut zip, value).expect("fixture");
            };
            let files = ["alpha", "beta"].map(|id| json!({"id":id,"name":"Афиша"}));
            write(
                "manifest.json",
                &json!({"version":1,"type":"penpot/export-files","files":files}),
            );
            for (id, file) in ["alpha", "beta"].into_iter().zip(files) {
                write(&format!("files/{id}.json"), &file);
                write(
                    &format!("files/{id}/pages/{id}.json"),
                    &json!({"id":id,"name":id,"index":0}),
                );
                let root = "00000000-0000-0000-0000-000000000000";
                write(
                    &format!("files/{id}/pages/{id}/{root}.json"),
                    &json!({"id":root,"type":"frame","shapes":[]}),
                );
            }
            zip.finish().expect("finish");
            Fixture(path)
        }

        fn wait(window: &mut Window) {
            let deadline = Instant::now() + Duration::from_secs(8);
            while matches!(window.editor.dialog, Some(Dialog::Waiting { .. }))
                && Instant::now() < deadline
            {
                window.draw(vec![]);
            }
            window.draw(vec![]);
            assert!(window.editor.error.is_none(), "{:?}", window.editor.error);
        }

        #[test]
        fn opening_an_archive_at_launch_previews_the_choices_without_creating_a_document() {
            let source = two_files();
            let mut window = Window::new();
            window
                .updates
                .send(super::Event::Updated(std::sync::Arc::new(
                    super::View::welcome().expect("welcome"),
                )))
                .expect("update");
            window.draw(vec![]);
            let target = crate::Focus::Import(source.0.clone())
                .resolve(&window.editor.view)
                .expect("archive target");
            target.show(&mut window.editor, false, &window.ctx);
            wait(&mut window);
            assert!(window.controls.contains_key("Афиша · alpha"));
            window.button("Афиша · beta");
            wait(&mut window);
            assert!(window.controls.contains_key("Импортировать"));
            window.press(eframe::egui::Key::Escape);
            assert!(window.editor.dialog.is_none());
            assert!(window.editor.view.catalog_only);
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, Command::Write(_)))
            );
        }

        #[test]
        fn file_pickers_follow_permissions_and_disappear_when_access_changes() {
            use super::{Actor, Event};
            use eframe::egui::{Key, Modifiers};
            let mut window = Window::new();
            let export = Modifiers::COMMAND | Modifiers::SHIFT;
            window.chord(Key::O, Modifiers::COMMAND);
            window.draw(vec![]);
            assert!(window.controls.contains_key("Обзор…"));
            window
                .updates
                .send(Event::Access(Actor::Viewer.into()))
                .expect("view only");
            window.draw(vec![]);
            assert!(window.editor.dialog.is_none());
            window.chord(Key::O, Modifiers::COMMAND);
            assert!(window.editor.dialog.is_none());
            window.chord(Key::E, export);
            window.draw(vec![]);
            assert!(window.controls.contains_key("Обзор…"));
            window
                .updates
                .send(Event::Access(Actor::Spectator.into()))
                .expect("playback only");
            window.draw(vec![]);
            assert!(window.editor.dialog.is_none());
            window.chord(Key::E, export);
            window.chord(Key::S, export);
            assert!(!window.controls.contains_key("Обзор…"));
            assert!(window.editor.dialog.is_none());
            assert!(window.editor.pending.is_none());
        }

        #[test]
        fn designers_can_browse_or_type_a_name_when_opening_and_saving_files() {
            use eframe::egui::{Key, Modifiers};
            for shortcut in [Key::O, Key::E, Key::S] {
                let mut window = Window::new();
                let mut modifiers = Modifiers::COMMAND;
                modifiers.shift = shortcut != Key::O;
                window.chord(shortcut, modifiers);
                window.draw(vec![]);
                assert!(window.controls.contains_key("Обзор…"), "{shortcut:?}");
                assert!(window.controls.contains_key("Путь к файлу"), "{shortcut:?}");
                assert!(window.editor.pending.is_none());
            }
        }

        #[test]
        fn a_directory_in_the_copy_dialog_never_creates_a_sibling_file() {
            use eframe::egui;
            let mut window = Window::new();
            window.editor.open_copy();
            window.draw(vec![]);
            window.draw(vec![]);
            assert!(window.ctx.egui_wants_keyboard_input());
            let folder = std::env::temp_dir().join(format!("etch-{}", new_id()));
            window.draw(vec![egui::Event::Text(format!("{}/", folder.display()))]);
            window.button("Сохранить копию");
            wait(&mut window);
            let sibling = folder.with_extension("etch");
            let file = sibling.exists().then_some(sibling).map(Fixture);
            assert!(
                file.is_none(),
                "a folder path was turned into a sibling .etch file"
            );
            assert!(matches!(window.editor.dialog, Some(Dialog::SaveCopy(_))));
        }

        #[test]
        fn the_copy_shortcut_saves_all_pages_and_opening_the_copy_waits_for_confirmation() {
            use eframe::egui;
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            window.chord(
                egui::Key::S,
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            );
            window.draw(vec![]);
            assert!(window.controls.contains_key("Сохранить копию"));
            assert!(window.ctx.egui_wants_keyboard_input());
            let path = std::env::temp_dir().join(format!("etch-{}.etch", new_id()));
            window.draw(vec![egui::Event::Text(path.to_string_lossy().into_owned())]);
            window.button("Сохранить копию");
            wait(&mut window);
            assert!(path.exists());
            let source = Fixture(path);
            let original = &window.editor.view.state.document;
            let saved = etch_exchange::portable::read(fs::File::open(&source.0).expect("copy"))
                .expect("portable design");
            assert_eq!(saved.document.pages, original.pages);
            assert!(window.editor.pending.is_none());
            window.editor.dialog = Some(Dialog::Source(
                source.0.to_string_lossy().into_owned().into(),
            ));
            window.draw(vec![]);
            window.draw(vec![]);
            window.button("Проверить файл");
            wait(&mut window);
            assert!(window.editor.pending.is_none());
            assert!(window.controls.contains_key("Открыть как копию"));
            window.button("Открыть как копию");
            let created = window
                .commands
                .try_iter()
                .find_map(|command| match command {
                    Command::Write(Write {
                        action: Action::Create { document, .. },
                        ..
                    }) => Some(document),
                    _ => None,
                })
                .expect("one document");
            assert_eq!(created.pages, saved.document.pages);
            assert_ne!(created.id, "studio");
        }

        #[test]
        fn the_presets_dialog_exports_only_checked_layers_and_never_treats_an_empty_choice_as_all()
        {
            use eframe::egui;
            let mut window = Window::new();
            window.editor.go_to("sample");
            let edits: Vec<etch_core::edit::Operation> = serde_json::from_value(json!([
                {"op":"set","id":"a","fields":{"name":"Логотип","exports":[
                    {"format":"png","size":{"width":128},"suffix":"-small"},
                    {"format":"jpeg","quality":80}
                ]}},
                {"op":"set","id":"b","fields":{"name":"Знак","exports":[{"format":"svg"}]}}
            ]))
            .expect("preset edits");
            window.remote(&edits);
            window.button("По настройкам слоёв…");
            window.draw(vec![]);
            assert!(window.controls.contains_key("Сохранить ZIP · 3"));
            assert!(window.controls.contains_key("Логотип"));
            assert!(window.controls.contains_key("Знак"));
            assert!(window.ctx.egui_wants_keyboard_input());
            let path = std::env::temp_dir().join(format!("etch-{}.zip", new_id()));
            window.draw(vec![egui::Event::Text(path.to_string_lossy().into_owned())]);
            window.button("Снять выбор");
            window.draw(vec![]);
            window.button("Сохранить ZIP · 0");
            assert!(matches!(window.editor.dialog, Some(Dialog::Export(_))));
            assert!(!path.exists());
            window.button("Логотип");
            window.draw(vec![]);
            window.button("Сохранить ZIP · 2");
            wait(&mut window);
            assert!(path.exists(), "ZIP file should be published");
            let source = Fixture(path);
            let mut zip =
                zip::ZipArchive::new(fs::File::open(&source.0).expect("open")).expect("ZIP");
            assert_eq!(zip.len(), 2);
            assert!(zip.by_name("Логотип-small.png").is_ok());
            assert!(zip.by_name("Логотип.jpg").is_ok());
            assert!(window.editor.pending.is_none());
        }

        #[test]
        fn the_presets_dialog_identifies_the_bad_layer_and_rechecks_after_a_remote_fix() {
            let mut window = Window::new();
            window.editor.go_to("sample");
            let change = |scale: f32| {
                serde_json::from_value::<etch_core::edit::Operation>(json!({
                    "op":"set","id":"a","fields":{"name":"Логотип","exports":[
                        {"format":"svg"},{"format":"png","size":{"scale":scale}}
                    ]}
                }))
                .expect("settings")
            };
            window.remote(&[change(10_000.)]);
            window.button("По настройкам слоёв…");
            window.draw(vec![]);
            let warning = |window: &mut Window| {
                super::inspect_frame(window, vec![])
                    .platform_output
                    .accesskit_update
                    .expect("preview")
                    .nodes
                    .iter()
                    .any(|(_, node)| node.value() == Some("Логотип · №2 · Проверь размер"))
            };
            assert!(warning(&mut window));
            assert!(window.controls.contains_key("Сохранить ZIP · 2"));
            window.remote(&[change(2.)]);
            assert!(!warning(&mut window));
            assert!(window.controls.contains_key("Сохранить ZIP · 2"));
        }

        #[test]
        fn the_archive_preview_numbers_case_collisions_and_refreshes_when_an_entry_is_unchecked() {
            let mut window = Window::new();
            window.editor.go_to("sample");
            let edits:Vec<etch_core::edit::Operation>=serde_json::from_value(json!([
                {"op":"set","id":"a","fields":{"name":"Logo","exports":[{"format":"svg","suffix":"@2x"}]}},
                {"op":"set","id":"b","fields":{"name":"logo","exports":[{"format":"svg","suffix":"@2x"}]}}
            ])).expect("two colliding names");
            window.remote(&edits);
            window.button("По настройкам слоёв…");
            window.draw(vec![]);
            let preview = |window: &mut Window, time: f64, name: &str| {
                let point = window.controls["logo"];
                window.draw_at(vec![eframe::egui::Event::PointerMoved(point)], Some(time));
                window.draw_at(vec![], Some(time + 1.));
                let nodes = super::inspect_frame(window, vec![])
                    .platform_output
                    .accesskit_update
                    .expect("preview")
                    .nodes;
                let values: Vec<_> = nodes.iter().filter_map(|(_, node)| node.value()).collect();
                assert!(
                    values.iter().any(|label| label.starts_with(name)),
                    "{values:?}"
                );
            };
            preview(&mut window, 10., "logo (2)@2x.svg");
            window.button("Logo");
            preview(&mut window, 12., "logo@2x.svg");
        }

        #[test]
        fn the_pdf_dialog_filters_visible_top_level_boards_and_saves_only_checked_pages() {
            use eframe::egui;
            let mut window = Window::new();
            window.editor.go_to("posters");
            window.draw(vec![]);
            window.button("Доски в PDF…");
            window.draw(vec![]);
            assert!(window.controls.contains_key("Сохранить PDF · 2"));
            assert!(window.controls.contains_key("01  /  Афиша"));
            assert!(window.controls.contains_key("02  /  Событие"));
            assert!(window.ctx.egui_wants_keyboard_input());
            let path = std::env::temp_dir().join(format!("etch-{}.pdf", new_id()));
            window.draw(vec![egui::Event::Text(path.to_string_lossy().into_owned())]);
            window.button("Снять выбор");
            window.draw(vec![]);
            assert!(window.controls.contains_key("Сохранить PDF · 0"));
            window.button("Сохранить PDF · 0");
            assert!(matches!(window.editor.dialog, Some(Dialog::Export(_))));
            assert!(!path.exists());
            window.button("02  /  Событие");
            window.draw(vec![]);
            assert!(window.controls.contains_key("Сохранить PDF · 1"));
            window.button("Сохранить PDF · 1");
            wait(&mut window);
            assert!(path.exists(), "PDF file should be published");
            let source = Fixture(path);
            let bytes = fs::read(&source.0).expect("PDF");
            assert_eq!(
                String::from_utf8_lossy(&bytes).matches("/MediaBox").count(),
                1
            );
            assert!(window.editor.pending.is_none());
        }

        #[test]
        fn opening_a_multi_document_archive_requires_a_choice_before_review_and_write() {
            let source = two_files();
            let mut window = Window::new();
            let open = |window: &mut Window| {
                window.editor.dialog = Some(Dialog::Source(
                    source.0.to_string_lossy().into_owned().into(),
                ));
                window.draw(vec![]);
                window.draw(vec![]);
                window.button("Проверить файл");
                wait(window);
            };
            open(&mut window);
            assert!(window.controls.contains_key("Афиша · alpha"));
            assert!(window.controls.contains_key("Афиша · beta"));
            window.press(eframe::egui::Key::Escape);
            assert!(window.editor.dialog.is_none() && window.editor.pending.is_none());
            open(&mut window);
            window.button("Афиша · beta");
            wait(&mut window);
            let Some(Dialog::Review { preview, .. }) = &window.editor.dialog else {
                panic!("preview")
            };
            assert_eq!(preview.report.source, "beta");
            assert!(window.editor.pending.is_none());
            window
                .updates
                .send(super::Event::Projects(
                    [
                        ("cards".into(), "Плакаты".into()),
                        ("archive".into(), "Плакаты".into()),
                    ]
                    .into(),
                ))
                .expect("projects");
            window.draw(vec![]);
            window.draw(vec![]);
            window.button("Черновики");
            window.draw(vec![]);
            window.button("Плакаты · cards");
            window.draw(vec![]);
            assert!(window.editor.pending.is_none());
            window.button("Импортировать");
            let documents: Vec<_> = window
                .commands
                .try_iter()
                .filter_map(|command| match command {
                    Command::Write(Write {
                        action: Action::Create { document, project },
                        ..
                    }) => {
                        assert_eq!(project.as_deref(), Some("cards"));
                        Some(document)
                    }
                    _ => None,
                })
                .collect();
            let [created] = documents.as_slice() else {
                panic!("one create")
            };
            assert_eq!(created.pages.len(), 1);
            assert_eq!(created.pages[0].id, "beta");
        }
    }

    mod svg_import {
        use super::Window;
        use crate::files::Dialog;
        use etch_core::document::{Kind, new_id};
        use std::{
            fs,
            io::Write as _,
            time::{Duration, Instant},
        };

        fn import(window: &mut Window, source: &str) {
            let path = std::env::temp_dir().join(format!("etch-{}.svg", new_id()));
            fs::File::create_new(&path)
                .expect("unique source")
                .write_all(source.as_bytes())
                .expect("SVG fixture");
            window.editor.dialog = Some(Dialog::Source(path.to_string_lossy().into_owned().into()));
            window.draw(Vec::new());
            window.draw(Vec::new());
            window.button("Проверить файл");
            let until = Instant::now() + Duration::from_secs(8);
            while matches!(window.editor.dialog, Some(Dialog::Waiting { .. }))
                && Instant::now() < until
            {
                window.draw(Vec::new());
            }
            let saved = fs::read_to_string(&path).expect("original");
            fs::remove_file(path).expect("cleanup");
            assert_eq!(saved, source);
            assert!(window.editor.error.is_none(), "{:?}", window.editor.error);
        }

        #[test]
        fn svg_review_can_cancel_and_does_not_apply_to_a_changed_page() {
            use etch_core::edit::{Operation, Properties};
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.draw(Vec::new());
            let source = r#"<svg viewBox="0 0 42 20"><rect width="20" height="10"/><script>x()</script></svg>"#;
            import(&mut window, source);
            assert!(window.editor.pending.is_none());
            window.press(eframe::egui::Key::Escape);
            assert!(window.editor.dialog.is_none());
            assert!(window.editor.pending.is_none());

            import(&mut window, source);
            window.remote(&[Operation::set(
                "a".into(),
                Properties {
                    radius: Some(10.),
                    ..Properties::default()
                },
            )]);
            assert!(window.editor.pending.is_none());
            assert!(window.editor.dialog.is_none());
            assert!(
                window
                    .editor
                    .error
                    .as_ref()
                    .is_some_and(|s| s.contains("изменилась"))
            );
            window.editor.error = None;

            import(&mut window, source);
            window.draw(Vec::new());
            window.button("Вставить с изменениями");
            window.commit();
            assert_eq!(window.editor.view.state.document.id, "studio");
            assert_eq!(window.editor.canvas.selection.len(), 1);
        }

        #[test]
        fn opening_an_svg_inserts_one_selected_editable_board_in_the_current_document() {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("board", false);
            window.draw(Vec::new());
            import(
                &mut window,
                r##"<svg viewBox="0 0 64 32"><rect width="12" height="22" fill="#222222"/></svg>"##,
            );
            window.commit();
            let [id] = window.editor.canvas.selection.as_slice() else {
                panic!("selected board")
            };
            let doc = &window.editor.view.state.document;
            assert_eq!(doc.id, "studio");
            let parent = doc.layer("board").expect("destination");
            let imported = parent.children().last().expect("board");
            assert_eq!(imported.id, *id);
            assert!(matches!(imported.kind, Kind::Board { .. }));
            assert_eq!(imported.bounds.center(), (320., 180.));
            assert_eq!(imported.bounds.width.to_bits(), 64_f32.to_bits());
            assert!(matches!(imported.children()[0].kind, Kind::Rectangle));
            assert_eq!(imported.children()[0].fill, "#222222");
        }
    }

    mod clipboard {
        use super::Window;
        use eframe::egui;
        use etch_core::document::Kind;

        impl Window {
            fn clipboard_frame(&mut self, events: Vec<egui::Event>) -> (Option<String>, bool) {
                self.editor.receive(&self.ctx);
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1600., 1000.),
                    )),
                    events,
                    ..egui::RawInput::default()
                };
                let mut out = self.ctx.run_ui(input, |ui| self.editor.workspace(ui));
                out.textures_delta.clear();
                let readback = out.viewport_output.values().any(|viewport| {
                    viewport
                        .commands
                        .iter()
                        .any(|cmd| matches!(cmd, egui::ViewportCommand::RequestPaste))
                });
                let text =
                    out.platform_output
                        .commands
                        .into_iter()
                        .find_map(|command| match command {
                            egui::OutputCommand::CopyText(text) => Some(text),
                            _ => None,
                        });
                (text, readback)
            }

            fn copy_event(&mut self, event: egui::Event) -> String {
                let cut = matches!(event, egui::Event::Cut);
                let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                let mut events = vec![event];
                loop {
                    if let (Some(data), readback) =
                        self.clipboard_frame(std::mem::take(&mut events))
                    {
                        assert_eq!(readback, cut, "verify cuts before removing the source");
                        return data;
                    }
                    assert!(
                        std::time::Instant::now() < until && self.editor.error.is_none(),
                        "copy command missing: {:?}",
                        self.editor.error
                    );
                }
            }

            fn paste_edit(&mut self, text: String) {
                self.draw(vec![egui::Event::Paste(text)]);
                self.wait_for_paste();
                self.commit();
            }

            fn wait_for_paste(&mut self) {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while self.editor.pending.is_none() {
                    assert!(
                        std::time::Instant::now() < until && self.editor.error.is_none(),
                        "paste command missing: {:?}",
                        self.editor.error
                    );
                    self.draw(Vec::new());
                }
            }
        }

        fn properties_key(key: egui::Key) -> egui::Event {
            egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND | egui::Modifiers::ALT,
            }
        }

        #[test]
        fn copied_properties_style_the_whole_selection_in_one_reversible_edit_between_windows() {
            use etch_core::edit::Operation;
            use serde_json::json;
            let mut source = Window::new();
            source.editor.go_to("sample");
            source.remote(&[serde_json::from_value::<Operation>(json!({
                "op":"set", "id":"a", "fields":{
                    "name":"Личные заметки", "fill":"#7C2C5E", "opacity":0.55,
                    "additional_fills":[{"color":"#ABABAB","opacity":0.25},{"color":"#F9CA00"}],
                    "radii":[8,12,16,24], "stroke":{"color":"#407DB0","width":4},
                    "additional_strokes":[{"color":"#F9CA00","width":12},{"color":"#887766","width":0.5,"hidden":true}],
                    "effects":{"shadows":[{"style":"inner","x":7}],"blur":{"radius":3}},
                    "constraints_h":"right"
                }
            }))
            .expect("source style")]);
            source.editor.canvas.select("a", false);
            let data = source.copy_event(properties_key(egui::Key::C));
            assert!(data.starts_with("ETCH-PROPERTIES/1\n"));
            assert!(!data.contains("Личные заметки"));
            let from = source
                .editor
                .view
                .state
                .document
                .layer("a")
                .expect("source");
            let mut target = Window::new();
            target.editor.go_to("sample");
            target.editor.canvas.select("a", false);
            target.editor.canvas.select("b", true);
            let (copied, requested) = target.clipboard_frame(vec![properties_key(egui::Key::V)]);
            assert!(requested && copied.is_none());
            target.draw(vec![egui::Event::Paste(data)]);
            target.wait_for_paste();
            let writes = target
                .commands
                .try_iter()
                .filter_map(|command| match command {
                    super::Command::Write(super::Write {
                        action: super::Action::Edit { operations, .. },
                        ..
                    }) => Some(operations),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let [operations] = writes.as_slice() else {
                panic!("one history entry")
            };
            let before = &target.editor.view.state.document;
            let applied = before.apply(operations).expect("paste style");
            for id in ["a", "b"] {
                let item = applied.document.layer(id).expect("styled");
                let old = before.layer(id).expect("old");
                assert_eq!(item.fill, from.fill);
                assert_eq!(item.additional_fills, from.additional_fills);
                assert_eq!(item.radii, from.radii);
                assert_eq!(item.opacity.to_bits(), from.opacity.to_bits());
                assert_eq!(item.stroke, from.stroke);
                assert_eq!(item.additional_strokes, from.additional_strokes);
                assert_eq!(item.effects, from.effects);
                assert_eq!(item.constraints_h, from.constraints_h);
                assert_eq!(item.bounds, old.bounds);
                assert_eq!(item.kind, old.kind);
                assert_eq!(item.name, old.name);
            }
            assert_eq!(
                applied
                    .document
                    .revert(&applied.inverse)
                    .expect("undo")
                    .document,
                *before
            );
        }

        #[test]
        fn copied_properties_use_the_first_text_run_without_copying_content_or_dropping_links() {
            use etch_core::text::{Align, Decoration, Growth};
            use serde_json::json;
            let mut window = Window::new();
            let ops=serde_json::from_value::<Vec<etch_core::edit::Operation>>(json!([
                {"op":"set_typography","id":"emphasis","style":{"name":"Label","family":"Inter","size":23,"weight":700,"line_height":1.4,"tracking":0,"italic":true}},
                {"op":"set","id":"headline","fields":{
                    "text_options":{"align":"center","vertical_align":"bottom"},
                    "bindings":{"fill":"Плакат"},
                    "ranges":[{"start":0,"end":2,"style":{"typography":"emphasis","fill":"#FD4C8A","fill_opacity":0.65,"decoration":"underline"}}]}},
                {"op":"set","id":"event1","fields":{
                    "text_options":{"style":"emphasis","growth":"auto_width"},
                    "ranges":[{"start":1,"end":3,"style":{"fill":"#444444","weight":500}}]}}
            ])).expect("mixed text");
            window.remote(&ops);
            window.editor.canvas.select("headline", false);
            let payload = window.copy_event(properties_key(egui::Key::C));
            assert!(!payload.contains("Афиша"));
            window.editor.canvas.select("event1", false);
            window.editor.canvas.select("menu-top", true);
            window.paste_edit(payload);
            let scene = &window.editor.view.scenes[0];
            let to = &scene.get("event1").expect("styled label").layer;
            let Kind::Text {
                text,
                ranges,
                weight,
                size,
                options,
                ..
            } = &to.kind
            else {
                panic!("text layer")
            };
            assert_eq!(text, "Форма звука");
            assert_eq!(ranges.as_slice(), &[]);
            assert_eq!(to.click.target(), Some("event"));
            assert_eq!(options.style.as_deref(), Some("emphasis"));
            assert_eq!(options.growth, Growth::AutoWidth);
            assert_eq!(options.align, Align::Center);
            assert_eq!(
                options.vertical_align,
                etch_core::text::VerticalAlign::Bottom
            );
            assert_eq!(options.decoration, Decoration::Underline);
            assert!(options.italic);
            assert_eq!(*weight, 700);
            assert_eq!(size.to_bits(), 23_f32.to_bits());
            let mark = &scene.get("menu-top").expect("rectangle").layer;
            for layer in [to, mark] {
                assert_eq!(layer.fill, "#FD4C8A");
                assert_eq!(layer.fill_opacity.to_bits(), 0.65_f32.to_bits());
                assert!(
                    layer.bindings.is_empty(),
                    "first run overrides the base token"
                );
            }
            assert_eq!(mark.radius.to_bits(), 1_f32.to_bits());
            assert_eq!(window.editor.canvas.selection, ["event1", "menu-top"]);
        }

        #[test]
        fn copied_properties_replace_only_matching_token_slots_and_inline_paints() {
            use etch_core::tokens::Slot;
            use serde_json::json;
            let mut window = Window::new();
            let ops=serde_json::from_value::<Vec<etch_core::edit::Operation>>(json!([
                {"op":"set","id":"headline","fields":{
                    "bindings":{"fill":"Плакат"},
                    "ranges":[{"start":0,"end":2,"style":{"fill":"#FD4C8A","weight":500,"fill_opacity":0.65}},
                              {"start":3,"end":5,"style":{"fill":"#000055"}}]}},
                {"op":"set","id":"cover","fields":{
                    "stroke":{"width":4, "color":"#407DB0"}, "radii":[8,12,16,24]}}
            ])).expect("old mixed formatting");
            window.remote(&ops);
            window.editor.canvas.select("cover", false);
            let payload = window.copy_event(properties_key(egui::Key::C));
            window.editor.canvas.select("headline", false);
            window.editor.canvas.select("logo", true);
            window.paste_edit(payload);
            let doc = &window.editor.view.state.document;
            let to = doc.layer("headline").expect("label");
            let Kind::Text {
                text,
                ranges,
                weight,
                ..
            } = &to.kind
            else {
                panic!("text layer")
            };
            assert_eq!(text, "Афиша");
            assert_eq!(*weight, 700);
            let [run] = ranges.as_slice() else {
                panic!("only the styled weight remains")
            };
            assert_eq!(run.style.weight, Some(500));
            assert_eq!(run.style.fill, None);
            assert_eq!(run.style.fill_opacity, None);
            assert_eq!(to.stroke, etch_core::document::Stroke::default());
            let logo = doc.layer("logo").expect("ellipse");
            assert_eq!(logo.stroke.width.to_bits(), 4_f32.to_bits());
            for layer in [to, logo] {
                assert_eq!(layer.radii, None);
                assert_eq!(layer.bindings[&Slot::Fill].name(), "Акцент");
            }
        }

        #[test]
        fn copied_properties_transfer_layout_and_spacing_tokens_but_never_grid_cells_or_width() {
            use etch_core::tokens::Slot;
            use serde_json::json;
            let mut window = Window::new();
            window.editor.go_to("sample");
            let ops=serde_json::from_value::<Vec<etch_core::edit::Operation>>(json!([
                {"op":"set_tokens","library":{"sets":[{"name":"Base","tokens":{
                    "Акцент":{"type":"color","value":"#122233"},"Плакат":{"type":"color","value":"#778899"},
                    "space":{"type":"number","value":20},"width":{"type":"number","value":220}
                }}],"themes":[{"name":"Day","sets":["Base"]}],"active":"Day"}},
                {"op":"set","id":"board","fields":{
                    "component":{"type":"main","id":"card"},
                    "bindings":{"width":"width"},
                    "item":{"cell":{"column":1,"row":3}}
                }},
                {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":750,"y":0},
                {"op":"insert","parent":"sample","layer":{
                    "id":"source","name":"Settings","bounds":{"x":80,"y":10,"width":200,"height":120},
                    "kind":{"type":"board"},"fill":"#353535",
                    "layout":{"type":"flex","direction":"column","settings":{"gap":{"column":7}}},
                    "item":{"margin":{"top":6},"cell":{"column":2,"row":1}},
                    "bindings":{"column_gap":"space","width":"space","fill":"Плакат"}
                }}
            ])).expect("two boards");
            window.remote(&ops);
            window.editor.canvas.select("source", false);
            let payload = window.copy_event(properties_key(egui::Key::C));
            window.editor.canvas.select("copy", false);
            window.editor.canvas.select("a", true);
            window.paste_edit(payload);
            let scene = &window.editor.view.scenes[1];
            let to = &scene.get("copy").expect("instance").layer;
            assert_eq!(to.component.source(), Some("board"));
            assert_eq!(to.children().len(), 2);
            assert_eq!(
                to.layout
                    .settings()
                    .expect("flex layout")
                    .gap
                    .column
                    .to_bits(),
                20_f32.to_bits()
            );
            assert_eq!(to.item.cell.expect("own cell").row, 3);
            assert_eq!(to.item.margin.top.to_bits(), 6_f32.to_bits());
            assert_eq!(to.bindings[&Slot::Width].name(), "width");
            assert_eq!(to.bindings[&Slot::ColumnGap].name(), "space");
            let shape = &scene.get("a").expect("rectangle").layer;
            assert!(shape.layout.is_free());
            assert_eq!(shape.item.cell, None);
            assert!(!shape.bindings.contains_key(&Slot::ColumnGap));
            assert_eq!(shape.bindings[&Slot::Fill].name(), "Плакат");
            assert!(!shape.bindings.contains_key(&Slot::Width));
        }

        #[test]
        fn copied_properties_keep_visible_values_across_documents_even_with_matching_resource_ids()
        {
            use etch_core::edit::Operation;
            use serde_json::json;
            let mut source = Window::new();
            source.remote(&serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set_typography","id":"label-resource","style":{"name":"Label","family":"Inter","size":23,"weight":700,"line_height":1.4,"tracking":0}},
                {"op":"set","id":"headline","fields":{
                    "text_options":{"style":"label-resource"},
                    "bindings":{"fill":"Плакат"}
                }}
            ])).expect("source typography and token"));
            source.editor.canvas.select("headline", false);
            let payload = source.copy_event(properties_key(egui::Key::C));
            let original = &source.editor.view.scenes[0]
                .get("headline")
                .expect("label")
                .layer;
            let mut target = Window::new();
            let mut other = target.editor.view.state.document.clone();
            other.id = "other".into();
            target.open_for_paste(other);
            target.remote(&serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set_typography","id":"label-resource","style":{"name":"Label","family":"Other","size":42,"weight":300,"line_height":2,"tracking":5}},
                {"op":"set_theme","name":"Коралл"}
            ])).expect("unrelated namesakes"));
            target.editor.canvas.select("city", false);
            target.paste_edit(payload);
            let result = &target.editor.view.scenes[0]
                .get("city")
                .expect("label")
                .layer;
            let Kind::Text {
                text,
                weight,
                size,
                options,
                ..
            } = &result.kind
            else {
                panic!("text layer")
            };
            assert_eq!(text, "Петербург");
            assert_eq!(options.style, None);
            assert_eq!(size.to_bits(), 23_f32.to_bits());
            assert_eq!(*weight, 700);
            assert!(result.bindings.is_empty());
            assert_eq!(result.fill, original.fill);
            assert!(
                target
                    .editor
                    .toast
                    .as_ref()
                    .is_some_and(|(msg, _)| msg.contains("связ"))
            );
        }

        #[test]
        fn copied_properties_menu_offers_paste_only_when_editing_and_copy_for_inspectors() {
            fn menu(window: &mut Window) {
                window.draw(Vec::new());
                let rect = window.editor.viewport.expect("canvas");
                let item = window.editor.view.scenes[1].get("a").expect("rectangle");
                let pos = window.editor.canvas.screen(rect, item.bounds).center();
                for pressed in [true, false] {
                    window.draw(vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Secondary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]);
                }
                window.draw(Vec::new());
                assert_eq!(window.editor.canvas.selection, ["a"]);
            }
            let copy = "Копировать свойства    Ctrl+Alt+C";
            let paste = "Вставить свойства    Ctrl+Alt+V";
            let mut editor = Window::new();
            editor.editor.go_to("sample");
            menu(&mut editor);
            assert!(editor.controls.contains_key(copy));
            assert!(editor.controls.contains_key(paste));
            editor.button(paste);
            editor.draw(vec![egui::Event::Paste("ничего не менять".into())]);
            assert!(editor.editor.pending.is_none());
            assert!(
                editor
                    .editor
                    .error
                    .as_deref()
                    .is_some_and(|msg| msg.contains("свойств"))
            );

            let mut viewer = Window::new();
            viewer.editor.go_to("sample");
            viewer
                .updates
                .send(super::Event::Access(super::Actor::Viewer.into()))
                .expect("viewer");
            menu(&mut viewer);
            assert!(viewer.controls.contains_key(copy));
            assert!(!viewer.controls.contains_key(paste));
            let pos = viewer.controls[copy];
            let select = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            viewer.draw(vec![egui::Event::PointerMoved(pos), select(true)]);
            let payload = viewer.copy_event(select(false));
            assert!(payload.starts_with("ETCH-PROPERTIES/1\n"));
        }

        #[test]
        fn copied_properties_reject_broken_packets_or_locked_targets_without_partial_writes() {
            use serde_json::json;
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            let payload = window.copy_event(properties_key(egui::Key::C));
            window.editor.canvas.select("b", false);
            let prefix = "ETCH-PROPERTIES/1\n";
            let mut data = serde_json::from_str::<serde_json::Value>(
                payload.strip_prefix(prefix).expect("prefix"),
            )
            .expect("encoded style");
            let check = |window: &mut Window, event| {
                window.draw(vec![event]);
                let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while window.editor.clipboard.is_some() {
                    assert!(std::time::Instant::now() < until);
                    window.draw(Vec::new());
                }
                assert!(window.editor.error.is_some());
                assert!(window.editor.pending.is_none());
                assert!(
                    !window
                        .commands
                        .try_iter()
                        .any(|c| matches!(c, super::Command::Write(_)))
                );
            };
            data["name"] = json!("Подмена имени слоя");
            check(&mut window, egui::Event::Paste(format!("{prefix}{data}")));
            data.as_object_mut().expect("map").remove("name");
            data["fill"]["gradient"] =
                json!({"type":"linear","start":[0,0],"end":[0,0],"stops":[]});
            check(&mut window, egui::Event::Paste(format!("{prefix}{data}")));
            check(
                &mut window,
                egui::Event::Paste(payload.replace("/1\n", "/3\n")),
            );
            window.remote(&[serde_json::from_value(
                json!({"op":"set","id":"a","fields":{"locked":true}}),
            )
            .expect("lock")]);
            window.editor.canvas.select("b", false);
            window.editor.canvas.select("a", true);
            check(&mut window, egui::Event::Paste(payload));
        }

        #[test]
        fn copied_properties_respect_input_focus_multiple_sources_and_changes_during_readback() {
            let mut source = Window::new();
            source.editor.canvas.select("headline", false);
            let payload = source.copy_event(properties_key(egui::Key::C));
            let mut window = Window::new();
            window.editor.canvas.select("city", false);
            window.editor.canvas.select("event1", true);
            let (copied, requested) = window.clipboard_frame(vec![properties_key(egui::Key::C)]);
            assert!(copied.is_none() && !requested && window.editor.clipboard.is_none());
            let (_, requested) = window.clipboard_frame(vec![properties_key(egui::Key::V)]);
            assert!(requested);
            window.editor.canvas.select("brand", false);
            window.draw(vec![egui::Event::Paste(payload.clone())]);
            assert!(window.editor.clipboard.is_none());
            assert!(window.editor.pending.is_none());

            window.editor.canvas.select("headline", false);
            window.editor.start_text();
            window.draw(Vec::new());
            window.chord(
                egui::Key::C,
                egui::Modifiers::COMMAND | egui::Modifiers::ALT,
            );
            window.chord(
                egui::Key::V,
                egui::Modifiers::COMMAND | egui::Modifiers::ALT,
            );
            assert!(window.editor.inline.is_some());
            assert!(window.editor.clipboard.is_none());
            window.press(egui::Key::Escape);

            let (_, requested) = window.clipboard_frame(vec![properties_key(egui::Key::V)]);
            assert!(requested);
            window
                .updates
                .send(super::Event::Access(super::Actor::Viewer.into()))
                .expect("viewer");
            window.draw(vec![egui::Event::Paste(payload.clone())]);
            window.draw(vec![egui::Event::Paste(payload)]);
            assert!(window.editor.clipboard.is_none());
            assert!(window.editor.pending.is_none());
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|c| matches!(c, super::Command::Write(_)))
            );
        }

        #[test]
        fn copied_properties_keep_a_type_token_when_only_italic_or_case_changes() {
            use etch_core::{text::LetterCase, tokens::Slot};
            use serde_json::json;
            let mut window = Window::new();
            window.remote(&serde_json::from_value::<Vec<etch_core::edit::Operation>>(json!([
                {"op":"set_tokens","library":{"sets":[{"name":"Base","tokens":{
                    "Акцент":{"type":"color","value":"#122233"},"Плакат":{"type":"color","value":"#778899"},
                    "base":{"type":"typography","family":"Inter","size":20,"weight":600,"line_height":1.5,"tracking":0}
                }}],"themes":[{"name":"Day","sets":["Base"]}],"active":"Day"}},
                {"op":"set","id":"headline","fields":{
                    "bindings":{"typography":"base"},
                    "ranges":[{"start":0,"end":2,"style":{"italic":true,"case":"uppercase"}}]
                }}
            ])).expect("type token plus local italic"));
            window.editor.canvas.select("headline", false);
            let payload = window.copy_event(properties_key(egui::Key::C));
            window.editor.canvas.select("city", false);
            window.paste_edit(payload);
            let result = &window.editor.view.scenes[0]
                .get("city")
                .expect("label")
                .layer;
            let font = result.text_style().expect("font");
            assert!(font.italic);
            assert_eq!(font.case, LetterCase::Uppercase);
            assert_eq!(font.weight, 600);
            assert_eq!(result.bindings[&Slot::Typography].name(), "base");
        }

        #[test]
        fn copied_properties_keep_image_pixels_and_skip_unsupported_gradient_text_fills() {
            use serde_json::json;
            let mut window = Window::new();
            window.editor.canvas.select("listing", false);
            let image =
                egui::ColorImage::new([2, 1], vec![egui::Color32::RED, egui::Color32::WHITE]);
            window.draw(vec![egui::Event::PasteImage(std::sync::Arc::new(image))]);
            window.wait_for_paste();
            window.commit();
            let id = window.editor.canvas.selection[0].clone();
            window.remote(&[serde_json::from_value(json!({
                "op":"set", "id":"menu-top", "fields":{
                    "gradient":{"type":"linear","start":[0,0],"end":[1,0],
                        "stops":[{"offset":0,"color":"#000000"},{"offset":1,"color":"#AA00FF"}]},
                    "stroke":{"width":2}, "opacity":0.65
                }
            }))
            .expect("gradient")]);
            let before = std::sync::Arc::clone(&window.editor.view);
            let old = &before.state.document;
            window.editor.canvas.select("menu-top", false);
            let payload = window.copy_event(properties_key(egui::Key::C));
            window.editor.canvas.select("city", false);
            window.editor.canvas.select("logo", true);
            window.editor.canvas.select(&id, true);
            window.paste_edit(payload);
            let doc = &window.editor.view.state.document;
            let photo = doc.layer(&id).expect("image");
            assert_eq!(doc.images, old.images);
            assert_eq!(photo.kind, old.layer(&id).expect("old photo").kind);
            assert_eq!(photo.stroke.width.to_bits(), 2_f32.to_bits());
            let text = doc.layer("city").expect("text");
            assert_eq!(text.fill, old.layer("city").expect("old text").fill);
            assert!(text.gradient.is_none());
            assert_eq!(text.opacity.to_bits(), 0.65_f32.to_bits());
            let disc = doc.layer("logo").expect("circle");
            assert_eq!(
                disc.gradient,
                old.layer("menu-top").expect("source").gradient
            );
        }

        #[test]
        fn copied_decorations_and_explicit_off_reach_the_other_canvas_and_style_clipboard() {
            use etch_core::text::Decoration;

            let mut source = Window::new();
            source.remote(&[serde_json::from_value(serde_json::json!({
                "op":"set", "id":"headline", "fields":{
                    "text":"ПРИЗ","text_options":{"decoration":"underline"},"ranges":[
                        {"start":0,"end":1,"style":{"decoration":"none"}},
                        {"start":2,"end":4,"style":{"decoration":"strikethrough"}}
                    ]
                }
            }))
            .expect("mixed text")]);
            source.editor.canvas.select("headline", false);
            let payload = source.copy_event(egui::Event::Copy);
            let style = source.copy_event(properties_key(egui::Key::C));
            let mut other = Window::new();
            other.blank_document();
            other.paste_edit(payload);
            let layer = &other.editor.view.state.document.pages[0].layers[0];
            let Kind::Text {
                ranges, options, ..
            } = &layer.kind
            else {
                panic!("text")
            };
            assert_eq!(options.decoration, Decoration::Underline);
            assert_eq!(ranges[0].style.decoration, Some(Decoration::None));
            assert_eq!(ranges[1].style.decoration, Some(Decoration::Strikethrough));

            let output = super::inspect_frame(&mut other, Vec::new());
            let canvas = other.editor.viewport.expect("visible canvas");
            let job = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t)
                        if canvas.intersects(s.clip_rect) && t.galley.text() == "ПРИЗ" =>
                    {
                        Some(&t.galley.job)
                    }
                    _ => None,
                })
                .expect("text on canvas");
            let strokes = job
                .sections
                .iter()
                .map(|section| {
                    let format = &section.format;
                    (format.underline.width > 0., format.strikethrough.width > 0.)
                })
                .collect::<Vec<_>>();
            assert_eq!(strokes, [(false, false), (true, false), (false, true)]);

            other.paste_edit(style);
            let layer = &other.editor.view.state.document.pages[0].layers[0];
            assert_eq!(
                layer.text_style().expect("text").decoration,
                Decoration::None
            );
            assert_eq!(other.text(&layer.id), "ПРИЗ");
        }

        #[test]
        fn the_system_clipboard_carries_layers_between_windows_in_paint_order() {
            let mut source = Window::new();
            source.editor.go_to("sample");
            source.editor.canvas.select("b", false);
            source.editor.canvas.select("a", true);
            let data = source.copy_event(egui::Event::Copy);
            assert!(data.starts_with("ETCH-LAYERS/1\n"));
            let mut target = Window::new();
            target.editor.go_to("sample");
            target.paste_edit(data);
            let [first, second] = target.editor.canvas.selection.as_slice() else {
                panic!("both pasted shapes")
            };
            assert_ne!(first, "a");
            assert_ne!(second, "b");
            let doc = &target.editor.view.state.document;
            let board = doc.layer("board").expect("board");
            let pasted = board.children().last_chunk::<2>().expect("new children");
            assert_eq!(&pasted[0].id, first);
            assert_eq!(&pasted[1].id, second);
            for (layer, id) in pasted.iter().zip(["a", "b"]) {
                let original = doc.layer(id).expect("source");
                assert_eq!(layer.name, original.name);
                assert_eq!(layer.kind, original.kind);
                assert_eq!(
                    layer.bounds.x.to_bits(),
                    (original.bounds.x + 16.).to_bits()
                );
            }
        }

        #[test]
        fn cut_waits_for_matching_clipboard_readback_before_deleting_layers() {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            window.copy_event(egui::Event::Cut);
            assert!(window.editor.pending.is_none());
            window.draw(vec![egui::Event::Paste("здесь прежнее содержимое".into())]);
            assert!(window.editor.pending.is_none());
            assert!(window.editor.view.state.document.layer("a").is_some());

            let payload = window.copy_event(egui::Event::Cut);
            window.draw(vec![egui::Event::Paste(payload.clone())]);
            window.commit();
            assert!(window.editor.view.state.document.layer("a").is_none());
            window.paste_edit(payload);
            let [id] = window.editor.canvas.selection.as_slice() else {
                panic!("one new layer")
            };
            assert_ne!(id, "a");
            let board = window
                .editor
                .view
                .state
                .document
                .layer("board")
                .expect("board");
            assert_eq!(board.children().len(), 2);
            assert_eq!(board.children()[1].id, *id);
        }

        #[test]
        fn cut_leaves_the_original_after_selection_or_access_changes() {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            let payload = window.copy_event(egui::Event::Cut);
            window.editor.canvas.select("b", false);
            window.draw(vec![egui::Event::Paste(payload)]);
            assert!(window.editor.pending.is_none());
            assert_eq!(window.editor.canvas.selection, ["b"]);

            let data = window.copy_event(egui::Event::Cut);
            window
                .updates
                .send(super::Event::Access(super::Actor::Viewer.into()))
                .expect("viewer");
            window.draw(vec![egui::Event::Paste(data.clone())]);
            window.draw(vec![
                egui::Event::Cut,
                egui::Event::Paste(data),
                egui::Event::Paste("новый".into()),
            ]);
            assert!(window.editor.pending.is_none());
            assert!(window.editor.clipboard.is_none());
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, super::Command::Write(_)))
            );
            let board = window
                .editor
                .view
                .state
                .document
                .layer("board")
                .expect("board");
            assert_eq!(board.children().len(), 2);
        }

        #[test]
        fn pasting_in_the_text_editor_only_changes_the_draft() {
            let mut window = Window::new();
            window.editor.canvas.select("headline", false);
            window.editor.start_text();
            window.draw(Vec::new());
            window.draw(vec![egui::Event::Paste("Новые слова".into())]);
            assert!(window.editor.pending.is_none());
            assert!(window.editor.clipboard.is_none());
            assert_eq!(window.text("headline"), "Афиша");
            window.chord(egui::Key::Enter, egui::Modifiers::COMMAND);
            window.commit();
            assert!(window.text("headline").contains("Новые слова"));
        }

        impl Window {
            fn open_for_paste(&mut self, document: etch_core::document::Document) {
                use std::sync::Arc;
                document.validate().expect("valid destination");
                let state = Arc::new(super::Snapshot::new(document));
                let next = super::View::build(state, Some(&self.editor.view)).expect("view");
                self.updates
                    .send(super::Event::Updated(Arc::new(next)))
                    .expect("open document");
                self.draw(Vec::new());
            }

            fn blank_document(&mut self) {
                use etch_core::document::{Document, Page};
                self.open_for_paste(Document::new(
                    "other",
                    "Other",
                    vec![Page::new("fresh", "Fresh")],
                ));
            }
        }

        #[test]
        fn copied_screens_keep_internal_navigation_and_resolved_paints_in_another_document() {
            use etch_core::edit::Operation;
            use serde_json::json;
            let mut window = Window::new();
            let events = serde_json::from_value::<Operation>(json!({
                "op":"set", "id":"cover", "fields":{"interactions":[
                    {"event":"mouse_enter", "action":{"action":"open_overlay","target":"event"}},
                    {"event":"mouse_leave", "action":{"action":"close_overlay","target":"event"}},
                    {"event":"after_delay", "delay_ms":250,
                     "action":{"action":"navigate","target":"board","page":"sample"}}
                ]}
            }))
            .expect("overlay fixture");
            window.remote(&[events]);
            window.editor.canvas.select("event", false);
            window.editor.canvas.select("listing", true);
            window.editor.canvas.select("cover", true);
            let source = &window.editor.view.scenes[0]
                .get("cover")
                .expect("cover")
                .layer;
            let color = source.fill.clone();
            assert!(!source.bindings.is_empty());
            let data = window.copy_event(egui::Event::Copy);
            window.blank_document();
            window.paste_edit(data);
            let doc = &window.editor.view.state.document;
            let [listing, event] = doc.pages[0].layers.as_slice() else {
                panic!("two screens")
            };
            assert_ne!(listing.id, "listing");
            assert_ne!(event.id, "event");
            let cover = listing
                .children()
                .iter()
                .find(|child| {
                    child.name.contains("Форма звука") && matches!(child.kind, Kind::Board { .. })
                })
                .expect("nested cover");
            assert_ne!(cover.id, "cover");
            assert_eq!(cover.click.target(), Some(event.id.as_str()));
            let [enter, leave] = cover.interactions.as_slice() else {
                panic!("keep both overlay triggers and discard the unavailable timed target");
            };
            assert_eq!(enter.action().target(), Some(event.id.as_str()));
            assert_eq!(leave.action().target(), Some(event.id.as_str()));
            assert_eq!(cover.fill, color);
            assert!(cover.bindings.is_empty());
            assert!(
                window
                    .editor
                    .toast
                    .as_ref()
                    .is_some_and(|(msg, _)| msg.contains("связ"))
            );
        }

        #[test]
        fn duplicate_remaps_linked_screens_locally_without_overwriting_the_clipboard() {
            let mut window = Window::new();
            window.editor.canvas.select("listing", false);
            window.editor.canvas.select("event", true);
            let modifiers = egui::Modifiers::COMMAND;
            let (copied, readback) = window.clipboard_frame(vec![egui::Event::Key {
                key: egui::Key::D,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }]);
            assert!(copied.is_none() && !readback);
            window.commit();
            assert!(window.editor.clipboard.is_none());
            let layers = &window.editor.view.state.document.pages[0].layers;
            let [listing, event] = layers.last_chunk::<2>().expect("new screens");
            assert_ne!(event.id, "event");
            let cover = listing
                .children()
                .iter()
                .find(|layer| layer.click.target().is_some())
                .expect("cover");
            assert_eq!(cover.click.target(), Some(event.id.as_str()));
            assert!(!cover.bindings.is_empty());
        }

        #[test]
        fn malformed_or_unsupported_packets_never_run_operations_or_fall_back_to_text() {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            let packet = window.copy_event(egui::Event::Copy);
            let (version, json) = packet.split_once('\n').expect("packet");
            let mut duplicate: serde_json::Value = serde_json::from_str(json).expect("payload");
            let mut broken = duplicate.clone();
            broken["roots"][0]["layer"]["bounds"]["width"] = serde_json::json!(-3);
            let roots = duplicate["roots"].as_array_mut().expect("roots");
            roots.push(roots[0].clone());
            for text in [
                format!("ETCH-LAYERS/2\n{json}"),
                format!("{version}\n{{\"op\":\"delete\",\"id\":\"a\"}}"),
                format!("{version}\n{duplicate}"),
                format!("{version}\n{broken}"),
            ] {
                window.editor.error = None;
                window.draw(vec![egui::Event::Paste(text)]);
                let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while window.editor.clipboard.is_some() {
                    assert!(std::time::Instant::now() < until);
                    window.draw(Vec::new());
                }
                assert!(window.editor.error.is_some());
                assert!(window.editor.pending.is_none());
                assert_eq!(window.editor.canvas.selection, ["a"]);
            }
        }

        #[test]
        fn pasting_one_screen_keeps_a_same_document_destination_and_drops_a_missing_one() {
            let mut window = Window::new();
            window.editor.canvas.select("cover", false);
            let payload = window.copy_event(egui::Event::Copy);
            window.editor.go_to("sample");
            window.paste_edit(payload.clone());
            let [id] = window.editor.canvas.selection.as_slice() else {
                panic!("board copy")
            };
            let copy = window.editor.view.state.document.layer(id).expect("copy");
            assert!(
                matches!(&copy.click, etch_core::prototype::Click::Navigate {target, page:Some(page), ..} if target == "event" && page == "posters")
            );

            window.blank_document();
            window.paste_edit(payload);
            let copy = &window.editor.view.state.document.pages[0].layers[0];
            assert!(copy.click.is_none());
            assert!(copy.bindings.is_empty());
        }

        #[test]
        fn a_newer_revision_cancels_the_cut_without_applying_a_stale_delete() {
            use etch_core::edit::{Operation, Properties};
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            let payload = window.copy_event(egui::Event::Cut);
            window.remote(&[Operation::set(
                "a".into(),
                Properties {
                    name: Some("Изменено в другом окне".into()),
                    ..Properties::default()
                },
            )]);
            window.draw(vec![egui::Event::Paste(payload)]);
            assert!(window.editor.pending.is_none());
            assert_eq!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer("a")
                    .expect("original")
                    .name,
                "Изменено в другом окне"
            );
        }

        #[test]
        fn pasting_into_a_rotated_board_keeps_the_selection_together_in_page_coordinates() {
            use serde_json::json;
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            window.editor.canvas.select("b", true);
            let packet = window.copy_event(egui::Event::Copy);
            let other = serde_json::from_value::<etch_core::edit::Operation>(json!({
                "op":"insert","parent":"sample","layer":{
                    "id":"frame","name":"Destination","kind":{"type":"board"},
                    "transform":{"rotation":90,"flip_y":true},"bounds":{"x":800,"y":100,"width":600,"height":600},"fill":"#aaaaaa"
                }
            })).expect("destination");
            window.remote(&[other]);
            window.editor.canvas.select("frame", false);
            window.paste_edit(packet);
            let scene = &window.editor.view.scenes[1];
            let frame = scene.get("frame").expect("frame");
            let [a, b] = frame.layer.children() else {
                panic!("two shapes in destination")
            };
            let first = scene.get(&a.id).expect("first");
            let second = scene.get(&b.id).expect("second");
            assert!(first.transform.is_identity());
            assert_eq!(first.bounds.center(), (960., 400.));
            assert_eq!(second.bounds.center(), (1240., 400.));
        }

        #[test]
        fn repeated_pastes_transfer_only_referenced_images_and_reuse_identical_data() {
            use etch_core::{
                document::{Bounds, Layer},
                edit::Operation,
                media::{Fit, Raster},
            };
            use std::sync::Arc;
            let mut window = Window::new();
            window.editor.go_to("sample");
            let bytes = etch_exchange::Region {
                document: "studio".into(),
                page: "sample".into(),
                layer: Some("board".into()),
                bounds: None,
                scale: Some(0.1),
            }
            .png(&window.editor.view.state.document)
            .expect("fixture");
            let photo = Arc::new(Raster::from_bytes(&bytes).expect("image"));
            let image = |id: &str| Operation::Insert {
                parent: "board".into(),
                index: None,
                layer: Arc::new(Layer::new(
                    id,
                    id,
                    Kind::Image {
                        asset: "shared".into(),
                        fit: Fit::Contain,
                    },
                    Bounds::new(0., 0., 48., 48.),
                    "#FFFFFF",
                )),
            };
            window.remote(&[
                Operation::AddImage {
                    id: "shared".into(),
                    image: Arc::clone(&photo),
                },
                Operation::AddImage {
                    id: "unused".into(),
                    image: Arc::clone(&photo),
                },
                image("portrait"),
                image("thumbnail"),
            ]);
            window.editor.canvas.select("board", false);
            let payload = window.copy_event(egui::Event::Copy);
            assert!(!payload.contains("unused"));
            window.paste_edit(payload.clone());
            let local = &window.editor.view.state.document.pages[1].layers[1];
            assert!(
                matches!(&local.children()[2].kind, Kind::Image {asset,..} if asset == "shared")
            );
            window.blank_document();
            window.paste_edit(payload.clone());
            window.editor.canvas.selection.clear();
            window.paste_edit(payload);
            let doc = &window.editor.view.state.document;
            assert_eq!(doc.images.len(), 1);
            let (id, asset) = doc.images.first_key_value().expect("image");
            assert_ne!(id, "shared");
            assert_eq!(asset.encoded(), photo.encoded());
            assert_eq!(doc.pages[0].layers.len(), 2);
            for board in &doc.pages[0].layers {
                let images = board.children().iter().filter(|layer| matches!(&layer.kind, Kind::Image { asset, fit: Fit::Contain } if asset == id));
                assert_eq!(images.count(), 2);
            }
        }

        #[test]
        fn copied_inline_type_reuses_the_local_style_but_retains_visual_values_in_other_documents()
        {
            use serde_json::json;
            let mut window = Window::new();
            window.editor.go_to("sample");
            let ops=serde_json::from_value::<Vec<etch_core::edit::Operation>>(json!([
                {"op":"set_typography","id":"emphasis","style":{"name":"Label","family":"Inter","size":23,"weight":700,"line_height":1.4,"tracking":0}},
                {"op":"insert","parent":"sample","layer":{
                    "id":"caption","name":"Caption","bounds":{"x":10,"y":12,"width":200,"height":52},
                    "kind":{"type":"text","text":"Этот текст","size":18,
                        "ranges":[{"start":0,"end":4,"style":{"typography":"emphasis","fill":"#FD4C8A"}}]},
                    "fill":"#353535"
                }}
            ])).expect("inline typography");
            window.remote(&ops);
            window.editor.canvas.select("caption", false);
            let payload = window.copy_event(egui::Event::Copy);
            window.paste_edit(payload.clone());
            let check = |window: &Window, index: usize, link: Option<&str>| {
                let copy = window.editor.view.state.document.pages[index]
                    .layers
                    .last()
                    .expect("caption");
                let Kind::Text { ranges, .. } = &copy.kind else {
                    panic!("text layer")
                };
                assert_eq!(ranges[0].style.typography.as_deref(), link);
                assert_eq!(ranges[0].style.weight, Some(700));
                assert_eq!(ranges[0].style.fill.as_deref(), Some("#FD4C8A"));
            };
            check(&window, 1, Some("emphasis"));
            window.blank_document();
            window.paste_edit(payload);
            check(&window, 0, None);
        }

        #[test]
        fn copied_components_follow_their_source_locally_and_keep_their_appearance_elsewhere() {
            use serde_json::json;
            let mut window = Window::new();
            window.editor.go_to("sample");
            let ops = serde_json::from_value::<Vec<etch_core::edit::Operation>>(json!([
                {"op":"set_typography","id":"labelstyle","style":{"name":"Label","family":"Inter","size":32,"weight":700,"line_height":1.4,"tracking":0}},
                {"op":"insert","parent":"board","layer":{
                    "id":"caption","name":"Caption","bounds":{"x":10,"y":12,"width":200,"height":52},
                    "kind":{"type":"text","text":"Этот текст","size":18,"options":{"style":"labelstyle"}},
                    "fill":"#353535"
                }},
                {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"},"layout":{"type":"flex"}}}
            ])).expect("component fixture");
            window.remote(&ops);
            window.editor.canvas.select("board", false);
            let payload = window.copy_event(egui::Event::Copy);
            window.paste_edit(payload.clone());
            let board = window.editor.view.state.document.pages[1]
                .layers
                .last()
                .expect("instance");
            assert_eq!(board.component.source(), Some("board"));
            assert_eq!(board.children()[2].component.source(), Some("caption"));

            window.blank_document();
            window.paste_edit(payload);
            let board = &window.editor.view.state.document.pages[0].layers[0];
            assert!(board.component.is_none());
            assert!(!board.layout.is_free());
            let Kind::Text {
                size,
                weight,
                options,
                ..
            } = &board.children()[2].kind
            else {
                panic!("text child")
            };
            assert_eq!(size.to_bits(), 32_f32.to_bits());
            assert_eq!(*weight, 700);
            assert!(options.style.is_none());
        }

        #[test]
        fn pasting_an_image_adds_one_asset_and_one_layer_in_a_single_undoable_change() {
            use std::sync::Arc;
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("board", false);
            let image =
                egui::ColorImage::new([2, 1], vec![egui::Color32::RED, egui::Color32::TRANSPARENT]);
            window.draw(vec![egui::Event::PasteImage(Arc::new(image))]);
            window.wait_for_paste();
            let (operations, doc) = window
                .commands
                .try_iter()
                .find_map(|message| {
                    let super::Command::Write(write) = message else {
                        return None;
                    };
                    let super::Action::Edit { operations, .. } = write.action else {
                        return None;
                    };
                    let doc = &window.editor.view.state.document;
                    Some((operations, doc))
                })
                .expect("one image paste");
            assert_eq!(operations.len(), 2);
            let change = doc.apply(&operations).expect("paste raster");
            let board = change.document.layer("board").expect("board");
            let image = board.children().last().expect("new layer");
            let Kind::Image { asset, .. } = &image.kind else {
                panic!("image layer")
            };
            let raster = change.document.images.get(asset).expect("asset");
            assert_eq!(raster.size(), [2, 1]);
            assert_eq!(raster.rgba().expect("pixels"), [255, 0, 0, 255, 0, 0, 0, 0]);
            assert_eq!(image.bounds.center(), board.bounds.center());
            let undo = change.document.revert(&change.inverse).expect("undo");
            assert!(undo.document.images.is_empty());
            assert_eq!(
                undo.document
                    .layer("board")
                    .expect("restored")
                    .children()
                    .len(),
                2
            );
        }

        #[test]
        fn copying_a_nested_component_keeps_the_link_but_overrides_the_copied_target() {
            use serde_json::json;
            let mut window = Window::new();
            let make_main = serde_json::from_value::<etch_core::edit::Operation>(json!({
                "op":"set", "id":"cover", "fields":{"component":{"type":"main","id":"poster"}}
            }))
            .expect("nested component");
            window.remote(&[make_main]);
            window.editor.canvas.select("listing", false);
            window.editor.canvas.select("event", true);
            let payload = window.copy_event(egui::Event::Copy);
            window.paste_edit(payload);
            let [listing, event] = window.editor.canvas.selection.as_slice() else {
                panic!("both screens")
            };
            let scene = &window.editor.view.scenes[0];
            let listing = &scene.get(listing).expect("copy").layer;
            let cover = listing
                .children()
                .iter()
                .find(|item| item.click.target().is_some())
                .expect("cover copy");
            assert_eq!(cover.component.source(), Some("cover"));
            assert_eq!(cover.click.target(), Some(event.as_str()));
            assert_eq!(
                scene.get("cover").expect("original").layer.click.target(),
                Some("event")
            );
        }

        #[test]
        fn copied_instances_keep_their_projected_appearance_if_the_original_was_removed() {
            use etch_core::edit::Operation;
            use serde_json::json;
            let mut window = Window::new();
            window.editor.go_to("sample");
            let ops = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
                {"op":"instantiate","component":"card","parent":"sample","id":"cardcopy","x":760,"y":0},
                {"op":"set","id":"a","fields":{"fill":"#427273"}}
            ])).expect("component fixture");
            window.remote(&ops);
            window.editor.canvas.select("cardcopy", false);
            let payload = window.copy_event(egui::Event::Copy);
            window.remote(&[
                Operation::Delete {
                    id: "cardcopy".into(),
                },
                Operation::Delete { id: "board".into() },
            ]);
            window.paste_edit(payload);
            let pasted = &window.editor.view.state.document.pages[1].layers[0];
            assert!(pasted.component.is_none());
            assert!(pasted.children()[0].component.is_none());
            assert_eq!(pasted.children()[0].fill, "#427273");
        }

        #[test]
        fn cutting_a_component_with_its_instance_reconnects_them_to_fresh_ids() {
            use etch_core::edit::Operation;
            use serde_json::json;
            let mut window = Window::new();
            window.editor.go_to("sample");
            let ops = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
                {"op":"instantiate","component":"card","parent":"sample","id":"use","x":780,"y":0}
            ]))
            .expect("component fixture");
            window.remote(&ops);
            window.editor.canvas.select("board", false);
            window.editor.canvas.select("use", true);
            let payload = window.copy_event(egui::Event::Cut);
            window.draw(vec![egui::Event::Paste(payload.clone())]);
            window.commit();
            assert_eq!(window.editor.view.state.document.pages[1].layers.len(), 0);
            window.paste_edit(payload);
            let [main, instance] = window.editor.view.state.document.pages[1].layers.as_slice()
            else {
                panic!("component pair")
            };
            assert_ne!(main.id, "board");
            assert_ne!(
                main.component.definition().expect("restored component").id,
                "card"
            );
            assert_eq!(instance.component.source(), Some(main.id.as_str()));
            assert_eq!(
                instance.children()[0].component.source(),
                Some(main.children()[0].id.as_str())
            );
        }

        #[test]
        fn an_invalid_image_in_a_packet_rejects_the_entire_selection() {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("board", false);
            let payload = window.copy_event(egui::Event::Copy);
            let (version, json) = payload.split_once('\n').expect("packet");
            let mut packet: serde_json::Value = serde_json::from_str(json).expect("payload");
            packet["images"]["bad"] = serde_json::json!("not a raster");
            packet["roots"][0]["layer"]["kind"]["children"][1]["kind"] =
                serde_json::json!({"type":"image","asset":"bad"});
            window.draw(vec![egui::Event::Paste(format!("{version}\n{packet}"))]);
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while window.editor.clipboard.is_some() {
                assert!(std::time::Instant::now() < until);
                window.draw(Vec::new());
            }
            assert!(window.editor.error.is_some());
            assert!(window.editor.pending.is_none());
            assert!(window.editor.view.state.document.images.is_empty());
            assert_eq!(window.editor.view.state.document.pages[1].layers.len(), 1);
        }

        #[test]
        fn the_deepest_allowed_board_survives_the_system_clipboard() {
            use etch_core::document::{Bounds, Layer};
            use etch_core::edit::Operation;
            use std::sync::Arc;
            let mut group = Arc::new(Layer::new(
                "leaf-copied",
                "Leaf",
                Kind::Rectangle,
                Bounds::new(1., 1., 1., 1.),
                "#777777",
            ));
            for depth in 1..=23 {
                let kind = Kind::Group {
                    children: vec![group],
                };
                group = Arc::new(Layer::new(
                    &format!("source-{depth}"),
                    "Group",
                    kind,
                    Bounds::new(1., 1., 8., 8.),
                    "#FFFFFF",
                ));
            }
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.remote(&[Operation::Insert {
                parent: "sample".into(),
                index: None,
                layer: group,
            }]);
            window.editor.canvas.select("source-23", false);
            let payload = window.copy_event(egui::Event::Copy);
            window.blank_document();
            window.paste_edit(payload);
            let mut current = &window.editor.view.state.document.pages[0].layers[0];
            for _ in 1..=23 {
                current = &current.children()[0];
            }
            assert_eq!(current.name, "Leaf");
            assert_ne!(current.id, "leaf-copied");
        }

        #[test]
        fn a_late_confirmation_cannot_delete_or_duplicate_the_original() {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            let payload = window.copy_event(egui::Event::Cut);
            let now = window.ctx.input(|input| input.time);
            window.draw_at(vec![egui::Event::Paste(payload)], Some(now + 3.0));
            assert!(window.editor.pending.is_none());
            assert!(window.editor.clipboard.is_none());
            assert_eq!(window.editor.canvas.selection, ["a"]);
            assert!(window.editor.error.is_some());
        }

        #[test]
        fn pasting_plain_text_creates_one_editable_layer_inside_the_selected_board() {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("board", false);
            window.draw(Vec::new());
            window.draw(vec![egui::Event::Paste("Афиша\r\nСуббота".into())]);
            window.commit();
            let [id] = window.editor.canvas.selection.as_slice() else {
                panic!("select pasted text")
            };
            assert_eq!(window.text(id), "Афиша\nСуббота");
            let doc = &window.editor.view.state.document;
            let board = doc.layer("board").expect("board");
            let pasted = board.children().last().expect("text child");
            assert_eq!(pasted.id, *id);
            assert_eq!(pasted.name, "Афиша");
            assert!(matches!(pasted.kind, Kind::Text { .. }));
            assert!((0. ..=board.bounds.width).contains(&pasted.bounds.x));
            assert!((0. ..=board.bounds.height).contains(&pasted.bounds.y));
        }
    }
    mod canvas_picking {
        use super::{Command, Window, inspect_frame};
        use eframe::egui::{self, Key, Modifiers, PointerButton, Pos2};
        use etch_core::{document::Bounds, edit::Operation, scene::Camera};
        use serde_json::{Value, json};

        fn edit(window: &mut Window, steps: Value) {
            let operations: Vec<Operation> = serde_json::from_value(steps).expect("setup");
            window.remote(&operations);
        }

        fn nested() -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            edit(
                &mut window,
                json!([{"op":"insert","parent":"board","layer":{
                    "id":"group","name":"Карточка","fill":"#FFFFFF",
                    "bounds":{"x":42,"y":37,"width":310,"height":246},
                    "kind":{"type":"group","children":[
                        {"id":"sub","name":"Вложенная","fill":"#C2D2ED",
                        "bounds":{"x":28,"y":28,"width":220,"height":176},
                        "kind":{"type":"board","children":[
                            {"id":"first","name":"Нижняя","kind":{"type":"rectangle"},"fill":"#312080",
                            "bounds":{"x":15,"y":20,"width":70,"height":44}},
                            {"id":"frozen","name":"Замок","kind":{"type":"rectangle"},"fill":"#FE0089","locked":true,
                            "bounds":{"x":15,"y":20,"width":70,"height":44}},
                            {"id":"invis","name":"Секрет","kind":{"type":"rectangle"},"fill":"#FF2810","hidden":true,
                            "bounds":{"x":15,"y":20,"width":70,"height":44}},
                            {"id":"second","name":"Правая","kind":{"type":"rectangle"},"fill":"#71C324",
                            "bounds":{"x":130,"y":20,"width":70,"height":44}},
                            {"id":"third","name":"Верхняя","kind":{"type":"rectangle"},"fill":"#DA93E3",
                            "bounds":{"x":15,"y":100,"width":70,"height":44}}
                        ]}},
                        {"id":"edge","name":"Ярлык","kind":{"type":"rectangle"},"fill":"#56732B",
                        "bounds":{"x":257,"y":86,"width":42,"height":42}}
                    ]}
                }}]),
            );
            window.editor.canvas.camera = Camera {
                x: -180.,
                y: -275.,
                zoom: 0.875,
            };
            window.editor.canvas.selection.clear();
            window.draw(vec![]);
            window
        }

        fn center(window: &Window, id: &str) -> Pos2 {
            let bounds = window.editor.view.scenes[window.editor.page]
                .get(id)
                .expect("item")
                .bounds;
            window
                .editor
                .canvas
                .screen(window.editor.viewport.expect("visible"), bounds)
                .center()
        }

        fn click(
            window: &mut Window,
            pos: Pos2,
            button: PointerButton,
            modifiers: Modifiers,
            delay: f64,
        ) {
            let time = window.ctx.input(|input| input.time) + delay;
            for pressed in [true, false] {
                window.draw_at(
                    vec![
                        egui::Event::ModifiersChanged(modifiers),
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button,
                            pressed,
                            modifiers,
                        },
                    ],
                    Some(time + if pressed { 0. } else { 0.01 }),
                );
            }
        }

        fn pick(window: &mut Window, id: &str, modifiers: Modifiers) {
            click(
                window,
                center(window, id),
                PointerButton::Primary,
                modifiers,
                0.6,
            );
        }

        fn double(window: &mut Window, id: &str) {
            pick(window, id, Modifiers::NONE);
            click(
                window,
                center(window, id),
                PointerButton::Primary,
                Modifiers::NONE,
                0.05,
            );
        }

        fn no_edits(window: &Window) {
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, Command::Write(_)))
            );
            assert!(window.editor.pending.is_none());
        }

        #[test]
        fn clicking_a_group_preserves_its_level_and_double_click_descends_one_step() {
            let mut window = nested();
            pick(&mut window, "first", Modifiers::NONE);
            assert_eq!(window.editor.canvas.selection, ["group"]);
            pick(&mut window, "second", Modifiers::NONE);
            assert_eq!(window.editor.canvas.selection, ["group"]);
            double(&mut window, "first");
            assert_eq!(window.editor.canvas.selection, ["sub"]);
            double(&mut window, "second");
            assert_eq!(window.editor.canvas.selection, ["second"]);
            pick(&mut window, "first", Modifiers::NONE);
            assert_eq!(window.editor.canvas.selection, ["first"]);
            pick(&mut window, "edge", Modifiers::NONE);
            assert_eq!(window.editor.canvas.selection, ["edge"]);
            pick(&mut window, "first", Modifiers::NONE);
            assert_eq!(window.editor.canvas.selection, ["sub"]);
            pick(&mut window, "b", Modifiers::NONE);
            assert_eq!(window.editor.canvas.selection, ["b"]);
            no_edits(&window);
        }

        #[test]
        fn a_command_click_bypasses_the_group_and_shift_can_toggle_a_deep_sibling() {
            let mut window = nested();
            window.editor.preferences.panels = false;
            window.editor.canvas.select("group", false);
            window.draw(vec![]);
            pick(&mut window, "first", Modifiers::COMMAND);
            assert_eq!(window.editor.canvas.selection, ["first"]);
            let add = Modifiers::COMMAND | Modifiers::SHIFT;
            pick(&mut window, "second", add);
            assert_eq!(window.editor.canvas.selection, ["first", "second"]);
            pick(&mut window, "first", add);
            assert_eq!(window.editor.canvas.selection, ["second"]);
            no_edits(&window);
        }

        #[test]
        fn a_free_spot_on_the_main_board_still_selects_the_board() {
            let mut window = nested();
            let point = window
                .editor
                .canvas
                .screen(
                    window.editor.viewport.expect("visible"),
                    Bounds::new(602., 285., 0., 0.),
                )
                .min;
            click(
                &mut window,
                point,
                PointerButton::Primary,
                Modifiers::NONE,
                0.6,
            );
            assert_eq!(window.editor.canvas.selection, ["board"]);
            pick(&mut window, "first", Modifiers::NONE);
            assert_eq!(window.editor.canvas.selection, ["group"]);
            no_edits(&window);
        }

        #[test]
        fn enter_visits_direct_children_and_shift_enter_deduplicates_visible_parents() {
            let mut window = nested();
            pick(&mut window, "first", Modifiers::NONE);
            window.press(Key::Enter);
            assert_eq!(window.editor.canvas.selection, ["sub", "edge"]);
            window.press(Key::Enter);
            assert_eq!(
                window.editor.canvas.selection,
                ["first", "second", "third", "edge"]
            );
            for ids in [
                &["sub", "group"][..],
                &["group", "board"],
                &["board"],
                &["board"],
            ] {
                window.chord(Key::Enter, Modifiers::SHIFT);
                assert_eq!(window.editor.canvas.selection, ids);
            }
            no_edits(&window);
        }

        #[test]
        fn tab_cycles_in_tree_order_skipping_invisible_and_locked_siblings() {
            let mut window = nested();
            pick(&mut window, "first", Modifiers::COMMAND);
            window.press(Key::Tab);
            assert_eq!(window.editor.canvas.selection, ["third"]);
            window.chord(Key::Tab, Modifiers::SHIFT);
            assert_eq!(window.editor.canvas.selection, ["first"]);
            window.chord(Key::Tab, Modifiers::SHIFT);
            assert_eq!(window.editor.canvas.selection, ["second"]);
            window.press(Key::Tab);
            assert_eq!(window.editor.canvas.selection, ["first"]);
            window.chord(Key::Enter, Modifiers::SHIFT);
            assert_eq!(window.editor.canvas.selection, ["sub"]);
            window.press(Key::Enter);
            assert_eq!(window.editor.canvas.selection, ["first", "second", "third"]);
            window.press(Key::Tab);
            assert_eq!(window.editor.canvas.selection, ["first"]);
            no_edits(&window);
        }

        #[test]
        fn double_clicking_or_pressing_enter_still_edits_text_and_vector_leaves() {
            let mut window = nested();
            edit(
                &mut window,
                json!([
                    {"op":"insert","parent":"sub","layer":{"id":"nested-title","name":"Заголовок",
                    "kind":{"type":"text","text":"Текст","size":18},"fill":"#354C80",
                    "bounds":{"x":121,"y":79,"width":72,"height":30}}},
                    {"op":"insert","parent":"sub","layer":{"id":"curve","name":"Контур",
                    "kind":{"type":"path","path":{"d":"M0 0 L72 0 L72 34 L0 34 Z","view_box":{"x":0,"y":0,"width":72,"height":34}}},
                    "fill":"#59133B","bounds":{"x":121,"y":122,"width":72,"height":34}}}
                ]),
            );
            for id in ["nested-title", "curve"] {
                for keyboard in [false, true] {
                    if keyboard {
                        pick(&mut window, id, Modifiers::COMMAND);
                        window.press(Key::Enter);
                    } else {
                        window.editor.canvas.select(id, false);
                        double(&mut window, id);
                    }
                    assert_eq!(window.editor.canvas.selection, [id]);
                    assert_eq!(window.editor.canvas.path.is_some(), id == "curve");
                    assert_eq!(window.editor.inline.is_some(), id == "nested-title");
                    window.press(Key::Escape);
                    window.draw(vec![]);
                    assert!(window.editor.inline.is_none());
                    assert!(window.editor.canvas.path.is_none());
                }
            }
            no_edits(&window);
        }

        #[test]
        fn same_named_layers_are_distinguishable_in_front_to_back_order() {
            let mut window = nested();
            edit(
                &mut window,
                json!([
                    {"op":"set","id":"first","fields":{"name":"Кнопка"}},
                    {"op":"set","id":"second","fields":{"name":"Кнопка","x":15,"y":20}}
                ]),
            );
            window.editor.preferences.panels = false;
            window.draw(vec![]);
            let point = center(&window, "first");
            for (row, id) in [("1. Кнопка", "second"), ("2. Кнопка", "first")] {
                click(
                    &mut window,
                    point,
                    PointerButton::Secondary,
                    Modifiers::NONE,
                    0.6,
                );
                window.draw(vec![]);
                window.button("Выбрать слой");
                window.draw(vec![]);
                assert!(window.controls["1. Кнопка"].y < window.controls["2. Кнопка"].y);
                window.button(row);
                assert_eq!(window.editor.canvas.selection, [id]);
            }
            no_edits(&window);
        }

        #[test]
        fn a_root_component_and_its_instance_both_open_one_level_at_a_time() {
            let mut window = nested();
            edit(
                &mut window,
                json!([
                    {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
                    {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":680,"y":0}
                ]),
            );
            for board in ["board", "copy"] {
                let scene = &window.editor.view.scenes[window.editor.page];
                let group = &scene.get(board).expect("component").layer.children()[2];
                let sub = &group.children()[0];
                let ids = [
                    group.id.clone(),
                    sub.id.clone(),
                    sub.children()[0].id.clone(),
                ];
                window.press(Key::Escape);
                let expected = center(&window, board);
                let pointer = center(&window, &ids[2]);
                let output = inspect_frame(&mut window, vec![egui::Event::PointerMoved(pointer)]);
                assert!(output.shapes.iter().any(|entry|matches!(&entry.shape,egui::Shape::Path(path)
                        if path.closed && path.points.len()==4 && egui::Rect::from_points(&path.points).center().distance(expected)<0.02)),
                        "missing component hover on {board}");
                pick(&mut window, &ids[2], Modifiers::NONE);
                assert_eq!(window.editor.canvas.selection, [board]);
                for id in &ids[..2] {
                    double(&mut window, &ids[2]);
                    assert_eq!(window.editor.canvas.selection, [id.as_str()]);
                }
                pick(&mut window, &ids[2], Modifiers::COMMAND);
                assert_eq!(window.editor.canvas.selection, [ids[2].as_str()]);
            }
            no_edits(&window);
        }

        #[test]
        fn tab_keeps_the_layer_filter_after_a_canvas_click_and_escape_returns_to_the_tree() {
            let mut window = nested();
            edit(
                &mut window,
                json!([
                    {"op":"set","id":"first","fields":{"name":"Метка А"}},
                    {"op":"set","id":"third","fields":{"name":"Метка В"}}
                ]),
            );
            window.chord(Key::F, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("Метка".into())]);
            window.draw(vec![]);
            assert!(window.controls.contains_key("Метка В"));
            assert!(!window.controls.contains_key("Правая"));
            pick(&mut window, "second", Modifiers::COMMAND);
            assert_eq!(window.editor.canvas.selection, ["second"]);
            assert!(!window.ctx.egui_wants_keyboard_input());
            window.press(Key::Tab);
            assert_eq!(window.editor.canvas.selection, ["third"]);
            window.chord(Key::Tab, Modifiers::SHIFT);
            assert_eq!(window.editor.canvas.selection, ["first"]);
            window.press(Key::Escape);
            window.draw(vec![]);
            assert!(window.controls.contains_key("Правая"));
            assert_eq!(window.editor.canvas.selection, ["first"]);
            window.press(Key::Tab);
            assert_eq!(window.editor.canvas.selection, ["third"]);
            window.press(Key::Escape);
            assert_eq!(window.editor.canvas.selection, Vec::<String>::new());
            pick(&mut window, "first", Modifiers::NONE);
            assert_eq!(window.editor.canvas.selection, ["group"]);
            no_edits(&window);
        }

        #[test]
        fn a_move_owns_selection_until_escape_even_with_the_layer_filter_open() {
            let mut window = nested();
            window.chord(Key::F, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("Нижняя".into())]);
            window.draw(vec![]);
            let pos = center(&window, "first");
            let end = center(&window, "b");
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            window.draw(vec![egui::Event::PointerMoved(pos), button(pos, true)]);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            assert_eq!(window.editor.canvas.selection, ["group"], "grab");
            window.press(Key::Tab);
            assert_eq!(window.editor.canvas.selection, ["group"], "Tab");
            window.press(Key::Enter);
            assert_eq!(window.editor.canvas.selection, ["group"], "Enter");
            window.press(Key::Escape);
            assert_eq!(window.editor.canvas.selection, ["group"], "Escape");
            window.draw(vec![button(end, false)]);
            no_edits(&window);
            assert!(window.editor.filtering_layers());
            assert_eq!(window.editor.canvas.selection, ["group"]);
            window.press(Key::Escape);
            assert!(!window.editor.filtering_layers());
        }

        #[test]
        fn choosing_layers_never_consumes_the_undo_for_the_previous_real_edit() {
            use super::{Action, Actor, Event, View, Write};
            use std::sync::Arc;
            let mut window = nested();
            let mut state = (*window.editor.view.state).clone();
            let previous = state.document.clone();
            let change = previous
                .apply(&[Operation::Move {
                    id: "first".into(),
                    dx: 14.,
                    dy: 0.,
                }])
                .expect("real move");
            state.document = change.document;
            state.sequence += 1;
            state.revision += 1;
            let revision = state.revision;
            state.history.push(etch_core::protocol::Change {
                label: "Движение".into(),
                author: Actor::Agent,
                member: None,
                revision,
                sequence: state.sequence,
                timestamp_ms: 1,
                undo_of: None,
            });
            window
                .updates
                .send(Event::Updated(Arc::new(
                    View::build(Arc::new(state), None).expect("view"),
                )))
                .expect("snapshot");
            window.draw(vec![]);
            double(&mut window, "first");
            window.press(Key::Enter);
            window.chord(Key::Enter, Modifiers::SHIFT);
            pick(&mut window, "first", Modifiers::COMMAND);
            no_edits(&window);
            window.chord(Key::Z, Modifiers::COMMAND);
            let undone: Vec<_> = window
                .commands
                .try_iter()
                .filter_map(|command| match command {
                    Command::Write(Write {
                        action: Action::Undo { base, revision },
                        ..
                    }) => Some((base, revision)),
                    _ => None,
                })
                .collect();
            assert_eq!(undone, [(revision, revision)]);
            assert_eq!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .revert(&change.inverse)
                    .expect("undo")
                    .document,
                previous
            );
        }

        #[test]
        fn the_context_menu_pins_the_original_stack_and_previews_the_candidate_before_selection() {
            let mut window = nested();
            window.editor.preferences.panels = false;
            window.draw(vec![]);
            let point = center(&window, "first");
            click(
                &mut window,
                point,
                PointerButton::Secondary,
                Modifiers::NONE,
                0.6,
            );
            window.draw(vec![]);
            assert_eq!(window.editor.canvas.selection, ["group"]);
            window.button("Выбрать слой");
            window.draw(vec![]);
            for label in ["Карточка", "Вложенная", "Нижняя", "a"] {
                assert!(window.controls.contains_key(label), "missing {label}");
            }
            for hidden in ["Правая", "Замок", "Секрет", "Верхняя"] {
                assert!(!window.controls.contains_key(hidden), "unexpected {hidden}");
            }
            let row = window.controls["a"];
            let expected = center(&window, "a");
            let output = inspect_frame(&mut window, vec![egui::Event::PointerMoved(row)]);
            assert!(output.shapes.iter().any(
                |entry| matches!(&entry.shape,egui::Shape::Path(path)
                            if path.closed && path.points.len()==4 && path.stroke.width>=2. &&
                            egui::Rect::from_points(&path.points).center().distance(expected)<0.02)
            ));
            assert_eq!(window.editor.canvas.selection, ["group"]);
            window.click(row.x, row.y);
            assert_eq!(window.editor.canvas.selection, ["a"]);
            assert!(!egui::Popup::is_any_open(&window.ctx));
            no_edits(&window);
        }

        #[test]
        fn clipping_and_ellipse_corners_do_not_offer_invisible_menu_entries() {
            let mut window = nested();
            edit(
                &mut window,
                json!([
                    {"op":"insert","parent":"board","layer":{"id":"disc","name":"Круг","kind":{"type":"ellipse"},
                    "fill":"#59133B","bounds":{"x":119,"y":106,"width":72,"height":72}}},
                    {"op":"insert","parent":"board","layer":{"id":"clip","name":"Обрезка",
                    "kind":{"type":"board","children":[{"id":"outside","name":"За рамкой","kind":{"type":"rectangle"},
                      "fill":"#0012FE","bounds":{"x":-145,"y":-13,"width":79,"height":87}}]},
                    "fill":"#458A70","bounds":{"x":242,"y":101,"width":86,"height":75}}}
                ]),
            );
            window.editor.preferences.panels = false;
            window.draw(vec![]);
            let point = center(&window, "first");
            click(
                &mut window,
                point,
                PointerButton::Secondary,
                Modifiers::NONE,
                0.6,
            );
            window.draw(vec![]);
            window.button("Выбрать слой");
            window.draw(vec![]);
            for hidden in ["Круг", "Обрезка", "За рамкой"] {
                assert!(!window.controls.contains_key(hidden), "unexpected {hidden}");
            }
            window.button("Нижняя");
            assert_eq!(window.editor.canvas.selection, ["first"]);
            no_edits(&window);
        }

        #[test]
        fn a_viewer_can_drill_down_without_changing_geometry() {
            let mut window = nested();
            window.editor.actor = etch_core::protocol::Actor::Viewer;
            double(&mut window, "first");
            assert_eq!(window.editor.canvas.selection, ["sub"]);
            window.press(Key::Enter);
            assert_eq!(window.editor.canvas.selection, ["first", "second", "third"]);
            pick(&mut window, "first", Modifiers::COMMAND);
            let start = center(&window, "first");
            let end = center(&window, "b");
            window.drag(start, end);
            assert_eq!(center(&window, "first"), start);
            assert!(window.editor.rail == crate::Rail::Inspect);
            no_edits(&window);
        }

        #[test]
        fn shortcut_help_explains_deep_selection_and_both_directions_in_the_tree() {
            let mut window = nested();
            window.press(Key::F1);
            window.draw(vec![egui::Event::Text("вложенн".into())]);
            let visible = super::measurements(&mut window, egui::pos2(800., 400.), false);
            assert!(
                visible
                    .iter()
                    .any(|label| label == "Выбрать вложенную фигуру"),
                "{visible:?}"
            );
            assert!(visible.iter().any(|label| label.ends_with("+клик")));
            assert!(visible.iter().any(|label| label == "Выбрать дочерние слои"));
            assert!(visible.iter().any(|label| label == "Выбрать родителя"));
            window.press(Key::Escape);
            no_edits(&window);
        }

        #[test]
        fn the_hover_outline_predicts_the_click_with_and_without_deep_selection() {
            let mut window = nested();
            let point = center(&window, "first");
            for (keys, id) in [(Modifiers::NONE, "group"), (Modifiers::COMMAND, "first")] {
                let expected = center(&window, id);
                let output = inspect_frame(
                    &mut window,
                    vec![
                        egui::Event::ModifiersChanged(keys),
                        egui::Event::PointerMoved(point),
                    ],
                );
                assert!(output.shapes.iter().any(|entry|matches!(&entry.shape,egui::Shape::Path(path)
                                if path.closed && path.points.len()==4 && egui::Rect::from_points(&path.points).center().distance(expected)<0.02)),
                                "missing hover on {id}");
            }
            no_edits(&window);
        }
    }

    mod board_transfers {
        use super::{Action, Command, Window, Write, inspect_frame};
        use eframe::egui::{self, Key, Modifiers, Pos2, pos2, vec2};
        use etch_core::{
            document::Bounds,
            edit::Operation,
            scene::{Camera, Item, Scene},
        };
        use serde_json::{Value, json};

        fn edit(window: &mut Window, changes: Value) {
            let operations: Vec<Operation> = serde_json::from_value(changes).expect("setup");
            window.remote(&operations);
        }

        fn sample() -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            edit(
                &mut window,
                json!([
                    {"op":"set","id":"a","fields":{"x":120,"y":110,"width":80,"height":40,"fill":"#5A69C3"}},
                    {"op":"insert","parent":"sample","layer":{
                        "id":"east","name":"Вторая","kind":{"type":"board"},"fill":"#E3E4F5",
                        "bounds":{"x":760,"y":20,"width":440,"height":320}
                    }}
                ]),
            );
            window.editor.canvas.camera = Camera {
                x: -180.,
                y: -290.,
                zoom: 0.625,
            };
            window.editor.canvas.select("a", false);
            window.draw(vec![]);
            window
        }

        fn scene(window: &Window) -> &Scene {
            &window.editor.view.scenes[window.editor.page]
        }

        fn item<'a>(window: &'a Window, id: &str) -> &'a Item {
            scene(window).get(id).expect("dragged layer")
        }

        fn screen(window: &Window, (x, y): (f32, f32)) -> Pos2 {
            window
                .editor
                .canvas
                .screen(
                    window.editor.viewport.expect("visible"),
                    Bounds::new(x, y, 0., 0.),
                )
                .min
        }

        fn center(window: &Window, id: &str) -> Pos2 {
            screen(window, item(window, id).bounds.center())
        }

        fn pointer(window: &mut Window, pos: Pos2, pressed: bool, modifiers: Modifiers) {
            window.draw(vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers,
                },
            ]);
        }

        fn parent<'a>(window: &'a Window, id: &str) -> Option<&'a str> {
            item(window, id)
                .parent
                .map(|i| scene(window).items[i].layer.id.as_str())
        }

        fn no_edits(window: &Window) {
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, Command::Write(_)))
            );
            assert!(window.editor.pending.is_none());
        }

        fn drag(window: &mut Window, start: Pos2, end: Pos2, modifiers: Modifiers) {
            pointer(window, start, true, modifiers);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            no_edits(window);
            pointer(window, end, false, modifiers);
        }

        fn visible_at(window: &mut Window, end: Pos2, highlight: bool) {
            let ink = crate::style::color("#5A69C3");
            let board = crate::style::color("#E3E4F5");
            let corner = screen(window, item(window, "east").world((0., 0.)));
            let shapes = inspect_frame(window, vec![]).shapes;
            let source=shapes.iter().position(|shape| matches!(&shape.shape,egui::Shape::Rect(rect)
                                if rect.fill==ink && shape.clip_rect.contains(end) && rect.rect.center().distance(end)<0.02)).expect("the layer must be visible under the pointer outside its previous clip");
            let dest = shapes
                .iter()
                .position(|shape| {
                    matches!(&shape.shape,egui::Shape::Rect(rect)
                                if rect.fill==board)
                })
                .expect("destination board");
            assert!(source > dest, "the old z-order concealed the layer");
            let marked = shapes.iter().any(|shape| {
                matches!(&shape.shape,egui::Shape::Path(path)
                                if path.closed && path.points.iter().any(|p|p.distance(corner)<0.05)
                                    && path.stroke.width>=2.)
            });
            assert_eq!(marked, highlight);
        }

        #[test]
        fn the_inspector_previews_the_new_local_frame_and_orientation_before_releasing() {
            let properties = |window: &mut Window| {
                let mut fields = std::collections::HashMap::new();
                for (_, node) in inspect_frame(window, vec![])
                    .platform_output
                    .accesskit_update
                    .expect("window")
                    .nodes
                {
                    if let Some(key) = node.label()
                        && matches!(key, "X" | "Y" | "Угол, °" | "↔ X" | "↕ Y")
                        && (node.value().is_some()
                            || node.toggled().is_some()
                            || node.is_selected().is_some())
                    {
                        fields.insert(
                            key.to_owned(),
                            (
                                node.value().map(str::to_owned),
                                node.toggled(),
                                node.is_selected(),
                            ),
                        );
                    }
                }
                assert_eq!(fields.len(), 5, "{fields:?}");
                fields
            };
            let mut window = sample();
            edit(
                &mut window,
                json!([
                    {"op":"set","id":"a","fields":{"transform":{"rotation":14}}},
                    {"op":"set","id":"east","fields":{"transform":{"rotation":-20,"flip_x":true}}}
                ]),
            );
            let original = properties(&mut window);
            let start = center(&window, "a");
            let end = screen(&window, item(&window, "east").world((230., 140.)));
            pointer(&mut window, start, true, Modifiers::ALT);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let preview = properties(&mut window);
            no_edits(&window);
            pointer(&mut window, end, false, Modifiers::ALT);
            window.commit();
            let saved = properties(&mut window);
            assert_eq!(saved["X"].0.as_deref(), Some("190"));
            assert_eq!(saved["Y"].0.as_deref(), Some("120"));
            assert_eq!(saved["Угол, °"].0.as_deref(), Some("-34"));
            assert_ne!(saved["↔ X"], original["↔ X"]);
            assert_eq!(saved, preview);
            no_edits(&window);
        }

        #[test]
        fn dragging_a_selected_group_reveals_clipped_children_but_preserves_hidden_ones() {
            let mut window = sample();
            edit(
                &mut window,
                json!([{"op":"insert","parent":"board","layer":{
                    "id":"group","name":"Группа","kind":{"type":"group","children":[
                        {"id":"handle","name":"Вот","kind":{"type":"rectangle"},"fill":"#F9CA04",
                            "bounds":{"x":14,"y":20,"width":46,"height":46}},
                        {"id":"extra","name":"Вне","kind":{"type":"rectangle"},"fill":"#4512A5",
                            "bounds":{"x":115,"y":20,"width":46,"height":46}},
                        {"id":"secret","name":"Скрытый","kind":{"type":"rectangle"},"fill":"#FF13AC","hidden":true,
                            "bounds":{"x":180,"y":20,"width":30,"height":46}}
                    ]},"fill":"#FFFFFF","bounds":{"x":550,"y":110,"width":220,"height":86}
                }}]),
            );
            window.editor.canvas.select("group", false);
            window.draw(vec![]);
            assert!(item(&window, "extra").visible_bounds.is_none());
            let start = center(&window, "handle");
            let end = screen(&window, (882., 168.));
            pointer(&mut window, start, true, Modifiers::ALT);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let shapes = inspect_frame(&mut window, vec![]).shapes;
            let visible = |color: &str| {
                shapes.iter().any(|entry|matches!(&entry.shape,egui::Shape::Rect(rect)
                            if rect.fill==crate::style::color(color) && entry.clip_rect.contains(rect.rect.center())))
            };
            assert!(visible("#4512A5"));
            assert!(!visible("#FF13AC"));
            pointer(&mut window, end, false, Modifiers::ALT);
            window.commit();
            assert_eq!(window.editor.canvas.selection, ["group"]);
            assert_eq!(parent(&window, "group"), Some("east"));
            assert_eq!(parent(&window, "handle"), Some("group"));
            assert_eq!(parent(&window, "extra"), Some("group"));
            assert!(item(&window, "extra").visible_bounds.is_some());
            assert!(item(&window, "secret").visible_bounds.is_none());
        }

        #[test]
        fn a_sibling_outside_the_viewport_enters_it_during_a_transfer() {
            let mut window = sample();
            edit(
                &mut window,
                json!([{"op":"insert","parent":"sample","layer":{
                    "id":"group","name":"Группа","kind":{"type":"group","children":[
                        {"id":"handle","name":"Правый","kind":{"type":"rectangle"},"fill":"#F9CA04",
                            "bounds":{"x":350,"y":20,"width":46,"height":46}},
                        {"id":"extra","name":"Левый","kind":{"type":"rectangle"},"fill":"#4512A5",
                            "bounds":{"x":175,"y":20,"width":46,"height":46}}
                    ]},"fill":"#FFFFFF","bounds":{"x":-420,"y":110,"width":440,"height":86}
                }}]),
            );
            window.editor.canvas.select("group", false);
            window.draw(vec![]);
            let start = center(&window, "handle");
            let before = center(&window, "extra");
            let end = center(&window, "east");
            let expected = before + (end - start);
            let viewport = window.editor.viewport.expect("visible");
            assert!(!viewport.contains(before) && viewport.contains(expected));
            pointer(&mut window, start, true, Modifiers::ALT);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            assert!(inspect_frame(&mut window, vec![]).shapes.iter().any(|entry|
                        matches!(&entry.shape,egui::Shape::Rect(rect)
                            if rect.fill==crate::style::color("#4512A5") && entry.clip_rect.contains(expected)
                            && rect.rect.center().distance(expected) < 0.02)));
            pointer(&mut window, end, false, Modifiers::ALT);
            window.commit();
            assert_eq!(parent(&window, "group"), Some("east"));
            assert!(center(&window, "extra").distance(expected) < 0.02);
        }

        #[test]
        fn a_groups_own_board_cannot_be_chosen_as_its_new_parent() {
            let mut window = sample();
            edit(
                &mut window,
                json!([{"op":"insert","parent":"board","layer":{
                    "id":"group","name":"Группа","kind":{"type":"group","children":[
                        {"id":"handle","name":"Ручка","kind":{"type":"rectangle"},"fill":"#F9CA04",
                            "bounds":{"x":20,"y":24,"width":52,"height":54}},
                        {"id":"inner","name":"Внутри","kind":{"type":"board"},"fill":"#4512A5",
                            "bounds":{"x":115,"y":16,"width":70,"height":74}}
                    ]},"fill":"#FFFFFF","bounds":{"x":102,"y":94,"width":220,"height":110}
                }}]),
            );
            window.editor.canvas.select("group", false);
            window.draw(vec![]);
            let start = center(&window, "handle");
            let end = center(&window, "inner");
            drag(&mut window, start, end, Modifiers::ALT);
            window.commit();
            assert_eq!(parent(&window, "group"), Some("board"));
            assert_eq!(parent(&window, "inner"), Some("group"));
            assert_eq!(parent(&window, "handle"), Some("group"));
            assert!(center(&window, "handle").distance(end) < 0.02);
        }

        #[test]
        fn shift_click_still_toggles_a_layer_and_a_managed_source_stays_in_its_layout() {
            let mut window = sample();
            let pos = center(&window, "a");
            pointer(&mut window, pos, true, Modifiers::SHIFT);
            pointer(&mut window, pos, false, Modifiers::SHIFT);
            assert_eq!(window.editor.canvas.selection, Vec::<String>::new());
            no_edits(&window);
            edit(
                &mut window,
                json!([{"op":"set","id":"board","fields":{"layout":{"type":"flex"}}}]),
            );
            let start = center(&window, "a");
            let end = center(&window, "east");
            drag(&mut window, start, end, Modifiers::ALT);
            assert_eq!(parent(&window, "a"), Some("board"));
            no_edits(&window);
        }

        #[test]
        fn snapping_during_a_transfer_uses_the_destination_boards_guide() {
            let mut window = sample();
            edit(
                &mut window,
                json!([{"op":"set_guides","page":"sample","guides":[
                    {"id":"to","axis":"x","position":214.5,"board":"east"}
                ]}]),
            );
            window.editor.preferences.guides.visible = true;
            window.editor.preferences.guides.snap = true;
            window.editor.preferences.rulers = true;
            window.editor.preferences.dynamic = false;
            let start = center(&window, "a");
            let end = screen(&window, (972., 184.));
            drag(&mut window, start, end, Modifiers::NONE);
            window.commit();
            assert_eq!(parent(&window, "a"), Some("east"));
            assert!((item(&window, "a").layer.bounds.x - 174.5).abs() < 0.001);
        }

        #[test]
        fn the_layer_stays_above_the_destination_from_hover_until_commit() {
            let mut window = sample();
            let start = center(&window, "a");
            let end = center(&window, "east");
            pointer(&mut window, start, true, Modifiers::ALT);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            no_edits(&window);
            visible_at(&mut window, end, true);
            pointer(&mut window, end, false, Modifiers::ALT);
            visible_at(&mut window, end, false);
            window.commit();
            visible_at(&mut window, end, false);
            assert_eq!(parent(&window, "a"), Some("east"));
            assert_eq!(
                item(&window, "a").layer.bounds,
                Bounds::new(180., 140., 80., 40.)
            );
            assert_eq!(window.editor.canvas.selection, ["a"]);
            no_edits(&window);
        }

        #[test]
        fn a_scene_update_before_the_ack_cannot_shift_the_next_sibling() {
            let mut window = sample();
            let start = center(&window, "a");
            let end = center(&window, "east");
            let sibling = center(&window, "b");
            let color = crate::style::color(&item(&window, "b").layer.fill);
            drag(&mut window, start, end, Modifiers::ALT);
            let operations = window
                .commands
                .try_iter()
                .find_map(|message| match message {
                    Command::Write(Write {
                        action: Action::Edit { operations, .. },
                        ..
                    }) => Some(operations),
                    _ => None,
                })
                .expect("one drop");
            window.remote(&operations);
            assert_eq!(parent(&window, "a"), Some("east"));
            assert!(window.editor.pending.is_some());
            visible_at(&mut window, end, false);
            assert!(inspect_frame(&mut window, vec![]).shapes.iter().any(
                |entry| matches!(&entry.shape,egui::Shape::Rect(rect)
                        if rect.fill==color && entry.clip_rect.contains(sibling)
                        && rect.rect.center().distance(sibling) < 0.02)
            ));
        }

        #[test]
        fn a_pending_drop_never_moves_the_layer_at_the_same_index_on_another_page() {
            let mut window = sample();
            edit(
                &mut window,
                json!([{"op":"add_page","page":{
                "id":"other","name":"Другая","background":"#FFFFFF","layers":[
                    {"id":"surface","name":"Доска","kind":{"type":"board","children":[
                        {"id":"chip","name":"Чип","kind":{"type":"rectangle"},"fill":"#A0347D",
                            "bounds":{"x":200,"y":110,"width":46,"height":46}}
                    ]},"fill":"#FFFFFF","bounds":{"x":0,"y":0,"width":500,"height":320}}
                ]}}]),
            );
            let start = center(&window, "a");
            let end = center(&window, "east");
            drag(&mut window, start, end, Modifiers::ALT);
            window.editor.go_to("other");
            window.draw(vec![]);
            let chip = center(&window, "chip");
            assert!(window.editor.pending.is_some());
            assert!(inspect_frame(&mut window, vec![]).shapes.iter().any(
                |entry| matches!(&entry.shape,egui::Shape::Rect(rect)
                        if rect.fill==crate::style::color("#A0347D") && entry.clip_rect.contains(chip)
                        && rect.rect.center().distance(chip) < 0.02)
            ));
        }

        #[test]
        fn a_drop_reveals_the_selected_layer_inside_its_new_collapsed_board() {
            let mut window = sample();
            let start = center(&window, "a");
            let end = center(&window, "east");
            drag(&mut window, start, end, Modifiers::ALT);
            window.commit();
            window.draw(vec![]);
            let selected = window.controls.get("a").expect("moved row in the tree");
            let board = window.controls.get("Вторая").expect("expanded board");
            assert!(selected.x < window.editor.viewport.expect("visible").left());
            assert!(selected.y > board.y && selected.y - board.y <= 37.);
        }

        #[test]
        fn dropping_on_an_empty_page_and_then_back_keeps_the_same_layer_identity() {
            let mut window = sample();
            let start = center(&window, "a");
            let empty = screen(&window, (702., 412.));
            drag(&mut window, start, empty, Modifiers::ALT);
            window.commit();
            assert_eq!(parent(&window, "a"), None);
            assert_eq!(
                item(&window, "a").layer.bounds,
                Bounds::new(662., 392., 80., 40.)
            );
            let end = screen(&window, (192., 114.));
            drag(&mut window, empty, end, Modifiers::ALT);
            window.commit();
            assert_eq!(parent(&window, "a"), Some("board"));
            assert!(center(&window, "a").distance(end) < 0.01);
            assert_eq!(window.editor.canvas.selection, ["a"]);
        }

        #[test]
        fn rotated_reflected_and_nested_boards_keep_both_local_axes_in_one_undo() {
            let mut window = sample();
            edit(
                &mut window,
                json!([
                    {"op":"set","id":"board","fields":{"transform":{"rotation":25,"flip_y":true}}},
                    {"op":"set","id":"a","fields":{"transform":{"rotation":-42,"flip_x":true}}},
                    {"op":"set","id":"east","fields":{"transform":{"rotation":-34,"flip_x":true}}},
                    {"op":"insert","parent":"east","layer":{"id":"shelf","name":"Вложенная",
                     "kind":{"type":"board"},"fill":"#049A5A","bounds":{"x":105,"y":60,"width":230,"height":200},
                     "transform":{"rotation":18,"flip_y":true}}}
                ]),
            );
            let layer = item(&window, "a");
            let start = screen(&window, layer.world((27., 13.)));
            let end = screen(&window, item(&window, "shelf").world((112.75, 84.25)));
            let before = layer.bounds;
            let points = [(0., 0.), (80., 0.), (0., 40.), (27., 13.)].map(|p| (p, layer.world(p)));
            drag(&mut window, start, end, Modifiers::ALT);
            let operations = window
                .commands
                .try_iter()
                .find_map(|message| match message {
                    Command::Write(Write {
                        action:
                            Action::Edit {
                                base, operations, ..
                            },
                        ..
                    }) => {
                        assert_eq!(base, window.editor.view.state.revision);
                        Some(operations)
                    }
                    _ => None,
                })
                .expect("one undo step");
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, Command::Write(_)))
            );
            let doc = &window.editor.view.state.document;
            let changed = doc.apply(&operations).expect("move and orient");
            let scene =
                Scene::for_document(&changed.document, &changed.document.pages[1]).expect("moved");
            let moved = scene.get("a").expect("same id");
            assert_eq!(moved.parent, scene.index_of("shelf"));
            assert_eq!(
                (moved.bounds.width, moved.bounds.height),
                (before.width, before.height)
            );
            let delta = (end - start) / 0.625;
            for (p, (x, y)) in points {
                let (u, v) = moved.world(p);
                assert!(
                    (vec2(u - x, v - y) - delta).length() < 0.001,
                    "axis moved at {p:?}"
                );
            }
            let undo = changed.document.revert(&changed.inverse).expect("undo");
            assert_eq!(undo.document, *doc);
            assert_eq!(
                doc.revert(&undo.inverse).expect("redo").document,
                changed.document
            );
        }

        #[test]
        fn moving_multiple_roots_uses_paint_order_and_keeps_their_relative_offsets() {
            let mut window = sample();
            window.editor.canvas.selection = vec!["b".into(), "a".into()];
            let start = center(&window, "a");
            let gap = center(&window, "b") - start;
            let end = screen(&window, (812., 100.));
            drag(&mut window, start, end, Modifiers::ALT);
            window.commit();
            let ids: Vec<_> = item(&window, "east")
                .layer
                .children()
                .iter()
                .map(|l| l.id.as_str())
                .collect();
            assert_eq!(ids, ["a", "b"]);
            assert!((center(&window, "b") - center(&window, "a") - gap).length() < 0.01);
            assert_eq!(window.editor.canvas.selection, ["b", "a"]);
        }

        #[test]
        fn escape_stale_revisions_and_releasing_outside_the_viewport_cancel_the_drop() {
            for mode in ["escape", "remote", "outside"] {
                let mut window = sample();
                let start = center(&window, "a");
                let end = center(&window, "east");
                pointer(&mut window, start, true, Modifiers::NONE);
                window.draw(vec![egui::Event::PointerMoved(end)]);
                let finish = match mode {
                    "escape" => {
                        window.press(Key::Escape);
                        end
                    }
                    "remote" => {
                        edit(
                            &mut window,
                            json!([{"op":"move","id":"east","dx":-44,"dy":0}]),
                        );
                        end
                    }
                    _ => pos2(1500., 780.),
                };
                pointer(&mut window, finish, false, Modifiers::NONE);
                no_edits(&window);
                assert_eq!(parent(&window, "a"), Some("board"));
                assert!(center(&window, "a").distance(start) < 0.01);
            }
        }

        #[test]
        fn a_blocked_or_managed_destination_cannot_capture_free_children() {
            for fields in [
                json!({"locked":true}),
                json!({"layout":{"type":"flex"}}),
                json!({"layout":{"type":"grid","columns":[{"type":"fraction","value":1}]}}),
            ] {
                let mut window = sample();
                edit(
                    &mut window,
                    json!([{"op":"set","id":"east","fields":fields}]),
                );
                let start = center(&window, "a");
                let end = center(&window, "east");
                drag(&mut window, start, end, Modifiers::NONE);
                no_edits(&window);
                assert_eq!(parent(&window, "a"), Some("board"));
            }
        }

        #[test]
        fn zooming_the_canvas_mid_drag_keeps_the_grabbed_point_under_the_pointer() {
            let mut window = sample();
            let start = screen(&window, item(&window, "a").world((27., 12.)));
            let end = center(&window, "east");
            pointer(&mut window, start, true, Modifiers::ALT);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            window.draw(vec![egui::Event::Zoom(1.25)]);
            assert!(window.editor.canvas.camera.zoom > 0.7);
            pointer(&mut window, end, false, Modifiers::ALT);
            window.commit();
            assert_eq!(parent(&window, "a"), Some("east"));
            let saved = screen(&window, item(&window, "a").world((27., 12.)));
            assert!(saved.distance(end) < 0.02, "{saved:?} instead of {end:?}");
        }

        #[test]
        fn shift_constrains_page_axes_and_alt_keeps_a_subpixel_offset() {
            let mut window = sample();
            let start = center(&window, "a");
            let shift = Modifiers::SHIFT | Modifiers::ALT;
            let end = screen(&window, (851.25, 172.5));
            drag(&mut window, start, end, shift);
            window.commit();
            assert_eq!(parent(&window, "a"), Some("east"));
            let expected = pos2(end.x, start.y);
            assert!(center(&window, "a").distance(expected) < 0.001);
        }
    }

    mod handles {
        use super::{Command, Window};
        use eframe::egui::{self, CursorIcon, Key, Modifiers, Pos2, Vec2, vec2};
        use etch_core::{document::Bounds, edit::Operation, scene::Item, transform::Transform};
        use serde_json::json;

        fn sample() -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            window.editor.zoom = Some(crate::Zoom::Exact(0.625));
            window.draw(Vec::new());
            window
        }

        fn item<'a>(window: &'a Window, id: &str) -> &'a Item {
            window.editor.view.scenes[window.editor.page]
                .get(id)
                .expect("layer in scene")
        }

        fn point(window: &Window, id: &str, unit: (f32, f32)) -> Pos2 {
            let layer = item(window, id);
            let bounds = layer.bounds;
            let (x, y) = layer.world((unit.0 * bounds.width, unit.1 * bounds.height));
            window
                .editor
                .canvas
                .screen(
                    window.editor.viewport.expect("visible"),
                    Bounds::new(x, y, 0., 0.),
                )
                .min
        }

        fn rotate(vector: Vec2, rotation: f32) -> Vec2 {
            let (x, y) = Transform {
                rotation,
                ..Transform::default()
            }
            .vector((vector.x, vector.y));
            vec2(x, y)
        }

        fn pointer(window: &mut Window, pos: Pos2, pressed: bool, modifiers: Modifiers) {
            window.draw(vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers,
                },
            ]);
        }

        fn drag(window: &mut Window, start: Pos2, end: Pos2, modifiers: Modifiers) {
            pointer(window, start, true, modifiers);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            no_write(window);
            pointer(window, end, false, modifiers);
            window.commit();
        }

        fn no_write(window: &Window) {
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, Command::Write(_)))
            );
        }

        fn fields(window: &mut Window) -> std::collections::HashMap<String, String> {
            super::inspect_frame(window, Vec::new())
                .platform_output
                .accesskit_update
                .expect("window")
                .nodes
                .into_iter()
                .filter_map(|(_, node)| Some((node.label()?.to_owned(), node.value()?.to_owned())))
                .collect()
        }

        fn cursor(window: &mut Window, pos: Pos2) -> CursorIcon {
            super::inspect_frame(window, vec![egui::Event::PointerMoved(pos)])
                .platform_output
                .cursor_icon
        }

        fn near(a: f32, b: f32) {
            assert!((a - b).abs() < 0.002, "expected {b}, got {a}");
        }

        fn both() -> Window {
            let mut window = sample();
            window.editor.canvas.select("b", true);
            window.draw(Vec::new());
            window
        }

        fn painted(window: &mut Window, id: &str) -> egui::Rect {
            let color = crate::style::color(&item(window, id).layer.fill);
            let output = super::inspect_frame(window, Vec::new());
            let viewport = window.editor.viewport.expect("visible");
            let mut bounds = egui::Rect::NOTHING;
            for primitive in window.ctx.tessellate(output.shapes, 1.) {
                if let egui::epaint::Primitive::Mesh(mesh) = primitive.primitive {
                    for vertex in mesh
                        .vertices
                        .iter()
                        .filter(|v| v.color == color && viewport.contains(v.pos))
                    {
                        bounds.extend_with(vertex.pos);
                    }
                }
            }
            assert!(bounds.is_positive(), "{id} missing");
            bounds
        }

        #[test]
        fn the_shared_handle_scales_both_widths_and_the_gap_as_one_edit() {
            let mut window = both();
            let start = point(&window, "b", (1., 0.5));
            let end = start + vec2(60., 0.);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let properties = fields(&mut window);
            assert_eq!(properties["W"], "240");
            assert_eq!(properties["H"], "180");
            let preview = painted(&mut window, "b");
            no_write(&window);
            pointer(&mut window, end, false, Modifiers::NONE);
            window.commit();
            near(item(&window, "a").bounds.x, 80.);
            near(item(&window, "b").bounds.x, 416.);
            for id in ["a", "b"] {
                near(item(&window, id).bounds.width, 240.);
                near(item(&window, id).bounds.height, 180.);
            }
            assert_eq!(painted(&mut window, "b"), preview);
            assert_eq!(window.editor.canvas.selection, ["a", "b"]);
            no_write(&window);
        }

        #[test]
        fn rotating_a_pair_changes_positions_around_one_shared_center_and_updates_the_inspector() {
            let mut window = both();
            let center = point(&window, "board", (0.5, 0.5));
            let start = point(&window, "b", (1., 0.)) + vec2(14., -14.);
            let end = center + rotate(start - center, 94.);
            pointer(&mut window, start, true, Modifiers::SHIFT);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            assert_eq!(fields(&mut window)["Угол, °"], "90");
            no_write(&window);
            pointer(&mut window, end, false, Modifiers::SHIFT);
            window.commit();
            for (id, y) in [("a", 40.), ("b", 320.)] {
                let layer = item(&window, id);
                near(layer.transform.rotation, 90.);
                near(layer.bounds.center().0, 320.);
                near(layer.bounds.center().1, y);
                near(layer.bounds.width, 200.);
                near(layer.bounds.height, 180.);
            }
            no_write(&window);
        }

        #[test]
        fn resizing_a_free_group_scales_children_and_rotating_it_previews_the_nested_content() {
            let mut window = both();
            window.chord(Key::G, Modifiers::COMMAND);
            window.commit();
            let group = window.editor.canvas.selection[0].clone();
            let start = point(&window, &group, (1., 0.5));
            drag(&mut window, start, start + vec2(60., 0.), Modifiers::NONE);
            near(item(&window, &group).bounds.width, 576.);
            near(item(&window, "a").layer.bounds.width, 240.);
            near(item(&window, "b").layer.bounds.x, 336.);
            let center = point(&window, &group, (0.5, 0.5));
            let start = point(&window, &group, (1., 0.)) + vec2(14., -14.);
            let end = center + rotate(start - center, 37.);
            let before = painted(&mut window, "a");
            pointer(&mut window, start, true, Modifiers::SHIFT);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let preview = painted(&mut window, "a");
            assert!(preview.center().distance(before.center()) > 30.);
            no_write(&window);
            pointer(&mut window, end, false, Modifiers::SHIFT);
            window.commit();
            let after = painted(&mut window, "a");
            near(preview.min.distance(after.min), 0.);
            near(preview.max.distance(after.max), 0.);
            near(item(&window, "a").transform.rotation, 30.);
            assert!(item(&window, "a").layer.transform.is_identity());
            no_write(&window);
        }

        #[test]
        fn the_side_cursor_tracks_the_parent_axes_and_modifiers_change_during_a_drag() {
            let mut window = sample();
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set","id":"board","fields":{"transform":{"rotation":90}}}
            ]))
            .expect("parent angle");
            window.remote(&setup);
            let start = point(&window, "a", (1., 0.5));
            assert_eq!(cursor(&mut window, start), CursorIcon::ResizeVertical);
            let end = start + vec2(0., 25.);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let direct = fields(&mut window);
            assert_eq!(direct["W"], "240");
            assert_eq!(direct["H"], "180");
            let keys = Modifiers::SHIFT | Modifiers::ALT;
            window.draw(vec![egui::Event::ModifiersChanged(keys)]);
            let centered = fields(&mut window);
            assert_eq!(centered["W"], "280");
            assert_eq!(centered["H"], "252");
            assert_eq!(centered["X"], "40");
            assert_eq!(centered["Y"], "54");
            no_write(&window);
            pointer(&mut window, end, false, keys);
            window.commit();
            near(item(&window, "a").layer.bounds.center().0, 180.);
            near(item(&window, "a").layer.bounds.center().1, 180.);
        }

        #[test]
        fn a_tiny_layer_can_be_dragged_from_its_center_without_accidentally_resizing() {
            let mut window = sample();
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set","id":"a","fields":{"width":2,"height":2}}
            ]))
            .expect("small shape");
            window.remote(&setup);
            let center = point(&window, "a", (0.5, 0.5));
            assert_eq!(cursor(&mut window, center), CursorIcon::Default);
            drag(&mut window, center, center + vec2(20., 5.), Modifiers::ALT);
            assert_eq!(
                item(&window, "a").layer.bounds,
                Bounds::new(112., 98., 2., 2.)
            );
        }

        #[test]
        fn turning_the_entire_board_previews_both_rotation_and_clipping_of_its_child() {
            let mut window = sample();
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set","id":"a","fields":{"x":-40,"width":200,"height":120}}
            ]))
            .expect("partially clipped");
            window.remote(&setup);
            window.editor.canvas.select("board", false);
            window.draw(Vec::new());
            let start = point(&window, "board", (1., 0.)) + vec2(14., -14.);
            let center = point(&window, "board", (0.5, 0.5));
            let end = center + rotate(start - center, 49.);
            let before = painted(&mut window, "a");
            pointer(&mut window, start, true, Modifiers::COMMAND);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let preview = painted(&mut window, "a");
            assert!(preview.center().distance(before.center()) > 40.);
            no_write(&window);
            pointer(&mut window, end, false, Modifiers::COMMAND);
            window.commit();
            let after = painted(&mut window, "a");
            near(preview.min.distance(after.min), 0.);
            near(preview.max.distance(after.max), 0.);
            assert_eq!(
                item(&window, "a").layer.bounds,
                Bounds::new(-40., 90., 200., 120.)
            );
            near(item(&window, "board").layer.transform.rotation, 45.);
        }

        #[test]
        fn transform_handles_are_inactive_in_prototype_and_read_only_modes() {
            let mut window = sample();
            let edge = point(&window, "a", (1., 0.5));
            window.button("ПРОТОТИП");
            assert_eq!(cursor(&mut window, edge), CursorIcon::Default);
            assert!(window.controls.contains_key("Переход по щелчку"));
            window.button("ДИЗАЙН");
            assert_eq!(cursor(&mut window, edge), CursorIcon::ResizeHorizontal);
            let end = edge + vec2(40., 0.);
            pointer(&mut window, edge, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            window
                .updates
                .send(super::Event::Access(super::Actor::Viewer.into()))
                .expect("view only");
            pointer(&mut window, end, false, Modifiers::NONE);
            window.button("ДИЗАЙН");
            assert_eq!(cursor(&mut window, edge), CursorIcon::Default);
            assert_eq!(
                item(&window, "a").layer.bounds,
                Bounds::new(80., 90., 200., 180.)
            );
            no_write(&window);
        }

        #[test]
        fn the_inspector_can_enable_proportion_lock_for_dragging_and_number_fields() {
            let mut window = sample();
            window.button("Сохранять пропорции");
            window.commit();
            let start = point(&window, "a", (1., 0.5));
            drag(&mut window, start, start + vec2(25., 0.), Modifiers::NONE);
            near(item(&window, "a").bounds.width, 240.);
            near(item(&window, "a").bounds.height, 216.);
            window.button("H");
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("90".into())]);
            window.press(Key::Enter);
            window.commit();
            near(item(&window, "a").bounds.width, 100.);
            near(item(&window, "a").bounds.height, 90.);
            assert!(item(&window, "a").layer.proportions.locked);
        }

        #[test]
        fn moving_the_board_corner_updates_the_anchored_child_before_and_after_the_same_commit() {
            let mut window = sample();
            window.button("Привязка по горизонтали");
            window.button("Правый край");
            window.commit();
            assert_eq!(
                item(&window, "a").layer.constraints_h,
                etch_core::constraints::Horizontal::Right
            );
            window.button("Привязка по вертикали");
            window.button("Нижний край");
            window.commit();
            assert_eq!(
                item(&window, "a").layer.constraints_v,
                etch_core::constraints::Vertical::Bottom
            );
            window.editor.canvas.select("board", false);
            window.draw(Vec::new());
            let start = point(&window, "board", (1., 1.));
            let end = start + vec2(45., 30.);
            let original = painted(&mut window, "a");
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let preview = painted(&mut window, "a");
            near((preview.min - original.min - vec2(45., 30.)).length(), 0.);
            no_write(&window);
            pointer(&mut window, end, false, Modifiers::NONE);
            window.commit();
            assert_eq!(
                item(&window, "a").layer.bounds,
                Bounds::new(152., 138., 200., 180.)
            );
            assert_eq!(
                item(&window, "b").layer.bounds,
                Bounds::new(360., 90., 200., 180.)
            );
            assert_eq!(painted(&mut window, "a"), preview);
            no_write(&window);
        }

        #[test]
        fn a_flex_board_previews_both_the_managed_center_and_the_absolute_anchor() {
            let mut window = sample();
            let setup=serde_json::from_value::<Vec<Operation>>(json!([
                                {"op":"set","id":"a","fields":{"item":{"absolute":true},"constraints_h":"right","constraints_v":"bottom"}},
                                {"op":"set","id":"board","fields":{"layout":{"type":"flex","settings":{"justify":"center","align":"center"}}}}
                            ])).expect("flex");
            window.remote(&setup);
            window.editor.canvas.select("board", false);
            window.draw(Vec::new());
            let start = point(&window, "board", (1., 1.));
            let end = start + vec2(40., 30.);
            let first = painted(&mut window, "a");
            let second = painted(&mut window, "b");
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let pinned = painted(&mut window, "a");
            let centered = painted(&mut window, "b");
            near(
                (pinned.center() - first.center() - vec2(40., 30.)).length(),
                0.,
            );
            near(
                (centered.center() - second.center() - vec2(20., 15.)).length(),
                0.,
            );
            no_write(&window);
            pointer(&mut window, end, false, Modifiers::NONE);
            window.commit();
            assert_eq!(painted(&mut window, "a"), pinned);
            assert_eq!(painted(&mut window, "b"), centered);
            no_write(&window);
        }

        fn snapping_sample() -> Window {
            let mut window = sample();
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set","id":"a","fields":{"width":90,"height":40}},
                {"op":"set","id":"b","fields":{"y":90.75,"width":140,"height":60}}
            ]))
            .expect("separate shapes");
            window.remote(&setup);
            window
        }

        fn horizontal_feedback(window: &mut Window, from: Pos2, to: Pos2) -> bool {
            super::inspect_frame(window, Vec::new())
                .shapes
                .into_iter()
                .any(|shape| {
                    let egui::Shape::LineSegment { points: [a, b], .. } = shape.shape else {
                        return false;
                    };
                    (a.y - from.y).abs() < 0.01
                        && (b.y - to.y).abs() < 0.01
                        && a.x.min(b.x) <= from.x + 0.01
                        && a.x.max(b.x) >= to.x - 0.01
                })
        }

        #[test]
        fn snapping_connects_visible_edges_across_a_gap_only_during_the_drag() {
            let mut window = snapping_sample();
            let start = point(&window, "a", (0.5, 0.5));
            let end = start + vec2(22.5, 2.);
            let target = point(&window, "b", (0., 0.));
            let source = egui::pos2(point(&window, "a", (1., 0.)).x + 22.5, target.y);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            near(
                painted(&mut window, "a").top(),
                painted(&mut window, "b").top(),
            );
            assert!(horizontal_feedback(&mut window, source, target));
            no_write(&window);
            pointer(&mut window, end, false, Modifiers::NONE);
            assert!(!horizontal_feedback(&mut window, source, target));
            window.commit();
            near(item(&window, "a").bounds.y, 90.75);
            near(item(&window, "a").bounds.x, 116.);
        }

        fn snapping_guides() -> Window {
            let mut window = snapping_sample();
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set_guides","page":"sample","guides":[
                    {"id":"guide","axis":"x","position":116.75,"board":"board"}
                ]}
            ]))
            .expect("guide");
            window.remote(&setup);
            window
        }

        fn snapped_position(window: &mut Window, modifiers: Modifiers) -> (f32, f32) {
            let start = point(window, "a", (0.5, 0.5));
            drag(window, start, start + vec2(22.625, 2.), modifiers);
            let bounds = item(window, "a").bounds;
            (bounds.x, bounds.y)
        }

        fn board_grids(grids: &serde_json::Value) -> Window {
            let mut window = snapping_sample();
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"board","fields":{"grids":grids}}
                ]))
                .expect("design grids"),
            );
            window.chord(Key::Backslash, Modifiers::COMMAND);
            window
        }

        fn grid_lines(window: &mut Window, ink: egui::Color32) -> Vec<[Pos2; 2]> {
            super::inspect_frame(window, Vec::new())
                .shapes
                .into_iter()
                .filter_map(|entry| match entry.shape {
                    egui::Shape::LineSegment { points, stroke } if stroke.color == ink => {
                        Some(points)
                    }
                    _ => None,
                })
                .collect()
        }

        fn grid_bands(window: &mut Window, ink: egui::Color32) -> Vec<egui::Rect> {
            super::inspect_frame(window, Vec::new())
                .shapes
                .into_iter()
                .filter_map(|entry| match entry.shape {
                    egui::Shape::Rect(box_shape) if box_shape.fill == ink => Some(box_shape.rect),
                    _ => None,
                })
                .collect()
        }

        #[test]
        fn board_grid_keys_are_independent_of_ruler_and_pixel_snapping() {
            let grids = json!([
                {"type":"column","size":1,"item_length":10,"margin":116.75,"align":"left"},
                {"type":"row","size":1,"item_length":15,"margin":90.75,"align":"left"}
            ]);
            for (key, modifiers, expected) in [
                (
                    Key::G,
                    Modifiers::COMMAND | Modifiers::SHIFT,
                    (116.75, 90.75),
                ),
                (
                    Key::Quote,
                    Modifiers::COMMAND | Modifiers::SHIFT,
                    (116., 93.),
                ),
                (Key::Quote, Modifiers::COMMAND, (116., 93.)),
                (Key::Comma, Modifiers::NONE, (116.75, 90.75)),
            ] {
                let mut window = board_grids(&grids);
                window.chord(key, modifiers);
                assert_eq!(snapped_position(&mut window, Modifiers::NONE), expected);
            }
            let mut window = board_grids(&grids);
            let (x, y) = snapped_position(&mut window, Modifiers::ALT);
            near(x, 116.2);
            near(y, 93.2);
            let mut window = snapping_guides();
            window.chord(Key::Backslash, Modifiers::COMMAND);
            window.chord(Key::Quote, Modifiers::COMMAND | Modifiers::SHIFT);
            assert_eq!(
                snapped_position(&mut window, Modifiers::NONE),
                (116.75, 93.)
            );
        }

        #[test]
        fn square_grid_lines_fill_only_their_own_board_and_match_the_snap_at_fractional_zoom() {
            let grids = json!([{"type":"square","size":58.375,"color":"#2984AB","opacity":1}]);
            let ink = crate::style::color("#2984AB");
            let mut window = board_grids(&grids);
            let board = egui::Rect::from_two_pos(
                point(&window, "board", (0., 0.)),
                point(&window, "board", (1., 1.)),
            );
            let lines = grid_lines(&mut window, ink);
            assert_eq!(lines.len(), 16);
            assert!(lines.iter().flatten().all(|pos| board.contains(*pos)));
            let target = 116.75_f32.mul_add(0.625, board.left());
            assert!(
                lines
                    .iter()
                    .any(|[a, b]| (a.x - b.x).abs() < 0.01 && (a.x - target).abs() < 0.01)
            );
            window.chord(Key::Quote, Modifiers::COMMAND | Modifiers::SHIFT);
            assert_eq!(grid_lines(&mut window, ink), lines);
            window.chord(Key::Quote, Modifiers::COMMAND | Modifiers::SHIFT);
            let (x, y) = snapped_position(&mut window, Modifiers::NONE);
            near(x, 116.75);
            near(y, 96.75);
            window.chord(Key::Quote, Modifiers::COMMAND);
            assert_eq!(grid_lines(&mut window, ink), Vec::<[Pos2; 2]>::new());
        }

        #[test]
        fn displayed_columns_and_rows_follow_the_board_size_alignment_and_gutter() {
            let grids = json!([
                {"type":"column","size":3,"gutter":10,"margin":10,"color":"#7B3952","opacity":1},
                {"type":"row","size":2,"item_length":40,"gutter":20,"align":"center","color":"#144E37","opacity":1}
            ]);
            let mut window = board_grids(&grids);
            let origin = point(&window, "board", (0., 0.));
            let columns = grid_bands(&mut window, crate::style::color("#7B3952"));
            let rows = grid_bands(&mut window, crate::style::color("#144E37"));
            assert_eq!(columns.len(), 3);
            assert_eq!(rows.len(), 2);
            for (column, x) in columns.iter().zip([10., 220., 430.]) {
                near(column.left() - origin.x, x * 0.625);
                near(column.width(), 200. * 0.625);
                near(column.height(), 360. * 0.625);
            }
            for (row, y) in rows.iter().zip([130., 190.]) {
                near(row.top() - origin.y, y * 0.625);
                near(row.height(), 40. * 0.625);
                near(row.width(), 640. * 0.625);
            }
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"board","fields":{"width":700}}
                ]))
                .expect("resize"),
            );
            let columns = grid_bands(&mut window, crate::style::color("#7B3952"));
            near(columns[0].width(), 220. * 0.625);
        }

        #[test]
        fn an_invisible_or_too_dense_grid_cannot_attract_a_move_or_enter_the_player() {
            let ink = crate::style::color("#371755");
            for (size, visible, opacity) in
                [(58.375, false, 1.), (58.375, true, 0.), (0.01, true, 1.)]
            {
                let mut window = board_grids(
                    &json!([{"type":"square","size":size,"color":"#371755","opacity":opacity,"display":visible}]),
                );
                assert_eq!(grid_lines(&mut window, ink), Vec::<[Pos2; 2]>::new());
                assert_eq!(snapped_position(&mut window, Modifiers::NONE), (116., 93.));
            }
            let mut window = board_grids(
                &json!([{"type":"square","size":58.375,"color":"#371755","opacity":1}]),
            );
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"board","fields":{"transform":{"rotation":90}}}
                ]))
                .expect("turned"),
            );
            assert_eq!(grid_lines(&mut window, ink), Vec::<[Pos2; 2]>::new());
            let mut window = super::preview(json!([
                {"op":"set","id":"listing","fields":{"grids":[{"type":"square","size":58.375,"color":"#371755","opacity":1}]}}
            ]));
            assert!(window.editor.player.is_some());
            assert_eq!(grid_lines(&mut window, ink), Vec::<[Pos2; 2]>::new());
        }

        #[test]
        fn the_pixel_grid_appears_at_eight_hundred_percent_and_tracks_document_pixels() {
            let mut window = sample();
            let ink = egui::Color32::from_rgb(0, 112, 228).gamma_multiply(0.2);
            window.editor.zoom = Some(crate::Zoom::Exact(7.99));
            assert_eq!(grid_lines(&mut window, ink), Vec::<[Pos2; 2]>::new());
            window.editor.zoom = Some(crate::Zoom::Exact(8.));
            let lines = grid_lines(&mut window, ink);
            assert!(lines.len() > 50);
            let area = window.editor.viewport.expect("visible");
            let camera = window.editor.canvas.camera;
            for [start, end] in &lines {
                let pixel = if (start.x - end.x).abs() < 0.01 {
                    (start.x - area.min.x) / 8. + camera.x
                } else {
                    (start.y - area.min.y) / 8. + camera.y
                };
                near(pixel, pixel.round());
            }
            window.press(Key::Comma);
            assert_eq!(grid_lines(&mut window, ink), lines);
            window.chord(Key::Comma, Modifiers::SHIFT);
            assert_eq!(grid_lines(&mut window, ink), Vec::<[Pos2; 2]>::new());
            no_write(&window);
        }

        #[test]
        fn a_nested_board_snaps_to_its_own_grid_even_when_the_parent_line_is_closer() {
            let mut window = board_grids(&json!([
                {"type":"column","size":1,"item_length":10,"margin":116.2,"align":"left"}
            ]));
            let insert = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"insert","parent":"board","layer":{
                    "id":"nest","name":"Nest","kind":{"type":"board","children":[{
                        "id":"inside","name":"Inside","kind":{"type":"rectangle"},
                        "bounds":{"x":39.5,"y":50,"width":90,"height":40},"fill":"#881155"
                    }]},
                    "bounds":{"x":40.5,"y":40,"width":180,"height":180},"fill":"#FFFFFF",
                    "grids":[{"type":"column","size":1,"item_length":10,"margin":76.25,"align":"left"}]
                }}
            ]))
            .expect("nested board");
            window.remote(&insert);
            window.editor.canvas.select("inside", false);
            window.draw(Vec::new());
            let start = point(&window, "inside", (0.5, 0.5));
            drag(
                &mut window,
                start,
                start + vec2(22.625, 0.),
                Modifiers::NONE,
            );
            near(item(&window, "inside").bounds.x, 116.75);
            near(item(&window, "inside").layer.bounds.x, 76.25);
        }

        #[test]
        fn the_frame_grid_disappears_during_board_motion_and_tracks_the_new_origin_on_commit() {
            let mut window = board_grids(
                &json!([{"type":"square","size":58.375,"color":"#2984AB","opacity":1}]),
            );
            let ink = crate::style::color("#2984AB");
            window.editor.canvas.select("board", false);
            window.draw(Vec::new());
            let before = grid_lines(&mut window, ink);
            assert_eq!(before.len(), 16);
            let start = point(&window, "board", (0.8, 0.15));
            let end = start + vec2(15., 10.);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            assert_eq!(grid_lines(&mut window, ink), Vec::<[Pos2; 2]>::new());
            pointer(&mut window, end, false, Modifiers::NONE);
            window.commit();
            let after = grid_lines(&mut window, ink);
            assert_eq!(after.len(), before.len());
            for (prev, next) in before.iter().zip(after) {
                assert_eq!(prev[0] + vec2(15., 10.), next[0]);
            }
        }

        #[test]
        fn shifted_physical_comma_and_quote_work_when_the_logical_punctuation_changes() {
            let mut window = board_grids(
                &json!([{"type":"square","size":58.375,"color":"#2984AB","opacity":1}]),
            );
            let command = Modifiers::SHIFT | Modifiers::COMMAND;
            let pulse = |window: &mut Window, key, physical, modifiers| {
                for pressed in [true, false] {
                    window.draw(vec![egui::Event::Key {
                        key,
                        physical_key: Some(physical),
                        modifiers,
                        pressed,
                        repeat: false,
                    }]);
                }
            };
            pulse(&mut window, Key::Semicolon, Key::Quote, command);
            assert_eq!(snapped_position(&mut window, Modifiers::NONE), (116., 93.));
            window.editor.zoom = Some(crate::Zoom::Exact(8.));
            let ink = egui::Color32::from_rgb(0, 112, 228).gamma_multiply(0.2);
            assert!(grid_lines(&mut window, ink).len() > 50);
            pulse(&mut window, Key::Period, Key::Comma, Modifiers::SHIFT);
            assert_eq!(grid_lines(&mut window, ink), Vec::<[Pos2; 2]>::new());
        }

        #[test]
        fn snapping_keys_separate_shapes_ruler_guides_and_pixels() {
            let mut window = snapping_guides();
            window.chord(Key::Backslash, Modifiers::COMMAND);
            assert_eq!(
                snapped_position(&mut window, Modifiers::NONE),
                (116.75, 93.)
            );
            let mut window = snapping_guides();
            window.chord(Key::G, Modifiers::COMMAND | Modifiers::SHIFT);
            assert_eq!(
                snapped_position(&mut window, Modifiers::NONE),
                (116., 90.75)
            );
            let mut window = snapping_guides();
            window.press(Key::Comma);
            assert_eq!(
                snapped_position(&mut window, Modifiers::NONE),
                (116.75, 90.75)
            );
            let mut window = snapping_guides();
            window.chord(Key::Backslash, Modifiers::COMMAND);
            window.chord(Key::G, Modifiers::COMMAND | Modifiers::SHIFT);
            window.press(Key::Comma);
            let (x, y) = snapped_position(&mut window, Modifiers::NONE);
            near(x, 116.2);
            near(y, 93.2);
            let mut window = snapping_guides();
            let (x, y) = snapped_position(&mut window, Modifiers::ALT);
            near(x, 116.2);
            near(y, 93.2);
        }

        #[test]
        fn snapping_controls_are_reachable_in_the_canvas_inspector() {
            let mut window = snapping_guides();
            window.press(Key::Escape);
            window.button("Выравнивание по объектам");
            window.button("Привязка к направляющим");
            window.button("Привязка к пикселям");
            let (x, y) = snapped_position(&mut window, Modifiers::NONE);
            near(x, 116.2);
            near(y, 93.2);
        }

        #[test]
        fn snapping_a_pair_uses_its_joint_center_and_preserves_the_gap() {
            let mut window = both();
            let start = point(&window, "a", (0.5, 0.5));
            drag(&mut window, start, start + vec2(2., 20.), Modifiers::NONE);
            for (id, x) in [("a", 80.), ("b", 360.)] {
                let bounds = item(&window, id).layer.bounds;
                near(bounds.x, x);
                near(bounds.y, 122.);
            }
            no_write(&window);
        }

        #[test]
        fn snapping_to_a_sibling_on_a_rotated_board_converts_the_world_offset_only_once() {
            let mut window = snapping_sample();
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set","id":"board","fields":{"transform":{"rotation":90}}}
            ]))
            .expect("turned board");
            window.remote(&setup);
            let start = point(&window, "a", (0.5, 0.5));
            let end = start + vec2(-2., 22.5);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let preview = painted(&mut window, "a");
            let values = fields(&mut window);
            assert_eq!(values["X"], "116");
            assert_eq!(values["Y"], "90.75");
            no_write(&window);
            pointer(&mut window, end, false, Modifiers::NONE);
            window.commit();
            assert_eq!(painted(&mut window, "a"), preview);
            near(item(&window, "a").layer.bounds.x, 116.);
            near(item(&window, "a").layer.bounds.y, 90.75);
        }

        #[test]
        fn snapping_never_nudges_a_stationary_axis_and_escape_drops_feedback() {
            let mut window = snapping_sample();
            let start = point(&window, "a", (0.5, 0.5));
            let target = point(&window, "b", (0., 0.));
            let source = egui::pos2(point(&window, "a", (1., 0.)).x + 22.5, target.y);
            pointer(&mut window, start, true, Modifiers::NONE);
            let end = start + vec2(22.5, 2.);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            assert!(horizontal_feedback(&mut window, source, target));
            window.press(Key::Escape);
            assert!(!horizontal_feedback(&mut window, source, target));
            pointer(&mut window, end, false, Modifiers::NONE);
            no_write(&window);
            drag(&mut window, start, start + vec2(22.5, 0.), Modifiers::NONE);
            near(item(&window, "a").layer.bounds.y, 90.);
        }

        fn snapping_row() -> Window {
            let mut window = sample();
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                            {"op":"set","id":"a","fields":{"x":190,"y":205,"width":60,"height":60}},
                            {"op":"set","id":"b","fields":{"x":40,"y":90,"width":60,"height":60}},
                            {"op":"insert","parent":"board","layer":{"id":"c","name":"Third","kind":{"type":"rectangle"},
                                "fill":"#397EAF","bounds":{"x":240.5,"y":90,"width":60,"height":60}}}
                        ])).expect("row");
            window.remote(&setup);
            window
        }

        fn gap_labels(window: &mut Window, label: &str) -> usize {
            super::inspect_frame(window, Vec::new())
                .shapes
                .into_iter()
                .filter(
                    |s| matches!(&s.shape, egui::Shape::Text(text) if text.galley.text() == label),
                )
                .count()
        }

        #[test]
        fn snapping_centers_between_neighbors_and_labels_both_fractional_gaps() {
            let mut window = snapping_row();
            let start = point(&window, "a", (0.5, 0.5));
            let end = start + vec2(-48., -115.) * 0.625;
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            assert_eq!(gap_labels(&mut window, "40.25 px"), 2);
            no_write(&window);
            pointer(&mut window, end, false, Modifiers::NONE);
            assert_eq!(gap_labels(&mut window, "40.25 px"), 0);
            window.commit();
            assert_eq!(
                item(&window, "a").bounds,
                Bounds::new(140.25, 90., 60., 60.)
            );
        }

        #[test]
        fn snapping_extends_an_existing_spacing_even_when_the_row_is_vertical() {
            let mut window = snapping_row();
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set","id":"board","fields":{"transform":{"rotation":90}}}
            ]))
            .expect("turned board");
            window.remote(&setup);
            let start = point(&window, "a", (0.5, 0.5));
            let end = start + vec2(115., 254.) * 0.625;
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            assert_eq!(gap_labels(&mut window, "140.5 px"), 2);
            pointer(&mut window, end, false, Modifiers::NONE);
            window.commit();
            near(item(&window, "a").layer.bounds.x, 441.);
            near(item(&window, "a").layer.bounds.y, 90.);
        }

        #[test]
        fn snapping_cancels_the_preview_if_collaboration_changes_an_alignment_source() {
            let mut window = snapping_sample();
            let start = point(&window, "a", (0.5, 0.5));
            let end = start + vec2(22.5, 2.);
            let target = point(&window, "b", (0., 0.));
            let source = egui::pos2(point(&window, "a", (1., 0.)).x + 22.5, target.y);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            assert!(horizontal_feedback(&mut window, source, target));
            window.remote(&[Operation::Move {
                id: "b".into(),
                dx: 0.,
                dy: 30.,
            }]);
            assert!(!horizontal_feedback(&mut window, source, target));
            assert_eq!(fields(&mut window)["X"], "80");
            pointer(&mut window, end, false, Modifiers::NONE);
            no_write(&window);
            assert_eq!(window.editor.canvas.selection, ["a"]);
            near(item(&window, "b").bounds.y, 120.75);
        }

        #[test]
        fn snapping_controls_fit_the_inspector_at_the_minimum_window_size() {
            let mut window = sample();
            window.press(Key::Escape);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(940., 640.))),
                ..egui::RawInput::default()
            };
            let output = window.ctx.run_ui(input, |ui| window.editor.workspace(ui));
            let nodes = output
                .platform_output
                .accesskit_update
                .expect("inspector")
                .nodes;
            for label in [
                "Выравнивание по объектам",
                "Привязка к направляющим",
                "Привязка к пикселям",
            ] {
                let bounds = nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(label))
                    .and_then(|(_, n)| n.bounds())
                    .expect("visible toggle");
                assert!(
                    bounds.x0 >= 712. && bounds.x1 <= 940. && bounds.y1 <= 640.,
                    "{label}: {bounds:?}"
                );
            }
        }

        #[test]
        fn snapping_marks_the_intersection_with_a_guide_and_stops_when_guides_are_hidden() {
            let mut window = snapping_guides();
            let start = point(&window, "a", (0.5, 0.5));
            let end = start + vec2(22.625, 2.);
            let origin = point(&window, "board", (0., 0.));
            let target = origin + vec2(116.75, 90.75) * 0.625;
            let marker = |window: &mut Window| {
                super::inspect_frame(window, Vec::new())
                        .shapes
                        .into_iter()
                        .any(|entry| {
                            matches!(entry.shape, egui::Shape::LineSegment {points: [a,b], ..}
                                if a.distance(target) < 0.01 && b.distance(target + vec2(0.,25.)) < 0.01)
                        })
            };
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            assert!(marker(&mut window));
            window.chord(Key::Quote, Modifiers::COMMAND);
            assert!(!marker(&mut window));
            pointer(&mut window, end, false, Modifiers::NONE);
            window.commit();
            near(item(&window, "a").bounds.x, 116.);
            near(item(&window, "a").bounds.y, 90.75);
        }

        #[test]
        fn dragging_the_right_edge_previews_only_width_and_keeps_the_left_edge_stationary() {
            let mut window = sample();
            let start = point(&window, "a", (1., 0.5));
            let end = start + vec2(40., -16.);
            assert_eq!(cursor(&mut window, start), CursorIcon::ResizeHorizontal);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let properties = fields(&mut window);
            assert_eq!(properties["W"], "264");
            assert_eq!(properties["H"], "180");
            assert_eq!(properties["X"], "80");
            assert_eq!(properties["Y"], "90");
            no_write(&window);
            assert_eq!(item(&window, "a").bounds, Bounds::new(80., 90., 200., 180.));
            pointer(&mut window, end, false, Modifiers::NONE);
            window.commit();
            assert_eq!(item(&window, "a").bounds, Bounds::new(80., 90., 264., 180.));
            assert_eq!(window.editor.canvas.selection, ["a"]);
            no_write(&window);
        }

        #[test]
        fn resizing_with_shift_and_alt_keeps_the_proportions_and_center() {
            let mut window = sample();
            let start = point(&window, "a", (1., 0.5));
            let end = start + vec2(25., 5.);
            drag(&mut window, start, end, Modifiers::SHIFT | Modifiers::ALT);
            let bounds = item(&window, "a").bounds;
            near(bounds.width, 280.);
            near(bounds.height, 252.);
            near(bounds.center().0, 180.);
            near(bounds.center().1, 180.);
        }

        #[test]
        fn resizing_an_oblique_layer_under_a_mirrored_parent_fixes_the_opposite_corner() {
            let mut window = sample();
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set","id":"board","fields":{"transform":{"rotation":30,"flip_x":true}}},
                {"op":"set","id":"a","fields":{"transform":{"rotation":20}}}
            ]))
            .expect("angles");
            window.remote(&setup);
            let fixed = point(&window, "a", (0., 0.));
            let start = point(&window, "a", (1., 1.));
            let (dx, dy) = item(&window, "a").transform.vector((40., 18.));
            let end = start + vec2(dx, dy) * 0.625;
            drag(&mut window, start, end, Modifiers::NONE);
            let bounds = item(&window, "a").layer.bounds;
            near(bounds.width, 240.);
            near(bounds.height, 198.);
            near(point(&window, "a", (0., 0.)).distance(fixed), 0.);
            near(point(&window, "a", (1., 1.)).distance(end), 0.);
        }

        #[test]
        fn dragging_outside_a_corner_rotates_the_preview_and_commits_the_local_angle() {
            let mut window = sample();
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set","id":"board","fields":{"transform":{"rotation":30,"flip_x":true}}}
            ]))
            .expect("mirror");
            window.remote(&setup);
            let before = item(&window, "a").layer.bounds;
            let center = point(&window, "a", (0.5, 0.5));
            let (dx, dy) = item(&window, "a").transform.vector((14., -14.));
            let start = point(&window, "a", (1., 0.)) + vec2(dx, dy);
            let end = center + rotate(start - center, 38.);
            assert_eq!(cursor(&mut window, start), CursorIcon::Crosshair);
            pointer(&mut window, start, true, Modifiers::SHIFT);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let values = fields(&mut window);
            assert_eq!(values["Угол, °"], "-30");
            no_write(&window);
            pointer(&mut window, end, false, Modifiers::SHIFT);
            window.commit();
            let after = item(&window, "a");
            near(after.transform.rotation, 60.);
            near(after.layer.transform.rotation, -30.);
            assert_eq!(after.layer.bounds, before);
            near(point(&window, "a", (0.5, 0.5)).distance(center), 0.);
        }

        #[test]
        fn command_snaps_the_rotation_to_forty_five_degrees_and_escape_preserves_selection() {
            let mut window = sample();
            let center = point(&window, "a", (0.5, 0.5));
            let start = point(&window, "a", (1., 0.)) + vec2(14., -14.);
            let end = center + rotate(start - center, 79.);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            window.press(Key::Escape);
            pointer(&mut window, end, false, Modifiers::NONE);
            no_write(&window);
            assert_eq!(window.editor.canvas.selection, ["a"]);
            assert!(item(&window, "a").layer.transform.is_identity());
            drag(&mut window, start, end, Modifiers::COMMAND);
            near(item(&window, "a").layer.transform.rotation, 45.);
        }

        #[test]
        fn restoring_project_access_mid_drag_does_not_commit_a_hidden_gesture() {
            use super::{Actor, Event};
            use etch_core::team::{Identity, Member};

            for (grip, field, initial, changed) in [
                ((0.5, 0.5), "X", "80", "144"),
                ((1., 0.5), "W", "200", "264"),
            ] {
                let mut window = sample();
                window
                    .updates
                    .send(Event::Access(Identity {
                        role: Actor::Designer,
                        member: Some(Member {
                            id: "guest".into(),
                            name: "Анна".into(),
                        }),
                    }))
                    .expect("project membership");
                let start = point(&window, "a", grip);
                let end = start + vec2(40., 0.);
                pointer(&mut window, start, true, Modifiers::NONE);
                window.draw(vec![egui::Event::PointerMoved(end)]);
                assert_eq!(fields(&mut window)[field], changed);
                window
                    .updates
                    .send(Event::Offline(
                        "forbidden: access revoked or document not shared".into(),
                    ))
                    .expect("document left project");
                window.draw(vec![]);
                assert!(window.controls.contains_key("Другие документы"));
                window
                    .updates
                    .send(Event::Online)
                    .expect("document returned to project");
                pointer(&mut window, end, false, Modifiers::NONE);
                no_write(&window);
                assert_eq!(fields(&mut window)[field], initial);
                assert_eq!(window.editor.canvas.selection, ["a"]);
                drag(&mut window, start, end, Modifiers::NONE);
                assert_eq!(fields(&mut window)[field], changed);
            }
        }

        #[test]
        fn a_new_revision_cancels_the_transform_before_it_can_overwrite_a_remote_change() {
            let mut window = sample();
            let start = point(&window, "a", (1., 1.));
            let end = start + vec2(12., 9.);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"set","id":"a","fields":{"width":277}}
            ]))
            .expect("new size");
            window.remote(&setup);
            pointer(&mut window, end, false, Modifiers::NONE);
            no_write(&window);
            assert_eq!(fields(&mut window)["W"], "277");
        }
    }

    mod connections {
        use super::{Action, Command, Window, Write};
        use eframe::egui::{self, Key, Pos2, pos2};
        use etch_core::{
            document::{Click, Layer},
            edit::Operation,
            protocol::Actor,
        };
        use serde_json::{Value, json};

        const CLICK: &str = "Переход по щелчку";
        const ENTER: &str = "Переход при наведении";
        const LEAVE: &str = "Переход при уходе";
        const TIMER: &str = "Переход после задержки";

        fn edit(window: &mut Window, fields: Value) {
            let fields = serde_json::from_value(fields).expect("remote change");
            window.remote(&[Operation::set("a".into(), fields)]);
        }

        fn sample() -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            let boards = serde_json::from_value::<Vec<Operation>>(json!([
                            {"op":"insert","parent":"sample","layer":{
                                "id":"other","name":"Вторая","kind":{"type":"board","children":[{"id":"target-item","name":"Деталь","kind":{"type":"rectangle"},
                                    "fill":"#2255AA","bounds":{"x":200,"y":100,"width":200,"height":120}}]},
                                "fill":"#111111","bounds":{"x":720,"y":0,"width":640,"height":360}
                            }},
                            {"op":"insert","parent":"sample","layer":{
                                "id":"third","name":"Третья","kind":{"type":"board"},"fill":"#999999",
                                "bounds":{"x":460,"y":455,"width":360,"height":240}
                            }}
                        ])).expect("boards");
            window.remote(&boards);
            window.editor.canvas.select("a", false);
            window.editor.zoom = Some(crate::Zoom::Exact(0.625));
            window.draw(vec![]);
            assert!(!window.controls.contains_key(CLICK));
            window.button("ПРОТОТИП");
            window
        }

        fn center(window: &Window, id: &str) -> Pos2 {
            let editor = &window.editor;
            let item = editor.view.scenes[editor.page].get(id).expect("item");
            editor
                .canvas
                .screen(editor.viewport.expect("visible"), item.bounds)
                .center()
        }

        fn source(window: &Window) -> &Layer {
            window
                .editor
                .view
                .state
                .document
                .layer("a")
                .expect("source")
        }

        fn no_write(window: &Window) {
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, Command::Write(_)))
            );
        }

        fn pointer(window: &mut Window, pos: Pos2, pressed: bool) {
            window.draw(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }

        fn curves(window: &mut Window) -> usize {
            super::inspect_frame(window, vec![])
                .shapes
                .iter()
                .filter(|item| matches!(item.shape, egui::Shape::CubicBezier(_)))
                .count()
        }

        #[test]
        fn temporary_interactions_can_be_added_in_the_inspector_then_retargeted_and_disconnected() {
            let mut window = sample();
            let press = "Переход на время нажатия";
            let over = "Переход на время наведения";
            for (heading, menu) in [
                ("На время нажатия", "Действие на время нажатия"),
                ("На время наведения", "Действие на время наведения"),
            ] {
                window.button(heading);
                for _ in 0..12 {
                    window.draw(vec![]);
                }
                let action = window.controls[menu];
                window.click(action.x, action.y);
                window.button("Назад");
                window.commit();
                window.button(heading);
                for _ in 0..12 {
                    window.draw(vec![]);
                }
            }
            assert_eq!(source(&window).interactions.len(), 2);
            assert!(source(&window).click.is_none());
            assert_ne!(window.controls[press], window.controls[over]);
            let target = center(&window, "other");
            let third = center(&window, "third");
            for (label, to) in [(press, target), (over, third)] {
                window.drag(window.controls[label], to);
                window.commit();
            }
            let events =
                serde_json::to_value(&source(&window).interactions).expect("interaction settings");
            assert_eq!(
                events,
                json!([
                    {"event":"mouse_press","action":{"action":"navigate","target":"other","preserve_scroll":false}},
                    {"event":"mouse_over","action":{"action":"navigate","target":"third","preserve_scroll":false}}
                ])
            );
            let empty =
                window.editor.viewport.expect("canvas").left_bottom() + egui::vec2(80., -55.);
            window.drag(window.controls[press], empty);
            window.commit();
            assert_eq!(source(&window).interactions.len(), 1);
            assert_eq!(
                source(&window).interactions[0].action().target(),
                Some("third")
            );
            assert!(!window.controls.contains_key(press));
            assert!(window.controls.contains_key(over));
            no_write(&window);
        }

        #[test]
        fn dragging_the_handle_creates_a_flow_and_a_playable_link_at_fractional_zoom() {
            let mut window = sample();
            let before = source(&window).bounds;
            let handle = window.controls[CLICK];
            let destination = center(&window, "target-item");
            pointer(&mut window, handle, true);
            window.draw(vec![egui::Event::PointerMoved(destination)]);
            assert!(curves(&mut window) > 0);
            no_write(&window);
            pointer(&mut window, destination, false);
            window.commit();
            assert_eq!(source(&window).bounds, before);
            assert_eq!(source(&window).click.target(), Some("other"));
            assert_eq!(window.editor.canvas.selection, ["a"]);
            let [flow] = window.editor.view.state.document.pages[1].flows.as_slice() else {
                panic!("one flow")
            };
            assert_eq!(flow.start, "board");
            assert!(curves(&mut window) > 0);
            window.press(Key::G);
            window.press(Key::V);
            assert_eq!(
                window.editor.player.as_ref().expect("preview").screen,
                "board"
            );
            assert!(!window.controls.contains_key(CLICK));
            window.click(660., 526.);
            assert_eq!(
                window.editor.player.as_ref().expect("follow").screen,
                "other"
            );
            window.press(Key::Escape);
            assert!(window.editor.player.is_none());
            window.draw(vec![]);
            assert!(window.controls.contains_key(CLICK));
            window.button("ДИЗАЙН");
            assert_eq!(curves(&mut window), 0);
            assert!(!window.controls.contains_key(CLICK));
        }

        #[test]
        fn dragging_to_an_excluded_nested_board_includes_only_that_target_in_the_same_undo() {
            let mut window = sample();
            window.remote(&serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"other","fields":{"hide_in_viewer":true}},
                    {"op":"insert","parent":"other","layer":{"id":"floating","name":"Карточка","kind":{"type":"board"},
                        "hide_in_viewer":true,"bounds":{"x":200,"y":110,"width":200,"height":120},"fill":"#448877"}}
                ])).expect("nested board"));
            window.drag(window.controls[CLICK], center(&window, "floating"));
            let changes = window
                .commands
                .try_iter()
                .find_map(|command| match command {
                    Command::Write(Write {
                        action: Action::Edit { operations, .. },
                        ..
                    }) => Some(operations),
                    _ => None,
                })
                .expect("one transaction");
            no_write(&window);
            let doc = &window.editor.view.state.document;
            let change = doc.apply(&changes).expect("connect");
            assert_eq!(
                change.document.layer("a").expect("source").click.target(),
                Some("floating")
            );
            assert_eq!(
                change
                    .document
                    .layer("floating")
                    .expect("target")
                    .hide_in_viewer,
                Some(false)
            );
            assert_eq!(
                change
                    .document
                    .layer("other")
                    .expect("parent")
                    .hide_in_viewer,
                Some(true)
            );
            assert_eq!(
                change
                    .document
                    .revert(&change.inverse)
                    .expect("undo")
                    .document,
                *doc
            );
        }

        #[test]
        fn remotely_excluding_the_hovered_destination_prevents_a_stale_drag_from_showing_it_again()
        {
            let mut window = sample();
            let start = window.controls[CLICK];
            let end = center(&window, "other");
            pointer(&mut window, start, true);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"other","fields":{"hide_in_viewer":true}}
                ]))
                .expect("remote exclusion"),
            );
            pointer(&mut window, end, false);
            no_write(&window);
            assert!(source(&window).click.is_none());
        }

        #[test]
        fn undo_and_redo_keep_the_new_link_and_its_implicit_flow_together() {
            let mut window = sample();
            window.drag(window.controls[CLICK], center(&window, "other"));
            let changes = window
                .commands
                .try_iter()
                .find_map(|command| match command {
                    Command::Write(Write {
                        action: Action::Edit { operations, .. },
                        ..
                    }) => Some(operations),
                    _ => None,
                })
                .expect("one edit");
            no_write(&window);
            let before = &window.editor.view.state.document;
            let edit = before.apply(&changes).expect("connect");
            assert_eq!(edit.document.pages[1].flows[0].start, "board");
            assert_eq!(
                edit.document.layer("a").expect("source").click.target(),
                Some("other")
            );
            let undo = edit.document.revert(&edit.inverse).expect("undo");
            assert_eq!(&undo.document, before);
            let redo = undo.document.revert(&undo.inverse).expect("redo");
            assert_eq!(redo.document, edit.document);
        }

        #[test]
        fn a_board_already_reached_from_another_board_does_not_start_a_second_flow() {
            let mut window = sample();
            window.drag(window.controls[CLICK], center(&window, "other"));
            window.commit();
            window.editor.canvas.select("other", false);
            window.editor.zoom = Some(crate::Zoom::Fit);
            window.draw(vec![]);
            window.drag(window.controls[CLICK], center(&window, "third"));
            window.commit();
            let doc = &window.editor.view.state.document;
            assert_eq!(
                doc.layer("other").expect("board").click.target(),
                Some("third")
            );
            assert_eq!(doc.pages[1].flows.len(), 1);
            assert_eq!(doc.pages[1].flows[0].start, "board");
        }

        #[test]
        fn losing_window_focus_or_switching_pages_cancels_the_drag() {
            let mut window = sample();
            let start = window.controls[CLICK];
            let end = center(&window, "other");
            pointer(&mut window, start, true);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            assert!(curves(&mut window) > 0);
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(1600., 1000.),
                )),
                focused: false,
                ..egui::RawInput::default()
            };
            window
                .ctx
                .run_ui(raw, |ui| window.editor.workspace(ui))
                .textures_delta
                .clear();
            pointer(&mut window, end, false);
            assert_eq!(curves(&mut window), 0);
            no_write(&window);
            pointer(&mut window, start, true);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            assert!(curves(&mut window) > 0);
            window.editor.go_to("posters");
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            pointer(&mut window, end, false);
            assert!(source(&window).click.is_none());
            no_write(&window);
        }

        #[test]
        fn retarget_preserves_animation_overlay_settings_and_other_triggers_then_empty_canvas_disconnects()
         {
            let mut window = sample();
            edit(
                &mut window,
                json!({
                    "click":{"action":"navigate","target":"event","page":"posters","preserve_scroll":true,
                        "animation":{"duration_ms":625,"effect":{"type":"push","direction":"left"}}},
                    "interactions":[
                        {"event":"mouse_enter","action":{"action":"open_overlay","target":"other","toggle":true,
                            "placement":{"type":"manual","x":42,"y":9},"background":false}},
                        {"event":"mouse_leave","action":{"action":"close_overlay","target":"other"}},
                        {"event":"after_delay","delay_ms":423,"action":{"action":"navigate","target":"other"}}
                    ]
                }),
            );
            let third = center(&window, "third");
            for label in [CLICK, ENTER, LEAVE, TIMER] {
                window.drag(window.controls[label], third);
                window.commit();
            }
            let item = source(&window);
            assert!(
                matches!(&item.click,Click::Navigate {target,page:None,preserve_scroll:true,animation:Some(animation)}
                            if target=="third" && animation.duration_ms==625)
            );
            assert!(
                matches!(item.interactions[0].action(),Click::OpenOverlay{target,toggle:true,background:false,
                            placement:etch_core::prototype::Placement::Manual{x,y},..} if target=="third" && (*x-42.).abs()<0.001 && (*y-9.).abs()<0.001)
            );
            assert!(
                matches!(item.interactions[1].action(),Click::CloseOverlay{target:Some(target),..} if target=="third")
            );
            assert!(
                matches!(&item.interactions[2],etch_core::prototype::Interaction::AfterDelay{delay_ms:423,action} if action.target()==Some("third"))
            );
            let empty =
                window.editor.viewport.expect("canvas").left_bottom() + egui::vec2(80., -55.);
            for label in [ENTER, CLICK] {
                window.drag(window.controls[label], empty);
                window.commit();
            }
            let source = source(&window);
            assert!(source.click.is_none());
            assert_eq!(source.interactions.len(), 2);
            assert!(matches!(
                source.interactions[0].action(),
                Click::CloseOverlay { .. }
            ));
            assert!(matches!(
                &source.interactions[1],
                etch_core::prototype::Interaction::AfterDelay { delay_ms: 423, .. }
            ));
            assert_eq!(window.editor.view.state.document.pages[1].flows.len(), 0);
        }

        #[test]
        fn unchanged_cancelled_and_outside_drops_do_not_move_or_delete_the_source() {
            let mut window = sample();
            edit(
                &mut window,
                json!({"click":{"action":"navigate","target":"other","page":"sample"}}),
            );
            let handle = window.controls[CLICK];
            window.click(handle.x, handle.y);
            let canvas = window.editor.viewport.expect("visible");
            for end in [
                center(&window, "other"),
                center(&window, "b"),
                pos2(150., 400.),
                canvas.left_center() + egui::vec2(4., 0.),
                canvas.center_top() + egui::vec2(0., 52.),
            ] {
                window.drag(window.controls[CLICK], end);
                no_write(&window);
            }
            let start = window.controls[CLICK];
            let third = center(&window, "third");
            pointer(&mut window, start, true);
            window.draw(vec![egui::Event::PointerMoved(third)]);
            window.press(Key::Escape);
            pointer(&mut window, third, false);
            assert_eq!(window.editor.canvas.selection, ["a"]);
            assert!(window.controls.contains_key(CLICK));
            assert_eq!(source(&window).click.target(), Some("other"));
            no_write(&window);
        }

        #[test]
        fn a_concurrent_link_change_wins_but_independent_paint_changes_are_preserved() {
            let mut window = sample();
            let start = window.controls[CLICK];
            let end = center(&window, "other");
            pointer(&mut window, start, true);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            edit(
                &mut window,
                json!({"click":{"action":"navigate","target":"third"}}),
            );
            pointer(&mut window, end, false);
            no_write(&window);
            assert_eq!(source(&window).click.target(), Some("third"));
            let start = window.controls[CLICK];
            pointer(&mut window, start, true);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            edit(&mut window, json!({"fill":"#AA4400"}));
            pointer(&mut window, end, false);
            window.commit();
            assert_eq!(source(&window).click.target(), Some("other"));
            assert_eq!(source(&window).fill, "#AA4400");
        }

        #[test]
        fn a_target_removed_under_a_stationary_pointer_never_disconnects_the_old_link() {
            let mut window = sample();
            edit(
                &mut window,
                json!({"click":{"action":"navigate","target":"third"}}),
            );
            let start = window.controls[CLICK];
            let end = center(&window, "other");
            pointer(&mut window, start, true);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            window.remote(&[Operation::Delete { id: "other".into() }]);
            pointer(&mut window, end, false);
            no_write(&window);
            assert_eq!(source(&window).click.target(), Some("third"));
        }

        #[test]
        fn a_role_change_or_lock_prevents_wiring_and_viewers_can_still_inspect_existing_links() {
            let mut window = sample();
            edit(
                &mut window,
                json!({"click":{"action":"navigate","target":"other"}}),
            );
            let start = window.controls[CLICK];
            let end = center(&window, "third");
            pointer(&mut window, start, true);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            window
                .updates
                .send(super::Event::Access(Actor::Viewer.into()))
                .expect("viewer");
            pointer(&mut window, end, false);
            window.button("ПРОТОТИП");
            assert!(!window.controls.contains_key(CLICK));
            assert!(curves(&mut window) > 0);
            let other = center(&window, "b");
            window.click(other.x, other.y);
            assert_eq!(window.editor.canvas.selection, ["b"]);
            assert!(curves(&mut window) > 0);
            window.editor.canvas.select("a", false);
            window
                .updates
                .send(super::Event::Access(Actor::Designer.into()))
                .expect("edit");
            edit(&mut window, json!({"locked":true}));
            assert!(!window.controls.contains_key(CLICK));
            no_write(&window);
        }
    }

    mod multiple {
        use super::{Command, Window};
        use eframe::egui::{Key, Modifiers};
        use etch_core::edit::Operation;
        use serde_json::{Value, json};

        fn sample(edits: Value, ids: &[&str]) -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            if edits.as_array().is_some_and(|values| !values.is_empty()) {
                window.remote(&serde_json::from_value::<Vec<Operation>>(edits).expect("setup"));
            }
            window.editor.canvas.selection = ids.iter().map(|id| (*id).to_owned()).collect();
            window.draw(vec![]);
            window
        }

        fn no_write(window: &Window) {
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, Command::Write(_)))
            );
        }

        #[test]
        fn one_item_aligns_to_its_rotated_parent_in_parent_axes() {
            let mut window = sample(
                json!([
                    {"op":"set","id":"board","fields":{"transform":{"rotation":90,"flip_x":true}}},
                    {"op":"set","id":"a","fields":{"transform":{"rotation":90}}}
                ]),
                &["a"],
            );
            window.chord(Key::A, Modifiers::ALT);
            window.commit();
            let bounds = window
                .editor
                .view
                .state
                .document
                .layer("a")
                .expect("child")
                .bounds;
            assert!(
                (bounds.x + 10.).abs() < 0.001 && (bounds.y - 90.).abs() < 0.001,
                "{bounds:?}"
            );
            window.chord(Key::A, Modifiers::ALT);
            no_write(&window);
        }

        fn nested() -> Window {
            sample(
                json!([
                    {"op":"set","id":"b","fields":{"x":510,"width":90,"height":120}},
                    {"op":"insert","parent":"sample","layer":{
                        "id":"other","name":"Другая доска","bounds":{"x":285,"y":0,"width":200,"height":300},
                        "fill":"#FFFFFF","transform":{"rotation":90,"flip_x":true},
                        "kind":{"type":"board","children":[{"id":"c","name":"Слой C","kind":{"type":"rectangle"},
                            "fill":"#337799","bounds":{"x":10,"y":80,"width":60,"height":40}}]}
                    }}
                ]),
                &["b", "c", "a"],
            )
        }

        #[test]
        fn horizontal_spacing_uses_world_extents_and_translates_back_to_each_parent() {
            let mut window = nested();
            window.chord(
                Key::H,
                Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT,
            );
            window.commit();
            let scene = &window.editor.view.scenes[1];
            let [a, c, b] = ["a", "c", "b"].map(|id| scene.get(id).expect("result").extent());
            assert!((a.x - 80.).abs() < 0.001 && (b.x - 510.).abs() < 0.001);
            assert!((c.x - a.x - a.width - 95.).abs() < 0.001, "{a:?} {c:?}");
            assert!((b.x - c.x - c.width - 95.).abs() < 0.001);
            let local = scene.get("c").expect("position").layer.bounds;
            assert!(
                (local.x - 10.).abs() < 0.001 && (local.y - 120.).abs() < 0.001,
                "{local:?}"
            );
            assert_eq!(window.editor.canvas.selection, ["b", "c", "a"]);
            window.button("По горизонтали");
            no_write(&window);
        }

        #[test]
        fn managed_or_locked_selection_cannot_turn_into_single_item_alignment() {
            for edit in [
                json!({"op":"set","id":"b","fields":{"locked":true}}),
                json!({"op":"set","id":"board","fields":{"layout":{"type":"flex"}}}),
                json!({"op":"set","id":"board","fields":{"locked":true}}),
            ] {
                let mut window = sample(json!([edit]), &["a", "b"]);
                let nodes = super::inspect_frame(&mut window, vec![])
                    .platform_output
                    .accesskit_update
                    .expect("inspector")
                    .nodes;
                for label in ["Выровнять по правому краю", "По горизонтали"]
                {
                    let (_, control) = nodes
                        .iter()
                        .find(|(_, node)| node.label() == Some(label))
                        .expect("disabled command");
                    assert!(control.is_disabled(), "{label}");
                }
                window.chord(Key::A, Modifiers::ALT);
                window.button("Выровнять по правому краю");
                window.chord(Key::H, Modifiers::SHIFT);
                window.chord(Key::V, Modifiers::SHIFT);
                no_write(&window);
            }
        }

        #[test]
        fn vertical_spacing_respects_overlap_and_keeps_unrelated_coordinates() {
            let mut window = nested();
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"a","fields":{"y":120,"height":100}},
                    {"op":"set","id":"b","fields":{"y":70}}
                ]))
                .expect("overlap"),
            );
            window.button("По вертикали");
            window.commit();
            let scene = &window.editor.view.scenes[1];
            let [b, a, c] = ["b", "a", "c"].map(|id| scene.get(id).expect("result").extent());
            let first = a.y - b.y - b.height;
            let second = c.y - a.y - a.height;
            assert!(
                (first - second).abs() < 0.001 && first < 0.,
                "{a:?} {b:?} {c:?}"
            );
            assert!((a.x - 80.).abs() < 0.001 && (b.x - 510.).abs() < 0.001);
            assert!((c.x - 415.).abs() < 0.001);
            window.chord(
                Key::V,
                Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT,
            );
            no_write(&window);
        }

        fn enter(window: &mut Window, label: &str, value: &str) {
            window.button(label);
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![eframe::egui::Event::Text(value.into())]);
            window.press(Key::Enter);
        }

        #[test]
        fn mixed_dimensions_commit_together_without_copying_other_properties() {
            let mut window = nested();
            let before = super::measurements(&mut window, eframe::egui::pos2(800., 400.), false);
            assert!(before.iter().any(|text| text == "Разные"), "{before:?}");
            let previous = window.editor.view.state.clone();
            enter(&mut window, "W", "142,5");
            window.commit();
            for id in ["a", "b", "c"] {
                let mut expected = previous.document.layer(id).expect("before").clone();
                expected.bounds.width = 142.5;
                let result = window
                    .editor
                    .view
                    .state
                    .document
                    .layer(id)
                    .expect("changed");
                assert_eq!(result, &expected);
            }
            assert_eq!(window.editor.canvas.selection, ["b", "c", "a"]);
            no_write(&window);
        }

        #[test]
        fn shared_angle_and_outline_preserve_per_layer_mirroring_and_paint() {
            let mut window = sample(
                json!([
                    {"op":"set","id":"a","fields":{"transform":{"rotation":13,"flip_x":true},
                     "stroke":{"color":"#663300","width":1,"pattern":{"type":"dotted"}}}},
                    {"op":"set","id":"b","fields":{"transform":{"rotation":90,"flip_y":true},
                     "stroke":{"color":"#CD8EDD","width":3,"opacity":0.5,"alignment":"inner"}}}
                ]),
                &["a", "b"],
            );
            let previous = window.editor.view.state.clone();
            enter(&mut window, "Угол, °", "-15");
            window.commit();
            enter(&mut window, "Толщина", "2");
            window.commit();
            for id in ["a", "b"] {
                let mut expected = previous.document.layer(id).expect("before").clone();
                expected.transform.rotation = -15.;
                expected.stroke.width = 2.;
                assert_eq!(window.editor.view.state.document.layer(id), Some(&expected));
            }
        }

        #[test]
        fn shared_fill_changes_only_rgb_and_skips_token_bound_selections() {
            let mut window = sample(
                json!([
                    {"op":"set","id":"a","fields":{"fill_opacity":0.65}},
                    {"op":"set","id":"b","fields":{"fill_opacity":0}}
                ]),
                &["a", "b"],
            );
            let previous = window.editor.view.state.clone();
            enter(&mut window, "Цвет заливки", "ff3399");
            window.commit();
            for id in ["a", "b"] {
                let mut expected = previous.document.layer(id).expect("before").clone();
                "#FF3399".clone_into(&mut expected.fill);
                assert_eq!(window.editor.view.state.document.layer(id), Some(&expected));
            }
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"b","fields":{"bindings":{"fill":"Акцент"}}}
                ]))
                .expect("bind"),
            );
            window.button("Цвет заливки");
            assert!(!window.ctx.egui_wants_keyboard_input());
            no_write(&window);
            enter(&mut window, "Непрозрачность, %", "75");
            window.commit();
            for id in ["a", "b"] {
                let item = window
                    .editor
                    .view
                    .state
                    .document
                    .layer(id)
                    .expect("opacity");
                assert!((item.opacity - 0.75).abs() < 0.001);
                assert_eq!(item.bindings.len(), usize::from(id == "b"));
            }
        }

        #[test]
        fn shared_text_size_does_not_replace_each_layers_content_or_weight() {
            let mut window = Window::new();
            window.editor.canvas.selection = vec!["headline".into(), "city".into()];
            window.draw(vec![]);
            let previous = window.editor.view.state.clone();
            enter(&mut window, "Размер", "23");
            window.commit();
            for id in ["headline", "city"] {
                let mut expected = previous.document.layer(id).expect("text").clone();
                let etch_core::document::Kind::Text { size, .. } = &mut expected.kind else {
                    panic!("text")
                };
                *size = 23.;
                assert_eq!(window.editor.view.state.document.layer(id), Some(&expected));
            }
        }

        #[test]
        fn shared_constraints_keep_the_other_axis_and_each_layers_own_proportions() {
            use etch_core::constraints::{Horizontal, Vertical};
            let mut window = sample(
                json!([
                    {"op":"set","id":"a","fields":{"proportion_lock":true,"constraints_h":"scale","constraints_v":"bottom"}},
                    {"op":"set","id":"b","fields":{"width":100,"height":40,"constraints_v":"center"}}
                ]),
                &["a", "b"],
            );
            window.button("Сохранять пропорции");
            window.commit();
            window.button("Привязка по горизонтали");
            window.button("Правый край");
            window.commit();
            enter(&mut window, "W", "150");
            window.commit();
            for (id, vertical, height) in
                [("a", Vertical::Bottom, 135.), ("b", Vertical::Center, 60.)]
            {
                let layer = window
                    .editor
                    .view
                    .state
                    .document
                    .layer(id)
                    .expect("resized");
                assert!(layer.proportions.locked);
                assert_eq!(layer.constraints_h, Horizontal::Right);
                assert_eq!(layer.constraints_v, vertical);
                assert!((layer.bounds.width - 150.).abs() < 0.001);
                assert!((layer.bounds.height - height).abs() < 0.001);
            }
            no_write(&window);
        }

        #[test]
        fn enabling_proportion_lock_remotely_cannot_silently_change_a_shared_width_draft() {
            let mut window = sample(json!([]), &["a", "b"]);
            window.button("W");
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![eframe::egui::Event::Text("128".into())]);
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"a","fields":{"proportion_lock":true}}
                ]))
                .expect("remote lock"),
            );
            window.press(Key::Enter);
            no_write(&window);
            assert!(
                window
                    .editor
                    .error
                    .as_deref()
                    .is_some_and(|text| text.contains("уже изменилось"))
            );
        }

        #[test]
        fn locked_proportions_protect_a_bound_companion_dimension_during_shared_edits() {
            let mut window = sample(json!([]), &["a", "b"]);
            let mut library = std::sync::Arc::clone(&window.editor.view.state.document.tokens);
            for set in &mut std::sync::Arc::make_mut(&mut library).sets {
                set.tokens.insert(
                    "unit".into(),
                    etch_core::tokens::Token::Number { value: 70. },
                );
            }
            let bind = serde_json::from_value::<Operation>(json!({"op":"set","id":"a","fields":{
                "proportion_lock":true,"bindings":{"height":"unit"}
            }}))
            .expect("linked size");
            window.remote(&[Operation::SetTokens { library }, bind]);
            window.button("W");
            assert!(!window.ctx.egui_wants_keyboard_input());
            no_write(&window);
        }

        #[test]
        fn shared_edits_merge_unrelated_remote_changes_and_stop_on_same_field_conflict() {
            let mut window = sample(json!([]), &["a", "b"]);
            window.button("Толщина");
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![eframe::egui::Event::Text("6".into())]);
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"a","fields":{"stroke":{"color":"#11AA22"}}}
                ]))
                .expect("remote stroke color"),
            );
            window.press(Key::Enter);
            window.commit();
            for id in ["a", "b"] {
                let stroke = &window
                    .editor
                    .view
                    .state
                    .document
                    .layer(id)
                    .expect("stroke")
                    .stroke;
                assert!((stroke.width - 6.).abs() < 0.001);
                assert_eq!(stroke.color, if id == "a" { "#11AA22" } else { "#000000" });
            }
            window.button("W");
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![eframe::egui::Event::Text("777".into())]);
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"a","fields":{"width":511}}
                ]))
                .expect("remote width"),
            );
            window.press(Key::Enter);
            no_write(&window);
            assert!(
                window
                    .editor
                    .error
                    .as_deref()
                    .is_some_and(|text| text.contains("уже изменилось"))
            );
        }

        #[test]
        fn parent_and_descendant_cannot_accidentally_move_as_one_child() {
            let mut window = sample(
                json!([
                    {"op":"insert","parent":"board","layer":{
                        "id":"nest","name":"Вложенная доска","bounds":{"x":110,"y":110,"width":200,"height":120},
                        "fill":"#FFFFFF","kind":{"type":"board","children":[{"id":"leaf","name":"Вложенный прямоугольник",
                        "kind":{"type":"rectangle"},"fill":"#997700","bounds":{"x":30,"y":30,"width":70,"height":30}}]}}}
                ]),
                &["nest", "leaf"],
            );
            window.chord(Key::A, Modifiers::ALT);
            window.button("Выровнять по правому краю");
            no_write(&window);
        }

        #[test]
        fn changing_selection_or_cancelling_a_mixed_value_discards_the_draft() {
            let mut window = nested();
            window.button("W");
            window.draw(vec![eframe::egui::Event::Text("543".into())]);
            window.editor.canvas.selection = vec!["a".into(), "c".into()];
            window.draw(vec![]);
            window.press(Key::Enter);
            no_write(&window);
            window.button("W");
            window.draw(vec![eframe::egui::Event::Text("544".into())]);
            window.press(Key::Escape);
            no_write(&window);
        }

        #[test]
        fn same_or_invalid_number_cannot_submit_a_batch_edit() {
            let mut window = sample(json!([]), &["a", "b"]);
            enter(&mut window, "W", "200,00");
            no_write(&window);
            enter(&mut window, "W", "NaN");
            no_write(&window);
            assert_eq!(window.editor.error.as_deref(), Some("Укажи конечное число"));
        }

        #[test]
        fn mirror_shortcuts_reflect_the_whole_selection_in_page_coordinates() {
            for key in [Key::H, Key::V] {
                let mut window = nested();
                let before = std::sync::Arc::clone(&window.editor.view);
                window.chord(key, Modifiers::SHIFT);
                window.commit();
                for id in ["a", "b", "c"] {
                    let old = before.scenes[1].get(id).expect("before");
                    let item = window.editor.view.scenes[1].get(id).expect("after");
                    for point in [(0., 0.), (20., 0.), (0., 15.)] {
                        let (x, y) = old.world(point);
                        let expected = if key == Key::H {
                            (680. - x, y)
                        } else {
                            (x, 360. - y)
                        };
                        let actual = item.world(point);
                        assert!(
                            (actual.0 - expected.0).abs() < 0.001
                                && (actual.1 - expected.1).abs() < 0.001,
                            "{key:?} {id} {actual:?} {expected:?}"
                        );
                    }
                }
                assert_eq!(window.editor.canvas.selection, ["b", "c", "a"]);
                no_write(&window);
                window.chord(key, Modifiers::SHIFT);
                window.commit();
                for id in ["a", "b", "c"] {
                    let expected = before.scenes[1].get(id).expect("source");
                    let actual = window.editor.view.scenes[1].get(id).expect("restored");
                    assert_eq!(actual.world((7., 13.)), expected.world((7., 13.)));
                }
            }
        }

        #[test]
        fn wrapping_in_a_board_keeps_the_ink_of_arrows_and_overflowing_children() {
            let arrow = json!({
                "id":"wrapped-marker","name":"Стрелка","bounds":{"x":14,"y":12,"width":76,"height":46},
                "kind":{"type":"path","path":{"d":"M0 0 L76 46","view_box":{"x":0,"y":0,"width":76,"height":46}}},
                "fill":"#FFFFFF","fill_opacity":0,"transform":{"flip_x":true},
                "stroke":{"color":"#000000","width":3,"cap_start":"triangle_arrow","cap_end":"square"}
            });
            let group = json!({
                "id":"wrapped-group","name":"Группа","bounds":{"x":80,"y":30,"width":12,"height":8},
                "kind":{"type":"group","children":[arrow]},
                "fill":"#FFFFFF","fill_opacity":0,"transform":{"rotation":90}
            });
            for (id, layer) in [("wrapped-marker", arrow), ("wrapped-group", group)] {
                let mut window = sample(
                    json!([{"op":"insert","parent":"board","layer":layer}]),
                    &[id],
                );
                let image = etch_exchange::Region {
                    document: "studio".into(),
                    page: "sample".into(),
                    layer: None,
                    bounds: Some(etch_core::document::Bounds::new(0., 0., 145., 145.)),
                    scale: Some(3.),
                };
                let expected = image
                    .png(&window.editor.view.state.document)
                    .expect("before");
                window.chord(Key::G, Modifiers::COMMAND | Modifiers::ALT);
                window.commit();
                let actual = image
                    .png(&window.editor.view.state.document)
                    .expect("wrapped");
                assert!(expected == actual, "wrapper clipped the {id}");
            }
        }

        #[test]
        fn wrapping_at_page_level_creates_a_white_screen_but_a_nested_board_allows_overflow() {
            let mut window = sample(
                json!([{"op":"reparent","id":"a","parent":"sample","x":680,"y":0}]),
                &["a"],
            );
            window.chord(Key::G, Modifiers::COMMAND | Modifiers::ALT);
            window.commit();
            let scene = &window.editor.view.scenes[1];
            let outer = &window.editor.selected(scene).expect("screen").layer;
            assert_eq!(outer.fill, "#FFFFFF");
            assert!((outer.fill_opacity - 1.).abs() < f32::EPSILON);
            assert!(!outer.show_content && outer.hide_in_viewer != Some(true));
            window.editor.canvas.selection = vec!["a".into()];
            window.chord(Key::G, Modifiers::COMMAND | Modifiers::ALT);
            window.commit();
            let inner = &window
                .editor
                .selected(&window.editor.view.scenes[1])
                .expect("nested board")
                .layer;
            assert!(inner.show_content);
            assert_eq!(inner.hide_in_viewer, Some(true));
            assert!(inner.fill_opacity.abs() < f32::EPSILON);
        }

        #[test]
        fn a_single_flex_child_keeps_its_layout_slot_on_the_new_board() {
            let mut window = sample(
                json!([
                    {"op":"set","id":"board","fields":{"layout":{"type":"flex"}}},
                    {"op":"set","id":"a","fields":{"item":{"width":"fill","min_width":22,"margin":{"left":8}}}}
                ]),
                &["a"],
            );
            let scene = &window.editor.view.scenes[1];
            let child = scene.get("a").expect("flex child");
            let item = child.layer.item;
            let position = child.bounds;
            let sibling = scene.get("b").expect("sibling").bounds;
            window.chord(Key::G, Modifiers::COMMAND | Modifiers::ALT);
            window.commit();
            let scene = &window.editor.view.scenes[1];
            let frame = window.editor.selected(scene).expect("wrapper");
            assert_eq!(frame.layer.item, item);
            assert_eq!(frame.bounds, position);
            assert_eq!(scene.get("a").expect("nested").bounds, position);
            assert_eq!(scene.get("b").expect("sibling").bounds, sibling);
        }

        #[test]
        fn wrapping_a_selection_in_a_board_preserves_even_the_rotated_corners() {
            let mut window = sample(
                json!([{"op":"set","id":"a","fields":{"transform":{"rotation":36}}},
                       {"op":"set","id":"b","fields":{"transform":{"rotation":-12}}}]),
                &["a", "b"],
            );
            let before = std::sync::Arc::clone(&window.editor.view);
            window.chord(Key::G, Modifiers::COMMAND | Modifiers::ALT);
            window.commit();
            let scene = &window.editor.view.scenes[1];
            let wrapper = window.editor.selected(scene).expect("wrapper");
            assert!(matches!(
                wrapper.layer.kind,
                etch_core::document::Kind::Board { .. }
            ));
            assert!(wrapper.layer.fill_opacity.abs() < f32::EPSILON);
            assert_eq!(wrapper.layer.layout, etch_core::layout::Layout::Free);
            for id in ["a", "b"] {
                let old = before.scenes[1].get(id).expect("original");
                let now = scene.get(id).expect("wrapped");
                let points = [
                    (0.01, 0.01),
                    (old.bounds.width - 0.01, 0.01),
                    (0.01, old.bounds.height - 0.01),
                    (old.bounds.width - 0.01, old.bounds.height - 0.01),
                ];
                for point in points {
                    let (x, y) = old.world(point);
                    let (nx, ny) = now.world(point);
                    assert!((nx - x).abs() < 0.001 && (ny - y).abs() < 0.001);
                    assert!(now.contains(scene, (x, y)), "{id} {point:?}");
                }
            }
            no_write(&window);
        }

        #[test]
        fn all_six_alignment_shortcuts_use_the_selection_in_page_coordinates() {
            for key in [Key::A, Key::H, Key::D, Key::W, Key::V, Key::S] {
                let mut window = nested();
                let before = std::sync::Arc::clone(&window.editor.view);
                window.chord(key, Modifiers::ALT);
                window.commit();
                for id in ["a", "b", "c"] {
                    let item = window.editor.view.scenes[1]
                        .get(id)
                        .expect("aligned")
                        .extent();
                    let previous = before.scenes[1].get(id).expect("old").extent();
                    let (position, target, fixed) = match key {
                        Key::A => (item.x, 80., item.y - previous.y),
                        Key::H => (item.center().0, 340., item.y - previous.y),
                        Key::D => (item.x + item.width, 600., item.y - previous.y),
                        Key::W => (item.y, 90., item.x - previous.x),
                        Key::V => (item.center().1, 180., item.x - previous.x),
                        Key::S => (item.y + item.height, 270., item.x - previous.x),
                        _ => panic!("alignment key"),
                    };
                    assert!(
                        (position - target).abs() < 0.001 && fixed.abs() < 0.001,
                        "{key:?} {id} {item:?}"
                    );
                }
            }
        }

        #[test]
        fn shared_positions_are_local_to_each_parent_including_mirrored_boards() {
            let mut window = nested();
            let labels = super::measurements(&mut window, eframe::egui::pos2(800., 400.), false);
            assert!(
                labels
                    .iter()
                    .any(|label| label.contains("относительно каждого родителя"))
            );
            enter(&mut window, "X", "42");
            window.commit();
            let scene = &window.editor.view.scenes[1];
            let [first, second, child] =
                ["a", "b", "c"].map(|id| scene.get(id).expect("translated"));
            for item in [first, second, child] {
                assert!((item.layer.bounds.x - 42.).abs() < 0.001);
            }
            assert_eq!(first.bounds.center(), (142., 180.));
            assert_eq!(second.bounds.center(), (87., 150.));
            let center = child.bounds.center();
            assert!(
                (center.0 - 435.).abs() < 0.001 && (center.1 - 178.).abs() < 0.001,
                "{center:?}"
            );
        }

        #[test]
        fn one_undo_restores_the_changed_layers_and_preserves_a_later_edit_on_an_unchanged_one() {
            use etch_core::{edit::Properties, protocol::Action};
            let mut window = nested();
            enter(&mut window, "W", "200");
            let operations = window
                .commands
                .try_iter()
                .find_map(|command| {
                    let Command::Write(write) = command else {
                        return None;
                    };
                    let Action::Edit { operations, .. } = write.action else {
                        return None;
                    };
                    Some(operations)
                })
                .expect("one batch");
            no_write(&window);
            let before = &window.editor.view.state.document;
            let batch = before.apply(&operations).expect("batch");
            for id in ["a", "b", "c"] {
                assert_eq!(
                    batch
                        .document
                        .layer(id)
                        .expect("changed width")
                        .bounds
                        .width,
                    200.
                );
            }
            let later = Operation::set(
                "a".into(),
                Properties {
                    width: Some(155.),
                    ..Properties::default()
                },
            );
            let after = batch
                .document
                .apply(std::slice::from_ref(&later))
                .expect("later width");
            let undo = after.document.revert(&batch.inverse).expect("undo batch");
            assert_eq!(
                undo.document,
                before.apply(&[later]).expect("only later edit").document
            );
            assert_eq!(
                undo.document.revert(&undo.inverse).expect("redo").document,
                after.document
            );
        }
    }

    use super::*;
    use crate::{Editor, style};
    use egui::{Context, RawInput, Rect, pos2, vec2};
    use etch_core::{document::Document, protocol::Actor};

    #[test]
    fn read_only_toolbar_keeps_selection_pan_and_discussion_during_a_role_change() {
        let mut window = Window::new();
        window.press(egui::Key::P);
        for actor in [Actor::Viewer, Actor::Commenter, Actor::Designer] {
            window
                .updates
                .send(Event::Access(actor.into()))
                .expect("change role");
            window.draw(Vec::new());
            window.draw(Vec::new());
            assert!(window.controls.contains_key("Комментарии  C"));
            for label in [
                "Переместить  V",
                "Панорама  H  /  Пробел",
                "Доска  B",
                "Прямоугольник  R",
                "Перо  P",
                "Текст  T",
            ] {
                assert_eq!(
                    window.controls.contains_key(label),
                    actor.can_edit(),
                    "{label}"
                );
            }
            if !actor.can_edit() {
                window.press(egui::Key::R);
                assert_eq!(window.editor.canvas.tool, crate::Tool::Move);
                window.press(egui::Key::H);
                assert_eq!(window.editor.canvas.tool, crate::Tool::Pan);
                window.press(egui::Key::V);
                assert_eq!(window.editor.canvas.tool, crate::Tool::Move);
                window.button("02  /  Событие");
                assert_eq!(window.editor.canvas.selection, ["event"]);
            }
        }
        assert!(
            !window
                .commands
                .try_iter()
                .any(|message| matches!(message, Command::Write(_)))
        );
    }

    #[test]
    fn measuring_opening_clicks_an_actual_layer_row_and_another_page_without_an_edit() {
        let mut window = Window::new();
        let (sender, report) = mpsc::channel();
        window.editor.route = Some(crate::measure::Route::new(
            crate::Measurement::Open(std::time::Instant::now()),
            (0., 0.),
            0,
            sender,
        ));
        let mut selected = false;
        for _ in 0..34 {
            window.draw(Vec::new());
            selected |=
                window.editor.canvas.selection == ["event"] && window.controls.contains_key("W");
        }
        assert!(
            selected,
            "a first layer should be selected with its inspector"
        );
        assert_eq!(window.editor.canvas.selection.len(), 0);
        assert_eq!(window.editor.page, 1);
        assert!(report.try_recv().is_ok(), "measurements complete");
        assert!(
            !window
                .commands
                .try_iter()
                .any(|message| matches!(message, Command::Write(_)))
        );
    }

    struct Window {
        editor: Editor,
        ctx: Context,
        size: egui::Vec2,
        controls: std::collections::HashMap<String, egui::Pos2>,
        commands: Receiver<Command>,
        updates: Sender<Event>,
    }

    impl Window {
        fn new() -> Self {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let (sender, commands) = mpsc::channel();
            let (updates, events) = mpsc::channel();
            let worker = Worker {
                commands: Arc::new(sender),
                events,
            };
            let state = Arc::new(Snapshot::new(Document::starter()));
            let view = Arc::new(View::build(state, None).expect("system fonts"));
            ctx.set_fonts(view.fonts.definitions.clone());
            let editor = Editor::new(worker, view, &ctx, Actor::Designer);
            let mut window = Self {
                editor,
                ctx,
                size: vec2(1600., 1000.),
                controls: std::collections::HashMap::new(),
                commands,
                updates,
            };
            window.draw(Vec::new());
            window
        }

        fn draw(&mut self, events: Vec<egui::Event>) {
            self.draw_at(events, None);
        }

        fn draw_at(&mut self, events: Vec<egui::Event>, time: Option<f64>) {
            use eframe::App as _;
            use num_traits::ToPrimitive as _;
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), self.size)),
                events,
                time,
                ..RawInput::default()
            };
            self.editor.raw_input_hook(&self.ctx, &mut input);
            self.editor.receive(&self.ctx);
            let mut output = self.ctx.run_ui(input, |ui| self.editor.workspace(ui));
            output.textures_delta.clear();
            self.controls = output
                .platform_output
                .accesskit_update
                .expect("window")
                .nodes
                .into_iter()
                .filter_map(|(_, node)| {
                    let rect = node.bounds()?;
                    Some((
                        node.label()?.to_owned(),
                        pos2(
                            f64::midpoint(rect.x0, rect.x1).to_f32()?,
                            f64::midpoint(rect.y0, rect.y1).to_f32()?,
                        ),
                    ))
                })
                .collect();
        }

        fn button(&mut self, name: &str) {
            let point = *self
                .controls
                .get(name)
                .unwrap_or_else(|| panic!("missing button {name:?}"));
            self.click(point.x, point.y);
        }

        fn click(&mut self, x: f32, y: f32) {
            self.drag(pos2(x, y), pos2(x, y));
        }

        fn press(&mut self, key: egui::Key) {
            self.chord(key, egui::Modifiers::NONE);
        }

        fn chord(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
            for pressed in [true, false] {
                self.draw(vec![
                    egui::Event::ModifiersChanged(if pressed {
                        modifiers
                    } else {
                        egui::Modifiers::NONE
                    }),
                    egui::Event::Key {
                        key,
                        modifiers,
                        physical_key: None,
                        pressed,
                        repeat: false,
                    },
                ]);
            }
        }

        fn remote(&mut self, operations: &[etch_core::edit::Operation]) {
            let mut next = (*self.editor.view.state).clone();
            next.document = next
                .document
                .apply(operations)
                .expect("agent change")
                .document;
            next.revision += 1;
            next.sequence += 1;
            self.updates
                .send(Event::Updated(Arc::new(
                    View::build(Arc::new(next), Some(&self.editor.view)).expect("view"),
                )))
                .expect("remote change");
            self.draw(vec![]);
        }

        fn text(&self, id: &str) -> &str {
            let layer = self
                .editor
                .view
                .state
                .document
                .layer(id)
                .expect("text layer");
            let etch_core::document::Kind::Text { text, .. } = &layer.kind else {
                panic!("expected text")
            };
            text
        }

        fn commit(&mut self) {
            let (base, operations) = self
                .commands
                .try_iter()
                .find_map(|c| match c {
                    Command::Write(Write {
                        action:
                            Action::Edit {
                                base, operations, ..
                            },
                        ..
                    }) => Some((base, operations)),
                    _ => None,
                })
                .expect("one edit");
            let mut next = (*self.editor.view.state).clone();
            assert_eq!(next.revision, base);
            next.document = next.document.apply(&operations).expect("edit").document;
            next.revision += 1;
            next.sequence += 1;
            let receipt = Receipt {
                document: next.document.id.clone(),
                revision: next.revision,
                sequence: next.sequence,
                thread: None,
            };
            self.updates
                .send(Event::Updated(Arc::new(
                    View::build(Arc::new(next), Some(&self.editor.view)).expect("view"),
                )))
                .expect("update");
            self.updates.send(Event::Committed(receipt)).expect("ack");
            self.draw(vec![]);
        }

        fn drag(&mut self, start: egui::Pos2, end: egui::Pos2) {
            for pressed in [true, false] {
                let pos = if pressed { start } else { end };
                if !pressed && start != end {
                    self.draw(vec![egui::Event::PointerMoved(end)]);
                }
                self.draw(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
            }
            self.draw(Vec::new());
        }
    }

    #[test]
    fn shape_shortcuts_create_editable_masks_and_preserve_layers_when_separated() {
        use etch_core::combination::Combination;
        let mut window = Window::new();
        window.click(90., 184.);
        window.editor.canvas.selection = vec!["b".into(), "a".into()];
        window.draw(vec![]);
        let command = egui::Modifiers::COMMAND;
        window.chord(egui::Key::M, command);
        window.commit();
        let selection = window.editor.canvas.selection[0].clone();
        let group = |w: &Window| {
            w.editor
                .view
                .state
                .document
                .layer(&selection)
                .expect("mask group")
                .clone()
        };
        assert_eq!(group(&window).combination, Combination::Mask);
        assert_eq!(group(&window).children()[0].id, "a");
        window.chord(egui::Key::M, command | egui::Modifiers::SHIFT);
        window.commit();
        assert_eq!(group(&window).combination, Combination::Plain);
        window.chord(egui::Key::U, command | egui::Modifiers::ALT);
        window.commit();
        assert_eq!(group(&window).combination, Combination::Union);
        assert!(window.editor.view.paths.contains_key(&selection));
        window.chord(egui::Key::G, egui::Modifiers::SHIFT);
        window.commit();
        assert_eq!(window.editor.canvas.selection, ["a", "b"]);
        let restored = &window.editor.view.state.document;
        assert!(restored.layer(&selection).is_none());
        assert_eq!(
            restored.layer("a").expect("child").bounds.x.to_bits(),
            80f32.to_bits()
        );
    }

    #[test]
    fn ungroup_a_rotated_mask_preserves_the_world_position_and_orientation_of_each_child() {
        let mut window = Window::new();
        window.click(90., 184.);
        window.editor.canvas.selection = vec!["a".into(), "b".into()];
        window.draw(vec![]);
        window.chord(egui::Key::M, egui::Modifiers::COMMAND);
        window.commit();
        let selection = window.editor.canvas.selection[0].clone();
        let turn = etch_core::transform::Transform {
            rotation: 90.,
            flip_x: true,
            flip_y: false,
        };
        window.remote(&[etch_core::edit::Operation::set(
            selection,
            etch_core::edit::Properties {
                transform: Some(turn),
                ..etch_core::edit::Properties::default()
            },
        )]);
        let placement = |w: &Window| {
            ["a", "b"].map(|id| {
                let item = w.editor.view.scenes[1].get(id).expect("operand");
                [
                    item.world((0., 0.)),
                    item.world((item.bounds.width, 0.)),
                    item.world((0., item.bounds.height)),
                ]
            })
        };
        let before = placement(&window);
        window.chord(egui::Key::G, egui::Modifiers::SHIFT);
        window.commit();
        assert_eq!(before, placement(&window));
    }

    #[test]
    fn opening_a_page_shows_its_board_before_any_selection() {
        let mut window = Window::new();
        let target = crate::Focus::Page("sample".into())
            .resolve(&window.editor.view)
            .expect("page");
        target.show(&mut window.editor, false, &window.ctx);
        window.draw(vec![]);
        let editor = &window.editor;
        assert_eq!(editor.view.state.document.pages[editor.page].id, "sample");
        assert_eq!(editor.canvas.selection.len(), 0);
        let area = editor.viewport.expect("visible");
        let board = editor.view.scenes[editor.page].get("board").expect("board");
        assert!(area.contains_rect(editor.canvas.screen(area, board.bounds)));
    }

    #[test]
    fn opening_a_layer_selects_it_on_the_right_page_and_exposes_it_in_the_tree() {
        let mut window = Window::new();
        let target = crate::Focus::Layer("a".into())
            .resolve(&window.editor.view)
            .expect("layer");
        assert_eq!(target.center(), (180., 180.));
        target.show(&mut window.editor, false, &window.ctx);
        window.draw(vec![]);
        let editor = &window.editor;
        assert_eq!(editor.view.state.document.pages[editor.page].id, "sample");
        assert_eq!(editor.canvas.selection, ["a"]);
        assert!(editor.layers.expanded.contains("board"));
        let scene = &editor.view.scenes[editor.page];
        let bounds = scene.get("a").expect("rectangle").bounds;
        let area = editor.viewport.expect("visible");
        assert!(area.contains_rect(editor.canvas.screen(area, bounds)));
        assert!(
            !window
                .commands
                .try_iter()
                .any(|c| matches!(c, Command::Write(_)))
        );
    }

    mod discussion_changes {
        use super::{Action, Actor, Arc, Command, Event, Receipt, View, Window};
        use eframe::egui::{self, Key, Modifiers, vec2};
        use etch_core::{
            document::{Bounds, Page},
            edit::Operation,
            protocol::{Anchor, Comment, Thread, ThreadLink},
        };

        fn note() -> Thread {
            Thread {
                id: "thread".into(),
                page: "sample".into(),
                anchor: Anchor::Layer {
                    id: "a".into(),
                    dx: 14.,
                    dy: 22.,
                },
                messages: vec![Comment {
                    author: Actor::Designer,
                    member: None,
                    text: "Старый текст".into(),
                    timestamp_ms: 10,
                    edited_at_ms: None,
                }],
                resolved: false,
            }
        }

        fn deliver(window: &mut Window, thread: Thread) {
            deliver_all(window, vec![thread]);
        }

        fn deliver_all(window: &mut Window, threads: Vec<Thread>) {
            let mut state = (*window.editor.view.state).clone();
            state.threads = threads;
            state.sequence += 1;
            let view = View::build(Arc::new(state), Some(&window.editor.view)).expect("discussion");
            window
                .updates
                .send(Event::Updated(Arc::new(view)))
                .expect("delivery");
            window.draw(vec![]);
        }

        fn open() -> Window {
            let mut window = Window::new();
            deliver(&mut window, note());
            window.editor.canvas.camera.zoom = 1.;
            window.editor.visit(&note());
            window.draw(vec![]);
            window
        }

        fn request(window: &Window) -> Option<Action> {
            let mut writes = window.commands.try_iter().filter_map(|command| {
                if let Command::Write(write) = command {
                    Some(write.action)
                } else {
                    None
                }
            });
            let first = writes.next();
            assert!(writes.next().is_none());
            first
        }

        #[test]
        fn discussion_search_finds_a_reply_can_follow_its_layer_and_keeps_the_unsent_answer() {
            let mut window = Window::new();
            let mut thread = note();
            thread.messages[0].author = Actor::Agent;
            let mut other = thread.clone();
            other.id = "second".into();
            other.anchor = Anchor::Point {
                page: "posters".into(),
                x: 54.,
                y: 70.,
            };
            other.page = "posters".into();
            other.messages[0].text = "Ещё одна цена".into();
            thread.messages.push(Comment {
                text: "Уточни цену".into(),
                ..note().messages.remove(0)
            });
            deliver_all(&mut window, vec![thread.clone(), other.clone()]);
            window.editor.go_to("sample");
            window.press(Key::C);
            window.button("Найти в обсуждениях");
            window.draw(vec![egui::Event::Text("ЦЕн".into())]);
            assert!(window.controls.contains_key("Уточни цену"));
            assert!(window.controls.contains_key("Ещё одна цена"));
            window.button("С моим участием");
            assert!(window.controls.contains_key("Уточни цену"));
            assert!(!window.controls.contains_key("Ещё одна цена"));
            window.button("Эта страница");
            window.button("Уточни цену");
            assert!(window.controls.contains_key("Скопировать ссылку для Codex"));
            let send = window.controls["Отправить    Ctrl+Enter"];
            window.click(send.x, send.y - 36.);
            window.draw(vec![egui::Event::Text("Будет завтра".into())]);
            window.button("‹   Все обсуждения");
            window.remote(&[Operation::Reparent {
                id: "a".into(),
                parent: "posters".into(),
                index: None,
                x: 30.,
                y: 120.,
            }]);
            assert!(!window.controls.contains_key("Уточни цену"));
            assert!(!window.controls.contains_key("Открыть обсуждение"));
            window.editor.go_to("posters");
            window.draw(vec![]);
            assert!(window.controls.contains_key("Уточни цену"));
            thread.resolved = true;
            deliver_all(&mut window, vec![thread, other]);
            assert!(!window.controls.contains_key("Уточни цену"));
            window.button("Закрытые");
            window.button("Уточни цену");
            window.draw(vec![]);
            window.chord(Key::Enter, Modifiers::COMMAND);
            assert_eq!(
                request(&window),
                Some(Action::Reply {
                    thread: "thread".into(),
                    text: "Будет завтра".into()
                })
            );
        }

        #[test]
        fn overlapping_pins_expand_without_rewriting_anchors_and_open_the_chosen_thread() {
            let mut window = Window::new();
            let first = note();
            let mut second = first.clone();
            second.id = "nearby".into();
            second.messages[0].text = "Вторая метка".into();
            deliver_all(&mut window, vec![first, second]);
            window.editor.go_to("sample");
            window.press(Key::C);
            window.button("Раскрыть обсуждения · 2");
            window.draw(vec![]);
            assert!(!window.controls.contains_key("Отправить    Ctrl+Enter"));
            let a = window.controls["Открыть обсуждение №1"];
            let b = window.controls["Открыть обсуждение №2"];
            assert!(a.distance(b) >= 32.);
            assert!(request(&window).is_none());
            window.button("Открыть обсуждение №1");
            window.draw(vec![]);
            let send = window.controls["Отправить    Ctrl+Enter"];
            window.click(send.x, send.y - 36.);
            window.draw(vec![egui::Event::Text("Первый ответ".into())]);
            window.chord(Key::Enter, Modifiers::COMMAND);
            assert_eq!(
                request(&window),
                Some(Action::Reply {
                    thread: "thread".into(),
                    text: "Первый ответ".into()
                })
            );
        }

        #[test]
        fn split_pins_are_readable_for_viewers_and_escape_closes_only_the_group() {
            let mut window = Window::new();
            let threads = (1..=12)
                .map(|i| Thread {
                    id: format!("thread-{i}"),
                    ..note()
                })
                .collect();
            deliver_all(&mut window, threads);
            window
                .updates
                .send(Event::Access(Actor::Viewer.into()))
                .expect("viewer");
            window.draw(vec![]);
            window.editor.go_to("sample");
            window.press(Key::C);
            window.button("Раскрыть обсуждения · 12");
            window.draw(vec![]);
            let viewport = window.editor.viewport.expect("canvas");
            let mut positions = Vec::new();
            for index in 1..=12 {
                let pos = window.controls[&format!("Открыть обсуждение №{index}")];
                assert!(viewport.contains(pos));
                assert!(positions.iter().all(|other| pos.distance(*other) >= 32.));
                positions.push(pos);
            }
            window.press(Key::Escape);
            assert!(!window.controls.contains_key("Открыть обсуждение №1"));
            window.button("Раскрыть обсуждения · 12");
            window.draw(vec![]);
            window.button("Открыть обсуждение №12");
            window.draw(vec![]);
            assert!(window.controls.contains_key("Скопировать ссылку для Codex"));
            assert!(!window.controls.contains_key("Отправить    Ctrl+Enter"));
            assert!(request(&window).is_none());
        }

        #[test]
        fn a_dense_stack_pages_through_every_pin_and_dragging_from_a_ring_uses_the_shown_position()
        {
            let mut window = Window::new();
            let threads = (1..=37)
                .map(|i| Thread {
                    id: format!("stack-{i}"),
                    ..note()
                })
                .collect();
            deliver_all(&mut window, threads);
            window.editor.go_to("sample");
            window.press(Key::C);
            window.button("Раскрыть обсуждения · 37");
            window.draw(vec![]);
            for first in [1, 19] {
                for n in first..first + 18 {
                    assert!(
                        window
                            .controls
                            .contains_key(&format!("Открыть обсуждение №{n}"))
                    );
                }
                window.button("Следующие обсуждения");
                window.draw(vec![]);
            }
            assert!(!window.controls.contains_key("Открыть обсуждение №1"));
            assert!(request(&window).is_none());
            let from = window.controls["Открыть обсуждение №37"];
            let area = window.editor.viewport.expect("canvas");
            let to = window
                .editor
                .canvas
                .screen(area, Bounds::new(380., 130., 0., 0.))
                .min
                + vec2(12., -12.);
            window.drag(from, to);
            let Some(Action::MoveThread {
                thread,
                anchor: Anchor::Layer { id, dx, dy },
                ..
            }) = request(&window)
            else {
                panic!("move the chosen pin");
            };
            assert_eq!(thread, "stack-37");
            assert_eq!(id, "b");
            assert!((dx - 20.).abs() < 0.001 && (dy - 40.).abs() < 0.001);
        }

        #[test]
        fn a_reply_from_a_second_window_refreshes_the_filtered_list_without_resetting_the_query() {
            let mut window = Window::new();
            let mut thread = note();
            deliver(&mut window, thread.clone());
            window.editor.go_to("sample");
            window.press(Key::C);
            window.button("Найти в обсуждениях");
            window.draw(vec![egui::Event::Text("светло".into())]);
            assert!(!window.controls.contains_key("Открыть обсуждение"));
            assert!(!window.controls.contains_key("Старый текст"));
            thread.messages.push(Comment {
                author: Actor::Agent,
                text: "Светло-серый".into(),
                ..thread.messages[0].clone()
            });
            deliver(&mut window, thread.clone());
            assert!(window.controls.contains_key("Открыть обсуждение"));
            assert!(window.controls.contains_key("Светло-серый"));
            thread.messages[1].text = "Зелёный".into();
            deliver(&mut window, thread);
            assert!(!window.controls.contains_key("Открыть обсуждение"));
            assert!(!window.controls.contains_key("Светло-серый"));
            window.button("Очистить поиск в обсуждениях");
            assert!(window.controls.contains_key("Открыть обсуждение"));
            assert!(window.controls.contains_key("Старый текст"));
        }

        #[test]
        fn opening_a_match_reveals_the_early_reply_in_a_long_thread() {
            let mut window = Window::new();
            let mut thread = note();
            thread.messages[0].author = Actor::Agent;
            let template = thread.messages[0].clone();
            thread.messages.extend((1..=28).map(|i| Comment {
                author: if i == 2 {
                    Actor::Designer
                } else {
                    Actor::Agent
                },
                text: format!("Ответ номер {i}"),
                ..template.clone()
            }));
            deliver(&mut window, thread);
            window.editor.go_to("sample");
            window.press(Key::C);
            window.button("Найти в обсуждениях");
            window.draw(vec![egui::Event::Text("ОТВЕТ номер 2".into())]);
            window.button("Ответ номер 2");
            window.draw(vec![]);
            let found = window.controls["Изменить"];
            let top = window.controls["Переместить метку"];
            let send = window.controls["Отправить    Ctrl+Enter"];
            assert!(
                top.y < found.y && found.y < send.y,
                "target {found:?} should be visible between {top:?} and {send:?}"
            );
            assert!(request(&window).is_none());
        }

        #[test]
        fn editing_preserves_a_conflicting_draft_and_retries_only_after_comparison() {
            let mut window = open();
            window.button("Изменить");
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("Моя правка".into())]);
            let mut remote = note();
            remote.messages[0].text = "Второе окно".into();
            deliver(&mut window, remote.clone());
            window.chord(Key::Enter, Modifiers::COMMAND);
            assert!(request(&window).is_none());
            window.button("Оставить мой текст");
            window.chord(Key::Enter, Modifiers::COMMAND);
            let action = Action::EditComment {
                thread: "thread".into(),
                message: 0,
                expected: "Второе окно".into(),
                text: "Моя правка".into(),
            };
            assert_eq!(request(&window), Some(action.clone()));
            window
                .updates
                .send(Event::Failed("Нет связи".into()))
                .expect("failure");
            window.draw(vec![]);
            window.button("Сохранить правку");
            assert_eq!(request(&window), Some(action));
            remote.messages[0].text = "Моя правка".into();
            remote.messages[0].edited_at_ms = Some(20);
            deliver(&mut window, remote);
            let receipt = Receipt {
                document: "studio".into(),
                revision: 0,
                sequence: 4,
                thread: Some("thread".into()),
            };
            window
                .updates
                .send(Event::Committed(receipt))
                .expect("receipt");
            window.draw(vec![]);
            assert!(window.controls.contains_key("Изменить"));
            assert!(!window.controls.contains_key("Сохранить правку"));
            assert!(request(&window).is_none());
        }

        #[test]
        fn a_viewer_can_open_a_pin_and_only_the_author_can_correct_the_message() {
            let mut window = open();
            for role in [Actor::Viewer, Actor::Commenter, Actor::Agent] {
                window
                    .updates
                    .send(Event::Access(role.into()))
                    .expect("role");
                window.draw(vec![]);
                window.editor.visit(&note());
                window.draw(vec![]);
                window.button("Открыть обсуждение");
                assert!(window.controls.contains_key("Скопировать ссылку для Codex"));
                assert!(!window.controls.contains_key("Изменить"));
                assert_eq!(
                    window.controls.contains_key("Переместить метку"),
                    role.can_comment()
                );
                assert!(request(&window).is_none());
            }
        }

        #[test]
        fn dragging_the_marker_attaches_to_the_layer_under_the_anchor_in_local_coordinates() {
            let mut window = open();
            let from = window.controls["Открыть обсуждение"];
            let area = window.editor.viewport.expect("canvas");
            let layer = window.editor.view.scenes[1].get("b").expect("target");
            let (x, y) = layer.world((16., 21.));
            let to = window
                .editor
                .canvas
                .screen(area, Bounds::new(x, y, 0., 0.))
                .min
                + vec2(12., -12.);
            window.drag(from, to);
            let Some(Action::MoveThread {
                thread,
                base,
                expected,
                anchor: Anchor::Layer { id, dx, dy },
            }) = request(&window)
            else {
                panic!("expected one relocation");
            };
            assert_eq!(thread, "thread");
            assert_eq!(base, 0);
            assert_eq!(expected, note().anchor);
            assert_eq!(id, "b");
            assert!((dx - 16.).abs() < 0.01 && (dy - 21.).abs() < 0.01);
        }

        #[test]
        fn a_deleted_target_can_be_repaired_by_placing_the_pin_on_another_page() {
            let mut window = open();
            window.remote(&[
                Operation::Delete { id: "a".into() },
                Operation::AddPage {
                    page: Page::new("other", "Другая"),
                    index: None,
                },
            ]);
            window.button("Переместить метку");
            window.editor.go_to("other");
            window.draw(vec![]);
            let area = window.editor.viewport.expect("canvas");
            let target = area.center() + vec2(30., 50.);
            let (x, y) = window.editor.canvas.world(area, target);
            window.click(target.x, target.y);
            assert_eq!(
                request(&window),
                Some(Action::MoveThread {
                    thread: "thread".into(),
                    base: 1,
                    expected: note().anchor,
                    anchor: Anchor::Point {
                        page: "other".into(),
                        x,
                        y
                    },
                })
            );
        }

        #[test]
        fn a_reply_draft_follows_the_thread_to_its_new_page() {
            let mut window = open();
            let send = window.controls["Отправить    Ctrl+Enter"];
            window.click(send.x, send.y - 36.);
            assert!(window.ctx.egui_wants_keyboard_input());
            window.draw(vec![egui::Event::Text("Неотправленный ответ".into())]);
            window.remote(&[
                Operation::AddPage {
                    page: Page::new("other", "Другая"),
                    index: None,
                },
                Operation::Reparent {
                    id: "a".into(),
                    parent: "other".into(),
                    index: None,
                    x: 50.,
                    y: 30.,
                },
            ]);
            window.editor.go_to("other");
            window.draw(vec![]);
            window.button("Открыть обсуждение");
            window.chord(Key::Enter, Modifiers::COMMAND);
            assert_eq!(
                request(&window),
                Some(Action::Reply {
                    thread: "thread".into(),
                    text: "Неотправленный ответ".into(),
                })
            );
        }

        #[test]
        fn a_correction_survives_when_the_old_page_is_removed_after_moving_the_layer() {
            let mut window = open();
            window.button("Изменить");
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("Черновик".into())]);
            window.remote(&[
                Operation::AddPage {
                    page: Page::new("other", "Другая"),
                    index: None,
                },
                Operation::Reparent {
                    id: "a".into(),
                    parent: "other".into(),
                    index: None,
                    x: 50.,
                    y: 30.,
                },
                Operation::DeletePage {
                    id: "sample".into(),
                },
            ]);
            let link = note().link("studio").parse::<ThreadLink>().expect("link");
            let thread = link
                .lookup(&window.editor.view.state)
                .expect("same thread")
                .clone();
            window.editor.visit(&thread);
            window.draw(vec![]);
            window.button("Сохранить правку");
            assert!(matches!(request(&window), Some(Action::EditComment {
                thread, message: 0, text, ..
            }) if thread == "thread" && text == "Черновик"));
        }

        #[test]
        fn a_concurrent_pin_move_cancels_the_drag_without_replacing_the_new_anchor() {
            let mut window = open();
            let from = window.controls["Открыть обсуждение"];
            let to = from + vec2(64., -30.);
            let pointer = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            window.draw(vec![egui::Event::PointerMoved(from), pointer(from, true)]);
            window.draw(vec![egui::Event::PointerMoved(to)]);
            let mut moved = note();
            moved.anchor = Anchor::Point {
                page: "sample".into(),
                x: 128.,
                y: 92.,
            };
            deliver(&mut window, moved.clone());
            window.draw(vec![pointer(to, false)]);
            assert!(request(&window).is_none());
            assert_eq!(window.editor.view.state.threads, [moved]);
        }

        #[test]
        fn cancelling_an_edit_keeps_the_thread_open_and_the_next_reply_can_arrive_during_editing() {
            let mut window = open();
            window.button("Изменить");
            window.draw(vec![egui::Event::Text("Отмена".into())]);
            window.press(Key::Escape);
            assert!(request(&window).is_none());
            window.button("Изменить");
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("Исправление".into())]);
            let mut remote = note();
            remote.messages.push(Comment {
                author: Actor::Agent,
                member: None,
                text: "Ответ".into(),
                timestamp_ms: 20,
                edited_at_ms: None,
            });
            deliver(&mut window, remote);
            window.chord(Key::Enter, Modifiers::COMMAND);
            assert_eq!(
                request(&window),
                Some(Action::EditComment {
                    thread: "thread".into(),
                    message: 0,
                    expected: "Старый текст".into(),
                    text: "Исправление".into(),
                })
            );
        }

        #[test]
        fn clicking_a_pin_on_a_reparented_layer_opens_the_thread_on_its_current_page() {
            let mut window = Window::new();
            let thread = note();
            let link = thread.link("studio");
            deliver(&mut window, thread);
            window.remote(&[
                Operation::AddPage {
                    page: Page::new("other", "Другая"),
                    index: None,
                },
                Operation::Reparent {
                    id: "a".into(),
                    parent: "other".into(),
                    index: None,
                    x: 50.,
                    y: 30.,
                },
            ]);
            window.editor.go_to("other");
            window.draw(vec![]);
            window.button("Комментарии  C");
            window.button("Открыть обсуждение");
            assert!(window.controls.contains_key("Скопировать ссылку для Codex"));
            let state = &window.editor.view.state;
            let thread = link
                .parse::<ThreadLink>()
                .expect("link")
                .lookup(state)
                .expect("same thread");
            assert_eq!(thread.link("studio"), link);
            assert_eq!(
                thread.current_page(&state.document).expect("page").id,
                "other"
            );
            assert_eq!(state.document.pages[window.editor.page].id, "other");
        }
    }

    #[test]
    fn discussion_links_center_the_anchor_before_the_first_frame_and_keep_a_deleted_layer_accessible()
     {
        let mut window = Window::new();
        let thread = etch_core::protocol::Thread {
            id: "thread".into(),
            page: "sample".into(),
            anchor: etch_core::protocol::Anchor::Layer {
                id: "a".into(),
                dx: 14.,
                dy: 22.,
            },
            messages: vec![etch_core::protocol::Comment {
                author: Actor::Designer,
                member: None,
                text: "Комментарий".into(),
                timestamp_ms: 1,
                edited_at_ms: None,
            }],
            resolved: true,
        };
        let mut state = (*window.editor.view.state).clone();
        state.threads.push(thread.clone());
        window
            .updates
            .send(Event::Updated(Arc::new(
                View::build(Arc::new(state), None).expect("with note"),
            )))
            .expect("delivery");
        window.draw(vec![]);
        window.editor.viewport = None;
        window.editor.visit(&thread);
        window.draw(vec![]);
        let editor = &window.editor;
        let area = editor.viewport.expect("canvas");
        assert_eq!(editor.page, 1);
        assert!(window.controls.contains_key("Открыть"));
        let screen_center = editor.canvas.world(area, area.center());
        assert_eq!(Some(screen_center), thread.position(&editor.view.scenes[1]));
        window.remote(&[etch_core::edit::Operation::DeletePage {
            id: "sample".into(),
        }]);
        window.editor.visit(&thread);
        window.draw(vec![]);
        assert!(window.controls.contains_key("Открыть"));
        assert!(window.controls.contains_key("Скопировать ссылку для Codex"));
    }

    #[test]
    fn previewing_a_saved_version_is_read_only_and_returns_to_the_live_selection() {
        let mut window = Window::new();
        window.editor.canvas.select("event1", false);
        window.draw(vec![]);
        let camera = window.editor.canvas.camera;
        let mut state = (*window.editor.view.state).clone();
        state.sequence += 1;
        state.versions.push(etch_core::protocol::Version {
            id: state.sequence,
            name: "Обложка".into(),
            author: Actor::Designer,
            member: None,
            revision: 0,
            timestamp_ms: 1000,
        });
        let saved = Arc::new(View::build(Arc::new(state), None).expect("version"));
        window
            .updates
            .send(Event::Updated(Arc::clone(&saved)))
            .expect("update");
        window.button("ИСТОРИЯ");
        window.button("Обложка   ·   #0");
        assert!(
            window.commands.try_iter().any(
                |cmd| matches!(cmd,Command::Preview{document,version:2} if document=="studio")
            )
        );
        window.updates.send(Event::Preview(saved)).expect("preview");
        window.draw(vec![]);
        window.press(egui::Key::Delete);
        window.remote(&[etch_core::edit::Operation::set(
            "event1".into(),
            crate::Properties {
                text: Some("Событие".into()),
                ..crate::Properties::default()
            },
        )]);
        window.button("К макету");
        assert!(
            window
                .commands
                .try_iter()
                .all(|cmd| !matches!(cmd, Command::Write(_)))
        );
        assert_eq!(window.text("event1"), "Событие");
        assert_eq!(window.editor.canvas.selection, ["event1"]);
        assert_eq!(window.editor.canvas.camera, camera);
    }

    mod inline_styles {
        use super::Window;
        use eframe::egui::{Key, Modifiers};
        use etch_core::{document::Kind, edit::Operation, text::TextRange};
        use serde_json::json;

        fn select_suffix() -> Window {
            let mut window = Window::new();
            let text: Operation = serde_json::from_value(json!({"op":"set","id":"headline",
                "fields":{"text":"А👩‍💻 БВ","weight":400,"family":"Uninstalled font"}
            }))
            .expect("text");
            window.remote(&[text]);
            window.editor.canvas.select("headline", false);
            window.editor.start_text();
            window.draw(vec![]);
            window.press(Key::End);
            window.chord(Key::ArrowLeft, Modifiers::SHIFT);
            window.chord(Key::ArrowLeft, Modifiers::SHIFT);
            window.draw(vec![]);
            window
        }

        fn ranges(window: &Window) -> &[TextRange] {
            let layer = window
                .editor
                .view
                .state
                .document
                .layer("headline")
                .expect("text");
            let Kind::Text { ranges, .. } = &layer.kind else {
                panic!("text layer")
            };
            ranges
        }

        fn create_text(window: &mut Window, extent: eframe::egui::Vec2) -> String {
            window.editor.go_to("sample");
            window.press(Key::T);
            let area = window.editor.viewport.expect("canvas");
            let board = window.editor.view.scenes[1].get("board").expect("board");
            let origin = window.editor.canvas.screen(area, board.bounds).center();
            window.drag(origin, origin + extent);
            window.commit();
            assert!(window.editor.inline.is_some());
            let id = window.editor.canvas.selection[0].clone();
            assert_eq!(window.text(&id), "Текст");
            id
        }

        #[test]
        fn first_keystroke_replaces_the_whole_new_text_template_only_once() {
            use eframe::egui::{Event, Vec2};
            let mut window = Window::new();
            let id = create_text(&mut window, Vec2::ZERO);
            window.draw(vec![Event::Text("Пример".into())]);
            window.draw(vec![Event::Text(" акцент".into())]);
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.commit();
            assert_eq!(window.text(&id), "Пример акцент");

            window.press(Key::Enter);
            window.press(Key::Home);
            window.draw(vec![Event::Text("⭐ ".into())]);
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.commit();
            assert_eq!(window.text(&id), "⭐ Пример акцент");
        }

        #[test]
        fn first_paste_replaces_a_drawn_label_and_draft_undo_keeps_the_template() {
            use eframe::egui::{Event, vec2};
            let mut window = Window::new();
            let id = create_text(&mut window, vec2(240., 55.));
            window.draw(vec![Event::Paste("А👩‍💻 БВ".into())]);
            window.chord(Key::Z, Modifiers::COMMAND);
            window.chord(Key::Enter, Modifiers::COMMAND);
            assert!(window.editor.inline.is_none());
            assert!(window.editor.pending.is_none());
            assert_eq!(window.text(&id), "Текст");

            window.press(Key::Enter);
            window.press(Key::End);
            window.chord(Key::ArrowLeft, Modifiers::SHIFT);
            window.draw(vec![Event::Paste("ты".into())]);
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.commit();
            assert_eq!(window.text(&id), "Тексты");
        }

        #[test]
        fn strike_shortcut_formats_the_selected_word_without_typing_a_percent_sign() {
            use eframe::egui::Event;
            use etch_core::text::Decoration;

            let mut window = select_suffix();
            let modifiers = Modifiers::ALT | Modifiers::SHIFT;
            window.draw(vec![
                Event::ModifiersChanged(modifiers),
                Event::Key {
                    key: Key::Num5,
                    physical_key: Some(Key::Num5),
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
                Event::Text("%".into()),
            ]);
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.commit();
            assert_eq!(window.text("headline"), "А👩‍💻 БВ");
            let [run] = ranges(&window) else {
                panic!("one decorated word")
            };
            assert_eq!((run.start, run.end), (5, 7));
            assert_eq!(run.style.decoration, Some(Decoration::Strikethrough));
        }

        #[test]
        fn mixed_selection_first_unifies_then_turns_off_even_an_inherited_decoration() {
            use etch_core::text::Decoration;
            let mut window = Window::new();
            let text: Operation = serde_json::from_value(json!({"op":"set","id":"headline",
                "fields":{"text":"АБВГ","text_options":{"decoration":"underline"},"ranges":[
                    {"start":1,"end":2,"style":{"decoration":"none","fill":"#FD4C8A"}},
                    {"start":2,"end":3,"style":{"decoration":"strikethrough"}}
                ]}
            }))
            .expect("mixed text");
            window.remote(&[text]);
            window.editor.canvas.select("headline", false);
            window.editor.start_text();
            window.draw(vec![]);
            window.chord(Key::A, Modifiers::COMMAND);
            window.chord(Key::U, Modifiers::COMMAND);
            window.button("Подчеркнуть");
            window.button("Зачеркнуть");
            window.chord(Key::Z, Modifiers::COMMAND);
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.commit();
            assert_eq!(window.text("headline"), "АБВГ");
            assert_eq!(ranges(&window).len(), 3);
            assert_eq!(ranges(&window)[1].style.fill.as_deref(), Some("#FD4C8A"));
            for run in ranges(&window) {
                assert_eq!(run.style.decoration, Some(Decoration::None));
            }
            let layer = window
                .editor
                .view
                .state
                .document
                .layer("headline")
                .expect("text");
            assert_eq!(
                layer.text_style().expect("style").decoration,
                Decoration::Underline
            );
        }

        #[test]
        fn the_formatting_toolbar_stays_on_the_canvas_at_the_minimum_window_size() {
            use eframe::egui;
            let mut window = select_suffix();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(940., 640.),
                )),
                ..egui::RawInput::default()
            };
            let mut draw = || {
                let mut out = window
                    .ctx
                    .run_ui(input.clone(), |ui| window.editor.workspace(ui));
                out.textures_delta.clear();
                out
            };
            drop(draw());
            drop(draw());
            let nodes = draw()
                .platform_output
                .accesskit_update
                .expect("window")
                .nodes;
            let area = window.editor.viewport.expect("canvas");
            for label in [
                "Жирный",
                "Курсив",
                "Подчеркнуть",
                "Зачеркнуть",
                "Коралл",
                "Сбросить",
            ] {
                let button = nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(label))
                    .and_then(|(_, n)| n.bounds())
                    .expect("accessible button");
                assert!(
                    button.x0 >= f64::from(area.left())
                        && button.x1 <= f64::from(area.right())
                        && button.y0 >= f64::from(area.top())
                        && button.y1 <= f64::from(area.bottom()),
                    "{label} at {button:?}, canvas {area:?}"
                );
            }
        }

        #[test]
        fn text_draft_actions_keep_styles_during_replacement_but_cancel_without_writing() {
            let mut window = select_suffix();
            window.button("Курсив");
            window.button("Коралл");
            window.draw(vec![eframe::egui::Event::Paste("Новые".into())]);
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.commit();
            assert_eq!(window.text("headline"), "А👩‍💻 Новые");
            let previous = ranges(&window).to_vec();
            assert_eq!(previous.len(), 1);
            assert_eq!((previous[0].start, previous[0].end), (5, 10));
            assert_eq!(previous[0].style.italic, Some(true));
            assert_eq!(previous[0].style.fill.as_deref(), Some("#FF785A"));
            window.editor.start_text();
            window.draw(vec![]);
            window.chord(Key::A, Modifiers::COMMAND);
            window.button("Сбросить");
            window.press(Key::Escape);
            assert!(window.editor.inline.is_none());
            assert!(window.editor.pending.is_none());
            assert_eq!(ranges(&window), previous);
            assert_eq!(window.text("headline"), "А👩‍💻 Новые");
        }

        #[test]
        fn vertical_alignment_controls_move_the_painted_lines_and_the_handoff_css_together() {
            use etch_core::text::VerticalAlign;
            let mut window = Window::new();
            let text: Operation =
                serde_json::from_value(json!({"op":"set","id":"headline","fields":{
                    "text":"АБ\nВГ","width":260,"height":164,"size":24,"line_height":1.5,
                    "ranges":[{"start":1,"end":2,"style":{"size":32,"weight":700}}]
                }}))
                .expect("caption");
            window.remote(&[text]);
            window.editor.canvas.select("headline", false);
            window.draw(vec![]);
            window.draw(vec![]);
            let painted = |window: &mut Window| {
                let output = super::inspect_frame(window, Vec::new());
                let area = window.editor.viewport.expect("canvas");
                ["АБ", "ВГ"].map(|part| {
                    output
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            eframe::egui::Shape::Text(t)
                                if area.intersects(s.clip_rect) && t.galley.text() == part =>
                            {
                                Some(t.pos.y + t.galley.mesh_bounds.top())
                            }
                            _ => None,
                        })
                        .expect("painted line")
                })
            };
            let original = painted(&mut window);
            let zoom = window.editor.canvas.camera.zoom;
            for (name, expected, shift) in [
                ("Посередине", VerticalAlign::Center, 40.),
                ("Вверху", VerticalAlign::Top, 0.),
                ("Внизу", VerticalAlign::Bottom, 80.),
            ] {
                window.button(name);
                window.commit();
                let layer = window
                    .editor
                    .view
                    .state
                    .document
                    .layer("headline")
                    .expect("text");
                let Kind::Text {
                    options, ranges, ..
                } = &layer.kind
                else {
                    panic!("text")
                };
                assert_eq!(options.vertical_align, expected);
                assert_eq!(ranges.len(), 1);
                for (line, top) in painted(&mut window).into_iter().zip(original) {
                    assert!(
                        zoom.mul_add(-shift, line - top).abs() < 1.1,
                        "{name} {line} {top} {zoom}"
                    );
                }
            }
            window
                .updates
                .send(super::Event::Access(
                    etch_core::protocol::Actor::Viewer.into(),
                ))
                .expect("handoff");
            window.draw(vec![]);
            let css = super::copied(&mut window, "Скопировать CSS");
            assert!(css.contains("align-content: end;"), "{css}");
            assert!(css.contains("text-align: left;"));
            assert!(css.contains("overflow: hidden;"), "{css}");
            assert!(!window.controls.contains_key("Внизу"));
        }

        #[test]
        fn vertical_alignment_stays_visible_while_editing_and_after_inserting_a_new_line() {
            let mut window = Window::new();
            let text: Operation =
                serde_json::from_value(json!({"op":"set","id":"headline","fields":{
                    "text":"Цена","width":260,"height":184,"size":24,"line_height":1.5,
                    "text_options":{"vertical_align":"bottom","align":"right"}
                }}))
                .expect("caption");
            window.remote(&[text]);
            window.editor.canvas.select("headline", false);
            window.editor.start_text();
            window.draw(vec![]);
            let edge = |window: &mut Window, content: &str| {
                let output = super::inspect_frame(window, Vec::new());
                let area = window.editor.viewport.expect("canvas");
                let layer = window.editor.view.scenes[0].get("headline").expect("label");
                let frame = window.editor.canvas.screen(area, layer.bounds);
                let painted = output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        eframe::egui::Shape::Text(t)
                            if area.intersects(s.clip_rect) && t.galley.text() == content =>
                        {
                            Some(t.pos + t.galley.size())
                        }
                        _ => None,
                    })
                    .expect("inline text");
                assert!(
                    (painted.y - frame.bottom()).abs() < 2.,
                    "{frame:?} {painted:?}"
                );
                assert!(
                    (painted.x - frame.right()).abs() < 2.,
                    "{frame:?} {painted:?}"
                );
            };
            edge(&mut window, "Цена");
            window.press(Key::End);
            window.press(Key::Enter);
            window.draw(vec![eframe::egui::Event::Text("100 ₽".into())]);
            edge(&mut window, "Цена\n100 ₽");
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.commit();
            assert_eq!(window.text("headline"), "Цена\n100 ₽");
            let layer = &window.editor.view.scenes[0]
                .get("headline")
                .expect("label")
                .layer;
            let Kind::Text { options, .. } = &layer.kind else {
                panic!("text")
            };
            assert_eq!(
                options.vertical_align,
                etch_core::text::VerticalAlign::Bottom
            );
        }

        #[test]
        fn the_inspector_text_field_displays_real_lines_and_commits_them_together() {
            use eframe::egui::{Event, Shape};
            let mut window = Window::new();
            let text: Operation =
                serde_json::from_value(json!({"op":"set","id":"headline","fields":{
                    "text":"Цена\n500 ₽","height":180,"width":260,"size":20,
                    "text_options":{"vertical_align":"bottom"},
                    "ranges":[{"start":5,"end":10,"style":{"weight":700}}]
                }}))
                .expect("caption");
            window.remote(&[text]);
            window.editor.canvas.select("headline", false);
            window.draw(vec![]);
            window.draw(vec![]);
            super::scroll_inspector(&mut window);
            let rows = |window: &mut Window, content: &str| {
                let frame = super::inspect_frame(window, Vec::new());
                let canvas = window.editor.viewport.expect("canvas");
                frame
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        Shape::Text(t)
                            if s.clip_rect.left() >= canvas.right()
                                && t.galley.text() == content =>
                        {
                            Some(t.galley.rows.len())
                        }
                        _ => None,
                    })
                    .expect("text in inspector")
            };
            assert_eq!(rows(&mut window, "Цена\n500 ₽"), 2);
            window.button("Текст");
            window.press(Key::ArrowDown);
            window.press(Key::End);
            window.press(Key::Enter);
            window.draw(vec![Event::Text("с доставкой".into())]);
            assert!(window.editor.pending.is_none());
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.commit();
            assert_eq!(window.text("headline"), "Цена\n500 ₽\nс доставкой");
            assert_eq!(rows(&mut window, "Цена\n500 ₽\nс доставкой"), 3);
            assert_eq!(ranges(&window)[0].style.weight, Some(700));
            window.button("Текст");
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![Event::Text("Отменить".into())]);
            window.press(Key::Escape);
            window.draw(vec![]);
            assert!(window.editor.pending.is_none());
            assert_eq!(rows(&mut window, "Цена\n500 ₽\nс доставкой"), 3);
            assert_eq!(window.text("headline"), "Цена\n500 ₽\nс доставкой");
        }

        #[test]
        fn the_inspector_can_start_inline_editing_for_a_layer_with_multiple_styles() {
            let mut window = Window::new();
            let text: Operation = serde_json::from_value(json!({"op":"set","id":"headline",
                "fields":{"ranges":[{"start":2,"end":5,"style":{
                    "family":"Missing body font","size":20,"fill":"#FD4C8A"
                }}]}
            }))
            .expect("inline");
            window.remote(&[text]);
            window.editor.canvas.select("headline", false);
            window.draw(vec![]);
            window.draw(vec![]);
            assert!(
                window.controls.contains_key("Оформить фрагмент"),
                "{:?}",
                window.controls.keys()
            );
            window.button("Оформить фрагмент");
            assert!(window.editor.inline.is_some());
            window.chord(Key::A, Modifiers::COMMAND);
            window.button("Сбросить");
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.commit();
            assert_eq!(window.text("headline"), "Афиша");
            assert_eq!(ranges(&window), &[]);
        }

        #[test]
        fn undo_and_redo_inside_a_draft_restore_text_and_ranges_together() {
            let mut window = select_suffix();
            window.chord(Key::B, Modifiers::COMMAND);
            window.button("Коралл");
            window.draw(vec![eframe::egui::Event::Paste("АБВ".into())]);
            window.chord(Key::Z, Modifiers::COMMAND);
            window.chord(Key::Z, Modifiers::COMMAND);
            window.chord(Key::Z, Modifiers::COMMAND);
            window.chord(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
            assert!(window.editor.inline.is_some());
            assert!(window.editor.pending.is_none());
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.commit();
            assert_eq!(window.text("headline"), "А👩‍💻 БВ");
            let [run] = ranges(&window) else {
                panic!("one formatted word")
            };
            assert_eq!((run.start, run.end), (5, 7));
            assert_eq!(run.style.weight, Some(700));
            assert_eq!(run.style.fill, None);
        }

        #[test]
        fn a_concurrent_style_change_is_not_overwritten_by_the_same_draft_text() {
            let mut window = select_suffix();
            window.chord(Key::I, Modifiers::COMMAND);
            let remote: Operation = serde_json::from_value(json!({"op":"set","id":"headline",
                "fields":{"ranges":[{"start":0,"end":1,"style":{"fill":"#654321"}}]}
            }))
            .expect("remote style");
            window.remote(&[remote]);
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.draw(vec![]);
            assert!(window.editor.pending.is_none());
            window.button("Отбросить черновик");
            assert!(window.editor.inline.is_none());
            let [run] = ranges(&window) else {
                panic!("only remote style")
            };
            assert_eq!(run.style.fill.as_deref(), Some("#654321"));
            assert_eq!((run.start, run.end), (0, 1));
            assert_eq!(window.text("headline"), "А👩‍💻 БВ");
        }

        #[test]
        fn the_control_underline_shortcut_preserves_every_letter_before_the_selection() {
            let mut window = select_suffix();
            window.chord(Key::U, Modifiers::COMMAND | Modifiers::CTRL);
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.commit();
            assert_eq!(window.text("headline"), "А👩‍💻 БВ");
            let [run] = ranges(&window) else {
                panic!("one formatted word")
            };
            assert_eq!((run.start, run.end), (5, 7));
            assert_eq!(
                run.style.decoration,
                Some(etch_core::text::Decoration::Underline)
            );
        }

        #[test]
        fn keyboard_emphasis_and_clicking_a_color_keep_the_same_selection_and_save_once() {
            let mut window = select_suffix();
            window.chord(Key::B, Modifiers::COMMAND);
            window.button("Коралл");
            window.chord(Key::I, Modifiers::COMMAND);
            assert!(window.editor.inline.is_some());
            assert!(window.editor.pending.is_none());
            assert_eq!(ranges(&window), &[]);
            window.chord(Key::Enter, Modifiers::COMMAND);
            window.commit();
            assert_eq!(window.text("headline"), "А👩‍💻 БВ");
            let [run] = ranges(&window) else {
                panic!("one formatted word")
            };
            assert_eq!((run.start, run.end), (5, 7));
            assert_eq!(run.style.weight, Some(700));
            assert_eq!(run.style.italic, Some(true));
            assert_eq!(run.style.fill.as_deref(), Some("#FF785A"));
            assert!(window.editor.inline.is_none());
        }
    }

    #[test]
    fn text_rejected_by_service_can_be_recovered_without_overwriting_a_remote_change() {
        let mut window = Window::new();
        window.editor.canvas.select("event1", false);
        window.press(egui::Key::Enter);
        window.draw(vec![egui::Event::Text(" в июне".into())]);
        window.chord(egui::Key::Enter, egui::Modifiers::COMMAND);
        assert!(
            window
                .commands
                .try_iter()
                .any(|c| matches!(c, Command::Write(_)))
        );
        window
            .updates
            .send(Event::Failed("Новая ревизия".into()))
            .expect("reject");
        window.remote(&[etch_core::edit::Operation::set(
            "event1".into(),
            crate::Properties {
                text: Some("В июле".into()),
                ..crate::Properties::default()
            },
        )]);
        window.chord(egui::Key::Enter, egui::Modifiers::COMMAND);
        window.draw(vec![]);
        assert!(
            window
                .commands
                .try_iter()
                .all(|c| !matches!(c, Command::Write(_)))
        );
        assert_eq!(window.text("event1"), "В июле");
        window.button("Записать мой текст");
        window.commit();
        assert_eq!(window.text("event1"), "Форма звука в июне");
    }

    #[test]
    fn search_shortcut_focuses_the_field_and_finds_a_nested_label_with_panels_hidden() {
        let mut window = Window::new();
        window.press(egui::Key::Backslash);
        window.chord(egui::Key::F, egui::Modifiers::COMMAND);
        assert!(window.ctx.egui_wants_keyboard_input());
        window.draw(vec![egui::Event::Text("новая волна".into())]);
        window.draw(vec![]);
        window.button("Новая волна");
        assert!(window.commands.try_iter().any(
            |message| matches!(message,Command::Select(selection) if selection.layers==["event2"])
        ));
    }

    #[test]
    fn fast_arrow_keys_keep_all_steps_while_the_previous_write_is_in_flight() {
        let mut window = Window::new();
        window.click(90., 184.);
        window.editor.canvas.select("a", false);
        window.press(egui::Key::ArrowRight);
        window.chord(egui::Key::ArrowRight, egui::Modifiers::SHIFT);
        window.press(egui::Key::ArrowDown);
        window.press(egui::Key::ArrowRight);
        window.commit();
        window.commit();
        let bounds = window
            .editor
            .view
            .state
            .document
            .layer("a")
            .expect("moved")
            .bounds;
        assert_eq!((bounds.x, bounds.y), (92., 91.));
    }

    #[test]
    fn editing_text_across_pages_uses_the_current_revision_for_an_unchanged_target() {
        let mut window = Window::new();
        window.editor.canvas.select("event1", false);
        window.press(egui::Key::Enter);
        window.draw(vec![egui::Event::Text(" прямо".into())]);
        window.remote(&[etch_core::edit::Operation::Move {
            id: "price1".into(),
            dx: 10.,
            dy: 0.,
        }]);
        window.click(90., 184.);
        assert!(
            window
                .commands
                .try_iter()
                .all(|c| !matches!(c, Command::Write(_))),
            "visiting another page should keep the draft"
        );
        window.click(90., 152.);
        assert!(window.ctx.egui_wants_keyboard_input());
        window.draw(vec![egui::Event::Text(" сейчас".into())]);
        window.chord(egui::Key::Enter, egui::Modifiers::COMMAND);
        window.commit();
        assert_eq!(window.text("event1"), "Форма звука прямо сейчас");
    }

    mod lines {
        use super::{Actor, Command, Event, Window, inspect_frame};
        use eframe::egui::{self, Key, Modifiers, Pos2, pos2, vec2};
        use etch_core::{
            document::Layer, edit::Operation, scene::Item, stroke::Cap, vector::Nodes,
        };
        use num_traits::ToPrimitive as _;
        use serde_json::json;

        fn sample() -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.draw(Vec::new());
            window.editor.canvas.camera = etch_core::scene::Camera {
                x: -100.,
                y: -140.,
                zoom: 1.25,
            };
            window.draw(Vec::new());
            window
        }

        fn at(window: &Window, x: f32, y: f32) -> Pos2 {
            let camera = window.editor.canvas.camera;
            window.editor.viewport.expect("visible").min
                + vec2(x - camera.x, y - camera.y) * camera.zoom
        }

        fn edge(window: &Window) -> &Item {
            let [id] = window.editor.canvas.selection.as_slice() else {
                panic!("one line")
            };
            window.editor.view.scenes[1].get(id).expect("line")
        }

        fn ends(item: &Item) -> [Pos2; 2] {
            let path = Nodes::for_layer(&item.layer).expect("editable line");
            let [contour] = path.0.as_slice() else {
                panic!("one contour")
            };
            assert!(!contour.closed);
            let [start, end] = contour.nodes.as_slice() else {
                panic!("two points")
            };
            [start, end].map(|node| {
                let p = item.world((
                    node.point.x.to_f32().expect("x"),
                    node.point.y.to_f32().expect("y"),
                ));
                pos2(p.0, p.1)
            })
        }

        fn pointer(window: &mut Window, pos: Pos2, pressed: bool, modifiers: Modifiers) {
            window.draw(vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers,
                },
            ]);
        }

        fn no_edits(window: &Window) {
            assert!(
                window
                    .commands
                    .try_iter()
                    .all(|command| !matches!(command, Command::Write(_)))
            );
        }

        fn style(layer: &Layer) {
            assert_eq!(layer.stroke.width, 1.);
            assert_eq!(layer.stroke.color, "#000000");
            assert_eq!(layer.fill_opacity, 0.);
        }

        #[test]
        fn keyboard_line_produces_a_single_editable_path_and_enter_can_drag_its_endpoint() {
            let mut window = sample();
            let start = at(&window, 80., 38.);
            let end = at(&window, 220., 38.);
            window.press(Key::L);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            no_edits(&window);
            pointer(&mut window, end, false, Modifiers::NONE);
            window.commit();
            no_edits(&window);
            let item = edge(&window);
            style(&item.layer);
            assert_eq!(item.layer.stroke.caps(), [Cap::Butt; 2]);
            assert_eq!(item.layer.name, "Линия");
            assert_eq!(item.parent, window.editor.view.scenes[1].index_of("board"));
            let [first, last] = ends(item);
            assert!(first.distance(pos2(80., 38.)) < 0.01);
            assert!(last.distance(pos2(220., 38.)) < 0.01);
            window.press(Key::Enter);
            let moved = at(&window, 220., 83.);
            window.drag(end, moved);
            window.commit();
            let [first, last] = ends(edge(&window));
            assert!(first.distance(pos2(80., 38.)) < 0.01);
            assert!(last.distance(pos2(220., 83.)) < 0.01);
        }

        #[test]
        fn shift_l_creates_an_arrow_and_shift_snaps_to_fifteen_degrees_at_the_same_distance() {
            let mut window = sample();
            window.editor.canvas.select("a", false);
            window.chord(Key::L, Modifiers::SHIFT);
            no_edits(&window);
            let start = at(&window, 80., 38.);
            let end = at(&window, 200., 78.);
            pointer(&mut window, start, true, Modifiers::SHIFT);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            no_edits(&window);
            pointer(&mut window, end, false, Modifiers::SHIFT);
            window.commit();
            let item = edge(&window);
            style(&item.layer);
            assert_eq!(item.layer.name, "Стрелка");
            assert_eq!(item.layer.stroke.caps(), [Cap::Butt, Cap::TriangleArrow]);
            let [first, last] = ends(item);
            assert!(((last - first).angle().to_degrees() - 15.).abs() < 0.01);
            assert!((first.distance(last) - 120_f32.hypot(40.)).abs() < 0.01);
            assert!(
                !window
                    .editor
                    .view
                    .state
                    .document
                    .layer("a")
                    .expect("old shape")
                    .proportions
                    .locked
            );
            no_edits(&window);
        }

        #[test]
        fn reversed_arrows_paint_the_actual_barbs_and_the_inspector_changes_and_exchanges_caps() {
            let mut window = sample();
            let start = at(&window, 250., 50.);
            let end = at(&window, 80., 50.);
            window.button("Стрелка  Shift+L");
            window.drag(start, end);
            window.commit();
            let item = edge(&window);
            assert_eq!(item.layer.stroke.caps(), [Cap::Butt, Cap::TriangleArrow]);
            assert!(item.contains(&window.editor.view.scenes[1], (81.5, 53.)));
            let original = ends(item);
            let barb = at(&window, 82., 54.);
            let tip = at(&window, 78., 50.);
            let out = inspect_frame(&mut window, vec![]);
            for target in [barb, tip] {
                assert!(out.shapes.iter().any(|entry|matches!(&entry.shape,egui::Shape::Mesh(mesh) if mesh.vertices.iter().any(|v|v.color==egui::Color32::BLACK && v.pos.distance(target)<0.1))),"missing endpoint at {target:?}");
            }
            window.draw(Vec::new());
            window.button("Начало линии");
            window.draw(Vec::new());
            window.draw(Vec::new());
            window.button("Круг");
            window.commit();
            assert_eq!(
                edge(&window).layer.stroke.caps(),
                [Cap::CircleMarker, Cap::TriangleArrow]
            );
            window.button("Поменять концы");
            window.commit();
            assert_eq!(
                edge(&window).layer.stroke.caps(),
                [Cap::TriangleArrow, Cap::CircleMarker]
            );
            assert_eq!(ends(edge(&window)), original);
        }

        #[test]
        fn a_line_is_cancelled_if_the_editor_loses_focus_during_the_drag() {
            let mut window = sample();
            let start = at(&window, 80., 38.);
            let end = at(&window, 210., 82.);
            window.press(Key::L);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1600., 1000.))),
                focused: false,
                ..egui::RawInput::default()
            };
            drop(window.ctx.run_ui(input, |ui| window.editor.workspace(ui)));
            assert!(window.editor.canvas.path.is_none());
            pointer(&mut window, end, false, Modifiers::NONE);
            no_edits(&window);
        }

        #[test]
        fn clicks_small_drags_escape_and_concurrent_edits_do_not_leave_an_extra_line() {
            let mut window = sample();
            let start = at(&window, 70., 40.);
            let end = at(&window, 205., 98.);
            window.button("Линия  L");
            window.click(start.x, start.y);
            no_edits(&window);
            window.press(Key::L);
            window.drag(start, start + vec2(10., 0.));
            no_edits(&window);
            window.press(Key::L);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            window.press(Key::Escape);
            pointer(&mut window, end, false, Modifiers::NONE);
            no_edits(&window);
            window.press(Key::L);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"board","fields":{"width":550}}
                ]))
                .expect("resize"),
            );
            pointer(&mut window, end, false, Modifiers::NONE);
            no_edits(&window);
            assert!(window.editor.canvas.path.is_none());
            window
                .updates
                .send(Event::Access(Actor::Viewer.into()))
                .expect("restrict");
            window.draw(Vec::new());
            assert!(!window.controls.contains_key("Линия  L"));
            window.chord(Key::L, Modifiers::SHIFT);
            assert_eq!(window.editor.canvas.tool, crate::Tool::Move);
        }

        #[test]
        fn a_rotated_reflected_parent_does_not_change_the_drag_direction_or_arrow_position() {
            let mut window = sample();
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"board","fields":{"transform":{"rotation":37,"flip_x":true}}}
                ]))
                .expect("transform"),
            );
            let start = at(&window, 200., 180.);
            let end = at(&window, 240., 260.);
            window.chord(Key::L, Modifiers::SHIFT);
            window.drag(start, end);
            window.commit();
            let item = edge(&window);
            assert_eq!(item.parent, window.editor.view.scenes[1].index_of("board"));
            let [first, last] = ends(item);
            assert!(first.distance(pos2(200., 180.)) < 0.01, "{first:?}");
            assert!(last.distance(pos2(240., 260.)) < 0.01, "{last:?}");
            assert!(item.contains(&window.editor.view.scenes[1], (240.5, 261.)));
        }
    }

    mod path_editing {
        use super::{Command, Window};
        use eframe::egui::{self, Key, Modifiers, Pos2, Rect, vec2};
        use etch_core::{
            document::Bounds,
            edit::Operation,
            vector::{NodeId, Nodes, PathEdit},
        };
        use num_traits::ToPrimitive as _;
        use serde_json::json;

        const WAVE: &str = "M0 0 C8 30 25 80 40 80 C46 80 68 20 80 0 M200 0 L240 80 L280 0";

        fn open(data: &str, rotation: i32) -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            let setup = serde_json::from_value::<Vec<Operation>>(json!([
                {"op":"insert","parent":"board","layer":{
                    "id":"wave","name":"wave","kind":{"type":"path","path":{
                        "d":data,"view_box":{"x":0,"y":0,"width":280,"height":80}}},
                    "bounds":{"x":140,"y":100,"width":280,"height":80},"fill":"#4351FC"
                }},
                {"op":"set","id":"board","fields":{"transform":{"rotation":rotation}}}
            ]))
            .expect("path");
            window.remote(&setup);
            window.editor.canvas.select("wave", false);
            window.editor.zoom = Some(crate::Zoom::Exact(0.75));
            window.draw(Vec::new());
            window.press(Key::Enter);
            window
        }

        fn nodes(window: &Window) -> Nodes {
            Nodes::for_layer(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer("wave")
                    .expect("vector"),
            )
            .expect("nodes")
        }

        fn at(window: &Window, node: NodeId) -> Pos2 {
            let point = nodes(window).node(node).expect("node").point;
            let editor = &window.editor;
            let item = editor.view.scenes[editor.page].get("wave").expect("wave");
            let (x, y) = item.world((point.x.to_f32().expect("x"), point.y.to_f32().expect("y")));
            editor
                .canvas
                .screen(editor.viewport.expect("visible"), Bounds::new(x, y, 0., 0.))
                .min
        }

        fn pointer(window: &mut Window, pos: Pos2, pressed: bool, modifiers: Modifiers) {
            window.draw(vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers,
                },
            ]);
        }

        fn select(window: &mut Window, id: NodeId, modifiers: Modifiers) {
            let point = at(window, id);
            pointer(window, point, true, modifiers);
            pointer(window, point, false, modifiers);
        }

        fn area(window: &mut Window, a: NodeId, b: NodeId, modifiers: Modifiers) {
            // Start beyond the incoming control on the turned curve.
            let rect = Rect::from_two_pos(at(window, a), at(window, b)).expand(24.);
            pointer(window, rect.min, true, modifiers);
            window.draw(vec![egui::Event::PointerMoved(rect.max)]);
            no_write(window);
            pointer(window, rect.max, false, modifiers);
            no_write(window);
        }

        fn no_write(window: &Window) {
            for cmd in window.commands.try_iter() {
                if let Command::Write(write) = cmd {
                    panic!("unexpected write during path selection: {:?}", write.action);
                }
            }
        }

        #[test]
        fn the_edge_click_inserts_a_node_but_dragging_the_same_edge_starts_a_marquee() {
            let mut window = open(WAVE, 0);
            let mid = at(&window, [1, 0]).lerp(at(&window, [1, 1]), 0.5);
            let end = at(&window, [1, 1]) + vec2(15., 14.);
            pointer(&mut window, mid, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            let rect = Rect::from_two_pos(mid, end);
            let frame = super::inspect_frame(&mut window, Vec::new());
            assert!(frame.shapes.iter().any(|entry| matches!(&entry.shape,
                        egui::Shape::Rect(box_shape) if box_shape.rect.min.distance(rect.min)<0.01
                        && box_shape.rect.max.distance(rect.max)<0.01 && box_shape.stroke.color == crate::style::ACCENT)));
            pointer(&mut window, end, false, Modifiers::NONE);
            no_write(&window);
            let before = nodes(&window);
            window.press(Key::ArrowRight);
            window.commit();
            let mut expected = before;
            PathEdit::Move {
                nodes: vec![[1, 1]],
                delta: [1., 0.],
            }
            .apply(&mut expected)
            .expect("only enclosed");
            assert_eq!(nodes(&window), expected);
            let mid = at(&window, [1, 0]).lerp(at(&window, [1, 1]), 0.5);
            pointer(&mut window, mid, true, Modifiers::NONE);
            no_write(&window);
            pointer(&mut window, mid, false, Modifiers::NONE);
            window.commit();
            assert_eq!(nodes(&window).0[1].nodes.len(), 4);
            let inserted = at(&window, [1, 1]);
            assert!(inserted.distance(mid) < 0.01);
            window.press(Key::ArrowRight);
            window.commit();
            assert!((at(&window, [1, 1]).x - inserted.x - 0.75).abs() < 0.001);
        }

        #[test]
        fn escape_restores_the_original_selection_without_leaving_the_path_editor() {
            let mut window = open(WAVE, 0);
            let original = nodes(&window);
            select(&mut window, [0, 1], Modifiers::NONE);
            let start = at(&window, [1, 1]) - vec2(20., 20.);
            let end = at(&window, [1, 1]) + vec2(20., 20.);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            window.press(Key::Escape);
            pointer(&mut window, end, false, Modifiers::NONE);
            no_write(&window);
            window.press(Key::ArrowRight);
            window.commit();
            let mut expected = original;
            PathEdit::Move {
                nodes: vec![[0, 1]],
                delta: [1., 0.],
            }
            .apply(&mut expected)
            .expect("restore");
            assert_eq!(nodes(&window), expected);
        }

        #[test]
        fn removing_a_selected_segment_between_two_corners_keeps_both_neighboring_curves() {
            let mut window = open("M0 0 C8 30 25 80 40 80 L200 0 C220 18 250 80 280 80", 0);
            let before = nodes(&window);
            select(&mut window, [0, 1], Modifiers::NONE);
            select(&mut window, [0, 2], Modifiers::SHIFT);
            window.press(Key::K);
            window.commit();
            let after = nodes(&window);
            assert_eq!(after.0.len(), 2);
            assert_eq!(after.0[0].segment(0), before.0[0].segment(0));
            assert_eq!(after.0[1].segment(0), before.0[0].segment(2));
            no_write(&window);
        }

        #[test]
        fn another_layers_revision_keeps_the_path_selection_when_there_is_no_drag() {
            let mut window = open(WAVE, 0);
            select(&mut window, [0, 1], Modifiers::NONE);
            window.remote(&[Operation::Move {
                id: "b".into(),
                dx: 4.,
                dy: 11.,
            }]);
            window.press(Key::K);
            window.commit();
            assert_eq!(nodes(&window).0.len(), 3);
        }

        #[test]
        fn an_exposed_control_on_a_rotated_path_takes_precedence_over_the_marquee() {
            let mut window = open(WAVE, 90);
            let mut expected = nodes(&window);
            select(&mut window, [0, 2], Modifiers::NONE);
            let start = at(&window, [0, 0]) + vec2(-20., 68.) * 0.75;
            let end = start + vec2(-12., 6.) * 0.75;
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            no_write(&window);
            pointer(&mut window, end, false, Modifiers::NONE);
            window.commit();
            PathEdit::Handle {
                node: [0, 2],
                control: etch_core::vector::Control::Incoming,
                point: [74., 32.],
                mirror: false,
            }
            .apply(&mut expected)
            .expect("only this handle");
            assert_eq!(nodes(&window), expected);
        }

        #[test]
        fn selecting_the_first_and_last_nodes_closes_and_then_removes_only_the_closing_edge() {
            let mut window = open(WAVE, 0);
            let original = nodes(&window);
            select(&mut window, [0, 2], Modifiers::NONE);
            select(&mut window, [0, 0], Modifiers::SHIFT);
            window.press(Key::J);
            window.commit();
            assert!(nodes(&window).0[0].closed);
            assert!(!nodes(&window).0[1].closed);
            select(&mut window, [0, 0], Modifiers::NONE);
            select(&mut window, [0, 2], Modifiers::SHIFT);
            window.press(Key::K);
            window.commit();
            assert_eq!(nodes(&window), original);
        }

        #[test]
        fn losing_focus_or_edit_rights_aborts_a_node_drag_before_release() {
            for lose_focus in [true, false] {
                let mut window = open(WAVE, 0);
                let before = nodes(&window);
                let start = at(&window, [0, 1]);
                let end = start + vec2(15., 10.);
                pointer(&mut window, start, true, Modifiers::NONE);
                window.draw(vec![egui::Event::PointerMoved(end)]);
                if lose_focus {
                    let input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600., 1000.))),
                        focused: false,
                        ..egui::RawInput::default()
                    };
                    window
                        .ctx
                        .run_ui(input, |ui| window.editor.workspace(ui))
                        .textures_delta
                        .clear();
                } else {
                    window
                        .updates
                        .send(super::Event::Access(super::Actor::Viewer.into()))
                        .expect("viewer");
                }
                pointer(&mut window, end, false, Modifiers::NONE);
                no_write(&window);
                assert_eq!(nodes(&window), before);
            }
        }

        #[test]
        fn j_connects_two_curved_subpaths_and_discards_the_old_node_indices() {
            let mut window = open(WAVE, 0);
            let before = nodes(&window);
            select(&mut window, [0, 2], Modifiers::NONE);
            select(&mut window, [1, 0], Modifiers::SHIFT);
            window.press(Key::J);
            window.commit();
            let after = nodes(&window);
            assert_eq!(after.0.len(), 1);
            assert!(!after.0[0].closed);
            assert_eq!(after.0[0].nodes[..3], before.0[0].nodes);
            assert_eq!(after.0[0].nodes[3..], before.0[1].nodes);
            assert!(matches!(
                after.0[0].segment(2),
                Some(kurbo::PathSeg::Line(_))
            ));
            window.press(Key::ArrowRight);
            no_write(&window);
        }

        #[test]
        fn k_splits_a_curve_and_a_marquee_can_rejoin_the_two_coincident_ends() {
            let mut window = open(WAVE, 0);
            let before = nodes(&window);
            select(&mut window, [0, 1], Modifiers::NONE);
            window.press(Key::K);
            window.commit();
            let broken = nodes(&window);
            assert_eq!(broken.0.len(), 3);
            assert_eq!(broken.0[0].segment(0), before.0[0].segment(0));
            assert_eq!(broken.0[1].segment(0), before.0[0].segment(1));
            window.press(Key::ArrowDown);
            no_write(&window);
            area(&mut window, [0, 1], [1, 0], Modifiers::NONE);
            window.press(Key::J);
            window.commit();
            assert_eq!(nodes(&window), before);
        }

        #[test]
        fn a_rotated_marquee_adds_and_subtracts_only_anchors_in_screen_space() {
            let mut window = open(WAVE, 90);
            let before = nodes(&window);
            select(&mut window, [0, 1], Modifiers::NONE);
            area(&mut window, [0, 2], [1, 0], Modifiers::SHIFT);
            area(
                &mut window,
                [0, 2],
                [0, 2],
                Modifiers::COMMAND | Modifiers::SHIFT,
            );
            window.press(Key::ArrowRight);
            window.commit();
            let mut expected = before;
            PathEdit::Move {
                nodes: vec![[0, 1], [1, 0]],
                delta: [1., 0.],
            }
            .apply(&mut expected)
            .expect("shift");
            assert_eq!(nodes(&window), expected);
        }

        #[test]
        fn an_intervening_path_change_drops_the_node_drag_and_stale_shortcuts() {
            let mut window = open(WAVE, 0);
            let start = at(&window, [0, 1]);
            let end = start + vec2(12., 3.);
            pointer(&mut window, start, true, Modifiers::NONE);
            window.draw(vec![egui::Event::PointerMoved(end)]);
            window.remote(&[Operation::EditPath {
                id: "wave".into(),
                action: PathEdit::Insert {
                    after: [0, 0],
                    t: 0.5,
                },
            }]);
            pointer(&mut window, end, false, Modifiers::NONE);
            window.press(Key::K);
            no_write(&window);
            assert_eq!(nodes(&window).0[0].nodes.len(), 4);
            select(&mut window, [0, 2], Modifiers::NONE);
            window.press(Key::K);
            window.commit();
            assert_eq!(nodes(&window).0.len(), 3);
        }

        #[test]
        fn invalid_join_and_break_commands_do_not_close_a_whole_contour_or_write() {
            let mut window = open(WAVE, 0);
            select(&mut window, [0, 0], Modifiers::NONE);
            window.press(Key::J);
            window.press(Key::K);
            no_write(&window);
            select(&mut window, [0, 1], Modifiers::SHIFT);
            window.press(Key::J);
            no_write(&window);
            assert!(!nodes(&window).0[0].closed);
        }
    }

    #[test]
    fn pen_closes_a_shape_then_drags_a_node_and_edits_its_handles() {
        let mut window = Window::new();
        window.click(90., 184.);
        let area = window.editor.viewport.expect("visible");
        let board = window.editor.view.scenes[1].get("board").expect("board");
        let frame = window.editor.canvas.screen(area, board.bounds);
        let scale = window.editor.canvas.camera.zoom;
        let screen = |x, y| frame.left_top() + vec2(x, y) * scale;
        let a = screen(80., 38.);
        let b = screen(160., 38.);
        let c = screen(120., 72.);
        window.press(egui::Key::P);
        window.click(a.x, a.y);
        window.drag(b, b + vec2(0., 8.));
        window.click(c.x, c.y);
        window.click(a.x, a.y);
        window.commit();
        let id = window.editor.canvas.selection[0].clone();
        let nodes = |w: &Window| {
            etch_core::vector::Nodes::for_layer(
                w.editor.view.state.document.layer(&id).expect("new layer"),
            )
            .expect("path")
        };
        let original = nodes(&window);
        assert!(original.0[0].closed);
        assert_eq!(original.0[0].nodes.len(), 3);
        assert!(original.0[0].nodes[1].incoming.is_some());
        window.press(egui::Key::Enter);
        window.drag(c, screen(120., 84.));
        window.commit();
        let item = window.editor.view.scenes[1].get(&id).expect("moved");
        let moved = nodes(&window).0[0].nodes[2].point;
        assert!((moved.y + f64::from(item.bounds.y) - 84.).abs() < 0.01);
        window.press(egui::Key::C);
        window.commit();
        assert!(nodes(&window).0[0].nodes[2].incoming.is_some());
        window.press(egui::Key::X);
        window.commit();
        assert!(nodes(&window).0[0].nodes[2].incoming.is_none());
    }

    #[test]
    fn a_guide_dragged_from_the_left_ruler_is_relative_to_its_board() {
        let mut window = Window::new();
        window.click(90., 184.);
        let area = window.editor.viewport.expect("viewport");
        let board = window.editor.view.scenes[1].get("board").expect("board");
        let frame = window.editor.canvas.screen(area, board.bounds);
        let end = pos2(
            128.0f32.mul_add(window.editor.canvas.camera.zoom, frame.min.x),
            frame.center().y,
        );
        let start = pos2(area.left() + 10., end.y);
        window.drag(start, end);
        let edits = window
            .commands
            .try_iter()
            .find_map(|c| match c {
                Command::Write(Write {
                    action: Action::Edit { operations, .. },
                    ..
                }) => Some(operations),
                _ => None,
            })
            .expect("guide committed");
        let result = window
            .editor
            .view
            .state
            .document
            .apply(&edits)
            .expect("guide");
        let guide = &result.document.pages[1].guides[0];
        assert_eq!(guide.axis, etch_core::document::Axis::X);
        assert_eq!(guide.board.as_deref(), Some("board"));
        assert!((guide.position - 128.).abs() < 0.01);
    }

    #[test]
    fn native_canvas_rotates_children_and_cuts_the_painted_triangles_at_the_board_edge() {
        let mut window = Window::new();
        let data = serde_json::json!([
            {"op":"set","id":"board","fields":{"transform":{"rotation":45}}},
            {"op":"set","id":"a","fields":{"x":-40,"width":200,"height":120,"fill":"#4A2D18"}}]);
        let ops =
            serde_json::from_value::<Vec<etch_core::edit::Operation>>(data).expect("transform");
        let applied = Document::starter().apply(&ops).expect("rotate");
        let scene = Scene::new(&applied.document.pages[1]);
        let item = scene.get("a").expect("child");
        let frame = scene.get("board").expect("parent");
        let area = Rect::from_min_size(pos2(0., 0.), vec2(1600., 1000.));
        window.editor.canvas.camera.x = -200.;
        window.editor.canvas.camera.y = -200.;
        window.editor.canvas.camera.zoom = 1.;
        let input = RawInput {
            screen_rect: Some(area),
            ..RawInput::default()
        };
        let output = window.ctx.run_ui(input, |ui| {
            window.editor.paint_layer(
                &window.editor.canvas,
                ui.painter(),
                area,
                &scene,
                item,
                crate::viewport::Phase::Whole,
            );
        });
        let mut painted = Rect::NOTHING;
        for primitive in window.ctx.tessellate(output.shapes, 1.) {
            if let egui::epaint::Primitive::Mesh(mesh) = primitive.primitive {
                for vertex in mesh.vertices.iter().filter(|v| v.color.a() > 0) {
                    let (x, y) = frame.local((vertex.pos.x - 200., vertex.pos.y - 200.));
                    painted.extend_with(pos2(x, y));
                }
            }
        }
        assert!(painted.min.distance(pos2(0., 90.)) < 1.6, "{painted:?}");
        assert!(painted.max.distance(pos2(160., 210.)) < 1.6, "{painted:?}");
    }

    #[test]
    fn a_flow_can_start_in_a_nested_board_and_advance_after_the_requested_delay() {
        let mut window = Window::new();
        let data = serde_json::json!([
            {"op":"set_flows","page":"posters","flows":[{"id":"intro","name":"Начало","start":"cover"}]},
            {"op":"set","id":"cover","fields":{"interactions":[
                {"event":"after_delay","delay_ms":250,"action":{"action":"navigate","target":"board","page":"sample"}}]}}
        ]);
        let ops =
            serde_json::from_value::<Vec<etch_core::edit::Operation>>(data).expect("interactions");
        let applied = Document::starter().apply(&ops).expect("nested flow");
        let state = Arc::new(Snapshot::new(applied.document));
        window.editor.view = Arc::new(View::build(state, None).expect("snapshot"));
        window.click(1571., 23.);
        let first = window.ctx.input(|i| i.time);
        window.draw_at(vec![], Some(first + 0.20));
        assert_eq!(
            window.editor.player.as_ref().expect("playing").screen,
            "cover"
        );
        window.draw_at(vec![], Some(first + 0.30));
        assert_eq!(window.editor.player.as_ref().expect("next").screen, "board");
        assert_eq!(window.editor.page, 0);
    }

    mod temporary_interactions {
        use super::{Window, preview, preview_boards};
        use eframe::egui::{self, Key, Pos2, pos2, vec2};
        use etch_core::edit::Operation;
        use serde_json::json;

        const POSTER: Pos2 = pos2(800., 382.);
        const OVERLAY_CONTROL: Pos2 = pos2(660., 500.);

        fn pointer(window: &mut Window, pos: Pos2, pressed: bool) {
            window.draw(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }

        fn boards(window: &mut Window) -> usize {
            let time = window.ctx.input(|input| input.time) + 0.01;
            preview_boards(window, time).len()
        }

        fn open_on(event: &str) -> Window {
            preview(json!([
                {"op":"set","id":"cover","fields":{"click":{"action":"none"},"interactions":[
                    {"event":event,"action":{"action":"open_overlay","target":"board","page":"sample","background":true}}
                ]}},
                {"op":"set","id":"board","fields":{"click":{"action":"navigate","target":"event","page":"posters"}}}
            ]))
        }

        fn shown(window: &Window) -> &str {
            &window.editor.player.as_ref().expect("viewer").screen
        }

        #[test]
        fn holding_shows_an_overlay_until_release_even_outside_the_source_without_clicking_through()
        {
            let mut window = open_on("mouse_press");
            for release in [POSTER, pos2(1250., 490.), pos2(20., 4.)] {
                window.draw(vec![egui::Event::PointerMoved(POSTER)]);
                assert_eq!(boards(&mut window), 1);
                pointer(&mut window, POSTER, true);
                assert_eq!(boards(&mut window), 2);
                window.draw(vec![egui::Event::PointerMoved(release)]);
                assert_eq!(boards(&mut window), 2);
                pointer(&mut window, release, false);
                assert_eq!(boards(&mut window), 1);
                assert_eq!(shown(&window), "listing");
            }
        }

        #[test]
        fn lost_focus_ends_a_press_even_if_the_platform_does_not_send_pointer_up() {
            let mut window = open_on("mouse_press");
            pointer(&mut window, POSTER, true);
            assert_eq!(boards(&mut window), 2);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1600., 1000.))),
                focused: false,
                ..egui::RawInput::default()
            };
            drop(window.ctx.run_ui(input, |ui| window.editor.workspace(ui)));
            assert_eq!(boards(&mut window), 1);
            pointer(&mut window, POSTER, false);
            assert_eq!(shown(&window), "listing");
        }

        #[test]
        fn over_and_enter_fire_together_while_leave_remains_a_separate_action() {
            let mut window = preview(json!([{"op":"set","id":"cover","fields":{
                "click":{"action":"none"},
                "interactions":[
                    {"event":"mouse_enter","action":{"action":"open_overlay","target":"board","page":"sample","background":false,"close_outside":false}},
                    {"event":"mouse_over","action":{"action":"open_overlay","target":"event","background":false,"close_outside":false}},
                    {"event":"mouse_leave","action":{"action":"close_overlay","target":"board"}}
                ]
            }}]));
            window.draw(vec![egui::Event::PointerMoved(POSTER)]);
            assert_eq!(boards(&mut window), 3);
            window.draw(vec![egui::Event::PointerMoved(pos2(1250., 400.))]);
            assert_eq!(boards(&mut window), 1);
        }

        #[test]
        fn a_modal_backdrop_blocks_temporary_actions_in_the_screen_behind_it() {
            let mut window = preview(json!([
                {"op":"set","id":"cover","fields":{
                    "click":{"action":"none"},
                    "interactions":[{"event":"mouse_press","action":{"action":"navigate","target":"event"}}]
                }},
                {"op":"set","id":"listing","fields":{"interactions":[
                    {"event":"after_delay","delay_ms":100,"action":{"action":"open_overlay",
                        "target":"board","page":"sample","placement":{"type":"bottom_right"},"background":true,"close_outside":false}}
                ]}}
            ]));
            window.draw_at(vec![], Some(2.));
            assert_eq!(boards(&mut window), 2);
            pointer(&mut window, POSTER, true);
            pointer(&mut window, POSTER, false);
            assert_eq!(shown(&window), "listing");
            assert_eq!(boards(&mut window), 2);
        }

        #[test]
        fn a_hoverable_overlay_does_not_replace_its_own_trigger_while_the_pointer_stays_still() {
            let mut window = open_on("mouse_over");
            let fields = serde_json::from_value(json!({"interactions":[
                {"event":"mouse_leave","action":{"action":"close_overlay"}}
            ]}))
            .expect("interactive overlay");
            window.remote(&[Operation::set("board".into(), fields)]);
            window.draw(vec![egui::Event::PointerMoved(POSTER)]);
            for _ in 0..4 {
                assert_eq!(boards(&mut window), 2);
            }
            window.draw(vec![egui::Event::PointerMoved(pos2(1250., 120.))]);
            assert_eq!(boards(&mut window), 1);
        }

        #[test]
        fn leaving_while_holding_the_temporary_overlay_closed_never_restores_it_later() {
            let mut window = open_on("mouse_over");
            let fields = serde_json::from_value(json!({"click":{"action":"none"},"interactions":[
                {"event":"mouse_press","action":{"action":"close_overlay"}}
            ]}))
            .expect("temporary close");
            window.remote(&[Operation::set("board".into(), fields)]);
            window.draw(vec![egui::Event::PointerMoved(POSTER)]);
            assert_eq!(boards(&mut window), 2);
            pointer(&mut window, POSTER, true);
            assert_eq!(boards(&mut window), 1);
            let outside = pos2(1250., 120.);
            window.draw(vec![egui::Event::PointerMoved(outside)]);
            assert_eq!(boards(&mut window), 1);
            pointer(&mut window, outside, false);
            assert_eq!(boards(&mut window), 1);
        }

        #[test]
        fn press_navigation_cannot_replay_hover_actions_from_the_previous_board() {
            let mut window = preview(json!([{"op":"set","id":"cover","fields":{
                "click":{"action":"none"},
                "interactions":[
                    {"event":"mouse_press","action":{"action":"navigate","target":"event"}},
                    {"event":"mouse_over","action":{"action":"navigate","target":"board","page":"sample"}}
                ]
            }}]));
            pointer(&mut window, POSTER, true);
            assert_eq!(shown(&window), "event");
            pointer(&mut window, POSTER, false);
            assert_eq!(shown(&window), "event");
        }

        #[test]
        fn hovering_within_the_original_trigger_does_not_flicker_under_its_own_overlay() {
            let mut window = open_on("mouse_over");
            for outside in [
                egui::Event::PointerMoved(pos2(200., 120.)),
                egui::Event::PointerGone,
            ] {
                window.draw(vec![egui::Event::PointerMoved(POSTER)]);
                for _ in 0..4 {
                    assert_eq!(boards(&mut window), 2);
                }
                window.draw(vec![outside]);
                assert_eq!(boards(&mut window), 1);
                assert_eq!(shown(&window), "listing");
            }
        }

        fn temporary_close(toggle: bool) -> Window {
            let action = if toggle {
                json!({"action":"open_overlay","target":"board","toggle":true})
            } else {
                json!({"action":"close_overlay"})
            };
            let mut window = preview(json!([
                {"op":"set","id":"cover","fields":{"click":{
                    "action":"open_overlay","target":"board","page":"sample","close_outside":false
                }}},
                {"op":"set","id":"a","fields":{"interactions":[
                    {"event":"mouse_press","action":action}
                ]}}
            ]));
            window.click(POSTER.x, POSTER.y);
            assert_eq!(boards(&mut window), 2);
            pointer(&mut window, OVERLAY_CONTROL, true);
            assert_eq!(boards(&mut window), 1);
            window
        }

        #[test]
        fn the_original_overlay_is_restored_on_release_after_a_temporary_close_or_toggle() {
            for toggle in [false, true] {
                let mut window = temporary_close(toggle);
                pointer(&mut window, pos2(1220., 90.), false);
                assert_eq!(boards(&mut window), 2);
                window.click(530., 750.);
                assert_eq!(
                    boards(&mut window),
                    2,
                    "the original close_outside flag was lost"
                );
                window.press(Key::Escape);
                assert_eq!(boards(&mut window), 1);
            }
        }

        #[test]
        fn hovering_over_a_close_action_waits_for_the_pointer_to_leave_the_hidden_control() {
            let mut window = preview(json!([
                {"op":"set","id":"cover","fields":{"click":{
                    "action":"open_overlay","target":"board","page":"sample","close_outside":false
                }}},
                {"op":"set","id":"a","fields":{"interactions":[
                    {"event":"mouse_over","action":{"action":"close_overlay","target":"board"}}
                ]}}
            ]));
            window.click(POSTER.x, POSTER.y);
            assert_eq!(boards(&mut window), 2);
            window.draw(vec![egui::Event::PointerMoved(OVERLAY_CONTROL)]);
            for _ in 0..4 {
                assert_eq!(boards(&mut window), 1);
            }
            window.draw(vec![egui::Event::PointerMoved(pos2(500., 610.))]);
            assert_eq!(boards(&mut window), 2);
        }

        #[test]
        fn navigation_and_remote_edits_prevent_a_stale_release_from_reopening_an_overlay() {
            let mut navigated = temporary_close(false);
            navigated.press(Key::ArrowRight);
            pointer(&mut navigated, OVERLAY_CONTROL, false);
            assert_eq!(shown(&navigated), "event");
            assert_eq!(boards(&mut navigated), 1);
            let mut changed = temporary_close(true);
            changed.remote(&[Operation::set(
                "a".into(),
                serde_json::from_value(json!({"interactions":[]})).expect("remove press"),
            )]);
            pointer(&mut changed, OVERLAY_CONTROL, false);
            assert_eq!(shown(&changed), "listing");
            assert_eq!(boards(&mut changed), 1);
        }

        #[test]
        fn a_press_and_a_click_on_the_same_layer_fire_once_at_pointer_down() {
            let mut window = preview(json!([
                {"op":"set","id":"cover","fields":{
                    "click":{"action":"open_overlay","target":"board","page":"sample","toggle":true},
                    "interactions":[{"event":"mouse_press","action":{"action":"open_overlay","target":"event"}}]
                }}
            ]));
            pointer(&mut window, POSTER, true);
            assert_eq!(boards(&mut window), 3);
            pointer(&mut window, POSTER, false);
            assert_eq!(boards(&mut window), 2);
            window.press(Key::Escape);
            assert_eq!(boards(&mut window), 1);
        }

        #[test]
        fn reversible_events_do_not_undo_navigation_on_release_or_leave() {
            for event in ["mouse_press", "mouse_over"] {
                let mut window = preview(json!([{"op":"set","id":"cover","fields":{
                    "click":{"action":"none"},
                    "interactions":[{"event":event,"action":{"action":"navigate","target":"event"}}]
                }}]));
                pointer(&mut window, POSTER, true);
                assert_eq!(shown(&window), "event");
                pointer(&mut window, pos2(100., 50.), false);
                assert_eq!(shown(&window), "event");
                window.press(Key::Backspace);
                assert_eq!(shown(&window), "listing");
            }
        }
    }

    #[test]
    fn hovering_opens_a_positioned_overlay_and_its_button_can_navigate_across_pages() {
        let mut window = Window::new();
        let data = serde_json::json!([
            {"op":"set","id":"cover","fields":{"interactions":[
                {"event":"mouse_enter","action":{"action":"open_overlay","target":"board","page":"sample","placement":{"type":"manual","x":20,"y":110},"background":false,"close_outside":false}},
                {"event":"mouse_leave","action":{"action":"close_overlay","target":"board"}}]}},
            {"op":"set","id":"a","fields":{"click":{"action":"navigate","target":"board"}}}
        ]);
        let ops =
            serde_json::from_value::<Vec<etch_core::edit::Operation>>(data).expect("interactions");
        let applied = Document::starter().apply(&ops).expect("valid links");
        let state = Arc::new(Snapshot::new(applied.document));
        window.editor.view = Arc::new(View::build(state, None).expect("view"));
        window.click(1571., 23.);
        window.draw(vec![egui::Event::PointerMoved(pos2(800., 382.))]);
        window.draw(vec![]);
        window.click(800., 433.);
        assert_eq!(
            window.editor.player.as_ref().expect("playing").screen,
            "board"
        );
        assert_eq!(window.editor.page, 0);
        window.click(54., 24.);
        assert_eq!(
            window.editor.player.as_ref().expect("back").screen,
            "listing"
        );
        window.draw(vec![egui::Event::PointerMoved(pos2(800., 382.))]);
        window.draw(vec![egui::Event::PointerMoved(pos2(100., 400.))]);
        window.draw(vec![]);
        window.click(800., 526.);
        assert_eq!(
            window
                .editor
                .player
                .as_ref()
                .expect("overlay closed")
                .screen,
            "listing"
        );
    }

    #[test]
    fn tab_cycles_design_layers_and_keeps_keyboard_undo_available() {
        let mut window = Window::new();
        let press = |key, modifiers| egui::Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed: true,
            repeat: false,
        };
        window.draw(vec![press(egui::Key::Tab, egui::Modifiers::NONE)]);
        window.draw(vec![]);
        assert_eq!(window.editor.canvas.selection, ["listing"]);
        let mut state = (*window.editor.view.state).clone();
        state.sequence = 2;
        state.revision = 1;
        state.history.push(etch_core::protocol::Change {
            label: "Движение".into(),
            author: Actor::Agent,
            member: None,
            revision: 1,
            sequence: 2,
            timestamp_ms: 1,
            undo_of: None,
        });
        window
            .updates
            .send(Event::Updated(Arc::new(
                View::build(Arc::new(state), None).expect("snapshot"),
            )))
            .expect("open window");
        window.draw(vec![press(egui::Key::Z, egui::Modifiers::COMMAND)]);
        assert!(window.commands.try_iter().any(|message| matches!(
            message,
            Command::Write(Write {
                action: Action::Undo {
                    base: 1,
                    revision: 1
                },
                ..
            })
        )));
    }

    #[test]
    fn preview_follows_the_poster_and_back_without_editing_the_design() {
        let mut window = Window::new();
        let camera = window.editor.canvas.camera;
        window.click(1571., 23.);
        let current = |w: &Window| w.editor.player.as_ref().map(|p| p.screen.clone());
        assert_eq!(current(&window).as_deref(), Some("listing"));
        window.click(800., 382.);
        assert_eq!(current(&window).as_deref(), Some("event"));
        window.click(656., 210.);
        assert_eq!(current(&window).as_deref(), Some("listing"));
        window.click(1552., 24.);
        assert!(current(&window).is_none());
        assert_eq!(camera, window.editor.canvas.camera);
        assert!(
            window
                .commands
                .try_iter()
                .all(|c| !matches!(c, Command::Write(_)))
        );
    }

    #[test]
    fn opening_the_example_shows_complete_headlines() {
        let window = Window::new();
        let zoom = window.editor.canvas.camera.zoom;
        for id in [
            "brand",
            "headline",
            "print-a",
            "print-b",
            "wave-title",
            "wave-sub",
        ] {
            let layer = window
                .editor
                .view
                .state
                .document
                .layer(id)
                .expect("heading");
            let etch_core::document::Kind::Text {
                text, size, weight, ..
            } = &layer.kind
            else {
                panic!("expected text");
            };
            let text_width = window.ctx.fonts_mut(|f| {
                f.layout_no_wrap(
                    text.clone(),
                    style::font(size * zoom, *weight >= 600),
                    egui::Color32::WHITE,
                )
                .size()
                .x
            });
            assert!(
                text_width <= layer.bounds.width * zoom,
                "{text} wraps in the opening view"
            );
        }
    }

    mod main_menu {
        use super::{Command, Window};
        use eframe::egui::{Event, Key, Modifiers};

        fn sample() -> Window {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.selection = vec!["a".into()];
            window.draw(vec![]);
            window
        }

        #[test]
        fn the_menu_runs_the_same_commands_and_respects_read_only_mode() {
            let mut window = sample();
            window.button("Главное меню");
            window.button("Правка");
            window.draw(vec![]);
            window.button("Отразить по горизонтали Shift+H");
            window.commit();
            assert!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer("a")
                    .expect("flipped")
                    .transform
                    .flip_x
            );
            assert!(!window.controls.contains_key("Горячие клавиши ?"));
            window.editor.actor = etch_core::protocol::Actor::Viewer;
            window.button("Главное меню");
            window.button("Правка");
            window.draw(vec![]);
            window.button("Отразить по горизонтали Shift+H");
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, Command::Write(_)))
            );
            window.press(Key::Escape);
            window.button("Главное меню");
            window.button("Горячие клавиши ?");
            assert!(window.editor.dialog.is_some());
        }

        #[test]
        fn panel_shortcuts_restore_the_sidebar_and_g_d_opens_documents() {
            let mut window = sample();
            window.press(Key::Backslash);
            window.chord(Key::H, Modifiers::COMMAND | Modifiers::ALT);
            assert!(window.controls.contains_key("ИСТОРИЯ"));
            assert!(window.editor.rail == crate::Rail::History);
            window.chord(Key::I, Modifiers::ALT);
            assert!(window.editor.rail != crate::Rail::History);
            assert!(window.editor.library == crate::Library::Assets);
            window.press(Key::Backslash);
            window.chord(Key::L, Modifiers::ALT);
            assert!(window.controls.contains_key("СЛОИ"));
            assert!(window.editor.library == crate::Library::Layers);
            window.press(Key::G);
            window.press(Key::D);
            assert!(
                window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, Command::Catalog))
            );
        }

        #[test]
        fn the_header_opens_the_menu_without_requesting_a_document_change() {
            let mut window = sample();
            window.button("Главное меню");
            assert!(window.controls.contains_key("Горячие клавиши ?"));
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, Command::Catalog))
            );
            window.press(Key::Escape);
            assert!(!window.controls.contains_key("Горячие клавиши ?"));
            assert_eq!(window.editor.canvas.selection, ["a"]);
            window.button("Открыть документы");
            assert!(
                window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, Command::Catalog))
            );
        }

        #[test]
        fn help_filters_by_label_and_shortcut_without_dispatching_edits_to_the_canvas() {
            let mut window = sample();
            window.press(Key::F1);
            window.draw(vec![Event::Text("ОТРАЗИТЬ".into())]);
            let visible = super::measurements(&mut window, eframe::egui::pos2(800., 400.), false);
            assert!(
                visible
                    .iter()
                    .any(|label| label == "Отразить по горизонтали"),
                "{visible:?}"
            );
            assert!(visible.iter().any(|label| label == "Отразить по вертикали"));
            assert!(!visible.iter().any(|label| label == "Дублировать"));
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![Event::Text("shift+v".into())]);
            let visible = super::measurements(&mut window, eframe::egui::pos2(800., 400.), false);
            assert!(
                !visible
                    .iter()
                    .any(|label| label == "Отразить по горизонтали")
            );
            assert!(visible.iter().any(|label| label == "Отразить по вертикали"));
            window.chord(Key::D, Modifiers::COMMAND);
            window.press(Key::Escape);
            assert!(window.editor.dialog.is_none());
            assert_eq!(window.editor.canvas.selection, ["a"]);
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|cmd| matches!(cmd, Command::Write(_)))
            );
            window.press(Key::Questionmark);
            assert!(window.editor.dialog.is_some());
        }
    }

    mod strokes {
        use super::Window;
        use eframe::egui::{Event, Key, Modifiers};
        use etch_core::document::{Alignment, Layer, Pattern, Stroke};

        fn start() -> Window {
            let mut w = Window::new();
            w.size.y = 1440.;
            w.editor.go_to("sample");
            w.editor.canvas.select("a", false);
            w.draw(vec![]);
            w
        }

        fn shape(w: &Window) -> &Layer {
            w.editor.view.state.document.layer("a").expect("shape")
        }

        fn enter(w: &mut Window, name: &str, value: &str) {
            w.button(name);
            w.chord(Key::A, Modifiers::COMMAND);
            w.draw(vec![Event::Text(value.into())]);
            w.press(Key::Enter);
        }

        fn stack(w: &mut Window, primary: Stroke, lower: Vec<Stroke>) {
            use etch_core::edit::{Operation, Properties};
            w.remote(&[Operation::set(
                "a".into(),
                Properties {
                    stroke: Some(primary),
                    additional_strokes: Some(lower),
                    ..Properties::default()
                },
            )]);
        }

        fn outline() -> Stroke {
            Stroke {
                width: 3.,
                alignment: Alignment::Outer,
                color: "#8642BA".into(),
                opacity: 0.6,
                pattern: Pattern::Dashed {
                    dash: Some(2.),
                    gap: Some(4.),
                },
                ..Stroke::default()
            }
        }

        #[test]
        fn moving_a_whole_outline_preserves_lower_edits_and_selection() {
            let mut w = start();
            let mut lower = outline();
            stack(&mut w, lower.clone(), vec![]);
            w.button("Добавить обводку");
            w.commit();
            let first = shape(&w).stroke.clone();
            assert_eq!(shape(&w).additional_strokes, std::slice::from_ref(&lower));
            enter(&mut w, "Толщина 2", "5,5");
            w.commit();
            lower.width = 5.5;
            enter(&mut w, "Обводка 2, %", "27,5%");
            w.commit();
            lower.opacity = 0.275;
            enter(&mut w, "HEX обводки 2", "1647ba");
            w.commit();
            lower.color = "#1647BA".into();
            assert_eq!(shape(&w).stroke, first);
            assert_eq!(shape(&w).additional_strokes, std::slice::from_ref(&lower));
            w.button("Скрыть обводку 2");
            w.commit();
            lower.hidden = true;
            assert_eq!(shape(&w).additional_strokes, std::slice::from_ref(&lower));
            w.button("Поднять обводку 2");
            w.commit();
            assert_eq!(shape(&w).stroke, lower);
            assert_eq!(shape(&w).additional_strokes, std::slice::from_ref(&first));
            w.button("Показать обводку 1");
            w.commit();
            lower.hidden = false;
            w.button("Опустить обводку 1");
            w.commit();
            assert_eq!(shape(&w).stroke, first);
            w.button("Удалить обводку 1");
            w.commit();
            assert_eq!(shape(&w).stroke, lower);
            assert_eq!(shape(&w).additional_strokes, []);
            assert_eq!(w.editor.canvas.selection, ["a"]);
            assert_eq!(w.editor.view.state.revision, 10);
        }

        #[test]
        fn zero_width_with_an_outline_underneath_keeps_both_rows_and_reorders_atomically() {
            use super::{Action, Command, Write};
            let mut w = start();
            stack(&mut w, Stroke::default(), vec![outline()]);
            assert!(w.controls.contains_key("Толщина 2"));
            let original = &w.editor.view.state.document;
            let before = original.clone();
            w.button("Поднять обводку 2");
            let (base, ops) = w
                .commands
                .try_iter()
                .find_map(|command| match command {
                    Command::Write(Write {
                        action:
                            Action::Edit {
                                base, operations, ..
                            },
                        ..
                    }) => Some((base, operations)),
                    _ => None,
                })
                .expect("one edit");
            assert_eq!(base, w.editor.view.state.revision);
            assert_eq!(ops.len(), 1);
            let changed = before.apply(&ops).expect("reorder");
            let moved = changed.document.layer("a").expect("shape");
            assert_eq!(moved.stroke, outline());
            assert_eq!(moved.additional_strokes, [Stroke::default()]);
            let undone = changed.document.revert(&changed.inverse).expect("undo");
            assert_eq!(undone.document, before);
            assert_eq!(
                undone
                    .document
                    .revert(&undone.inverse)
                    .expect("redo")
                    .document,
                changed.document
            );
        }

        #[test]
        fn a_remote_reorder_does_not_apply_the_width_draft_to_a_different_outline() {
            use super::Command;
            let mut w = start();
            let other = Stroke {
                width: 9.,
                ..Stroke::default()
            };
            stack(&mut w, other.clone(), vec![outline()]);
            w.button("Толщина 2");
            w.chord(Key::A, Modifiers::COMMAND);
            w.draw(vec![Event::Text("7".into())]);
            stack(&mut w, outline(), vec![other.clone()]);
            w.press(Key::Enter);
            assert_eq!(shape(&w).additional_strokes, [other]);
            assert!(
                w.editor
                    .error
                    .as_deref()
                    .is_some_and(|message| message.contains("изменились"))
            );
            assert!(
                !w.commands
                    .try_iter()
                    .any(|command| matches!(command, Command::Write(_)))
            );
        }

        #[test]
        fn the_stack_header_fits_the_minimum_window_and_enforces_the_row_limit() {
            use eframe::egui::{self, pos2, vec2};
            let mut w = start();
            w.size = vec2(940., 640.);
            stack(&mut w, outline(), vec![outline()]);
            w.draw(vec![
                Event::PointerMoved(pos2(820., 550.)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -300.),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                },
            ]);
            for _ in 0..15 {
                w.draw(vec![]);
            }
            let nodes = super::inspect_frame(&mut w, vec![])
                .platform_output
                .accesskit_update
                .expect("inspector")
                .nodes;
            for label in [
                "Добавить обводку",
                "Опустить обводку 1",
                "Скрыть обводку 1",
                "Удалить обводку 1",
            ] {
                let b = nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(label))
                    .and_then(|(_, node)| node.bounds())
                    .unwrap_or_else(|| panic!("missing {label}"));
                assert!(
                    b.x0 >= 712. && b.x1 <= 940. && b.y0 >= 0. && b.y1 <= 640.,
                    "{label}: {b:?}"
                );
            }
            stack(&mut w, outline(), vec![outline(); Stroke::MAX_ADDITIONAL]);
            assert!(!w.controls.contains_key("Добавить обводку"));
            assert!(w.controls.contains_key("Удалить обводку 1"));
        }

        #[test]
        fn primitive_outlines_appear_only_on_painted_shapes_and_not_on_mask_operands() {
            use etch_core::document::{Bounds, Kind};
            let mut w = start();
            w.remote(&[etch_core::edit::Operation::Insert {
                parent: "sample".into(),
                index: None,
                layer: Layer::new(
                    "defs",
                    "Defs",
                    Kind::SvgDefinitions,
                    Bounds::new(0., 0., 1., 1.),
                    "#000000",
                )
                .into(),
            }]);
            let button = "Добавить обводку";
            w.editor.canvas.select("defs", false);
            w.draw(vec![]);
            assert!(!w.controls.contains_key(button));
            w.editor.canvas.selection = vec!["a".into(), "b".into()];
            w.draw(vec![]);
            w.chord(Key::M, Modifiers::COMMAND);
            w.commit();
            let mask = w.editor.canvas.selection[0].clone();
            assert!(!w.controls.contains_key(button));
            w.editor.canvas.select("b", false);
            w.draw(vec![]);
            assert!(w.controls.contains_key(button));
            w.editor.canvas.select("a", false);
            w.draw(vec![]);
            assert!(!w.controls.contains_key(button), "mask operand");
            w.editor.canvas.select("b", true);
            w.draw(vec![]);
            assert!(!w.controls.contains_key("Толщина"), "mixed mask operands");
            w.editor.canvas.select(&mask, false);
            w.draw(vec![]);
            w.chord(Key::M, Modifiers::COMMAND | Modifiers::SHIFT);
            w.commit();
            assert!(!w.controls.contains_key(button));
            w.chord(Key::U, Modifiers::COMMAND | Modifiers::ALT);
            w.commit();
            assert!(w.controls.contains_key(button));
            w.editor.go_to("posters");
            w.editor.canvas.select("headline", false);
            w.draw(vec![]);
            assert!(!w.controls.contains_key(button));
        }

        #[test]
        fn bad_lengths_and_access_loss_cancel_the_draft_without_a_write() {
            use super::{Actor, Command};
            let mut w = start();
            stack(&mut w, outline(), vec![outline()]);
            enter(&mut w, "Пробел 2", "0");
            assert!(w.editor.error.is_some());
            w.button("Толщина");
            w.chord(Key::A, Modifiers::COMMAND);
            w.draw(vec![Event::Text("10".into())]);
            w.updates
                .send(super::Event::Access(Actor::Viewer.into()))
                .expect("role");
            w.press(Key::Enter);
            assert!(!w.controls.contains_key("Добавить обводку"));
            assert!(
                !w.commands
                    .try_iter()
                    .any(|command| matches!(command, Command::Write(_)))
            );
            assert_eq!(shape(&w).stroke, outline());
            assert_eq!(shape(&w).additional_strokes, [outline()]);
        }

        #[test]
        fn the_second_rows_alignment_pattern_and_caps_belong_to_that_outline_only() {
            use etch_core::stroke::Cap;
            let mut w = start();
            w.size.y = 1700.;
            let path = serde_json::from_value(serde_json::json!({
                "op":"insert","parent":"board","layer":{"id":"wave","name":"Wave",
                    "kind":{"type":"path","path":{
                        "d":"M0 0 L40 0 L80 30", "view_box":{"x":0,"y":0,"width":80,"height":30}}},
                    "bounds":{"x":10,"y":40,"width":80,"height":30},"fill":"#4351FC",
                    "stroke":{"width":2}, "additional_strokes":[{"width":4}]}
            }))
            .expect("line");
            w.remote(&[path]);
            w.editor.canvas.select("wave", false);
            w.draw(vec![]);
            w.button("Начало линии 2");
            w.draw(vec![]);
            w.draw(vec![]);
            w.button("Круг");
            w.commit();
            w.button("Поменять концы 2");
            w.commit();
            w.button("Снаружи 2");
            w.commit();
            w.button("Точки 2");
            w.commit();
            let line = w.editor.view.state.document.layer("wave").expect("line");
            assert_eq!(
                line.stroke,
                Stroke {
                    width: 2.,
                    ..Stroke::default()
                }
            );
            let lower = &line.additional_strokes[0];
            assert_eq!(lower.caps(), [Cap::Butt, Cap::CircleMarker]);
            assert_eq!(lower.alignment, Alignment::Outer);
            assert_eq!(lower.pattern, Pattern::Dotted);
        }

        #[test]
        fn showing_a_zero_width_top_outline_leaves_the_lower_outline_in_place() {
            let mut w = start();
            stack(&mut w, Stroke::default(), vec![outline()]);
            w.button("Показать обводку 1");
            w.commit();
            assert!(shape(&w).stroke.visible());
            assert_eq!(shape(&w).additional_strokes, [outline()]);
        }

        fn bind_outline(w: &mut Window) {
            use etch_core::{
                edit::{Operation, Properties},
                tokens::{Binding, Slot, Token},
            };
            let mut library = w.editor.view.state.document.tokens.as_ref().clone();
            for (set, value) in library.sets.iter_mut().zip([7., 9.]) {
                set.tokens.insert("Линия".into(), Token::Number { value });
            }
            w.remote(&[
                Operation::SetTokens {
                    library: library.into(),
                },
                Operation::set(
                    "a".into(),
                    Properties {
                        stroke: Some(outline()),
                        additional_strokes: Some(vec![Stroke {
                            width: 2.,
                            ..Stroke::default()
                        }]),
                        bindings: Some(
                            [
                                (Slot::StrokeColor, Binding::Token("Акцент".into())),
                                (Slot::StrokeWidth, Binding::Token("Линия".into())),
                            ]
                            .into(),
                        ),
                        ..Properties::default()
                    },
                ),
            ]);
        }

        #[test]
        fn toggling_the_primary_outline_keeps_theme_links_and_editing_only_its_width_detaches_one()
        {
            use etch_core::{edit::Operation, tokens::Slot};
            let mut w = start();
            bind_outline(&mut w);
            let bindings = shape(&w).bindings.clone();
            w.button("Скрыть обводку 1");
            w.commit();
            assert_eq!(shape(&w).bindings, bindings);
            assert_eq!(
                shape(&w).stroke,
                Stroke {
                    hidden: true,
                    ..outline()
                }
            );
            w.remote(&[Operation::SetTheme {
                name: "Коралл".into(),
            }]);
            w.button("Показать обводку 1");
            w.commit();
            let shown = &w.editor.view.scenes[w.editor.page]
                .get("a")
                .expect("visible")
                .layer;
            assert_eq!(shown.stroke.color, "#FFB689");
            assert_eq!(shown.stroke.width.to_bits(), 9_f32.to_bits());
            enter(&mut w, "Толщина", "3");
            w.commit();
            assert_eq!(shape(&w).bindings.len(), 1);
            assert_eq!(
                shape(&w).bindings[&Slot::StrokeColor],
                bindings[&Slot::StrokeColor]
            );
            assert_eq!(shape(&w).stroke, outline());
        }

        #[test]
        fn adding_below_a_token_linked_outline_keeps_it_on_top_until_detached() {
            let mut w = start();
            w.size.y = 1820.;
            bind_outline(&mut w);
            let bindings = shape(&w).bindings.clone();
            let lower = shape(&w).additional_strokes[0].clone();
            w.button("Добавить обводку");
            w.commit();
            assert_eq!(shape(&w).bindings, bindings);
            assert_eq!(shape(&w).stroke, outline());
            assert_eq!(shape(&w).additional_strokes.len(), 2);
            assert_eq!(shape(&w).additional_strokes[1], lower);
            w.button("Поднять обводку 3");
            w.commit();
            assert_eq!(shape(&w).additional_strokes[0], lower);
            assert_eq!(shape(&w).bindings, bindings);
            assert!(!w.controls.contains_key("Опустить обводку 1"));
            assert!(!w.controls.contains_key("Поднять обводку 2"));
            w.button("Отвязать · Цвет обводки");
            w.commit();
            assert!(!w.controls.contains_key("Опустить обводку 1"));
            w.button("Отвязать · Толщина");
            w.commit();
            assert!(w.controls.contains_key("Опустить обводку 1"));
            w.button("Поднять обводку 2");
            w.commit();
            assert_eq!(shape(&w).stroke, lower);
            assert_eq!(
                shape(&w).additional_strokes[0].width.to_bits(),
                7_f32.to_bits()
            );
        }

        #[test]
        fn deleting_a_linked_row_does_not_transfer_tokens_to_an_identical_lower_outline() {
            use etch_core::edit::{Operation, Properties};
            let mut w = start();
            bind_outline(&mut w);
            let visible = w.editor.view.scenes[w.editor.page]
                .get("a")
                .expect("visible")
                .layer
                .stroke
                .clone();
            w.remote(&[Operation::set(
                "a".into(),
                Properties {
                    additional_strokes: Some(vec![visible.clone()]),
                    ..Properties::default()
                },
            )]);
            w.button("Удалить обводку 1 и её привязки");
            w.commit();
            assert_eq!(shape(&w).bindings.len(), 0);
            assert_eq!(shape(&w).stroke, visible);
            assert_eq!(shape(&w).additional_strokes, []);
        }

        #[test]
        fn first_outline_can_be_dashed_and_removed_without_a_phantom_row() {
            let mut w = start();
            w.button("Добавить обводку");
            w.commit();
            assert_eq!(shape(&w).stroke.alignment, Alignment::Inner);
            assert_eq!(shape(&w).stroke.width.to_bits(), 1_f32.to_bits());
            assert!(!w.controls.contains_key("Толщина 2"));
            w.button("Пунктир");
            w.commit();
            enter(&mut w, "Штрих", "2,5");
            w.commit();
            enter(&mut w, "Пробел", "7");
            w.commit();
            assert_eq!(
                shape(&w).stroke.pattern,
                Pattern::Dashed {
                    dash: Some(2.5),
                    gap: Some(7.)
                }
            );
            w.button("Удалить обводку 1");
            w.commit();
            assert_eq!(shape(&w).stroke, Stroke::default());
            assert!(!w.controls.contains_key("Толщина"));
            assert_eq!(w.editor.canvas.selection, ["a"]);
        }
    }

    #[test]
    fn editing_multiple_fills_reorders_the_whole_paint_and_keeps_the_layer_selected() {
        use eframe::egui::{Event, Key, Modifiers};
        let mut window = Window::new();
        window.size.y = 1440.;
        window.editor.go_to("sample");
        window.editor.canvas.select("a", false);
        window.draw(vec![]);
        let paint = |w: &Window| {
            w.editor
                .view
                .state
                .document
                .layer("a")
                .expect("shape")
                .primary_fill()
        };
        let lower = |w: &Window| {
            w.editor
                .view
                .state
                .document
                .layer("a")
                .expect("shape")
                .additional_fills
                .clone()
        };
        let initial = paint(&window);
        window.button("Добавить заливку");
        window.commit();
        assert_eq!(paint(&window).color, "#B1B2B5");
        assert_eq!(lower(&window), std::slice::from_ref(&initial));
        window.button("Заливка 2, %");
        window.chord(Key::A, Modifiers::COMMAND);
        window.draw(vec![Event::Text("27,5".into())]);
        window.press(Key::Enter);
        window.commit();
        assert_eq!(lower(&window)[0].opacity.to_bits(), 0.275_f32.to_bits());
        let next = paint(&window);
        window.button("Поднять заливку 2");
        window.commit();
        assert_eq!(paint(&window).color, initial.color);
        assert_eq!(paint(&window).opacity.to_bits(), 0.275_f32.to_bits());
        assert_eq!(lower(&window), std::slice::from_ref(&next));
        window.button("Опустить заливку 1");
        window.commit();
        assert_eq!(paint(&window), next);
        window.button("Удалить заливку 1");
        window.commit();
        assert_eq!(lower(&window), []);
        assert_eq!(paint(&window).color, initial.color);
        assert_eq!(paint(&window).opacity.to_bits(), 0.275_f32.to_bits());
        assert_eq!(window.editor.canvas.selection, ["a"]);
        assert_eq!(window.editor.view.state.revision, 5);
    }

    #[test]
    fn fast_pointer_batches_move_once_between_the_press_and_the_release_positions() {
        use eframe::egui::{Event, Modifiers, PointerButton, Pos2, vec2};
        for (split, motions) in [(false, true), (true, true), (false, false)] {
            let mut w = Window::new();
            w.editor.go_to("sample");
            w.editor.canvas.select("a", false);
            w.draw(vec![]);
            let view = w.editor.viewport.expect("visible");
            let shape = &w.editor.view.scenes[w.editor.page]
                .get("a")
                .expect("visible rectangle")
                .bounds;
            let start = w.editor.canvas.screen(view, *shape).center();
            let end = start + vec2(40., 40.) * w.editor.canvas.camera.zoom;
            let event = |pos: Pos2, pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            let mut events = vec![Event::PointerMoved(start), event(start, true)];
            if motions {
                events.push(Event::PointerMoved(end));
            }
            if split {
                w.draw(std::mem::take(&mut events));
            }
            events.push(event(end, false));
            events.push(Event::PointerMoved(end + vec2(45., 50.)));
            w.draw(events);
            for _ in 0..3 {
                w.draw(vec![]);
            }
            w.commit();
            let actual = &w
                .editor
                .view
                .state
                .document
                .layer("a")
                .expect("moved")
                .bounds;
            assert!(
                (actual.x - 120.).abs() < 0.01 && (actual.y - 130.).abs() < 0.01,
                "{actual:?}, split {split}, motion {motions}"
            );
            assert_eq!(w.editor.canvas.selection, ["a"]);
            assert_eq!(w.editor.view.state.revision, 1);
        }
    }

    #[test]
    fn a_tap_delivered_in_one_frame_selects_a_shape_without_a_write() {
        use eframe::egui::{Event, Modifiers, PointerButton};
        let mut w = Window::new();
        w.editor.go_to("sample");
        w.draw(vec![]);
        let view = w.editor.viewport.expect("visible");
        let shape = w.editor.view.scenes[w.editor.page]
            .get("a")
            .expect("rectangle")
            .bounds;
        let pos = w.editor.canvas.screen(view, shape).center();
        let event = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        w.draw(vec![Event::PointerMoved(pos), event(true), event(false)]);
        w.draw(vec![]);
        w.draw(vec![]);
        assert_eq!(w.editor.canvas.selection, ["a"]);
        assert!(w.editor.pending.is_none());
        assert_eq!(w.editor.view.state.revision, 0);
    }

    #[test]
    fn both_building_a_union_and_converting_a_group_take_every_paint_from_the_front() {
        use etch_core::edit::Operation;
        for group_first in [true, false] {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.remote(&[serde_json::from_value::<Operation>(serde_json::json!({
                "op":"set", "id":"b", "fields":{
                    "additional_fills":[{"color":"#887766","opacity":0.5}],
                    "stroke":{"color":"#AA0000","width":2},
                    "additional_strokes":[{"color":"#3344AA","width":8}]
                }
            }))
            .expect("front style")]);
            window.editor.canvas.selection = vec!["b".into(), "a".into()];
            window.draw(vec![]);
            if group_first {
                window.chord(egui::Key::G, egui::Modifiers::COMMAND);
                window.commit();
            }
            window.chord(
                egui::Key::U,
                egui::Modifiers::COMMAND | egui::Modifiers::ALT,
            );
            window.commit();
            let document = &window.editor.view.state.document;
            let union = document
                .layer(&window.editor.canvas.selection[0])
                .expect("union");
            let front = document.layer("b").expect("front");
            assert_eq!(
                union.combination,
                etch_core::combination::Combination::Union
            );
            assert_eq!(union.additional_fills, front.additional_fills);
            assert_eq!(union.additional_strokes, front.additional_strokes);
        }
    }

    #[test]
    fn fast_ctrl_enter_submits_the_comment_even_when_control_is_already_released() {
        let mut window = Window::new();
        window.button("Комментарии  C");
        window.click(432., 337.);
        window.draw(vec![egui::Event::Text("Нужна подпись".into())]);
        let key = |pressed| egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: Some(egui::Key::Enter),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND | egui::Modifiers::CTRL,
        };
        window.draw(vec![
            egui::Event::ModifiersChanged(egui::Modifiers::COMMAND | egui::Modifiers::CTRL),
            key(true),
            key(false),
            egui::Event::ModifiersChanged(egui::Modifiers::NONE),
        ]);
        let messages: Vec<_> = window
            .commands
            .try_iter()
            .filter_map(|command| {
                if let Command::Write(Write {
                    action: Action::Comment { text, .. },
                    ..
                }) = command
                {
                    Some(text)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(messages, ["Нужна подпись"]);
    }

    #[test]
    fn comment_keeps_focus_and_content_across_remote_edits_and_page_changes() {
        let mut window = Window::new();
        window.button("Комментарии  C");
        window.click(432., 337.);
        assert!(
            window.ctx.egui_wants_keyboard_input(),
            "new comment receives text"
        );
        window.draw(vec![egui::Event::Text("Сместить ".into())]);
        let mut state = (*window.editor.view.state).clone();
        state.document.name = "Афиша 2".into();
        state.sequence += 1;
        state.revision += 1;
        window
            .updates
            .send(Event::Updated(Arc::new(
                View::build(Arc::new(state), None).expect("view"),
            )))
            .expect("connected");
        window.draw(vec![egui::Event::Text("на 24".into())]);
        window.click(90., 184.);
        window.click(90., 152.);
        window.draw(vec![egui::Event::Text(" вправо".into())]);
        assert!(
            window.ctx.egui_wants_keyboard_input(),
            "returning restores focus"
        );
        window.draw(vec![
            egui::Event::ModifiersChanged(egui::Modifiers::COMMAND),
            egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
        ]);
        let action = window.commands.try_iter().find_map(|command| {
            if let Command::Write(w) = command {
                Some(w.action)
            } else {
                None
            }
        });
        let Some(Action::Comment { text, .. }) = action else {
            panic!("no comment submitted after returning to the page");
        };
        assert_eq!(text, "Сместить на 24 вправо");
    }

    #[test]
    fn editing_layer_effects_updates_the_canvas_and_preserves_hidden_values() {
        let mut window = Window::new();
        window.editor.go_to("sample");
        window.editor.canvas.select("a", false);
        window.draw(vec![]);
        window.button("+ Тень");
        window.commit();
        let layer = |window: &Window| {
            window
                .editor
                .view
                .state
                .document
                .layer("a")
                .expect("edited layer")
                .effects
                .clone()
        };
        assert_eq!(
            layer(&window).shadows,
            [etch_core::effects::Shadow::default()]
        );
        window.button("Внутри");
        window.commit();
        assert_eq!(
            layer(&window).shadows[0].style,
            etch_core::effects::Style::Inner
        );
        window.button("Скрыть тень");
        window.commit();
        assert!(layer(&window).shadows[0].hidden);
        window.button("+ Размытие");
        window.commit();
        assert_eq!(
            layer(&window).blur,
            Some(etch_core::effects::Blur::default())
        );
        window.button("Убрать размытие");
        window.commit();
        assert_eq!(layer(&window).blur, None);
        window.button("Убрать тень");
        window.commit();
        assert!(layer(&window).is_empty());
    }

    #[test]
    fn export_shortcut_previews_selected_layers_and_escape_keeps_the_selection() {
        let mut window = Window::new();
        window.click(90., 184.);
        window.editor.canvas.select("a", false);
        window.editor.canvas.select("b", true);
        window.chord(
            egui::Key::E,
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        );
        window.draw(vec![]);
        assert!(window.controls.contains_key("Отдельные файлы в ZIP"));
        assert!(
            window.ctx.egui_wants_keyboard_input(),
            "enter a path immediately"
        );
        let missing = std::env::temp_dir()
            .join(etch_core::document::new_id())
            .join("selection.zip");
        window.draw(vec![egui::Event::Text(
            missing.to_string_lossy().into_owned(),
        )]);
        window.button("WEBP");
        assert!(window.controls.contains_key("Без потерь"));
        window.button("Одно изображение");
        window.button("2×");
        assert!(window.controls.contains_key("Сохранить · 960 × 360 px"));
        window.button("Сохранить · 960 × 360 px");
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while !window.controls.contains_key("Повторить · 960 × 360 px") {
            assert!(
                std::time::Instant::now() < until,
                "missing folder should keep the export settings"
            );
            window.draw(vec![]);
        }
        assert!(window.controls.contains_key("Без потерь"));
        window.press(egui::Key::Escape);
        assert!(!window.controls.contains_key("Отдельные файлы в ZIP"));
        assert_eq!(window.editor.canvas.selection, ["a", "b"]);
        assert!(
            window
                .commands
                .try_iter()
                .all(|cmd| !matches!(cmd, Command::Write(_)))
        );
    }

    #[test]
    fn switching_pages_fits_the_new_board_and_preserves_a_known_camera() {
        let mut window = Window::new();
        let initial = window.editor.canvas.camera;
        window.click(90., 184.);
        let selection = window
            .commands
            .try_iter()
            .filter_map(|command| {
                if let Command::Select(s) = command {
                    Some(s)
                } else {
                    None
                }
            })
            .last()
            .expect("selected page");
        assert_eq!(selection.page, "sample");
        let editor = &window.editor;
        let area = editor.viewport.expect("visible");
        let board = editor.view.scenes[editor.page].get("board").expect("board");
        let visible = editor.canvas.screen(area, board.bounds);
        assert!(area.contains_rect(visible));
        assert!((visible.center().x - area.center().x).abs() < 0.1);
        window.click(90., 152.);
        assert_eq!(window.editor.canvas.camera, initial);
    }

    fn preview(operations: serde_json::Value) -> Window {
        let mut window = Window::new();
        let edits = serde_json::from_value::<Vec<etch_core::edit::Operation>>(operations)
            .expect("prototype changes");
        window.remote(&edits);
        window.click(1571., 23.);
        window.draw(vec![]);
        window
    }

    fn preview_click(window: &mut Window, pos: egui::Pos2) -> f64 {
        let time = window.ctx.input(|input| input.time) + 0.01;
        for pressed in [true, false] {
            window.draw_at(
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                Some(time),
            );
        }
        time
    }

    fn preview_boards(window: &mut Window, time: f64) -> Vec<egui::epaint::RectShape> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1600., 1000.))),
            time: Some(time),
            ..RawInput::default()
        };
        let mut output = window.ctx.run_ui(input, |ui| window.editor.workspace(ui));
        output.textures_delta.clear();
        output
            .shapes
            .into_iter()
            .filter_map(|shape| {
                if let egui::Shape::Rect(rect) = shape.shape
                    && rect.rect.width() >= 350.
                    && rect.rect.width() < 1000.
                    && rect.rect.height() >= 350.
                {
                    return Some(rect);
                }
                None
            })
            .collect()
    }

    #[test]
    fn push_moves_both_boards_by_elapsed_time_and_finishes_at_the_destination() {
        let mut window = preview(serde_json::json!([
            {"op":"set","id":"cover","fields":{"click":{"action":"navigate","target":"event",
                "animation":{"duration_ms":400,"effect":{"type":"push","direction":"left"}}}}}
        ]));
        let start = preview_click(&mut window, pos2(800., 382.));
        let frame = preview_boards(&mut window, start + 0.1);
        assert_eq!(frame.len(), 2);
        assert!((frame[0].rect.left() - 530.).abs() < 0.1);
        assert!((frame[1].rect.left() - 890.).abs() < 0.1);
        let frame = preview_boards(&mut window, start + 0.4);
        assert_eq!(frame.len(), 1);
        assert!((frame[0].rect.left() - 620.).abs() < 0.1);
        assert_eq!(frame[0].fill, egui::Color32::from_rgb(20, 20, 22));
        window.press(egui::Key::Backspace);
        assert_eq!(
            window.editor.player.as_ref().expect("back").screen,
            "listing"
        );
    }

    #[test]
    fn slide_out_uses_the_easing_curve_and_offsets_the_board_underneath() {
        let mut window = preview(serde_json::json!([
            {"op":"set","id":"cover","fields":{"click":{"action":"navigate","target":"event",
                "animation":{"duration_ms":400,"easing":"ease_in","effect":{
                    "type":"slide","direction":"up","way":"out","offset_effect":true
                }}}}}
        ]));
        let start = preview_click(&mut window, pos2(800., 382.));
        let frame = preview_boards(&mut window, start + 0.2);
        assert_eq!(frame.len(), 2);
        // CSS ease-in at half time is 31.54% through the motion.
        assert!((frame[0].rect.top() - 268.95).abs() < 0.2, "{frame:?}");
        assert!((79..=81).contains(&frame[0].fill.a()));
        assert!((frame[1].rect.top() + 51.27).abs() < 0.2, "{frame:?}");
        assert_eq!(frame[1].fill.a(), 255);
    }

    #[test]
    fn dissolve_fades_in_before_the_source_fades_and_ignores_clicks_in_motion() {
        let mut window = preview(serde_json::json!([
            {"op":"set","id":"cover","fields":{"click":{"action":"navigate","target":"event",
                "animation":{"duration_ms":800,"effect":{"type":"dissolve"}}}}}
        ]));
        let start = preview_click(&mut window, pos2(800., 382.));
        let frame = preview_boards(&mut window, start + 0.2);
        assert_eq!(frame.len(), 2);
        assert_eq!(frame[0].fill.a(), 255);
        assert!((127..=128).contains(&frame[1].fill.a()));
        preview_click(&mut window, pos2(656., 210.));
        let frame = preview_boards(&mut window, start + 0.4);
        assert_eq!(frame.len(), 2);
        assert!((127..=128).contains(&frame[0].fill.a()));
        assert_eq!(frame[1].fill.a(), 255);
        assert_eq!(window.editor.player.as_ref().expect("next").screen, "event");
    }

    #[test]
    fn editing_a_transition_from_the_prototype_panel_preserves_its_link() {
        let mut window = Window::new();
        window.editor.canvas.select("cover", false);
        window.draw(vec![]);
        window.button("ПРОТОТИП");
        window.button("Вытеснение");
        window.commit();
        window.button("Влево");
        window.commit();
        window.button("Сохранить прокрутку");
        window.commit();
        let link = |w: &Window| {
            serde_json::to_value(
                &w.editor
                    .view
                    .state
                    .document
                    .layer("cover")
                    .expect("cover")
                    .click,
            )
            .expect("click")
        };
        assert_eq!(
            link(&window),
            serde_json::json!({
                "action":"navigate","target":"event","preserve_scroll":true,
                "animation":{"duration_ms":300,"easing":"linear","effect":{"type":"push","direction":"left"}}
            })
        );
        window.button("Без анимации");
        window.commit();
        assert_eq!(
            link(&window),
            serde_json::json!({
                "action":"navigate","target":"event","preserve_scroll":true
            })
        );
    }

    #[test]
    fn overlay_timers_restart_on_each_open_even_after_a_long_visit() {
        let mut window = preview(serde_json::json!([
            {"op":"set","id":"cover","fields":{"click":{
                "action":"open_overlay","target":"board","page":"sample"
            }}},
            {"op":"set","id":"board","fields":{"interactions":[
                {"event":"after_delay","delay_ms":250,"action":{"action":"close_overlay"}}
            ]}}
        ]));
        window.draw_at(vec![], Some(5.));
        for _ in 0..2 {
            let start = preview_click(&mut window, pos2(800., 382.));
            window.draw_at(vec![], Some(start + 0.1));
            assert_eq!(preview_boards(&mut window, start + 0.24).len(), 2);
            window.draw_at(vec![], Some(start + 0.26));
            assert_eq!(preview_boards(&mut window, start + 0.27).len(), 1);
        }
    }

    #[test]
    fn closing_a_stacked_overlay_reveals_the_previous_one_and_prevents_click_through() {
        let mut window = preview(serde_json::json!([
            {"op":"set","id":"cover","fields":{"click":{
                "action":"open_overlay","target":"board","page":"sample","background":false
            }}},
            {"op":"set","id":"a","fields":{"click":{
                "action":"open_overlay","target":"event","page":"posters"
            }}},
            {"op":"set","id":"buy","fields":{"click":{"action":"close_overlay"}}},
            {"op":"set","id":"listing","fields":{"click":{"action":"navigate","target":"event"}}}
        ]));
        preview_click(&mut window, pos2(800., 382.));
        let entered = preview_click(&mut window, pos2(660., 500.));
        assert_eq!(preview_boards(&mut window, entered + 0.1).len(), 3);
        let closed = preview_click(&mut window, pos2(800., 826.));
        assert_eq!(preview_boards(&mut window, closed + 0.1).len(), 2);
        preview_click(&mut window, pos2(805., 526.));
        let outside = preview_click(&mut window, pos2(800., 750.));
        assert_eq!(preview_boards(&mut window, outside + 0.1).len(), 1);
        assert_eq!(
            window.editor.player.as_ref().expect("still open").screen,
            "listing"
        );
    }

    #[test]
    fn overlay_toggle_reverses_the_slide_and_explicit_close_can_dissolve() {
        let mut window = preview(serde_json::json!([
            {"op":"set","id":"logo","fields":{"click":{
                "action":"open_overlay","target":"board","page":"sample","background":false,
                "close_outside":false,"toggle":true,"animation":{
                    "duration_ms":400,"effect":{"type":"slide","direction":"up"}
                }
            }}},
            {"op":"set","id":"a","fields":{"click":{"action":"close_overlay",
                "animation":{"duration_ms":100,"effect":{"type":"dissolve"}}
            }}}
        ]));
        let button = pos2(649., 204.);
        let start = preview_click(&mut window, button);
        let half = preview_boards(&mut window, start + 0.2);
        assert_eq!(half.len(), 2);
        assert!((half[1].rect.top() - 613.).abs() < 0.1);
        assert_eq!(preview_boards(&mut window, start + 0.4)[1].rect.top(), 346.);
        let close = preview_click(&mut window, button);
        let exiting = preview_boards(&mut window, close + 0.2);
        assert_eq!(exiting[1].rect, half[1].rect);
        assert_eq!(preview_boards(&mut window, close + 0.4).len(), 1);
        let again = preview_click(&mut window, button);
        window.draw_at(vec![], Some(again + 0.45));
        let fade = preview_click(&mut window, pos2(660., 500.));
        assert!((127..=128).contains(&preview_boards(&mut window, fade + 0.05)[1].fill.a()));
        assert_eq!(preview_boards(&mut window, fade + 0.10).len(), 1);
    }

    #[test]
    fn switching_starting_flows_in_the_viewer_clears_the_previous_back_stack() {
        let mut window = preview(serde_json::json!([
            {"op":"set_flows","page":"posters","flows":[
                {"id":"one","name":"Начало","start":"listing"},
                {"id":"two","name":"Постер","start":"cover"}
            ]}
        ]));
        let current = |w: &Window| w.editor.player.as_ref().expect("viewer").screen.clone();
        assert_eq!(current(&window), "listing");
        window.click(800., 382.);
        assert_eq!(current(&window), "event");
        window.click(194., 25.);
        window.button("Постер");
        assert_eq!(current(&window), "cover");
        window.press(egui::Key::Backspace);
        assert_eq!(current(&window), "cover");
        window.click(194., 25.);
        window.button("Начало");
        assert_eq!(current(&window), "listing");
        assert!(
            window
                .commands
                .try_iter()
                .all(|c| !matches!(c, Command::Write(_)))
        );
    }

    fn scroll_at(window: &mut Window, pointer: egui::Pos2, delta: f32) {
        let wheel = |phase| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., delta),
            phase,
            source: egui::MouseWheelSource::Trackpad,
            modifiers: egui::Modifiers::NONE,
        };
        window.draw(vec![
            egui::Event::PointerMoved(pointer),
            wheel(egui::TouchPhase::Start),
            wheel(egui::TouchPhase::Move),
        ]);
        window.draw(vec![wheel(egui::TouchPhase::End)]);
    }

    mod web_links {
        use super::{Actor, Command, Event, Window, copied, inspect_frame, preview};
        use eframe::egui::{self, Key, Modifiers, pos2, vec2};
        use serde_json::json;

        const URL: &str = "https://example.org/maps?q=North%20gate&name=Афиша#where";
        const COPY: &str = "Скопировать адрес";
        const DISMISS: &str = "Закрыть ссылку";

        fn linked(url: &str) -> Window {
            preview(
                json!([{"op":"set","id":"cover","fields":{"click":{"action":"open_url","url":url}}}]),
            )
        }

        fn click_link(window: &mut Window) {
            let pos = pos2(800., 382.);
            for pressed in [true, false] {
                let output = inspect_frame(
                    window,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                );
                assert_eq!(
                    output.platform_output.commands.len(),
                    0,
                    "no navigation or automatic copy"
                );
            }
            window.draw(Vec::new());
            window.draw(Vec::new());
        }

        #[test]
        fn links_only_preview_plain_text_and_copy_it_on_explicit_request() {
            let mut window = linked(URL);
            click_link(&mut window);
            assert!(window.controls.contains_key(DISMISS));
            assert_eq!(copied(&mut window, COPY), URL);
            window.press(Key::Escape);
            assert!(!window.controls.contains_key(DISMISS));
            assert_eq!(
                window.editor.player.as_ref().expect("viewer").screen,
                "listing"
            );
            click_link(&mut window);
            window.button(DISMISS);
            assert!(!window.controls.contains_key(DISMISS));
            assert!(
                window
                    .commands
                    .try_iter()
                    .all(|cmd| !matches!(cmd, Command::Write(_)))
            );
        }

        #[test]
        fn address_preview_pauses_navigation_and_an_automatic_link_fires_only_once() {
            let mut window = preview(json!([
                {"op":"set","id":"listing","fields":{"interactions":[{"event":"after_delay","delay_ms":1000,
                    "action":{"action":"navigate","target":"event"}}]}},
                {"op":"set","id":"cover","fields":{"interactions":[{"event":"after_delay","delay_ms":300,
                    "action":{"action":"open_url","url":URL}}]}}
            ]));
            let start = window.ctx.input(|input| input.time);
            window.draw_at(vec![], Some(start + 0.31));
            window.draw_at(vec![], Some(start + 0.32));
            window.draw_at(vec![], Some(start + 0.33));
            assert!(window.controls.contains_key(DISMISS));
            window.draw_at(vec![], Some(start + 60.));
            assert!(window.controls.contains_key(DISMISS));
            window.press(Key::ArrowRight);
            assert_eq!(
                window.editor.player.as_ref().expect("viewer").screen,
                "listing"
            );
            window.press(Key::Escape);
            let resume = window.ctx.input(|input| input.time);
            window.draw_at(vec![], Some(resume + 0.4));
            assert!(!window.controls.contains_key(DISMISS));
            assert_eq!(
                window.editor.player.as_ref().expect("viewer").screen,
                "listing"
            );
            window.draw_at(vec![], Some(resume + 0.8));
            assert_eq!(
                window.editor.player.as_ref().expect("viewer").screen,
                "event"
            );
        }

        #[test]
        fn a_spectator_sees_the_address_but_cannot_copy_it_or_exit_the_viewer() {
            let mut window = linked(URL);
            window
                .updates
                .send(Event::Access(Actor::Spectator.into()))
                .expect("restrict");
            window.draw(Vec::new());
            click_link(&mut window);
            assert!(window.controls.contains_key(DISMISS));
            assert!(!window.controls.contains_key(COPY));
            let out = inspect_frame(&mut window, vec![egui::Event::Copy]);
            assert_eq!(out.platform_output.commands.len(), 0);
            assert!(out.shapes.iter().any(
                |entry| matches!(&entry.shape,egui::Shape::Text(text) if text.galley.text()==URL)
            ));
            window.press(Key::Escape);
            window.press(Key::Escape);
            assert_eq!(
                window.editor.player.as_ref().expect("viewer").screen,
                "listing"
            );
        }

        #[test]
        fn a_long_unbroken_address_never_pushes_the_copy_or_close_button_out_of_a_small_window() {
            let url = format!("https://example.org/{}", "a".repeat(4076));
            let mut window = linked(&url);
            click_link(&mut window);
            let area = egui::Rect::from_min_size(pos2(0., 0.), vec2(940., 640.));
            for _ in 0..3 {
                drop(window.ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(area),
                        ..egui::RawInput::default()
                    },
                    |ui| window.editor.workspace(ui),
                ));
            }
            let out = window.ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(area),
                    ..egui::RawInput::default()
                },
                |ui| window.editor.workspace(ui),
            );
            let nodes = out.platform_output.accesskit_update.expect("window").nodes;
            for label in [COPY, DISMISS] {
                let button = nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(label))
                    .expect("button")
                    .1
                    .bounds()
                    .expect("bounds");
                assert!(
                    button.x0 >= 0. && button.y0 >= 0. && button.x1 <= 940. && button.y1 <= 640.,
                    "{button:?}"
                );
            }
            window.draw(Vec::new());
            window.draw(Vec::new());
            assert_eq!(copied(&mut window, COPY), url);
        }

        #[test]
        fn prototype_panel_validates_a_link_before_replacing_a_working_action() {
            let mut window = Window::new();
            window.editor.canvas.select("cover", false);
            window.draw(Vec::new());
            window.button("ПРОТОТИП");
            assert!(window.controls.contains_key("Ссылка HTTP(S)"));
            window.button("Ссылка HTTP(S)");
            let opened = window.ctx.input(|input| input.time);
            window.draw_at(Vec::new(), Some(opened + 0.3));
            window.draw(Vec::new());
            let edit = |window: &mut Window, text: &str| {
                assert!(
                    window.controls.contains_key("Адрес ссылки"),
                    "URL input for {text}, selection {:?}",
                    window.editor.canvas.selection
                );
                window.button("Адрес ссылки");
                assert!(
                    window.ctx.egui_wants_keyboard_input(),
                    "focused address for {text}"
                );
                window.chord(Key::A, Modifiers::COMMAND);
                window.draw(vec![egui::Event::Text(text.into())]);
                window.press(Key::Enter);
            };
            edit(&mut window, "file:///no");
            assert!(
                window
                    .commands
                    .try_iter()
                    .all(|cmd| !matches!(cmd, Command::Write(_)))
            );
            assert_eq!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer("cover")
                    .expect("link")
                    .click
                    .target(),
                Some("event")
            );
            edit(&mut window, URL);
            window.commit();
            let action = serde_json::to_value(
                &window
                    .editor
                    .view
                    .state
                    .document
                    .layer("cover")
                    .expect("link")
                    .click,
            )
            .expect("json");
            assert_eq!(action, json!({"action":"open_url","url":URL}));
            assert!(!window.controls.contains_key("Вытеснение"));
        }
    }

    mod viewer_picking {
        use super::{Window, preview};
        use eframe::egui::{self, pos2};
        use serde_json::{Value, json};

        fn shown(window: &Window) -> &str {
            &window.editor.player.as_ref().expect("viewer").screen
        }

        fn nested(mut parent: Value, mut child: Value) -> Window {
            child["id"] = json!("control");
            child["name"] = json!("Control");
            child["kind"] = json!({"type":"rectangle"});
            child["bounds"] = json!({"x":0,"y":0,"width":140,"height":100});
            child["fill"] = json!("#B31F3A");
            parent["id"] = json!("card");
            parent["name"] = json!("Card");
            parent["kind"] = json!({"type":"board","children":[child]});
            parent["bounds"] = json!({"x":100,"y":400,"width":140,"height":100});
            parent["fill"] = json!("#4428AB");
            preview(json!([{"op":"insert","parent":"listing","layer":parent}]))
        }

        fn link() -> Value {
            json!({"click":{"action":"navigate","target":"board","page":"sample"}})
        }

        #[test]
        fn the_inspector_selects_the_rendered_border_instead_of_the_underlying_child() {
            let mut window = nested(json!({"stroke":{"width":12,"alignment":"inner"}}), link());
            window.press(egui::Key::G);
            window.press(egui::Key::I);
            // The inspector takes the rightmost 318 px. The 360 px page stays centered.
            window.click(566., 625.);
            assert!(super::copied(&mut window, "Скопировать CSS").contains("background: #4428AB;"));
            window.click(598., 625.);
            assert!(super::copied(&mut window, "Скопировать CSS").contains("background: #B31F3A;"));
            assert_eq!(shown(&window), "listing");
        }

        #[test]
        fn a_fixed_frame_keeps_its_interactive_border_above_scrolling_content() {
            let mut window = nested(
                json!({
                    "stroke":{"width":12,"alignment":"inner"},"fixed_scroll":true,
                    "click":{"action":"navigate","target":"event"}
                }),
                link(),
            );
            window.remote(&[serde_json::from_value(
                json!({"op":"set","id":"listing","fields":{"height":1500}}),
            )
            .expect("tall screen")]);
            super::scroll_at(&mut window, pos2(800., 380.), -180.);
            window.click(724., 490.);
            assert_eq!(shown(&window), "event");
        }

        #[test]
        fn empty_corners_and_hidden_strokes_of_a_board_do_not_cover_other_links() {
            for (x, y, screen) in [
                (701., 335., "event"),
                (710., 370., "board"),
                (728., 374., "event"),
            ] {
                let mut window = preview(json!([{"op":"insert","parent":"listing","layer":{
                    "id":"surface","name":"Hit target","kind":{"type":"board","children":[]},
                    "bounds":{"x":80,"y":160,"width":200,"height":100},"fill":"#ffffff","fill_opacity":0,
                    "radii":[30,0,0,0],"stroke":{"width":80,"hidden":true},
                    "additional_strokes":[{"width":16,"alignment":"inner"}],
                    "click":{"action":"navigate","target":"board","page":"sample"}
                }}]));
                window.click(x, y);
                assert_eq!(shown(&window), screen, "{x} {y}");
            }
        }

        #[test]
        fn a_temporarily_closed_overlay_returns_when_the_pointer_leaves_its_unfilled_frame_edge() {
            let mut window = preview(json!([
                {"op":"set","id":"cover","fields":{"click":{"action":"open_overlay","target":"board","page":"sample","close_outside":false}}},
                {"op":"insert","parent":"board","layer":{
                    "id":"surface","name":"Hit target","kind":{"type":"board","children":[]},
                    "bounds":{"x":100,"y":80,"width":120,"height":100},"fill":"#ffffff","fill_opacity":0,
                    "stroke":{"width":8,"alignment":"inner"},
                    "interactions":[{"event":"mouse_over","action":{"action":"close_overlay","target":"board"}}]
                }}
            ]));
            let count = |w: &mut Window| {
                let stamp = w.ctx.input(|input| input.time) + 0.01;
                super::preview_boards(w, stamp).len()
            };
            window.click(800., 382.);
            assert_eq!(count(&mut window), 2);
            window.draw(vec![egui::Event::PointerMoved(pos2(584., 476.))]);
            assert_eq!(count(&mut window), 1);
            window.draw(vec![egui::Event::PointerMoved(pos2(585., 480.))]);
            assert_eq!(count(&mut window), 1);
            window.draw(vec![egui::Event::PointerMoved(pos2(640., 476.))]);
            assert_eq!(count(&mut window), 2);
        }

        #[test]
        fn a_hidden_group_trigger_keeps_its_painted_children_but_releases_the_gap_between_them() {
            let mut window = preview(json!([
                {"op":"set","id":"cover","fields":{"click":{"action":"open_overlay","target":"board","page":"sample","close_outside":false}}},
                {"op":"insert","parent":"board","layer":{
                    "id":"surface","name":"Hit target","kind":{"type":"group","children":[
                        {"id":"left","name":"One","kind":{"type":"rectangle"},"bounds":{"x":0,"y":0,"width":30,"height":100},"fill":"#225522"},
                        {"id":"right","name":"Two","kind":{"type":"rectangle"},"bounds":{"x":90,"y":0,"width":30,"height":100},"fill":"#225522"}
                    ]},
                    "bounds":{"x":100,"y":80,"width":120,"height":100},"fill":"#ffffff",
                    "interactions":[{"event":"mouse_over","action":{"action":"close_overlay","target":"board"}}]
                }}
            ]));
            window.click(800., 382.);
            for (x, count) in [(589., 1), (693., 1), (641., 2)] {
                window.draw(vec![egui::Event::PointerMoved(pos2(x, 470.))]);
                let stamp = window.ctx.input(|input| input.time) + 0.01;
                assert_eq!(
                    super::preview_boards(&mut window, stamp).len(),
                    count,
                    "{x}"
                );
            }
        }

        #[test]
        fn only_a_painted_board_border_wins_over_the_button_underneath() {
            for (x, y, screen) in [
                (723., 625., "event"),
                (737., 625., "board"),
                (790., 625., "board"),
            ] {
                let mut window = nested(
                    json!({
                        "stroke":{"width":60,"hidden":true},
                        "additional_strokes":[{"width":48,"opacity":0},{"width":12,"alignment":"inner"}],
                        "click":{"action":"navigate","target":"event"}
                    }),
                    link(),
                );
                window.click(x, y);
                assert_eq!(shown(&window), screen, "{x} {y}");
            }
        }

        #[test]
        fn a_passive_frame_intercepts_child_actions_only_on_its_actual_dashes() {
            let mut window = nested(
                json!({
                    "stroke":{"width":8,"alignment":"center","pattern":{"type":"dashed","dash":20,"gap":20}}
                }),
                link(),
            );
            window.click(730., 574.);
            assert_eq!(shown(&window), "listing");
            window.click(750., 574.);
            assert_eq!(shown(&window), "board");
        }

        #[test]
        fn mouse_enter_and_press_respect_the_displayed_frame_order() {
            for event in ["mouse_enter", "mouse_press"] {
                let mut window = nested(
                    json!({
                        "stroke":{"width":8,"alignment":"inner"},
                        "interactions":[{"event":event,"action":{"action":"navigate","target":"event"}}]
                    }),
                    json!({"interactions":[{"event":event,"action":{"action":"navigate","target":"board","page":"sample"}}]}),
                );
                let pos = pos2(725., 625.);
                if event == "mouse_enter" {
                    window.draw(vec![egui::Event::PointerMoved(pos)]);
                } else {
                    window.click(pos.x, pos.y);
                }
                assert_eq!(shown(&window), "event", "{event}");
            }
        }

        #[test]
        fn an_absent_fill_passes_through_but_a_zero_opacity_layer_remains_a_hotspot() {
            for (fill, opacity, target) in [(0., 1., "event"), (1., 0., "board")] {
                let mut window = preview(json!([{"op":"insert","parent":"listing","layer":{
                    "id":"surface","name":"Hit target","kind":{"type":"rectangle"},
                    "bounds":{"x":80,"y":160,"width":200,"height":100},"fill":"#ffffff","fill_opacity":fill,
                    "opacity":opacity,"click":{"action":"navigate","target":"board","page":"sample"}
                }}]));
                window.click(800., 382.);
                assert_eq!(shown(&window), target, "fill {fill} opacity {opacity}");
            }
        }

        #[test]
        fn an_unfilled_board_receives_clicks_on_its_painted_descendants_only() {
            for (opacity, target) in [(0., "listing"), (1., "event")] {
                let mut window = nested(
                    json!({"fill_opacity":0,"click":{"action":"navigate","target":"event"}}),
                    json!({"fill_opacity":opacity}),
                );
                window.click(790., 625.);
                assert_eq!(shown(&window), target);
            }
        }
    }

    mod fixed_scrolling {
        use super::{Command, Window, inspect_frame, preview, scroll_at};
        use eframe::egui::{self, Key, Rect, pos2, vec2};
        use etch_core::edit::Operation;
        use serde_json::json;

        fn long_screen() -> Window {
            preview(json!([
                {"op":"set","id":"listing","fields":{"height":1500}},
                {"op":"insert","parent":"listing","layer":{
                    "id":"navigation","name":"Navigation","kind":{"type":"group","children":[
                        {"id":"pinned","name":"Pinned","kind":{"type":"rectangle"},"bounds":{"x":0,"y":0,"width":360,"height":76},"fill":"#814346"},
                        {"id":"header-action","name":"Action","kind":{"type":"rectangle"},"bounds":{"x":55,"y":12,"width":80,"height":40},"fill":"#945515",
                            "click":{"action":"navigate","target":"event"}}
                    ]},"bounds":{"x":0,"y":0,"width":360,"height":76},"fill":"#FFFFFF","fixed_scroll":true
                }},
                {"op":"insert","parent":"listing","layer":{
                    "id":"footer","name":"Footer","kind":{"type":"rectangle"},"bounds":{"x":0,"y":1424,"width":360,"height":60},
                    "fill":"#274675","fixed_scroll":true,"constraints_v":"bottom",
                    "click":{"action":"open_overlay","target":"board","page":"sample","background":true}
                }},
                {"op":"insert","parent":"listing","layer":{
                    "id":"scrolling-link","name":"Body","kind":{"type":"rectangle"},"bounds":{"x":0,"y":180,"width":360,"height":156},
                    "fill":"#1E6531","click":{"action":"open_overlay","target":"board","page":"sample"}
                }}
            ]))
        }

        fn block(window: &mut Window, hex: &str) -> Rect {
            let ink = crate::style::color(hex);
            inspect_frame(window, Vec::new())
                .shapes
                .into_iter()
                .find_map(|entry| match entry.shape {
                    egui::Shape::Rect(shape) if shape.fill == ink => Some(shape.rect),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {hex}"))
        }

        fn screen(window: &Window) -> &str {
            &window.editor.player.as_ref().expect("player").screen
        }

        #[test]
        fn pinned_header_children_and_a_bottom_constrained_footer_stay_put_through_scroll_and_back()
        {
            let mut window = long_screen();
            let header = block(&mut window, "#945515");
            let footer = block(&mut window, "#274675");
            let link = block(&mut window, "#1E6531");
            assert_eq!(header, Rect::from_min_size(pos2(675., 64.), vec2(80., 40.)));
            assert_eq!(
                footer,
                Rect::from_min_size(pos2(620., 924.), vec2(360., 60.))
            );
            scroll_at(&mut window, pos2(800., 380.), -180.);
            assert_eq!(block(&mut window, "#945515"), header);
            assert_eq!(block(&mut window, "#274675"), footer);
            assert_eq!(
                block(&mut window, "#1E6531"),
                link.translate(vec2(0., -180.))
            );
            window.click(715., 80.);
            assert_eq!(screen(&window), "event");
            window.press(Key::Backspace);
            assert_eq!(screen(&window), "listing");
            assert_eq!(block(&mut window, "#945515"), header);
            assert_eq!(
                block(&mut window, "#1E6531"),
                link.translate(vec2(0., -180.))
            );
            window.click(810., 945.);
            let stamp = window.ctx.input(|i| i.time) + 0.01;
            assert_eq!(super::preview_boards(&mut window, stamp).len(), 2);
            window.press(Key::Escape);
            scroll_at(&mut window, pos2(800., 380.), -1200.);
            assert_eq!(block(&mut window, "#945515"), header);
            assert_eq!(block(&mut window, "#274675"), footer);
            assert!(
                window
                    .commands
                    .try_iter()
                    .all(|cmd| !matches!(cmd, Command::Write(_)))
            );
        }

        #[test]
        fn a_passive_fixed_header_blocks_the_scrolled_link_but_never_its_exposed_part() {
            let mut window = long_screen();
            scroll_at(&mut window, pos2(800., 380.), -180.);
            window.click(910., 82.);
            let stamp = window.ctx.input(|i| i.time) + 0.01;
            assert_eq!(super::preview_boards(&mut window, stamp).len(), 1);
            window.click(910., 165.);
            let stamp = window.ctx.input(|i| i.time) + 0.01;
            assert_eq!(super::preview_boards(&mut window, stamp).len(), 2);
        }

        #[test]
        fn a_mouse_wheel_scrolls_the_body_over_a_fixed_group_and_preserves_its_hover_zone() {
            let mut window = long_screen();
            let header = block(&mut window, "#945515");
            let body = block(&mut window, "#1E6531");
            window.draw(vec![
                egui::Event::PointerMoved(pos2(870., 77.)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: vec2(0., -4.),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            assert!(block(&mut window, "#1E6531").top() < body.top());
            assert_eq!(block(&mut window, "#945515"), header);
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"header-action","fields":{"interactions":[
                        {"event":"mouse_enter","action":{"action":"navigate","target":"event"}}
                    ]}}
                ]))
                .expect("hover"),
            );
            window.draw(vec![egui::Event::PointerMoved(header.center())]);
            assert_eq!(screen(&window), "event");
        }

        #[test]
        fn a_long_overlay_scrolls_independently_and_its_fixed_control_closes_only_the_overlay() {
            let mut window = preview(json!([
                {"op":"set","id":"listing","fields":{"height":1500}},
                {"op":"set","id":"event","fields":{"height":1500}},
                {"op":"insert","parent":"listing","layer":{
                    "id":"open-long","name":"Open","kind":{"type":"rectangle"},"bounds":{"x":55,"y":180,"width":80,"height":40},"fill":"#945515",
                    "click":{"action":"open_overlay","target":"event","background":true}
                }},
                {"op":"insert","parent":"event","layer":{
                    "id":"body","name":"Body","kind":{"type":"rectangle"},"bounds":{"x":55,"y":400,"width":80,"height":40},
                    "fill":"#1E6531"
                }},
                {"op":"insert","parent":"event","layer":{
                    "id":"close-fixed","name":"Close","kind":{"type":"rectangle"},"bounds":{"x":55,"y":12,"width":80,"height":40},
                    "fill":"#274675","fixed_scroll":true,"click":{"action":"close_overlay"}
                }}
            ]));
            scroll_at(&mut window, pos2(768., 540.), -75.);
            let original = block(&mut window, "#945515");
            window.click(original.center().x, original.center().y);
            let close = block(&mut window, "#274675");
            let body = block(&mut window, "#1E6531");
            scroll_at(&mut window, pos2(800., 380.), -180.);
            assert_eq!(block(&mut window, "#274675"), close);
            assert_eq!(
                block(&mut window, "#1E6531"),
                body.translate(vec2(0., -180.))
            );
            window.click(close.center().x, close.center().y);
            let stamp = window.ctx.input(|i| i.time) + 0.01;
            assert_eq!(super::preview_boards(&mut window, stamp).len(), 1);
            assert_eq!(block(&mut window, "#945515"), original);
            assert_eq!(screen(&window), "listing");
        }

        #[test]
        fn fixed_children_of_a_nested_board_stay_interactive_while_group_flags_are_inactive() {
            let mut window = preview(json!([
                {"op":"set","id":"listing","fields":{"height":1500}},
                {"op":"insert","parent":"cover","layer":{
                    "id":"pinned-child","name":"Nested","kind":{"type":"rectangle"},"bounds":{"x":35,"y":14,"width":80,"height":40},
                    "fill":"#945515","fixed_scroll":true,"click":{"action":"navigate","target":"event"}
                }},
                {"op":"insert","parent":"listing","layer":{
                    "id":"container","name":"Group","kind":{"type":"group","children":[
                        {"id":"not-direct","name":"Group child","kind":{"type":"rectangle"},"bounds":{"x":0,"y":0,"width":80,"height":40},
                            "fill":"#1E6531","fixed_scroll":true}
                    ]},"bounds":{"x":55,"y":500,"width":80,"height":40},"fill":"#FFFFFF"
                }}
            ]));
            let nested = block(&mut window, "#945515");
            let normal = block(&mut window, "#1E6531");
            scroll_at(&mut window, pos2(800., 380.), -180.);
            assert_eq!(block(&mut window, "#945515"), nested);
            assert_eq!(
                block(&mut window, "#1E6531"),
                normal.translate(vec2(0., -180.))
            );
            window.click(nested.center().x, nested.center().y);
            assert_eq!(screen(&window), "event");
        }

        #[test]
        fn inspection_hits_the_painted_fixed_child_and_the_actual_scrolling_content() {
            let mut window = long_screen();
            scroll_at(&mut window, pos2(800., 380.), -180.);
            window.press(Key::G);
            window.press(Key::I);
            let button = block(&mut window, "#945515");
            assert_eq!(button.top(), 64.);
            window.click(button.center().x, button.center().y);
            assert!(super::copied(&mut window, "Скопировать CSS").contains("background: #945515;"));
            window.click(button.center().x, 159.);
            assert!(super::copied(&mut window, "Скопировать CSS").contains("background: #1E6531;"));
            assert_eq!(screen(&window), "listing");
        }

        #[test]
        fn fixed_scroll_can_be_toggled_for_all_direct_board_children_but_not_for_the_board_itself()
        {
            let mut window = Window::new();
            window.editor.go_to("sample");
            window.editor.canvas.selection = vec!["a".into(), "b".into()];
            window.draw(Vec::new());
            window.button("Закрепить при прокрутке");
            window.commit();
            for id in ["a", "b"] {
                assert!(
                    window
                        .editor
                        .view
                        .state
                        .document
                        .layer(id)
                        .expect("layer")
                        .scrolling
                        .fixed
                );
            }
            window.editor.canvas.select("board", false);
            window.draw(Vec::new());
            assert!(!window.controls.contains_key("Закрепить при прокрутке"));
            window.editor.canvas.select("a", false);
            window.draw(Vec::new());
            window.button("Закрепить при прокрутке");
            window.commit();
            assert!(
                !window
                    .editor
                    .view
                    .state
                    .document
                    .layer("a")
                    .expect("layer")
                    .scrolling
                    .fixed
            );
            assert!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer("b")
                    .expect("layer")
                    .scrolling
                    .fixed
            );
        }

        #[test]
        fn removing_a_fixed_flag_in_a_remote_revision_releases_the_header_without_resetting_scroll()
        {
            let mut window = long_screen();
            scroll_at(&mut window, pos2(800., 380.), -40.);
            assert_eq!(block(&mut window, "#945515").top(), 64.);
            window.remote(
                &serde_json::from_value::<Vec<Operation>>(json!([
                    {"op":"set","id":"navigation","fields":{"fixed_scroll":false}}
                ]))
                .expect("unpin"),
            );
            assert_eq!(block(&mut window, "#945515").top(), 24.);
            assert_eq!(block(&mut window, "#1E6531").top(), 192.);
            assert_eq!(block(&mut window, "#274675").top(), 924.);
        }
    }

    #[test]
    fn scroll_is_local_to_the_viewport_and_back_restores_each_board_position() {
        let mut window = preview(serde_json::json!([
            {"op":"set","id":"listing","fields":{"height":1500}},
            {"op":"set","id":"event","fields":{"height":1500}},
            {"op":"set","id":"cover2","fields":{"click":{
                "action":"navigate","target":"event","preserve_scroll":true
            }}},
            {"op":"set","id":"buy","fields":{"click":{
                "action":"open_overlay","target":"board","page":"sample"
            }}}
        ]));
        let top = |w: &mut Window| {
            let time = w.ctx.input(|i| i.time) + 0.01;
            preview_boards(w, time)[0].rect.top()
        };
        scroll_at(&mut window, pos2(800., 25.), -120.);
        assert_eq!(top(&mut window), 52.);
        scroll_at(&mut window, pos2(800., 380.), -120.);
        assert_eq!(top(&mut window), -68.);
        window.click(800., 390.);
        assert_eq!(window.editor.player.as_ref().expect("next").screen, "event");
        assert_eq!(top(&mut window), -68.);
        window.click(800., 590.);
        window.press(egui::Key::Escape);
        assert_eq!(top(&mut window), -68.);
        scroll_at(&mut window, pos2(800., 380.), -900.);
        assert_eq!(top(&mut window), -500.);
        window.press(egui::Key::Backspace);
        assert_eq!(top(&mut window), -68.);
        window.click(800., 130.);
        assert_eq!(top(&mut window), 52.);
        window.press(egui::Key::Backspace);
        assert_eq!(top(&mut window), -68.);
    }

    #[test]
    fn scrolling_an_oversized_overlay_reaches_its_bottom_without_moving_the_board() {
        let mut window = preview(serde_json::json!([
            {"op":"set","id":"listing","fields":{"height":1500}},
            {"op":"set","id":"board","fields":{"height":1440}},
            {"op":"set","id":"cover","fields":{"click":{
                "action":"open_overlay","target":"board","page":"sample"
            }}},
            {"op":"set","id":"a","fields":{"y":1230,"click":{"action":"close_overlay"}}}
        ]));
        scroll_at(&mut window, pos2(800., 380.), -120.);
        let open = preview_click(&mut window, pos2(800., 130.));
        assert_eq!(preview_boards(&mut window, open + 0.1)[1].rect.top(), 52.);
        scroll_at(&mut window, pos2(800., 380.), -800.);
        let frame = preview_boards(&mut window, open + 0.2);
        assert_eq!(frame[0].rect.top(), -68.);
        assert_eq!(frame[1].rect.bottom(), 1000.);
        let close = preview_click(&mut window, pos2(660., 850.));
        let base = preview_boards(&mut window, close + 0.1);
        assert_eq!(base.len(), 1);
        assert_eq!(base[0].rect.top(), -68.);
    }

    mod viewer_visibility {
        use super::{
            Action, Actor, Command, Event, Window, preview, preview_boards, preview_click,
        };
        use eframe::egui::{Key, pos2};
        use etch_core::edit::Operation;
        use serde_json::{Value, json};

        const SHOW: &str = "Показывать в просмотре";
        const CONFIRM: &str = "Скрыть и убрать переходы";

        fn current(window: &Window) -> &str {
            &window.editor.player.as_ref().expect("viewer").screen
        }

        fn set(window: &mut Window, edits: Value) {
            window.remote(&serde_json::from_value::<Vec<Operation>>(edits).expect("setup"));
        }

        fn no_write(window: &Window) {
            assert!(
                !window
                    .commands
                    .try_iter()
                    .any(|message| matches!(message, Command::Write(_)))
            );
        }

        #[test]
        fn page_navigation_uses_the_flag_on_nested_boards_and_skips_excluded_roots() {
            let mut window = preview(json!([
                {"op":"set","id":"cover","fields":{"hide_in_viewer":false}},
                {"op":"set","id":"event","fields":{"hide_in_viewer":true}}
            ]));
            assert_eq!(current(&window), "listing");
            window.press(Key::ArrowRight);
            assert_eq!(current(&window), "cover");
            window.press(Key::PageDown);
            assert_eq!(current(&window), "cover");
            window.press(Key::ArrowLeft);
            assert_eq!(current(&window), "listing");
            no_write(&window);
        }

        #[test]
        fn flow_selection_and_spectator_start_cannot_reveal_hidden_or_excluded_boards() {
            let mut window = Window::new();
            set(
                &mut window,
                json!([
                    {"op":"set","id":"listing","fields":{"hidden":true}},
                    {"op":"set","id":"cover","fields":{"hide_in_viewer":false}},
                    {"op":"set_flows","page":"posters","flows":[{"id":"intro","name":"Начало","start":"cover"}]}
                ]),
            );
            window.editor.canvas.select("cover", false);
            window.press(Key::G);
            window.press(Key::V);
            assert_eq!(current(&window), "event");
            window.press(Key::Escape);
            set(
                &mut window,
                json!([{"op":"set","id":"event","fields":{"hide_in_viewer":true}}]),
            );
            window
                .updates
                .send(Event::Access(Actor::Spectator.into()))
                .expect("playback only");
            window.draw(vec![]);
            assert_eq!(current(&window), "board");
            set(
                &mut window,
                json!([{"op":"set","id":"board","fields":{"hide_in_viewer":true}}]),
            );
            window.draw(vec![]);
            assert!(window.editor.player.is_none());
            assert!(!window.controls.contains_key("ДИЗАЙН"));
            no_write(&window);
        }

        #[test]
        fn an_excluded_screen_can_appear_as_an_overlay_but_a_navigation_uses_the_first_screen() {
            let mut window = preview(json!([
                {"op":"set","id":"board","fields":{"hide_in_viewer":true}},
                {"op":"set","id":"cover","fields":{"click":{"action":"open_overlay","target":"board","page":"sample"}}},
                {"op":"set","id":"a","fields":{"click":{"action":"navigate","target":"event","page":"posters"}}}
            ]));
            let opened = preview_click(&mut window, pos2(800., 382.));
            assert_eq!(preview_boards(&mut window, opened + 0.02).len(), 2);
            preview_click(&mut window, pos2(660., 500.));
            assert_eq!(current(&window), "event");
            window.press(Key::Escape);
            set(
                &mut window,
                json!([
                    {"op":"set","id":"board","fields":{"hide_in_viewer":false,"click":{"action":"navigate","target":"event","page":"posters"}}},
                    {"op":"set","id":"event","fields":{"hide_in_viewer":true}}
                ]),
            );
            window.editor.go_to("sample");
            window.press(Key::G);
            window.press(Key::V);
            assert_eq!(current(&window), "board");
            preview_click(&mut window, pos2(800., 526.));
            assert_eq!(current(&window), "listing");
            window.press(Key::Backspace);
            assert_eq!(current(&window), "board");
            no_write(&window);
        }

        fn linked() -> Window {
            let mut window = Window::new();
            set(
                &mut window,
                json!([
                    {"op":"set","id":"a","fields":{"click":{"action":"open_overlay","target":"event","page":"posters"},
                      "interactions":[{"event":"mouse_enter","action":{"action":"navigate","target":"event","page":"posters"}},
                      {"event":"mouse_leave","action":{"action":"close_overlay","target":"event"}}]}}
                ]),
            );
            window.editor.canvas.select("event", false);
            window.draw(vec![]);
            window
        }

        #[test]
        fn excluding_a_board_requires_confirmation_and_one_undo_restores_only_its_navigation_links()
        {
            let mut window = linked();
            let before = window.editor.view.state.clone();
            window.button(SHOW);
            window.draw(vec![]);
            assert!(window.controls.contains_key(CONFIRM));
            no_write(&window);
            window.button("Отмена");
            window.draw(vec![]);
            no_write(&window);
            assert_eq!(window.editor.canvas.selection, ["event"]);
            window.button(SHOW);
            window.draw(vec![]);
            window.button(CONFIRM);
            let operations = window
                .commands
                .try_iter()
                .find_map(|command| {
                    if let Command::Write(write) = command
                        && let Action::Edit { operations, .. } = write.action
                    {
                        Some(operations)
                    } else {
                        None
                    }
                })
                .expect("one atomic change");
            no_write(&window);
            let change = before.document.apply(&operations).expect("hide");
            let target = change.document.layer("event").expect("board");
            assert_eq!(target.hide_in_viewer, Some(true));
            assert!(!target.hidden);
            assert!(
                change
                    .document
                    .layer("cover")
                    .expect("source")
                    .click
                    .is_none()
            );
            let other = change.document.layer("a").expect("other page");
            assert_eq!(
                other.click,
                before.document.layer("a").expect("original").click
            );
            assert_eq!(
                other.interactions,
                before.document.layer("a").expect("original").interactions[1..]
            );
            assert_eq!(
                change
                    .document
                    .revert(&change.inverse)
                    .expect("undo")
                    .document,
                before.document
            );
        }

        #[test]
        fn a_remote_link_change_cancels_the_visibility_confirmation() {
            let mut window = linked();
            window.button(SHOW);
            window.draw(vec![]);
            assert!(window.controls.contains_key(CONFIRM));
            set(
                &mut window,
                json!([{"op":"set","id":"cover","fields":{"click":{"action":"back"}}}]),
            );
            window.draw(vec![]);
            assert!(!window.controls.contains_key(CONFIRM));
            no_write(&window);
            assert_eq!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer("event")
                    .expect("screen")
                    .hide_in_viewer,
                None
            );
        }

        #[test]
        fn a_nested_board_can_be_listed_from_the_inspector_without_changing_canvas_visibility() {
            let mut window = Window::new();
            window.editor.canvas.select("cover", false);
            window.draw(vec![]);
            window.button(SHOW);
            window.commit();
            let board = window
                .editor
                .view
                .state
                .document
                .layer("cover")
                .expect("cover");
            assert_eq!(board.hide_in_viewer, Some(false));
            assert!(!board.hidden);
            window.press(Key::G);
            window.press(Key::V);
            assert_eq!(current(&window), "cover");
        }
    }

    #[test]
    fn viewer_paging_uses_visible_boards_in_page_order_and_leaves_the_editor_untouched() {
        let mut window = Window::new();
        let camera = window.editor.canvas.camera;
        window.press(egui::Key::G);
        window.press(egui::Key::V);
        let current = |w: &Window| w.editor.player.as_ref().expect("playing").screen.clone();
        assert_eq!(current(&window), "listing");
        window.press(egui::Key::PageDown);
        assert_eq!(current(&window), "event");
        window.press(egui::Key::ArrowRight);
        assert_eq!(current(&window), "event");
        window.chord(egui::Key::Space, egui::Modifiers::SHIFT);
        assert_eq!(current(&window), "listing");
        window.press(egui::Key::Enter);
        assert_eq!(current(&window), "event");
        window.press(egui::Key::ArrowLeft);
        assert_eq!(current(&window), "listing");
        window.press(egui::Key::Escape);
        assert!(window.editor.player.is_none());
        assert_eq!(window.editor.canvas.camera, camera);
        assert!(
            window
                .commands
                .try_iter()
                .all(|c| !matches!(c, Command::Write(_)))
        );
    }

    #[test]
    fn a_timed_close_applies_to_the_overlay_that_started_the_timer() {
        let mut window = preview(serde_json::json!([
            {"op":"set","id":"cover","fields":{"click":{
                "action":"open_overlay","target":"board","page":"sample"
            }}},
            {"op":"set","id":"board","fields":{"interactions":[
                {"event":"after_delay","delay_ms":250,"action":{"action":"close_overlay"}}
            ]}},
            {"op":"set","id":"a","fields":{"click":{
                "action":"open_overlay","target":"event","page":"posters"
            }}}
        ]));
        let opened = preview_click(&mut window, pos2(800., 382.));
        preview_click(&mut window, pos2(660., 500.));
        assert_eq!(preview_boards(&mut window, opened + 0.1).len(), 3);
        window.draw_at(vec![], Some(opened + 0.26));
        let remaining = preview_boards(&mut window, opened + 0.3);
        assert_eq!(remaining.len(), 2);
        assert_eq!(remaining[1].fill, egui::Color32::from_rgb(20, 20, 22));
    }

    #[test]
    fn pressing_mid_transition_cannot_activate_a_button_when_the_motion_finishes() {
        let mut window = preview(serde_json::json!([
            {"op":"set","id":"cover","fields":{"click":{
                "action":"navigate","target":"event",
                "animation":{"duration_ms":400,"effect":{"type":"slide","direction":"right"}}
            }}}
        ]));
        let start = preview_click(&mut window, pos2(800., 382.));
        let pos = pos2(656., 210.);
        for (elapsed, pressed) in [(0.36, true), (0.41, false)] {
            window.draw_at(
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                Some(start + elapsed),
            );
        }
        assert_eq!(window.editor.player.as_ref().expect("next").screen, "event");
        window.click(pos.x, pos.y);
        assert_eq!(
            window.editor.player.as_ref().expect("back").screen,
            "listing"
        );
    }

    #[test]
    fn retargeting_an_overlay_keeps_its_position_and_animation() {
        let mut window = Window::new();
        let data = serde_json::json!([{"op":"set","id":"cover","fields":{"click":{
            "action":"open_overlay","target":"board","page":"sample","background":false,
            "close_outside":false,"toggle":true,"placement":{"type":"bottom_right"},
            "animation":{"duration_ms":540,"easing":"ease_out","effect":{"type":"dissolve"}}
        }}}]);
        window.remote(
            &serde_json::from_value::<Vec<etch_core::edit::Operation>>(data).expect("overlay"),
        );
        window.editor.canvas.select("cover", false);
        window.draw(vec![]);
        window.button("ПРОТОТИП");
        let action = window.controls["Действие при щелчке"];
        window.click(action.x, action.y);
        let target = "Оверлей 2  ·  02  /  Событие";
        let before_scroll = window.controls[target];
        assert!(!window.controls.contains_key("Адрес ссылки"));
        scroll_at(&mut window, pos2(action.x, action.y + 80.), -500.);
        assert!(window.controls[target].y < before_scroll.y);
        window.button(target);
        window.commit();
        let link = &window
            .editor
            .view
            .state
            .document
            .layer("cover")
            .expect("button")
            .click;
        assert_eq!(
            serde_json::to_value(link).expect("interaction"),
            serde_json::json!({
                "action":"open_overlay","target":"event","background":false,
                "close_outside":false,"toggle":true,"placement":{"type":"bottom_right"},
                "animation":{"duration_ms":540,"easing":"ease_out","effect":{"type":"dissolve"}}
            })
        );
    }

    #[test]
    fn restricted_playback_survives_escape_shortcuts_and_live_role_changes() {
        let mut window = Window::new();
        window.commands.try_iter().for_each(drop);
        window.editor.canvas.select("event", false);
        window.editor.open_export();
        window
            .updates
            .send(Event::Access(Actor::Spectator.into()))
            .expect("restrict");
        window.draw(vec![]);
        assert_eq!(
            window.editor.player.as_ref().expect("public flow").screen,
            "listing"
        );
        assert!(window.editor.dialog.is_none());
        for key in [egui::Key::Escape, egui::Key::G, egui::Key::I] {
            window.press(key);
        }
        window.chord(
            egui::Key::E,
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        );
        assert!(window.editor.dialog.is_none());
        for label in ["Закрыть    Esc", "ОСМОТР", "Скопировать SVG", "Экспорт…"]
        {
            assert!(!window.controls.contains_key(label), "{label}");
        }
        window.click(800., 382.);
        assert_eq!(
            window.editor.player.as_ref().expect("prototype").screen,
            "event"
        );
        assert!(window.commands.try_recv().is_err());
        window
            .updates
            .send(Event::Access(Actor::Viewer.into()))
            .expect("allow");
        window.press(egui::Key::Escape);
        assert!(window.editor.player.is_none());
        assert!(window.controls.contains_key("ОСМОТР"));
        assert!(
            !window
                .commands
                .try_iter()
                .any(|c| matches!(c, Command::Write(_)))
        );
    }

    #[test]
    fn a_spectator_without_any_board_never_falls_through_to_the_editor() {
        let mut window = Window::new();
        window.editor.actor = Actor::Spectator;
        let mut next = (*window.editor.view.state).clone();
        for page in &mut next.document.pages {
            page.layers.clear();
            page.flows.clear();
        }
        window
            .updates
            .send(Event::Updated(Arc::new(
                View::build(Arc::new(next), None).expect("empty view"),
            )))
            .expect("replace");
        window.press(egui::Key::Escape);
        assert!(window.editor.player.is_none());
        assert!(!window.controls.contains_key("ОСМОТР"));
        assert!(!window.controls.contains_key("Экспорт…"));
    }

    fn inspect_frame(window: &mut Window, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), window.size)),
            events,
            ..RawInput::default()
        };
        window.editor.receive(&window.ctx);
        let mut output = window.ctx.run_ui(input, |ui| window.editor.workspace(ui));
        output.textures_delta.clear();
        output
    }

    fn copied(window: &mut Window, label: &str) -> String {
        let pos = window.controls[label];
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        window.draw(vec![egui::Event::PointerMoved(pos), button(true)]);
        let mut output = inspect_frame(window, vec![button(false)]);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            for command in output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    return text;
                }
            }
            assert!(
                window.editor.dialog.is_some() && std::time::Instant::now() < deadline,
                "missing clipboard result for {label}, error {:?}",
                window.editor.error
            );
            output = inspect_frame(window, vec![]);
        }
    }

    #[test]
    fn read_only_handoff_copies_one_declaration_all_css_or_text_without_an_edit() {
        let mut window = Window::new();
        window
            .updates
            .send(Event::Access(Actor::Viewer.into()))
            .expect("read only");
        window.editor.canvas.select("headline", false);
        window.draw(vec![]);
        assert_eq!(copied(&mut window, "font-size: 34px;"), "font-size: 34px;");
        assert_eq!(copied(&mut window, "Скопировать цвет #141416"), "#141416");
        assert_eq!(copied(&mut window, "Скопировать текст"), "Афиша");
        let css = copied(&mut window, "Скопировать CSS");
        assert!(css.contains("left: 20px;\ntop: 61px;"));
        assert!(css.contains("font-size: 34px;\nfont-weight: 700;"));
        assert!(css.contains("color: #141416;"));
        assert!(window.controls.contains_key("Скопировать SVG"));
        assert!(
            !window
                .commands
                .try_iter()
                .any(|c| matches!(c, Command::Write(_)))
        );
    }

    mod asset_browser {
        use super::{Actor, Document, Event, Snapshot, View, Window, no_token_write};
        use eframe::egui::{self, Key, Modifiers, vec2};
        use etch_core::{
            component::{Component, Definition},
            document::{Bounds, Kind, Layer, Page},
        };
        use std::sync::Arc;

        fn components(count: u16) -> Page {
            let mut page = Page::new("source", "Образцы");
            for n in 0..count {
                let mut layer = Layer::new(
                    &format!("main-{n}"),
                    &format!("Кнопка {n:03}"),
                    Kind::Board { children: vec![] },
                    Bounds::new(f32::from(n) * 52., 0., 48., 32.),
                    "#999999",
                );
                let mut definition = Definition {
                    id: format!("component-{n}"),
                    path: "Действия".into(),
                    ..Definition::default()
                };
                if n == 165 {
                    definition.path = "Панели".into();
                    definition
                        .properties
                        .insert("Состояние".into(), "Предупреждение".into());
                }
                layer.component = Component::Main(Box::new(definition));
                page.layers.push(Arc::new(layer));
            }
            page
        }

        fn show(window: &mut Window, document: Document) {
            let view = View::build(Arc::new(Snapshot::new(document)), None).expect("document");
            window
                .updates
                .send(Event::Updated(Arc::new(view)))
                .expect("open");
            window.draw(vec![]);
        }

        fn open() -> Window {
            let mut window = Window::new();
            window.size = vec2(940., 640.);
            let mut document = Document::starter();
            document.pages.push(components(166));
            show(&mut window, document);
            window.chord(Key::I, Modifiers::ALT);
            window
        }

        fn search(window: &mut Window, query: &str) {
            window.chord(Key::F, Modifiers::COMMAND);
            assert!(window.ctx.egui_wants_keyboard_input());
            window.chord(Key::A, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text(query.into())]);
            window.draw(vec![]);
        }

        fn category(window: &mut Window, name: &str) {
            window.button("Категория ресурсов");
            window.draw(vec![]);
            window.draw(vec![]);
            window.button(name);
            window.draw(vec![]);
        }

        #[test]
        fn the_filter_follows_resolved_page_colors_and_does_not_confuse_tokens_with_paint() {
            use etch_core::edit::{Operation, Properties};
            let mut window = open();
            window.editor.canvas.select("headline", false);
            search(&mut window, "#defa70");
            assert!(window.controls.contains_key("Применить токен Акцент"));
            assert!(window.controls.contains_key("#DEFA70"));
            category(&mut window, "Цвета страницы");
            assert!(!window.controls.contains_key("Применить токен Акцент"));
            window.remote(&[Operation::SetTheme {
                name: "Коралл".into(),
            }]);
            assert!(!window.controls.contains_key("#DEFA70"));
            let nodes = super::inspect_frame(&mut window, vec![])
                .platform_output
                .accesskit_update
                .expect("assets")
                .nodes;
            assert!(
                nodes
                    .iter()
                    .any(|(_, node)| node.value() == Some("Ресурсы не найдены"))
            );
            window.button("Очистить поиск ресурсов");
            assert!(window.controls.contains_key("#FFB689"));
            assert!(!window.controls.contains_key("Применить токен Акцент"));
            window.editor.go_to("sample");
            window.editor.canvas.select("a", false);
            window.draw(vec![]);
            assert!(!window.controls.contains_key("#FFB689"));
            assert!(window.controls.contains_key("#DEFA70"));
            window.remote(&[Operation::set(
                "b".into(),
                Properties {
                    fill: Some("#1234AB".into()),
                    ..Properties::default()
                },
            )]);
            assert!(!window.controls.contains_key("#DEFA70"));
            window.button("#1234AB");
            window.commit();
            assert_eq!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer("a")
                    .expect("sample")
                    .fill,
                "#1234AB"
            );
        }

        #[test]
        fn switching_to_layers_from_active_search_moves_focus_and_keeps_a_document_local_query() {
            let mut window = open();
            search(&mut window, "165");
            assert!(window.controls.contains_key(SOURCE));
            window.chord(Key::L, Modifiers::ALT);
            assert!(window.editor.library == crate::Library::Layers);
            window.chord(Key::F, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("афиша".into())]);
            assert!(window.controls.contains_key("Афиша"));
            assert!(!window.controls.contains_key("02  /  Событие"));
            window.press(Key::Escape);
            window.chord(Key::I, Modifiers::ALT);
            assert!(window.controls.contains_key(SOURCE));
            category(&mut window, "Компоненты");
            let mut other = Document::starter();
            other.id = "new-studio".into();
            show(&mut window, other);
            assert!(!window.controls.contains_key("Очистить поиск ресурсов"));
            assert!(window.controls.contains_key("Применить токен Акцент"));
            assert!(!window.controls.contains_key(SOURCE));
            no_token_write(&window);
        }

        #[test]
        fn a_library_query_identifies_the_linked_duplicate_and_insertion_on_its_page_is_blocked() {
            use etch_core::library::{Mode, sync};
            let mut window = open();
            let source = Document::new("remote", "Витрина", vec![components(1)]);
            let linked = sync(&window.editor.view.state.document, &source, 3, Mode::Link)
                .expect("link")
                .document;
            let source_id = linked.pages.last().expect("linked page").layers[0]
                .id
                .clone();
            show(&mut window, linked);
            search(&mut window, "витрина");
            assert!(
                !window
                    .controls
                    .contains_key("Оригинал Действия / Кнопка 000")
            );
            let insert = "Вставить Витрина / Действия / Кнопка 000";
            window.button(insert);
            window.commit();
            let instance = &window.editor.canvas.selection[0];
            assert_eq!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer(instance)
                    .expect("linked instance")
                    .component
                    .source(),
                Some(source_id.as_str())
            );
            window.button("Оригинал Витрина / Действия / Кнопка 000");
            assert_eq!(window.editor.canvas.selection, [source_id]);
            window.chord(Key::I, Modifiers::ALT);
            assert!(!window.controls.contains_key(insert));
            assert!(
                window
                    .controls
                    .contains_key("Оригинал Витрина / Действия / Кнопка 000")
            );
            no_token_write(&window);
        }

        #[test]
        fn changing_the_component_during_search_removes_the_stale_result() {
            use etch_core::edit::{Operation, Properties};
            let mut window = open();
            search(&mut window, "кнопка 165");
            assert!(window.controls.contains_key(INSERT));
            window.remote(&[Operation::set(
                "main-165".into(),
                Properties {
                    name: Some("Выключатель".into()),
                    ..Properties::default()
                },
            )]);
            assert!(!window.controls.contains_key(INSERT));
            assert!(!window.controls.contains_key(SOURCE));
            search(&mut window, "выключатель");
            assert!(
                window
                    .controls
                    .contains_key("Вставить Панели / Выключатель · Предупреждение")
            );
            window.press(Key::Escape);
            assert!(!window.controls.contains_key("Очистить поиск ресурсов"));
            assert!(
                window
                    .controls
                    .contains_key("Оригинал Действия / Кнопка 000")
            );
            no_token_write(&window);
        }

        #[test]
        fn a_token_and_a_saved_text_style_can_still_be_applied_without_a_query() {
            let mut window = Window::new();
            window.size = vec2(940., 640.);
            window.editor.canvas.select("headline", false);
            window.chord(Key::I, Modifiers::ALT);
            window.button("Применить токен Акцент");
            window.commit();
            let layer = window
                .editor
                .view
                .state
                .document
                .layer("headline")
                .expect("text");
            assert_eq!(
                layer.bindings.get(&etch_core::tokens::Slot::Fill),
                Some(&etch_core::tokens::Binding::Token("Акцент".into()))
            );
            window.button("Создать стиль из выделенного текста");
            window.commit();
            let styles = &window.editor.view.state.document.typographies;
            let id = styles.keys().next().expect("new text style").clone();
            window.editor.canvas.select("city", false);
            window.draw(vec![]);
            window.button("Афиша");
            window.commit();
            let layer = window
                .editor
                .view
                .state
                .document
                .layer("city")
                .expect("styled text");
            let Kind::Text { options, .. } = &layer.kind else {
                panic!("text layer")
            };
            assert_eq!(options.style.as_ref(), Some(&id));
        }

        #[test]
        fn the_end_of_the_scrolled_component_list_and_collapsed_categories_remain_reachable() {
            let mut window = open();
            category(&mut window, "Компоненты");
            let first = "Оригинал Действия / Кнопка 000";
            assert!(window.controls.contains_key(first));
            window.draw(vec![
                egui::Event::PointerMoved(window.controls[first]),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -6000.),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                },
            ]);
            for _ in 0..15 {
                window.draw(vec![]);
            }
            assert!(window.controls.contains_key(SOURCE));
            assert!(!window.controls.contains_key(first));
            search(&mut window, "000");
            assert!(window.controls.contains_key(first));
            window.button("Очистить поиск ресурсов");
            category(&mut window, "Все ресурсы");
            window.button("Компоненты · 166");
            window.draw(vec![]);
            assert!(!window.controls.contains_key(first));
            assert!(window.controls.contains_key("Применить токен Акцент"));
            search(&mut window, "165");
            assert!(window.controls.contains_key(SOURCE));
            window.press(Key::Escape);
            assert!(!window.controls.contains_key(first));
            window.button("Компоненты · 166");
            window.draw(vec![]);
            assert!(window.controls.contains_key(first));
            no_token_write(&window);
        }

        #[test]
        fn pending_remote_reordering_cannot_swap_the_component_under_a_pressed_button() {
            use etch_core::edit::{Operation, Properties};
            let mut window = open();
            let pos = window.controls["Вставить Действия / Кнопка 000"];
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            window.draw(vec![egui::Event::PointerMoved(pos), press(true)]);
            window.remote(&[Operation::set(
                "main-0".into(),
                Properties {
                    name: Some("Элемент".into()),
                    ..Properties::default()
                },
            )]);
            assert_eq!(window.controls["Вставить Действия / Кнопка 001"], pos);
            window.draw(vec![press(false)]);
            no_token_write(&window);
        }

        #[test]
        fn a_filtered_layer_tree_does_not_hide_the_original_after_switching_from_its_search() {
            let mut window = open();
            window.chord(Key::L, Modifiers::ALT);
            window.chord(Key::F, Modifiers::COMMAND);
            window.draw(vec![egui::Event::Text("афиша".into())]);
            window.chord(Key::I, Modifiers::ALT);
            assert!(window.editor.library == crate::Library::Assets);
            search(&mut window, "165");
            window.button(SOURCE);
            for _ in 0..3 {
                window.draw(vec![]);
            }
            assert!(window.controls.contains_key("Кнопка 165"));
            assert_eq!(window.editor.canvas.selection, ["main-165"]);
            no_token_write(&window);
        }

        #[test]
        fn many_linked_documents_leave_space_for_assets_and_keep_the_last_link_reachable() {
            use etch_core::library::{Mode, sync};
            let mut document = Document::starter();
            for n in 0..18 {
                let source = Document::new(
                    &format!("pack-{n}"),
                    &format!("Система {n:02}"),
                    vec![components(1)],
                );
                document = sync(&document, &source, 1, Mode::Link)
                    .expect("link")
                    .document;
            }
            let mut window = Window::new();
            window.size = vec2(940., 640.);
            show(&mut window, document);
            window.chord(Key::I, Modifiers::ALT);
            let name = "Оригинал Система 00 / Действия / Кнопка 000";
            assert!(window.controls[name].y < 618.);
            assert!(!window.controls.contains_key("Система 17"));
            let pos = window.controls["Система 00"];
            window.draw(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -800.),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                },
            ]);
            for _ in 0..15 {
                window.draw(vec![]);
            }
            window.button("Система 17");
            assert_eq!(
                window.editor.view.state.document.pages[window.editor.page].name,
                "Система 17"
            );
            no_token_write(&window);
        }

        #[test]
        fn the_original_name_stays_visible_when_it_contains_a_slash_in_both_themes() {
            use etch_core::edit::{Operation, Properties};
            let mut window = open();
            window.remote(&[Operation::set(
                "main-0".into(),
                Properties {
                    name: Some("Счёт / Рубли".into()),
                    ..Properties::default()
                },
            )]);
            search(&mut window, "рубли");
            window.press(Key::Enter);
            for light in [false, true] {
                if light {
                    window.chord(Key::M, Modifiers::ALT);
                }
                assert_eq!(window.editor.light, light);
                let out = super::inspect_frame(&mut window, vec![]);
                let caption = out
                    .shapes
                    .iter()
                    .find_map(|s| {
                        let egui::Shape::Text(text) = &s.shape else {
                            return None;
                        };
                        (text.galley.text() == "Счёт / Рубли" && text.pos.x < 228.).then_some(text)
                    })
                    .expect("complete component name");
                assert!(caption.pos.x + caption.galley.size().x <= 228.);
                assert_ne!(caption.fallback_color, window.editor.colors.panel);
                let nodes = out.platform_output.accesskit_update.expect("window").nodes;
                for label in [
                    "Поиск ресурсов",
                    "Очистить поиск ресурсов",
                    "Категория ресурсов",
                    "Оригинал Действия / Счёт / Рубли",
                    "Вставить Действия / Счёт / Рубли",
                ] {
                    let bounds = nodes
                        .iter()
                        .find(|(_, node)| node.label() == Some(label))
                        .and_then(|(_, node)| node.bounds())
                        .expect("visible field");
                    assert!(
                        bounds.x0 >= 0. && bounds.x1 <= 228. && bounds.y1 <= 640.,
                        "{label} at {bounds:?}"
                    );
                }
            }
        }

        #[test]
        fn the_token_dialog_has_one_edit_action_for_each_name_even_with_its_palette_behind_it() {
            let mut window = super::token_window();
            window.button("Управление токенами");
            let nodes = super::inspect_frame(&mut window, vec![])
                .platform_output
                .accesskit_update
                .expect("dialog")
                .nodes;
            let captions: Vec<_> = nodes
                .iter()
                .filter(|(_, node)| node.label() == Some("Акцент"))
                .map(|(_, node)| node.bounds())
                .collect();
            assert_eq!(captions.len(), 1, "token edit choices {captions:?}");
            assert!(window.controls["Акцент"].x > 318.);
            window.button("Акцент");
            assert!(window.ctx.egui_wants_keyboard_input());
            no_token_write(&window);
        }

        #[test]
        fn the_palette_includes_all_fill_colors_and_stops_once_without_replacing_other_fills() {
            use etch_core::edit::Operation;
            use serde_json::json;
            let mut window = super::token_window();
            let ramp = json!({"type":"linear","start":[0.,0.],"end":[1.,0.],"stops":[
                {"offset":0.,"color":"#11AA44"},{"offset":1.,"color":"#FF0000"}
            ]});
            let operations: Vec<Operation> = serde_json::from_value(json!([
                                    {"op":"set", "id":"a","fields":{"gradient":ramp, "additional_fills":[
                                        {"color":"#FFCF00","opacity":0.35,"gradient":{"type":"none"}}
                                    ]}},
                                    {"op":"set","id":"b","fields":{"additional_fills":[
                                        {"color":"#11aa44","opacity":0.17,"gradient":{"type":"none"}},
                                        {"color":"#335577","opacity":0.7,"gradient":{"type":"linear","start":[0.,0.],"end":[1.,1.],"stops":[
                                            {"offset":0.,"color":"#A2B3C4"},{"offset":1.,"color":"#11AA44"}
                                        ]}}
                                    ]}}
                                ])).expect("multiple paints");
            window.remote(&operations);
            category(&mut window, "Цвета страницы");
            let paint = |window: &Window| {
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer("a")
                    .expect("selected")
                    .additional_fills
                    .clone()
            };
            let before = paint(&window);
            let labels = super::inspect_frame(&mut window, vec![])
                .platform_output
                .accesskit_update
                .expect("palette")
                .nodes;
            for expected in ["#11AA44", "#FF0000", "#FFCF00", "#335577", "#A2B3C4"] {
                let found = labels
                    .iter()
                    .filter(|(_, node)| {
                        node.label()
                            .is_some_and(|name| name.eq_ignore_ascii_case(expected))
                            && node.bounds().is_some_and(|rect| rect.x1 < 318.)
                    })
                    .count();
                assert_eq!(found, 1, "{expected}");
            }
            window.button("#A2B3C4");
            window.commit();
            let object = window
                .editor
                .view
                .state
                .document
                .layer("a")
                .expect("selected");
            assert_eq!(object.fill, "#A2B3C4");
            assert!(object.gradient.is_none());
            assert_eq!(paint(&window), before);
        }

        mod placement {
            use super::super::{Action, Command, Write, inspect_frame};
            use super::{
                Actor, Arc, Bounds, Document, Event, Key, Modifiers, Window, components,
                no_token_write, show,
            };
            use eframe::egui::{self, CursorIcon, Pos2, vec2};
            use etch_core::{
                edit::{Operation, Properties},
                scene::{Camera, Item, Scene},
                tokens::{Binding, Slot, Token},
            };
            use serde_json::json;

            const LABEL: &str = "Оригинал Действия / Кнопка 000";

            fn open() -> Window {
                let mut window = Window::new();
                window.size = vec2(940., 640.);
                let mut document = Document::starter();
                let mut source = components(1);
                let main = Arc::make_mut(&mut source.layers[0]);
                main.transform.rotation = -17.;
                main.bindings
                    .insert(Slot::Width, Binding::Token("Ширина".into()));
                Arc::make_mut(&mut document.tokens).sets[0]
                    .tokens
                    .insert("Ширина".into(), Token::Number { value: 76.25 });
                document.pages.push(source);
                show(&mut window, document);
                window.editor.go_to("sample");
                window.editor.canvas.select("a", false);
                window.chord(Key::I, Modifiers::ALT);
                window.editor.canvas.camera = Camera {
                    x: -50.,
                    y: -250.,
                    zoom: 0.625,
                };
                window.draw(vec![]);
                window
            }

            fn scene(window: &Window) -> &Scene {
                &window.editor.view.scenes[window.editor.page]
            }

            fn item<'a>(window: &'a Window, id: &str) -> &'a Item {
                scene(window).get(id).expect("layer on current page")
            }

            fn screen(window: &Window, (x, y): (f32, f32)) -> Pos2 {
                window
                    .editor
                    .canvas
                    .screen(
                        window.editor.viewport.expect("canvas"),
                        Bounds::new(x, y, 0., 0.),
                    )
                    .min
            }

            fn press(window: &mut Window, pos: Pos2, pressed: bool) {
                window.draw(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]);
            }

            fn preview(window: &mut Window, pos: Pos2) -> egui::FullOutput {
                let source = window.controls[LABEL];
                press(window, source, true);
                window.draw(vec![egui::Event::PointerMoved(pos)]);
                no_token_write(window);
                assert_eq!(window.editor.canvas.selection, ["a"]);
                inspect_frame(window, vec![])
            }

            #[test]
            fn a_turned_board_matches_the_preview_and_the_instance_center_at_fractional_zoom() {
                let mut window = open();
                let operations = serde_json::from_value::<Vec<Operation>>(json!([
                                                {"op":"set","id":"board","fields":{"transform":{"rotation":31,"flip_x":true}}},
                                                {"op":"insert","parent":"board","layer":{"id":"nested","name":"Вложенная",
                                                    "kind":{"type":"board","children":[]},"bounds":{"x":220,"y":110,"width":200,"height":135},
                                                    "fill":"#EC7789","transform":{"rotation":-15}}}
                                            ])).expect("nested board");
                window.remote(&operations);
                let pos = screen(&window, item(&window, "nested").world((68.125, 73.375)));
                let out = preview(&mut window, pos);
                assert_eq!(out.platform_output.cursor_icon, CursorIcon::Copy);
                let points = out
                    .shapes
                    .iter()
                    .find_map(|s| {
                        let egui::Shape::Path(path) = &s.shape else {
                            return None;
                        };
                        (path.closed
                            && path.points.len() == 4
                            && egui::Rect::from_points(&path.points).center().distance(pos) < 0.02)
                            .then_some(&path.points)
                    })
                    .expect("four actual corners under the pointer");
                assert!(out.shapes.iter().any(
                    |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text() == "76.25 × 32")
                ));
                press(&mut window, pos, false);
                window.commit();
                let [id] = window.editor.canvas.selection.as_slice() else {
                    panic!("select exactly one instance")
                };
                let instance = item(&window, id);
                assert_eq!(instance.layer.component.source(), Some("main-0"));
                assert_eq!(instance.parent, scene(&window).index_of("nested"));
                assert!(screen(&window, instance.bounds.center()).distance(pos) < 0.02);
                assert!((instance.layer.bounds.x - 30.).abs() < 0.001);
                assert!((instance.layer.bounds.y - 57.375).abs() < 0.001);
                for corner in [(0., 0.), (76.25, 0.), (76.25, 32.), (0., 32.)] {
                    let point = screen(&window, instance.world(corner));
                    assert!(
                        points.iter().any(|&p| p.distance(point) < 0.02),
                        "missing projected corner {point:?}"
                    );
                }
                no_token_write(&window);
            }

            #[test]
            fn a_page_drop_is_a_single_ordinary_instantiation_with_exact_undo() {
                let mut window = open();
                let world = (304.75, 525.125);
                let pos = screen(&window, world);
                let view = Arc::clone(&window.editor.view);
                let before = &view.state.document;
                drop(preview(&mut window, pos));
                press(&mut window, pos, false);
                let writes = window
                    .commands
                    .try_iter()
                    .filter_map(|command| match command {
                        Command::Write(Write { action, .. }) => Some(action),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                let [
                    Action::Edit {
                        base, operations, ..
                    },
                ] = writes.as_slice()
                else {
                    panic!("one history step")
                };
                assert_eq!(*base, view.state.revision);
                let [
                    Operation::Instantiate {
                        id,
                        parent,
                        component,
                        x,
                        y,
                        ..
                    },
                ] = operations.as_slice()
                else {
                    panic!("one instance")
                };
                assert_eq!(parent, "sample");
                assert_eq!(component, "component-0");
                assert!((*x - 266.625).abs() < 0.001 && (*y - 509.125).abs() < 0.001);
                let inserted = before.apply(operations).expect("place");
                let undone = inserted.document.revert(&inserted.inverse).expect("undo");
                // Undo removes the instance and reserves its id for redo.
                let mut expected = json!(before);
                expected["retired"] = json!([id]);
                assert_eq!(json!(undone.document), expected);
                assert!(undone.document.apply(operations).is_err());
                assert_eq!(
                    undone
                        .document
                        .revert(&undone.inverse)
                        .expect("redo")
                        .document,
                    inserted.document
                );
            }

            #[test]
            fn locked_or_managed_boards_explain_why_they_cannot_be_targets() {
                for (settings, reason) in [
                    (json!({"locked":true}), "заблокирована"),
                    (json!({"layout":{"type":"flex"}}), "раскладк"),
                    (
                        json!({"component":{"type":"main","id":"other"}}),
                        "компонент",
                    ),
                ] {
                    let mut window = open();
                    let operation: Operation =
                        serde_json::from_value(json!({"op":"set","id":"board","fields":settings}))
                            .expect("protected");
                    window.remote(&[operation]);
                    let pos = screen(&window, (330., 170.));
                    let output = preview(&mut window, pos);
                    assert_eq!(output.platform_output.cursor_icon, CursorIcon::NotAllowed);
                    assert!(
                                    output.shapes.iter().any(
                                        |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains(reason))
                                    ),
                                    "missing reason {reason}"
                                );
                    press(&mut window, pos, false);
                    no_token_write(&window);
                    assert_eq!(window.editor.canvas.selection, ["a"]);
                }
            }

            #[test]
            fn escape_release_outside_the_canvas_rulers_and_the_toolbar_never_insert() {
                let mut window = open();
                let pos = screen(&window, (307., 142.));
                drop(preview(&mut window, pos));
                window.press(Key::Escape);
                press(&mut window, pos, false);
                no_token_write(&window);
                assert_eq!(window.editor.canvas.selection, ["a"]);
                let area = window.editor.viewport.expect("canvas");
                window.editor.preferences.rulers = true;
                for destination in [
                    egui::pos2(870., 310.),
                    area.left_center() + vec2(4., 0.),
                    area.center_top() + vec2(0., 52.),
                ] {
                    drop(preview(&mut window, pos));
                    press(&mut window, destination, false);
                    no_token_write(&window);
                    assert_eq!(window.editor.canvas.selection, ["a"]);
                }
                window.button(LABEL);
                assert_eq!(window.editor.canvas.selection, ["main-0"]);
                no_token_write(&window);
            }

            #[test]
            fn escape_before_the_drag_threshold_does_not_open_the_original_on_release() {
                let mut window = open();
                let source = window.controls[LABEL];
                press(&mut window, source, true);
                window.press(Key::Escape);
                press(&mut window, source, false);
                assert_eq!(window.editor.canvas.selection, ["a"]);
                window.button(LABEL);
                assert_eq!(window.editor.canvas.selection, ["main-0"]);
                no_token_write(&window);
            }

            #[test]
            fn a_viewer_can_still_visit_the_main_but_cannot_drag_an_instance() {
                let mut window = open();
                window
                    .updates
                    .send(Event::Access(Actor::Viewer.into()))
                    .expect("viewer");
                window.draw(vec![]);
                window.draw(vec![]);
                let pos = screen(&window, (307., 142.));
                let out = preview(&mut window, pos);
                assert_ne!(out.platform_output.cursor_icon, CursorIcon::Copy);
                press(&mut window, pos, false);
                assert_eq!(window.editor.canvas.selection, ["a"]);
                no_token_write(&window);
                window.button(LABEL);
                assert_eq!(window.editor.canvas.selection, ["main-0"]);
                no_token_write(&window);
            }

            #[test]
            fn stale_or_interrupted_drags_cannot_insert_in_another_context() {
                for interruption in 0..5 {
                    let mut window = open();
                    let pos = screen(&window, (307., 142.));
                    drop(preview(&mut window, pos));
                    match interruption {
                        0 => window.remote(&[Operation::set(
                            "b".into(),
                            Properties {
                                fill: Some("#556688".into()),
                                ..Properties::default()
                            },
                        )]),
                        1 => window.editor.go_to("posters"),
                        2 => window
                            .updates
                            .send(Event::Access(Actor::Viewer.into()))
                            .expect("downgrade"),
                        3 => window.draw(vec![egui::Event::PointerGone]),
                        _ => {
                            let mut next = Document::starter();
                            next.id = "other".into();
                            next.pages.push(components(1));
                            show(&mut window, next);
                        }
                    }
                    press(&mut window, pos, false);
                    no_token_write(&window);
                }
            }

            #[test]
            fn a_release_uses_the_last_pointer_location_even_without_a_separate_move_event() {
                let mut window = open();
                let start = window.controls[LABEL];
                let end = screen(&window, (254.25, 172.5));
                press(&mut window, start, true);
                press(&mut window, end, false);
                window.commit();
                let id = &window.editor.canvas.selection[0];
                assert_eq!(item(&window, id).parent, scene(&window).index_of("board"));
                assert!(screen(&window, item(&window, id).bounds.center()).distance(end) < 0.02);
                no_token_write(&window);
            }

            #[test]
            fn a_main_constrained_by_its_own_parent_uses_its_independent_size_when_dragged() {
                let mut window = open();
                let edits: Vec<Operation> = serde_json::from_value(json!([
                            {"op":"set","id":"main-0","fields":{"bindings":{},"layout":{"type":"flex","wrap":true},
                                "item":{"width":"fill","height":"hug"}}},
                            {"op":"insert","parent":"main-0","layer":{"id":"body","name":"Содержимое",
                                "kind":{"type":"rectangle"},"bounds":{"x":0,"y":0,"width":40,"height":48},"fill":"#817DAA"}},
                            {"op":"insert","parent":"main-0","layer":{"id":"tail","name":"Сноска",
                                "kind":{"type":"rectangle"},"bounds":{"x":40,"y":0,"width":40,"height":48},"fill":"#28659B"}},
                            {"op":"insert","parent":"source","layer":{"id":"shelf","name":"Компоненты",
                                "kind":{"type":"board","children":[]},"bounds":{"x":0,"y":0,"width":400,"height":180},
                                "layout":{"type":"flex"},"fill":"#112233"}},
                            {"op":"reparent","id":"main-0","parent":"shelf","x":0,"y":0}
                        ])).expect("a constrained main");
                window.remote(&edits);
                let source = window.editor.view.scenes[2].get("main-0").expect("main");
                assert!((source.bounds.width - 400.).abs() < 0.001);
                assert!((source.bounds.height - 48.).abs() < 0.001);
                let pos = screen(&window, (305.5, 184.));
                let out = preview(&mut window, pos);
                press(&mut window, pos, false);
                window.commit();
                let instance = item(&window, &window.editor.canvas.selection[0]);
                assert!((instance.bounds.width - 48.).abs() < 0.001);
                assert!((instance.bounds.height - 96.).abs() < 0.001);
                assert!(screen(&window, instance.bounds.center()).distance(pos) < 0.02);
                assert!(out.shapes.iter().any(
                    |entry| matches!(&entry.shape,egui::Shape::Text(t) if t.galley.text()=="48 × 96")
                ));
            }

            #[test]
            fn changing_a_width_token_cancels_the_old_drag_and_centers_the_new_size() {
                let mut window = open();
                let pos = screen(&window, (225., 165.));
                drop(preview(&mut window, pos));
                let mut library = Arc::clone(&window.editor.view.state.document.tokens);
                Arc::make_mut(&mut library).sets[0]
                    .tokens
                    .insert("Ширина".into(), Token::Number { value: 119.5 });
                window.remote(&[Operation::SetTokens { library }]);
                press(&mut window, pos, false);
                no_token_write(&window);
                let out = preview(&mut window, pos);
                assert!(out.shapes.iter().any(
                    |entry| matches!(&entry.shape,egui::Shape::Text(t) if t.galley.text()=="119.5 × 32")
                ));
                press(&mut window, pos, false);
                window.commit();
                let instance = item(&window, &window.editor.canvas.selection[0]);
                assert!((instance.bounds.width - 119.5).abs() < 0.001);
                assert!(screen(&window, instance.bounds.center()).distance(pos) < 0.02);
                no_token_write(&window);
            }

            #[test]
            fn a_move_after_the_release_in_the_same_frame_cannot_retarget_an_instance() {
                let mut window = open();
                let inside = screen(&window, (307., 142.));
                let outside = egui::pos2(870., 310.);
                let release = |window: &mut Window, pos, next| {
                    window.draw(vec![
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: Modifiers::NONE,
                        },
                        egui::Event::PointerMoved(next),
                    ]);
                };
                drop(preview(&mut window, inside));
                release(&mut window, outside, inside);
                no_token_write(&window);
                drop(preview(&mut window, inside));
                release(&mut window, inside, outside);
                window.commit();
                let instance = item(&window, &window.editor.canvas.selection[0]);
                assert!(screen(&window, instance.bounds.center()).distance(inside) < 0.02);
                no_token_write(&window);
            }

            fn button_event(pos: Pos2, pressed: bool) -> egui::Event {
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }
            }

            fn ticket() -> (Window, Pos2, Pos2) {
                let mut window = Window::new();
                let mut document = Document::starter();
                let original = serde_json::from_value(json!({
                    "id":"ticket", "name":"Купить билет", "component":{"type":"main","id":"button"},
                    "kind":{"type":"board","children":[]},
                    "bounds":{"x":850,"y":0,"width":320,"height":58},"fill":"#A9C922"
                }))
                .expect("ticket component");
                document.pages[0].layers.push(original);
                show(&mut window, document);
                window.editor.go_to("sample");
                window.editor.canvas.select("a", false);
                window.chord(Key::I, Modifiers::ALT);
                let area = window.editor.viewport.expect("canvas");
                let offset = area.size() / 2. + vec2(1., 31.);
                let (x, y) = item(&window, "a").bounds.center();
                window.editor.canvas.camera = Camera {
                    x: x - offset.x / 2.,
                    y: y - offset.y / 2.,
                    zoom: 2.,
                };
                window.draw(vec![egui::Event::PointerGone]);
                let start = window.controls["Оригинал Купить билет"];
                let end = screen(&window, (x, y));
                (window, start, end)
            }

            fn settle(window: &mut Window) {
                window.draw(vec![]);
                window.draw(vec![]);
            }

            fn assert_ticket_drop(window: &mut Window, target: Pos2) {
                settle(window);
                window.commit();
                let [id] = window.editor.canvas.selection.as_slice() else {
                    panic!("one new ticket")
                };
                let inserted = item(window, id);
                assert_eq!(inserted.layer.component.source(), Some("ticket"));
                assert_eq!(inserted.parent, scene(window).index_of("board"));
                assert!(screen(window, inserted.bounds.center()).distance(target) < 0.02);
                no_token_write(window);
            }

            #[test]
            fn a_quick_ticket_drop_without_previous_hover_can_fit_in_one_input_frame() {
                for intermediate in [true, false] {
                    let (mut window, start, end) = ticket();
                    let mut events = vec![button_event(start, true)];
                    if intermediate {
                        events.push(egui::Event::PointerMoved(end));
                    }
                    events.push(button_event(end, false));
                    window.draw(events);
                    assert_ticket_drop(&mut window, end);
                }
            }

            #[test]
            fn a_quick_ticket_drop_can_move_with_the_press_or_only_on_release() {
                for intermediate in [true, false] {
                    let (mut window, start, end) = ticket();
                    let mut events = vec![button_event(start, true)];
                    if intermediate {
                        events.push(egui::Event::PointerMoved(end));
                    }
                    window.draw(events);
                    window.draw(vec![button_event(end, false)]);
                    assert_ticket_drop(&mut window, end);
                }
            }

            #[test]
            fn cancelling_a_quick_ticket_drop_in_the_release_frame_never_changes_selection() {
                let (mut window, start, end) = ticket();
                window.draw(vec![
                    button_event(start, true),
                    egui::Event::PointerMoved(end),
                    button_event(end, false),
                    egui::Event::Key {
                        key: Key::Escape,
                        modifiers: Modifiers::NONE,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                    },
                ]);
                settle(&mut window);
                no_token_write(&window);
                assert_eq!(window.editor.canvas.selection, ["a"]);
            }

            #[test]
            fn a_remote_change_before_a_queued_ticket_release_preserves_the_original_selection() {
                for queued in [true, false] {
                    let (mut window, start, end) = ticket();
                    let mut events =
                        vec![button_event(start, true), egui::Event::PointerMoved(end)];
                    if queued {
                        events.push(button_event(end, false));
                    }
                    window.draw(events);
                    window.remote(&[Operation::set(
                        "b".into(),
                        Properties {
                            fill: Some("#AAF788".into()),
                            ..Properties::default()
                        },
                    )]);
                    if !queued {
                        window.draw(vec![button_event(end, false)]);
                    }
                    settle(&mut window);
                    no_token_write(&window);
                    assert_eq!(window.editor.canvas.selection, ["a"]);
                }
            }

            #[test]
            fn a_single_frame_ticket_click_visits_the_main_without_inserting_it() {
                let (mut window, start, _) = ticket();
                window.draw(vec![button_event(start, true), button_event(start, false)]);
                settle(&mut window);
                assert_eq!(window.editor.canvas.selection, ["ticket"]);
                no_token_write(&window);
            }

            #[test]
            fn a_press_does_not_outlive_a_change_before_the_drag_threshold() {
                let mut window = open();
                let start = window.controls[LABEL];
                let end = screen(&window, (254.25, 172.5));
                press(&mut window, start, true);
                window.remote(&[Operation::set(
                    "b".into(),
                    Properties {
                        fill: Some("#FFC0D0".into()),
                        ..Properties::default()
                    },
                )]);
                window.draw(vec![egui::Event::PointerMoved(end)]);
                press(&mut window, end, false);
                no_token_write(&window);
                assert_eq!(window.editor.canvas.selection, ["a"]);
            }

            #[test]
            fn auto_sized_instances_respect_the_top_locked_board() {
                let mut window = open();
                let edits=serde_json::from_value::<Vec<Operation>>(json!([
                                        {"op":"set","id":"main-0","fields":{"bindings":{},"layout":{"type":"flex","settings":{
                                           "padding":{"left":8,"right":8,"top":4,"bottom":4}}},"item":{"width":"hug","height":"hug"}}},
                                        {"op":"insert","parent":"main-0","layer":{"id":"body","name":"Содержимое",
                                            "kind":{"type":"rectangle"},"bounds":{"x":0,"y":0,"width":112,"height":48},"fill":"#817DAA"}},
                                        {"op":"insert","parent":"board","layer":{"id":"top","name":"Верхняя доска",
                                            "kind":{"type":"board","children":[]},"bounds":{"x":180,"y":110,"width":300,"height":135},
                                            "locked":true,"fill":"#568389"}}
                                    ])).expect("responsive main and locked target");
                window.remote(&edits);
                let pos = screen(&window, (305.5, 184.));
                let out = preview(&mut window, pos);
                assert_eq!(out.platform_output.cursor_icon, CursorIcon::NotAllowed);
                press(&mut window, pos, false);
                no_token_write(&window);
                window.remote(&[Operation::set(
                    "top".into(),
                    Properties {
                        hidden: Some(true),
                        ..Properties::default()
                    },
                )]);
                let out = preview(&mut window, pos);
                assert!(out.shapes.iter().any(
                    |entry| matches!(&entry.shape,egui::Shape::Text(t) if t.galley.text()=="128 × 56")
                ));
                press(&mut window, pos, false);
                window.commit();
                let id = &window.editor.canvas.selection[0];
                let instance = item(&window, id);
                assert_eq!(instance.parent, scene(&window).index_of("board"));
                assert!(screen(&window, instance.bounds.center()).distance(pos) < 0.02);
                assert!(
                    (instance.bounds.width - 128.).abs() < 0.001
                        && (instance.bounds.height - 56.).abs() < 0.001
                );
            }
        }

        const INSERT: &str = "Вставить Панели / Кнопка 165 · Предупреждение";
        const SOURCE: &str = "Оригинал Панели / Кнопка 165 · Предупреждение";

        #[test]
        fn only_visible_components_are_drawn_and_a_variant_can_be_inserted_or_revealed() {
            let mut window = open();
            let visible = window
                .controls
                .keys()
                .filter(|s| s.starts_with("Оригинал "))
                .count();
            assert!(
                (1..20).contains(&visible),
                "visible component rows {visible}"
            );
            assert!(!window.controls.contains_key(SOURCE));
            search(&mut window, " пРеДуПрЕжДеНиЕ ");
            for label in [INSERT, SOURCE] {
                let point = window.controls[label];
                assert!(point.x > 0. && point.x < 228. && point.y > 105. && point.y < 640.);
            }
            window.button(INSERT);
            window.commit();
            let instance = &window.editor.canvas.selection[0];
            assert_eq!(
                window
                    .editor
                    .view
                    .state
                    .document
                    .layer(instance)
                    .expect("instance")
                    .component
                    .source(),
                Some("main-165")
            );
            assert!(window.controls.contains_key(SOURCE));
            window.button(SOURCE);
            assert_eq!(window.editor.page, 2);
            assert_eq!(window.editor.canvas.selection, ["main-165"]);
            assert!(window.editor.library == crate::Library::Layers);
            no_token_write(&window);
        }

        #[test]
        fn a_viewer_can_search_by_path_and_visit_the_original_without_inserting_it() {
            let mut window = open();
            window
                .updates
                .send(Event::Access(Actor::Viewer.into()))
                .expect("viewer");
            search(&mut window, "панели");
            assert!(!window.controls.contains_key(INSERT));
            assert!(!window.controls.contains_key("Управление токенами"));
            window.button(SOURCE);
            assert_eq!(window.editor.canvas.selection, ["main-165"]);
            no_token_write(&window);
            assert_eq!(
                window
                    .editor
                    .toast
                    .as_ref()
                    .map(|(message, _)| message.as_str()),
                Some("Права доступа изменились")
            );
        }
    }

    fn token_window() -> Window {
        let mut window = Window::new();
        window.editor.go_to("sample");
        window.editor.canvas.selection = vec!["a".into()];
        window.editor.library = crate::Library::Assets;
        window.draw(Vec::new());
        window
    }

    fn no_token_write(window: &Window) {
        assert!(
            !window
                .commands
                .try_iter()
                .any(|command| matches!(command, Command::Write(_)))
        );
    }

    #[test]
    fn token_dialog_keeps_the_draft_after_a_failed_write_and_reuses_unrelated_remote_edits() {
        let mut window = token_window();
        window.button("Управление токенами");
        window.button("Новый токен");
        window.draw(vec![egui::Event::Text("Retry".into())]);
        window.remote(&[etch_core::edit::Operation::set(
            "a".into(),
            etch_core::edit::Properties {
                fill: Some("#123456".into()),
                ..etch_core::edit::Properties::default()
            },
        )]);
        assert!(window.ctx.egui_wants_keyboard_input());
        window.chord(egui::Key::Enter, egui::Modifiers::COMMAND);
        assert!(
            window
                .commands
                .try_iter()
                .any(|command| matches!(command, Command::Write(_)))
        );
        window
            .updates
            .send(Event::Failed("Отклонено".into()))
            .expect("reply");
        window.draw(Vec::new());
        assert!(window.editor.dialog.is_some());
        window.button("Сохранить");
        window.commit();
        assert_eq!(
            window
                .editor
                .view
                .state
                .document
                .layer("a")
                .expect("selected")
                .fill,
            "#123456"
        );
        assert!(window.editor.view.tokens.0.contains_key("Retry"));
        assert_eq!(window.editor.canvas.selection, ["a"]);
    }

    #[test]
    fn token_dialog_edits_aliases_and_confirms_removal_without_detaching_other_layers() {
        let mut window = token_window();
        let mut library = window.editor.view.state.document.tokens.as_ref().clone();
        library.sets[0].tokens.insert(
            "Sidebar accent".into(),
            etch_core::tokens::Token::Ref {
                target: "Акцент".into(),
                factor: None,
            },
        );
        window.remote(&[etch_core::edit::Operation::SetTokens {
            library: Arc::new(library),
        }]);
        window.button("Управление токенами");
        window.button("Sidebar accent");
        assert!(window.ctx.egui_wants_keyboard_input());
        window.chord(egui::Key::A, egui::Modifiers::COMMAND);
        window.draw(vec![egui::Event::Text("Footer accent".into())]);
        window.button("Сохранить");
        window.commit();
        assert!(
            matches!(&window.editor.view.state.document.tokens.sets[0].tokens["Footer accent"],etch_core::tokens::Token::Ref{target,factor:None} if target=="Акцент")
        );
        window.button("Управление токенами");
        window.button("Footer accent");
        window.button("Удалить…");
        no_token_write(&window);
        window.button("Подтвердить удаление");
        window.commit();
        assert!(!window.editor.view.tokens.0.contains_key("Footer accent"));
        assert_eq!(window.editor.canvas.selection, ["a"]);
    }

    #[test]
    fn remote_token_edits_require_an_explicit_reload_and_escape_never_edits_the_canvas() {
        let mut window = token_window();
        window.button("Управление токенами");
        window.button("Новый токен");
        window.draw(vec![egui::Event::Text("Draft".into())]);
        window.remote(&[etch_core::edit::Operation::SetTheme {
            name: "Коралл".into(),
        }]);
        window.button("Сохранить");
        no_token_write(&window);
        assert!(window.editor.dialog.is_some());
        window.button("Обновить список");
        window.press(egui::Key::Delete);
        window.press(egui::Key::Escape);
        assert!(window.editor.dialog.is_none());
        assert_eq!(window.editor.view.state.document.tokens.active, "Коралл");
        assert_eq!(window.editor.canvas.selection, ["a"]);
        no_token_write(&window);
    }

    #[test]
    fn token_dialog_creates_a_set_and_an_active_theme_without_losing_selection() {
        let mut window = token_window();
        window.button("Управление токенами");
        window.button("Наборы");
        window.button("Новый набор");
        window.draw(vec![egui::Event::Text("Spacing".into())]);
        window.button("Сохранить");
        window.commit();
        let library = &window.editor.view.state.document.tokens;
        assert!(library.sets.iter().any(|set| set.name == "Spacing"));
        assert_eq!(library.themes[0].sets, ["Ультрафиолет", "Spacing"]);
        window.button("Управление токенами");
        window.button("Темы");
        window.button("Новая тема");
        window.draw(vec![egui::Event::Text("Preview".into())]);
        window.button("Сделать активной");
        window.button("Сохранить");
        window.commit();
        let library = &window.editor.view.state.document.tokens;
        assert_eq!(library.active, "Preview");
        assert_eq!(
            library.themes.last().expect("theme").sets,
            ["Ультрафиолет", "Spacing"]
        );
        assert_eq!(window.editor.canvas.selection, ["a"]);
        no_token_write(&window);
    }

    #[test]
    fn adding_a_color_uses_one_document_change_and_keeps_canvas_selection() {
        let mut window = token_window();
        window.button("Управление токенами");
        window.button("Новый токен");
        assert!(window.ctx.egui_wants_keyboard_input());
        window.draw(vec![egui::Event::Text("Brand sky".into())]);
        window.press(egui::Key::Tab);
        window.chord(egui::Key::A, egui::Modifiers::COMMAND);
        window.draw(vec![egui::Event::Text("#1155AA".into())]);
        window.button("Сохранить");
        window.commit();
        assert!(window.editor.dialog.is_none());
        assert_eq!(window.editor.canvas.selection, ["a"]);
        assert!(
            matches!(&window.editor.view.tokens.0["Brand sky"],etch_core::tokens::Value::Color{value} if value=="#1155AA")
        );
        no_token_write(&window);
    }

    #[test]
    fn inspected_layout_uses_projected_geometry_and_the_active_token_theme() {
        let mut window = Window::new();
        window.editor.go_to("sample");
        let edits = serde_json::json!([
            {"op":"set","id":"board","fields":{"layout":{"type":"flex","direction":"row",
                "settings":{"padding":{"left":19,"top":13},"gap":{"column":22}}}}},
            {"op":"set","id":"a","fields":{"opacity":0.5,"radius":7,
                "transform":{"rotation":15,"flip_x":true}}}
        ]);
        window.remote(
            &serde_json::from_value::<Vec<etch_core::edit::Operation>>(edits).expect("layout"),
        );
        window.editor.canvas.select("board", false);
        window.draw(vec![]);
        window.button("ОСМОТР");
        let layout = copied(&mut window, "Скопировать CSS");
        assert!(
            layout.contains("display: flex;\nflex-direction: row;"),
            "{layout}"
        );
        assert!(layout.contains("padding: 13px 0px 0px 19px;"), "{layout}");
        assert!(layout.contains("gap: 0px 22px;"), "{layout}");
        window.editor.canvas.select("a", false);
        window.draw(vec![]);
        let css = copied(&mut window, "Скопировать CSS");
        assert!(css.contains("border-radius: 7px;"), "{css}");
        assert!(css.contains("opacity: 0.5;"), "{css}");
        assert!(
            css.contains("transform: rotate(15deg) scaleX(-1);"),
            "{css}"
        );
        assert!(!css.contains("position: absolute;"), "{css}");
        window.editor.go_to("posters");
        window.remote(&[etch_core::edit::Operation::SetTheme {
            name: "Коралл".into(),
        }]);
        window.editor.canvas.select("cover", false);
        window.draw(vec![]);
        let css = copied(&mut window, "Скопировать CSS");
        assert!(css.contains("background: #FFB689;"), "{css}");
        assert!(window.controls.contains_key("Акцент"));
    }

    fn measurements(window: &mut Window, pointer: egui::Pos2, alt: bool) -> Vec<String> {
        let modifiers = if alt {
            egui::Modifiers::ALT
        } else {
            egui::Modifiers::NONE
        };
        let output = inspect_frame(
            window,
            vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(pointer),
            ],
        );
        output
            .shapes
            .into_iter()
            .filter_map(|shape| {
                if let egui::Shape::Text(text) = shape.shape {
                    Some(text.galley.text().to_owned())
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn alt_hover_measures_the_gap_and_parent_insets_in_design_pixels_at_any_zoom() {
        let mut window = Window::new();
        window.editor.go_to("sample");
        window.editor.preferences.rulers = false;
        window.editor.canvas.select("a", false);
        for zoom in [0.75, 1.5] {
            window.editor.zoom = Some(crate::Zoom::Exact(zoom));
            window.draw(vec![]);
            let area = window.editor.viewport.expect("canvas");
            let scene = &window.editor.view.scenes[1];
            let center = |id| {
                window
                    .editor
                    .canvas
                    .screen(area, scene.get(id).expect("sample").bounds)
                    .center()
            };
            let target = center("b");
            let origin = center("a");
            let gap = measurements(&mut window, target, true);
            assert!(gap.iter().any(|label| label == "80 px"), "{gap:?}");
            assert!(gap.iter().any(|label| label == "200 × 180"), "{gap:?}");
            assert!(
                !measurements(&mut window, target, false)
                    .iter()
                    .any(|label| label == "80 px")
            );
            let insets = measurements(&mut window, origin, true);
            for expected in ["80 px", "90 px", "360 px"] {
                assert!(insets.iter().any(|label| label == expected), "{insets:?}");
            }
            assert_eq!(insets.iter().filter(|label| *label == "90 px").count(), 2);
        }
        assert_eq!(window.editor.canvas.selection, ["a"]);
    }

    #[test]
    fn inspect_shortcut_measures_and_exports_a_layer_without_touching_the_editor_selection() {
        let mut window = Window::new();
        window.editor.go_to("sample");
        window.editor.canvas.select("a", false);
        window.draw(vec![]);
        let camera = window.editor.canvas.camera;
        window.press(egui::Key::G);
        window.press(egui::Key::I);
        assert_eq!(
            window.editor.player.as_ref().expect("handoff").screen,
            "board"
        );
        assert!(copied(&mut window, "Скопировать CSS").contains("background: #B4A2FF;"));
        let target = pos2(778., 526.);
        let labels = measurements(&mut window, target, true);
        assert!(labels.iter().any(|label| label == "80 px"), "{labels:?}");
        window.click(target.x, target.y);
        assert!(copied(&mut window, "Скопировать CSS").contains("background: #DEFA70;"));
        let svg = copied(&mut window, "Скопировать SVG");
        assert!(
            svg.contains("<svg") && svg.contains("#DEFA70") && !svg.contains("#B4A2FF"),
            "{svg}"
        );
        window.press(egui::Key::Escape);
        assert!(window.editor.player.is_none());
        assert_eq!(window.editor.canvas.selection, ["a"]);
        assert_eq!(window.editor.canvas.camera, camera);
        assert!(
            !window
                .commands
                .try_iter()
                .any(|c| matches!(c, Command::Write(_)))
        );
    }

    #[test]
    fn inspecting_pauses_clicks_and_resumes_a_timer_with_its_remaining_delay() {
        let mut window = preview(serde_json::json!([
            {"op":"set","id":"listing","fields":{"interactions":[
                {"event":"after_delay","delay_ms":1000,"action":{"action":"navigate","target":"event"}}
            ]}}
        ]));
        window.press(egui::Key::G);
        window.press(egui::Key::I);
        window.click(520., 398.);
        let paused = window.ctx.input(|input| input.time);
        window.draw_at(vec![], Some(paused + 10.));
        assert_eq!(
            window.editor.player.as_ref().expect("paused").screen,
            "listing"
        );
        assert!(window.controls.contains_key("Скопировать CSS"));
        window.press(egui::Key::G);
        window.press(egui::Key::V);
        assert!(!window.controls.contains_key("Скопировать CSS"));
        let resumed = window.ctx.input(|input| input.time);
        window.draw_at(vec![], Some(resumed + 0.3));
        assert_eq!(
            window.editor.player.as_ref().expect("resumed").screen,
            "listing"
        );
        window.draw_at(vec![], Some(resumed + 1.));
        assert_eq!(
            window.editor.player.as_ref().expect("elapsed").screen,
            "event"
        );
    }

    #[test]
    fn handoff_lists_multiple_backgrounds_in_paint_order_with_a_single_solid_base() {
        let mut window = Window::new();
        window.editor.go_to("sample");
        let edits = serde_json::json!([{"op":"set","id":"a","fields":{
            "fill":"#FF0000","fill_opacity":0.5,
            "additional_fills":[{"color":"#232323","gradient":{
                "type":"linear","start":[0,0],"end":[1,0],
                "stops":[{"offset":0,"color":"#223311"},{"offset":1,"color":"#EE3399"}]
            }},{"color":"#224466"}]
        }}]);
        window.remote(
            &serde_json::from_value::<Vec<etch_core::edit::Operation>>(edits).expect("paints"),
        );
        window.editor.canvas.select("a", false);
        window.draw(vec![]);
        window.button("ОСМОТР");
        let css = copied(&mut window, "Скопировать CSS");
        let color = "rgb(from #FF0000 r g b / 0.5)";
        assert!(css.contains(&format!("background: linear-gradient({color}, {color}), linear-gradient(90deg, #223311 0%, #EE3399 100%), #224466;")),"{css}");
    }

    mod handoff_paints {
        use super::{Command, Window, copied, inspect_frame};
        use etch_core::edit::Operation;
        use serde_json::{Value, json};

        fn inspect(fields: Value) -> Window {
            let mut w = Window::new();
            w.editor.go_to("sample");
            let fields = serde_json::from_value(fields).expect("paints");
            w.remote(&[Operation::set("a".into(), fields)]);
            w.editor.canvas.select("a", false);
            w.draw(vec![]);
            w.button("ОСМОТР");
            w
        }

        #[test]
        fn css_places_each_outline_on_its_side_and_keeps_real_shadows_in_the_same_declaration() {
            let mut w = inspect(json!({
                "stroke":{"width":5,"color":"#114488","opacity":0.25,"alignment":"inner"},
                "additional_strokes":[
                    {"width":3.5,"color":"#336699","alignment":"center"},
                    {"width":8,"color":"#AAAAAA","hidden":true},
                    {"width":4.5,"color":"#2255EE","alignment":"outer"},
                    {"width":6,"color":"#EEEEEE","opacity":0}
                ],
                "effects":{"shadows":[
                    {"style":"inner","x":4,"y":3,"blur":8,"spread":1,"color":"#102030","opacity":1},
                    {"x":2,"y":5,"blur":6,"color":"#BA0F62","opacity":0.4},
                    {"hidden":true,"color":"#BB00FF"}
                ],"blur":{"radius":3}}
            }));
            let css = copied(&mut w, "Скопировать CSS");
            assert_eq!(css.matches("box-shadow:").count(), 1, "{css}");
            assert!(
                css.contains(concat!(
                    "box-shadow: inset 0 0 0 5px rgb(from #114488 r g b / 0.25), ",
                    "inset 0 0 0 1.75px #336699, 0 0 0 1.75px #336699, 0 0 0 4.5px #2255EE, ",
                    "inset 4px 3px 8px 1px #102030, 2px 5px 6px 0px rgb(from #BA0F62 r g b / 0.4);"
                )),
                "{css}"
            );
            assert!(css.contains("filter: blur(3px);"), "{css}");
            for absent in ["border:", "#AAAAAA", "#EEEEEE", "#BB00FF"] {
                assert!(!css.contains(absent), "{css}");
            }
            for color in ["#114488", "#336699", "#2255EE"] {
                assert_eq!(copied(&mut w, &format!("Скопировать цвет {color}")), color);
            }
            assert!(!w.controls.contains_key("Скопировать цвет #AAAAAA"));
            assert!(!w.controls.contains_key("Скопировать цвет #EEEEEE"));
            assert!(
                !w.commands
                    .try_iter()
                    .any(|command| matches!(command, Command::Write(_)))
            );
        }

        #[test]
        fn the_only_visible_outline_is_a_single_border_even_under_a_hidden_primary() {
            let mut w = inspect(json!({
                "stroke":{"width":4,"hidden":true,"color":"#2255EE"},
                "additional_strokes":[
                    {"width":2,"color":"#3377AA","pattern":{"type":"dotted"}},
                    {"width":0,"color":"#F9CA00"}
                ]
            }));
            let css = copied(&mut w, "Скопировать CSS");
            assert!(css.contains("border: 2px dotted #3377AA;"), "{css}");
            assert_eq!(css.matches("border:").count(), 1);
            assert!(!css.contains("box-shadow:"));
            assert!(!css.contains("#2255EE"));
            assert!(!css.contains("#F9CA00"));
            assert_eq!(copied(&mut w, "Скопировать цвет #3377AA"), "#3377AA");
        }

        #[test]
        fn a_patterned_stack_warns_about_svg_instead_of_faking_a_solid_border() {
            let mut w = inspect(json!({
                "stroke":{"width":3,"color":"#123456","alignment":"outer"},
                "additional_strokes":[{"width":4,"color":"#778899","pattern":{"type":"dashed","dash":1.5,"gap":2}}]
            }));
            let css = copied(&mut w, "Скопировать CSS");
            assert!(css.contains("box-shadow: 0 0 0 3px #123456;"), "{css}");
            assert!(!css.contains("border:"), "{css}");
            assert!(
                css.lines().any(|line| line.starts_with("/*")
                    && line.contains("#778899")
                    && line.contains("SVG")
                    && line.ends_with("*/")),
                "{css}"
            );
            let nodes = inspect_frame(&mut w, vec![])
                .platform_output
                .accesskit_update
                .expect("inspector")
                .nodes;
            assert!(nodes.iter().any(|(_, node)| {
                node.value()
                    .is_some_and(|s| s.contains("SVG") && s.contains("пунктир"))
            }));
        }

        #[test]
        fn color_swatches_include_lower_fills_and_stops_but_omit_zero_alpha_and_fallback_paints() {
            let mut w = inspect(json!({
                "fill":"#FEEEEE","fill_opacity":0,
                "additional_fills":[{"color":"#EFEEDD","opacity":0.5},
                    {"color":"#A1A2A3","gradient":{"type":"linear","start":[0,0],"end":[1,0],
                     "stops":[{"offset":0,"color":"#102030"},{"offset":1,"color":"#654321"}]}},
                    {"color":"#FFCC00","opacity":0}]
            }));
            for color in ["#EFEEDD", "#102030", "#654321"] {
                assert_eq!(copied(&mut w, &format!("Скопировать цвет {color}")), color);
            }
            let css = copied(&mut w, "Скопировать CSS");
            for color in ["#FEEEEE", "#FFCC00", "#A1A2A3"] {
                assert!(!css.contains(color), "{css}");
                assert!(
                    !w.controls
                        .contains_key(&format!("Скопировать цвет {color}"))
                );
            }
            assert!(
                css.contains("linear-gradient(90deg, #102030 0%, #654321 100%);"),
                "{css}"
            );
        }

        fn themed_linked_window(instance: bool) -> (Window, String) {
            use etch_core::tokens::Token;
            let mut w = Window::new();
            w.size.y = 2160.;
            w.editor.go_to("sample");
            let mut library = w.editor.view.state.document.tokens.as_ref().clone();
            for (set, value) in library.sets.iter_mut().zip([7., 9.]) {
                set.tokens.insert("Линия".into(), Token::Number { value });
            }
            w.remote(&[Operation::SetTokens {
                library: library.into(),
            }]);
            // Bind the main after making the copy, so none of its old local
            // values can stand in for the current linked colors or widths.
            let ops: Vec<Operation> = serde_json::from_value(json!([
                {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
                {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":720,"y":0},
                {"op":"set","id":"a","fields":{
                    "fill":"#353535","fill_opacity":0.65,"additional_fills":[{"color":"#DD5555","opacity":0.45}],
                    "stroke":{"width":4,"color":"#224466","opacity":0.6},
                    "additional_strokes":[{"width":3,"color":"#1177FF"}],
                    "bindings":{"fill":"Акцент","stroke_color":"Плакат","stroke_width":"Линия"}
                }}
            ])).expect("component and tokens");
            w.remote(&ops);
            let id = if instance {
                w.editor
                    .view
                    .state
                    .document
                    .layer("copy")
                    .expect("instance")
                    .children()[0]
                    .id
                    .clone()
            } else {
                "a".into()
            };
            w.editor.canvas.select(&id, false);
            w.draw(vec![]);
            (w, id)
        }

        fn change(w: &mut Window, label: &str, text: &str) {
            use eframe::egui::{Event, Key, Modifiers};
            w.button(label);
            w.chord(Key::A, Modifiers::COMMAND);
            w.draw(vec![Event::Text(text.into())]);
            w.press(Key::Enter);
            w.commit();
        }

        fn themed_paints(w: &Window, id: &str) -> (f32, f32, f32, f32) {
            use etch_core::tokens::Slot;
            let layer = &w.editor.view.scenes[w.editor.page]
                .get(id)
                .expect("painted")
                .layer;
            let coral = w.editor.view.state.document.tokens.active == "Коралл";
            assert_eq!(layer.bindings[&Slot::Fill].name(), "Акцент");
            assert_eq!(layer.bindings[&Slot::StrokeColor].name(), "Плакат");
            assert_eq!(layer.bindings[&Slot::StrokeWidth].name(), "Линия");
            assert_eq!(layer.fill, if coral { "#FFB689" } else { "#DEFA70" });
            assert_eq!(
                layer.stroke.color,
                if coral { "#FF8D92" } else { "#B4A2FF" }
            );
            assert_eq!(
                layer.stroke.width.to_bits(),
                if coral { 9_f32 } else { 7_f32 }.to_bits()
            );
            (
                layer.fill_opacity,
                layer.additional_fills[0].opacity,
                layer.stroke.opacity,
                layer.additional_strokes[0].width,
            )
        }

        #[test]
        fn adjusting_fill_alpha_and_lower_outlines_keeps_both_themed_paints_on_mains_and_instances()
        {
            for instance in [false, true] {
                let (mut w, id) = themed_linked_window(instance);
                change(&mut w, "Заливка, %", "33");
                w.remote(&[Operation::SetTheme {
                    name: "Коралл".into(),
                }]);
                assert_eq!(themed_paints(&w, &id), (0.33, 0.45, 0.6, 3.));
                change(&mut w, "Толщина 2", "7,5");
                w.remote(&[Operation::SetTheme {
                    name: "Ультрафиолет".into(),
                }]);
                assert_eq!(themed_paints(&w, &id), (0.33, 0.45, 0.6, 7.5));
            }
        }

        #[test]
        fn adjusting_outline_alpha_and_lower_fills_preserves_color_and_width_across_themes() {
            for instance in [false, true] {
                let (mut w, id) = themed_linked_window(instance);
                change(&mut w, "Обводка, %", "35");
                w.remote(&[Operation::SetTheme {
                    name: "Коралл".into(),
                }]);
                assert_eq!(themed_paints(&w, &id), (0.65, 0.45, 0.35, 3.));
                change(&mut w, "Заливка 2, %", "25");
                w.remote(&[Operation::SetTheme {
                    name: "Ультрафиолет".into(),
                }]);
                assert_eq!(themed_paints(&w, &id), (0.65, 0.25, 0.35, 3.));
            }
        }

        #[test]
        fn adding_a_new_fill_keeps_a_bound_primary_connected_after_switching_theme() {
            for instance in [false, true] {
                let (mut w, id) = themed_linked_window(instance);
                w.button("Добавить заливку");
                w.commit();
                w.remote(&[Operation::SetTheme {
                    name: "Коралл".into(),
                }]);
                assert_eq!(themed_paints(&w, &id), (0.65, 1., 0.6, 3.));
                let layer = &w.editor.view.scenes[w.editor.page]
                    .get(&id)
                    .expect("visible")
                    .layer;
                assert_eq!(layer.additional_fills.len(), 2);
                assert_eq!(layer.additional_fills[0].color, "#B1B2B5");
                assert_eq!(layer.additional_fills[1].color, "#DD5555");
                w.button("Поднять заливку 3");
                w.commit();
                assert_eq!(themed_paints(&w, &id), (0.65, 0.45, 0.6, 3.));
                assert!(!w.controls.contains_key("Опустить заливку 1"));
                assert!(!w.controls.contains_key("Поднять заливку 2"));
                w.button("Отвязать · Заливка");
                w.commit();
                w.button("Поднять заливку 2");
                w.commit();
                let layer = &w.editor.view.scenes[w.editor.page]
                    .get(&id)
                    .expect("visible")
                    .layer;
                assert_eq!(layer.fill, "#DD5555");
                assert_eq!(layer.additional_fills[0].color, "#FFB689");
            }
        }

        #[test]
        fn page_palette_deduplicates_visible_stroke_colors_and_tracks_visibility_changes() {
            use etch_core::{
                edit::Properties,
                tokens::{Binding, Slot},
            };
            let mut w = super::token_window();
            let ops: Vec<Operation> = serde_json::from_value(json!([
                {"op":"set","id":"a","fields":{"stroke":{"width":2,"color":"#aa4811"},
                    "additional_strokes":[{"width":4,"color":"#AA4811"},{"width":4,"color":"#4A8631","opacity":0.5},
                        {"width":4,"color":"#FDEEFF","hidden":true},{"width":0,"color":"#FEDD00"},
                        {"width":2,"color":"#CEE000","opacity":0}]}},
                {"op":"set","id":"b","fields":{"hidden":true,"stroke":{"width":3,"color":"#CA0022"}}}
            ])).expect("outlines");
            w.remote(&ops);
            w.button("Категория ресурсов");
            w.draw(vec![]);
            w.draw(vec![]);
            w.button("Цвета страницы");
            w.draw(vec![]);
            let nodes = inspect_frame(&mut w, vec![])
                .platform_output
                .accesskit_update
                .expect("colors")
                .nodes;
            for color in ["#AA4811", "#4A8631"] {
                let found = nodes
                    .iter()
                    .filter(|(_, n)| {
                        n.label() == Some(color) && n.bounds().is_some_and(|b| b.x1 < 318.)
                    })
                    .count();
                assert_eq!(found, 1, "{color}");
            }
            for color in ["#FDEEFF", "#FEDD00", "#CEE000", "#CA0022"] {
                assert!(!w.controls.contains_key(color), "{color}");
            }
            w.remote(&[Operation::set(
                "a".into(),
                Properties {
                    bindings: Some([(Slot::StrokeColor, Binding::Token("Акцент".into()))].into()),
                    additional_strokes: Some(vec![]),
                    ..Properties::default()
                },
            )]);
            assert!(w.controls.contains_key("#DEFA70"));
            assert!(!w.controls.contains_key("#AA4811"));
            w.remote(&[Operation::SetTheme {
                name: "Коралл".into(),
            }]);
            assert!(w.controls.contains_key("#FFB689"));
            assert!(!w.controls.contains_key("#DEFA70"));
            w.remote(&[serde_json::from_value(
                json!({"op":"set","id":"b","fields":{"hidden":false}}),
            )
            .expect("show")]);
            assert!(w.controls.contains_key("#CA0022"));
        }
    }

    #[test]
    fn handoff_exports_active_gradients_shadows_and_blur_only() {
        let mut window = Window::new();
        window.editor.go_to("sample");
        let edits = serde_json::json!([{"op":"set","id":"a","fields":{
            "gradient":{"type":"linear","start":[0.0,0.5],"end":[1.0,0.5],
                "stops":[{"offset":0,"color":"#223311"},{"offset":1,"color":"#EE3399"}]},
            "effects":{"shadows":[
                {"x":4,"y":6,"blur":8,"color":"#224466","opacity":1,"style":"inner"},
                {"x":23,"y":22,"hidden":true}
            ],"blur":{"radius":3}}
        }}]);
        window.remote(
            &serde_json::from_value::<Vec<etch_core::edit::Operation>>(edits).expect("effects"),
        );
        window.editor.canvas.select("a", false);
        window.draw(vec![]);
        window.button("ОСМОТР");
        let css = copied(&mut window, "Скопировать CSS");
        assert!(
            css.contains("background: linear-gradient(90deg, #223311 0%, #EE3399 100%);"),
            "{css}"
        );
        assert!(
            css.contains("box-shadow: inset 4px 6px 8px 0px #224466;"),
            "{css}"
        );
        assert!(css.contains("filter: blur(3px);"), "{css}");
        assert!(!css.contains("23px"), "{css}");
    }

    #[test]
    fn revoking_inspection_discards_an_in_flight_svg_and_its_viewer_controls() {
        let mut window = Window::new();
        window.press(egui::Key::G);
        window.press(egui::Key::I);
        assert!(window.controls.contains_key("Скопировать SVG"));
        let (finished, reply) = mpsc::channel();
        finished
            .send(Ok(crate::files::Job::Copy("<svg/>".into())))
            .expect("completed SVG");
        window.editor.dialog = Some(crate::files::Dialog::Waiting {
            reply,
            preview: false,
        });
        window
            .updates
            .send(Event::Access(Actor::Spectator.into()))
            .expect("restrict");
        let output = inspect_frame(&mut window, vec![]);
        assert!(
            !output
                .platform_output
                .commands
                .iter()
                .any(|command| matches!(command, egui::OutputCommand::CopyText(_)))
        );
        window.draw(vec![]);
        for control in ["Скопировать SVG", "Скопировать CSS", "Прототип", "Осмотр"]
        {
            assert!(!window.controls.contains_key(control), "{control}");
        }
        assert!(window.editor.player.is_some());
    }

    fn image_window() -> Window {
        use etch_core::{
            document::{Bounds, Kind, Layer},
            edit::Operation,
            media::{Fit, Raster},
        };
        let mut window = Window::new();
        let source = etch_exchange::Region {
            document: "studio".into(),
            page: "sample".into(),
            layer: Some("board".into()),
            bounds: None,
            scale: Some(0.1),
        }
        .png(&window.editor.view.state.document)
        .expect("fixture");
        let layer = Layer::new(
            "photo",
            "Фото",
            Kind::Image {
                asset: "original".into(),
                fit: Fit::Cover,
            },
            Bounds::new(4., 4., 180., 180.),
            "#FFFFFF",
        );
        window.editor.go_to("sample");
        window.remote(&[
            Operation::AddImage {
                id: "original".into(),
                image: Arc::new(Raster::from_bytes(&source).expect("photo")),
            },
            Operation::Insert {
                parent: "board".into(),
                layer: Arc::new(layer),
                index: None,
            },
        ]);
        window.editor.canvas.select("photo", false);
        window.draw(vec![]);
        window
    }

    fn image_fit(window: &Window) -> etch_core::media::Fit {
        let etch_core::document::Kind::Image { fit, .. } = window
            .editor
            .view
            .state
            .document
            .layer("photo")
            .expect("image")
            .kind
        else {
            panic!("image lost")
        };
        fit
    }

    #[test]
    fn dragging_and_zooming_a_source_crop_writes_once_and_reset_keeps_the_asset() {
        use etch_core::media::Fit;
        let mut window = image_window();
        let original = Arc::clone(&window.editor.view.state.document.images["original"]);
        window.button("Кадрировать…");
        window.draw(vec![]);
        let center = window.controls["Область кадрирования"];
        window.drag(center, center + vec2(60., 0.));
        window.button("Увеличить");
        assert_eq!(image_fit(&window), Fit::Cover);
        assert!(
            !window
                .commands
                .try_iter()
                .any(|c| matches!(c, Command::Write(_)))
        );
        window.button("Применить кадр");
        window.commit();
        let Fit::Crop(crop) = image_fit(&window) else {
            panic!("no crop saved")
        };
        let area = crop.bounds();
        assert!(
            area.x > 0.32 && area.y > 0. && area.width < 0.5625 && area.height < 1.,
            "{area:?}"
        );
        assert!(
            area.width.mul_add(64., -area.height * 36.).abs() < 0.001,
            "{area:?}"
        );
        assert!(Arc::ptr_eq(
            &original,
            &window.editor.view.state.document.images["original"]
        ));
        window.button("Сбросить кадр");
        window.commit();
        assert_eq!(image_fit(&window), Fit::Cover);
        assert!(Arc::ptr_eq(
            &original,
            &window.editor.view.state.document.images["original"]
        ));
    }

    #[test]
    fn cancelling_or_losing_edit_access_discards_the_local_crop() {
        let mut window = image_window();
        window.button("Кадрировать…");
        window.draw(vec![]);
        window.button("Увеличить");
        window.press(egui::Key::Escape);
        assert!(window.editor.dialog.is_none());
        window.button("Кадрировать…");
        window.draw(vec![]);
        window.button("Увеличить");
        window
            .updates
            .send(Event::Access(Actor::Viewer.into()))
            .expect("demote");
        window.draw(vec![]);
        assert!(window.editor.dialog.is_none());
        assert_eq!(image_fit(&window), etch_core::media::Fit::Cover);
        assert!(
            !window
                .commands
                .try_iter()
                .any(|c| matches!(c, Command::Write(_)))
        );
    }

    #[test]
    fn native_texture_and_svg_use_the_same_source_window_after_a_remote_crop() {
        let mut window = image_window();
        let data = serde_json::json!([{"op":"set","id":"photo","fields":{"fit":{
            "crop":{"x":0.4375,"y":0.125,"width":0.5,"height":0.75}
        }}}]);
        window.remote(
            &serde_json::from_value::<Vec<etch_core::edit::Operation>>(data).expect("remote crop"),
        );
        let texture = window.editor.view.images["original"]
            .texture(&window.ctx)
            .expect("texture");
        let output = inspect_frame(&mut window, vec![]);
        // Tessellation expands the textured quad by half a pixel for
        // antialiasing. Check its source coordinates before that expansion.
        let uv = output
            .shapes
            .iter()
            .find_map(|shape| {
                if let egui::Shape::Rect(rect) = &shape.shape
                    && let Some(brush) = &rect.brush
                    && brush.fill_texture_id == texture
                {
                    return Some(brush.uv);
                }
                None
            })
            .expect("photo texture");
        assert!(uv.min.distance(pos2(0.4375, 0.125)) < 0.00001);
        assert!(uv.max.distance(pos2(0.9375, 0.875)) < 0.00001);
        window.button("ОСМОТР");
        let css = copied(&mut window, "Скопировать CSS");
        assert!(
            css.contains("object-view-box: inset(12.5% 6.25% 12.5% 43.75%);"),
            "{css}"
        );
        let svg = copied(&mut window, "Скопировать SVG");
        assert!(
            svg.contains("translate(-153.5 -26) scale(360 240)"),
            "mismatched placement"
        );
    }

    #[test]
    fn changing_the_image_remotely_closes_an_outdated_crop_without_a_write() {
        let mut window = image_window();
        window.button("Кадрировать…");
        window.draw(vec![]);
        window.button("Увеличить");
        let edits = serde_json::json!([{"op":"set","id":"photo","fields":{"fit":"contain"}}]);
        window.remote(
            &serde_json::from_value::<Vec<etch_core::edit::Operation>>(edits).expect("fit"),
        );
        assert!(window.editor.dialog.is_none());
        assert_eq!(image_fit(&window), etch_core::media::Fit::Contain);
        assert!(
            !window
                .commands
                .try_iter()
                .any(|c| matches!(c, Command::Write(_)))
        );
    }

    #[test]
    fn dragging_from_outside_the_crop_selects_a_free_source_rectangle() {
        let mut window = image_window();
        window.button("Кадрировать…");
        window.draw(vec![]);
        window.button("Пропорции слоя");
        let center = window.controls["Область кадрирования"];
        window.drag(center - vec2(200., 90.), center + vec2(100., 10.));
        window.button("Применить кадр");
        window.commit();
        let etch_core::media::Fit::Crop(crop) = image_fit(&window) else {
            panic!("new selection missing");
        };
        let source = crop.bounds();
        assert!(source.x < 0.1 && source.y < 0.2, "{source:?}");
        assert!((0.63..0.69).contains(&source.width), "{source:?}");
        assert!((0.36..0.42).contains(&source.height), "{source:?}");
        window.button("Кадрировать…");
        window.draw(vec![]);
        let center = window.controls["Область кадрирования"];
        window.drag(center + vec2(100., 10.), center + vec2(40., -20.));
        window.button("Применить кадр");
        window.commit();
        let etch_core::media::Fit::Crop(resized) = image_fit(&window) else {
            panic!("resized selection missing");
        };
        assert!((resized.bounds().x - source.x).abs() < 0.001);
        assert!((resized.bounds().y - source.y).abs() < 0.001);
        assert!(resized.bounds().width < source.width && resized.bounds().height < source.height);
    }
}
