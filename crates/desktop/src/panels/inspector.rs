mod caps;
mod constraints;
pub(super) use constraints::common;
mod corners;
mod effects;
mod exports;
mod gradient;
mod grid;
mod multiple;
mod strokes;
mod viewer;

use crate::{
    After, Editor,
    actions::alignment::Targets,
    style::{self, Icon},
};
use eframe::egui::{self, Id, Key, TextEdit, Ui, vec2};
use etch_core::{
    document::{Bounds, Kind, Layer, Page, rgb},
    edit::{Operation, Properties},
    scene::{Item, Scene},
};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub struct Inspector {
    pub(super) swap: Option<Box<super::assets::SwapPicker>>,
    fields: HashMap<Id, Draft>,
    exclusion: Option<viewer::Exclusion>,
    corners: Option<(String, bool)>,
    fragment: Option<(String, usize)>,
    swatches: HashMap<String, (u64, [u8; 3])>,
}

struct PaintFields<'a> {
    inspector: &'a mut Inspector,
    base: u64,
    id: &'a str,
    invalid: bool,
}

struct Draft {
    value: String,
    original: String,
    base: u64,
    layers: Vec<Arc<Layer>>,
    composition: Option<crate::text_edit::Composition<()>>,
}

impl Inspector {
    pub(super) fn layout_field(
        &mut self,
        ui: &mut Ui,
        item: &Item,
        name: &str,
        current: &str,
        revision: u64,
        slot: Option<etch_core::tokens::Slot>,
    ) -> Result<Option<String>, String> {
        let Some(draft) = self.entry(ui, (&item.layer.id, name), Some(current), revision, &[item])
        else {
            return Ok(None);
        };
        // The layout operation replaces an entire settings object. Rebuild
        // from the latest one only if this field still has its original value.
        let rebound = slot.is_some_and(|slot| {
            draft
                .layers
                .first()
                .and_then(|layer| layer.bindings.get(&slot))
                != item.layer.bindings.get(&slot)
        });
        if draft.base != revision && (draft.original != current || rebound) {
            return Err(format!(
                "Поле «{name}» уже изменилось. Проверь новое значение."
            ));
        }
        Ok(Some(draft.value))
    }

    pub(crate) fn field(
        &mut self,
        ui: &mut Ui,
        key: (&str, &str),
        current: &str,
        revision: u64,
    ) -> Option<(u64, String)> {
        self.entry(ui, key, Some(current), revision, &[])
            .map(|draft| (draft.base, draft.value))
    }

    fn entry(
        &mut self,
        ui: &mut Ui,
        key: (&str, &str),
        current: Option<&str>,
        revision: u64,
        items: &[&Item],
    ) -> Option<Draft> {
        self.input(ui, key, current, revision, items, false)
    }

