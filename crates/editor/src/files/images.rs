//! Перед записью проверяем весь набор, после этого каждое фото можно отменить отдельно.
use super::{Job, read_image};
use crate::{
    After, Editor,
    canvas::{self, LayoutDrop},
};
use eframe::egui::Context;
use etch_core::{
    document::{Bounds, Document, Kind, Layer, ValidationCache, new_id},
    edit::Operation,
    layout::Layout,
    media,
    protocol::Snapshot,
};
use etch_exchange::Format;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

struct Destination {
    page: String,
    parent: String,
    center: (f32, f32),
}

pub struct Batch {
    document: String,
    page: String,
    base: u64,
    files: std::vec::IntoIter<(String, Vec<Operation>)>,
}

impl Batch {
    /// При смене страницы или чужой правке оставшиеся файлы не попадут на другую доску.
    pub fn insert(mut self, editor: &mut Editor) {
        let state = &editor.view.state;
        if self.document != state.document.id
            || self.page != state.document.pages[editor.page].id
            || self.base != state.revision
            || !editor.actor.can_edit()
        {
            editor.error =
                Some("Страница или доступ изменились. Добавление изображений остановлено.".into());
            return;
        }
        let Some((id, operations)) = self.files.next() else {
            return;
        };
        let base = self.base;
        let after = if self.files.len() == 0 {
            After::Select(vec![id])
        } else {
            self.base += 1;
            After::Images {
                id,
                next: Box::new(self),
            }
        };
        editor.edit_at(base, "Добавить изображение", operations, after);
    }
}

impl Editor {
    /// Фиксирует доску до фонового чтения. Точка внутри доски нужна только свободной раскладке.
    pub(super) fn place_images(&mut self, ctx: &Context, paths: Vec<PathBuf>, dropped: bool) {
        self.place(ctx, paths, dropped, read_image);
    }

    pub(super) fn place(
        &mut self,
        ctx: &Context,
        paths: Vec<PathBuf>,
        dropped: bool,
        read: impl Fn(&Path) -> Result<Arc<media::Raster>, String> + Send + 'static,
    ) {
        let Some(area) = self.viewport else {
            self.error = Some("Открой документ, чтобы добавить изображение".into());
            return;
        };
        let page = &self.view.state.document.pages[self.page];
        if !self.actor.can_edit() || page.library.is_some() {
            self.error = Some("Нет прав на добавление изображений на эту страницу".into());
            return;
        }
        let point = ctx
            .input(|i| i.pointer.hover_pos())
            .filter(|_| dropped)
            .unwrap_or_else(|| area.center());
        if !area.contains(point) {
            self.error = Some("Перетащи изображение на холст".into());
            return;
        }
        let point = self.canvas.world(area, point);
        let scene = self.active_scene();
        let board = match LayoutDrop::destination(&scene, point, true) {
            Ok((board, _)) => board,
            Err(reason) => {
                self.error = Some(reason.into());
                return;
            }
        };
        let destination = Destination {
            page: page.id.clone(),
            parent: board.map_or(&page.id, |board| &board.layer.id).clone(),
            center: board.map_or(point, |board| board.local(point)),
        };
        let state = Arc::clone(&self.view.state);
        self.work(ctx, true, move || destination.prepare(&paths, &state, read));
    }
}

impl Destination {
    /// Сначала проверяет файлы и лимиты документа на черновой копии. Одинаковые байты хранятся один раз.
    fn prepare(
        self,
        paths: &[PathBuf],
        state: &Snapshot,
        read: impl Fn(&Path) -> Result<Arc<media::Raster>, String>,
    ) -> Result<Job, String> {
        if paths.len() > canvas::MAX_SELECTION {
            return Err(canvas::TOO_MANY.into());
        }
        let mut document = state.document.clone();
        let mut cache = ValidationCache::default();
        let mut files = Vec::with_capacity(paths.len());
        let mut bytes = document
            .images
            .values()
            .map(|image| image.encoded().len())
            .sum::<usize>();
        let mut pixels = document
            .images
            .values()
            .map(|image| image.pixels())
            .sum::<u64>();
        for path in paths {
            let mut operations = Vec::new();
            let file = path
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or("Изображение");
            if !matches!(
                Format::from_path(path),
                Ok(Format::Png | Format::Jpeg | Format::Webp)
            ) {
                return Err(format!(
                    "Перенеси «{file}» отдельно. Вместе можно добавить только PNG, JPEG и WebP"
                ));
            }
            let image = read(path).map_err(|why| format!("Не удалось добавить «{file}». {why}"))?;
            let size = image.dimensions();
            let asset = if let Some((id, _)) = document
                .images
                .iter()
                .find(|(_, candidate)| candidate.encoded() == image.encoded())
            {
                id.clone()
            } else {
                bytes += image.encoded().len();
                pixels += image.pixels();
                if bytes > media::MAX_BYTES * 4 / 3 || pixels > media::MAX_PIXELS {
                    return Err(format!(
                        "С файлом «{file}» изображения документа превысят предел 12 МиБ или 32 Мп"
                    ));
                }
                let id = new_id();
                operations.push(Operation::AddImage {
                    id: id.clone(),
                    image,
                });
                id
            };
            let mut layer = self.layer(path, size, asset);
            let index = self.position(&document, &mut layer, &mut operations)?;
            let id = layer.id.clone();
            operations.push(Operation::Insert {
                parent: self.parent.clone(),
                layer: Arc::new(layer),
                index,
            });
            document = document.apply_with_cache(&operations, &mut cache)?.document;
            files.push((id, operations));
        }
        Ok(Job::Images(Batch {
            document: document.id,
            page: self.page,
            base: state.revision,
            files: files.into_iter(),
        }))
    }

    /// В Flex новый слой всегда сверху в дереве. В Grid занимаем первое свободное место.
    fn position(
        &self,
        document: &Document,
        layer: &mut Layer,
        operations: &mut Vec<Operation>,
    ) -> Result<Option<usize>, String> {
        let Some(board) = document.layer(&self.parent) else {
            return Ok(None);
        };
        if !matches!(board.layout, Layout::Grid { .. }) {
            return Ok(None);
        }
        let (cell, change) = LayoutDrop::append_grid(board, document)?;
        operations.extend(change);
        layer.item.cell = Some(cell);
        Ok(Some(0))
    }

    /// Размещает слой по центру исходной точки сброса с округлением до целых пикселей.
    fn layer(&self, path: &Path, [width, height]: [f32; 2], asset: String) -> Layer {
        let (x, y) = self.center;
        // Для отрицательных координат ровно половина пикселя округляется вверх, как в Math.round.
        let origin = |center: f32, length: f32| (center - length / 2. + 0.5).floor();
        let bounds = Bounds::new(origin(x, width), origin(y, height), width, height);
        let name = path
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or("Изображение");
        let kind = Kind::Image {
            asset,
            fit: media::Fit::Cover,
        };
        Layer::new(&new_id(), name, kind, bounds, "#FFFFFF")
    }
}
