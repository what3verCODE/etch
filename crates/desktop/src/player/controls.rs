use super::connections::Trigger;
use crate::{After, Editor, Zoom};
use eframe::egui::{self, Ui};
use etch_core::{
    document::{Click, Layer, Page, new_id},
    edit::{Operation, Properties},
    prototype::{Animation, Direction, Easing, Effect, Flow, Interaction, Placement, Way},
    scene::Scene,
};

fn title<'a>(scenes: &'a [std::sync::Arc<Scene>], action: &Click) -> &'a str {
    match action {
        Click::None => "Нет действия",
        Click::Back => "Назад",
        Click::OpenUrl { .. } => "Показать ссылку",
        Click::CloseOverlay { .. } => "Закрыть оверлей",
        Click::Navigate { target, .. } | Click::OpenOverlay { target, .. } => scenes
            .iter()
            .find_map(|scene| scene.get(target))
            .map_or("Нет доски", |item| &item.layer.name),
    }
}

struct Draft<'a> {
    inspector: &'a mut crate::Inspector,
    scenes: &'a [std::sync::Arc<Scene>],
    id: &'a str,
    base: u64,
    invalid_url: bool,
}

impl Draft<'_> {
    fn link(&mut self, ui: &mut Ui, action: &mut Click) {
        egui::CollapsingHeader::new("Ссылка HTTP(S)")
            .default_open(matches!(action, Click::OpenUrl { .. }))
            .show(ui, |ui| {
                ui.weak("В просмотре откроется адрес без перехода на сайт.");
                let initial = match action {
                    Click::OpenUrl { url } => url.as_str(),
                    _ => "",
                };
                if let Some((base, url)) =
                    self.inspector
                        .field(ui, (self.id, "Адрес ссылки"), initial, self.base)
                {
                    if etch_core::prototype::valid_url(&url) {
                        *action = Click::OpenUrl { url };
                        self.base = base;
                    } else {
                        self.invalid_url = true;
                    }
                }
            });
    }

    fn number<T: std::fmt::Display + std::str::FromStr>(
        &mut self,
        ui: &mut Ui,
        label: &str,
        value: &mut T,
    ) {
        ui.horizontal(|ui| {
            ui.label(label);
            if let Some((base, text)) =
                self.inspector
                    .field(ui, (self.id, label), &value.to_string(), self.base)
                && let Ok(parsed) = text.trim().replace(',', ".").parse::<T>()
            {
                *value = parsed;
                self.base = base;
            }
        });
    }
}

pub(super) fn retarget(action: &mut Click, board: &str, page: Option<String>, overlay: bool) {
    let animation = action.animation();
    let target = board.to_owned();
    match (action, overlay) {
        (
            Click::OpenOverlay {
                target: id,
                page: parent,
                ..
            },
            true,
        )
        | (
            Click::Navigate {
                target: id,
                page: parent,
                ..
            },
            false,
        ) => {
            *id = target;
            *parent = page;
        }
        (link, true) => {
            *link = Click::OpenOverlay {
                target,
                page,
                placement: Placement::Center,
                close_outside: true,
                background: true,
                toggle: false,
                animation: animation.filter(|a| !matches!(a.effect, Effect::Push { .. })),
            }
        }
        (link, false) => {
            *link = Click::Navigate {
                target,
                page,
                preserve_scroll: false,
                animation,
            }
        }
    }
}

