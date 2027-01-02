use super::{Editor, Inspector, Item, Properties, Scene, Ui};
use crate::panels::layout::choose;
use etch_core::exports::{Format, Preset, Size};
use etch_exchange::Export;
use std::str::FromStr;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Units {
    Scale,
    Width,
    Height,
    Exact,
}

struct Controls<'a> {
    inspector: &'a mut Inspector,
    item: &'a Item,
    scene: &'a Scene,
    page: &'a str,
    revision: u64,
    index: usize,
    problem: Option<&'static str>,
}

impl Controls<'_> {
    fn label(&self, name: &str) -> String {
        if self.index == 0 {
            name.into()
        } else {
            format!("{name} №{}", self.index + 1)
        }
    }

    fn input(&mut self, ui: &mut Ui, label: &str, current: &str) -> Option<String> {
        ui.horizontal(|ui| {
            ui.weak(label);
            let draft = self.inspector.entry(
                ui,
                (&self.item.layer.id, &self.label(label)),
                Some(current),
                self.revision,
                &[self.item],
            )?;
            if self.revision != draft.base
                && draft
                    .layers
                    .first()
                    .is_none_or(|old| old.exports != self.item.layer.exports)
            {
                self.problem = Some("Настройки экспорта уже изменились. Проверь новые значения.");
                return None;
            }
            Some(draft.value)
        })
        .inner
    }

    fn number<T: FromStr + ToString>(&mut self, ui: &mut Ui, label: &str, value: &mut T) {
        if let Some(input) = self.input(ui, label, &value.to_string()) {
            match input.trim().replace(',', ".").parse() {
                Ok(next) => *value = next,
                Err(_) => self.problem = Some("Проверь число в настройках экспорта."),
            }
        }
    }

    fn dimensions(&self, size: Size) -> Option<[u16; 2]> {
        Export {
            page: self.page,
            layers: std::slice::from_ref(&self.item.layer.id),
            size,
        }
        .dimensions(self.scene)
        .ok()
    }

    fn size(&mut self, ui: &mut Ui, size: &mut Size) {
        let current = match size {
            Size::Scale(_) => Units::Scale,
            Size::Width(_) => Units::Width,
            Size::Height(_) => Units::Height,
            Size::Exact(_, _) => Units::Exact,
        };
        let mut next = current;
        choose(
            ui,
            &self.label("Размер файла"),
            &mut next,
            &[
                (Units::Scale, "Масштаб"),
                (Units::Width, "По ширине"),
                (Units::Height, "По высоте"),
                (Units::Exact, "Точно"),
            ],
        );
        if next != current {
            let [w, h] = self.dimensions(*size).unwrap_or([256, 256]);
            *size = match next {
                Units::Scale => Size::default(),
                Units::Width => Size::Width(w),
                Units::Height => Size::Height(h),
                Units::Exact => Size::Exact(w, h),
            };
        }
        match size {
            Size::Scale(k) => self.number(ui, "Масштаб, ×", k),
            Size::Width(x) => self.number(ui, "Ширина, px", x),
            Size::Height(y) => self.number(ui, "Высота, px", y),
            Size::Exact(x, y) => {
                self.number(ui, "Ширина, px", x);
                self.number(ui, "Высота, px", y);
            }
        }
    }

    fn quality(&mut self, ui: &mut Ui, preset: &mut Preset) {
        if !preset.format.supports_quality() {
            preset.quality = None;
            return;
        }
        if preset.format == Format::Webp {
            let mut lossless = preset.quality.is_none();
            if ui
                .checkbox(&mut lossless, self.label("Без потерь"))
                .changed()
            {
                preset.quality = (!lossless).then_some(Format::DEFAULT_JPEG_QUALITY);
            }
            if lossless {
                return;
            }
        }
        let mut quality = preset.quality.unwrap_or(Format::DEFAULT_JPEG_QUALITY);
        let old = quality;
        self.number(ui, "Качество, %", &mut quality);
        if quality != old {
            preset.quality = Some(quality);
        }
    }

    fn row(&mut self, ui: &mut Ui, preset: &mut Preset, index: usize) -> bool {
        self.index = index;
        ui.separator();
        let remove = ui
            .horizontal(|ui| {
                ui.label(format!("№{}", index + 1));
                if let Some([w, h]) = self.dimensions(preset.size) {
                    ui.weak(format!("{w} × {h} px"));
                } else {
                    ui.colored_label(ui.visuals().error_fg_color, "Проверь размер");
                }
                ui.small_button(self.label("Удалить формат")).clicked()
            })
            .inner;
        choose(
            ui,
            &self.label("Формат файла"),
            &mut preset.format,
            &[
                (Format::Png, "PNG"),
                (Format::Jpeg, "JPEG"),
                (Format::Webp, "WebP"),
                (Format::Svg, "SVG"),
                (Format::Pdf, "PDF"),
            ],
        );
        self.quality(ui, preset);
        self.size(ui, &mut preset.size);
        if let Some(suffix) = self.input(ui, "Суффикс", &preset.suffix) {
            preset.suffix = suffix;
        }
        remove
    }
}

impl Editor {
    pub(super) fn preset_controls(&mut self, ui: &mut Ui, item: &Item, scene: &Scene) {
        let layer = &item.layer;
        let mut next = layer.exports.clone();
        ui.horizontal(|ui| {
            ui.weak("ЭКСПОРТ");
            if next.len() < Preset::MAX_PER_LAYER
                && ui
                    .small_button("+ Формат")
                    .on_hover_text("Сохранить на слое формат, размер и суффикс для экспорта в ZIP")
                    .clicked()
            {
                next.push(Preset {
                    format: Format::Png,
                    size: Size::default(),
                    suffix: String::new(),
                    quality: None,
                });
            }
        });
        if next.is_empty() {
            return;
        }
        let mut controls = Controls {
            inspector: &mut self.inspector,
            item,
            scene,
            page: &self.view.state.document.pages[self.page].id,
            revision: self.view.state.revision,
            problem: None,
            index: 0,
        };
        let mut removed = None;
        for (index, preset) in next.iter_mut().enumerate() {
            ui.push_id(("export", &layer.id, index), |ui| {
                if controls.row(ui, preset, index) {
                    removed = Some(index);
                }
            });
        }
        if let Some(index) = removed {
            next.remove(index);
        }
        if let Some(message) = controls.problem {
            self.flash(message);
        } else if next.iter().any(|p| p.validate().is_err()) {
            self.flash(
                "Проверь размер, качество (1–100) и суффикс (до 48 байт, без разделителей пути).",
            );
        } else if layer.exports != next {
            self.set(
                &layer.id,
                Properties {
                    exports: Some(next),
                    ..Properties::default()
                },
            );
        }
    }
}
