//! Main components, references to their layers, and per-property overrides.

pub(crate) mod structure;
mod variant;

use crate::{
    document::{Document, Kind, Layer, new_id, valid_id},
    edit::{Operation, Properties},
    tokens::Slot,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_group: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, String>,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Attribute {
    Name,
    X,
    Y,
    Width,
    Height,
    Fill,
    Stroke,
    Effects,
    Exports,
    Opacity,
    Radius,
    Hidden,
    Locked,
    Overflow,
    Grids,
    FixedScroll,
    Combination,
    Transform,
    Text,
    Ranges,
    Typography,
    Path,
    Image,
    Layout,
    Item,
    ConstraintsH,
    ConstraintsV,
    ProportionLock,
    Click,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Component {
    #[default]
    None,
    Main(Box<Definition>),
    Instance {
        source: String,
        /// A nested replacement still occupies this child of the enclosing main.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        swap_slot: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
        overrides: BTreeSet<Attribute>,
    },
}

impl Component {
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    #[must_use]
    pub fn source(&self) -> Option<&str> {
        match self {
            Self::Instance { source, .. } => Some(source),
            _ => None,
        }
    }

    fn member(&self) -> Option<&str> {
        match self {
            Self::Instance {
                source, swap_slot, ..
            } => Some(swap_slot.as_deref().unwrap_or(source)),
            _ => None,
        }
    }

    #[must_use]
    pub fn definition(&self) -> Option<&Definition> {
        match self {
            Self::Main(definition) => Some(definition),
            _ => None,
        }
    }
}

impl Attribute {
    #[must_use]
    pub const fn for_slot(slot: Slot) -> Self {
        match slot {
            Slot::Fill => Self::Fill,
            Slot::StrokeColor | Slot::StrokeWidth => Self::Stroke,
            Slot::Width => Self::Width,
            Slot::Height => Self::Height,
            Slot::Radius
            | Slot::RadiusTopLeft
            | Slot::RadiusTopRight
            | Slot::RadiusBottomRight
            | Slot::RadiusBottomLeft => Self::Radius,
            Slot::Opacity => Self::Opacity,
            Slot::FontSize
            | Slot::FontWeight
            | Slot::FontFamily
            | Slot::Typography
            | Slot::LineHeight
            | Slot::Tracking => Self::Typography,
            Slot::PaddingTop
            | Slot::PaddingRight
            | Slot::PaddingBottom
            | Slot::PaddingLeft
            | Slot::ColumnGap
            | Slot::RowGap => Self::Layout,
        }
    }
}

#[derive(Default)]
pub struct Components {
    pub mains: BTreeMap<String, Arc<Layer>>,
    sources: HashMap<String, Arc<Layer>>,
}

impl Components {
    /// # Errors
    /// Fails for a missing definition, duplicate identifier or a recursive component graph.
    pub fn collect(document: &Document) -> Result<Self, String> {
        let mut result = Self::default();
        for page in &document.pages {
            result.add_mains(&page.layers, 0)?;
        }
        let mut owners = HashMap::new();
        for (id, root) in &result.mains {
            members(root, id, &mut result.sources, &mut owners);
        }
        let mut dependencies = HashMap::<&str, HashSet<&str>>::new();
        for (id, layer) in &result.sources {
            if let Component::Instance {
                source, swap_slot, ..
            } = &layer.component
            {
                for target in std::iter::once(source).chain(swap_slot) {
                    let owner = owners
                        .get(target.as_str())
                        .ok_or_else(|| format!("missing component layer {target}"))?;
                    dependencies
                        .entry(owners[id.as_str()])
                        .or_default()
                        .insert(owner);
                }
            }
        }
        let mut visited = HashSet::new();
        for id in result.mains.keys() {
            check_cycles(id, &dependencies, &mut visited, &mut Vec::new())?;
        }
        Ok(result)
    }

    fn add_mains(&mut self, layers: &[Arc<Layer>], depth: u8) -> Result<(), String> {
        if depth > 24 {
            return Err("component tree too deep".into());
        }
        for layer in layers {
            if let Component::Main(definition) = &layer.component {
                let id = &definition.id;
                if !valid_id(id)
                    || definition.path.len() > 2048
                    || definition.library.as_ref().is_some_and(|s| !valid_id(s))
                    || definition
                        .variant_group
                        .as_ref()
                        .is_some_and(|s| !valid_id(s))
                    || definition.properties.iter().any(|(key, value)| {
                        key.trim().is_empty() || key.len() > 256 || value.len() > 256
                    })
                    || !matches!(layer.kind, Kind::Board { .. } | Kind::Group { .. })
                    || self.mains.insert(id.clone(), Arc::clone(layer)).is_some()
                {
                    return Err(format!("invalid or duplicate component {id}"));
                }
            }
            if !layer.children().is_empty() {
                self.add_mains(layer.children(), depth + 1)?;
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn same_sources(&self, other: &Self) -> bool {
        self.mains.len() == other.mains.len()
            && self.mains.iter().all(|(id, main)| {
                other
                    .mains
                    .get(id)
                    .is_some_and(|old| Arc::ptr_eq(old, main))
            })
    }

    #[must_use]
    pub fn source(&self, id: &str) -> Option<&Arc<Layer>> {
        self.sources.get(id)
    }

    /// Find a property's stored fallback before resolving any design tokens.
    #[must_use]
    pub fn origin<'a>(&'a self, raw: &'a Layer, attribute: Attribute) -> &'a Layer {
        let mut layer = raw;
        while let Component::Instance {
            source, overrides, ..
        } = &layer.component
            && !overrides.contains(&attribute)
            && let Some(original) = self.source(source)
        {
            layer = original;
        }
        layer
    }

    #[must_use]
    pub fn definition_for(&self, layer: &Layer) -> Option<&Definition> {
        let mut next = layer.component.source()?;
        for _ in 0..24 {
            let target = self.source(next)?;
            if let Some(definition) = target.component.definition() {
                return Some(definition);
            }
            next = target.component.source()?;
        }
        None
    }

    pub(crate) fn inherit(&self, layer: &Arc<Layer>) -> Result<Arc<Layer>, String> {
        self.resolve(layer, 0)
    }

    fn resolve(&self, raw: &Arc<Layer>, depth: u8) -> Result<Arc<Layer>, String> {
        let Component::Instance {
            source,
            overrides,
            swap_slot,
        } = &raw.component
        else {
            return Ok(Arc::clone(raw));
        };
        if depth >= 24 {
            return Err(format!("cyclic component link on {}", raw.id));
        }
        let target = self
            .sources
            .get(source)
            .ok_or_else(|| format!("missing component source {source} for {}", raw.id))?;
        let original = self.resolve(target, depth + 1)?;
        if std::mem::discriminant(&raw.kind) != std::mem::discriminant(&original.kind) {
            return Err(format!("incompatible component link on {}", raw.id));
        }
        let mut linked = Arc::clone(raw);
        inherit_values(&mut linked, &original, overrides);
        if let Some(slot) = swap_slot {
            let member = self
                .source(slot)
                .filter(|layer| {
                    self.definition_for(layer).is_some() && target.component.definition().is_some()
                })
                .ok_or_else(|| format!("invalid component slot {slot} for {}", raw.id))?;
            let position = self.resolve(member, depth + 1)?.bounds;
            if !overrides.contains(&Attribute::X) {
                Arc::make_mut(&mut linked).bounds.x = position.x;
            }
            if !overrides.contains(&Attribute::Y) {
                Arc::make_mut(&mut linked).bounds.y = position.y;
            }
        }
        Ok(linked)
    }

    fn main(&self, id: &str) -> Result<&Arc<Layer>, String> {
        self.mains
            .get(id)
            .ok_or_else(|| format!("unknown component {id}"))
    }
}

fn members<'a>(
    layer: &'a Arc<Layer>,
    main: &'a str,
    sources: &mut HashMap<String, Arc<Layer>>,
    owners: &mut HashMap<&'a str, &'a str>,
) {
    let owner = layer
        .component
        .definition()
        .map_or(main, |definition| &definition.id);
    owners.insert(&layer.id, owner);
    sources.insert(layer.id.clone(), Arc::clone(layer));
    for child in layer.children() {
        members(child, owner, sources, owners);
    }
}

fn check_cycles<'a>(
    id: &'a str,
    edges: &HashMap<&'a str, HashSet<&'a str>>,
    visited: &mut HashSet<&'a str>,
    path: &mut Vec<&'a str>,
) -> Result<(), String> {
    if visited.contains(id) {
        return Ok(());
    }
    if path.len() >= 24 || path.contains(&id) {
        return Err(format!("recursive component {id}"));
    }
    if let Some(targets) = edges.get(id) {
        path.push(id);
        for target in targets {
            check_cycles(target, edges, visited, path)?;
        }
        path.pop();
    }
    visited.insert(id);
    Ok(())
}

fn inherit_paint(layer: &mut Arc<Layer>, source: &Layer, local: &BTreeSet<Attribute>) {
    let follows = |property| !local.contains(&property);
    if follows(Attribute::Fill)
        && (layer.fill != source.fill
            || layer.export.hide_fill != source.export.hide_fill
            || layer.gradient != source.gradient
            || layer.additional_fills != source.additional_fills
            || layer.fill_opacity.to_bits() != source.fill_opacity.to_bits())
    {
        let next = Arc::make_mut(layer);
        next.fill.clone_from(&source.fill);
        next.gradient.clone_from(&source.gradient);
        next.additional_fills.clone_from(&source.additional_fills);
        next.fill_opacity = source.fill_opacity;
        next.export.hide_fill = source.export.hide_fill;
    }
    if follows(Attribute::Stroke)
        && (layer.stroke != source.stroke || layer.additional_strokes != source.additional_strokes)
    {
        let next = Arc::make_mut(layer);
        next.stroke.clone_from(&source.stroke);
        next.additional_strokes
            .clone_from(&source.additional_strokes);
    }
    if follows(Attribute::Effects) && layer.effects != source.effects {
        Arc::make_mut(layer).effects.clone_from(&source.effects);
    }
    if follows(Attribute::Exports) && layer.exports != source.exports {
        Arc::make_mut(layer).exports.clone_from(&source.exports);
    }
}

fn inherit_layout(layer: &mut Arc<Layer>, source: &Layer, local: &BTreeSet<Attribute>) {
    let follows = |property| !local.contains(&property);
    if follows(Attribute::Layout) && layer.layout != source.layout {
        Arc::make_mut(layer).layout.clone_from(&source.layout);
    }
    if follows(Attribute::Grids) && layer.grids != source.grids {
        Arc::make_mut(layer).grids.clone_from(&source.grids);
    }
    if follows(Attribute::FixedScroll) && layer.scrolling != source.scrolling {
        Arc::make_mut(layer).scrolling = source.scrolling;
    }
    if follows(Attribute::Item) && layer.item != source.item {
        Arc::make_mut(layer).item = source.item;
    }
    if follows(Attribute::ConstraintsH) && layer.constraints_h != source.constraints_h {
        Arc::make_mut(layer).constraints_h = source.constraints_h;
    }
    if follows(Attribute::ConstraintsV) && layer.constraints_v != source.constraints_v {
        Arc::make_mut(layer).constraints_v = source.constraints_v;
    }
    if follows(Attribute::ProportionLock) && layer.proportions != source.proportions {
        Arc::make_mut(layer).proportions = source.proportions;
    }
}

fn inherit_values(layer: &mut Arc<Layer>, source: &Layer, local: &BTreeSet<Attribute>) {
    let follows = |property| !local.contains(&property);
    let same_position = !matches!(source.component, Component::Main(_));
    if follows(Attribute::Name) && layer.name != source.name {
        Arc::make_mut(layer).name.clone_from(&source.name);
    }
    inherit_paint(layer, source, local);
    inherit_layout(layer, source, local);
    if follows(Attribute::Click) && layer.interactions != source.interactions {
        Arc::make_mut(layer)
            .interactions
            .clone_from(&source.interactions);
    }
    if follows(Attribute::Click) && layer.click != source.click {
        Arc::make_mut(layer).click.clone_from(&source.click);
    }
    if follows(Attribute::Hidden) && layer.hidden != source.hidden {
        Arc::make_mut(layer).hidden = source.hidden;
    }
    if follows(Attribute::Locked) && layer.locked != source.locked {
        Arc::make_mut(layer).locked = source.locked;
    }
    if follows(Attribute::Overflow) && layer.show_content != source.show_content {
        Arc::make_mut(layer).show_content = source.show_content;
    }
    if follows(Attribute::Combination) && layer.combination != source.combination {
        Arc::make_mut(layer).combination = source.combination;
    }
    if follows(Attribute::Transform) && layer.transform != source.transform {
        Arc::make_mut(layer).transform = source.transform;
    }
    if follows(Attribute::Radius) && !layer.same_corners(source) {
        let next = Arc::make_mut(layer);
        next.radius = source.radius;
        next.radii = source.radii;
    }
    if follows(Attribute::Opacity) && layer.opacity.to_bits() != source.opacity.to_bits() {
        Arc::make_mut(layer).opacity = source.opacity;
    }
    let current = layer.bounds;
    let mut bounds = current;
    if same_position && follows(Attribute::X) {
        bounds.x = source.bounds.x;
    }
    if same_position && follows(Attribute::Y) {
        bounds.y = source.bounds.y;
    }
    if follows(Attribute::Width) {
        bounds.width = source.bounds.width;
    }
    if follows(Attribute::Height) {
        bounds.height = source.bounds.height;
    }
    if current != bounds {
        Arc::make_mut(layer).bounds = bounds;
    }
    if layer.bindings != source.bindings {
        let mut bindings = layer.bindings.clone();
        bindings.retain(|slot, _| !follows(Attribute::for_slot(*slot)));
        for (&slot, binding) in &source.bindings {
            if follows(Attribute::for_slot(slot)) {
                bindings.insert(slot, binding.clone());
            }
        }
        if bindings != layer.bindings {
            Arc::make_mut(layer).bindings = bindings;
        }
    }
    inherit_content(layer, source, local);
}

fn inherit_content(layer: &mut Arc<Layer>, source: &Layer, local: &BTreeSet<Attribute>) {
    let property = match &layer.kind {
        Kind::Text { .. } => Attribute::Text,
        Kind::Path { .. } => Attribute::Path,
        Kind::Image { .. } => Attribute::Image,
        Kind::Board { .. }
        | Kind::Group { .. }
        | Kind::Rectangle
        | Kind::Ellipse
        | Kind::SvgDefinitions => return,
    };
    if layer.kind == source.kind {
        return;
    }
    if property != Attribute::Text {
        if !local.contains(&property) {
            Arc::make_mut(layer).kind.clone_from(&source.kind);
        }
        return;
    }
    let mut next = if local.contains(&Attribute::Typography) {
        layer.kind.clone()
    } else {
        source.kind.clone()
    };
    let content = if local.contains(&Attribute::Text) {
        &layer.kind
    } else {
        &source.kind
    };
    let formatting = if local.contains(&Attribute::Ranges) {
        &layer.kind
    } else {
        &source.kind
    };
    if let (
        Kind::Text { text, ranges, .. },
        Kind::Text { text: copy, .. },
        Kind::Text {
            text: original,
            ranges: styles,
            ..
        },
    ) = (&mut next, content, formatting)
    {
        text.clone_from(copy);
        if original == copy {
            ranges.clone_from(styles);
        } else {
            *ranges = crate::text::remap(original, copy, styles);
        }
    }
    if next != layer.kind {
        Arc::make_mut(layer).kind = next;
    }
}

impl Properties {
    pub(crate) fn exchange_link(&mut self, layer: &mut Layer) -> Result<(), String> {
        if let Some(component) = &mut self.component {
            if !self.overrides.is_empty() {
                return Err("cannot replace a component link and patch overrides together".into());
            }
            std::mem::swap(&mut layer.component, component);
        }
        if self.overrides.is_empty() {
            return Ok(());
        }
        let Component::Instance { overrides, .. } = &mut layer.component else {
            return Err(format!("{} is not an instance", layer.id));
        };
        for (&key, local) in &mut self.overrides {
            *local = if *local {
                !overrides.insert(key)
            } else {
                overrides.remove(&key)
            };
        }
        Ok(())
    }

    pub(crate) const fn edits_fill(&self) -> bool {
        self.fill.is_some()
            || self.fill_opacity.is_some()
            || self.gradient.is_some()
            || self.additional_fills.is_some()
            || self.hide_fill_on_export.is_some()
    }

    pub(crate) const fn edits_stroke(&self) -> bool {
        self.stroke.is_some() || self.additional_strokes.is_some()
    }

    fn keep_binding(&mut self, raw: &Layer, source: &Layer, slot: Slot, keep: bool) {
        if raw.bindings.contains_key(&slot) || source.bindings.contains_key(&slot) {
            let bindings = self.bindings.get_or_insert_with(|| raw.bindings.clone());
            if keep && let Some(token) = source.bindings.get(&slot) {
                bindings.insert(slot, token.clone());
            } else {
                bindings.remove(&slot);
            }
        }
    }

    /// The first override stops inheritance for the entire attribute group.
    /// Keep the latest fallbacks, including the primary paint's token when a
    /// lower paint changes. Existing local groups already have their fallbacks.
    pub(crate) fn keep_inherited_paints(&mut self, raw: &Layer, components: &Components) {
        if self.component.is_some() || !self.overrides.is_empty() {
            return;
        }
        let preserve_tokens = self.bindings.is_none();
        if preserve_tokens {
            self.detach_edited_tokens(raw);
        }
        if self.edits_fill() {
            let original = components.origin(raw, Attribute::Fill);
            if original.id != raw.id {
                if preserve_tokens {
                    self.keep_binding(
                        raw,
                        original,
                        Slot::Fill,
                        self.fill.is_none() && self.gradient.is_none(),
                    );
                }
                self.keep_fill(raw, original);
            }
        }
        if self.edits_stroke() {
            let original = components.origin(raw, Attribute::Stroke);
            if original.id != raw.id {
                if preserve_tokens {
                    let color = self
                        .stroke
                        .as_ref()
                        .is_none_or(|s| s.color == original.stroke.color);
                    let width = self
                        .stroke
                        .as_ref()
                        .is_none_or(|s| s.width.to_bits() == original.stroke.width.to_bits());
                    self.keep_binding(raw, original, Slot::StrokeColor, color);
                    self.keep_binding(raw, original, Slot::StrokeWidth, width);
                }
                if self.stroke.is_none() && raw.stroke != original.stroke {
                    self.stroke = Some(original.stroke.clone());
                }
                if self.additional_strokes.is_none()
                    && raw.additional_strokes != original.additional_strokes
                {
                    self.additional_strokes = Some(original.additional_strokes.clone());
                }
            }
        }
    }

    fn keep_fill(&mut self, raw: &Layer, source: &Layer) {
        let solid = self.fill.is_some();
        if !solid && raw.fill != source.fill {
            self.fill = Some(source.fill.clone());
        }
        if self.gradient.is_none()
            && !solid
            && (raw.gradient != source.gradient
                || (self.fill.is_some() && !source.gradient.is_none()))
        {
            self.gradient = Some(source.gradient.clone());
        }
        if self.additional_fills.is_none() && raw.additional_fills != source.additional_fills {
            self.additional_fills = Some(source.additional_fills.clone());
        }
        if raw.fill_opacity.to_bits() != source.fill_opacity.to_bits() {
            self.fill_opacity.get_or_insert(source.fill_opacity);
        }
        if raw.export.hide_fill != source.export.hide_fill {
            self.hide_fill_on_export
                .get_or_insert(source.export.hide_fill);
        }
    }

    pub(crate) fn mark_overrides(&mut self, layer: &Layer) {
        let edits_fill = self.edits_fill();
        let edits_stroke = self.edits_stroke();
        let Component::Instance { overrides, .. } = &layer.component else {
            return;
        };
        if self.component.is_some() || !self.overrides.is_empty() {
            return;
        }
        let mut mark = |property| {
            if !overrides.contains(&property) {
                self.overrides.insert(property, true);
            }
        };
        for (attr, changed) in [
            (Attribute::Name, self.name.is_some()),
            (Attribute::X, self.x.is_some()),
            (Attribute::Y, self.y.is_some()),
            (Attribute::Width, self.width.is_some()),
            (Attribute::Height, self.height.is_some()),
            (Attribute::Fill, edits_fill),
            (Attribute::Stroke, edits_stroke),
            (Attribute::Effects, self.effects.is_some()),
            (Attribute::Exports, self.exports.is_some()),
            (Attribute::Opacity, self.opacity.is_some()),
            (Attribute::Radius, self.radius.is_some()),
            (Attribute::Hidden, self.hidden.is_some()),
            (Attribute::Locked, self.locked.is_some()),
            (Attribute::Overflow, self.show_content.is_some()),
            (Attribute::Grids, self.grids.is_some()),
            (Attribute::FixedScroll, self.fixed_scroll.is_some()),
            (Attribute::Combination, self.combination.is_some()),
            (Attribute::Transform, self.transform.is_some()),
            (Attribute::Text, self.text.is_some()),
            (Attribute::Ranges, self.ranges.is_some()),
            (
                Attribute::Typography,
                self.text_options.is_some()
                    || self.family.is_some()
                    || self.size.is_some()
                    || self.weight.is_some()
                    || self.tracking.is_some()
                    || self.line_height.is_some(),
            ),
            (
                Attribute::Path,
                self.path.is_some() || self.vector.is_some(),
            ),
            (Attribute::Image, self.asset.is_some() || self.fit.is_some()),
            (
                Attribute::Click,
                self.click.is_some() || self.interactions.is_some(),
            ),
            (Attribute::Layout, self.layout.is_some()),
            (Attribute::Item, self.item.is_some()),
            (Attribute::ConstraintsH, self.constraints_h.is_some()),
            (Attribute::ConstraintsV, self.constraints_v.is_some()),
            (Attribute::ProportionLock, self.proportion_lock.is_some()),
        ] {
            if changed {
                mark(attr);
            }
        }
        if let Some(bindings) = &self.bindings {
            for slot in bindings.keys().chain(layer.bindings.keys()) {
                if bindings.get(slot) != layer.bindings.get(slot) {
                    mark(Attribute::for_slot(*slot));
                }
            }
        }
    }

    pub(crate) fn frozen(raw: &Layer, layer: &Layer) -> Self {
        fn changed<T: Clone + PartialEq>(old: &T, new: &T) -> Option<T> {
            (old != new).then(|| new.clone())
        }
        let mut fields = Self {
            component: Some(Component::None),
            bindings: changed(&raw.bindings, &layer.bindings),
            layout: changed(&raw.layout, &layer.layout),
            grids: changed(&raw.grids, &layer.grids),
            fixed_scroll: changed(&raw.scrolling.fixed, &layer.scrolling.fixed),
            item: changed(&raw.item, &layer.item),
            constraints_h: changed(&raw.constraints_h, &layer.constraints_h),
            constraints_v: changed(&raw.constraints_v, &layer.constraints_v),
            proportion_lock: changed(&raw.proportions.locked, &layer.proportions.locked),
            x: changed(&raw.bounds.x, &layer.bounds.x),
            y: changed(&raw.bounds.y, &layer.bounds.y),
            width: changed(&raw.bounds.width, &layer.bounds.width),
            height: changed(&raw.bounds.height, &layer.bounds.height),
            name: changed(&raw.name, &layer.name),
            fill: changed(&raw.fill, &layer.fill),
            gradient: changed(&raw.gradient, &layer.gradient),
            additional_fills: changed(&raw.additional_fills, &layer.additional_fills),
            opacity: changed(&raw.opacity, &layer.opacity),
            fill_opacity: changed(&raw.fill_opacity, &layer.fill_opacity),
            hide_fill_on_export: changed(&raw.export.hide_fill, &layer.export.hide_fill),
            stroke: changed(&raw.stroke, &layer.stroke),
            additional_strokes: changed(&raw.additional_strokes, &layer.additional_strokes),
            effects: changed(&raw.effects, &layer.effects),
            exports: changed(&raw.exports, &layer.exports),
            radius: (!raw.same_corners(layer)).then_some(layer.radius),
            radii: (!raw.same_corners(layer)).then_some(layer.radii).flatten(),
            hidden: changed(&raw.hidden, &layer.hidden),
            locked: changed(&raw.locked, &layer.locked),
            click: changed(&raw.click, &layer.click),
            interactions: changed(&raw.interactions, &layer.interactions),
            show_content: changed(&raw.show_content, &layer.show_content),
            combination: changed(&raw.combination, &layer.combination),
            transform: changed(&raw.transform, &layer.transform),
            ..Self::default()
        };
        if !matches!(layer.kind, Kind::Board { .. } | Kind::Group { .. }) && raw.kind == layer.kind
        {
            return fields;
        }
        match &layer.kind {
            Kind::Text {
                text,
                ranges,
                options,
                size,
                weight,
                family,
                tracking,
                line_height,
            } => {
                fields.text = Some(text.clone());
                fields.ranges = Some(ranges.clone());
                fields.text_options = Some(options.clone());
                fields.size = Some(*size);
                fields.weight = Some(*weight);
                fields.family = Some(family.clone());
                fields.tracking = Some(*tracking);
                fields.line_height = Some(*line_height);
            }
            Kind::Image { asset, fit } => {
                fields.asset = Some(asset.clone());
                fields.fit = Some(*fit);
            }
            Kind::Path { path } => fields.vector = Some(Arc::clone(path)),
            _ => {}
        }
        fields
    }
}

fn copy_template(original: &Layer, id: String) -> Arc<Layer> {
    let mut copy = original.clone();
    copy.id = id;
    copy.component = Component::Instance {
        source: original.id.clone(),
        swap_slot: None,
        overrides: BTreeSet::new(),
    };
    if let Kind::Board { children } | Kind::Group { children } = &mut copy.kind {
        for child in children {
            *child = copy_template(child, new_id());
        }
    }
    Arc::new(copy)
}

fn reset(
    index: &Components,
    layer: &Arc<Layer>,
    detach: bool,
    out: &mut Vec<Operation>,
) -> Result<(), String> {
    let Component::Instance {
        overrides,
        swap_slot,
        ..
    } = &layer.component
    else {
        return Ok(());
    };
    if detach {
        let current = index.inherit(layer)?;
        out.push(Operation::set(
            layer.id.clone(),
            Properties::frozen(layer, &current),
        ));
    } else if let Some(slot) = swap_slot {
        let target = index
            .source(slot)
            .ok_or("missing original component slot")?;
        return index.relink(layer, target, variant::Link::Reset, out);
    } else if !overrides.is_empty() {
        let fields = Properties {
            overrides: overrides.iter().map(|&attr| (attr, false)).collect(),
            ..Properties::default()
        };
        out.push(Operation::set(layer.id.clone(), fields));
    }
    for child in layer.children() {
        reset(index, child, detach, out)?;
    }
    Ok(())
}

pub(crate) fn expand(
    document: &Document,
    op: &Operation,
) -> Result<Option<Vec<Operation>>, String> {
    let mut out = Vec::new();
    match op {
        Operation::Instantiate {
            component,
            parent,
            id,
            index,
            x,
            y,
        } => {
            let library = Components::collect(document)?;
            let mut layer = copy_template(library.main(component)?, id.clone());
            let bounds = &mut Arc::make_mut(&mut layer).bounds;
            bounds.x = *x;
            bounds.y = *y;
            out.push(Operation::Insert {
                parent: parent.clone(),
                index: *index,
                layer,
            });
        }
        Operation::SwapComponent { id, component } => {
            let library = Components::collect(document)?;
            let target = library.main(component)?;
            let root = document.layer(id).ok_or("missing instance")?;
            if library.definition_for(root).is_none() {
                return Err(format!("not an instance root {id}"));
            }
            library.relink(root, target, variant::Link::Switch, &mut out)?;
        }
        Operation::ResetOverrides { id } | Operation::DetachInstance { id } => {
            let library = Components::collect(document)?;
            let root = document.layer(id).ok_or("missing instance")?;
            reset(
                &library,
                &Arc::new(root.clone()),
                matches!(op, Operation::DetachInstance { .. }),
                &mut out,
            )?;
        }
        _ => return Ok(None),
    }
    if out.is_empty() || out.len() > 4096 {
        return Err("no instance changes or too many component layers".into());
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use crate::{
        document::{Document, Kind},
        edit::Operation,
        scene::Scene,
    };
    use serde_json::json;

    fn edit(doc: &Document, changes: serde_json::Value) -> crate::edit::Applied {
        doc.apply(&serde_json::from_value::<Vec<Operation>>(changes).expect("operations"))
            .expect("edit")
    }

    fn example() -> Document {
        let doc = Document::starter();
        let change = edit(
            &doc,
            json!([
                {"op":"insert","parent":"sample","layer":{"id":"primary","name":"Button","kind":{"type":"board","children":[
                    {"id":"caption","name":"Caption","kind":{"type":"text","text":"Send","size":14},"fill":"#F9FAFB","bounds":{"x":12,"y":8,"width":72,"height":24}}
                ]},"component":{"type":"main","id":"component1","variant_group":"buttons","properties":{"style":"Primary"}},
                "bounds":{"x":100,"y":420,"width":96,"height":40},"fill":"#111122"}},
                {"op":"insert","parent":"sample","layer":{"id":"secondary","name":"Button","kind":{"type":"board","children":[
                    {"id":"label2","name":"Caption","kind":{"type":"text","text":"Open","size":16},"fill":"#101010","bounds":{"x":18,"y":8,"width":80,"height":24}}
                ]},"component":{"type":"main","id":"component2","variant_group":"buttons","properties":{"style":"Secondary"}},
                "bounds":{"x":100,"y":480,"width":120,"height":40},"fill":"#DADADA"}},
                {"op":"instantiate","component":"component1","parent":"posters","x":850,"y":120,"id":"copy"}
            ]),
        );
        assert_eq!(
            doc.replay(&change.inverse).expect("replay"),
            change.document
        );
        change.document
    }

    fn nested_example() -> Document {
        edit(
            &example(),
            json!([
                {"op":"instantiate","component":"component1","id":"button","parent":"secondary","x":10,"y":12},
                {"op":"instantiate","component":"component2","id":"card","parent":"posters","x":24,"y":32}
            ]),
        ).document
    }

    #[test]
    fn lower_strokes_follow_the_main_and_override_one_group_in_a_single_history_step() {
        let doc = example();
        let lower = json!([
          {"width":4,"color":"#1100FF","alignment":"outer","pattern":{"type":"dotted"}},
          {"width":9,"color":"#4411DE","hidden":true}
        ]);
        let original = edit(
            &doc,
            json!([{"op":"set","id":"primary","fields":{
                "stroke":{"width":2,"color":"#090909","alignment":"inner"},
                "additional_strokes":lower
            }}]),
        );
        let snapshot = |doc: &Document| {
            let scene =
                Scene::for_document(doc, doc.page_for("copy").expect("page")).expect("scene");
            let item = &scene.get("copy").expect("instance").layer;
            serde_json::to_value(item).expect("layer")
        };
        let latest = snapshot(&original.document);
        assert_eq!(latest["stroke"]["width"], 2.);
        assert_eq!(latest["additional_strokes"][1]["hidden"], true);
        for fields in [
            json!({"additional_strokes":[]}),
            json!({"stroke":{"width":8,"color":"#332244"}}),
        ] {
            let modified = edit(
                &original.document,
                json!([{"op":"set","id":"copy","fields":fields}]),
            );
            let current = snapshot(&modified.document);
            if fields.get("stroke").is_some() {
                assert_eq!(current["stroke"]["width"], 8.);
                assert_eq!(current["additional_strokes"], latest["additional_strokes"]);
            } else {
                assert!(current.get("additional_strokes").is_none());
                assert_eq!(current["stroke"], latest["stroke"]);
            }
            assert_eq!(
                original.document.replay(&modified.inverse).expect("replay"),
                modified.document
            );
            assert_eq!(
                modified
                    .document
                    .revert(&modified.inverse)
                    .expect("undo")
                    .document,
                original.document
            );
            let reset = edit(
                &modified.document,
                json!([{"op":"reset_overrides","id":"copy"}]),
            );
            assert_eq!(snapshot(&reset.document), latest);
        }
        let apply = |id: &str, items: serde_json::Value| {
            let operations: Vec<Operation> = serde_json::from_value(
                json!([{"op":"set","id":id,"fields":{"additional_strokes":items}}]),
            )
            .expect("strokes");
            doc.apply(&operations)
        };
        assert!(apply("price1", lower).is_err());
        assert!(apply("a", json!([{"hidden":true,"width":-1}])).is_err());
        assert!(apply("a", json!([{"color":"red"}])).is_err());
        assert!(apply("a", json!(vec![json!({"width":1}); 16])).is_err());
        assert!(apply("a", json!(vec![json!({"width":1}); 15])).is_ok());
    }

    #[test]
    fn lower_paints_respect_the_fill_token_that_applies_at_the_time_of_the_edit() {
        let doc = edit(&example(),json!([
            {"op":"instantiate","component":"component1","id":"second","parent":"posters","x":920,"y":110},
            {"op":"instantiate","component":"component1","id":"third","parent":"posters","x":1000,"y":110}
        ])).document;
        let lower = |id: &str| json!({"op":"set","id":id,"fields":{"additional_fills":[{"color":"#121212"}]}});
        let adjusted = edit(
            &doc,
            json!([
                lower("copy"),
                {"op":"set","id":"primary","fields":{"bindings":{"fill":"Акцент"}}},
                lower("second"),
                {"op":"set","id":"third","fields":{"fill":"#808080","additional_fills":[{"color":"#454545"}]}}
            ]),
        );
        let coral = edit(
            &adjusted.document,
            json!([{"op":"set_theme","name":"Коралл"}]),
        )
        .document;
        let scene =
            Scene::for_document(&coral, coral.page_for("second").expect("page")).expect("scene");
        for (id, paint, base) in [
            ("copy", "#111122", "#121212"),
            ("second", "#FFB689", "#121212"),
            ("third", "#808080", "#454545"),
        ] {
            let item = &scene.get(id).expect("instance").layer;
            assert_eq!(item.fill, paint);
            assert_eq!(item.additional_fills[0].color, base);
        }
        assert_eq!(
            doc.replay(&adjusted.inverse).expect("replay"),
            adjusted.document
        );
        assert_eq!(
            adjusted
                .document
                .revert(&adjusted.inverse)
                .expect("undo")
                .document,
            doc
        );
    }

    #[test]
    fn overriding_one_fill_keeps_the_rest_of_the_latest_main_paint() {
        let doc = example();
        let style = |target, fields| json!({"op":"set","id":target,"fields":fields});
        let main = edit(
            &doc,
            json!([style(
                "primary",
                json!({
                    "fill":"#113399","fill_opacity":0.4,"hide_fill_on_export":true,
                    "additional_fills":[{"color":"#CCCCCC","opacity":0.5}]
                })
            )]),
        )
        .document;
        let copy = |document: &Document| {
            let page = document.page_for("copy").expect("page");
            Scene::for_document(document, page)
                .expect("projection")
                .get("copy")
                .expect("instance")
                .layer
                .clone()
        };
        let latest = copy(&main);
        assert_eq!(latest.additional_fills[0].color, "#CCCCCC");
        for fields in [
            json!({"additional_fills":[{"color":"#221100"}]}),
            json!({"fill":"#DADADA"}),
            json!({"fill_opacity":0.8}),
        ] {
            let local = edit(&main, json!([style("copy", fields.clone())]));
            let changed = copy(&local.document);
            assert_eq!(changed.fill, fields["fill"].as_str().unwrap_or("#113399"));
            let expected = if fields["fill_opacity"].is_null() {
                0.4_f32
            } else {
                0.8
            };
            assert_eq!(changed.fill_opacity.to_bits(), expected.to_bits());
            assert!(changed.export.hide_fill);
            assert_eq!(
                changed.additional_fills[0].color,
                fields["additional_fills"][0]["color"]
                    .as_str()
                    .unwrap_or("#CCCCCC")
            );
            assert_eq!(main.replay(&local.inverse).expect("replay"), local.document);
            assert_eq!(
                local
                    .document
                    .revert(&local.inverse)
                    .expect("undo")
                    .document,
                main
            );
            let attached = edit(
                &local.document,
                json!([{"op":"reset_overrides","id":"copy"}]),
            );
            assert_eq!(copy(&attached.document), latest);
            let detached = edit(
                &local.document,
                json!([{"op":"detach_instance","id":"copy"}]),
            );
            assert_eq!(
                copy(&detached.document).additional_fills,
                changed.additional_fills
            );
        }
    }

    #[test]
    fn reformatting_an_instance_uses_the_current_main_text_without_overriding_it() {
        let doc = example();
        let id = &doc.layer("copy").expect("instance").children()[0].id;
        let local = |start, end| {
            json!({"op":"set","id":id,"fields":{"ranges":[
                {"start":start,"end":end,"style":{"fill":"#FD4C8A","weight":700}}
            ]}})
        };
        let main = |text: &str| json!({"op":"set","id":"caption","fields":{"text":text}});
        let inherited = edit(&doc, json!([main("ReSend")])).document;
        let changed = edit(&inherited, json!([local(4, 6)]));
        assert_eq!(
            inherited.replay(&changed.inverse).expect("replay"),
            changed.document
        );
        assert_eq!(
            changed
                .document
                .revert(&changed.inverse)
                .expect("undo")
                .document,
            inherited
        );
        let longer = edit(&changed.document, json!([main("Send again")])).document;
        let next = edit(&longer, json!([local(5, 10)]));
        assert_eq!(
            next.document.revert(&next.inverse).expect("undo").document,
            longer
        );
        let future = edit(&next.document, json!([main("ReSend again")])).document;
        let scene = Scene::for_document(&future, &future.pages[0]).expect("projection");
        let text = serde_json::to_value(&scene.get(id).expect("caption").layer.kind).expect("kind");
        assert_eq!(text["text"], "ReSend again");
        assert_eq!(
            text["ranges"],
            json!([{"start":7,"end":12,"style":{"fill":"#FD4C8A","weight":700}}])
        );
    }

    #[test]
    fn editing_an_instance_twice_does_not_make_automatically_shifted_styles_local_on_replay() {
        let doc = edit(&example(),json!([
            {"op":"set","id":"caption","fields":{"ranges":[{"start":1,"end":3,"style":{"italic":true}}]}},
            {"op":"instantiate","component":"component1","id":"new-copy","parent":"posters","x":34,"y":32}
        ])).document;
        let id = &doc.layer("new-copy").expect("instance").children()[0].id;
        let first = edit(
            &doc,
            json!([{"op":"set","id":id,"fields":{"text":"ReSend"}}]),
        )
        .document;
        let second = edit(
            &first,
            json!([{"op":"set","id":id,"fields":{"text":"Send!"}}]),
        );
        assert_eq!(
            first.replay(&second.inverse).expect("replay"),
            second.document
        );
        assert_eq!(
            second
                .document
                .revert(&second.inverse)
                .expect("undo")
                .document,
            first
        );
        let changed = edit(
            &second.document,
            json!([{"op":"set","id":"caption","fields":{"ranges":[
                {"start":1,"end":3,"style":{"weight":300}}
            ]}}]),
        )
        .document;
        let scene = Scene::for_document(&changed, &changed.pages[0]).expect("projection");
        let text = serde_json::to_value(&scene.get(id).expect("caption").layer.kind).expect("kind");
        assert_eq!(text["text"], "Send!");
        assert_eq!(
            text["ranges"],
            json!([{"start":1,"end":3,"style":{"weight":300}}])
        );
    }

    #[test]
    fn inline_overrides_follow_main_text_and_font_updates_until_reset_or_detach() {
        let doc = example();
        let id = &doc.layer("copy").expect("instance").children()[0].id;
        let local = edit(
            &doc,
            json!([{"op":"set","id":id,"fields":{"ranges":[
                {"start":1,"end":3,"style":{"fill":"#FD4C8A","weight":700}}
            ]}}]),
        )
        .document;
        let changed = edit(
            &local,
            json!([{"op":"set","id":"caption","fields":{
                "text":"ReSend","size":21,"ranges":[{"start":0,"end":2,"style":{"italic":true}}]
            }}]),
        )
        .document;
        let projected = |document: &Document| {
            let scene = Scene::for_document(document, &document.pages[0]).expect("project");
            serde_json::to_value(&scene.get(id).expect("caption").layer.kind).expect("kind")
        };
        let text = projected(&changed);
        assert_eq!(text["text"], "ReSend");
        assert_eq!(text["size"], 21.);
        assert_eq!(
            text["ranges"],
            json!([{"start":3,"end":5,"style":{"fill":"#FD4C8A","weight":700}}])
        );
        let detached = edit(&changed, json!([{"op":"detach_instance","id":"copy"}]));
        assert_eq!(projected(&detached.document), text);
        assert_eq!(
            detached
                .document
                .revert(&detached.inverse)
                .expect("undo")
                .document,
            changed
        );
        let reset = edit(&changed, json!([{"op":"reset_overrides","id":"copy"}]));
        assert_eq!(
            projected(&reset.document)["ranges"],
            json!([{"start":0,"end":2,"style":{"italic":true}}])
        );
    }

    #[test]
    fn deleting_a_source_child_removes_all_linked_copies_and_undo_restores_their_overrides() {
        let doc = nested_example();
        let nested = &doc.layer("card").expect("outer instance").children()[1];
        let id = &nested.children()[0].id;
        let local = edit(
            &doc,
            json!([{"op":"set","id":id,"fields":{"text":"Открыть"}}]),
        )
        .document;
        let removed = edit(&local, json!([{"op":"delete","id":"caption"}]));
        for root in ["primary", "button", "copy", &nested.id] {
            assert_eq!(removed.document.layer(root).expect("button").children(), []);
        }
        assert_eq!(
            local.replay(&removed.inverse).expect("replay"),
            removed.document
        );
        assert_eq!(
            removed
                .document
                .revert(&removed.inverse)
                .expect("undo")
                .document,
            local
        );
    }

    #[test]
    fn reordering_a_main_keeps_local_layers_and_moves_the_linked_caption() {
        let doc = nested_example();
        let nested = &doc.layer("card").expect("outer instance").children()[1];
        let caption = &nested.children()[0].id;
        let local = edit(
            &doc,
            json!([
                {"op":"insert","parent":nested.id,"index":0,
                 "layer":{"id":"local","name":"Extra","kind":{"type":"rectangle"},
                 "bounds":{"x":2,"y":8,"width":12,"height":12},"fill":"#018879"}},
                {"op":"set","id":caption,"fields":{"text":"Готово"}}
            ]),
        )
        .document;
        let added = edit(
            &local,
            json!([{
                "op":"insert","parent":"primary","index":0,
                "layer":{"id":"icon","name":"Icon","kind":{"type":"rectangle"},
                    "bounds":{"x":2,"y":8,"width":12,"height":12},"fill":"#018879"}
            }]),
        )
        .document;
        let children = added.layer(&nested.id).expect("nested").children();
        assert_eq!(children[0].id, "local");
        assert_eq!(children[1].name, "Icon");
        let reordered = edit(&added, json!([{"op":"reorder","id":"caption","index":0}]));
        let changed = reordered
            .document
            .layer(&nested.id)
            .expect("nested")
            .children();
        assert_eq!(changed[0].id, "local");
        assert_eq!(changed[1].id, *caption);
        assert!(matches!(&changed[1].kind, Kind::Text { text, .. } if text == "Готово"));
        assert_eq!(changed[2].id, children[1].id);
        assert_eq!(
            reordered
                .document
                .revert(&reordered.inverse)
                .expect("undo")
                .document,
            added
        );
    }

    #[test]
    fn grouping_a_label_in_the_main_preserves_each_instances_own_label() {
        let doc = nested_example();
        let nested = &doc.layer("card").expect("outer instance").children()[1];
        let caption = &nested.children()[0].id;
        let local = edit(&doc, json!([
            {"op":"set","id":caption,"fields":{"text":"Готово","x":18}},
            {"op":"insert","parent":"primary","layer":{"id":"content","name":"Content",
             "kind":{"type":"group"},"bounds":{"x":2,"y":3,"width":72,"height":24},"fill":"#018879"}}
        ])).document;
        let moved = edit(
            &local,
            json!([
                {"op":"reparent","id":"caption","parent":"content","x":6,"y":4}
            ]),
        );
        for root in ["copy", "button", &nested.id] {
            let before = local.layer(root).expect("before").children();
            let after = moved.document.layer(root).expect("after").children();
            assert_eq!(after.len(), 1);
            assert_eq!(after[0].id, before[1].id);
            assert_eq!(after[0].children()[0].id, before[0].id);
        }
        let scene =
            Scene::for_document(&moved.document, &moved.document.pages[0]).expect("resolve");
        let label = &scene.get(caption).expect("local caption").layer;
        assert_eq!((label.bounds.x, label.bounds.y), (18., 4.));
        assert!(matches!(&label.kind, Kind::Text { text, .. } if text == "Готово"));
        assert_eq!(
            local.replay(&moved.inverse).expect("replay"),
            moved.document
        );
        assert_eq!(
            moved
                .document
                .revert(&moved.inverse)
                .expect("undo")
                .document,
            local
        );
    }

    #[test]
    fn moving_a_child_between_components_updates_both_families_of_instances() {
        let doc = nested_example();
        let moved = edit(
            &doc,
            json!([
                {"op":"reparent","id":"caption","parent":"secondary","index":1,"x":4,"y":13}
            ]),
        );
        let card = moved.document.layer("card").expect("card");
        assert_eq!(card.children().len(), 3);
        assert_eq!(card.children()[1].component.source(), Some("caption"));
        assert_eq!(card.children()[1].bounds.y, 13.);
        assert_eq!(card.children()[2].children(), []);
        assert_eq!(moved.document.layer("copy").expect("button").children(), []);
        let undo = moved.document.revert(&moved.inverse).expect("undo");
        assert_eq!(undo.document.pages, doc.pages);
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            moved.document
        );
        let outside = edit(
            &moved.document,
            json!([
                {"op":"reparent","id":"caption","parent":"sample","x":66,"y":22}
            ]),
        );
        assert!(outside.document.layer(&card.children()[1].id).is_none());
        assert_eq!(
            outside.document.layer("caption").expect("source").bounds.x,
            66.
        );
        let returned = edit(
            &outside.document,
            json!([
                {"op":"reparent","id":"caption","parent":"primary","x":9,"y":2}
            ]),
        );
        assert_eq!(
            returned.document.layer("copy").expect("button").children()[0]
                .component
                .source(),
            Some("caption")
        );
    }

    #[test]
    fn switching_variants_matches_main_names_even_after_renaming_and_reordering_local_text() {
        let doc = example();
        let caption = &doc.layer("copy").expect("root").children()[0].id;
        let prepared = edit(&doc, json!([
            {"op":"insert","parent":"primary","layer":{"id":"subtitle","name":"Hint","kind":{"type":"text","text":"Hint","size":10},
             "bounds":{"x":2,"y":32,"width":72,"height":14},"fill":"#018879"}},
            {"op":"insert","parent":"primary","layer":{"id":"dot","name":"Dot","kind":{"type":"ellipse"},
             "bounds":{"x":2,"y":32,"width":10,"height":10},"fill":"#018879"}},
            {"op":"insert","parent":"secondary","index":0,"layer":{"id":"hint","name":"Hint","kind":{"type":"text","text":"Info","size":11},
             "bounds":{"x":2,"y":32,"width":72,"height":14},"fill":"#018879"}},
            {"op":"insert","parent":"secondary","index":1,"layer":{"id":"icon","name":"Icon","kind":{"type":"rectangle"},
             "bounds":{"x":2,"y":32,"width":10,"height":10},"fill":"#018879"}},
            {"op":"set","id":caption,"fields":{"text":"Оформить","name":"Моя подпись"}}
        ])).document;
        let old = prepared.layer("copy").expect("old").children();
        let swapped = edit(
            &prepared,
            json!([{"op":"swap_component","id":"copy","component":"component2"}]),
        );
        let new = swapped.document.layer("copy").expect("new").children();
        assert_eq!(new.len(), 3);
        assert_eq!(new[0].id, old[1].id);
        assert_eq!(new[0].component.source(), Some("hint"));
        assert_eq!(new[1].component.source(), Some("icon"));
        assert!(swapped.document.layer(&old[2].id).is_none());
        assert_eq!(new[2].id, *caption);
        assert_eq!(new[2].component.source(), Some("label2"));
        assert_eq!(
            prepared.replay(&swapped.inverse).expect("replay"),
            swapped.document
        );
        let undo = swapped.document.revert(&swapped.inverse).expect("undo");
        assert_eq!(undo.document.pages, prepared.pages);
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            swapped.document
        );
        let changed = edit(
            &swapped.document,
            json!([{"op":"set","id":"label2","fields":{"text":"Новый","size":22}}]),
        )
        .document;
        let text = |doc: &Document| {
            let scene = Scene::for_document(doc, &doc.pages[0]).expect("resolve");
            let Kind::Text { text, size, .. } =
                &scene.get(caption).expect("same caption").layer.kind
            else {
                panic!("text expected")
            };
            (text.clone(), *size)
        };
        assert_eq!(text(&changed), ("Оформить".into(), 22.));
        let reset = edit(&changed, json!([{"op":"reset_overrides","id":"copy"}]));
        assert_eq!(text(&reset.document), ("Новый".into(), 22.));
    }

    #[test]
    fn a_swapped_nested_instance_tracks_its_original_slot_until_reset() {
        let doc = edit(&example(),json!([
            {"op":"insert","parent":"sample","layer":{"id":"tools","name":"Toolbar","component":{"type":"main","id":"toolbar"},
              "kind":{"type":"board"},"bounds":{"x":200,"y":500,"width":200,"height":40},"fill":"#018879"}},
            {"op":"instantiate","component":"component1","id":"left","parent":"tools","x":0,"y":0},
            {"op":"instantiate","component":"component1","id":"right","parent":"tools","x":96,"y":0},
            {"op":"instantiate","component":"toolbar","id":"bar","parent":"posters","x":20,"y":32},
            {"op":"insert","parent":"secondary","index":0,"layer":{"id":"icon","name":"Icon","kind":{"type":"rectangle"},
             "bounds":{"x":2,"y":32,"width":10,"height":10},"fill":"#018879"}}
        ])).document;
        let right = &doc.layer("bar").expect("toolbar").children()[1];
        let caption = &right.children()[0].id;
        let swapped = edit(
            &doc,
            json!([
                {"op":"set","id":caption,"fields":{"text":"Готово"}},
                {"op":"swap_component","id":right.id,"component":"component2"},
                {"op":"reorder","id":"right","index":0},
                {"op":"set","id":"right","fields":{"x":123}},
                {"op":"set","id":"caption","fields":{"text":"Ещё раз"}},
                {"op":"set","id":"label2","fields":{"size":22}}
            ]),
        );
        let saved = serde_json::to_vec(&swapped.document).expect("save");
        let reopened: Document = serde_json::from_slice(&saved).expect("reopen");
        let linked = &reopened.layer("bar").expect("toolbar").children()[0];
        assert_eq!(linked.id, right.id);
        assert_eq!(linked.component.source(), Some("secondary"));
        let scene = Scene::for_document(&reopened, &reopened.pages[0]).expect("resolve");
        assert_eq!(
            scene.get(&right.id).expect("second button").layer.bounds.x,
            123.
        );
        assert!(
            matches!(&scene.get(caption).expect("same label").layer.kind, Kind::Text {text,size:22.,..} if text=="Готово")
        );
        let reset = edit(&reopened, json!([{"op":"reset_overrides","id":"bar"}]));
        let original = reset.document.layer(&right.id).expect("reset");
        assert_eq!(original.component.source(), Some("right"));
        assert_eq!(original.children().len(), 1);
        let scene =
            Scene::for_document(&reset.document, &reset.document.pages[0]).expect("resolve");
        assert!(
            matches!(&scene.get(caption).expect("same label").layer.kind, Kind::Text {text,size:14.,..} if text=="Ещё раз")
        );
        assert_eq!(
            reset
                .document
                .revert(&reset.inverse)
                .expect("undo")
                .document,
            reopened
        );
        let deleted = edit(&reopened, json!([{"op":"delete","id":"right"}]));
        assert!(deleted.document.layer(&right.id).is_none());
        assert_eq!(
            deleted
                .document
                .layer("bar")
                .expect("toolbar")
                .children()
                .len(),
            1
        );
    }

    #[test]
    fn a_single_change_reaches_many_copies_and_replays_with_independent_ids() {
        let copies: Vec<_> = (0..12)
            .map(|i| Operation::Instantiate {
                component: "component1".into(),
                parent: "posters".into(),
                id: format!("copy-{i}"),
                x: 0.,
                y: 0.,
                index: None,
            })
            .collect();
        let doc = example().apply(&copies).expect("instances").document;
        let change = edit(
            &doc,
            json!([{
                "op":"insert","parent":"primary","index":0,
                "layer":{"id":"icon","name":"Icon","kind":{"type":"rectangle"},
                    "bounds":{"x":2,"y":8,"width":12,"height":12},"fill":"#018879"}
            }]),
        );
        assert_eq!(
            doc.replay(&change.inverse).expect("replay"),
            change.document
        );
        assert_eq!(
            change
                .document
                .revert(&change.inverse)
                .expect("undo")
                .document
                .pages,
            doc.pages
        );
        for i in 0..copies.len() {
            let copy = change.document.layer(&format!("copy-{i}")).expect("copy");
            assert_eq!(copy.children().len(), 2);
            assert_eq!(copy.children()[0].component.source(), Some("icon"));
        }
    }

    #[test]
    fn selecting_a_variant_property_prefers_the_closest_available_combination_in_its_library() {
        let doc = edit(&example(), json!([
            {"op":"set","id":"primary","fields":{"component":{"type":"main","id":"component1","variant_group":"buttons",
               "properties":{"Size":"Large","Style":"Primary","Tone":"Dark"}}}},
            {"op":"set","id":"secondary","fields":{"component":{"type":"main","id":"component2","variant_group":"buttons",
               "properties":{"Size":"Small","Style":"Secondary","Tone":"Dark"}}}},
            {"op":"insert","parent":"sample","layer":{"id":"light","name":"Button","component":{"type":"main","id":"component3","variant_group":"buttons",
               "properties":{"Size":"Large","Style":"Secondary","Tone":"Light"}},"kind":{"type":"board"},
               "bounds":{"x":200,"y":500,"width":200,"height":40},"fill":"#018879"}},
            {"op":"insert","parent":"sample","layer":{"id":"remote","name":"Button","component":{"type":"main","id":"component4","variant_group":"buttons",
               "library":"other","properties":{"Size":"Large","Style":"Secondary","Tone":"Dark"}},"kind":{"type":"board"},
               "bounds":{"x":200,"y":500,"width":200,"height":40},"fill":"#018879"}}
        ])).document;
        let components = super::Components::collect(&doc).expect("components");
        let definition = components
            .definition_for(doc.layer("copy").expect("root"))
            .expect("definition");
        let styles = components.variant_options(definition, "Style");
        assert_eq!(styles.len(), 2);
        assert_eq!(styles["Primary"].id, "component1");
        assert_eq!(styles["Secondary"].id, "component3");
        let sizes = components.variant_options(definition, "Size");
        assert_eq!(sizes["Small"].id, "component2");
    }

    #[test]
    fn repeated_names_are_matched_in_the_mains_order_even_if_the_copy_was_reordered() {
        let doc = example();
        let first = &doc.layer("copy").expect("root").children()[0].id;
        let changed = edit(
            &doc,
            json!([
                {"op":"insert","parent":"primary","layer":{"id":"footer","name":"Caption","kind":{"type":"text","text":"Footer","size":10},
                 "bounds":{"x":2,"y":32,"width":72,"height":14},"fill":"#018879"}},
                {"op":"insert","parent":"secondary","layer":{"id":"footer2","name":"Caption","kind":{"type":"text","text":"Info","size":11},
                 "bounds":{"x":2,"y":32,"width":72,"height":14},"fill":"#018879"}},
                {"op":"set","id":first,"fields":{"text":"Заказать"}},
                {"op":"reorder","id":first,"index":1},
                {"op":"swap_component","id":"copy","component":"component2"}
            ]),
        );
        let children = changed.document.layer("copy").expect("switched").children();
        assert_eq!(children[0].id, *first);
        assert_eq!(children[0].component.source(), Some("label2"));
        assert_eq!(children[1].component.source(), Some("footer2"));
        assert_eq!(
            doc.replay(&changed.inverse).expect("replay"),
            changed.document
        );
    }

    #[test]
    fn oversized_instance_expansion_reports_the_insertion_and_leaves_the_main_unchanged() {
        use crate::document::{Bounds, Layer};
        use std::sync::Arc;
        let mut doc = example();
        let template = doc.layer("copy").expect("root").clone();
        for i in 0..1000 {
            let mut copy = template.clone();
            copy.id = format!("instance-{i}");
            let Kind::Board { children } = &mut copy.kind else {
                panic!("button")
            };
            Arc::make_mut(&mut children[0]).id = format!("text-{i}");
            doc.pages[0].layers.push(Arc::new(copy));
        }
        let bounds = Bounds::new(0., 0., 12., 12.);
        let children = (0..200)
            .map(|i| {
                Arc::new(Layer::new(
                    &format!("plain-{i}"),
                    "Rectangle",
                    Kind::Rectangle,
                    bounds,
                    "#FFFFFF",
                ))
            })
            .collect();
        let op = Operation::Insert {
            parent: "primary".into(),
            index: None,
            layer: Arc::new(Layer::new(
                "big",
                "Grid",
                Kind::Group { children },
                bounds,
                "#111111",
            )),
        };
        let error = doc.apply(&[op]).expect_err("over 200,000 new layers");
        assert!(
            error.contains("operation 1") && error.contains("limit"),
            "{error}"
        );
        assert_eq!(doc.layer("primary").expect("main").children().len(), 1);
        doc.validate().expect("unmodified");
    }

    #[test]
    fn deleting_a_nested_main_never_deletes_independent_instances_on_other_pages() {
        let doc = edit(&example(),json!([
            {"op":"insert","parent":"sample","layer":{"id":"tools","name":"Toolbar","component":{"type":"main","id":"toolbar"},
              "kind":{"type":"board"},"bounds":{"x":200,"y":500,"width":200,"height":40},"fill":"#018879"}},
            {"op":"reparent","id":"primary","parent":"tools","x":0,"y":0},
            {"op":"instantiate","component":"toolbar","id":"bar","parent":"posters","x":20,"y":32}
        ])).document;
        assert!(
            doc.apply(&[Operation::Delete {
                id: "primary".into()
            }])
            .is_err()
        );
        assert!(doc.layer("copy").is_some());
        let detached = edit(
            &doc,
            json!([
                {"op":"detach_instance","id":"copy"},{"op":"delete","id":"primary"}
            ]),
        );
        assert!(detached.document.layer("copy").is_some());
        assert_eq!(
            detached.document.layer("bar").expect("toolbar").children(),
            []
        );
        assert_eq!(
            detached
                .document
                .revert(&detached.inverse)
                .expect("undo")
                .document,
            doc
        );
    }

    #[test]
    fn grouping_inside_a_nested_main_keeps_local_text_in_an_independently_placed_copy() {
        let doc = example();
        let caption = &doc.layer("copy").expect("button").children()[0].id;
        let grouped = edit(
            &doc,
            json!([
                {"op":"set","id":caption,"fields":{"text":"Передать"}},
                {"op":"reparent","id":"copy","parent":"event","x":40,"y":12},
                {"op":"reparent","id":"primary","parent":"secondary","x":0,"y":0},
                {"op":"insert","parent":"primary","layer":{"id":"content","name":"Content",
                 "kind":{"type":"group"},"bounds":{"x":2,"y":3,"width":72,"height":24},"fill":"#018879"}},
                {"op":"reparent","id":"caption","parent":"content","x":0,"y":0}
            ]),
        );
        let group = &grouped.document.layer("copy").expect("button").children()[0];
        assert_eq!(group.children()[0].id, *caption);
        assert!(matches!(&group.children()[0].kind,Kind::Text {text,..} if text=="Передать"));
        assert_eq!(
            doc.replay(&grouped.inverse).expect("replay"),
            grouped.document
        );
    }

    #[test]
    fn undoing_an_insert_keeps_a_later_caption_but_rejects_an_edited_copy_of_the_new_subtree() {
        let doc = example();
        let added = edit(
            &doc,
            json!([{
                "op":"insert","parent":"primary","layer":{"id":"big","name":"Grid","kind":{"type":"group","children":[
                    {"id":"leaf","name":"Rectangle","kind":{"type":"rectangle"},"bounds":{"x":0,"y":0,"width":12,"height":12},"fill":"#FFFFFF"}
                ]},"bounds":{"x":0,"y":0,"width":12,"height":12},"fill":"#111111"}
            }]),
        );
        assert_eq!(doc.replay(&added.inverse).expect("replay"), added.document);
        let copy = added.document.layer("copy").expect("button");
        assert_eq!(copy.children()[1].children().len(), 1);
        let leaf = &copy.children()[1].children()[0];
        let edited = edit(
            &added.document,
            json!([{"op":"set","id":leaf.id,"fields":{"fill":"#778899"}}]),
        );
        assert!(
            edited
                .document
                .revert(&added.inverse)
                .expect_err("conflicting removal")
                .contains("conflict")
        );
        assert!(edited.document.layer("big").is_some());
        let later = edit(
            &added.document,
            json!([{"op":"set","id":copy.children()[0].id,"fields":{"text":"Готово"}}]),
        );
        let undo = later
            .document
            .revert(&added.inverse)
            .expect("independent update");
        let label = undo
            .document
            .layer(&copy.children()[0].id)
            .expect("caption");
        assert!(matches!(&label.kind,Kind::Text{text,..} if text=="Готово"));
        assert!(undo.document.layer("big").is_none());
    }

    #[test]
    fn new_layers_reach_nested_instances_and_keep_the_same_ids_in_history() {
        let doc = nested_example();
        let changed = edit(
            &doc,
            json!([{
                "op":"insert","parent":"primary","index":0,
                "layer":{"id":"icon","name":"Icon","kind":{"type":"rectangle"},
                    "bounds":{"x":2,"y":8,"width":12,"height":12},"fill":"#018879"}
            }]),
        );
        let after = &changed.document;
        let card = after.layer("card").expect("outer instance");
        let nested = &card.children()[1];
        let button = after.layer("button").expect("nested source");
        let copy = after.layer("copy").expect("standalone instance");
        for root in [copy, button, nested] {
            assert_eq!(root.children().len(), 2);
            assert_eq!(root.children()[0].name, "Icon");
            assert_eq!(root.children()[1].name, "Caption");
        }
        assert_eq!(copy.children()[0].component.source(), Some("icon"));
        assert_eq!(button.children()[0].component.source(), Some("icon"));
        assert_eq!(
            nested.children()[0].component.source(),
            Some(button.children()[0].id.as_str())
        );
        assert_eq!(doc.replay(&changed.inverse).expect("replay"), *after);
        let undo = after.revert(&changed.inverse).expect("undo");
        assert_eq!(undo.document.pages, doc.pages);
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            *after
        );
    }

    #[test]
    fn detaching_a_flex_instance_preserves_inherited_layout_and_coordinates() {
        let doc = example();
        let flex = edit(
            &doc,
            json!([{"op":"set","id":"primary","fields":{"layout":{"type":"flex","settings":{"justify":"center","align":"center"}}}}]),
        );
        let snapshot = |doc: &Document| {
            let scene = Scene::for_document(doc, &doc.pages[0]).expect("scene");
            let copy = &scene.get("copy").expect("root").layer;
            (copy.layout.clone(), copy.children()[0].bounds)
        };
        let before = snapshot(&flex.document);
        let result = edit(
            &flex.document,
            json!([{"op":"detach_instance","id":"copy"}]),
        );
        assert_eq!(snapshot(&result.document), before);
        let copy = result.document.layer("copy").expect("root");
        assert!(copy.component.is_none() && copy.children()[0].component.is_none());
        assert_eq!(
            result
                .document
                .revert(&result.inverse)
                .expect("undo detach")
                .document,
            flex.document
        );
    }

    #[test]
    fn component_swaps_keep_local_text_and_stable_ids_and_reset_to_the_latest_original() {
        let doc = example();
        let id = &doc.layer("copy").expect("instance").children()[0].id;
        assert_ne!(id, "caption");
        let text = |d: &Document| {
            let scene = Scene::for_document(d, &d.pages[0]).expect("resolve");
            let label = &scene.get(id).expect("same child").layer;
            let Kind::Text { text, size, .. } = &label.kind else {
                panic!("expected text")
            };
            (
                text.clone(),
                label.fill.clone(),
                *size,
                scene.get("copy").expect("same instance").bounds.x,
            )
        };
        let local = edit(
            &doc,
            json!([{"op":"set","id":id,"fields":{"text":"Заказать"}}]),
        );
        let changed = edit(
            &local.document,
            json!([{"op":"set","id":"caption","fields":{"text":"Reload","fill":"#BEEEEE","size":18}}]),
        );
        assert_eq!(
            text(&changed.document),
            ("Заказать".into(), "#BEEEEE".into(), 18., 850.)
        );
        let other = edit(
            &changed.document,
            json!([{"op":"swap_component","id":"copy","component":"component2"}]),
        );
        assert_eq!(
            text(&other.document),
            ("Заказать".into(), "#101010".into(), 16., 850.)
        );
        let reset = edit(
            &other.document,
            json!([{"op":"reset_overrides","id":"copy"}]),
        );
        assert_eq!(
            text(&reset.document),
            ("Open".into(), "#101010".into(), 16., 850.)
        );
        assert_eq!(
            reset
                .document
                .revert(&reset.inverse)
                .expect("undo reset")
                .document,
            other.document
        );
        let back = other.document.revert(&other.inverse).expect("return");
        assert_eq!(back.document, changed.document);
        let undo = back
            .document
            .revert(&local.inverse)
            .expect("cancel override");
        assert_eq!(
            text(&undo.document),
            ("Reload".into(), "#BEEEEE".into(), 18., 850.)
        );
        let detached = edit(
            &undo.document,
            json!([{"op":"detach_instance","id":"copy"},{"op":"delete","id":"primary"}]),
        );
        assert_eq!(text(&detached.document), text(&undo.document));
        assert_eq!(
            detached
                .document
                .revert(&detached.inverse)
                .expect("undo detach")
                .document,
            undo.document
        );
    }

    #[test]
    fn dangling_instances_and_self_references_do_not_enter_a_document() {
        let doc = example();
        for change in [
            json!({"op":"delete","id":"primary"}),
            json!({"op":"set","id":"copy","fields":{"component":{"type":"instance","source":"copy"}}}),
            json!({"op":"set","id":"primary","fields":{"component":{"type":"instance","source":"copy"}}}),
            json!({"op":"instantiate","component":"component1","id":"recursive","parent":"primary","x":0,"y":0}),
        ] {
            let op = serde_json::from_value::<Operation>(change).expect("operation");
            assert!(doc.apply(&[op]).is_err());
        }
        doc.validate().expect("original intact");
    }
}
