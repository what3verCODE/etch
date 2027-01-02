//! Параметры выделенного фрагмента и выбор шрифта, доступного в текущем профиле.
use super::{Action, Change, Values};
use eframe::egui::{self, ComboBox, PopupCloseBehavior, Ui};
use etch_core::text::{Appearance, LetterCase};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::RangeInclusive,
    sync::OnceLock,
};

type Variants = BTreeMap<String, BTreeSet<(u16, bool)>>;

/// Собирает названия и доступные начертания один раз после загрузки профиля.
fn families() -> &'static Variants {
    static FAMILIES: OnceLock<Variants> = OnceLock::new();
    FAMILIES.get_or_init(|| {
        let mut families = Variants::new();
        for face in etch_exchange::fonts::database().faces() {
            if !(1..=1000).contains(&face.weight.0) {
                continue;
            }
            for (name, _) in &face.families {
                if !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control) {
                    families
                        .entry(name.clone())
                        .or_default()
                        .insert((face.weight.0, face.style != fontdb::Style::Normal));
                }
            }
        }
        families
    })
}

/// Показывает семейства с поиском без учёта регистра. Пустая строка возвращает системный шрифт.
fn font_list(ui: &mut Ui, current: &str) -> Option<String> {
    let id = ui.make_persistent_id("family-search");
    let mut query = ui
        .data_mut(|d| d.remove_temp::<String>(id))
        .unwrap_or_default();
    let label = "Найти шрифт";
    let search = ui.add(
        egui::TextEdit::singleline(&mut query)
            .hint_text(label)
            .desired_width(ui.available_width()),
    );
    search.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), label));
    let filter = query.trim().to_lowercase();
    let names = std::iter::once("")
        .chain(families().keys().map(String::as_str))
        .filter(|name| filter.is_empty() || title(name).to_lowercase().contains(&filter))
        .collect::<Vec<_>>();
    let mut next = None;
    if names.is_empty() {
        let family = query.trim();
        if family.len() <= 256 && !family.chars().any(char::is_control) {
            ui.weak("Шрифт не найден. Enter сохранит имя.");
            if search.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                next = Some(family.to_owned());
            }
        } else {
            ui.weak("Недопустимое имя шрифта");
        }
    }
    let height = ui.spacing().interact_size.y.max(24.);
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(136.)
        .show_rows(ui, height, names.len(), |ui, rows| {
            for &name in &names[rows] {
                let item = egui::Button::selectable(current == name, title(name)).truncate();
                if ui
                    .add_sized([ui.available_width(), height], item)
                    .on_hover_text(title(name))
                    .clicked()
                {
                    next = Some(name.to_owned());
                }
            }
        });
    if next.is_none() && !query.is_empty() {
        ui.data_mut(|d| d.insert_temp(id, query));
    }
    next
}

/// Пустое имя в документе соответствует системной гарнитуре.
const fn title(name: &str) -> &str {
    if name.is_empty() {
        "Системный"
    } else {
        name
    }
}

/// В списке начертаний нормальный шрифт обозначается весом, наклонный дополнительно помечается.
fn variant_title(weight: u16, italic: bool) -> String {
    if italic {
        format!("{weight} Курсив")
    } else {
        weight.to_string()
    }
}

/// Выбор семейства, общий для слоя и выделения на холсте.
fn font_picker(ui: &mut Ui, values: &Values<'_>) -> Option<Change> {
    let current = values.style.family;
    let displayed = if values.mixed_family {
        "Разные"
    } else {
        title(current)
    };
    let choice = ComboBox::from_id_salt("family")
        .selected_text(displayed)
        .width(ui.available_width())
        .truncate()
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            let next = font_list(ui, current);
            if next.is_some() {
                ui.close();
            }
            next
        });
    choice
        .response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), "Шрифт"));
    choice.response.on_hover_text(displayed);
    choice
        .inner
        .flatten()
        .filter(|name| values.mixed_family || name != current)
        .map(selected_family)
}

/// Другая гарнитура начинает с обычного начертания либо первого доступного.
/// При ручном вводе отсутствующего имени прежние насыщенность и наклон сохраняются.
fn selected_family(name: String) -> Change {
    let face = families().get(name.as_str()).and_then(|variants| {
        variants
            .get(&(400, false))
            .or_else(|| variants.first())
            .copied()
    });
    Change::Family(name, face)
}

/// При ручном вводе и перетаскивании применяется одно и то же ограничение значения.
fn metric<N: egui::emath::Numeric>(
    ui: &mut Ui,
    label: &str,
    mut current: N,
    mixed: bool,
    bounds: RangeInclusive<N>,
    speed: f64,
    width: f32,
) -> Option<N> {
    let mut typed = None;
    let control = if mixed {
        egui::DragValue::from_get_set(|next| {
            if let Some(number) = next {
                typed = Some(N::from_f64(number));
            }
            typed.unwrap_or(current).to_f64()
        })
        .custom_formatter(|_, _| "—".into())
    } else {
        egui::DragValue::new(&mut current)
    };
    let response = ui
        .add_sized(
            [width, ui.spacing().interact_size.y],
            control
                .range(bounds)
                .prefix(match label {
                    "Интерлиньяж" => "↕  ",
                    "Трекинг" => "AV  ",
                    _ => "",
                })
                .speed(speed)
                .custom_parser(|s| {
                    s.trim()
                        .replace(',', ".")
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                })
                .update_while_editing(false),
        )
        .on_hover_text(label);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, ui.is_enabled(), label));
    typed.or_else(|| response.changed().then_some(current))
}

