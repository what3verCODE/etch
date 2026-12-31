use crate::{Editor, View, Zoom};
use etch_core::protocol::{Thread, ThreadLink};

/// A startup target, resolved before the editor opens a document or previews a file.
pub enum Focus {
    Document,
    /// Only automatic resume may fall back to the file chooser on a read error.
    Resume(String),
    Import(std::path::PathBuf),
    Page(String),
    Layer(String),
    Thread(ThreadLink),
}

pub enum Destination {
    Document,
    Resume(String),
    Import(std::path::PathBuf),
    Page(String),
    Layer {
        page: String,
        id: String,
        center: (f32, f32),
    },
    Discussion(Box<Thread>),
}

impl Focus {
    pub(super) fn resolve(self, view: &View) -> Result<Destination, String> {
        match self {
            Self::Document => Ok(Destination::Document),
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
                let (index, item) = view
                    .scenes
                    .iter()
                    .enumerate()
                    .find_map(|(index, scene)| scene.get(&id).map(|item| (index, item)))
                    .ok_or("layer not found")?;
                Ok(Destination::Layer {
                    page: view.state.document.pages[index].id.clone(),
                    id,
                    center: item.bounds.center(),
                })
            }
        }
    }
}

impl Destination {
    pub(super) const fn center(&self) -> (f32, f32) {
        match self {
            Self::Layer { center, .. } => *center,
            Self::Document
            | Self::Resume(_)
            | Self::Page(_)
            | Self::Discussion(_)
            | Self::Import(_) => (4160., 2560.),
        }
    }

    pub(super) fn show(self, editor: &mut Editor, navigation: bool, ctx: &eframe::egui::Context) {
        match self {
            Self::Document => (),
            Self::Resume(id) => editor.send(crate::Command::Open(id)),
            Self::Import(path) => editor.import_file(ctx, path, false),
            Self::Page(id) => editor.go_to(&id),
            Self::Discussion(thread) => editor.visit(&thread),
            Self::Layer { page, id, .. } => {
                editor.go_to(&page);
                if !navigation {
                    editor.canvas.selection = vec![id];
                    editor.zoom = Some(Zoom::Selected);
                }
            }
        }
    }
}
