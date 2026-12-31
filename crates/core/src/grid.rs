//! Board-local design grids. They do not participate in child layout or painting exports.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Editor overlays only. A board can combine multiple sets of columns, rows, and squares.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Grid {
    Square(Square),
    Column(Bands),
    Row(Bands),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Square {
    /// Distance between adjacent grid lines in document units.
    pub size: f32,
    pub color: String,
    pub opacity: f32,
    pub display: bool,
}

impl Default for Square {
    fn default() -> Self {
        Self {
            size: 16.,
            color: "#59B9E2".into(),
            opacity: 0.4,
            display: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    #[default]
    Stretch,
    /// Top for rows.
    Left,
    Center,
    /// Bottom for rows.
    Right,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Bands {
    /// Number of columns or rows. A null count fits as many fixed-size bands as possible.
    pub size: Option<u16>,
    pub align: Align,
    /// Width of a column or height of a row. Null shares the available space.
    pub item_length: Option<f32>,
    pub gutter: f32,
    pub margin: f32,
    pub color: String,
    pub opacity: f32,
    pub display: bool,
}

impl Default for Bands {
    fn default() -> Self {
        Self {
            size: Some(12),
            align: Align::Stretch,
            item_length: None,
            gutter: 8.,
            margin: 0.,
            color: "#DE4762".into(),
            opacity: 0.1,
            display: true,
        }
    }
}

impl Grid {
    pub const MAX_PER_BOARD: usize = 16;

    #[must_use]
    pub fn valid(&self) -> bool {
        let length = 0.01..=1_000_000.;
        let space = 0.0..=1_000_000.;
        let (color, opacity, _) = self.style();
        crate::document::rgb(color).is_some()
            && (0.0..=1.0).contains(&opacity)
            && match self {
                Self::Square(grid) => length.contains(&grid.size),
                Self::Column(grid) | Self::Row(grid) => {
                    grid.size != Some(0)
                        && (grid.size.is_some() || grid.item_length.is_some())
                        && grid.item_length.is_none_or(|value| length.contains(&value))
                        && space.contains(&grid.gutter)
                        && space.contains(&grid.margin)
                }
            }
    }

    fn style(&self) -> (&str, f32, bool) {
        match self {
            Self::Square(grid) => (&grid.color, grid.opacity, grid.display),
            Self::Column(grid) | Self::Row(grid) => (&grid.color, grid.opacity, grid.display),
        }
    }

    /// Transparent or disabled grids must not attract a moving layer.
    #[must_use]
    pub fn ink(&self) -> Option<(&str, f32)> {
        let (color, opacity, display) = self.style();
        (display && opacity > 0.).then_some((color, opacity))
    }
}

#[cfg(test)]
mod tests {
    use crate::{document::Document, edit::Operation, scene::Scene};
    use serde_json::{Value, json};

    fn operations(data: Value) -> Vec<Operation> {
        serde_json::from_value(data).expect("design grid operation")
    }

    fn set(id: &str, grids: &Value) -> Value {
        json!({"op":"set","id":id,"fields":{"grids":grids}})
    }

    fn rendered(document: &Document, id: &str) -> Value {
        let scene = Scene::for_document(document, &document.pages[1]).expect("scene");
        serde_json::to_value(&scene.get(id).expect("board").layer).expect("json")["grids"].clone()
    }

    #[test]
    fn board_grids_round_trip_without_changing_layout_and_undo_to_the_legacy_shape() {
        let doc = Document::starter();
        let data = json!([
            {"type":"square","size":12.5,"color":"#4488ee","opacity":0.65,"display":false},
            {"type":"column","size":6,"margin":10,"gutter":5.5},
            {"type":"row","size":null,"item_length":28,"align":"right","gutter":6}
        ]);
        assert_eq!(rendered(&doc, "board"), Value::Null);
        let change = doc
            .apply(&operations(json!([set("board", &data)])))
            .expect("set");
        let grids = rendered(&change.document, "board");
        assert_eq!(grids[0]["size"], 12.5);
        assert_eq!(grids[0]["display"], false);
        assert_eq!(grids[0]["color"], "#4488ee");
        assert_eq!(grids[1]["type"], "column");
        assert_eq!(grids[1]["align"], "stretch");
        assert_eq!(grids[1]["gutter"], 5.5);
        assert_eq!(grids[2]["size"], Value::Null);
        assert_eq!(grids[2]["item_length"], 28.);
        assert_eq!(grids[2]["align"], "right");
        assert_eq!(doc.layer("a"), change.document.layer("a"));
        let saved = serde_json::to_vec(&change.document).expect("save");
        assert_eq!(
            serde_json::from_slice::<Document>(&saved).expect("open"),
            change.document
        );
        let reverted = change.document.revert(&change.inverse).expect("undo");
        assert_eq!(reverted.document, doc);
        assert_eq!(
            reverted
                .document
                .revert(&reverted.inverse)
                .expect("redo")
                .document,
            change.document
        );
        let clear = change
            .document
            .apply(&operations(json!([set("board", &json!([]))])))
            .expect("clear");
        assert_eq!(clear.document, doc);
        assert_eq!(
            clear
                .document
                .revert(&clear.inverse)
                .expect("undo clear")
                .document,
            change.document
        );
    }

    #[test]
    fn grids_are_a_separate_component_override_that_is_frozen_on_detach() {
        let setup = Document::starter()
            .apply(&operations(json!([
                {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
                {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":780,"y":0},
                set("board",&json!([{"type":"square"}]))
            ])))
            .expect("instance")
            .document;
        assert_eq!(rendered(&setup, "copy")[0]["size"], 16.);
        let custom = setup
            .apply(&operations(json!([
                set("copy", &json!([{"type":"row"}])),
                set("board", &json!([{"type":"column"}]))
            ])))
            .expect("override");
        assert_eq!(rendered(&custom.document, "copy")[0]["type"], "row");
        assert_eq!(
            custom
                .document
                .revert(&custom.inverse)
                .expect("undo")
                .document,
            setup
        );
        let freeze = setup
            .apply(&operations(json!([
                {"op":"detach_instance","id":"copy"},
                set("board",&json!([]))
            ])))
            .expect("detach");
        assert_eq!(rendered(&freeze.document, "copy")[0]["size"], 16.);
    }

    #[test]
    fn invalid_or_non_board_grids_fail_atomically() {
        let doc = Document::starter();
        for grid in [
            json!({"type":"square","size":0}),
            json!({"type":"square","color":"red"}),
            json!({"type":"square","opacity":-0.1}),
            json!({"type":"square","gutter":1}),
            json!({"type":"column","size":0}),
            json!({"type":"row","size":null,"item_length":null}),
            json!({"type":"row","item_length":-1}),
            json!({"type":"column","gutter":-1}),
            json!({"type":"column","margin":-1}),
            json!({"type":"column","opacity":1.1}),
            json!({"type":"fold"}),
        ] {
            let input = json!([set("board", &json!([{"type":"row"},grid]))]);
            if let Ok(ops) = serde_json::from_value::<Vec<Operation>>(input) {
                assert!(doc.apply(&ops).is_err(), "unexpected grid {grid}");
            }
        }
        let grids = vec![json!({"type":"square"}); 17];
        assert!(
            doc.apply(&operations(json!([set("board", &json!(grids))])))
                .is_err()
        );
        assert!(
            doc.apply(&operations(json!([set("a", &json!([{"type":"square"}]))])))
                .is_err()
        );
        assert_eq!(rendered(&doc, "board"), Value::Null);
    }
}
