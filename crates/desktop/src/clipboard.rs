//! Portable canvas clipboard. Text fields receive their own native paste events.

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
use std::time::Duration;

enum Prepared {
    Copy(String),
    ReadBack {
        text: String,
        remove: Vec<Operation>,
    },
    Cut(Vec<Operation>),
    Insert(Paste),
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

    pub(super) fn duplicate(&mut self, scene: &Scene, page: &Page) {
        if !self.actor.can_edit() {
            return;
        }
        let packet = Packet::capture(&self.view, page, scene, &self.canvas.roots(scene));
        match packet.place(&self.view, page, scene, None) {
            Ok(paste) => self.edit(
                "Дублировать слои",
                paste.operations,
                After::Select(paste.ids),
            ),
            Err(error) => self.error = Some(error),
        }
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

    fn insertion_point(&self, ctx: &Context, scene: &Scene, page: &Page) -> (String, (f32, f32)) {
        let point = self.paste_position(ctx);
        crate::canvas::insertion_point(scene, &page.id, point, self.canvas.selected_board(scene))
    }

    pub(super) fn paste_image(
        &mut self,
        ctx: &Context,
        scene: &Scene,
        page: &Page,
        raw: Arc<ColorImage>,
    ) {
        if !self.actor.can_edit() {
            return;
        }
        let (parent, (x, y)) = self.insertion_point(ctx, scene, page);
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

    pub(super) fn paste_clipboard(
        &mut self,
        ctx: &Context,
        scene: &Scene,
        page: &Page,
        text: String,
    ) {
        if !self.actor.can_edit() || text.is_empty() {
            return;
        }
        if text.starts_with(properties::MARKER) {
            self.paste_properties(ctx, text);
            return;
        }
        if text.starts_with(packet::MARKER) {
            let target = Target {
                selected: self
                    .canvas
                    .selected_board(scene)
                    .map(|item| item.layer.id.clone()),
                point: self.paste_position(ctx),
            };
            self.prepare_clipboard(ctx, move |view, index| {
                let doc = &view.state.document;
                let paste = Packet::decode(&text)?.place(
                    view,
                    &doc.pages[index],
                    &view.scenes[index],
                    Some(&target),
                )?;
                doc.apply(&paste.operations)?;
                Ok(Prepared::Insert(paste))
            });
            return;
        }
        let (parent, local) = self.insertion_point(ctx, scene, page);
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
