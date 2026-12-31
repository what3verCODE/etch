//! Reusable export settings stored on each layer.

use crate::document::Bounds;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Png,
    #[serde(alias = "jpg")]
    Jpeg,
    Webp,
    Svg,
    Pdf,
}

impl std::str::FromStr for Format {
    type Err = String;

    fn from_str(extension: &str) -> Result<Self, String> {
        match extension.to_ascii_lowercase().as_str() {
            "png" => Ok(Self::Png),
            "jpg" | "jpeg" => Ok(Self::Jpeg),
            "webp" => Ok(Self::Webp),
            "svg" => Ok(Self::Svg),
            "pdf" => Ok(Self::Pdf),
            _ => Err("expected .png, .jpg, .jpeg, .webp, .svg or .pdf".into()),
        }
    }
}

impl Format {
    pub const DEFAULT_JPEG_QUALITY: u8 = 95;

    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Svg => "svg",
            Self::Pdf => "pdf",
        }
    }

    /// # Errors
    /// Returns an error when the destination extension is missing or unsupported.
    pub fn from_path(path: &Path) -> Result<Self, String> {
        path.extension()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default()
            .parse()
    }

    #[must_use]
    pub const fn supports_quality(self) -> bool {
        matches!(self, Self::Jpeg | Self::Webp)
    }

    /// # Errors
    /// Rejects explicit compression quality outside the supported codecs and range.
    pub fn check_quality(self, quality: Option<u8>) -> Result<(), String> {
        if quality.is_some() && !self.supports_quality() {
            return Err("quality is only available for JPEG and WebP".into());
        }
        if quality.is_some_and(|q| !(1..=100).contains(&q)) {
            return Err("expected quality from 1 to 100".into());
        }
        Ok(())
    }
}

/// Output pixels. A single dimension preserves the source aspect ratio.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Size {
    /// Positive, finite scale factor. The final output must fit the pixel limits.
    Scale(f32),
    /// Width in pixels (1–8192), preserving aspect ratio.
    Width(u16),
    /// Height in pixels (1–8192), preserving aspect ratio.
    Height(u16),
    /// Width and height in pixels (1–8192 each, maximum 16,777,216 pixels).
    Exact(u16, u16),
}

impl Size {
    /// # Errors
    /// Rejects invalid geometry and dimensions outside the output pixel budget.
    pub fn dimensions(self, area: Bounds) -> Result<[u16; 2], String> {
        use num_traits::ToPrimitive as _;
        if !area.valid() {
            return Err("invalid export area".into());
        }
        let (w, h) = (area.width, area.height);
        let (width, height) = match self {
            Self::Scale(n) => (w * n, h * n),
            Self::Width(x) => (f32::from(x), f32::from(x) * h / w),
            Self::Height(y) => (f32::from(y) * w / h, f32::from(y)),
            Self::Exact(x, y) => (f32::from(x), f32::from(y)),
        };
        let width = width.round();
        let height = height.round();
        if !(1.0..=8192.0).contains(&width)
            || !(1.0..=8192.0).contains(&height)
            || width * height > 16_777_216.0
        {
            return Err("choose smaller bounds or scale (1–8192 px, 16 MP maximum)".into());
        }
        Ok([
            width.to_u16().ok_or("invalid width")?,
            height.to_u16().ok_or("invalid height")?,
        ])
    }
}

impl Default for Size {
    fn default() -> Self {
        Self::Scale(1.)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub format: Format,
    /// Defaults to 1x. Final dimensions must fit 1–8192 px and 16,777,216 pixels.
    #[serde(default)]
    pub size: Size,
    /// Filename suffix, up to 48 UTF-8 bytes. No control characters or path separators.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub suffix: String,
    /// Optional compression quality from 1 to 100, JPEG and WebP only.
    #[schemars(range(min = 1, max = 100))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<u8>,
}

#[must_use]
pub fn unsafe_filename_char(c: char) -> bool {
    c.is_control() || r#"<>:"/\|?*"#.contains(c)
}

impl Preset {
    pub const MAX_PER_LAYER: usize = 32;
    pub const MAX_SUFFIX_BYTES: usize = 48;

