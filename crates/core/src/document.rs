mod corners;
mod kind;
mod validation;

pub use validation::{ProjectionSources, ValidationCache};

use crate::layout::{ItemLayout, Layout};
use crate::media::{self, Fit, Raster};
use crate::tokens::{Bindings, Library};
use std::collections::BTreeMap;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(crate) const MAX_IDENTIFIERS: usize = 200_000;
const LARGE_DOCUMENT: usize = 4096;
const MAX_STYLESHEET_BYTES: usize = 256 * 1024;

pub(crate) type Screens = std::collections::HashMap<String, Arc<str>>;

/// Идентификатор страницы хранится один раз для всех вложенных досок.
fn index_screens(document: &Document) -> Arc<Screens> {
    let mut screens = Screens::new();
    for page in &document.pages {
        let id = Arc::<str>::from(page.id.as_str());
        for board in crate::prototype::boards(&page.layers) {
            screens.insert(board.id.clone(), Arc::clone(&id));
        }
    }
    Arc::new(screens)
}

#[must_use]
pub fn new_id() -> String {
    Uuid::new_v4().to_string()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Bounds {
    #[must_use]
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Kind {
    /// Определения и исходный CSS хранятся как данные и не исполняются при отрисовке.
    SvgDefinitions {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stylesheet: Option<Arc<str>>,
    },
    Group {
        #[serde(default)]
        children: Vec<Arc<Layer>>,
    },
    Board {
        #[serde(default)]
        children: Vec<Arc<Layer>>,
    },
    Rectangle,
    Ellipse,
    Path {
        path: Arc<crate::vector::Vector>,
    },
    Image {
        asset: String,
        #[serde(default)]
        fit: Fit,
    },
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ranges: Vec<crate::text::TextRange>,
        size: f32,
        #[serde(default, skip_serializing_if = "crate::text::TextOptions::is_default")]
        options: crate::text::TextOptions,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        family: String,
        #[serde(default = "regular", alias = "bold", deserialize_with = "read_weight")]
        weight: u16,
        #[serde(default = "normal_line_height")]
        line_height: f32,
        #[serde(default)]
        tracking: f32,
    },
}

const fn regular() -> u16 {
    400
}

const fn normal_line_height() -> f32 {
    1.25
}

// Documents from the first prototype had two weights, persisted as a flag.
pub(crate) fn read_weight<'de, D: serde::Deserializer<'de>>(data: D) -> Result<u16, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Weight {
        Number(u16),
        Bold(bool),
    }
    Ok(match Weight::deserialize(data)? {
        Weight::Number(value) => value,
        Weight::Bold(true) => 700,
        Weight::Bold(false) => 400,
    })
}

pub use crate::prototype::Click;

const fn opaque() -> f32 {
    1.
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Alignment {
    Inner,
    #[default]
    Center,
    Outer,
}

#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Pattern {
    #[default]
    Solid,
    Dashed {
        dash: Option<f32>,
        gap: Option<f32>,
    },
    Dotted,
    Mixed,
}

impl Pattern {
    fn valid(self) -> bool {
        match self {
            Self::Dashed { dash, gap } => [dash, gap]
                .into_iter()
                .flatten()
                .all(|n| (0.1..=100_000.).contains(&n)),
            _ => true,
        }
    }

