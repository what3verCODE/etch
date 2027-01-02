use super::read_at;
use crate::mcp::Session;
use etch_core::{
    document::{Bounds, Document, Kind, Page},
    protocol::{Reply, Request},
    scene::{Item, Scene},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Context {
    document: String,
    version: Option<u64>,
    /// Supply the first response's revision on subsequent reads to detect geometry changes.
    revision: Option<u64>,
    page: Option<String>,
    /// Exact layer IDs from one page, in request order. Mutually exclusive with search filters.
    layer_ids: Option<Vec<String>>,
    /// Descendants of this board or group, excluding the container itself.
    within: Option<String>,
    /// Maximum depth below the page or within. One returns immediate children.
    depth: Option<u16>,
    /// Case-insensitive substring in the layer name or text content.
    query: Option<String>,
    kind: Option<LayerKind>,
    /// Intersect visible, clipped bounding boxes in page coordinates.
    bounds: Option<Bounds>,
    /// Omit text, vector data and styling. Read exact `layer_ids` before editing.
    #[serde(default)]
    summary: bool,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum LayerKind {
    Board,
    Group,
    Rectangle,
    Ellipse,
    Path,
    Image,
    Text,
    SvgDefinitions,
}

impl From<&Kind> for LayerKind {
    fn from(kind: &Kind) -> Self {
        match kind {
            Kind::Board { .. } => Self::Board,
            Kind::Group { .. } => Self::Group,
            Kind::Rectangle => Self::Rectangle,
            Kind::Ellipse => Self::Ellipse,
            Kind::Path { .. } => Self::Path,
            Kind::Image { .. } => Self::Image,
            Kind::Text { .. } => Self::Text,
            Kind::SvgDefinitions { .. } => Self::SvgDefinitions,
        }
    }
}

impl Context {
    fn validate(&self) -> Result<(), String> {
        if let Some(ids) = &self.layer_ids {
            if ids.len() > 1000 {
                return Err("too many layer IDs".into());
            }
            if self.within.is_some()
                || self.query.is_some()
                || self.kind.is_some()
                || self.depth.is_some()
                || self.bounds.is_some()
            {
                return Err("use layer_ids separately from search filters".into());
            }
        }
        if self.bounds.is_some_and(|area| !area.valid()) {
            return Err("invalid search bounds".into());
        }
        if self.depth == Some(0) {
            return Err("depth must be positive".into());
        }
        super::validate_search(self.limit, self.query.as_deref())
    }

    fn page<'a>(&self, doc: &'a Document) -> Result<&'a Page, String> {
        let target = self
            .within
            .as_ref()
            .or_else(|| self.layer_ids.as_ref()?.first());
        match (&self.page, target) {
            (Some(id), _) => doc.pages.iter().find(|p| &p.id == id),
            (None, Some(id)) => doc.page_for(id),
            (None, None) => doc.pages.first(),
        }
        .ok_or_else(|| "missing page or layer".into())
    }

    fn matches(&self, item: &Item, depth: u16, query: Option<&str>) -> bool {
        if self.depth.is_some_and(|max| depth > max)
            || self
                .kind
                .is_some_and(|kind| LayerKind::from(&item.layer.kind) != kind)
            || self.bounds.is_some_and(|area| {
                item.visible_bounds
                    .and_then(|b| b.intersect(area))
                    .is_none()
            })
        {
            return false;
        }
        query.is_none_or(|s| {
            item.layer.name.to_lowercase().contains(s)
                || matches!(&item.layer.kind, Kind::Text { text, .. } if text.to_lowercase().contains(s))
        })
    }

    fn layers(&self, scene: &Scene, page: &Page) -> Result<(Vec<Value>, usize), String> {
        let limit = self.limit.unwrap_or(200);
        let offset = self.offset.unwrap_or_default();
        let describe_item = |item: &Item| {
            if self.summary {
                summary(scene, item, page)
            } else {
                describe(scene, item, page)
            }
        };
        if let Some(ids) = &self.layer_ids {
            let items = ids
                .iter()
                .map(|id| scene.get(id).ok_or("missing layer on this page"))
                .collect::<Result<Vec<_>, _>>()?;
            let result = items
                .into_iter()
                .skip(offset)
                .take(limit)
                .map(describe_item)
                .collect();
            return Ok((result, ids.len()));
        }
        // Children are contiguous in paint order, until the next sibling or ancestor.
        let (start, base) = if let Some(id) = &self.within {
            let index = scene.index_of(id).ok_or("missing container on this page")?;
            let container = &scene.items[index];
            if !matches!(
                container.layer.kind,
                Kind::Board { .. } | Kind::Group { .. }
            ) {
                return Err("within expects a board or group".into());
            }
            (index + 1, container.depth + 1)
        } else {
            (0, 0)
        };
        let query = self.query.as_ref().map(|s| s.to_lowercase());
        let mut results = Vec::new();
        let mut total = 0;
        for item in scene.items[start..]
            .iter()
            .take_while(|item| item.depth >= base)
        {
            if self.matches(item, item.depth - base + 1, query.as_deref()) {
                if total >= offset && results.len() < limit {
                    results.push(describe_item(item));
                }
                total += 1;
            }
        }
        Ok((results, total))
    }
}

