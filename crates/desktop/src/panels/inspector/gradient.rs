mod palette;
use super::{Editor, Icon, Layer, PaintFields, Properties, Ui, decimal, egui};
use etch_core::gradient::{Fill, Gradient, Ramp, Stop};
use etch_core::tokens::Slot;

impl PaintFields<'_> {
    fn percent(&mut self, ui: &mut Ui, label: &str, value: &mut f32) {
        ui.horizontal(|ui| {
            ui.weak(label);
            if let Some((base, text)) =
                self.inspector
                    .field(ui, (self.id, label), &decimal(*value * 100.), self.base)
            {
                if let Ok(number) = text
                    .trim()
                    .trim_end_matches('%')
                    .replace(',', ".")
                    .parse::<f32>()
                {
                    self.base = base;
                    *value = number / 100.;
                } else {
                    self.invalid = true;
                }
            }
        });
    }

    fn stops(&mut self, ui: &mut Ui, ramp: &mut Ramp) {
        let allow_delete = ramp.stops.len() > 2;
        let mut removed = None;
        for (i, stop) in ramp.stops.iter_mut().enumerate() {
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    if allow_delete && ui.small_button("×").on_hover_text("Убрать точку").clicked()
                    {
                        removed = Some(i);
                    }
                    let id = format!("gradient-{}-{i}", self.id);
                    if let Some((base, color)) =
                        self.inspector.color(ui, &id, &stop.color, self.base)
                    {
                        stop.color = color;
                        self.base = base;
                    }
                });
                ui.columns(2, |cols| {
                    self.percent(&mut cols[0], "Позиция %", &mut stop.offset);
                    self.percent(&mut cols[1], "Альфа %", &mut stop.opacity);
                });
            });
        }
        if let Some(index) = removed {
            ramp.stops.remove(index);
        }
        if ramp.stops.len() < 64
            && ui.small_button("+  Цвет").clicked()
            && let Some(interval) = ramp
                .stops
                .windows(2)
                .max_by(|a, b| (a[1].offset - a[0].offset).total_cmp(&(b[1].offset - b[0].offset)))
        {
            ramp.stops.push(Stop {
                offset: f32::midpoint(interval[0].offset, interval[1].offset),
                color: interval[0].color.clone(),
                opacity: interval[0].opacity,
            });
        }
        ramp.stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    }

    fn geometry(&mut self, ui: &mut Ui, ramp: &mut Ramp, radial: bool) {
        ui.collapsing("Положение градиента", |ui| {
            ui.columns(2, |columns| {
                self.percent(&mut columns[0], "X1 %", &mut ramp.start[0]);
                self.percent(&mut columns[1], "Y1 %", &mut ramp.start[1]);
                self.percent(&mut columns[0], "X2 %", &mut ramp.end[0]);
                self.percent(&mut columns[1], "Y2 %", &mut ramp.end[1]);
            });
            if radial {
                self.percent(ui, "Ширина %", &mut ramp.width);
            }
        });
    }
}

/// Отсутствие заливок отличается от прозрачной заливки с активной областью попадания.
fn has_visible_row(layer: &Layer, linked: bool) -> bool {
    linked
        || layer.fill_opacity > 0.
        || !layer.fill_hit.is_visible()
        || layer.primary_image().is_some()
        || !layer.gradient.is_none()
        || !layer.additional_fills.is_empty()
}

impl PaintFields<'_> {
    pub(super) fn gradient(
        &mut self,
        ui: &mut Ui,
        fill: &str,
        gradient: &mut Gradient,
        target: &str,
    ) {
        ui.horizontal_wrapped(|ui| {
            let solid = ui.selectable_value(gradient, Gradient::None, "Цвет");
            solid.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Button,
                    ui.is_enabled(),
                    gradient.is_none(),
                    format!("Сплошной цвет {target}"),
                )
            });
            for (radial, name) in [(false, "Линейный"), (true, "Радиальный")] {
                let active =
                    matches!(gradient, Gradient::Radial(_)) == radial && !gradient.is_none();
                let control = ui.selectable_label(active, name);
                control.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::Button,
                        ui.is_enabled(),
                        active,
                        format!("{name} градиент {target}"),
                    )
                });
                if control.clicked() && !active {
                    *gradient = crate::style::gradient(fill, gradient, radial);
                }
            }
        });
        let radial = matches!(gradient, Gradient::Radial(_));
        if let Gradient::Linear(ramp) | Gradient::Radial(ramp) = gradient {
            self.geometry(ui, ramp, radial);
            self.stops(ui, ramp);
        }
    }

    fn paint(&mut self, ui: &mut Ui, fill: &mut Fill, scalable: bool, index: usize) {
        let before = fill.gradient.clone();
        if scalable {
            self.gradient(
                ui,
                &fill.color,
                &mut fill.gradient,
                &format!("заливки {}", index + 1),
            );
        }
        let mut changed = fill.gradient != before;
        if fill.gradient.is_none() {
            ui.horizontal(|ui| {
                if let Some((base, color)) =
                    self.inspector.color(ui, self.id, &fill.color, self.base)
                {
                    self.base = base;
                    fill.color = color;
                    changed = true;
                }
            });
        }
        if changed && fill.opacity == 0. {
            fill.opacity = 1.;
        }
        if index == 0 {
            self.percent(ui, "Заливка, %", &mut fill.opacity);
        } else {
            self.percent(ui, &format!("Заливка {}, %", index + 1), &mut fill.opacity);
        }
    }
}