fn action_menu(
    ui: &mut Ui,
    event: &str,
    action: &mut Click,
    pages: &[Page],
    page: &Page,
    draft: &mut Draft<'_>,
) {
    let label = match action {
        Click::Navigate { .. } => format!("К доске · {}", title(draft.scenes, action)),
        Click::OpenOverlay { .. } => format!("Оверлей · {}", title(draft.scenes, action)),
        _ => title(draft.scenes, action).to_owned(),
    };
    let response = egui::ComboBox::from_id_salt("interaction")
        .width(ui.available_width())
        .truncate()
        .selected_text(label)
        .show_ui(ui, |ui| {
            ui.selectable_value(action, Click::None, "Нет действия");
            ui.selectable_value(action, Click::Back, "Назад");
            ui.selectable_value(
                action,
                Click::CloseOverlay {
                    target: None,
                    animation: None,
                },
                "Закрыть оверлей",
            );
            for (overlay, caption) in [(false, "Перейти на доску"), (true, "Открыть оверлей")]
            {
                ui.separator();
                ui.weak(caption);
                let destinations = pages.iter().zip(draft.scenes);
                for (target_page, scene) in destinations
                    .clone()
                    .filter(|(p, _)| p.id == page.id)
                    .chain(destinations.filter(|(p, _)| p.id != page.id))
                {
                    let boards = |ui: &mut Ui| {
                        let available = scene.items.iter().filter(|item| {
                            if overlay {
                                item.viewer_surface()
                            } else {
                                item.viewer_screen(target_page)
                            }
                        });
                        let roots = available.clone().filter(|item| item.parent.is_none());
                        let nested = available.filter(|item| item.parent.is_some());
                        for (i, item) in roots.chain(nested).enumerate() {
                            let board = &item.layer;
                            let selected = match action {
                                Click::Navigate { target, .. } => !overlay && target == &board.id,
                                Click::OpenOverlay { target, .. } => overlay && target == &board.id,
                                _ => false,
                            };
                            let kind = if overlay {
                                "Оверлей"
                            } else {
                                "К доске"
                            };
                            let label = format!("{kind} {}  ·  {}", i + 1, board.name);
                            if ui.selectable_label(selected, label).clicked() && !selected {
                                let parent =
                                    (target_page.id != page.id).then(|| target_page.id.clone());
                                retarget(action, &board.id, parent, overlay);
                            }
                        }
                    };
                    ui.push_id((overlay, &target_page.id), |ui| {
                        egui::CollapsingHeader::new(&target_page.name)
                            .default_open(target_page.id == page.id)
                            .show(ui, boards);
                    });
                }
            }
        })
        .response;
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::ComboBox,
            response.enabled(),
            format!("Действие {}", event.to_lowercase()),
        )
    });
    draft.link(ui, action);
    action_options(ui, action, draft);
}

fn action_options(ui: &mut Ui, action: &mut Click, draft: &mut Draft<'_>) {
    if let Click::OpenOverlay {
        placement,
        background,
        close_outside,
        toggle,
        ..
    } = action
    {
        ui.checkbox(toggle, "Переключать оверлей");
        ui.checkbox(background, "Затемнение");
        ui.checkbox(close_outside, "Закрывать по нажатию снаружи");
        let choices = [
            (Placement::Center, "По центру"),
            (Placement::TopLeft, "Вверху слева"),
            (Placement::TopCenter, "Вверху"),
            (Placement::TopRight, "Вверху справа"),
            (Placement::BottomLeft, "Внизу слева"),
            (Placement::BottomCenter, "Внизу"),
            (Placement::BottomRight, "Внизу справа"),
            (Placement::Manual { x: 0., y: 0. }, "Вручную"),
        ];
        let current = choices
            .iter()
            .find(|(p, _)| p == placement)
            .map_or("Вручную", |(_, label)| *label);
        egui::ComboBox::from_id_salt("placement")
            .selected_text(current)
            .show_ui(ui, |ui| {
                for (p, name) in choices {
                    ui.selectable_value(placement, p, name);
                }
            });
        if let Placement::Manual { x, y } = placement {
            ui.columns(2, |cols| {
                draft.number(&mut cols[0], "X", x);
                draft.number(&mut cols[1], "Y", y);
            });
        }
    }
    if let Click::Navigate {
        preserve_scroll, ..
    } = action
    {
        ui.checkbox(preserve_scroll, "Сохранить прокрутку");
    }
    let (animation, navigation) = match action {
        Click::Navigate { animation, .. } => (animation, true),
        Click::OpenOverlay { animation, .. } | Click::CloseOverlay { animation, .. } => {
            (animation, false)
        }
        Click::None | Click::Back | Click::OpenUrl { .. } => return,
    };
    animation_options(ui, animation, navigation, draft);
}