    fn input(
        &mut self,
        ui: &mut Ui,
        key: (&str, &str),
        current: Option<&str>,
        revision: u64,
        items: &[&Item],
        multiline: bool,
    ) -> Option<Draft> {
        let id = ui.make_persistent_id(key);
        let mut draft = self.fields.remove(&id).unwrap_or_else(|| Draft {
            value: current.unwrap_or_default().into(),
            original: current.unwrap_or_default().into(),
            base: revision,
            layers: Vec::new(),
            composition: None,
        });
        if multiline {
            crate::text_edit::Composition::prepare(
                &mut draft.composition,
                ui,
                id,
                &mut draft.value,
                &mut (),
            );
        }
        if multiline && draft.composition.is_none() {
            crate::text_edit::navigate(ui, id, &draft.value);
        }
        let submit = multiline
            && draft.composition.is_none()
            && ui.memory(|memory| memory.has_focus(id))
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape));
        let (input, role) = if multiline {
            (
                TextEdit::multiline(&mut draft.value)
                    .return_key(crate::text_edit::paragraph_key(
                        ui,
                        draft.composition.is_some(),
                    ))
                    .desired_rows(1)
                    .event_filter(egui::EventFilter {
                        tab: false,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    }),
                egui::Role::MultilineTextInput,
            )
        } else {
            (
                TextEdit::singleline(&mut draft.value),
                egui::Role::TextInput,
            )
        };
        let input = input
            .id(id)
            .hint_text(if current.is_some() {
                ""
            } else {
                "Разные"
            })
            .desired_width(ui.available_width())
            .margin(vec2(8., 6.));
        let response = if multiline {
            egui::ScrollArea::vertical()
                .id_salt(id.with("text"))
                .max_height(144.)
                .show(ui, |ui| ui.add(input))
                .inner
                .on_hover_text("Enter — новая строка · Esc — завершить ввод")
        } else {
            ui.add(input).on_hover_text(key.1)
        };
        response.widget_info(|| egui::WidgetInfo::labeled(role, response.enabled(), key.1));
        if !response.enabled() {
            return None;
        }
        if submit {
            response.surrender_focus();
            return (draft.original != draft.value).then_some(draft);
        }
        if response.has_focus() {
            if draft.layers.is_empty() {
                draft.layers = items.iter().map(|item| Arc::clone(&item.layer)).collect();
            }
            self.fields.insert(id, draft);
        } else if response.lost_focus()
            && !ui.input(|i| i.key_pressed(Key::Escape))
            && draft.original != draft.value
        {
            return Some(draft);
        }
        None
    }

    fn color(&mut self, ui: &mut Ui, id: &str, fill: &str, revision: u64) -> Option<(u64, String)> {
        self.swatch(ui, (id, "HEX"), fill, revision)
    }

    fn swatch(
        &mut self,
        ui: &mut Ui,
        key: (&str, &str),
        fill: &str,
        revision: u64,
    ) -> Option<(u64, String)> {
        let id = key.0;
        let (base, mut rgb) = self
            .swatches
            .remove(id)
            .unwrap_or_else(|| (revision, rgb(fill).unwrap_or_default()));
        ui.color_edit_button_srgb(&mut rgb);
        let [red, green, blue] = rgb;
        let hex = format!("#{red:02X}{green:02X}{blue:02X}");
        if !hex.eq_ignore_ascii_case(fill) {
            if ui.input(|i| i.pointer.any_down()) {
                self.swatches.insert(id.into(), (base, rgb));
            } else {
                return Some((base, hex));
            }
        }
        self.field(ui, key, &hex, revision).map(|(base, value)| {
            let hex = value.trim().trim_start_matches('#').to_ascii_uppercase();
            (base, format!("#{hex}"))
        })
    }
}

fn section_title(ui: &mut Ui, name: &str) {
    ui.add_space(6.);
    ui.label(egui::RichText::new(name).size(12.));
}

pub fn decimal(number: f32) -> String {
    let value = format!("{number:.2}");
    value.trim_end_matches('0').trim_end_matches('.').into()
}

impl Editor {
    pub(super) fn design(&mut self, ui: &mut Ui, page: &Page, scene: &Scene) {
        self.inspector.fields.retain(|_, draft| {
            draft.layers.is_empty()
                || draft
                    .layers
                    .iter()
                    .map(|layer| &layer.id)
                    .eq(&self.canvas.selection)
        });
        if !self.actor.can_edit() {
            ui.colored_label(self.colors.dim, "Только просмотр");
            self.inspect(ui, scene);
            return;
        }
        if self.canvas.selection.is_empty() {
            self.page_properties(ui, page);
            return;
        }
        let selected = self.selected(scene);
        let targets = Targets::new(self, scene);
        self.align_controls(ui, scene, &targets);
        if let Some(reason) = targets.restriction {
            ui.colored_label(self.colors.dim, reason);
            return;
        }
        self.flatten_button(ui, scene, false);
        if let Some(item) = selected {
            self.layer_properties(ui, item, scene);
            if !matches!(item.layer.kind, Kind::SvgDefinitions { .. }) {
                self.preset_controls(ui, item, scene);
            }
        } else {
            self.multiple_properties(ui, &targets, scene);
        }
        ui.add_space(6.);
        ui.separator();
        ui.horizontal(|ui| {
            for (icon, label) in [
                (Icon::ArrowUp, "На слой выше"),
                (Icon::ArrowDown, "На слой ниже"),
                (
                    Icon::Copy,
                    &format!(
                        "Дублировать   {}",
                        crate::style::shortcut(ui, egui::Modifiers::COMMAND, Key::D)
                    ),
                ),
                (Icon::Bin, "Удалить   Del"),
            ] {
                let rect = ui.allocate_space(vec2(32., 32.)).1;
                if icon.button(ui, rect, label, false, self.colors).clicked() {
                    match icon {
                        Icon::Copy => self.duplicate(scene, page),
                        Icon::Bin => self.delete(scene),
                        _ => self.reorder(scene, page, icon == Icon::ArrowUp, false),
                    }
                }
            }
        });
    }

