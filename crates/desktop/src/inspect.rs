//! Read-only handoff for both the canvas and the prototype viewer.
mod css;
pub use css::write_rule;
mod measure;
mod paints;
pub use measure::{badge, distance_segment, distances, measured_rects, size_badge};
pub use paints::{fills, fragment_paints, outlines};

use crate::Editor;
use eframe::egui::{self, RichText, Ui};
use etch_core::{
    document::Kind,
    scene::{Item, Scene},
};

impl Editor {
    pub(super) fn inspect(&mut self, ui: &mut Ui, scene: &Scene) {
        let Some(item) = self.selected(scene) else {
            ui.colored_label(self.colors.dim, "Выбери один слой на холсте");
            return;
        };
        if let Some(message) = self.properties(ui, scene, item) {
            self.flash(message);
        }
    }

    pub(super) fn properties(
        &self,
        ui: &mut Ui,
        scene: &Scene,
        item: &Item,
    ) -> Option<&'static str> {
        let layer = &item.layer;
        let mut copied = None;
        ui.label(RichText::new(&layer.name).strong());
        ui.colored_label(self.colors.dim, &layer.id);
        ui.colored_label(
            self.colors.dim,
            format!(
                "{} + наведение для замеров",
                crate::style::keys(ui, egui::Modifiers::ALT)
            ),
        );
        let blocks = css::blocks(item, scene);
        if ui.button("Скопировать CSS").clicked() {
            let code = blocks
                .iter()
                .flat_map(|(_, rows)| rows)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n");
            ui.ctx().copy_text(code);
            copied = Some("CSS скопирован");
        }
        if let Kind::Text { text, options, .. } = &layer.kind {
            if ui.button("Скопировать текст").clicked() {
                ui.ctx().copy_text(text.clone());
                copied = Some("Текст скопирован");
            }
            if let Some(typography) = options
                .style
                .as_ref()
                .and_then(|id| self.view.state.document.typographies.get(id))
            {
                ui.label(format!("Стиль · {}", typography.name));
            }
        }
        if !layer.bindings.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(self.colors.dim, "Токены");
                for token in layer.bindings.values() {
                    if ui
                        .small_button(token.name())
                        .on_hover_text("Скопировать имя токена")
                        .clicked()
                    {
                        ui.ctx().copy_text(token.name().to_owned());
                        copied = Some("Имя токена скопировано");
                    }
                }
            });
        }
        if self.paint_chips(ui, layer) {
            copied = Some("Цвет скопирован");
        }
        for (title, rows) in blocks {
            if rows.is_empty() {
                continue;
            }
            ui.separator();
            ui.colored_label(self.colors.dim, title);
            for row in rows {
                let button = egui::Button::new(RichText::new(&row).monospace().size(12.))
                    .frame(false)
                    .wrap();
                if ui
                    .add(button)
                    .on_hover_text("Скопировать свойство")
                    .clicked()
                {
                    ui.ctx().copy_text(row);
                    copied = Some("Свойство скопировано");
                }
            }
        }
        if matches!(layer.kind, Kind::Image { .. } | Kind::Path { .. }) || layer.path().is_some() {
            ui.colored_label(
                self.colors.dim,
                "Для точного контура и изображений скопируй SVG",
            );
        }
        copied
    }
}
