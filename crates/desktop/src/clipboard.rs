//! Portable canvas clipboard. Text fields receive their own native paste events.

mod formats;
mod images;
mod packet;
mod properties;

use crate::{After, Editor, worker::View};
use eframe::egui::{ColorImage, Context, Event, ViewportCommand};
use etch_core::{
    document::{Bounds, Kind, Layer, Page, new_id},
    edit::Operation,
    media::{Fit, Raster},
    scene::Scene,
    text::{Growth, TextOptions},
};
use packet::{Packet, Paste, Target};
use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::{Duration, Instant};

pub struct Duplicate {
    source: String,
    copy: String,
    at: Instant,
}

impl Duplicate {
    /// Повторяет последнее смещение, пока пользователь дублирует ту же пару соседей.
    fn offset(&self, scene: &Scene, selected: &str) -> Option<(f32, f32)> {
        const REPEAT_WINDOW: Duration = Duration::from_secs(10);
        if self.at.elapsed() >= REPEAT_WINDOW || selected != self.source && selected != self.copy {
            return None;
        }
        let source = scene.get(&self.source)?;
        let copy = scene.get(&self.copy)?;
        // После переноса в другой контейнер координаты уже заданы в разных системах отсчёта.
        if source.parent != copy.parent {
            return None;
        }
        let a = source.layer.bounds;
        let b = copy.layer.bounds;
        let steps = if selected == self.source { 2. } else { 1. };
        Some(((b.x - a.x) * steps, (b.y - a.y) * steps))
    }
}

enum Prepared {
    Copy(String),
    Board(ColorImage),
    Content {
        payload: String,
        message: &'static str,
    },
    ReadBack {
        text: String,
        remove: Vec<Operation>,
    },
    Cut(Vec<Operation>),
    Insert(Paste),
    Replace(String),
    Image(Arc<ColorImage>),
    Properties(String),
    Style {
        operations: Vec<Operation>,
        detached: bool,
    },
}

enum Stage {
    Working(Receiver<Result<Prepared, String>>),
    Read { request: Read, until: f64 },
}

enum Read {
    Properties,
    Replace,
    Confirm {
        text: String,
        remove: Vec<Operation>,
    },
}

impl Stage {
    fn poll(&mut self, ctx: &Context) -> Option<Result<Prepared, String>> {
        match self {
            Self::Working(result) => match result.try_recv() {
                Ok(value) => Some(value),
                Err(TryRecvError::Disconnected) => {
                    Some(Err("Не удалось обработать буфер обмена".into()))
                }
                Err(TryRecvError::Empty) => None,
            },
            Self::Read { request, until } => {
                // A native copy has no acknowledgement. Consume only the requested readback,
                // before keyboard shortcuts or a text field can interpret it as a new paste.
                let event = ctx.input_mut(|input| {
                    let pos = input.events.iter().position(|event| {
                        matches!(event, Event::Paste(_) | Event::PasteImage(_))
                    })?;
                    Some(input.events.remove(pos))
                });
                let on_time = ctx.input(|input| input.time < *until);
                match (request, event) {
                    (Read::Replace, Some(Event::Paste(data))) if on_time => {
                        Some(Ok(Prepared::Replace(data)))
                    }
                    (Read::Replace, Some(Event::PasteImage(image))) if on_time => {
                        Some(Ok(Prepared::Image(image)))
                    }
                    (Read::Properties, Some(Event::Paste(data)))
                        if on_time && data.starts_with(properties::MARKER) =>
                    {
                        Some(Ok(Prepared::Properties(data)))
                    }
                    (Read::Confirm { text, remove }, Some(Event::Paste(value)))
                        if on_time && value == *text =>
                    {
                        Some(Ok(Prepared::Cut(std::mem::take(remove))))
                    }
                    (_, None) if on_time => {
                        ctx.request_repaint_after(Duration::from_millis(32));
                        None
                    }
                    (Read::Properties, _) => Some(Err("В буфере обмена нет свойств Etch".into())),
                    (Read::Replace, _) => {
                        Some(Err("Буфер обмена не ответил. Выделение не изменено".into()))
                    }
                    (Read::Confirm { .. }, _) => Some(Err(
                        "Буфер обмена не подтвердил запись. Слои остались на месте".into(),
                    )),
                }
            }
        }
    }
}