    fn page_properties(&mut self, ui: &mut Ui, page: &Page) {
        let view = Arc::clone(&self.view);
        let revision = view.state.revision;
        let document = &view.state.document;
        self.theme_picker(ui);
        section_title(ui, "ФОН ХОЛСТА");
        ui.horizontal(|ui| {
            if let Some((base, fill)) =
                self.inspector
                    .color(ui, &page.id, &page.background, revision)
            {
                self.edit_at(
                    base,
                    "Фон холста",
                    vec![Operation::Background {
                        id: page.id.clone(),
                        fill,
                    }],
                    After::Stay,
                );
            }
        });
        ui.separator();
        section_title(ui, "СТРАНИЦА");
        if let Some((base, name)) =
            self.inspector
                .field(ui, (&page.id, "Страница"), &page.name, revision)
        {
            self.edit_at(
                base,
                "Переименовать страницу",
                vec![Operation::RenamePage {
                    id: page.id.clone(),
                    name,
                }],
                After::Stay,
            );
        }
        section_title(ui, "ДОКУМЕНТ");
        if let Some((base, name)) =
            self.inspector
                .field(ui, (&document.id, "Документ"), &document.name, revision)
        {
            self.edit_at(
                base,
                "Переименовать документ",
                vec![Operation::Rename { name }],
                After::Stay,
            );
        }
        ui.add_space(6.);
        ui.separator();
        self.snapping_controls(ui);
        ui.checkbox(&mut self.preferences.rulers, "Линейки");
    }

