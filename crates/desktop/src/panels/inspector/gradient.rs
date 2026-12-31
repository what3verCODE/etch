use super::{Editor, Icon, Inspector, Layer, Properties, Ui, decimal, egui};
use crate::style::Palette;
use etch_core::gradient::{Fill, Gradient, Ramp, Stop};
use etch_core::tokens::Slot;

fn initial(color: &str, radial: bool) -> Ramp {
    Ramp {
        start: if radial { [0.5, 0.5] } else { [0., 0.5] },
        end: [1., 0.5],
        width: 1.,
        stops: vec![
            Stop {
                offset: 0.,
                color: color.into(),
                opacity: 1.,
            },
            Stop {
                offset: 1.,
                color: if color.eq_ignore_ascii_case("#FFFFFF") {
                    "#101112"
                } else {
                    "#FFFFFF"
                }
                .into(),
                opacity: 1.,
            },
        ],
    }
}

struct Fields<'a> {
    inspector: &'a mut Inspector,
    base: u64,
    id: &'a str,
    invalid: bool,
}

impl Fields<'_> {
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

impl Fields<'_> {
    fn gradient(&mut self, ui: &mut Ui, fill: &str, gradient: &mut Gradient) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(gradient, Gradient::None, "Цвет");
            for (radial, name) in [(false, "Линейный"), (true, "Радиальный")] {
                let active =
                    matches!(gradient, Gradient::Radial(_)) == radial && !gradient.is_none();
                if ui.selectable_label(active, name).clicked() && !active {
                    let mut ramp = initial(fill, radial);
                    if let Some(current) = gradient.ramp() {
                        ramp.stops.clone_from(&current.stops);
                    }
                    *gradient = if radial {
                        Gradient::Radial(ramp)
                    } else {
                        Gradient::Linear(ramp)
                    };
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
            self.gradient(ui, &fill.color, &mut fill.gradient);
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

enum Action {
    Add(usize),
    Swap(usize, usize),
    Remove(usize),
}

impl Action {
    fn apply(self, paints: &mut Vec<Fill>) {
        match self {
            Self::Add(index) => paints.insert(
                index,
                Fill {
                    color: "#B1B2B5".into(),
                    opacity: 1.,
                    gradient: Gradient::None,
                },
            ),
            Self::Swap(a, b) => paints.swap(a, b),
            Self::Remove(i) => {
                paints.remove(i);
            }
        }
    }
}

fn header(
    ui: &mut Ui,
    colors: Palette,
    index: usize,
    count: usize,
    scalable: bool,
    linked: bool,
) -> Option<Action> {
    ui.add_space(6.);
    ui.horizontal(|ui| {
        let n = index + 1;
        let first_movable = usize::from(linked);
        let label = if count == 1 {
            "ЗАЛИВКА".to_owned()
        } else {
            format!("ЗАЛИВКА {n}")
        };
        ui.label(egui::RichText::new(label).size(12.));
        let mut button = |icon: Icon, label: &str| {
            let (_, rect) = ui.allocate_space(egui::Vec2::splat(22.));
            icon.button(ui, rect, label, false, colors).clicked()
        };
        if scalable
            && index == 0
            && count <= Fill::MAX_ADDITIONAL
            && button(Icon::Plus, "Добавить заливку")
        {
            return Some(Action::Add(first_movable));
        }
        if index > first_movable && button(Icon::ArrowUp, &format!("Поднять заливку {n}"))
        {
            return Some(Action::Swap(index, index - 1));
        }
        if index >= first_movable
            && n < count
            && button(Icon::ArrowDown, &format!("Опустить заливку {n}"))
        {
            return Some(Action::Swap(index, n));
        }
        let suffix = if index == 0 && linked {
            " и её привязку"
        } else {
            ""
        };
        if count > 1 && button(Icon::Close, &format!("Удалить заливку {n}{suffix}")) {
            return Some(Action::Remove(index));
        }
        None
    })
    .inner
}

impl Editor {
    pub(super) fn fill_controls(&mut self, ui: &mut Ui, layer: &Layer, revision: u64) {
        let mut paints = Vec::with_capacity(layer.additional_fills.len() + 1);
        paints.push(layer.primary_fill());
        paints.extend_from_slice(&layer.additional_fills);
        let mut action = None;
        let mut base = revision;
        let count = paints.len();
        let scalable = layer.supports_additional_fills();
        let linked = layer.bindings.contains_key(&Slot::Fill);
        for (index, fill) in paints.iter_mut().enumerate() {
            let id = if index == 0 {
                layer.id.clone()
            } else {
                format!("{}:paint:{index}", layer.id)
            };
            let mut fields = Fields {
                inspector: &mut self.inspector,
                base,
                id: &id,
                invalid: false,
            };
            ui.push_id((&layer.id, "fill", index), |ui| {
                if let Some(change) = header(ui, self.colors, index, count, scalable, linked) {
                    action = Some(change);
                }
                if index == 0 && linked && scalable {
                    ui.weak("Новые заливки добавляются ниже. Чтобы переместить верхнюю, отвяжи её токен в «Привязках».");
                }
                fields.paint(ui, fill, scalable, index);
            });
            if fields.invalid || !fill.valid() {
                self.error = Some("Проверь цвет, координаты и проценты заливки".into());
                return;
            }
            base = base.min(fields.base);
        }
        // Removing the bound row must not transfer its token to a lower
        // paint, even if they happen to match under the active theme.
        let removed = linked && matches!(action, Some(Action::Remove(0)));
        if let Some(action) = action {
            action.apply(&mut paints);
        }
        let primary = paints.remove(0);
        let lower = paints != layer.additional_fills;
        let color_changed = primary.color != layer.fill || removed;
        let paint_changed = color_changed || primary.gradient != layer.gradient;
        let alpha_changed = primary.opacity.to_bits() != layer.fill_opacity.to_bits();
        if lower || paint_changed || alpha_changed {
            self.update_field(
                base,
                layer,
                Properties {
                    fill: color_changed.then_some(primary.color),
                    gradient: paint_changed.then_some(primary.gradient),
                    fill_opacity: alpha_changed.then_some(primary.opacity),
                    additional_fills: lower.then_some(paints),
                    ..Properties::default()
                },
            );
        }
    }
}