pub struct Pending {
    base: u64,
    document: String,
    page: usize,
    selection: Vec<String>,
    stage: Stage,
}

impl Pending {
    fn new(editor: &Editor, stage: Stage) -> Self {
        Self {
            base: editor.view.state.revision,
            document: editor.view.state.document.id.clone(),
            page: editor.page,
            selection: editor.canvas.selection.clone(),
            stage,
        }
    }
}

impl Editor {
    fn prepare_clipboard(
        &mut self,
        ctx: &Context,
        work: impl FnOnce(&View, usize) -> Result<Prepared, String> + Send + 'static,
    ) {
        if self.clipboard.is_some() {
            self.flash("Буфер обмена ещё занят");
            return;
        }
        self.error = None;
        let (sender, result) = mpsc::channel();
        let page = self.page;
        let view = Arc::clone(&self.view);
        let ctx = ctx.clone();
        let worker = std::thread::Builder::new()
            .name("etch-clipboard".into())
            .spawn(move || {
                if sender.send(work(&view, page)).is_ok() {
                    ctx.request_repaint();
                }
            });
        match worker {
            Ok(_) => {
                self.clipboard = Some(Pending::new(self, Stage::Working(result)));
            }
            Err(why) => self.error = Some(format!("Буфер обмена недоступен: {why}")),
        }
    }

    /// Запрашивает буфер у окна и проверяет исходное выделение при получении ответа.
    fn request_clipboard(&mut self, ctx: &Context, request: Read) {
        if self.clipboard.is_some() {
            self.flash("Буфер обмена ещё занят");
            return;
        }
        self.error = None;
        self.clipboard = Some(Pending::new(
            self,
            Stage::Read {
                request,
                until: ctx.input(|input| input.time + 2.0),
            },
        ));
        ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
        ctx.request_repaint();
    }

    /// Ctrl+Shift+V заменяет одну цель только при вставке скопированных слоёв.
    pub(crate) fn request_replace_paste(&mut self, ctx: &Context) {
        if self.actor.can_edit()
            && self.pending.is_none()
            && self.view.state.document.pages[self.page].library.is_none()
        {
            self.request_clipboard(ctx, Read::Replace);
        }
    }