    pub(super) fn align_controls(&mut self, ui: &mut Ui, scene: &Scene, targets: &Targets<'_>) {
        ui.horizontal(|ui| {
            if !targets.can_align() {
                ui.disable();
            }
            ui.spacing_mut().item_spacing.x = 3.;
            let width = (ui.available_width() - 15.) / 6.;
            for (key, label) in [
                (Key::A, "Выровнять по левому краю"),
                (Key::H, "Выровнять по центру горизонтали"),
                (Key::D, "Выровнять по правому краю"),
                (Key::W, "Выровнять по верхнему краю"),
                (Key::V, "Выровнять по центру вертикали"),
                (Key::S, "Выровнять по нижнему краю"),
            ] {
                let rect = ui.allocate_space(vec2(width, 28.)).1;
                let shortcut = ui
                    .ctx()
                    .format_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::ALT, key));
                let response = style::hit(ui, rect, label, label)
                    .on_hover_text(format!("{label}   {shortcut}"));
                let ink = if !ui.is_enabled() {
                    self.colors.dim.gamma_multiply(0.45)
                } else if response.hovered() || response.has_focus() {
                    self.colors.accent
                } else {
                    self.colors.dim
                };
                let offset = match key {
                    Key::A | Key::W => -1.,
                    Key::D | Key::S => 1.,
                    _ => 0.,
                };
                let point = |x, y| {
                    rect.center()
                        + if matches!(key, Key::W | Key::S | Key::V) {
                            vec2(y, x)
                        } else {
                            vec2(x, y)
                        }
                };
                let stroke = egui::Stroke::new(1.2, ink);
                ui.painter()
                    .line_segment([point(8. * offset, -8.), point(8. * offset, 8.)], stroke);
                for (y, width) in [(-3., 12.), (3., 7.)] {
                    let start = offset * (6. - width / 2.);
                    ui.painter().line_segment(
                        [point(start - width / 2., y), point(start + width / 2., y)],
                        egui::Stroke::new(3., ink),
                    );
                }
                if response.clicked() {
                    self.align(scene, key);
                }
            }
        });
        if self.canvas.selection.len() > 1 {
            section_title(ui, "РАВНЫЕ ИНТЕРВАЛЫ");
            ui.columns(2, |columns| {
                let modifiers =
                    egui::Modifiers::COMMAND | egui::Modifiers::ALT | egui::Modifiers::SHIFT;
                for (column, key, label) in
                    [(0, Key::H, "По горизонтали"), (1, Key::V, "По вертикали")]
                {
                    let shortcut = columns[column]
                        .ctx()
                        .format_shortcut(&egui::KeyboardShortcut::new(modifiers, key));
                    if columns[column]
                        .add_enabled(targets.can_distribute(), egui::Button::new(label).wrap())
                        .on_hover_text(shortcut)
                        .on_disabled_hover_text(
                            "Выбери не меньше трёх свободно расположенных слоёв",
                        )
                        .clicked()
                    {
                        self.distribute(scene, key == Key::H);
                    }
                }
            });
        }
        if targets.managed {
            ui.colored_label(self.colors.dim, "Положение задаёт компоновка");
        }
        ui.separator();
    }

    fn layer_properties(&mut self, ui: &mut Ui, item: &Item, scene: &Scene) {
        let layer = &item.layer;
        let revision = self.view.state.revision;
        self.component_controls(ui, item, scene);
        section_title(ui, "СЛОЙ");
        if let Some((base, name)) =
            self.inspector
                .field(ui, (&layer.id, "Имя"), &layer.name, revision)
        {
            self.update_field(
                base,
                layer,
                Properties {
                    name: Some(name),
                    ..Properties::default()
                },
            );
        }
        if self.inline.is_none() {
            self.fragment_controls(ui, layer);
        }
        section_title(ui, "РАЗМЕРЫ И ПОЛОЖЕНИЕ");
        let preview = self.canvas.local_frame(scene, item);
        let Bounds { x, y, .. } = preview.bounds;
        let Bounds { width, height, .. } = self
            .inline
            .as_mut()
            .filter(|draft| draft.edits(&layer.id))
            .map_or(preview.bounds, |draft| draft.bounds(item, scene));
        ui.columns(2, |columns| {
            self.number(&mut columns[0], layer, "W", width);
            self.number(&mut columns[1], layer, "H", height);
        });
        ui.add_enabled_ui(!item.managed(scene), |ui| {
            ui.columns(2, |columns| {
                self.number(&mut columns[0], layer, "X", x);
                self.number(&mut columns[1], layer, "Y", y);
            });
        });
        self.orientation(ui, layer, preview.transform);
        self.resize_controls(ui, &[item], item.managed(scene));
        if matches!(layer.kind, Kind::Board { .. }) {
            self.screen_control(ui, item);
        }
        self.layout_controls(ui, item, scene);
        if matches!(layer.kind, Kind::Board { .. }) {
            self.grid_controls(ui, item);
        }
        self.corner_controls(ui, item);
        ui.separator();
        self.number(ui, layer, "Непрозрачность, %", layer.opacity * 100.);
        if matches!(layer.kind, Kind::Text { .. }) {
            self.text_controls(ui, layer, revision);
            if self
                .inline
                .as_ref()
                .is_none_or(|draft| !draft.edits(&layer.id))
            {
                self.fill_controls(ui, layer, revision);
            }
        }
        if !matches!(layer.kind, Kind::SvgDefinitions { .. }) {
            self.effect_controls(ui, layer, revision);
        }
        self.binding_controls(ui, layer);
        if matches!(layer.kind, Kind::Group { .. }) {
            self.group_picker(ui, layer);
            if !layer.combination.is_boolean() {
                return;
            }
        }
        if matches!(layer.kind, Kind::Board { .. }) {
            self.board_display(ui, layer);
        }
        if !matches!(layer.kind, Kind::Text { .. }) {
            self.fill_controls(ui, layer, revision);
        }
        if let Kind::Image { asset, fit } = &layer.kind {
            self.image_controls(ui, layer, asset, *fit);
        }
        self.stroke_controls(ui, item, scene, revision);
    }

    fn board_display(&mut self, ui: &mut Ui, layer: &Layer) {
        let mut show = layer.show_content;
        if ui.checkbox(&mut show, "Показать за границами").changed() {
            self.set(
                &layer.id,
                Properties {
                    show_content: Some(show),
                    ..Properties::default()
                },
            );
        }
        let mut omit = layer.export.hide_fill;
        if ui
            .checkbox(&mut omit, "Без заливки при экспорте")
            .on_hover_text("Только при экспорте самой доски. На холсте заливка сохранится.")
            .changed()
        {
            self.set(
                &layer.id,
                Properties {
                    hide_fill_on_export: Some(omit),
                    ..Properties::default()
                },
            );
        }
    }

    /// Одна секция управляет обычным слоем и текущим выделением открытого редактора.
    fn text_controls(&mut self, ui: &mut Ui, layer: &Layer, revision: u64) {
        use crate::text_edit::{self, Action, Values};
        let (
            Kind::Text {
                text,
                options,
                ranges,
                ..
            },
            Some(base),
        ) = (&layer.kind, layer.text_style())
        else {
            return;
        };
        let draft = self.inline.as_ref().filter(|draft| draft.edits(&layer.id));
        let values = draft.map_or_else(
            || Values::layer(base, options, text, ranges),
            |draft| draft.values(base, options),
        );
        let opening = draft.is_some_and(crate::text_edit::TextDraft::opening);
        let mut action = None;
        let editing = draft.is_some();
        let response = ui
            .scope(|ui| {
                ui.separator();
                section_title(ui, "ТЕКСТ");
                action = text_edit::controls(ui, &values);
                if editing {
                    match self.inspector.text_paint(ui, layer, revision, values.style) {
                        Ok(Some(paint)) => action = Some(Action::Inline(paint)),
                        Ok(None) => (),
                        Err(error) => self.error = Some(error),
                    }
                }
            })
            .response;
        if opening && !ui.clip_rect().contains_rect(response.rect) {
            response.scroll_to_me_animation(
                Some(egui::Align::Center),
                egui::style::ScrollAnimation::none(),
            );
        }
        if let Some(draft) = self.inline.as_mut().filter(|draft| draft.edits(&layer.id)) {
            if let Err(message) =
                draft.panel(ui.ctx(), response.contains_pointer(), action, base, options)
            {
                self.error = Some(message);
            }
            return;
        }
        if let Some(action) = action {
            match action.layer(options, text, ranges) {
                Ok(fields) => self.update_field(revision, layer, fields),
                Err(message) => self.error = Some(message),
            }
        }
        self.typography_link(ui, layer, options);
        if let Some(draft) =
            self.inspector
                .input(ui, (&layer.id, "Текст"), Some(text), revision, &[], true)
        {
            self.update_field(
                draft.base,
                layer,
                Properties {
                    text: Some(draft.value),
                    ..Properties::default()
                },
            );
        }
    }

    fn image_controls(
        &mut self,
        ui: &mut Ui,
        layer: &Layer,
        asset: &str,
        fit: etch_core::media::Fit,
    ) {
        use etch_core::media::Fit;
        let [w, h] = self.view.state.document.images[asset].size();
        ui.weak(format!("{w} × {h} px"));
        let mut next = fit;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut next, Fit::Cover, "Заполнить");
            ui.selectable_value(&mut next, Fit::Contain, "Вписать");
            ui.selectable_value(&mut next, Fit::Stretch, "Растянуть");
        });
        ui.horizontal_wrapped(|ui| {
            let modifier = style::keys(ui, egui::Modifiers::COMMAND);
            if ui
                .button("Кадрировать…")
                .on_hover_text(format!(
                    "Для обрезки на холсте удерживай {modifier} и тяни край рамки"
                ))
                .clicked()
            {
                self.open_crop(layer, asset, fit);
            }
            if matches!(fit, Fit::Crop(_) | Fit::Window { .. })
                && ui.button("Сбросить кадр").clicked()
            {
                next = Fit::Cover;
            }
        });
        if next != fit {
            self.image_fit(&layer.id, next);
        }
    }

    fn orientation(
        &mut self,
        ui: &mut Ui,
        layer: &Layer,
        transform: etch_core::transform::Transform,
    ) {
        let mut next = transform;
        ui.columns(2, |cols| {
            self.number(&mut cols[0], layer, "Угол, °", transform.rotation);
            cols[1].horizontal(|ui| {
                ui.toggle_value(&mut next.flip_x, "↔ X")
                    .on_hover_text("Отразить по горизонтали");
                ui.toggle_value(&mut next.flip_y, "↕ Y")
                    .on_hover_text("Отразить по вертикали");
            });
        });
        if next != transform {
            self.set(
                &layer.id,
                Properties {
                    transform: Some(next),
                    ..Properties::default()
                },
            );
        }
    }

    fn number(&mut self, ui: &mut Ui, layer: &Layer, key: &str, current: f32) {
        ui.horizontal(|ui| {
            ui.colored_label(self.colors.dim, key);
            let Some((base, input)) = self.inspector.field(
                ui,
                (&layer.id, key),
                &decimal(current),
                self.view.state.revision,
            ) else {
                return;
            };
            match numeric_fields(layer, key, &input) {
                Ok((_, fields)) => self.update_field(base, layer, fields),
                Err(message) => self.error = Some(message.into()),
            }
        });
    }

    pub(super) fn update_field(&mut self, base: u64, layer: &Layer, fields: Properties) {
        self.edit_at(
            base,
            "Свойства слоя",
            vec![Operation::set(layer.id.clone(), fields)],
            After::Stay,
        );
    }
}

