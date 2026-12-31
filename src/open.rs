use etch_core::{
    document::Document,
    protocol::{Action, Actor, ThreadLink, Write},
};
use etch_desktop::{Focus, Measurement};
use std::{fs, path::PathBuf};

#[derive(Default)]
pub struct Open {
    pub document: Option<String>,
    pub file: Option<PathBuf>,
    pub thread: Option<ThreadLink>,
    pub benchmark: bool,
    pub page: Option<String>,
    pub layer: Option<String>,
    pub measurement: Option<Measurement>,
}

impl Open {
    pub const fn is_empty(&self) -> bool {
        self.document.is_none()
            && self.file.is_none()
            && self.page.is_none()
            && self.thread.is_none()
            && self.layer.is_none()
            && !self.benchmark
            && self.measurement.is_none()
    }

    pub const fn measure(&mut self, mode: Measurement) -> Result<(), &'static str> {
        if self.measurement.is_some() {
            return Err("select one measurement mode");
        }
        self.measurement = Some(mode);
        Ok(())
    }

    pub fn launch(mut self, profile: PathBuf, actor: Actor) -> Result<(), String> {
        let resume = self.is_empty();
        if let Some(path) = self.file.take() {
            if self.measurement.is_some() {
                return Err("measurement requires a saved document".into());
            }
            if !self.is_empty() {
                return Err("select one file or document to open".into());
            }
            return Self::preview(path, profile, actor);
        }
        let Self {
            document: requested,
            thread,
            benchmark,
            page,
            layer,
            measurement,
            file: _,
        } = self;
        let navigation = matches!(measurement, Some(Measurement::Navigation(_)));
        if [requested.is_some(), thread.is_some(), benchmark]
            .into_iter()
            .filter(|v| *v)
            .count()
            > 1
        {
            return Err("select one of --document ID, --thread LINK or --benchmark".into());
        }
        if layer.is_some() && page.is_some() {
            return Err("select one of --page ID or --layer ID".into());
        }
        if (layer.is_some() || page.is_some()) && requested.is_none() {
            return Err("--page and --layer require --document ID".into());
        }
        if navigation && (thread.is_some() || (requested.is_some() && layer.is_none())) {
            return Err("use --measure with --benchmark or --document ID --layer ID".into());
        }
        let last = profile.join("last-document");
        let mut client = etch_server::connect(profile.clone(), actor)?;
        let identity = client.identity()?;
        let documents = client.list()?;
        if !identity.role.can_inspect()
            && (layer.is_some() || page.is_some() || thread.is_some() || measurement.is_some())
        {
            return Err("forbidden: presentation only".into());
        }
        let mut id = if benchmark || (navigation && requested.is_none()) {
            if !documents.iter().any(|d| d.id == "benchmark") {
                client.write(Write {
                    document: "benchmark".into(),
                    key: "benchmark".into(),
                    action: Action::Create {
                        document: Document::benchmark(),
                        project: None,
                    },
                })?;
            }
            Some("benchmark".to_owned())
        } else if let Some(address) = &thread {
            Some(address.document().to_owned())
        } else if let Some(id) = requested {
            Some(id)
        } else {
            let saved = etch_desktop::last_document(&last).unwrap_or_else(|| "studio".to_owned());
            documents
                .iter()
                .find(|d| d.id == saved)
                .or_else(|| documents.first())
                .map(|doc| doc.id.clone())
        };
        let focus = match (thread, layer, page) {
            (Some(link), _, _) => Focus::Thread(link),
            (_, Some(id), _) => Focus::Layer(id),
            (_, _, Some(id)) => Focus::Page(id),
            _ if resume => id.take().map_or(Focus::Document, Focus::Resume),
            _ => Focus::Document,
        };
        etch_desktop::run(
            client,
            id.as_deref(),
            identity,
            last,
            measurement,
            focus,
            invitations(profile),
        )
    }

    fn preview(path: PathBuf, profile: PathBuf, actor: Actor) -> Result<(), String> {
        let metadata = fs::metadata(&path).map_err(|e| format!("cannot open design: {e}"))?;
        if !metadata.is_file() {
            return Err("expected a design file".into());
        }
        let mut client = etch_server::connect(profile.clone(), actor)?;
        let identity = client.identity()?;
        if !identity.role.can_edit() {
            return Err("forbidden: cannot import a design".into());
        }
        etch_desktop::run(
            client,
            None,
            identity,
            profile.join("last-document"),
            None,
            Focus::Import(path),
            invitations(profile),
        )
    }
}

fn invitations(profile: PathBuf) -> Box<etch_desktop::Invite> {
    Box::new(move |before, scope, role, name, path| {
        etch_server::invite_at(&profile, before, scope, role, name, path)
    })
}
