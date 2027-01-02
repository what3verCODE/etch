//! Keep the exact camera and viewport size so resizing preserves its world-space center.
mod storage;

use crate::{Command, Editor, Focus, Preferences, Zoom, style};
use etch_core::{protocol::Actor, scene::Camera};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path, sync::mpsc::Sender};
pub use storage::{Save, last_document, remember_last};

#[derive(Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
    light: bool,
    preferences: Preferences,
}

impl Options {
    fn update(&mut self, before: Self, after: Self) {
        fn changed<T: Copy + PartialEq>(value: &mut T, old: T, new: T) {
            if old != new {
                *value = new;
            }
        }
        changed(&mut self.light, before.light, after.light);
        let (old, new) = (before.preferences, after.preferences);
        let stored = &mut self.preferences;
        changed(&mut stored.panels, old.panels, new.panels);
        changed(
            &mut stored.sidebar_width,
            old.sidebar_width,
            new.sidebar_width,
        );
        changed(&mut stored.rulers, old.rulers, new.rulers);
        changed(&mut stored.dynamic, old.dynamic, new.dynamic);
        changed(
            &mut stored.guides.visible,
            old.guides.visible,
            new.guides.visible,
        );
        changed(&mut stored.guides.snap, old.guides.snap, new.guides.snap);
        changed(&mut stored.guides.grids, old.guides.grids, new.guides.grids);
        changed(
            &mut stored.pixels.visible,
            old.pixels.visible,
            new.pixels.visible,
        );
        changed(&mut stored.pixels.snap, old.pixels.snap, new.pixels.snap);
    }
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Visit {
    id: String,
    page: String,
    cameras: HashMap<String, Position>,
}

pub struct Local {
    data: storage::Data,
    active: bool,
    finished: Sender<()>,
}

impl Local {
    pub fn load(last: &Path, focus: &Focus, role: Actor, finished: Sender<()>) -> Option<Self> {
        role.can_inspect().then(|| Self {
            data: storage::Data::load(last),
            active: matches!(focus, Focus::Document),
            finished,
        })
    }

    pub fn forget(&mut self, id: &str) {
        self.data.recent.retain(|visit| visit.id != id);
    }
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            panels: true,
            sidebar_width: None,
            rulers: true,
            dynamic: true,
            guides: crate::Guides {
                visible: true,
                snap: true,
                grids: true,
            },
            pixels: crate::Pixels {
                visible: true,
                snap: true,
            },
        }
    }
}

impl Editor {
    pub(super) fn created_document(
        &mut self,
        next: std::sync::Arc<crate::View>,
        ctx: &eframe::egui::Context,
    ) {
        if let Some(local) = &mut self.local {
            local.forget(&next.state.document.id);
        }
        self.replace_view(next, ctx);
    }

    pub(super) fn load_workspace(&mut self, local: Option<Local>, ctx: &eframe::egui::Context) {
        let Some(local) = local else { return };
        self.preferences = local.data.options.preferences;
        if self.light != local.data.options.light {
            self.light = local.data.options.light;
            self.colors = style::theme(ctx, self.light);
        }
        let active = local.active;
        self.local = Some(local);
        if active {
            let previous = self.page;
            self.restore_document();
            if self.page != previous {
                self.update_rows();
            }
        } else {
            self.preferences.panels = true;
        }
    }

    pub(super) fn restore_document(&mut self) {
        let Some(local) = &mut self.local else { return };
        if !local.active {
            self.preferences.panels = local.data.options.preferences.panels;
        }
        local.active = true;
        let doc = &self.view.state.document;
        if let Some(visit) = local.data.recent.iter().find(|item| item.id == doc.id) {
            for (i, page) in doc.pages.iter().enumerate() {
                if page.id == visit.page {
                    self.page = i;
                }
                if let Some(position) = visit.cameras.get(&page.id) {
                    self.cameras.insert(page.id.clone(), *position);
                }
            }
            self.restore_page();
        }
    }

