use crate::{Editor, View, Zoom};
use etch_core::{
    document::{Kind, valid_id},
    protocol::{Thread, ThreadLink},
};

/// Адрес страницы и выбранных досок. Имена, локальный профиль и параметры подключения в адрес не входят.
pub struct WorkspaceLink {
    document: String,
    page: String,
    boards: Vec<String>,
    camera: Option<crate::workspace::Position>,
}

impl std::str::FromStr for WorkspaceLink {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        const INVALID: &str =
            "expected etch://document/DOCUMENT/page/PAGE with optional board-id parameters";
        let (value, camera) = if let Some((link, text)) = value.split_once(";camera=") {
            (link, Some(crate::workspace::Position::parse(text)?))
        } else {
            (value, None)
        };
        let target = value.strip_prefix("etch://document/").ok_or(INVALID)?;
        let (document, tail) = target.split_once("/page/").ok_or(INVALID)?;
        let (page, query) = tail
            .split_once('?')
            .map_or((tail, None), |(page, q)| (page, Some(q)));
        if !valid_id(document) || !valid_id(page) {
            return Err(INVALID.into());
        }
        let mut boards = Vec::new();
        if let Some(query) = query {
            let mut seen = std::collections::HashSet::new();
            for (index, pair) in query.split('&').enumerate() {
                if index >= crate::canvas::MAX_SELECTION {
                    return Err(crate::canvas::TOO_MANY.into());
                }
                let id = pair
                    .strip_prefix("board-id=")
                    .filter(|id| valid_id(id))
                    .ok_or(INVALID)?;
                if seen.insert(id) {
                    boards.push(id.to_owned());
                }
            }
        }
        Ok(Self {
            document: document.to_owned(),
            page: page.to_owned(),
            boards,
            camera,
        })
    }
}

impl WorkspaceLink {
    #[must_use]
    pub fn document(&self) -> &str {
        &self.document
    }

    /// Адрес проверяется целиком до смены страницы или выделения.
    fn resolve(self, view: &View) -> Result<Destination, String> {
        let document = &view.state.document;
        if document.id != self.document {
            return Err("document not found".into());
        }
        let index = document
            .pages
            .iter()
            .position(|page| page.id == self.page)
            .ok_or("page not found")?;
        if self.boards.is_empty() && self.camera.is_none() {
            return Ok(Destination::Page(self.page));
        }
        let scene = &view.scenes[index];
        for id in &self.boards {
            if !scene
                .get(id)
                .is_some_and(|item| matches!(item.layer.kind, Kind::Board { .. }))
            {
                return Err("board not found on this page".into());
            }
        }
        Ok(Destination::Selection {
            page: self.page,
            ids: self.boards,
            camera: self.camera,
        })
    }
}

impl Editor {
    /// Как в Penpot, дочерняя фигура указывает на ближайшую доску. Если цель вне доски, остаётся адрес страницы.
    pub(super) fn copy_workspace_link(&mut self, ctx: &eframe::egui::Context) {
        if !self.actor.can_inspect() {
            return;
        }
        if self.clipboard.is_some() {
            self.flash("Буфер обмена ещё занят");
            return;
        }
        if self.canvas.selection.len() > crate::canvas::MAX_SELECTION {
            self.flash(crate::canvas::TOO_MANY);
            return;
        }
        let document = &self.view.state.document;
        let page = &document.pages[self.page];
        let scene = &self.view.scenes[self.page];
        let mut link = format!("etch://document/{}/page/{}", document.id, page.id);
        let page_end = link.len();
        for id in &self.canvas.selection {
            let Some(item) = scene.get(id) else {
                self.flash("Выделенный слой больше недоступен");
                return;
            };
            let board = if matches!(item.layer.kind, Kind::Board { .. }) {
                &item.layer.id
            } else if let Some(parent) = crate::canvas::enclosing_board(scene, item) {
                parent
            } else {
                link.truncate(page_end);
                break;
            };
            link.push(if link.len() == page_end { '?' } else { '&' });
            link.push_str("board-id=");
            link.push_str(board);
        }
        if let Some(service) = &self.service {
            if let Some(viewport) = self.viewport {
                link.push_str(";camera=");
                link.push_str(&crate::workspace::Position::share(
                    self.canvas.camera,
                    viewport.size(),
                ));
            }
            link = service.link(&link);
        }
        ctx.copy_text(link);
    }
}

/// A startup target, resolved before the editor opens a document or previews a file.
pub enum Focus {
    Document,
    /// Only automatic resume may fall back to the file chooser on a read error.
    Resume(String),
    Import(std::path::PathBuf),
    Page(String),
    Layer(String),
    Thread(ThreadLink),
    Workspace(WorkspaceLink),
}

pub enum Destination {
    Document,
    Resume(String),
    Import(std::path::PathBuf),
    Page(String),
    Selection {
        page: String,
        ids: Vec<String>,
        camera: Option<crate::workspace::Position>,
    },
    Discussion(Box<Thread>),
}

impl Focus {
    pub(super) fn resolve(self, view: &View) -> Result<Destination, String> {
        match self {
            Self::Document => Ok(Destination::Document),
            Self::Workspace(link) => link.resolve(view),
            Self::Resume(id) => Ok(Destination::Resume(id)),
            Self::Import(path) => Ok(Destination::Import(path)),
            Self::Page(id) => {
                if view.state.document.pages.iter().any(|page| page.id == id) {
                    Ok(Destination::Page(id))
                } else {
                    Err("page not found".into())
                }
            }
            Self::Thread(link) => Ok(Destination::Discussion(Box::new(
                link.lookup(&view.state)?.clone(),
            ))),
            Self::Layer(id) => {
                let index = view
                    .scenes
                    .iter()
                    .position(|scene| scene.get(&id).is_some())
                    .ok_or("layer not found")?;
                Ok(Destination::Selection {
                    page: view.state.document.pages[index].id.clone(),
                    ids: vec![id],
                    camera: None,
                })
            }
        }
    }
}

impl Destination {
    pub(super) fn show(self, editor: &mut Editor, ctx: &eframe::egui::Context) {
        match self {
            Self::Document => (),
            Self::Resume(id) => editor.send(crate::Command::Open(id)),
            Self::Import(path) => editor.import_file(ctx, path, false),
            Self::Page(id) => editor.go_to(&id),
            Self::Discussion(thread) => editor.visit(&thread),
            Self::Selection { page, ids, camera } => {
                editor.go_to(&page);
                editor.canvas.selection = ids;
                editor.zoom = Some(camera.map_or(Zoom::Selected, Zoom::Restore));
            }
        }
    }
}