    #[must_use]
    pub fn lengths(self, width: f32) -> Vec<f32> {
        match self {
            Self::Solid => vec![],
            Self::Dashed { dash, gap } => {
                vec![dash.unwrap_or(width + 10.), gap.unwrap_or(width + 10.)]
            }
            Self::Dotted => vec![0., width + 5.],
            Self::Mixed => vec![width + 5., width + 5., width + 1., width + 5.],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Stroke {
    pub color: String,
    #[serde(skip_serializing_if = "crate::gradient::Gradient::is_none")]
    pub gradient: crate::gradient::Gradient,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<Box<crate::stroke::Image>>,
    /// Общая толщина, а в режиме отдельных сторон — толщина верхней стороны.
    pub width: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sides: Option<crate::stroke::Sides>,
    /// У старых документов обводка текста была рамкой вокруг всего блока.
    #[serde(skip_serializing_if = "is_default")]
    pub glyphs: bool,
    pub opacity: f32,
    #[serde(skip_serializing_if = "is_default")]
    pub hidden: bool,
    pub alignment: Alignment,
    pub round: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cap_start: Option<crate::stroke::Cap>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cap_end: Option<crate::stroke::Cap>,
    pub pattern: Pattern,
}

impl Default for Stroke {
    fn default() -> Self {
        Self {
            color: "#000000".into(),
            gradient: crate::gradient::Gradient::None,
            image: None,
            width: 0.,
            sides: None,
            glyphs: false,
            opacity: 1.,
            hidden: false,
            alignment: Alignment::Center,
            round: false,
            cap_start: None,
            cap_end: None,
            pattern: Pattern::Solid,
        }
    }
}

impl Stroke {
    pub const MAX_ADDITIONAL: usize = 15;

    #[must_use]
    pub fn valid(&self) -> bool {
        rgb(&self.color).is_some()
            && (0.0..=1.).contains(&self.opacity)
            && self.widths().iter().all(|w| (0.0..=100_000.).contains(w))
            && self.gradient.valid()
            && self
                .image
                .as_ref()
                .is_none_or(|image| self.gradient.is_none() && valid_id(&image.asset))
            && self.pattern.valid()
    }

    /// Сравнивает только свойства, которыми управляет цветовой токен.
    #[must_use]
    pub fn same_paint(&self, other: &Self) -> bool {
        self.color == other.color && self.gradient == other.gradient && self.image == other.image
    }

    /// Показывает, используется ли сплошной цвет вместо градиента или изображения.
    #[must_use]
    pub const fn solid_color(&self) -> bool {
        self.gradient.is_none() && self.image.is_none()
    }

    #[must_use]
    pub const fn visible(&self) -> bool {
        !self.hidden && self.has_width()
    }

    fn is_default(&self) -> bool {
        self.width == 0.
            && self.sides.is_none()
            && !self.glyphs
            && !self.hidden
            && self.opacity.to_bits() == 1.0_f32.to_bits()
            && self.alignment == Alignment::Center
            && !self.round
            && self.cap_start.is_none()
            && self.cap_end.is_none()
            && self.pattern == Pattern::Solid
            && self.solid_color()
            && self.color == "#000000"
    }

    #[must_use]
    pub const fn offset(&self) -> f32 {
        match self.alignment {
            Alignment::Inner => -self.width / 2.,
            Alignment::Center => 0.,
            Alignment::Outer => self.width / 2.,
        }
    }
}

pub(crate) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// A board may render with a background in the editor and export on transparency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct BoardExport {
    pub hide_fill: bool,
}

/// Opaque Penpot namespaces. Values are strings, never interpreted by the editor.
pub type PluginData = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub plugin_data: Option<Arc<PluginData>>,
    #[serde(default, skip_serializing_if = "crate::component::Component::is_none")]
    pub component: crate::component::Component,
    pub id: String,
    pub name: String,
    #[serde(deserialize_with = "kind::read")]
    #[schemars(with = "Kind")]
    pub kind: Kind,
    #[serde(
        default,
        skip_serializing_if = "crate::combination::Combination::is_plain"
    )]
    pub combination: crate::combination::Combination,
    /// Derived during projection. Children are the sole source of truth.
    #[serde(skip)]
    pub(crate) silhouette: Option<Arc<crate::vector::Vector>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured: Option<Arc<crate::text::Measurement>>,
    /// Position relative to the parent board or page.
    pub bounds: Bounds,
    #[serde(
        default,
        skip_serializing_if = "crate::transform::Transform::is_identity"
    )]
    pub transform: crate::transform::Transform,
    pub fill: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fill_color_ref: String,
    #[serde(default, skip_serializing_if = "crate::gradient::Gradient::is_none")]
    pub gradient: crate::gradient::Gradient,
    /// Изображение в основной заливке непрямоугольной фигуры или доски.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill_image: Option<Box<media::Image>>,
    /// Ordered from immediately below the primary paint to the back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = crate::gradient::Fill::MAX_ADDITIONAL))]
    pub additional_fills: Vec<crate::gradient::Fill>,
    #[serde(default = "opaque")]
    pub fill_opacity: f32,
    /// Явная прозрачная заливка принимает события даже при нулевой непрозрачности.
    #[serde(default, skip_serializing_if = "crate::gradient::FillHit::is_visible")]
    pub fill_hit: crate::gradient::FillHit,
    #[serde(default = "opaque")]
    pub opacity: f32,
    #[serde(default, skip_serializing_if = "Stroke::is_default")]
    pub stroke: Stroke,
    /// Ordered from directly below the primary stroke to the back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = Stroke::MAX_ADDITIONAL))]
    pub additional_strokes: Vec<Stroke>,
    #[serde(default, skip_serializing_if = "crate::effects::Effects::is_empty")]
    pub effects: crate::effects::Effects,
    #[serde(default)]
    pub radius: f32,
    /// Optional per-corner values, clockwise from the top left. They override `radius`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radii: Option<[f32; 4]>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Click::is_none")]
    pub click: Click,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interactions: Vec<crate::prototype::Interaction>,
    /// Omit a board from the viewer's screen list while retaining overlay access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide_in_viewer: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub show_content: bool,
    /// Omit this board's background only when it is itself an export target.
    #[serde(
        default,
        rename = "hide_fill_on_export",
        skip_serializing_if = "is_default"
    )]
    pub export: BoardExport,
    /// Up to 32 ordered export presets. Empty means the layer has no saved outputs.
    #[schemars(length(max = crate::exports::Preset::MAX_PER_LAYER))]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exports: Vec<crate::exports::Preset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grids: Vec<crate::grid::Grid>,
    #[serde(default, rename = "fixed_scroll", skip_serializing_if = "is_default")]
    pub scrolling: crate::prototype::Scrolling,
    #[serde(default, skip_serializing_if = "is_default")]
    pub constraints_h: crate::constraints::Horizontal,
    #[serde(default, skip_serializing_if = "is_default")]
    pub constraints_v: crate::constraints::Vertical,
    #[serde(
        default,
        rename = "proportion_lock",
        skip_serializing_if = "is_default"
    )]
    pub proportions: crate::constraints::Proportions,
    #[serde(default, skip_serializing_if = "Bindings::is_empty")]
    pub bindings: Bindings,
    #[serde(default, skip_serializing_if = "Layout::is_free")]
    pub layout: Layout,
    #[serde(default, skip_serializing_if = "ItemLayout::is_default")]
    pub item: ItemLayout,
}

