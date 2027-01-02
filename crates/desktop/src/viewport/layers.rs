//! Один кадр неподвижной сцены. Рамки, курсоры, выделение и обсуждения рисуются отдельно.
use crate::{Editor, Preferences, worker::View};
use eframe::egui::{Color32, FontId, Galley, Rect, Ui, epaint::ClippedShape};
use etch_core::scene::{Camera, Scene};
use std::sync::{Arc, Weak};

const MIN_VISIBLE: usize = 1024;
const MAX_SHAPES: usize = 100_000;

pub struct Layers {
    owner: Weak<View>,
    scene: Weak<Scene>,
    atlas: Weak<Galley>,
    camera: Camera,
    area: Rect,
    clip: Rect,
    preferences: Preferences,
    shapes: Vec<ClippedShape>,
}

impl Layers {
    /// На ходу сохраняем только параметры. Команды копируем при повторной отрисовке той же области.
    pub(super) fn paint(
        previous: Option<Self>,
        ui: &Ui,
        editor: &Editor,
        scene: &Arc<Scene>,
        count: usize,
        draw: impl FnOnce(),
    ) -> Option<Self> {
        let painter = ui.painter();
        if count < MIN_VISIBLE
            || editor.canvas.gesture.is_some()
            || editor.canvas.pending.is_some()
            || editor
                .canvas
                .grid
                .as_ref()
                .is_some_and(|grid| grid.preview.is_some())
            || editor.inline.is_some()
            || !ui.is_enabled()
            || !painter.is_visible()
            || painter.opacity() < 1.
        {
            draw();
            return None;
        }
        // При очистке атласа egui сбрасывает все Galley. Слабая ссылка на пустую строку
        // позволяет обнаружить смену атласа без копирования его пикселей или загрузки новых глифов.
        let atlas = painter.layout_no_wrap(String::new(), FontId::default(), Color32::WHITE);
        let id = painter.layer_id();
        let Some(mut saved) = previous.filter(|last| {
            last.owner.as_ptr() == Arc::as_ptr(&editor.view)
                && last.scene.as_ptr() == Arc::as_ptr(scene)
                && last.atlas.as_ptr() == Arc::as_ptr(&atlas)
                && last.camera == editor.canvas.camera
                && last.area == ui.max_rect()
                && last.clip == painter.clip_rect()
                && last.preferences == editor.preferences
        }) else {
            draw();
            return Some(Self {
                owner: Arc::downgrade(&editor.view),
                scene: Arc::downgrade(scene),
                atlas: Arc::downgrade(&atlas),
                camera: editor.canvas.camera,
                area: ui.max_rect(),
                clip: painter.clip_rect(),
                preferences: editor.preferences,
                shapes: Vec::new(),
            });
        };
        if !saved.shapes.is_empty() {
            ui.ctx().graphics_mut(|graphics| {
                let list = graphics.entry(id);
                for entry in &saved.shapes {
                    list.add(entry.clip_rect, entry.shape.clone());
                }
            });
            return Some(saved);
        }
        let start = ui
            .ctx()
            .graphics(|graphics| graphics.get(id).map_or(0, |list| list.next_idx().0));
        draw();
        saved.shapes = ui.ctx().graphics(|graphics| {
            let entries = graphics.get(id)?.all_entries().skip(start);
            // Не удерживаем произвольно большие списки и чужие преобразования.
            if entries.len() > MAX_SHAPES {
                return None;
            }
            entries
                .map(|entry| {
                    (entry.transform_after_tessellation
                        == eframe::egui::emath::TSTransform::IDENTITY)
                        .then(|| entry.clone())
                })
                .collect::<Option<Vec<_>>>()
        })?;
        Some(saved)
    }
}