    pub(super) fn save_workspace(&mut self) {
        if self.view.catalog_only
            || !self.actor.can_inspect()
            || self.access_revoked()
            || !self.local.as_ref().is_some_and(|local| local.active)
        {
            return;
        }
        self.remember_page();
        let Some(local) = &mut self.local else { return };
        let doc = &self.view.state.document;
        let visit = Visit {
            id: doc.id.clone(),
            page: doc.pages[self.page].id.clone(),
            cameras: doc
                .pages
                .iter()
                .filter_map(|page| {
                    self.cameras
                        .get(&page.id)
                        .map(|pos| (page.id.clone(), *pos))
                })
                .collect(),
        };
        let current = Options {
            light: self.light,
            preferences: self.preferences,
        };
        let options = (local.data.options != current).then_some((local.data.options, current));
        local.data.options = current;
        let previous = local.data.recent.iter().find(|row| row.id == visit.id);
        let visit = (previous != Some(&visit)).then_some(visit);
        if let Some(changed) = &visit {
            local.data.remember(changed.clone());
        } else if options.is_none() {
            return;
        }
        let job = Save {
            visit,
            options,
            finished: local.finished.clone(),
        };
        if let Err(error) = self.worker.send(Command::Workspace(Box::new(job))) {
            eprintln!("Не удалось сохранить рабочую область. {error}");
        }
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Position {
    x: f32,
    y: f32,
    zoom: f32,
    width: f32,
    height: f32,
}

impl Position {
    pub(super) fn share(camera: Camera, size: eframe::egui::Vec2) -> String {
        format!(
            "{},{},{},{},{}",
            camera.x, camera.y, camera.zoom, size.x, size.y
        )
    }

    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let mut values = text.split(',');
        let mut value = || {
            values
                .next()
                .and_then(|v| v.parse().ok())
                .ok_or("invalid camera")
        };
        let position = Self {
            x: value()?,
            y: value()?,
            zoom: value()?,
            width: value()?,
            height: value()?,
        };
        if values.next().is_some() || !position.valid() {
            return Err("invalid camera".into());
        }
        Ok(position)
    }

    fn valid(self) -> bool {
        self.x.abs() <= 20_000_000.
            && self.y.abs() <= 20_000_000.
            && (Camera::MIN_ZOOM..=Camera::MAX_ZOOM).contains(&self.zoom)
            && (1.0..=131_072.).contains(&self.width)
            && (1.0..=131_072.).contains(&self.height)
    }

    pub fn camera(self, size: eframe::egui::Vec2) -> etch_core::scene::Camera {
        let mut camera = etch_core::scene::Camera {
            x: self.x,
            y: self.y,
            zoom: self.zoom,
        };
        camera.pan((size.x - self.width) / 2., (size.y - self.height) / 2.);
        camera
    }
}

impl Editor {
    pub(super) fn remember_page(&mut self) {
        // Изоляция временная. В профиле остаётся вид страницы до её включения.
        if self.zoom.is_some() || self.isolation.is_some() {
            return;
        }
        let Some(area) = self.viewport else { return };
        let camera = self.canvas.camera;
        let position = Position {
            x: camera.x,
            y: camera.y,
            zoom: camera.zoom,
            width: area.width(),
            height: area.height(),
        };
        if position.valid() {
            self.cameras.insert(
                self.view.state.document.pages[self.page].id.clone(),
                position,
            );
        }
    }

    pub(super) fn restore_page(&mut self) {
        let id = &self.view.state.document.pages[self.page].id;
        self.zoom = Some(self.cameras.get(id).map_or(Zoom::Fit, |position| {
            self.canvas.camera.zoom = position.zoom;
            Zoom::Restore(*position)
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::{Camera, Position};
    use eframe::egui::vec2;

    #[test]
    fn shared_camera_preserves_zoom_and_center_across_viewport_sizes() {
        let camera = Camera {
            x: -150.,
            y: 100.,
            zoom: 2.,
        };
        let link = Position::share(camera, vec2(800., 400.));
        let next = Position::parse(&link)
            .expect("camera")
            .camera(vec2(600., 600.));
        assert_eq!(next.zoom.to_bits(), 2f32.to_bits());
        assert_eq!(next.x.to_bits(), (-100f32).to_bits());
        assert_eq!(next.y.to_bits(), 50f32.to_bits());
        for text in ["0,0,NaN,800,400", "0,0,2,0,400", "0,0,2,800,400,0", "0,0,2"] {
            assert!(Position::parse(text).is_err(), "{text}");
        }
    }
}
