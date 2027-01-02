use super::{Editor, Inspector, Layer, Properties, Ui, decimal, section_title};
use etch_core::effects::{Blend, Blur, Effects, Shadow, Style};

struct Fields<'a> {
    inspector: &'a mut Inspector,
    base: u64,
    invalid: bool,
}

impl Fields<'_> {
    fn number(&mut self, ui: &mut Ui, id: &str, label: &str, value: &mut f32) {
        ui.horizontal(|ui| {
            ui.weak(label);
            if let Some((base, text)) =
                self.inspector
                    .field(ui, (id, label), &decimal(*value), self.base)
            {
                match text
                    .trim()
                    .trim_end_matches('%')
                    .replace(',', ".")
                    .parse::<f32>()
                {
                    Ok(n) if n.is_finite() => {
                        *value = n;
                        self.base = base;
                    }
                    _ => self.invalid = true,
                }
            }
        });
    }

    fn blur(&mut self, ui: &mut Ui, id: &str, label: &str, blur: &mut Blur) -> bool {
        let remove = ui
            .horizontal_wrapped(|ui| {
                let label = if blur.hidden {
                    "Показать размытие"
                } else {
                    "Скрыть размытие"
                };
                if ui.small_button(label).clicked() {
                    blur.hidden = !blur.hidden;
                }
                ui.small_button("Убрать размытие").clicked()
            })
            .inner;
        self.number(ui, id, label, &mut blur.radius);
        remove
    }

    fn shadow(&mut self, ui: &mut Ui, id: &str, shadow: &mut Shadow) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut shadow.style, Style::Drop, "Снаружи");
            ui.selectable_value(&mut shadow.style, Style::Inner, "Внутри");
        });
        ui.collapsing("Цвет и параметры тени", |ui| {
            ui.horizontal(|ui| {
                if let Some((base, color)) = self.inspector.color(ui, id, &shadow.color, self.base)
                {
                    self.base = base;
                    shadow.color = color;
                }
            });
            let mut percent = shadow.opacity * 100.;
            let current = percent;
            self.number(ui, id, "Непрозрачность, %", &mut percent);
            if current.to_bits() != percent.to_bits() {
                shadow.opacity = percent / 100.;
            }
            ui.columns(2, |cols| {
                self.number(&mut cols[0], id, "X", &mut shadow.x);
                self.number(&mut cols[1], id, "Y", &mut shadow.y);
            });
            self.number(ui, id, "Размытие", &mut shadow.blur);
            self.number(ui, id, "Расширение", &mut shadow.spread);
        });
    }

    fn stack(&mut self, ui: &mut Ui, layer: &Layer, effects: &mut Effects) {
        section_title(ui, "ЭФФЕКТЫ");
        let blend = eframe::egui::ComboBox::from_label("Наложение")
            .selected_text(effects.blend.css())
            .show_ui(ui, |ui| {
                for mode in Blend::ALL {
                    ui.selectable_value(&mut effects.blend, mode, mode.css());
                }
            })
            .response;
        blend.widget_info(|| {
            eframe::egui::WidgetInfo::labeled(
                eframe::egui::Role::ComboBox,
                blend.enabled(),
                "Наложение",
            )
        });
        ui.horizontal_wrapped(|ui| {
            if effects.shadows.len() < Effects::MAX_SHADOWS && ui.small_button("+ Тень").clicked()
            {
                effects.shadows.insert(0, Shadow::default());
            }
            if effects.background_blur.is_none() && ui.small_button("+ Размытие фона").clicked()
            {
                effects.background_blur = Some(Blur::default());
            }
            if effects.blur.is_none() && ui.small_button("+ Размытие").clicked() {
                effects.blur = Some(Blur::default());
            }
        });
        if let Some(blur) = &mut effects.blur
            && self.blur(ui, &layer.id, "Размытие слоя", blur)
        {
            effects.blur = None;
        }
        if let Some(blur) = &mut effects.background_blur
            && self.blur(ui, &layer.id, "Размытие фона", blur)
        {
            effects.background_blur = None;
        }
        let count = effects.shadows.len();
        let mut removed = None;
        let mut swap = None;
        for (i, shadow) in effects.shadows.iter_mut().enumerate() {
            ui.push_id(i, |ui| {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    let label = if shadow.hidden {
                        "Показать тень"
                    } else {
                        "Скрыть тень"
                    };
                    if ui.small_button(label).clicked() {
                        shadow.hidden = !shadow.hidden;
                    }
                    if ui.small_button("Убрать тень").clicked() {
                        removed = Some(i);
                    }
                    if i > 0 && ui.small_button("↑").on_hover_text("Тень выше").clicked()
                    {
                        swap = Some(i - 1);
                    }
                    if i + 1 < count && ui.small_button("↓").on_hover_text("Тень ниже").clicked()
                    {
                        swap = Some(i);
                    }
                });
                self.shadow(ui, &format!("shadow-{}-{i}", layer.id), shadow);
            });
        }
        if let Some(i) = removed {
            effects.shadows.remove(i);
        } else if let Some(i) = swap {
            effects.shadows.swap(i, i + 1);
        }
    }
}

impl Editor {
    pub(super) fn effect_controls(&mut self, ui: &mut Ui, layer: &Layer, revision: u64) {
        let mut effects = layer.effects.clone();
        let mut fields = Fields {
            inspector: &mut self.inspector,
            base: revision,
            invalid: false,
        };
        ui.push_id((&layer.id, "effects"), |ui| {
            fields.stack(ui, layer, &mut effects);
        });
        if fields.invalid
            || !effects.shadows.iter().all(Shadow::valid)
            || !effects.background_blur.is_none_or(Blur::valid)
            || !effects.blur.is_none_or(Blur::valid)
        {
            self.error = Some("Проверь цвет, непрозрачность (0–100 %), смещение (±100000), размытие (0–1024) и расширение (±1024)".into());
        } else if effects != layer.effects {
            let base = fields.base;
            self.update_field(
                base,
                layer,
                Properties {
                    effects: Some(effects),
                    ..Properties::default()
                },
            );
        }
    }
}
