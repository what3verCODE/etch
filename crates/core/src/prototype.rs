mod link;
mod scroll;
mod viewer;

use crate::document::Layer;
pub use link::valid_url;
use schemars::JsonSchema;
pub use scroll::Scrolling;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
pub use viewer::{ViewerVisibility, boards};

pub const DURATION_MS: std::ops::RangeInclusive<u32> = 1..=86_400_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Flow {
    pub id: String,
    pub name: String,
    pub start: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Placement {
    #[default]
    Center,
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
    Manual {
        x: f32,
        y: f32,
    },
}

const fn enabled() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Easing {
    #[default]
    Linear,
    Ease,
    EaseIn,
    EaseOut,
    EaseInOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Way {
    #[default]
    In,
    Out,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Effect {
    Dissolve,
    Slide {
        direction: Direction,
        #[serde(default)]
        way: Way,
        #[serde(default)]
        offset_effect: bool,
    },
    Push {
        direction: Direction,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Animation {
    pub duration_ms: u32,
    #[serde(default)]
    pub easing: Easing,
    pub effect: Effect,
}

impl Animation {
    #[must_use]
    pub fn valid_for(self, action: &Click) -> bool {
        DURATION_MS.contains(&self.duration_ms)
            && match action {
                Click::Navigate { .. } => true,
                Click::OpenOverlay { .. } | Click::CloseOverlay { .. } => {
                    !matches!(self.effect, Effect::Push { .. })
                }
                Click::None | Click::Back | Click::OpenUrl { .. } => false,
            }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Click {
    #[default]
    None,
    Navigate {
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<String>,
        #[serde(default)]
        preserve_scroll: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        animation: Option<Animation>,
    },
    OpenOverlay {
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<String>,
        #[serde(default)]
        placement: Placement,
        #[serde(default = "enabled")]
        background: bool,
        #[serde(default = "enabled")]
        close_outside: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        toggle: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        animation: Option<Animation>,
    },
    CloseOverlay {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        animation: Option<Animation>,
    },
    /// Preview a plain HTTP(S) address without opening any external application.
    OpenUrl {
        url: String,
    },
    Back,
}

impl Click {
    #[must_use]
    pub fn target(&self) -> Option<&str> {
        match self {
            Self::Navigate { target, .. } | Self::OpenOverlay { target, .. } => Some(target),
            Self::CloseOverlay { target, .. } => target.as_deref(),
            _ => None,
        }
    }

    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    #[must_use]
    pub const fn animation(&self) -> Option<Animation> {
        match self {
            Self::OpenOverlay { animation, .. }
            | Self::CloseOverlay { animation, .. }
            | Self::Navigate { animation, .. } => *animation,
            Self::None | Self::Back | Self::OpenUrl { .. } => None,
        }
    }

    fn valid(&self, local: &str, screens: &HashMap<&str, &str>) -> bool {
        if self
            .animation()
            .is_some_and(|animation| !animation.valid_for(self))
        {
            return false;
        }
        if let Self::OpenOverlay {
            placement: Placement::Manual { x, y },
            ..
        } = self
            && (!(-10_000_000.0..=10_000_000.).contains(x)
                || !(-10_000_000.0..=10_000_000.).contains(y))
        {
            return false;
        }
        match self {
            Self::Navigate { target, page, .. } | Self::OpenOverlay { target, page, .. } => {
                screens.get(target.as_str()).copied() == Some(page.as_deref().unwrap_or(local))
            }
            Self::CloseOverlay { target, .. } => target
                .as_ref()
                .is_none_or(|id| screens.contains_key(id.as_str())),
            Self::OpenUrl { url } => valid_url(url),
            Self::None | Self::Back => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum Interaction {
    MouseEnter { action: Click },
    MouseLeave { action: Click },
    MousePress { action: Click },
    MouseOver { action: Click },
    AfterDelay { delay_ms: u32, action: Click },
}

impl Interaction {
    #[must_use]
    pub const fn action(&self) -> &Click {
        match self {
            Self::MouseEnter { action }
            | Self::MouseLeave { action }
            | Self::MousePress { action }
            | Self::MouseOver { action }
            | Self::AfterDelay { action, .. } => action,
        }
    }

    pub const fn action_mut(&mut self) -> &mut Click {
        match self {
            Self::MouseEnter { action }
            | Self::MouseLeave { action }
            | Self::MousePress { action }
            | Self::MouseOver { action }
            | Self::AfterDelay { action, .. } => action,
        }
    }
}

impl Layer {
    pub(crate) fn validate_prototype(
        &self,
        page: &str,
        screens: &HashMap<&str, &str>,
    ) -> Result<(), String> {
        if !self.click.valid(page, screens) {
            return Err(format!("invalid prototype action on layer {}", self.id));
        }
        let mut events = [false; 5];
        for interaction in &self.interactions {
            let index = match interaction {
                Interaction::MouseEnter { .. } => 0,
                Interaction::MouseLeave { .. } => 1,
                Interaction::AfterDelay { delay_ms, .. } if DURATION_MS.contains(delay_ms) => 2,
                Interaction::MousePress { .. } => 3,
                Interaction::MouseOver { .. } => 4,
                Interaction::AfterDelay { .. } => {
                    return Err(format!("invalid timer on {}", self.id));
                }
            };
            if events[index]
                || interaction.action().is_none()
                || !interaction.action().valid(page, screens)
            {
                return Err(format!(
                    "invalid or duplicate prototype event on {}",
                    self.id
                ));
            }
            events[index] = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{document::Document, edit::Operation};
    use serde_json::json;

    #[test]
    fn animated_navigation_and_toggling_round_trip_in_the_same_edit() {
        let doc = Document::starter();
        let old = &doc.layer("cover").expect("poster").click;
        assert_eq!(
            serde_json::to_value(old).expect("existing link"),
            json!({"action":"navigate","target":"event","preserve_scroll":false})
        );
        let data = json!([
            {"op":"set","id":"cover","fields":{"click":{
                "action":"navigate","target":"event","preserve_scroll":true,
                "animation":{"duration_ms":450,"easing":"ease_out",
                    "effect":{"type":"push","direction":"left"}}
            }}},
            {"op":"set","id":"buy","fields":{"interactions":[
                {"event":"mouse_enter","action":{
                    "action":"open_overlay","target":"board","page":"sample","toggle":true,
                    "placement":{"type":"center"},"background":true,"close_outside":true,
                    "animation":{"duration_ms":300,"easing":"linear","effect":{"type":"dissolve"}}
                }}
            ]}}
        ]);
        let changes: Vec<Operation> = serde_json::from_value(data.clone()).expect("edit");
        let applied = doc.apply(&changes).expect("animated prototype");
        let saved = serde_json::to_vec(&applied.document).expect("save");
        let opened: Document = serde_json::from_slice(&saved).expect("reopen");
        assert_eq!(
            serde_json::to_value(&opened.layer("cover").expect("cover").click).expect("click"),
            data[0]["fields"]["click"]
        );
        assert_eq!(
            serde_json::to_value(&opened.layer("buy").expect("button").interactions)
                .expect("interactions"),
            data[1]["fields"]["interactions"]
        );
        assert_eq!(opened.revert(&applied.inverse).expect("undo").document, doc);
    }

    #[test]
    fn temporary_mouse_actions_round_trip_with_other_events_and_validate_independently() {
        let doc = Document::starter();
        let events = json!([
            {"event":"mouse_press","action":{"action":"open_overlay","target":"board","page":"sample","placement":{"type":"bottom_right"},"background":false,"close_outside":false}},
            {"event":"mouse_over","action":{"action":"close_overlay","target":"event"}},
            {"event":"mouse_enter","action":{"action":"back"}},
            {"event":"mouse_leave","action":{"action":"back"}},
            {"event":"after_delay","delay_ms":320,"action":{"action":"back"}}
        ]);
        let apply = |interactions: serde_json::Value| {
            let change: Operation = serde_json::from_value(json!({
                "op":"set","id":"cover","fields":{"interactions": interactions}
            }))
            .expect("temporary prototype actions");
            doc.apply(&[change])
        };
        let changed = apply(events.clone()).expect("independent triggers");
        let saved = serde_json::to_value(&changed.document).expect("save");
        let opened: Document = serde_json::from_value(saved).expect("read");
        assert_eq!(
            serde_json::to_value(&opened.layer("cover").expect("poster").interactions)
                .expect("events"),
            events
        );
        let undone = opened.revert(&changed.inverse).expect("undo");
        assert_eq!(undone.document, doc);
        assert_eq!(doc.revert(&undone.inverse).expect("redo").document, opened);
        for event in ["mouse_press", "mouse_over"] {
            let valid = json!({"event":event,"action":{"action":"back"}});
            assert!(apply(json!([valid, valid])).is_err());
            for invalid in [
                json!({"action":"none"}),
                json!({"action":"navigate","target":"missing"}),
                json!({"action":"open_overlay","target":"board"}),
            ] {
                assert!(apply(json!([{"event":event,"action":invalid}])).is_err());
            }
        }
    }

    #[test]
    fn invalid_timing_and_push_on_overlays_reject_the_whole_change() {
        let doc = Document::starter();
        for click in [
            json!({"action":"navigate","target":"event",
                "animation":{"duration_ms":0,"effect":{"type":"dissolve"}}}),
            json!({"action":"open_overlay","target":"event",
                "animation":{"duration_ms":86_400_001,"effect":{"type":"dissolve"}}}),
            json!({"action":"open_overlay","target":"event",
                "animation":{"duration_ms":200,"effect":{"type":"push","direction":"up"}}}),
            json!({"action":"close_overlay",
                "animation":{"duration_ms":200,"effect":{"type":"push","direction":"down"}}}),
        ] {
            let changes: Vec<Operation> = serde_json::from_value(json!([
                {"op":"set","id":"cover","fields":{"name":"Changed"}},
                {"op":"set","id":"buy","fields":{"click":click}}
            ]))
            .expect("valid operation shape");
            let result = doc.apply(&changes);
            assert!(result.is_err_and(|e| e.contains("buy")), "{click}");
        }
    }
}
