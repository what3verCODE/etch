use super::Report;
use super::shape::number;
use etch_core::{
    document::{Click, Kind, Layer, Page, valid_id},
    prototype::{
        Animation, DURATION_MS, Direction, Easing, Effect, Flow, Interaction, Placement, Way,
        boards,
    },
};
use serde::Deserialize as _;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

struct Resolver<'a> {
    page: &'a str,
    screens: &'a HashMap<String, String>,
    report: &'a mut Report,
}

// Read each layer once. Nested destinations and frames on later pages are
// available only after the entire file has been reconstructed.
pub(super) fn resolve(pages: &mut [Page], mut events: HashMap<String, Value>, report: &mut Report) {
    if events.is_empty() {
        return;
    }
    let screens = pages
        .iter()
        .flat_map(|page| boards(&page.layers).map(|layer| (layer.id.clone(), page.id.clone())))
        .collect();
    for page in pages {
        let mut resolver = Resolver {
            page: &page.id,
            screens: &screens,
            report,
        };
        resolver.visit(&mut page.layers, &mut events);
    }
}

impl Resolver<'_> {
    fn issue(&mut self, id: &str, reason: &str) {
        self.report.warn(Some(self.page), Some(id), reason);
    }

    fn visit(&mut self, layers: &mut [Arc<Layer>], events: &mut HashMap<String, Value>) {
        for layer in layers {
            if events.is_empty() {
                return;
            }
            if let Some(data) = events.remove(&layer.id) {
                self.interactions(Arc::make_mut(layer), &data);
            }
            if !layer.children().is_empty()
                && let Kind::Board { children } | Kind::Group { children } =
                    &mut Arc::make_mut(layer).kind
            {
                self.visit(children, events);
            }
        }
    }
}

pub(super) fn flows(meta: &Value, page: &mut Page, report: &mut Report) {
    let source = meta
        .get("flows")
        .unwrap_or_else(|| &meta["options"]["flows"]);
    if source.is_null() {
        return;
    }
    let Some(items) = source.as_object() else {
        report.warn(Some(&page.id), None, "Неизвестный список потоков");
        return;
    };
    for (id, flow) in items {
        if let (Some(name), Some(start)) = (flow["name"].as_str(), flow["startingFrame"].as_str())
            && valid_id(id)
            && flow["id"] == *id
            && page.is_screen(start)
            && !name.trim().is_empty()
        {
            page.flows.push(Flow {
                id: id.clone(),
                name: name.into(),
                start: start.into(),
            });
        } else {
            report.warn(
                Some(&page.id),
                None,
                &format!("Не удалось привязать поток {id}"),
            );
        }
    }
}

fn placement(action: &Value) -> Option<Placement> {
    Some(match action["overlayPosType"].as_str()? {
        "manual" => Placement::Manual {
            x: number(&action["overlayPosition"]["x"])?,
            y: number(&action["overlayPosition"]["y"])?,
        },
        "center" => Placement::Center,
        "top-left" => Placement::TopLeft,
        "top-center" => Placement::TopCenter,
        "top-right" => Placement::TopRight,
        "bottom-left" => Placement::BottomLeft,
        "bottom-center" => Placement::BottomCenter,
        "bottom-right" => Placement::BottomRight,
        _ => return None,
    })
}

fn animation(raw: &Value, click: &Click) -> Result<Animation, &'static str> {
    let direction =
        || Direction::deserialize(&raw["direction"]).map_err(|_| "неизвестное направление");
    let effect = match raw["animationType"].as_str() {
        Some("dissolve") => Effect::Dissolve,
        Some("push") => Effect::Push {
            direction: direction()?,
        },
        Some("slide") => Effect::Slide {
            direction: direction()?,
            way: Way::deserialize(&raw["way"]).map_err(|_| "неизвестный тип сдвига")?,
            offset_effect: raw["offsetEffect"].as_bool().ok_or("не задано смещение")?,
        },
        _ => return Err("неизвестный эффект"),
    };
    let easing = match raw["easing"].as_str() {
        Some("linear") => Easing::Linear,
        Some("ease") => Easing::Ease,
        Some("ease-in") => Easing::EaseIn,
        Some("ease-out") => Easing::EaseOut,
        Some("ease-in-out") => Easing::EaseInOut,
        _ => return Err("неизвестная кривая скорости"),
    };
    let duration_ms =
        u32::deserialize(&raw["duration"]).map_err(|_| "недопустимая длительность")?;
    let animation = Animation {
        duration_ms,
        easing,
        effect,
    };
    if animation.valid_for(click) {
        Ok(animation)
    } else if !DURATION_MS.contains(&duration_ms) {
        Err("недопустимая длительность")
    } else if matches!(click, Click::OpenUrl { .. }) {
        Err("для ссылки анимация недоступна")
    } else if matches!(click, Click::Back) {
        Err("для возврата анимация недоступна")
    } else {
        Err("вытеснение недоступно для оверлеев")
    }
}