    pub(super) fn poll_clipboard(&mut self, ctx: &Context) {
        let Some(mut pending) = self.clipboard.take() else {
            return;
        };
        let Some(result) = pending.stage.poll(ctx) else {
            self.clipboard = Some(pending);
            return;
        };
        if pending.document != self.view.state.document.id
            || pending.base != self.view.state.revision
            || pending.page != self.page
            || pending.selection != self.canvas.selection
            || !self.actor.can_inspect()
            || self.versions.preview.is_some()
            || self.player.is_some()
            || self.documents.is_some()
            || self.dialog.is_some()
            || self.inline.is_some()
            || ctx.egui_wants_keyboard_input()
            || self.offline.is_some()
        {
            self.flash("Документ или выделение изменились, повтори действие");
            return;
        }
        match result {
            Ok(Prepared::Board(image)) => {
                ctx.copy_image(image);
                self.flash("Изображение скопировано в буфер обмена");
            }
            Ok(Prepared::Content { payload, message }) => {
                ctx.copy_text(payload);
                self.flash(message);
            }
            Ok(Prepared::Copy(text)) => {
                self.flash(if text.starts_with(properties::MARKER) {
                    "Свойства скопированы"
                } else {
                    "Слои скопированы"
                });
                ctx.copy_text(text);
            }
            Ok(Prepared::ReadBack { text, remove })
                if self.actor.can_edit() && self.pending.is_none() =>
            {
                ctx.copy_text(text.clone());
                ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
                pending.stage = Stage::Read {
                    request: Read::Confirm { text, remove },
                    until: ctx.input(|input| input.time + 2.0),
                };
                self.clipboard = Some(pending);
                ctx.request_repaint();
            }
            Ok(Prepared::Cut(operations)) if self.actor.can_edit() && self.pending.is_none() => {
                self.edit("Вырезать слои", operations, After::Select(Vec::new()));
            }
            Ok(Prepared::ReadBack { .. } | Prepared::Cut(_)) => self.flash("Вырезание отменено"),
            Ok(Prepared::Replace(data)) => self.paste_clipboard(ctx, data, true),
            Ok(Prepared::Image(image)) => self.paste_image(ctx, image),
            Ok(Prepared::Properties(data)) => self.paste_properties(ctx, data),
            Ok(Prepared::Style {
                operations,
                detached,
            }) => {
                if self.actor.can_edit() && self.pending.is_none() {
                    self.edit("Вставить свойства", operations, After::Stay);
                    if detached && self.error.is_none() {
                        self.flash("Внешние связи недоступны. Сохранены видимые свойства слоёв");
                    }
                }
            }
            Ok(Prepared::Insert(paste)) => {
                self.edit("Вставить слои", paste.operations, After::Select(paste.ids));
                if paste.detached && self.error.is_none() {
                    self.flash("Внешние связи недоступны. Сохранены видимые свойства слоёв");
                }
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// Команды контекстного меню проходят те же проверки, что события системного буфера.
    pub(super) fn clipboard_menu(&mut self, ui: &mut eframe::egui::Ui, scene: &Scene, page: &Page) {
        use eframe::egui::{Key, Modifiers};
        if !self.actor.can_inspect() {
            return;
        }
        let editable = self.actor.can_edit() && page.library.is_none() && self.pending.is_none();
        let entry = |ui: &mut eframe::egui::Ui, label: &str, keys: Modifiers, key: Key| {
            let shortcut = crate::style::shortcut(ui, keys, key);
            let clicked = ui.button(format!("{label}    {shortcut}")).clicked();
            if clicked {
                ui.close();
            }
            clicked
        };
        if !self.canvas.selection.is_empty() {
            if entry(ui, "Скопировать", Modifiers::COMMAND, Key::C) {
                self.copy_layers(ui.ctx(), scene, page, false);
            }
            if entry(
                ui,
                "Скопировать ссылку",
                Modifiers::ALT | Modifiers::SHIFT,
                Key::C,
            ) {
                self.copy_workspace_link(ui.ctx());
            }
            if editable && entry(ui, "Вырезать", Modifiers::COMMAND, Key::X) {
                self.copy_layers(ui.ctx(), scene, page, true);
            }
        }
        if editable && entry(ui, "Вставить", Modifiers::COMMAND, Key::V) {
            ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
        }
        if editable
            && !self.canvas.selection.is_empty()
            && entry(ui, "Дублировать", Modifiers::COMMAND, Key::D)
        {
            self.duplicate(scene, page);
        }
        self.formats_menu(ui, scene);
    }

    pub(super) fn copy_layers(&mut self, ctx: &Context, scene: &Scene, page: &Page, cut: bool) {
        if cut && !self.actor.can_edit() {
            return;
        }
        let ids = self.canvas.roots(scene);
        if ids.is_empty() {
            return;
        }
        let packet = Packet::capture(&self.view, page, scene, &ids);
        self.prepare_clipboard(ctx, move |view, _| {
            let text = packet.encode(view)?;
            if !cut {
                return Ok(Prepared::Copy(text));
            }
            let remove: Vec<_> = ids.into_iter().map(|id| Operation::Delete { id }).collect();
            view.state.document.apply(&remove)?;
            Ok(Prepared::ReadBack { text, remove })
        });
    }

    /// Дублирует выделение через общую операцию документа, не затрагивая буфер обмена.
    pub(super) fn duplicate(&mut self, scene: &Scene, page: &Page) {
        const BOARD_GAP: f32 = 50.;
        if !self.actor.can_edit() {
            return;
        }
        let mut roots: Vec<_> = self.canvas.root_items(scene).collect();
        roots.sort_unstable_by_key(|item| scene.index_of(&item.layer.id));
        let Some(first) = roots.first() else { return };
        // Отдельную доску помещаем справа. Фигуры и экземпляры дублируем на месте.
        let (dx, dy) = self
            .last_duplicate
            .as_ref()
            .and_then(|last| last.offset(scene, &first.layer.id))
            .unwrap_or_else(|| {
                if matches!(first.layer.kind, Kind::Board { .. }) && first.layer.component.is_none()
                {
                    (first.layer.bounds.width + BOARD_GAP, 0.)
                } else {
                    (0., 0.)
                }
            });
        let ids: Vec<_> = roots.iter().map(|_| new_id()).collect();
        let copies = roots
            .iter()
            .zip(&ids)
            .map(|(item, id)| (item.layer.id.clone(), id.clone()))
            .collect();
        self.edit(
            "Дублировать слои",
            vec![Operation::DuplicateLayers {
                page: page.id.clone(),
                copies,
                dx,
                dy,
            }],
            After::Duplicate {
                source: first.layer.id.clone(),
                ids,
                select: true,
            },
        );
    }

    /// Меняет выделение после подтверждения вставки и появления всех слоёв на странице.
    pub(super) fn confirm_selection(&mut self, ids: Vec<String>, source: Option<String>) {
        let scene = &self.view.scenes[self.page];
        if ids.iter().any(|id| scene.get(id).is_none()) {
            return;
        }
        if let (Some(source), Some(copy)) = (source, ids.first()) {
            self.last_duplicate = Some(Duplicate {
                source,
                copy: copy.clone(),
                at: Instant::now(),
            });
        }
        self.canvas.selection = ids;
    }

    fn paste_position(&self, ctx: &Context) -> (f32, f32) {
        self.viewport.map_or((0., 0.), |area| {
            let pointer = ctx
                .input(|input| input.pointer.hover_pos())
                .filter(|pos| area.contains(*pos))
                .unwrap_or_else(|| area.center());
            self.canvas.world(area, pointer)
        })
    }

    fn insertion_point(&self, ctx: &Context) -> (String, (f32, f32)) {
        let point = self.paste_position(ctx);
        let scene = &self.view.scenes[self.page];
        let page = &self.view.state.document.pages[self.page];
        crate::canvas::insertion_point(scene, &page.id, point, self.canvas.selected_board(scene))
    }

    pub(super) fn paste_image(&mut self, ctx: &Context, raw: Arc<ColorImage>) {
        if !self.actor.can_edit() {
            return;
        }
        let (parent, (x, y)) = self.insertion_point(ctx);
        self.prepare_clipboard(ctx, move |view, _| {
            let image = Raster::from_rgba(
                raw.resolution(),
                raw.pixels()
                    .iter()
                    .map(eframe::egui::Color32::to_srgba_unmultiplied),
            )?;
            let [w, h] = image.dimensions();
            let document = &view.state.document;
            let mut operations = Vec::new();
            let asset = document
                .images
                .iter()
                .find(|(_, value)| value.encoded() == image.encoded())
                .map_or_else(
                    || {
                        let id = new_id();
                        operations.push(Operation::AddImage {
                            id: id.clone(),
                            image: Arc::new(image),
                        });
                        id
                    },
                    |(id, _)| id.clone(),
                );
            let id = new_id();
            let bounds = Bounds::new(x - w / 2., y - h / 2., w, h);
            let kind = Kind::Image {
                asset,
                fit: Fit::Contain,
            };
            let layer = Layer::new(&id, "Изображение", kind, bounds, "#FFFFFF");
            operations.push(Operation::Insert {
                parent,
                layer: Arc::new(layer),
                index: None,
            });
            document.apply(&operations)?;
            Ok(Prepared::Insert(Paste {
                operations,
                ids: vec![id],
                detached: false,
            }))
        });
    }

    pub(super) fn paste_clipboard(&mut self, ctx: &Context, text: String, replace: bool) {
        if !self.actor.can_edit() || text.is_empty() {
            return;
        }
        if text.starts_with(properties::MARKER) {
            self.paste_properties(ctx, text);
            return;
        }
        if text.starts_with(packet::MARKER) {
            let target = match self.canvas.selection.as_slice() {
                [id] if replace => Target::Replace(id.clone()),
                _ => Target::At {
                    selected: self
                        .canvas
                        .selected_board(&self.view.scenes[self.page])
                        .map(|item| item.layer.id.clone()),
                    point: self.paste_position(ctx),
                },
            };
            self.prepare_clipboard(ctx, move |view, index| {
                let doc = &view.state.document;
                let paste = Packet::decode(&text)?.place(
                    view,
                    &doc.pages[index],
                    &view.scenes[index],
                    target,
                )?;
                doc.apply(&paste.operations)?;
                Ok(Prepared::Insert(paste))
            });
            return;
        }
        let (parent, local) = self.insertion_point(ctx);
        if is_svg(&text) {
            self.paste_svg(ctx, parent, local, text);
            return;
        }
        match text_layer(&text, local) {
            Ok(layer) => {
                let id = layer.id.clone();
                self.edit(
                    "Вставить текст",
                    vec![Operation::Insert {
                        parent,
                        layer: Arc::new(layer),
                        index: None,
                    }],
                    After::Select(vec![id]),
                );
            }
            Err(error) => self.error = Some(error.into()),
        }
    }
}

/// Распознаёт начало SVG с необязательными XML-декларацией и комментариями.
/// Полную проверку разметки выполняет импортёр вне потока интерфейса.
fn is_svg(text: &str) -> bool {
    let mut head = text
        .trim_start()
        .trim_start_matches('\u{feff}')
        .trim_start();
    if head.starts_with("<?xml")
        && let Some((_, rest)) = head.split_once("?>")
    {
        head = rest.trim_start();
    }
    while let Some(comment) = head.strip_prefix("<!--") {
        let Some((_, rest)) = comment.split_once("-->") else {
            return false;
        };
        head = rest.trim_start();
    }
    head.strip_prefix("<svg")
        .is_some_and(|tail| tail.starts_with('>') || tail.starts_with(char::is_whitespace))
}

fn text_layer(text: &str, (x, y): (f32, f32)) -> Result<Layer, &'static str> {
    if text.len() > 65_536 || text.contains('\0') || text.trim().is_empty() {
        return Err("Нужен непустой текст до 64 КиБ");
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let name: String = text
        .trim()
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(48)
        .collect();
    let longest = text
        .lines()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or_default();
    let width = f32::from(u16::try_from(longest.min(100)).unwrap_or(100)) * 7.;
    let bounds = Bounds::new(
        (x - width / 2.).round(),
        (y - 12.).round(),
        width.max(8.),
        24.,
    );
    let growth = if longest > 100 {
        Growth::AutoHeight
    } else {
        Growth::AutoWidth
    };
    let kind = Kind::Text {
        text,
        ranges: Vec::new(),
        size: 18.,
        weight: 400,
        line_height: 1.25,
        tracking: 0.,
        family: String::new(),
        options: TextOptions {
            growth,
            ..TextOptions::default()
        },
    };
    Ok(Layer::new(&new_id(), &name, kind, bounds, "#141416"))
}