fn numeric_fields(
    layer: &Layer,
    key: &str,
    input: &str,
) -> Result<(f32, Properties), &'static str> {
    let value = input
        .trim()
        .replace(',', ".")
        .parse::<f32>()
        .map_err(|_| "Укажи число")?;
    if !value.is_finite() {
        return Err("Укажи конечное число");
    }
    let mut fields = Properties::default();
    match key {
        "W" => fields.width = Some(value),
        "H" => fields.height = Some(value),
        "X" => fields.x = Some(value),
        "Y" => fields.y = Some(value),
        "Радиус" => {
            if !(0.0..=1_000_000.).contains(&value) {
                return Err("Радиус должен быть от 0 до 1 000 000");
            }
            fields.radius = Some(value);
        }
        "Угол, °" => {
            fields.transform = Some(etch_core::transform::Transform {
                rotation: value % 360.,
                ..layer.transform
            });
        }
        "Насыщенность" => {
            if let Ok(number) = input.trim().parse::<u16>() {
                fields.weight = Some(number);
            } else {
                return Err("Укажи целое число от 1 до 1000");
            }
        }
        "Интерлиньяж" => {
            fields.line_height = Some(value);
            if let Kind::Text { options, .. } = &layer.kind
                && options
                    .paragraphs
                    .as_slice()
                    .iter()
                    .any(|p| p.line_height.is_some())
            {
                let mut next = options.clone();
                next.paragraphs.reset(|p| p.line_height = None);
                fields.text_options = Some(next);
            }
        }
        "Трекинг" => fields.tracking = Some(value),
        "Непрозрачность, %" => fields.opacity = Some(value / 100.),
        "Заливка, %" => fields.fill_opacity = Some(value / 100.),
        "Толщина" | "Обводка, %" => {
            let mut stroke = layer.stroke.clone();
            if key == "Толщина" {
                stroke.width = value;
            } else {
                stroke.opacity = value / 100.;
            }
            fields.stroke = Some(stroke);
        }
        "Размер" => fields.size = Some(value),
        _ => return Err("Неизвестное свойство"),
    }
    Ok((value, fields))
}
