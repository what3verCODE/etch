use crate::{Editor, panels::decimal, style};
use eframe::egui::{self, Ui};
use etch_core::{
    document::{Alignment, Kind, Layer, Pattern, Stroke},
    gradient::Gradient,
};

const fn painted(layer: &Layer) -> bool {
    !matches!(layer.kind, Kind::Group { .. } | Kind::SvgDefinitions { .. })
        || layer.combination.is_boolean()
}

pub fn fills(layer: &Layer) -> impl Iterator<Item = (&str, f32, &Gradient)> {
    let enabled = painted(layer);
    layer
        .fills()
        .zip(layer.paint_images())
        .filter_map(|(paint, image)| image.is_none().then_some(paint))
        .filter(move |(_, opacity, gradient)| {
            enabled
                && *opacity > 0.
                && gradient
                    .ramp()
                    .is_none_or(|ramp| ramp.stops.iter().any(|stop| stop.opacity > 0.))
        })
}

/// Цвета отдельных диапазонов не должны попадать в список фонов CSS всего блока.
pub fn fragment_paints(layer: &Layer) -> impl Iterator<Item = (&str, f32, &Gradient)> {
    let ranges = match &layer.kind {
        Kind::Text { ranges, .. } => ranges.as_slice(),
        _ => &[],
    };
    ranges.iter().filter_map(|range| {
        let local = &range.style;
        let opacity = local.fill_opacity.unwrap_or(layer.fill_opacity);
        if opacity <= 0. || (local.fill.is_none() && local.gradient.is_none()) {
            return None;
        }
        Some((
            local.fill.as_deref().unwrap_or(&layer.fill),
            opacity,
            &local.gradient,
        ))
    })
}

pub fn outlines(layer: &Layer) -> impl Iterator<Item = &Stroke> {
    let enabled = painted(layer) && layer.supports_additional_strokes();
    layer
        .visible_strokes()
        .filter(move |line| enabled && line.opacity > 0.)
}

pub(super) fn detail(stroke: &Stroke) -> String {
    let side = match stroke.alignment {
        Alignment::Inner => "Внутри",
        Alignment::Center => "По центру",
        Alignment::Outer => "Снаружи",
    };
    let widths = if stroke.uneven() {
        stroke.widths().map(decimal).join(" / ")
    } else {
        decimal(stroke.width)
    };
    let style = match stroke.pattern {
        Pattern::Solid => "Сплошная".to_owned(),
        Pattern::Dotted => "Точки".into(),
        Pattern::Dashed { dash, gap } => {
            let length = |run: Option<f32>| match run {
                Some(n) => decimal(n),
                None if stroke.uneven() => "авто".to_owned(),
                None => decimal(stroke.width + 10.),
            };
            format!("Пунктир {} / {}", length(dash), length(gap))
        }
        Pattern::Mixed => "Смешанная".into(),
    };
    format!("{widths} px · {side} · {style}")
}

impl Editor {
    fn chip(&self, ui: &mut Ui, hex: &str, opacity: f32, offset: Option<f32>) -> bool {
        let (_, chip) = ui.allocate_space(egui::Vec2::splat(18.));
        let label = format!("Скопировать цвет {hex}");
        let mut response = style::hit(ui, chip, "inspect-color", &label);
        let description = format!("{hex} · {}%", decimal(opacity * 100.));
        if let Some(position) = offset {
            response = response.on_hover_text(format!(
                "{description} · позиция {}%",
                decimal(position * 100.)
            ));
        } else {
            ui.label(description);
        }
        let border = if response.hovered() || response.has_focus() {
            self.colors.accent
        } else {
            self.colors.dim
        };
        ui.painter().rect(
            chip,
            4,
            style::color(hex).gamma_multiply(opacity),
            egui::Stroke::new(1., border),
            egui::StrokeKind::Outside,
        );
        if response.on_hover_text(label).clicked() {
            ui.ctx().copy_text(hex.to_owned());
            return true;
        }
        false
    }

    /// Показывает доступные для копирования цвета с учётом непрозрачности всей краски.
    fn paint_colors(&self, ui: &mut Ui, color: &str, opacity: f32, gradient: &Gradient) -> bool {
        let mut copied = false;
        if let Some(ramp) = gradient.ramp() {
            let name = if matches!(gradient, Gradient::Linear(_)) {
                "Линейный"
            } else {
                "Радиальный"
            };
            ui.label(format!("{name} · {}%", decimal(opacity * 100.)));
            for (j, stop) in ramp.stops.iter().enumerate() {
                ui.push_id(j, |ui| {
                    copied |= self.chip(ui, &stop.color, stop.opacity * opacity, Some(stop.offset));
                });
            }
        } else {
            copied |= self.chip(ui, color, opacity, None);
        }
        copied
    }

    pub(super) fn paint_chips(&self, ui: &mut Ui, layer: &Layer) -> bool {
        let mut copied = false;
        for (i, (color, opacity, gradient)) in
            fills(layer).chain(fragment_paints(layer)).enumerate()
        {
            if i == 0 {
                ui.separator();
                ui.colored_label(self.colors.dim, "ЗАЛИВКИ");
            }
            ui.push_id(("inspect-fill", i), |ui| {
                ui.horizontal_wrapped(|ui| {
                    copied |= self.paint_colors(ui, color, opacity, gradient);
                });
            });
        }
        let mut patterned = false;
        let mut gradient = false;
        let mut count = 0;
        for (i, stroke) in outlines(layer).enumerate() {
            if i == 0 {
                ui.separator();
                ui.colored_label(self.colors.dim, "ОБВОДКИ");
            }
            ui.push_id(("inspect-stroke", i), |ui| {
                ui.horizontal_wrapped(|ui| {
                    if stroke.image.is_some() {
                        ui.label(format!("Изображение · {}%", decimal(stroke.opacity * 100.)));
                    } else {
                        copied |=
                            self.paint_colors(ui, &stroke.color, stroke.opacity, &stroke.gradient);
                    }
                    ui.weak(detail(stroke));
                });
            });
            count += 1;
            patterned |= stroke.pattern != Pattern::Solid;
            gradient |= !stroke.gradient.is_none();
        }
        if gradient {
            ui.colored_label(
                self.colors.dim,
                "Для точной передачи градиентных обводок и скруглений используй SVG.",
            );
        }
        if patterned {
            let hint = if count > 1 {
                "В CSS пропущены пунктирные и точечные обводки. Для точного контура скопируй SVG."
            } else {
                "В CSS вид пунктира и точек приблизительный. Для точного контура скопируй SVG."
            };
            ui.colored_label(self.colors.dim, hint);
        }
        copied
    }
}