/// Основные размеры повторяют варианты поля размера Penpot, числовое поле допускает свой кегль.
fn size(ui: &mut Ui, current: f32, mixed: bool) -> Option<Change> {
    let width = ui.available_width() - ui.spacing().item_spacing.x - 25.;
    let entered = metric(ui, "Размер", current, mixed, 1.0..=1024., 0.1, width);
    let list = ComboBox::from_id_salt("sizes")
        .width(25.)
        .show_ui(ui, |ui| {
            ui.set_min_width(64.);
            [8_u16, 9, 10, 11, 12, 14, 16, 18, 24, 36, 48, 72]
                .into_iter()
                .find(|&n| {
                    ui.selectable_label(
                        !mixed && current.to_bits() == f32::from(n).to_bits(),
                        n.to_string(),
                    )
                    .clicked()
                })
                .map(f32::from)
        });
    list.response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), "Размер шрифта")
    });
    list.inner.flatten().or(entered).map(Change::Size)
}

/// Показывает только найденные начертания, сохраняя исходный вес отсутствующего варианта.
fn variant(ui: &mut Ui, values: &Values<'_>) -> Option<Change> {
    let current = values.style;
    let Some(variants) = families().get(current.family) else {
        return metric(
            ui,
            "Насыщенность",
            current.weight,
            values.mixed_face,
            1..=1000,
            1.,
            ui.available_width(),
        )
        .map(Change::Weight);
    };
    let choice = ComboBox::from_id_salt("variants")
        .selected_text(if values.mixed_face {
            "--".into()
        } else {
            variant_title(current.weight, current.italic)
        })
        .width(ui.available_width())
        .truncate()
        .show_ui(ui, |ui| {
            ui.set_min_width(112.);
            let mut selected = None;
            for &(weight, italic) in variants {
                if ui
                    .selectable_label(
                        !values.mixed_face && (weight, italic) == (current.weight, current.italic),
                        variant_title(weight, italic),
                    )
                    .clicked()
                {
                    selected = Some(Change::Variant(weight, italic));
                }
            }
            selected
        });
    choice.response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), "Начертание")
    });
    choice.inner.flatten()
}

/// Подпись о замене не записывает ближайший доступный вариант в документ.
fn unavailable(ui: &mut Ui, current: Appearance<'_>) {
    if let Some(variants) = families().get(current.family) {
        if current.italic && !variants.iter().any(|&(_, slanted)| slanted) {
            ui.weak("У гарнитуры нет курсива, наклон имитируется");
        } else if !variants.contains(&(current.weight, current.italic)) {
            ui.weak("Нет точного начертания, показана замена");
        }
    } else if !current.family.is_empty() && !etch_exchange::fonts::available(current.family) {
        ui.weak("Шрифт не найден, показана замена");
    }
}

/// Повторное нажатие восстанавливает исходный регистр.
fn spacing(ui: &mut Ui, values: &Values<'_>) -> Option<Change> {
    let side = ((ui.available_width() - 110.) / 3.).clamp(23., 31.);
    let width = (ui
        .spacing()
        .item_spacing
        .x
        .mul_add(-4., side.mul_add(-3., ui.available_width())))
        / 2.;
    let leading = metric(
        ui,
        "Интерлиньяж",
        values.style.line_height,
        values.mixed.leading,
        0.1..=100.,
        0.01,
        width,
    );
    let tracking = metric(
        ui,
        "Трекинг",
        values.style.tracking,
        values.mixed.tracking,
        -1024.0..=1024.,
        0.05,
        width,
    );
    let mut action = leading
        .map(Change::Leading)
        .or_else(|| tracking.map(Change::Tracking));
    for (case, title, name) in [
        (LetterCase::Uppercase, "AA", "Верхний регистр"),
        (LetterCase::Capitalize, "Aa", "С заглавной"),
        (LetterCase::Lowercase, "aa", "Нижний регистр"),
    ] {
        let active = case == values.style.case;
        let button = ui
            .add_sized(
                [side, side],
                egui::Button::selectable(active, egui::RichText::new(title).size(12.)),
            )
            .on_hover_text(name);
        button.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, name)
        });
        if button.clicked() {
            action = Some(Change::Case(if active { LetterCase::None } else { case }));
        }
    }
    action
}

/// Общие настройки типографики находятся в правой панели и при открытом поле на холсте.
pub fn controls(ui: &mut Ui, values: &Values<'_>) -> Option<Action> {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4., 4.);
        ui.spacing_mut().interact_size.y = 29.;
        ui.spacing_mut().button_padding = egui::vec2(3., 4.);
        let family = font_picker(ui, values);
        let action = ui.columns(2, |cols| {
            let scale = cols[0]
                .horizontal(|ui| size(ui, values.style.size, values.mixed.size))
                .inner;
            let face = variant(&mut cols[1], values);
            face.or(scale).or(family)
        });
        if !values.mixed_family && !values.mixed_face {
            unavailable(ui, values.style);
        }
        let metrics = ui.horizontal(|ui| spacing(ui, values)).inner;
        super::buttons::rows(ui, values).or_else(|| metrics.or(action).map(Action::Inline))
    })
    .inner
}
