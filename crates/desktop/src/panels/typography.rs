use crate::{After, Editor};
use eframe::egui::{self, Ui};
use etch_core::{
    document::{Kind, Layer, new_id},
    edit::{Operation, Properties},
    scene::Scene,
    text::{Align, Decoration, Growth, LetterCase, TextOptions, Typography, VerticalAlign},
};
use std::sync::Arc;

fn capture(layer: &Layer) -> Option<Typography> {
    let Kind::Text {
        size,
        family,
        weight,
        line_height,
        tracking,
        options,
        ..
    } = &layer.kind
    else {
        return None;
    };
    Some(Typography {
        name: layer.name.clone(),
        path: String::new(),
        library: None,
        family: family.clone(),
        weight: *weight,
        size: *size,
        line_height: *line_height,
        tracking: *tracking,
        italic: options.italic,
        case: options.case,
    })
}

pub(super) fn style_title(style: &Typography) -> String {
    if style.path.is_empty() {
        style.name.clone()
    } else {
        format!("{}/{}", style.path, style.name)
    }
}

impl Editor {
    pub(super) fn fragment_controls(&mut self, ui: &mut Ui, layer: &Layer) {
        let Kind::Text { ranges, .. } = &layer.kind else {
            return;
        };
        if ui.add_enabled(self.inline.is_none(),egui::Button::new("Оформить фрагмент"))
            .on_hover_text("Выдели часть текста на холсте. Ctrl+B — жирный, Ctrl+I — курсив. Ctrl+Enter сохраняет, Esc отменяет.")
            .clicked() {
            self.start_text();
        }
        if ranges.is_empty() {
            return;
        }
        let Some(base) = layer.text_style() else {
            return;
        };
        let styles = &self.view.state.document.typographies;
        ui.weak("Свойства слоя задают основной стиль. У фрагментов есть свои настройки.");
        ui.collapsing(
            format!("Стили фрагментов · {}", ranges.len()),
            |ui| {
                egui::ScrollArea::vertical().max_height(172.).show_rows(
                    ui,
                    46.,
                    ranges.len(),
                    |ui, visible| {
                        for range in &ranges[visible] {
                            let style = base.with(Some(&range.style));
                            let name = if style.family.is_empty() {
                                "Системный"
                            } else {
                                style.family
                            };
                            let link = range.style.typography.as_ref().and_then(|id| {
                                let target = styles.get(id)?;
                                Some(format!("{} · {id}", style_title(target)))
                            });
                            let detail = format!(
                                "{}–{}  ·  {name}  {} px / {}",
                                range.start + 1,
                                range.end,
                                style.size,
                                style.weight
                            );
                            ui.horizontal(|ui| {
                                ui.colored_label(crate::style::color(style.fill), "●");
                                ui.add(egui::Label::new(&detail).truncate())
                                    .on_hover_text(&detail);
                            });
                            let info = if !style.family.is_empty()
                                && !etch_exchange::fonts::available(style.family)
                            {
                                format!(
                                    "Шрифт {name} не найден · {}",
                                    link.as_deref().unwrap_or(style.fill)
                                )
                            } else {
                                link.unwrap_or_else(|| {
                                    format!("{}  ·  {:.0} %", style.fill, style.fill_opacity * 100.)
                                })
                            };
                            ui.add(
                                egui::Label::new(egui::RichText::new(&info).weak().small())
                                    .truncate(),
                            )
                            .on_hover_text(info);
                        }
                    },
                );
            },
        );
    }

    fn apply_typography(&mut self, scene: &Scene, style: &str) {
        let ops = self
            .canvas
            .roots(scene)
            .into_iter()
            .filter_map(|id| {
                let item = scene.get(&id)?;
                let Kind::Text { options, .. } = &item.layer.kind else {
                    return None;
                };
                let mut bindings = item.layer.bindings.clone();
                bindings.retain(|&slot, _| {
                    etch_core::component::Attribute::for_slot(slot)
                        != etch_core::component::Attribute::Typography
                });
                Some(Operation::set(
                    id,
                    Properties {
                        text_options: Some(TextOptions {
                            style: Some(style.into()),
                            ..options.clone()
                        }),
                        bindings: (bindings != item.layer.bindings).then_some(bindings),
                        ..Properties::default()
                    },
                ))
            })
            .collect();
        self.edit("Применить стиль текста", ops, After::Stay);
    }