fn animation_options(
    ui: &mut Ui,
    animation: &mut Option<Animation>,
    navigation: bool,
    draft: &mut Draft<'_>,
) {
    let current = animation.map(|a| a.effect);
    let direction = match current {
        Some(Effect::Push { direction } | Effect::Slide { direction, .. }) => direction,
        _ => Direction::Right,
    };
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(animation, None, "Без анимации");
        let slide = Effect::Slide {
            direction,
            way: Way::In,
            offset_effect: false,
        };
        for (effect, label) in [
            (Effect::Dissolve, "Растворение"),
            (slide, "Сдвиг"),
            (Effect::Push { direction }, "Вытеснение"),
        ] {
            if !navigation && matches!(effect, Effect::Push { .. }) {
                continue;
            }
            let active = current
                .is_some_and(|c| std::mem::discriminant(&c) == std::mem::discriminant(&effect));
            if ui.selectable_label(active, label).clicked() && !active {
                animation
                    .get_or_insert(Animation {
                        duration_ms: 300,
                        easing: Easing::Linear,
                        effect,
                    })
                    .effect = effect;
            }
        }
    });
    let Some(animation) = animation else {
        return;
    };
    if let Effect::Push { direction } | Effect::Slide { direction, .. } = &mut animation.effect {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(direction, Direction::Left, "Влево");
            ui.selectable_value(direction, Direction::Right, "Вправо");
            ui.selectable_value(direction, Direction::Up, "Вверх");
            ui.selectable_value(direction, Direction::Down, "Вниз");
        });
    }
    if navigation
        && let Effect::Slide {
            way, offset_effect, ..
        } = &mut animation.effect
    {
        ui.horizontal(|ui| {
            ui.selectable_value(way, Way::In, "Появление");
            ui.selectable_value(way, Way::Out, "Уход");
        });
        ui.checkbox(offset_effect, "Смещение фона");
    }
    draft.number(ui, "Длительность, мс", &mut animation.duration_ms);
    let curves = [
        (Easing::Linear, "Линейно"),
        (Easing::Ease, "Плавно"),
        (Easing::EaseIn, "Ускорение"),
        (Easing::EaseOut, "Замедление"),
        (Easing::EaseInOut, "Ускорение и замедление"),
    ];
    let label = curves
        .iter()
        .find(|(e, _)| *e == animation.easing)
        .map(|(_, label)| *label);
    egui::ComboBox::from_id_salt("easing")
        .width(ui.available_width())
        .selected_text(label.unwrap_or_default())
        .show_ui(ui, |ui| {
            for (easing, label) in curves {
                ui.selectable_value(&mut animation.easing, easing, label);
            }
        });
}

fn actions(
    ui: &mut Ui,
    layer: &Layer,
    pages: &[Page],
    page: &Page,
    draft: &mut Draft<'_>,
) -> Properties {
    let mut click = layer.click.clone();
    let event = "При щелчке";
    ui.label(event);
    action_menu(ui, event, &mut click, pages, page, draft);
    let mut interactions = layer.interactions.clone();
    for (trigger, title) in [
        (Trigger::Enter, "При наведении"),
        (Trigger::Leave, "При уходе указателя"),
        (Trigger::Timer, "После задержки"),
        (Trigger::Press, "На время нажатия"),
        (Trigger::Over, "На время наведения"),
    ] {
        let position = interactions
            .iter()
            .position(|event| Trigger::event(event) == trigger);
        let current = position.map(|i| &interactions[i]);
        let mut action = current.map_or(Click::None, |e| e.action().clone());
        let mut delay_ms = if let Some(Interaction::AfterDelay { delay_ms, .. }) = current {
            *delay_ms
        } else {
            1000
        };
        ui.push_id(trigger, |ui| {
            egui::CollapsingHeader::new(title)
                .default_open(current.is_some())
                .show(ui, |ui| {
                    if trigger == Trigger::Timer && !action.is_none() {
                        draft.number(ui, "Задержка, мс", &mut delay_ms);
                    }
                    if matches!(trigger, Trigger::Press|Trigger::Over) {
                        ui.weak("Когда жест закончится, оверлей вернётся в прежнее состояние. Переход на другую доску сохранится.");
                    }
                    action_menu(ui, title, &mut action, pages, page, draft);
                });
        });
        if action.is_none() {
            if let Some(position) = position {
                interactions.remove(position);
            }
        } else {
            let event = match trigger {
                Trigger::Enter => Interaction::MouseEnter { action },
                Trigger::Leave => Interaction::MouseLeave { action },
                Trigger::Timer => Interaction::AfterDelay { action, delay_ms },
                Trigger::Press => Interaction::MousePress { action },
                Trigger::Over => Interaction::MouseOver { action },
                Trigger::Click => continue,
            };
            if let Some(position) = position {
                interactions[position] = event;
            } else {
                interactions.push(event);
            }
        }
    }
    Properties {
        click: (click != layer.click).then_some(click),
        interactions: (interactions != layer.interactions).then_some(interactions),
        ..Properties::default()
    }
}