impl Layer {
    #[must_use]
    pub fn new(id: &str, name: &str, kind: Kind, bounds: Bounds, fill: &str) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind,
            combination: crate::combination::Combination::Plain,
            silhouette: None,
            measured: None,
            plugin_data: None,
            component: crate::component::Component::None,
            bounds,
            transform: crate::transform::Transform::default(),
            fill: fill.into(),
            fill_color_ref: String::new(),
            gradient: crate::gradient::Gradient::None,
            opacity: 1.,
            fill_opacity: 1.,
            fill_hit: crate::gradient::FillHit::Visible,
            fill_image: None,
            additional_fills: Vec::new(),
            stroke: Stroke::default(),
            additional_strokes: Vec::new(),
            effects: crate::effects::Effects::default(),
            radius: 0.0,
            radii: None,
            hidden: false,
            locked: false,
            click: Click::None,
            interactions: Vec::new(),
            hide_in_viewer: None,
            show_content: false,
            export: BoardExport::default(),
            exports: Vec::new(),
            grids: Vec::new(),
            scrolling: crate::prototype::Scrolling::default(),
            constraints_h: crate::constraints::Horizontal::Auto,
            constraints_v: crate::constraints::Vertical::Auto,
            proportions: crate::constraints::Proportions::default(),
            bindings: Bindings::new(),
            layout: Layout::Free,
            item: ItemLayout::default(),
        }
    }

    #[must_use]
    pub fn children(&self) -> &[Arc<Self>] {
        match &self.kind {
            Kind::Board { children } | Kind::Group { children } => children,
            _ => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    X,
    Y,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Guide {
    pub id: String,
    pub axis: Axis,
    /// Offset from the board's left or top edge, or from the page origin.
    pub position: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

impl Guide {
    #[must_use]
    pub fn coordinate(&self, scene: &crate::scene::Scene) -> Option<f32> {
        let Some(id) = &self.board else {
            return Some(self.position);
        };
        let bounds = scene.get(id)?.bounds;
        Some(
            self.position
                + match self.axis {
                    Axis::X => bounds.x,
                    Axis::Y => bounds.y,
                },
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub plugin_data: Option<Arc<PluginData>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<Arc<crate::library::Link>>,
    pub background: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flows: Vec<crate::prototype::Flow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guides: Vec<Guide>,
    #[serde(default)]
    pub layers: Vec<Arc<Layer>>,
}

impl Page {
    #[must_use]
    pub fn is_screen(&self, id: &str) -> bool {
        crate::prototype::boards(&self.layers).any(|layer| layer.id == id)
    }

    fn validate_links(
        &self,
        layers: &[Arc<Layer>],
        screens: &Screens,
        images: &BTreeMap<String, Arc<Raster>>,
    ) -> Result<(), String> {
        for layer in layers {
            layer.validate_prototype(&self.id, screens)?;
            if let Some(asset) = layer.image_assets().find(|id| !images.contains_key(*id)) {
                return Err(format!("missing image {asset} on {}", layer.id));
            }
            self.validate_links(layer.children(), screens, images)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn new(id: &str, name: &str) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            library: None,
            plugin_data: None,
            background: "#E8E9EA".into(),
            flows: Vec::new(),
            guides: Vec::new(),
            layers: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub id: String,
    pub name: String,
    pub pages: Vec<Page>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_data: Option<Arc<PluginData>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub images: BTreeMap<String, Arc<Raster>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub typographies: Arc<crate::text::Styles>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub colors: Arc<BTreeMap<String, NamedColor>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub deleted_components: BTreeMap<String, ArchivedComponent>,
    #[serde(default, skip_serializing_if = "Library::is_empty")]
    pub tokens: Arc<Library>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub external_libraries: Arc<BTreeMap<String, crate::library::ExternalLibrary>>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub(crate) retired: std::collections::BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NamedColor {
    pub name: String,
    pub color: String,
    #[serde(default = "opaque")]
    pub opacity: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArchivedComponent {
    pub layer: Arc<Layer>,
    pub parent: String,
    pub page: String,
    pub index: usize,
}

impl Document {
    #[cfg(test)]
    pub(crate) fn starter() -> Self {
        serde_json::from_str(include_str!("../tests/fixtures/studio.json")).expect("studio fixture")
    }

    #[must_use]
    pub fn new(id: &str, name: &str, pages: Vec<Page>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            pages,
            plugin_data: None,
            images: BTreeMap::new(),
            typographies: Arc::default(),
            colors: Arc::default(),
            deleted_components: BTreeMap::new(),
            tokens: Arc::default(),
            external_libraries: Arc::default(),
            retired: std::collections::BTreeSet::new(),
        }
    }

    #[must_use]
    pub fn benchmark() -> Self {
        let mut page = Page::new("benchmark-page", "Page 1");
        for i in 0_u16..100 {
            let number = i + 1;
            let mut children = Vec::with_capacity(100);
            for j in 0_u16..100 {
                let name = format!("Text {}", j + 1);
                let (kind, label, fill) = if j % 2 == 0 {
                    (Kind::Rectangle, "Rectangle", "#7396F8")
                } else {
                    (
                        Kind::Text {
                            ranges: Vec::new(),
                            options: crate::text::TextOptions::default(),
                            text: name.clone(),
                            size: 14.0,
                            family: "Source Sans Pro".into(),
                            weight: 400,
                            line_height: 1.2,
                            tracking: 0.,
                        },
                        name.as_str(),
                        "#1E2638",
                    )
                };
                let bounds = Bounds::new(
                    f32::from(20 + j % 10 * 72),
                    f32::from(20 + j / 10 * 40),
                    64.0,
                    24.0,
                );
                children.push(Arc::new(Layer::new(
                    &format!("b{number}-{}", j + 1),
                    label,
                    kind,
                    bounds,
                    fill,
                )));
            }
            let bounds = Bounds::new(
                f32::from(i % 10 * 840),
                f32::from(i / 10 * 520),
                760.0,
                440.0,
            );
            page.layers.push(Arc::new(Layer::new(
                &format!("b{number}"),
                &format!("Board {number}"),
                Kind::Board { children },
                bounds,
                "#FFFFFF",
            )));
        }
        Self::new(
            "benchmark",
            "Performance",
            vec![page, Page::new("empty", "Page 2")],
        )
    }
}

use std::collections::HashSet;

#[must_use]
pub fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[must_use]
pub fn rgb(fill: &str) -> Option<[u8; 3]> {
    let hex = fill.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

fn validate_identity<'a>(
    ids: &mut HashSet<&'a str>,
    id: &'a str,
    name: &str,
) -> Result<(), String> {
    if !valid_id(id) {
        return Err("invalid identifier".into());
    }
    if !ids.insert(id) {
        return Err(format!("duplicate identifier {id}"));
    }
    if name.trim().is_empty() || name.len() > 512 {
        return Err(format!("invalid name for {id}"));
    }
    Ok(())
}

impl Bounds {
    #[must_use]
    pub fn valid(self) -> bool {
        self.x.abs() <= 10_000_000.0
            && self.y.abs() <= 10_000_000.0
            && (0.01..=1_000_000.0).contains(&self.width)
            && (0.01..=1_000_000.0).contains(&self.height)
    }
}

impl Layer {
    #[must_use]
    pub const fn supports_additional_strokes(&self) -> bool {
        matches!(
            self.kind,
            Kind::Rectangle
                | Kind::Ellipse
                | Kind::Board { .. }
                | Kind::Group { .. }
                | Kind::Path { .. }
                | Kind::Text { .. }
                | Kind::Image { .. }
        )
    }

    pub fn strokes(&self) -> impl DoubleEndedIterator<Item = &Stroke> {
        std::iter::once(&self.stroke).chain(&self.additional_strokes)
    }

    pub fn visible_strokes(&self) -> impl DoubleEndedIterator<Item = &Stroke> {
        self.strokes().filter(|s| s.visible())
    }

    #[must_use]
    pub fn has_stroke(&self) -> bool {
        self.strokes().any(Stroke::visible)
    }

    /// В неизменённой ветви поля уже проверены. Уникальность ID зависит и от остальных ветвей.
    fn reserve_ids<'a>(&'a self, ids: &mut HashSet<&'a str>) -> Result<(), String> {
        if !ids.insert(&self.id) {
            return Err(format!("duplicate identifier {}", self.id));
        }
        if ids.len() > MAX_IDENTIFIERS {
            return Err("document exceeds nesting or layer limit".into());
        }
        for child in self.children() {
            child.reserve_ids(ids)?;
        }
        Ok(())
    }

    pub(crate) fn validate<'a>(
        &'a self,
        ids: &mut HashSet<&'a str>,
        depth: u8,
    ) -> Result<(), String> {
        validate_identity(ids, &self.id, &self.name)?;
        if !(-360_000.0..=360_000.).contains(&self.transform.rotation) {
            return Err(format!("invalid rotation for {}", self.id));
        }
        if let Kind::SvgDefinitions {
            stylesheet: Some(text),
        } = &self.kind
            && text.len() > MAX_STYLESHEET_BYTES
        {
            return Err(format!("oversized SVG stylesheet for {}", self.id));
        }
        self.validate_layout()?;
        self.validate_exports()?;
        if !self.grids.is_empty()
            && (!matches!(self.kind, Kind::Board { .. })
                || self.grids.len() > crate::grid::Grid::MAX_PER_BOARD
                || !self.grids.iter().all(crate::grid::Grid::valid))
        {
            return Err(format!("invalid board grids on {}", self.id));
        }
        if !self.combination.is_plain() && !matches!(self.kind, Kind::Group { .. }) {
            return Err(format!("only groups can combine shapes ({})", self.id));
        }
        self.validate_fills()?;
        if !self.effects.valid() {
            return Err(format!("invalid effects on {}", self.id));
        }
        if self
            .measured
            .as_ref()
            .is_some_and(|metrics| !matches!(self.kind, Kind::Text { .. }) || !metrics.valid())
        {
            return Err(format!("invalid line measurements on {}", self.id));
        }
        if self.show_content && !matches!(self.kind, Kind::Board { .. }) {
            return Err(format!("only boards can show overflow ({})", self.id));
        }
        if self.export.hide_fill && !matches!(self.kind, Kind::Board { .. }) {
            return Err(format!(
                "only boards can omit export backgrounds ({})",
                self.id
            ));
        }
        if self.hide_in_viewer.is_some() && !matches!(self.kind, Kind::Board { .. }) {
            return Err(format!("only boards have viewer visibility ({})", self.id));
        }
        if depth > 24 || ids.len() > MAX_IDENTIFIERS {
            return Err("document exceeds nesting or layer limit".into());
        }
        if !self.bounds.valid() || !(0.0..=1_000_000.0).contains(&self.radius) {
            return Err(format!("invalid bounds for {}", self.id));
        }
        if self.radii.is_some_and(|values| {
            !self.supports_corners() || values.iter().any(|r| !(0.0..=1_000_000.0).contains(r))
        }) {
            return Err(format!("invalid corner radii for {}", self.id));
        }
        if rgb(&self.fill).is_none() {
            return Err(format!("invalid fill for {} (expected #RRGGBB)", self.id));
        }
        if [self.opacity, self.fill_opacity]
            .iter()
            .any(|value| !(0.0..=1.0).contains(value))
            || self.additional_strokes.len() > Stroke::MAX_ADDITIONAL
            || ((!self.additional_strokes.is_empty() || !self.stroke.solid_color())
                && !self.supports_additional_strokes())
            || (matches!(self.kind, Kind::Text { .. })
                && self.additional_strokes.iter().any(|line| !line.glyphs))
            || !self.strokes().all(|line| {
                line.valid()
                    && (line.sides.is_none() || self.supports_stroke_sides())
                    && (!line.glyphs || matches!(self.kind, Kind::Text { .. }))
            })
        {
            return Err(format!("invalid opacity or stroke for {}", self.id));
        }
        if let Kind::Text {
            text,
            ranges,
            size,
            family,
            weight,
            line_height,
            tracking,
            options,
        } = &self.kind
        {
            if text.len() > 65536
                || !options.paragraphs.valid(text.bytes())
                || !crate::text::valid_metrics(family, *size, *weight, *line_height, *tracking)
            {
                return Err(format!("invalid text or font size for {}", self.id));
            }
            crate::text::validate_ranges(text, ranges, &self.id)?;
        }
        for child in self.children() {
            child.validate(ids, depth + 1)?;
        }
        Ok(())
    }
}

impl Document {
    /// # Errors
    /// Rejects ambiguous IDs, invalid geometry and data outside the editor's limits.
    pub fn validate(&self) -> Result<(), String> {
        self.validated_ids().map(drop)
    }

    /// Keep identifiers allocated after the saved version unavailable for unrelated layers.
    ///
    /// # Errors
    /// Rejects an invalid document or a saved version from another document.
    pub fn restore(&self, mut saved: Self) -> Result<Self, String> {
        if self.id != saved.id {
            return Err("unexpected document in saved version".into());
        }
        let current = self.validated_ids()?;
        let restored = saved.validated_ids()?;
        let mut retired = self.retired.clone();
        retired.extend(current.difference(&restored).map(|id| (*id).to_owned()));
        retired.retain(|id| !restored.contains(id.as_str()));
        saved.retired.extend(retired);
        Ok(saved)
    }

    /// Проверяет версию перед сохранением или воспроизведением очередного события.
    ///
    /// # Errors
    /// Отклоняет те же ошибки документа, что и полная проверка.
    pub fn validate_change(&self, cache: &mut ValidationCache) -> Result<(), String> {
        self.validate_into(&mut HashSet::new(), Some(cache))
    }

    fn validate_resources<'a>(&'a self, ids: &mut HashSet<&'a str>) -> Result<(), String> {
        let mut size = 0;
        for (id, paint) in self.colors.iter() {
            validate_identity(ids, id, &paint.name)?;
            if rgb(&paint.color).is_none() || !(0.0..=1.).contains(&paint.opacity) {
                return Err(format!("invalid named color {id}"));
            }
        }
        for (id, style) in self.typographies.iter() {
            validate_identity(ids, id, &style.name)?;
            if !style.valid() {
                return Err(format!("invalid typography {id}"));
            }
        }
        let mut pixels = 0;
        for (id, image) in &self.images {
            validate_identity(ids, id, id)?;
            size += image.encoded().len();
            pixels += image.pixels();
            if size > media::MAX_BYTES * 4 / 3 || pixels > media::MAX_PIXELS {
                return Err("document image budget exceeded (12 MiB, 32 MP)".into());
            }
        }
        for (id, entry) in &self.deleted_components {
            if id != &entry.layer.id
                || !valid_id(&entry.parent)
                || !valid_id(&entry.page)
                || entry
                    .layer
                    .component
                    .definition()
                    .is_none_or(|d| d.library.is_some())
            {
                return Err("invalid archived original".into());
            }
            entry.layer.validate(ids, 1)?;
        }
        Ok(())
    }

    /// Для восстановления версии нужны все ID, включая нетронутые ветви.
    fn validated_ids(&self) -> Result<HashSet<&str>, String> {
        let mut ids = HashSet::new();
        self.validate_into(&mut ids, None)?;
        Ok(ids)
    }

    /// Записывает в набор только идентификаторы, которые пришлось проверить на этом шаге.
    fn validate_into<'a>(
        &'a self,
        ids: &mut HashSet<&'a str>,
        cache: Option<&mut ValidationCache>,
    ) -> Result<(), String> {
        validate_identity(ids, &self.id, &self.name)?;
        crate::library::validate_external(&self.external_libraries)?;
        if !(1..=1024).contains(&self.pages.len()) {
            return Err("expected 1 to 1024 pages".into());
        }
        self.validate_resources(ids)?;
        let tokens = self.tokens.resolve()?;
        let index = validation::Index::new(self, cache.as_deref())?;
        let capacity = cache.as_deref().map_or(0, ValidationCache::capacity);
        if !index.unchanged_ids {
            ids.reserve(capacity);
        }
        let screens = &index.screens;
        for (page_index, page) in self.pages.iter().enumerate() {
            validate_identity(ids, &page.id, &page.name)?;
            if rgb(&page.background).is_none() {
                return Err("invalid page background".into());
            }
            for (position, root) in page.layers.iter().enumerate() {
                // Проверка ссылок ниже по-прежнему учитывает общие компоненты, стили и токены.
                if cache
                    .as_deref()
                    .is_some_and(|last| last.checked(page_index, root, position))
                {
                    // Если поменялась структура, проверяем уникальность во всех прежних ветвях.
                    if !index.unchanged_ids {
                        root.reserve_ids(ids)?;
                    }
                } else {
                    root.validate(ids, 1)?;
                }
            }
            for flow in &page.flows {
                validate_identity(ids, &flow.id, &flow.name)?;
                if screens.get(flow.start.as_str()).map(AsRef::as_ref) != Some(page.id.as_str()) {
                    return Err(format!("invalid flow start {}", flow.start));
                }
            }
            if page.guides.len() > 4096 {
                return Err("too many guides on a page".into());
            }
            for guide in &page.guides {
                validate_identity(ids, &guide.id, "guide")?;
                if !(0.0..=10_000_000.).contains(&guide.position.abs())
                    || guide.color.as_deref().is_some_and(|c| rgb(c).is_none())
                    || guide.board.as_deref().is_some_and(|id| {
                        screens.get(id).map(AsRef::as_ref) != Some(page.id.as_str())
                    })
                {
                    return Err(format!("invalid guide {}", guide.id));
                }
            }
        }
        let identifiers = if index.unchanged_ids {
            capacity
        } else {
            ids.len()
        };
        self.validate_projections(identifiers, &tokens, &index)?;
        crate::library::validate(self)?;
        if self.retired.iter().any(|id| ids.contains(id.as_str())) {
            return Err("retired identifier reused".into());
        }
        let (components, screens) = (index.components, index.screens);
        if let Some(cache) = cache {
            cache.remember(self, &components, identifiers, screens);
        }
        Ok(())
    }

    /// Проверяет связи после применения компонентов, типографики и токенов. Корни независимы.
    fn validate_projections(
        &self,
        identifiers: usize,
        tokens: &crate::tokens::Resolved,
        index: &validation::Index<'_>,
    ) -> Result<(), String> {
        const MAX_WORKERS: usize = 4;
        for entry in self.deleted_components.values() {
            let page = self
                .pages
                .iter()
                .find(|p| p.id == entry.page)
                .unwrap_or(&self.pages[0]);
            let resolved =
                crate::scene::project_layer(&entry.layer, tokens, &index.components, self, None)?;
            page.validate_links(
                std::slice::from_ref(resolved.as_ref().unwrap_or(&entry.layer)),
                &index.screens,
                &self.images,
            )?;
        }
        let roots = self.pages.iter().enumerate().flat_map(|(i, page)| {
            page.layers
                .iter()
                .enumerate()
                .filter_map(move |(j, root)| (!index.reusable(i, root, j)).then_some((page, root)))
        });
        let check = |(page, root): (&Page, &Arc<Layer>)| {
            let projected =
                crate::scene::project_layer(root, tokens, &index.components, self, None)?;
            page.validate_links(
                std::slice::from_ref(projected.as_ref().unwrap_or(root)),
                &index.screens,
                &self.images,
            )
        };
        // Не создаём потоки для мелких правок в небольших документах.
        if identifiers < LARGE_DOCUMENT {
            return roots.into_iter().try_for_each(check);
        }
        let roots: Vec<_> = roots.collect();
        let workers = std::thread::available_parallelism()
            .map_or(1, |n| n.get().min(MAX_WORKERS).min(roots.len()));
        if workers <= 1 {
            return roots.into_iter().try_for_each(check);
        }
        // Перемежаем соседние доски, чтобы большие страницы не попадали целиком в один поток.
        let validate = |start: usize| {
            roots
                .iter()
                .copied()
                .skip(start)
                .step_by(workers)
                .try_for_each(check)
        };
        std::thread::scope(|scope| {
            let mut tasks = Vec::new();
            for start in 1..workers {
                tasks.push(
                    std::thread::Builder::new()
                        .spawn_scoped(scope, move || validate(start))
                        .map_err(|why| format!("Не удалось запустить проверку документа. {why}"))?,
                );
            }
            let mut result = validate(0);
            for task in tasks {
                result = result.and(
                    task.join()
                        .map_err(|_| "Поток проверки документа завершился аварийно")?,
                );
            }
            result
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Размер исходного CSS ограничен в байтах UTF-8. Старые определения читаются без CSS.
    #[test]
    fn embedded_svg_stylesheets_round_trip_at_the_byte_limit_and_reject_one_more_byte() {
        let old: Kind =
            serde_json::from_str(r#"{"type":"svg_definitions"}"#).expect("old definitions");
        assert_eq!(old, Kind::SvgDefinitions { stylesheet: None });
        let mut page = Page::new("one", "One");
        let text = "ё".repeat(131_072);
        page.layers.push(Arc::new(Layer::new(
            "style",
            "Style",
            Kind::SvgDefinitions {
                stylesheet: Some(Arc::from(text.as_str())),
            },
            Bounds::new(0., 0., 1., 1.),
            "#000000",
        )));
        let mut document = Document::new("file", "File", vec![page]);
        let encoded = serde_json::to_vec(&document).expect("save");
        let restored: Document = serde_json::from_slice(&encoded).expect("read");
        restored.validate().expect("last byte within limit");
        assert_eq!(restored, document);
        Arc::make_mut(&mut document.pages[0].layers[0]).kind = Kind::SvgDefinitions {
            stylesheet: Some(Arc::from(format!("{text}!"))),
        };
        assert_eq!(
            document.validate().expect_err("one byte over limit"),
            "oversized SVG stylesheet for style"
        );
    }

    /// Нетронутый корень занимает тот же бюджет идентификаторов, что и при первом чтении.
    #[test]
    fn unchanged_layers_use_the_same_global_identifier_limit() {
        let doc = Document::benchmark();
        let layers = doc.pages[0].layers[0].children();
        let occupied = (1..MAX_IDENTIFIERS)
            .map(|i| format!("reserved-{i}"))
            .collect::<Vec<_>>();
        let mut ids = occupied.iter().map(String::as_str).collect::<HashSet<_>>();
        layers[0]
            .reserve_ids(&mut ids)
            .expect("last available identifier");
        assert_eq!(ids.len(), MAX_IDENTIFIERS);
        assert!(layers[1].reserve_ids(&mut ids).is_err());
    }

    #[test]
    fn rejects_invalid_geometry_names_and_reused_ids_before_opening_a_document() {
        let mut doc = Document::benchmark();
        doc.validate().expect("valid scene");
        let board = Arc::make_mut(&mut doc.pages[0].layers[0]);
        board.bounds.width = f32::NAN;
        assert!(doc.validate().is_err());
        Arc::make_mut(&mut doc.pages[0].layers[0]).bounds.width = 10.0;
        doc.pages[1].name = "  ".to_owned();
        assert!(doc.validate().is_err());
        doc.pages[1].name = "Next".to_owned();
        let same = doc.pages[0].layers[0].children()[0].clone();
        doc.pages[1].layers.push(same);
        assert!(doc.validate().is_err());
    }

    #[test]
    fn large_documents_reject_invalid_links_in_every_batch_and_accept_a_corrected_target() {
        let doc = Document::benchmark();
        doc.validate().expect("valid");
        for index in [0, 1, 2, 3, 99] {
            let mut edited = doc.clone();
            let board = Arc::make_mut(&mut edited.pages[0].layers[index]);
            let id = board.id.clone();
            board.click = Click::Navigate {
                target: Some("missing".into()),
                page: None,
                preserve_scroll: false,
                animation: None,
            };
            assert_eq!(
                edited.validate().expect_err("invalid link"),
                format!("invalid prototype action on layer {id}")
            );
            let board = Arc::make_mut(&mut edited.pages[0].layers[index]);
            board.click = Click::Navigate {
                target: Some("b5".into()),
                page: None,
                preserve_scroll: false,
                animation: None,
            };
            edited.validate().expect("corrected link");
        }
    }

    #[test]
    fn benchmark_has_one_hundred_boards_with_equal_text_and_rectangle_counts() {
        let document = Document::benchmark();
        let page = &document.pages[0];
        assert_eq!(page.layers.len(), 100);
        for board in &page.layers {
            let children = board.children();
            assert_eq!(children.len(), 100);
            assert_eq!(
                children
                    .iter()
                    .filter(|l| matches!(l.kind, Kind::Text { .. }))
                    .count(),
                50
            );
            assert_eq!(
                children
                    .iter()
                    .filter(|l| matches!(l.kind, Kind::Rectangle))
                    .count(),
                50
            );
        }
    }
}
