use crate::{After, Editor};
use eframe::egui::{self, Ui};
use etch_core::{
    constraints::{Horizontal, Vertical},
    document::Kind,
    edit::{Operation, Properties},
    scene::Item,
};

/// Возвращает общее поле выбранных слоёв или отсутствие значения при различии.
pub(in crate::panels) fn common<T: Copy + PartialEq>(
    items: &[&Item],
    value: impl Fn(&Item) -> T,
) -> Option<T> {
    let (first, rest) = items.split_first()?;
    let first = value(first);
    rest.iter()
        .all(|item| value(item) == first)
        .then_some(first)
}

fn axis<T: Copy + PartialEq>(
    ui: &mut Ui,
    label: &str,
    current: Option<T>,
    options: &[(T, &str)],
) -> Option<T> {
    let selected = options
        .iter()
        .find(|(value, _)| Some(*value) == current)
        .map_or("Разные", |(_, caption)| *caption);
    let mut change = None;
    let response = egui::ComboBox::from_id_salt(label)
        .width(ui.available_width())
        .selected_text(selected)
        .show_ui(ui, |ui| {
            for &(value, caption) in options {
                if ui
                    .selectable_label(Some(value) == current, caption)
                    .clicked()
                {
                    change = Some(value);
                }
            }
        })
        .response;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, label));
    response.on_hover_text(format!(
        "{label}. Авто сохраняет отступ от начала доски и масштабирует содержимое группы."
    ));
    change
}

impl Editor {
    pub(super) fn resize_controls(&mut self, ui: &mut Ui, items: &[&Item], managed: bool) {
        let lock = common(items, |item| item.layer.proportions.locked);
        let mut locked = lock.unwrap_or(false);
        let toggle = ui
            .add(
                egui::Checkbox::new(&mut locked, "Сохранять пропорции")
                    .indeterminate(lock.is_none()),
            )
            .changed();
        let mut horizontal = None;
        let mut vertical = None;
        if !managed && items.iter().all(|item| item.parent.is_some()) {
            ui.columns(2, |cols| {
                cols[0].weak("По горизонтали");
                horizontal = axis(
                    &mut cols[0],
                    "Привязка по горизонтали",
                    common(items, |item| item.layer.constraints_h),
                    &[
                        (Horizontal::Auto, "Авто"),
                        (Horizontal::Left, "Левый край"),
                        (Horizontal::Right, "Правый край"),
                        (Horizontal::LeftRight, "Оба края"),
                        (Horizontal::Center, "По центру"),
                        (Horizontal::Scale, "Масштаб"),
                    ],
                );
                cols[1].weak("По вертикали");
                vertical = axis(
                    &mut cols[1],
                    "Привязка по вертикали",
                    common(items, |item| item.layer.constraints_v),
                    &[
                        (Vertical::Auto, "Авто"),
                        (Vertical::Top, "Верхний край"),
                        (Vertical::Bottom, "Нижний край"),
                        (Vertical::TopBottom, "Оба края"),
                        (Vertical::Center, "По центру"),
                        (Vertical::Scale, "Масштаб"),
                    ],
                );
            });
        }
        let pin = common(items, |item| item.layer.scrolling.fixed);
        let mut fixed = pin.unwrap_or(false);
        let scene = &self.view.scenes[self.page];
        let toggle_fixed = items.iter().all(|item| {
            item.parent
                .is_some_and(|p| matches!(scene.items[p].layer.kind, Kind::Board { .. }))
        }) && ui
            .add(
                egui::Checkbox::new(&mut fixed, "Закрепить при прокрутке")
                    .indeterminate(pin.is_none()),
            )
            .on_hover_text(
                "В просмотре элемент останется сверху. Для подвала выбери привязку «Нижний край».",
            )
            .changed();
        if !toggle && !toggle_fixed && horizontal.is_none() && vertical.is_none() {
            return;
        }
        let operations = items
            .iter()
            .filter_map(|item| {
                let layer = &item.layer;
                let fields = Properties {
                    constraints_h: horizontal.filter(|v| *v != layer.constraints_h),
                    constraints_v: vertical.filter(|v| *v != layer.constraints_v),
                    fixed_scroll: (toggle_fixed && fixed != layer.scrolling.fixed).then_some(fixed),
                    proportion_lock: (toggle && locked != layer.proportions.locked)
                        .then_some(locked),
                    ..Properties::default()
                };
                (fields != Properties::default()).then(|| Operation::set(layer.id.clone(), fields))
            })
            .collect();
        self.edit("Привязки и пропорции", operations, After::Stay);
    }
}