impl Resolver<'_> {
    fn action(&mut self, id: &str, action: &Value) -> Option<Click> {
        let destination = action["destination"].as_str();
        let mut click = match action["actionType"].as_str() {
            Some("navigate" | "open-overlay" | "toggle-overlay") => {
                let page = match &action["destination"] {
                    // Penpot сохраняет действия ещё до выбора доски.
                    Value::Null => None,
                    Value::String(target) if valid_id(target) => {
                        let Some(page) = self.screens.get(target) else {
                            self.issue(id, &format!("Не найдена доска перехода «{target}»"));
                            return None;
                        };
                        (page != self.page).then(|| page.clone())
                    }
                    _ => {
                        self.issue(id, "Недопустимый идентификатор доски перехода");
                        return None;
                    }
                };
                let target = destination.map(str::to_owned);
                if action["actionType"] == "navigate" {
                    Some(Click::Navigate {
                        target,
                        page,
                        preserve_scroll: action["preserveScroll"] == true,
                        animation: None,
                    })
                } else {
                    let placement = placement(action).unwrap_or_else(|| {
                        self.issue(id, "Положение оверлея неизвестно, использован центр");
                        Placement::Center
                    });
                    let relative_to = match &action["positionRelativeTo"] {
                        Value::String(anchor) if valid_id(anchor) => Some(anchor.clone()),
                        Value::Null => None,
                        _ => {
                            self.issue(id, "Некорректная опора оверлея");
                            None
                        }
                    };
                    Some(Click::OpenOverlay {
                        target,
                        page,
                        placement,
                        relative_to,
                        background: action["backgroundOverlay"] == true,
                        close_outside: action["closeClickOutside"] == true,
                        toggle: action["actionType"] == "toggle-overlay",
                        animation: None,
                    })
                }
            }
            Some("prev-screen") => Some(Click::Back),
            Some("open-url") => {
                let Some(url) = action["url"]
                    .as_str()
                    .filter(|url| etch_core::prototype::valid_url(url))
                else {
                    self.issue(id,"Ссылка пропущена. Для предпросмотра нужен корректный адрес HTTP(S) без логина и пароля");
                    return None;
                };
                Some(Click::OpenUrl { url: url.into() })
            }
            Some("close-overlay") => {
                let target = destination
                    .filter(|id| self.screens.contains_key(*id))
                    .map(str::to_owned);
                if target.is_none() && destination.is_some() {
                    self.issue(
                        id,
                        "Цель закрытия не найдена, действие закроет текущий оверлей",
                    );
                }
                Some(Click::CloseOverlay {
                    target,
                    animation: None,
                })
            }
            _ => {
                self.issue(id, "Неизвестное действие прототипа");
                None
            }
        }?;
        if !action["animation"].is_null() {
            match animation(&action["animation"], &click) {
                Ok(parsed) => match &mut click {
                    Click::Navigate { animation, .. }
                    | Click::OpenOverlay { animation, .. }
                    | Click::CloseOverlay { animation, .. } => *animation = Some(parsed),
                    Click::None | Click::Back | Click::OpenUrl { .. } => (),
                },
                Err(reason) => self.issue(id, &format!("Анимация пропущена — {reason}")),
            }
        }
        Some(click)
    }

    fn interactions(&mut self, layer: &mut Layer, data: &Value) {
        let id = &layer.id;
        let Some(actions) = data.as_array() else {
            self.issue(id, "Неизвестный формат переходов");
            return;
        };

        for raw in actions {
            let Some(action) = self.action(id, raw) else {
                continue;
            };
            let event = raw["eventType"].as_str().unwrap_or_default();

            match event {
                "click" if layer.click.is_none() => layer.click = action,
                "click" => layer.interactions.push(Interaction::Click { action }),
                "mouse-enter" => layer.interactions.push(Interaction::MouseEnter { action }),
                "mouse-leave" => layer.interactions.push(Interaction::MouseLeave { action }),
                "mouse-press" => layer.interactions.push(Interaction::MousePress { action }),
                "mouse-over" => layer.interactions.push(Interaction::MouseOver { action }),
                "after-delay" => {
                    if let Ok(delay_ms) = u32::deserialize(&raw["delay"])
                        && DURATION_MS.contains(&delay_ms)
                    {
                        layer
                            .interactions
                            .push(Interaction::AfterDelay { delay_ms, action });
                    } else {
                        self.issue(id, "Недопустимая задержка");
                        continue;
                    }
                }
                _ => {
                    self.issue(id, "Неизвестное событие прототипа");
                    continue;
                }
            }
            self.report.interactions += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::archive};
    use serde_json::json;

    /// Пустая цель в Penpot оставляет заготовку перехода и все её параметры.
    #[test]
    fn unassigned_interactions_keep_their_trigger_and_settings_on_reopen() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"frame","interactions":[
                {"eventType":"after-delay","delay":600,"actionType":"navigate","preserveScroll":true,
                    "animation":{"animationType":"dissolve","duration":350,"easing":"linear"}},
                {"eventType":"click","actionType":"navigate","destination":null,"preserveScroll":false},
                {"eventType":"mouse-enter","actionType":"open-overlay","overlayPosType":"center","backgroundOverlay":true,"closeClickOutside":true},
                {"eventType":"mouse-leave","actionType":"toggle-overlay","overlayPosType":"top-left","backgroundOverlay":false,"closeClickOutside":false}
            ]}),
        );
        let preview = read(input, None).expect("import");
        assert_eq!(preview.report.interactions, 4);
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let saved = serde_json::to_vec(&preview.document).expect("save");
        let doc: etch_core::document::Document = serde_json::from_slice(&saved).expect("reopen");
        doc.validate().expect("drafts");
        let layer = doc.layer("a").expect("board");
        assert!(!layer.click.is_none());
        assert_eq!(layer.click.target(), None);
        assert_eq!(layer.interactions.len(), 3);
        assert!(
            layer
                .interactions
                .iter()
                .all(|i| i.action().target().is_none())
        );
        let props = serde_json::to_value(layer).expect("actions");
        assert_eq!(props["click"]["action"], "navigate");
        let events = &props["interactions"];
        assert_eq!(events[0]["event"], "after_delay");
        assert_eq!(events[0]["delay_ms"], 600);
        assert_eq!(events[0]["action"]["animation"]["duration_ms"], 350);
        assert_eq!(events[0]["action"]["preserve_scroll"], true);
        assert_eq!(events[1]["event"], "mouse_enter");
        assert_eq!(events[1]["action"]["placement"]["type"], "center");
        assert_eq!(events[1]["action"]["background"], true);
        assert_eq!(events[1]["action"]["close_outside"], true);
        assert_eq!(events[2]["event"], "mouse_leave");
        assert_eq!(events[2]["action"]["action"], "open_overlay");
        assert_eq!(events[2]["action"]["toggle"], true);
        assert_eq!(events[2]["action"]["placement"]["type"], "top_left");
        assert_eq!(events[2]["action"]["background"], false);
        assert_eq!(events[2]["action"]["close_outside"], false);
    }

    /// Ссылка на несуществующую доску не равнозначна пустому выбору.
    #[test]
    fn malformed_or_missing_boards_still_report_broken_interactions() {
        for target in [
            json!("gone"),
            json!(""),
            json!(123),
            json!({}),
            json!("untrusted/name"),
        ] {
            let input = archive(
                1,
                &["a", "b"],
                &json!({"interactions":[
                    {"eventType":"click","actionType":"navigate","destination":target}
                ]}),
            );
            let preview = read(input, None).expect("preview");
            assert_eq!(preview.report.issues.len(), 1);
            assert_eq!(preview.report.issues[0].layer.as_deref(), Some("a"));
            if target == "untrusted/name" {
                assert!(!preview.report.issues[0].reason.contains("untrusted/name"));
            }
            assert!(preview.document.layer("a").expect("layer").click.is_none());
        }
    }

    #[test]
    fn web_links_preserve_addresses_and_skip_unsupported_targets_without_echoing_them() {
        let target = "https://example.org/maps?q=North%20gate&name=Афиша#where";
        let input = archive(
            1,
            &["a", "b"],
            &json!({"interactions":[
                {"eventType":"click","actionType":"open-url","url":target},
                {"eventType":"mouse-enter","actionType":"open-url","url":"file:///private/project"},
                {"eventType":"mouse-leave","actionType":"open-url","url":"https://private.org/\n"},
                {"eventType":"after-delay","actionType":"open-url","url":"http://localhost:3000","delay":250}
            ]}),
        );
        let preview = read(input, None).expect("preview");
        let layer = serde_json::to_value(preview.document.layer("a")).expect("shape");
        assert_eq!(layer["click"], json!({"action":"open_url","url":target}));
        assert_eq!(
            layer["interactions"],
            json!([{"event":"after_delay","delay_ms":250,"action":{"action":"open_url","url":"http://localhost:3000"}}])
        );
        assert_eq!(preview.report.interactions, 2);
        assert_eq!(preview.report.issues.len(), 2);
        assert!(
            preview
                .report
                .issues
                .iter()
                .all(|issue| issue.layer.as_deref() == Some("a")
                    && issue.reason.contains("HTTP")
                    && !issue.reason.contains("private"))
        );
    }

    #[test]
    fn nested_boards_keep_their_penpot_viewer_flag_and_remain_valid_overlay_targets() {
        for (flag, hidden) in [
            (json!(true), true),
            (json!(false), false),
            (json!(null), false),
        ] {
            let source = archive(
                1,
                &["a", "b"],
                &json!({"type":"frame","hideInViewer":flag,
                "interactions":[{"eventType":"click","actionType":"open-overlay","destination":"a","overlayPosType":"center"}]}),
            );
            let imported = read(source, None).expect("nested board");
            let page = &imported.document.pages[0];
            let scene = etch_core::scene::Scene::for_document(&imported.document, page)
                .expect("projection");
            let item = scene.get("a").expect("overlay");
            assert_eq!(item.layer.hide_in_viewer, Some(hidden));
            assert_eq!(item.viewer_screen(page), !hidden);
            assert!(item.viewer_surface());
            assert_eq!(item.layer.click.target(), Some("a"));
            assert_eq!(imported.report.interactions, 1);
            assert!(
                imported.report.issues.is_empty(),
                "{:?}",
                imported.report.issues
            );
        }
    }

    #[test]
    fn an_invalid_viewer_flag_is_reported_but_the_board_is_preserved() {
        let source = archive(
            1,
            &["a", "b"],
            &json!({"type":"frame","hideInViewer":"yes"}),
        );
        let imported = read(source, None).expect("nested board");
        assert_eq!(
            imported.document.layer("a").expect("board").hide_in_viewer,
            Some(false)
        );
        assert!(
            imported
                .report
                .issues
                .iter()
                .any(|issue| issue.layer.as_deref() == Some("a")
                    && issue.reason.contains("hideInViewer"))
        );
    }

    #[test]
    fn invalid_effects_keep_the_destination_and_identify_the_problem() {
        for (animation, problem) in [
            (
                json!({"animationType":"slide","duration":100,"easing":"linear","direction":"sideways"}),
                "направление",
            ),
            (
                json!({"animationType":"dissolve","duration":0,"easing":"ease"}),
                "длительность",
            ),
            (
                json!({"animationType":"push","direction":"up","duration":500,"easing":"linear"}),
                "оверле",
            ),
        ] {
            let input = archive(
                1,
                &["a", "b"],
                &json!({"interactions":[
                    {"eventType":"click","actionType":"open-overlay","destination":"outer",
                        "overlayPosType":"center","animation":animation}
                ]}),
            );
            let preview = read(input, None).expect("preview");
            let click = &preview.document.layer("a").expect("button").click;
            assert_eq!(click.target(), Some("outer"));
            assert!(click.animation().is_none());
            assert!(
                preview.report.issues.iter().any(|issue| {
                    issue.page.as_deref() == Some("p")
                        && issue.layer.as_deref() == Some("a")
                        && issue.reason.contains(problem)
                }),
                "{:?}",
                preview.report.issues
            );
        }
    }

    #[test]
    fn reopening_preserves_a_relative_overlay_and_the_following_click_action() {
        let source = archive(
            1,
            &["a", "b"],
            &json!({"interactions":[
                {"eventType":"click","actionType":"open-overlay","destination":"outer",
                 "overlayPosType":"bottom-left","positionRelativeTo":"a"},
                {"eventType":"click","actionType":"prev-screen"}
            ]}),
        );
        let imported = read(source, None).expect("two click actions");
        assert!(imported.report.issues.is_empty());
        assert_eq!(imported.report.interactions, 2);
        let saved = serde_json::to_vec(&imported.document).expect("save");
        let doc: etch_core::document::Document = serde_json::from_slice(&saved).expect("open");
        let layer = serde_json::to_value(doc.layer("a")).expect("layer");
        assert_eq!(layer["click"]["relative_to"], "a");
        assert_eq!(layer["click"]["target"], "outer");
        assert_eq!(
            layer["interactions"],
            json!([{"event":"click","action":{"action":"back"}}])
        );
    }

    #[test]
    fn press_and_hover_keep_all_actions_in_source_order() {
        let source = archive(
            1,
            &["a", "b"],
            &json!({"interactions":[
                {"eventType":"mouse-press","actionType":"open-overlay","destination":"outer",
                 "overlayPosType":"bottom-left","closeClickOutside":true,"animation":{
                     "animationType":"dissolve","duration":180,"easing":"linear"}},
                {"eventType":"mouse-over","actionType":"toggle-overlay","destination":"outer",
                 "overlayPosType":"center","backgroundOverlay":true},
                {"eventType":"mouse-enter","actionType":"close-overlay","destination":"outer"},
                {"eventType":"mouse-press","actionType":"prev-screen"}
            ]}),
        );
        let imported = read(source, None).expect("temporary overlays");
        assert_eq!(imported.report.interactions, 4);
        assert!(imported.report.issues.is_empty());
        let layer = imported.document.layer("a").expect("layer");
        assert!(layer.click.is_none());
        assert_eq!(
            serde_json::to_value(&layer.interactions).expect("interactions"),
            json!([
                {"event":"mouse_press","action":{"action":"open_overlay","target":"outer",
                 "placement":{"type":"bottom_left"},"background":false,"close_outside":true,
                 "animation":{"duration_ms":180,"easing":"linear","effect":{"type":"dissolve"}}}},
                {"event":"mouse_over","action":{"action":"open_overlay","target":"outer","toggle":true,
                 "placement":{"type":"center"},"background":true,"close_outside":false}},
                {"event":"mouse_enter","action":{"action":"close_overlay","target":"outer"}},
                {"event":"mouse_press","action":{"action":"back"}}
            ])
        );
    }

    #[test]
    fn imports_transition_settings_for_navigation_toggling_and_closing() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"interactions":[
                {"eventType":"click","actionType":"navigate","destination":"outer",
                 "preserveScroll":true,"animation":{"animationType":"push","direction":"left",
                   "duration":320,"easing":"ease-in-out"}},
                {"eventType":"mouse-enter","actionType":"toggle-overlay","destination":"outer",
                 "overlayPosType":"bottom-right","backgroundOverlay":true,
                 "animation":{"animationType":"slide","duration":440,"easing":"ease-out",
                   "way":"out","direction":"up","offsetEffect":true}},
                {"eventType":"mouse-leave","actionType":"close-overlay","destination":"outer",
                 "animation":{"animationType":"dissolve","duration":120,"easing":"linear"}}
            ]}),
        );
        let preview = read(input, None).expect("animated export");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.interactions, 3);
        let layer = serde_json::to_value(preview.document.layer("a")).expect("saved layer");
        assert_eq!(
            layer["click"],
            json!({
                "action":"navigate","target":"outer","preserve_scroll":true,
                "animation":{"duration_ms":320,"easing":"ease_in_out",
                    "effect":{"type":"push","direction":"left"}}
            })
        );
        assert_eq!(
            layer["interactions"],
            json!([
                {"event":"mouse_enter","action":{
                    "action":"open_overlay","target":"outer","toggle":true,
                    "placement":{"type":"bottom_right"},"background":true,"close_outside":false,
                    "animation":{"duration_ms":440,"easing":"ease_out",
                        "effect":{"type":"slide","direction":"up","way":"out","offset_effect":true}}
                }},
                {"event":"mouse_leave","action":{
                    "action":"close_overlay","target":"outer",
                    "animation":{"duration_ms":120,"easing":"linear","effect":{"type":"dissolve"}}
                }}
            ])
        );
    }
}