impl Editor {
    pub(crate) fn prototype(&mut self, ui: &mut Ui, page: &Page, scene: &Scene) {
        if ui.button("Запустить просмотр     G V").clicked() {
            self.play(page, scene);
        }
        ui.separator();
        if let Some(item) = self.selected(scene) {
            ui.strong(&item.layer.name);
            let enabled = self.actor.can_edit() && page.library.is_none() && !item.locked;
            if enabled && super::connections::board(scene, item).is_some() {
                ui.weak("Перетащи маркер к другой доске. На пустом месте связь удалится.");
            }
            let mut draft = Draft {
                inspector: &mut self.inspector,
                scenes: &self.view.scenes,
                id: &item.layer.id,
                base: self.view.state.revision,
                invalid_url: false,
            };
            let fields = ui
                .add_enabled_ui(enabled, |ui| {
                    ui.push_id(&item.layer.id, |ui| {
                        actions(
                            ui,
                            &item.layer,
                            &self.view.state.document.pages,
                            page,
                            &mut draft,
                        )
                    })
                    .inner
                })
                .inner;
            if draft.invalid_url {
                self.flash(
                    "Введи полный адрес HTTP(S) без пробелов, логина и пароля. До 4096 байт.",
                );
            } else if fields != Properties::default() {
                let base = draft.base;
                self.edit_interaction(page, scene, item, fields, base, None);
            }
        } else {
            ui.weak("Выдели слой и выбери действие.");
        }
        self.flow_controls(ui, page, scene);
        ui.add_space(12.);
        ui.separator();
        ui.label("ДОСКИ");
        for item in scene.items.iter().filter(|item| item.viewer_screen(page)) {
            let layer = &item.layer;
            if ui.button(&layer.name).clicked() {
                self.canvas.select(&layer.id, false);
                self.zoom = Some(Zoom::Selected);
            }
        }
    }

    fn flow_controls(&mut self, ui: &mut Ui, page: &Page, scene: &Scene) {
        ui.separator();
        ui.label("ПОТОКИ");
        let mut flows = page.flows.clone();
        let mut base = self.view.state.revision;
        for flow in &page.flows {
            ui.horizontal(|ui| {
                let playable = scene
                    .get(&flow.start)
                    .is_some_and(|item| item.viewer_screen(page));
                if ui
                    .add_enabled(playable, egui::Button::new("▶"))
                    .on_hover_text("Открыть поток")
                    .on_disabled_hover_text("Доска исключена из просмотра")
                    .clicked()
                {
                    self.start_flow(&flow.start);
                }
                if self.actor.can_edit() && page.library.is_none() {
                    if ui.small_button("×").on_hover_text("Убрать поток").clicked() {
                        flows.retain(|f| f.id != flow.id);
                    }
                    if let Some((revision, name)) =
                        self.inspector
                            .field(ui, (&flow.id, "Название потока"), &flow.name, base)
                        && let Some(changed) = flows.iter_mut().find(|f| f.id == flow.id)
                    {
                        changed.name = name;
                        base = revision;
                    }
                } else {
                    ui.label(&flow.name);
                }
            });
        }
        if self.actor.can_edit()
            && page.library.is_none()
            && let Some(item) = self.selected(scene)
            && !item.locked
            && item.viewer_surface()
            && item.layer.hide_in_viewer != Some(true)
            && !flows.iter().any(|f| f.start == item.layer.id)
            && ui.button("+  Начать поток здесь").clicked()
        {
            flows.push(Flow {
                id: new_id(),
                name: item.layer.name.clone(),
                start: item.layer.id.clone(),
            });
        }
        if flows != page.flows {
            self.edit_at(
                base,
                "Начало потока",
                vec![Operation::SetFlows {
                    page: page.id.clone(),
                    flows,
                }],
                After::Stay,
            );
        }
    }
}