    pub(super) fn create_typography(&mut self, ui: &mut Ui, scene: &Scene) {
        if self.actor.can_edit()
            && let Some(style) = self.selected(scene).and_then(|item| capture(&item.layer))
        {
            let label = "Создать стиль из выделенного текста";
            let create = ui.add_enabled(self.pending.is_none(), egui::Button::new("+").small());
            create.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, create.enabled(), label)
            });
            if create.on_hover_text(label).clicked() {
                self.edit(
                    "Создать стиль",
                    vec![Operation::SetTypography {
                        id: new_id(),
                        style: Some(Arc::new(style)),
                    }],
                    After::Stay,
                );
            }
        }
    }

    pub(super) fn typography_asset(
        &mut self,
        ui: &mut Ui,
        scene: &Scene,
        id: &str,
        name: &str,
        linked: bool,
        enabled: bool,
    ) {
        let view = Arc::clone(&self.view);
        let Some(style) = view.state.document.typographies.get(id) else {
            return;
        };
        if self.actor.can_edit() && !linked && self.pending.is_none() {
            ui.menu_button("···", |ui| {
                let current = self.selected(scene).and_then(|item| capture(&item.layer));
                self.style_menu(ui, id, style, current.as_ref());
            });
        }
        if ui
            .add_enabled(enabled, egui::Button::new(name).frame(false).truncate())
            .on_hover_text(format!(
                "{name} · {id}\n{}   {} px  /  {}",
                style.family, style.size, style.weight
            ))
            .clicked()
        {
            self.apply_typography(scene, id);
        }
    }

    fn style_menu(
        &mut self,
        ui: &mut Ui,
        id: &str,
        style: &Typography,
        current: Option<&Typography>,
    ) {
        ui.set_width(228.);
        let revision = self.view.state.revision;
        if let Some((base, name)) =
            self.inspector
                .field(ui, (id, "Название стиля"), &style.name, revision)
        {
            self.edit_at(
                base,
                "Название стиля",
                vec![Operation::SetTypography {
                    id: id.into(),
                    style: Some(Arc::new(Typography {
                        name,
                        ..style.clone()
                    })),
                }],
                After::Stay,
            );
        }
        if let Some(next) = current
            && ui.button("Обновить из выделения").clicked()
        {
            self.edit(
                "Обновить стиль текста",
                vec![Operation::SetTypography {
                    id: id.into(),
                    style: Some(Arc::new(Typography {
                        name: style.name.clone(),
                        path: style.path.clone(),
                        library: style.library.clone(),
                        ..next.clone()
                    })),
                }],
                After::Stay,
            );
            ui.close();
        }
        if ui.button("Удалить неиспользуемый стиль").clicked() {
            self.edit(
                "Удалить стиль",
                vec![Operation::SetTypography {
                    id: id.into(),
                    style: None,
                }],
                After::Stay,
            );
            ui.close();
        }
    }

    pub(super) fn text_options(&mut self, ui: &mut Ui, layer: &Layer, options: &TextOptions) {
        let mut next = options.clone();
        if let Some(id) = &options.style
            && let Some(style) = self.view.state.document.typographies.get(id)
        {
            ui.horizontal(|ui| {
                if ui
                    .small_button("×")
                    .on_hover_text("Отвязать стиль")
                    .clicked()
                {
                    next.style = None;
                }
                let name = style_title(style);
                ui.add(egui::Label::new(&name).truncate())
                    .on_hover_text(format!("{name} · {id}"));
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut next.align, Align::Left, "Слева");
            ui.selectable_value(&mut next.align, Align::Center, "По центру");
            ui.selectable_value(&mut next.align, Align::Right, "Справа");
        });
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut next.vertical_align, VerticalAlign::Top, "Вверху");
            ui.selectable_value(
                &mut next.vertical_align,
                VerticalAlign::Center,
                "Посередине",
            );
            ui.selectable_value(&mut next.vertical_align, VerticalAlign::Bottom, "Внизу");
        });
        ui.horizontal(|ui| {
            ui.toggle_value(&mut next.italic, egui::RichText::new(" I ").italics())
                .on_hover_text("Курсив");
            for (value, letter, tip) in [
                (
                    Decoration::Underline,
                    egui::RichText::new(" U ").underline(),
                    "Подчёркнутый",
                ),
                (
                    Decoration::Strikethrough,
                    egui::RichText::new(" S ").strikethrough(),
                    "Зачёркнутый",
                ),
            ] {
                let selected = next.decoration == value;
                if ui
                    .selectable_label(selected, letter)
                    .on_hover_text(tip)
                    .clicked()
                {
                    next.decoration = if selected { Decoration::None } else { value };
                }
            }
            egui::ComboBox::from_id_salt("case")
                .width(110.)
                .selected_text("Регистр")
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut next.case, LetterCase::None, "Исходный");
                    ui.selectable_value(&mut next.case, LetterCase::Uppercase, "ВЕРХНИЙ");
                    ui.selectable_value(&mut next.case, LetterCase::Lowercase, "нижний");
                    ui.selectable_value(&mut next.case, LetterCase::Capitalize, "С Заглавной");
                });
        });
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut next.growth, Growth::Fixed, "Фикс.");
            ui.selectable_value(&mut next.growth, Growth::AutoWidth, "Автоширина");
            ui.selectable_value(&mut next.growth, Growth::AutoHeight, "Автовысота");
        });
        if next != *options {
            self.set(
                &layer.id,
                Properties {
                    text_options: Some(next),
                    ..Properties::default()
                },
            );
        }
    }
}