impl super::Inspector {
    /// Те же поля заливки работают с видимым фрагментом, не меняя соседние буквы и слой.
    pub(super) fn text_paint(
        &mut self,
        ui: &mut Ui,
        layer: &Layer,
        revision: u64,
        current: etch_core::text::Appearance<'_>,
    ) -> Result<Option<crate::text_edit::Change>, String> {
        let mut next = Fill {
            image: None,
            color: current.fill.to_owned(),
            opacity: current.fill_opacity,
            gradient: current.gradient.clone(),
        };
        let mut fields = PaintFields {
            inspector: self,
            base: revision,
            id: &layer.id,
            invalid: false,
        };
        super::section_title(ui, "ЗАЛИВКА");
        ui.push_id((&layer.id, "selection-fill"), |ui| {
            fields.paint(ui, &mut next, true, 0);
        });
        if fields.invalid || !next.valid() || fields.base != revision {
            return Err("Проверь цвет, координаты и проценты заливки".into());
        }
        let color_changed = next.color != current.fill;
        let paint = color_changed || next.gradient != *current.gradient;
        let opacity = next.opacity.to_bits() != current.fill_opacity.to_bits();
        if paint || opacity {
            let color = next
                .gradient
                .ramp()
                .and_then(|r| r.stops.first())
                .map_or(next.color, |s| s.color.clone());
            Ok(Some(crate::text_edit::Change::Paint {
                color: paint.then_some(color),
                gradient: paint.then_some(next.gradient),
                opacity: opacity.then_some(next.opacity),
            }))
        } else {
            Ok(None)
        }
    }
}

enum Action {
    Add,
    Move(usize, usize),
    Remove(usize),
}

impl Action {
    /// Перемещение переносит всю краску вместе с её кадром, не переставляя остальных.
    fn apply(self, paints: &mut Vec<Fill>, linked: bool) {
        match self {
            Self::Add => paints.insert(
                usize::from(linked),
                Fill {
                    color: "#B1B2B5".into(),
                    opacity: 1.,
                    gradient: Gradient::None,
                    image: None,
                },
            ),
            Self::Move(source, target) => {
                let fill = paints.remove(source);
                paints.insert(target, fill);
            }
            Self::Remove(index) => {
                paints.remove(index);
            }
        }
    }
}