fn summary(scene: &Scene, item: &Item, page: &Page) -> Value {
    let layer = &item.layer;
    let kind = json!({"type":LayerKind::from(&layer.kind),"child_count":layer.children().len()});
    let mut row = layer_info(scene, item, page, kind);
    if !layer.component.is_none() {
        row["component"] = json!(layer.component);
    }
    row
}

fn layer_info(scene: &Scene, item: &Item, page: &Page, kind: Value) -> Value {
    let layer = &item.layer;
    let parent = item.parent.map_or(&page.id, |i| &scene.items[i].layer.id);
    let mut row = json!({
        "id":layer.id, "parent":parent, "name":layer.name, "index":item.index,
        "bounds":layer.bounds, "world_bounds":item.bounds,
        "visible_bounds":item.visible_bounds, "hidden":layer.hidden, "locked":layer.locked,
        "effective_hidden":item.hidden(), "effective_locked":item.locked
    });
    row["kind"] = kind;
    row
}

pub(super) fn describe(scene: &Scene, item: &Item, page: &Page) -> Value {
    let layer = &item.layer;
    let mut row = match &layer.kind {
        Kind::Board { .. } | Kind::Group { .. } => summary(scene, item, page),
        kind => layer_info(scene, item, page, json!(kind)),
    };
    row["fill"] = json!(layer.fill);
    if !layer.fill_color_ref.is_empty() {
        row["fill_color_ref"] = json!(layer.fill_color_ref);
    }
    row["radius"] = json!(layer.radius);
    row["click"] = json!(layer.click);
    row["fill_opacity"] = json!(layer.fill_opacity);
    row["fill_hit"] = json!(layer.fill_hit);
    row["stroke"] = json!(layer.stroke);
    if !layer.additional_strokes.is_empty() {
        row["additional_strokes"] = json!(layer.additional_strokes);
    }
    row["opacity"] = json!(layer.opacity);
    row["show_content"] = json!(layer.show_content);
    row["bindings"] = json!(layer.bindings);
    row["hide_fill_on_export"] = json!(layer.export.hide_fill);
    if !layer.exports.is_empty() {
        row["exports"] = json!(layer.exports);
    }
    row["transform"] = json!(layer.transform);
    row["world_transform"] = json!(item.transform);
    row["extent"] = json!(item.extent());
    row["gradient"] = json!(layer.gradient);
    if let Some(photo) = &layer.fill_image {
        row["fill_image"] = json!(photo);
    }
    if !layer.additional_fills.is_empty() {
        row["additional_fills"] = json!(layer.additional_fills);
    }
    row["combination"] = json!(layer.combination);
    row["effects"] = json!(layer.effects);
    row["constraints_h"] = json!(layer.constraints_h);
    row["constraints_v"] = json!(layer.constraints_v);
    row["proportion_lock"] = json!(layer.proportions.locked);
    row["layout"] = json!(layer.layout);
    row["item"] = json!(layer.item);
    row["component"] = json!(layer.component);
    row["interactions"] = json!(layer.interactions);
    if matches!(layer.kind, Kind::Board { .. }) {
        row["hide_in_viewer"] = json!(layer.hide_in_viewer);
        row["viewer_screen"] = json!(item.viewer_screen(page));
        if !layer.grids.is_empty() {
            row["grids"] = json!(layer.grids);
        }
    }
    if let Some(radii) = layer.radii {
        row["radii"] = json!(radii);
    }
    if layer.scrolling.fixed {
        row["fixed_scroll"] = json!(true);
    }
    row
}

pub(super) fn read(session: &mut Session, args: &Context) -> Result<Value, String> {
    args.validate()?;
    let state = read_at(session, &args.document, args.version, args.revision)?;
    let document = &state.document;
    let page = args.page(document)?;
    let scene = session.scene(&state, page)?;
    let (layers, total) = args.layers(&scene, page)?;
    let selections = if args.version.is_some() {
        Vec::new()
    } else {
        let Reply::Selections(current) = session.client.request(Request::Selections {
            document: args.document.clone(),
        })?
        else {
            return Err("missing selections".into());
        };
        current
    };
    let next = args.offset.unwrap_or_default().saturating_add(layers.len());
    let pages: Vec<_> = document
        .pages
        .iter()
        .map(|p| json!({"id":p.id,"name":p.name}))
        .collect();
    Ok(json!({
        "document":document.id, "name":document.name, "revision":state.revision, "page":page.id,
        "pages":pages, "selections":selections, "layers":layers, "flows":page.flows, "guides":page.guides,
        "total":total,"next_offset":(next < total).then_some(next)
    }))
}