    /// # Errors
    /// Rejects invalid settings without tying document edits to the current geometry.
    pub fn validate(&self) -> Result<(), String> {
        self.format.check_quality(self.quality)?;
        if self.suffix.len() > Self::MAX_SUFFIX_BYTES || self.suffix.contains(unsafe_filename_char)
        {
            return Err(
                "expected a filename suffix without path separators (up to 48 bytes)".into(),
            );
        }
        match self.size {
            Size::Scale(n) if !n.is_finite() || n <= 0. => {
                Err("expected a positive, finite scale".into())
            }
            Size::Width(n) | Size::Height(n) if !(1..=8192).contains(&n) => {
                Err("expected a size from 1 to 8192 pixels".into())
            }
            Size::Exact(_, _) => self
                .size
                .dimensions(Bounds::new(0., 0., 1., 1.))
                .map(|_| ()),
            _ => Ok(()),
        }
    }
}

impl crate::document::Layer {
    pub(crate) fn validate_exports(&self) -> Result<(), String> {
        if self.exports.len() > Preset::MAX_PER_LAYER {
            return Err(format!("too many export presets on {}", self.id));
        }
        for (index, preset) in self.exports.iter().enumerate() {
            preset
                .validate()
                .map_err(|why| format!("invalid export {} on {}: {why}", index + 1, self.id))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{document::Document, edit::Operation, scene::Scene};
    use serde_json::{Value, json};

    fn operations(data: Value) -> Vec<Operation> {
        serde_json::from_value(data).expect("export edit")
    }

    fn set(id: &str, presets: &Value) -> Value {
        json!({"op":"set","id":id,"fields":{"exports":presets}})
    }

    fn projected(doc: &Document, id: &str) -> Value {
        let scene = Scene::for_document(doc, &doc.pages[1]).expect("scene");
        serde_json::to_value(&scene.get(id).expect("layer").layer).expect("layer data")["exports"]
            .clone()
    }

    #[test]
    fn a_bad_export_setting_rejects_the_whole_transaction_before_any_other_change() {
        let doc = Document::starter();
        for bad in [
            json!({"format":"svg","suffix":"../private"}),
            json!({"format":"pdf","suffix":"bad\\name"}),
            json!({"format":"webp","suffix":"bad\nname"}),
            json!({"format":"pdf","suffix":"И".repeat(25)}),
            json!({"format":"jpeg","quality":0}),
            json!({"format":"webp","quality":101}),
            json!({"format":"png","quality":85}),
            json!({"format":"pdf","size":{"scale":0}}),
            json!({"format":"png","size":{"width":8193}}),
            json!({"format":"jpeg","size":{"height":0}}),
            json!({"format":"png","size":{"exact":[8192,2049]}}),
        ] {
            let tx = operations(json!([
                {"op":"set","id":"board","fields":{"name":"Do not change"}},
                set("a",&json!([{"format":"svg"},bad]))
            ]));
            let Err(reason) = doc.apply(&tx) else {
                panic!("accepted {bad}")
            };
            assert!(reason.contains("export 2 on a"), "{reason}");
        }
        let good = operations(json!([set(
            "a",
            &json!([
                {"format":"png","suffix":"И".repeat(24),"size":{"exact":[8192,2048]}},
                {"format":"jpeg","quality":1},{"format":"webp","quality":100}
            ])
        )]));
        let result = doc.apply(&good).expect("boundaries").document;
        assert_eq!(projected(&result, "a")[1]["size"], json!({"scale":1.0}));
    }

    #[test]
    fn component_presets_follow_the_main_unless_cleared_locally_and_freeze_on_detach() {
        let data = json!([{"format":"svg","size":{"scale":1.0},"suffix":"-master"}]);
        let doc = Document::starter()
            .apply(&operations(json!([
                {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
                {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":780,"y":0},
                set("board", &data)
            ])))
            .expect("main and copy")
            .document;
        assert_eq!(projected(&doc, "copy"), data);
        let change = doc
            .apply(&operations(json!([
                set("copy",&json!([])),
                {"op":"set","id":"board","fields":{"hide_fill_on_export":true,
                    "exports":[{"format":"png","suffix":"@3x","size":{"scale":3.0}}]}}
            ])))
            .expect("local override");
        assert_eq!(projected(&change.document, "copy"), Value::Null);
        let scene =
            Scene::for_document(&change.document, &change.document.pages[1]).expect("scene");
        assert!(scene.get("copy").expect("copy").layer.export.hide_fill);
        assert_eq!(
            change
                .document
                .revert(&change.inverse)
                .expect("undo local")
                .document,
            doc
        );

        let detached = doc
            .apply(&operations(json!([
                {"op":"detach_instance","id":"copy"}, set("board",&json!([]))
            ])))
            .expect("detached");
        assert_eq!(projected(&detached.document, "copy"), data);
    }

    #[test]
    fn a_layer_accepts_thirty_two_outputs_and_rejects_one_more() {
        let doc = Document::starter();
        let data = |count: usize| json!(vec![json!({"format":"png"}); count]);
        doc.apply(&operations(json!([set("a", &data(32))])))
            .expect("32 presets");
        assert!(
            doc.apply(&operations(json!([set("a", &data(33))])))
                .is_err()
        );
    }

    #[test]
    fn one_edit_round_trips_ordered_export_settings_and_clear_is_undoable() {
        let doc = Document::starter();
        let data = json!([
            {"format":"png","size":{"scale":2.0},"suffix":"@2x"},
            {"format":"jpeg","size":{"width":128},"quality":83,"suffix":"-печать"},
            {"format":"webp","size":{"height":32}},
            {"format":"pdf","size":{"exact":[400,320]}},
            {"format":"svg","size":{"scale":1.0}}
        ]);
        assert_eq!(projected(&doc, "a"), Value::Null);
        let change = doc
            .apply(&operations(json!([set("a", &data)])))
            .expect("set");
        assert_eq!(projected(&change.document, "a"), data);
        assert_eq!(
            doc.replay(&change.inverse).expect("replay"),
            change.document
        );
        let bytes = serde_json::to_vec(&change.document).expect("saved");
        let opened: Document = serde_json::from_slice(&bytes).expect("opened");
        assert_eq!(opened, change.document);
        assert_eq!(opened.revert(&change.inverse).expect("undo").document, doc);
        let clear = opened
            .apply(&operations(json!([set("a", &json!([]))])))
            .expect("clear");
        assert_eq!(clear.document, doc);
        assert_eq!(
            clear
                .document
                .revert(&clear.inverse)
                .expect("undo clear")
                .document,
            opened
        );
    }
}