impl Editor {
    /// Редактирует точки и геометрию градиента выбранного диапазона без изменения соседей.
    fn fragment_gradient(&mut self, ui: &mut Ui, layer: &Layer, revision: u64) {
        let etch_core::document::Kind::Text { ranges, .. } = &layer.kind else {
            return;
        };
        if !ranges.iter().any(|r| !r.style.gradient.is_none()) {
            return;
        }
        ui.push_id((&layer.id, "fragment"), |ui| {
            ui.collapsing("Градиенты фрагментов", |ui| {
                let choices: Vec<_> = ranges
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| !r.style.gradient.is_none())
                    .collect();
                let mut selected = self
                    .inspector
                    .fragment
                    .as_ref()
                    .filter(|(id, _)| id == &layer.id)
                    .and_then(|(_, start)| choices.iter().position(|(_, r)| r.start == *start))
                    .unwrap_or_default();
                if egui::ComboBox::from_id_salt("range")
                    .show_index(ui, &mut selected, choices.len(), |i| {
                        let range = choices[i].1;
                        format!("Символы {}–{}", range.start + 1, range.end)
                    })
                    .changed()
                {
                    self.inspector.fragment = Some((layer.id.clone(), choices[selected].1.start));
                }
                let (index, range) = choices[selected];
                let id = format!("{}:range:{}-{}", layer.id, range.start, range.end);
                let mut fields = PaintFields {
                    inspector: &mut self.inspector,
                    base: revision,
                    id: &id,
                    invalid: false,
                };
                let color = range.style.fill.as_ref().unwrap_or(&layer.fill);
                let mut paint = range.style.gradient.clone();
                ui.push_id(&id, |ui| {
                    fields.gradient(ui, color, &mut paint, "фрагмента");
                });
                if fields.invalid || fields.base != revision || !paint.valid() {
                    self.error = Some("Проверь градиент и актуальность диапазона текста".into());
                    return;
                }
                if paint != range.style.gradient {
                    let mut next = ranges.clone();
                    let style = &mut next[index].style;
                    style.fill = Some(
                        paint
                            .ramp()
                            .and_then(|r| r.stops.first())
                            .map_or_else(|| color.clone(), |stop| stop.color.clone()),
                    );
                    style.gradient = paint;
                    self.update_field(
                        revision,
                        layer,
                        Properties {
                            ranges: Some(next),
                            ..Properties::default()
                        },
                    );
                }
            });
        });
    }

    /// У слоя без списка заливок остаётся только верхняя краска.
    fn single_paint(&mut self, ui: &mut Ui, layer: &Layer, base: &mut u64) -> Option<Fill> {
        super::section_title(ui, "ЗАЛИВКА");
        let mut fill = layer.primary_fill();
        let mut fields = PaintFields {
            inspector: &mut self.inspector,
            base: *base,
            id: &layer.id,
            invalid: false,
        };
        ui.push_id((&layer.id, "fill", 0), |ui| {
            fields.paint(ui, &mut fill, layer.supports_gradient(), 0);
        });
        if fields.invalid {
            self.error = Some("Проверь цвет, координаты и проценты заливки".into());
            return None;
        }
        *base = fields.base;

        Some(fill)
    }

    /// У текста остаются отдельные параметры фрагментов, у фигур — общий список заливок.
    pub(super) fn fill_controls(&mut self, ui: &mut Ui, layer: &Layer, revision: u64) {
        self.fragment_gradient(ui, layer, revision);
        let scalable = layer.supports_additional_fills();
        let linked = layer.bindings.contains_key(&Slot::Fill);
        let mut paints = Vec::with_capacity(layer.additional_fills.len() + 1);
        let mut base = revision;
        let mut removed = false;
        if scalable {
            if has_visible_row(layer, linked) {
                paints.push(layer.primary_fill());
                paints.extend_from_slice(&layer.additional_fills);
            }
            let mut action = palette::header(ui, self.colors, paints.len() <= Fill::MAX_ADDITIONAL);
            for (index, fill) in paints.iter_mut().enumerate() {
                let row = ui.push_id((&layer.id, "fill", index), |ui| {
                    self.shape_fill(ui, layer, fill, index, &mut base)
                });
                let Ok(change) = row.inner else {
                    self.error = Some("Проверь цвет, координаты и проценты заливки".into());
                    return;
                };
                if change.is_some() {
                    action = change;
                }
            }
            if paints.is_empty() && action.is_none() {
                return;
            }
            removed = matches!(action, Some(Action::Remove(0)));
            if let Some(action) = action {
                action.apply(&mut paints, linked);
            }
            if paints.is_empty() {
                paints.push(Fill {
                    color: layer.fill.clone(),
                    opacity: 0.,
                    gradient: Gradient::None,
                    image: None,
                });
            }
        } else {
            let Some(fill) = self.single_paint(ui, layer, &mut base) else {
                return;
            };
            paints.push(fill);
        }
        if paints.iter().any(|fill| !fill.valid()) {
            self.error = Some("Проверь цвет, координаты и проценты заливки".into());
            return;
        }
        let primary = paints.remove(0);
        let lower = paints != layer.additional_fills;
        let picture_changed = primary
            .image
            .as_deref()
            .map(etch_core::media::Image::source)
            != layer.primary_image();
        let detach_color = removed && linked;
        let color_changed = detach_color || primary.color != layer.fill;
        let paint_changed = color_changed || primary.gradient != layer.gradient;
        let alpha_changed = primary.opacity.to_bits() != layer.fill_opacity.to_bits();
        let mut fill_hit = !layer.fill_hit.is_visible();
        if scalable && alpha_changed && primary.opacity == 0. {
            fill_hit = !removed;
        } else if scalable && !layer.has_fill() {
            ui.checkbox(&mut fill_hit, "Принимать нажатия на прозрачной заливке");
        }
        let fill_hit = if fill_hit {
            etch_core::gradient::FillHit::Transparent
        } else {
            etch_core::gradient::FillHit::Visible
        };
        let changed_hit = fill_hit != layer.fill_hit;
        if lower || paint_changed || alpha_changed || changed_hit || picture_changed {
            self.update_field(
                base,
                layer,
                Properties {
                    fill_image: picture_changed
                        .then_some(etch_core::media::ImageChange(primary.image)),
                    fill: color_changed.then_some(primary.color),
                    gradient: paint_changed.then_some(primary.gradient),
                    fill_opacity: alpha_changed.then_some(primary.opacity),
                    fill_hit: changed_hit.then_some(fill_hit),
                    additional_fills: lower.then_some(paints),
                    ..Properties::default()
                },
            );
        }
    }
}
