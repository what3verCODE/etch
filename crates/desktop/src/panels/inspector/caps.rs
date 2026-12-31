use eframe::egui::{self, Ui};
use etch_core::{document::Stroke, stroke::Cap};

const CHOICES: [(Cap, &str); 8] = [
    (Cap::Butt, "Плоский"),
    (Cap::Round, "Скруглённый"),
    (Cap::Square, "Выступ"),
    (Cap::LineArrow, "Стрелка"),
    (Cap::TriangleArrow, "Треугольник"),
    (Cap::SquareMarker, "Квадрат"),
    (Cap::CircleMarker, "Круг"),
    (Cap::DiamondMarker, "Ромб"),
];

fn choose(ui: &mut Ui, label: &str, current: Cap, cap: &mut Option<Cap>) {
    let name = CHOICES
        .iter()
        .find(|(value, _)| *value == current)
        .map_or("Плоский", |(_, name)| *name);
    let response = egui::ComboBox::from_id_salt(label)
        .width(ui.available_width())
        .height(330.)
        .truncate()
        .selected_text(name)
        .show_ui(ui, |ui| {
            for (value, choice) in CHOICES {
                if ui.selectable_label(value == current, choice).clicked() && value != current {
                    *cap = Some(value);
                }
            }
        })
        .response;
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, response.enabled(), label));
    response.on_hover_text(format!("{label} · {name}"));
}

pub(super) fn edit(ui: &mut Ui, stroke: &mut Stroke, suffix: &str) {
    let [start, end] = stroke.caps();
    ui.columns(2, |cols| {
        cols[0].weak("Начало");
        choose(
            &mut cols[0],
            &format!("Начало линии{suffix}"),
            start,
            &mut stroke.cap_start,
        );
        cols[1].weak("Конец");
        choose(
            &mut cols[1],
            &format!("Конец линии{suffix}"),
            end,
            &mut stroke.cap_end,
        );
    });
    let swap = ui.add_enabled(start != end, egui::Button::new("Поменять концы"));
    swap.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            swap.enabled(),
            format!("Поменять концы{suffix}"),
        )
    });
    if swap.clicked() {
        std::mem::swap(&mut stroke.cap_start, &mut stroke.cap_end);
    }
}
