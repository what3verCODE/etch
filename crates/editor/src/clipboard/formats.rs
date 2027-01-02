//! Форматы подменю «Скопировать/Вставить как...» для выделенных слоёв.
use super::{Editor, Prepared};
use eframe::egui::{Button, ColorImage, Context, Ui};
use etch_core::{
    document::{Kind, Layer},
    scene::Scene,
};
use std::{collections::HashSet, sync::Arc};

#[derive(Clone, Copy)]
enum Content {
    Css,
    NestedCss,
    Text,
}

impl Editor {
    pub(super) fn formats_menu(&mut self, ui: &mut Ui, scene: &Scene) {
        if self.canvas.selection.is_empty() || !self.actor.can_inspect() {
            return;
        }
        let board = self.canvas.selection.iter().any(|id| {
            scene
                .get(id)
                .is_some_and(|item| matches!(item.layer.kind, Kind::Board { .. }))
        });
        ui.menu_button("Скопировать/Вставить как...", |ui| {
            for (name, format) in [
                ("Скопировать как CSS", Content::Css),
                ("Скопировать как CSS (вложенные слои)", Content::NestedCss),
            ] {
                if ui.button(name).clicked() {
                    self.copy_content(ui.ctx(), format);
                    ui.close();
                }
            }
            if ui.button("Скопировать как SVG").clicked() {
                self.copy_svg(ui.ctx(), self.page, self.canvas.selection.clone());
                ui.close();
            }
            if board
                && ui
                    .add_enabled(
                        self.canvas.selection.len() == 1,
                        Button::new("Скопировать как изображение"),
                    )
                    .clicked()
            {
                self.copy_board(ui.ctx());
                ui.close();
            }
            ui.separator();
            if ui.button("Скопировать как текст").clicked() {
                self.copy_content(ui.ctx(), Content::Text);
                ui.close();
            }
            self.properties_menu(ui, scene);
        });
        ui.separator();
    }

    fn copy_board(&mut self, ctx: &Context) {
        let [id] = self.canvas.selection.as_slice() else {
            return;
        };
        let id = id.clone();
        self.prepare_clipboard(ctx, move |view, page| {
            let document = &view.state.document;
            let scene = &view.scenes[page];
            if !scene
                .get(&id)
                .is_some_and(|item| matches!(item.layer.kind, Kind::Board { .. }))
            {
                return Err("Для копирования изображения выбери одну доску".into());
            }
            let export = etch_exchange::Export {
                page: &document.pages[page].id,
                layers: std::slice::from_ref(&id),
                size: etch_exchange::Size::Scale(2.),
            };
            let (size, rgba) = export.rgba_with_scene(document, |_| Ok(Arc::clone(scene)))?;
            Ok(Prepared::Board(ColorImage::from_rgba_unmultiplied(
                size, &rgba,
            )))
        });
    }

    fn copy_content(&mut self, ctx: &Context, content: Content) {
        let ids = self.canvas.selection.clone();
        self.prepare_clipboard(ctx, move |view, page| {
            let scene = &view.scenes[page];
            let mut selected = ids
                .iter()
                .filter_map(|id| scene.index_of(id))
                .collect::<Vec<_>>();
            if !matches!(content, Content::Css) {
                let mut seen: HashSet<_> = selected.iter().copied().collect();
                for id in &ids {
                    if let Some(item) = scene.get(id) {
                        append(&item.layer, scene, &mut selected, &mut seen);
                    }
                }
            }
            let (payload, message) = match content {
                Content::Css | Content::NestedCss => {
                    let mut css = String::new();
                    for i in selected {
                        crate::inspect::write_rule(&mut css, &scene.items[i], scene);
                    }
                    (css, "CSS скопирован")
                }
                Content::Text => {
                    // Текст копируется в порядке от верхнего слоя к нижнему.
                    selected.sort_unstable_by(|a, b| b.cmp(a));
                    let text = selected
                        .iter()
                        .filter_map(|&i| match &scene.items[i].layer.kind {
                            Kind::Text { text, .. } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    (text, "Текст скопирован")
                }
            };
            Ok(Prepared::Content { payload, message })
        });
    }
}

/// Сначала прямые дети, затем вложенные уровни каждой ветви. Повторно выбранный ребёнок уже учтён.
fn append(layer: &Layer, scene: &Scene, selected: &mut Vec<usize>, seen: &mut HashSet<usize>) {
    for child in layer.children() {
        if let Some(index) = scene.index_of(&child.id)
            && seen.insert(index)
        {
            selected.push(index);
        }
    }
    for child in layer.children() {
        append(child, scene, selected, seen);
    }
}
