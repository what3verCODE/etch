//! Main components, references to their layers, and per-property overrides.

mod item;
mod layout;
mod publish;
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub property_order: Vec<String>,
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
    LayoutPadding,
    LayoutGap,
    LayoutAlignItems,
    LayoutJustifyItems,
    LayoutJustifyContent,
    LayoutAlignContent,
    LayoutFlexDirection,
    LayoutWrap,
    LayoutGridDirection,
    LayoutGridColumns,
    LayoutGridRows,
    LayoutGridCells,
    Item,
    ItemWidth,
    ItemHeight,
    ItemMargin,
    ItemAlign,
    ItemAbsolute,
    ItemZIndex,
    ItemMinWidth,
    ItemMaxWidth,
    ItemMinHeight,
    ItemMaxHeight,
    ItemCell,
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

    /// При замене вложенного экземпляра на его положение влияет и исходный слот.
    pub(crate) fn references(&self) -> impl Iterator<Item = &str> {
        let slot = match self {
            Self::Instance { swap_slot, .. } => swap_slot.as_deref(),
            _ => None,
        };
        self.source().into_iter().chain(slot)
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
    /// При чтении и передаче конкретного параметра учитываем прежние общие отметки.
    #[must_use]
    pub fn marked(self, overrides: &BTreeSet<Self>) -> bool {
        overrides.contains(&self)
            // В Penpot файл, кадр и другие заливки входят в одну группу переопределений.
            || (self == Self::Image && overrides.contains(&Self::Fill))
            || (self == Self::Fill && overrides.contains(&Self::Image))
            || (self.item_part() && overrides.contains(&Self::Item))
            || (self.layout_part() && overrides.contains(&Self::Layout))
    }

    /// Совокупное значение принадлежит ближайшему слою, у которого есть хотя бы одна локальная часть.
    fn local(self, overrides: &BTreeSet<Self>) -> bool {
        self.marked(overrides)
            || (self == Self::Item && overrides.iter().any(|a| a.item_part()))
            || (self == Self::Layout && overrides.iter().any(|a| a.layout_part()))
    }

    #[must_use]
    pub const fn for_slot(slot: Slot) -> Self {
        match slot {
            Slot::Fill => Self::Fill,
            Slot::StrokeColor
            | Slot::StrokeWidth
            | Slot::StrokeWidthTop
            | Slot::StrokeWidthRight
            | Slot::StrokeWidthBottom
            | Slot::StrokeWidthLeft => Self::Stroke,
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
            Slot::PaddingTop | Slot::PaddingRight | Slot::PaddingBottom | Slot::PaddingLeft => {
                Self::LayoutPadding
            }
            Slot::ColumnGap | Slot::RowGap => Self::LayoutGap,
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
        let visible = result.mains.keys().cloned().collect::<HashSet<_>>();
        for entry in document.deleted_components.values() {
            result.add_mains(std::slice::from_ref(&entry.layer), 0)?;
        }
        let mut owners = HashMap::new();
        for (id, root) in &result.mains {
            members(root, id, &mut result.sources, &mut |key, owner| {
                owners.insert(key, owner);
            });
        }
        let mut dependencies = HashMap::<&str, HashSet<&str>>::new();
        for (id, layer) in &result.sources {
            for target in layer.component.references() {
                let owner = owners
                    .get(target)
                    .ok_or_else(|| format!("missing component layer {target}"))?;
                dependencies
                    .entry(owners[id.as_str()])
                    .or_default()
                    .insert(owner);
            }
        }
        let mut visited = HashSet::new();
        for id in result.mains.keys() {
            check_cycles(id, &dependencies, &mut visited, &mut Vec::new())?;
        }
        // Экземпляры продолжают читать источник, но вставлять новые копии из архива нельзя.
        result.mains.retain(|id, _| visible.contains(id));
        Ok(result)
    }

    /// При разворачивании и записи одного действия достаточно одного обхода оригиналов.
    pub(crate) fn for_edit<'a>(
        prepared: &'a mut Option<Self>,
        document: &Document,
    ) -> Result<&'a Self, String> {
        Ok(match prepared {
            Some(index) => index,
            empty @ None => empty.insert(Self::collect(document)?),
        })
    }

    /// Расширяет множество изменений через вложенные оригиналы до последнего уровня ссылок.
    pub(crate) fn include_dependents(&self, changed: &mut HashSet<String>) {
        if changed.is_empty() {
            return;
        }
        let mut users = HashMap::<&str, Vec<&str>>::new();
        for (id, layer) in &self.sources {
            for target in layer.component.references() {
                users.entry(target).or_default().push(id);
            }
        }
        let mut pending = Vec::new();
        for id in changed.iter() {
            if let Some(instances) = users.remove(id.as_str()) {
                pending.extend(instances);
            }
        }
        while let Some(id) = pending.pop() {
            if changed.insert(id.to_owned())
                && let Some(instances) = users.remove(id)
            {
                pending.extend(instances);
            }
        }
    }

    /// Восстанавливает поиск по неизменным оригиналам из последней успешной проверки.
    pub(crate) fn from_checked(mains: &[std::sync::Weak<Layer>]) -> Option<Self> {
        let mut result = Self::default();
        for previous in mains {
            let layer = previous.upgrade()?;
            let id = &layer.component.definition()?.id;
            members(&layer, id, &mut result.sources, &mut |_, _| {});
            result.mains.insert(id.clone(), layer);
        }
        Some(result)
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
                    || !definition.valid_order()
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
    pub fn source(&self, id: &str) -> Option<&Arc<Layer>> {
        self.sources.get(id)
    }

    /// Find a property's stored fallback before resolving any design tokens.
    #[must_use]
    pub fn origin<'a>(&'a self, raw: &'a Layer, attribute: Attribute) -> &'a Layer {
        let mut layer = raw;
        let slot_property = matches!(
            attribute,
            Attribute::X | Attribute::Y | Attribute::Item | Attribute::Click
        ) || attribute.item_part();
        while let Component::Instance {
            source,
            swap_slot,
            overrides,
        } = &layer.component
            && !attribute.local(overrides)
            && let Some(original) = self.source(if slot_property {
                swap_slot.as_ref().unwrap_or(source)
            } else {
                source
            })
        {
            if matches!(attribute, Attribute::X | Attribute::Y)
                && original.component.definition().is_some()
            {
                break;
            }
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
        if raw.kind.shape_type() != original.kind.shape_type() {
            return Err(format!("incompatible component link on {}", raw.id));
        }
        // Замена внутри экземпляра сохраняет внешнюю позицию, режимы размещения и действия слота.
        let placement = if let Some(slot) = swap_slot {
            let member = self
                .source(slot)
                .filter(|layer| {
                    self.definition_for(layer).is_some() && target.component.definition().is_some()
                })
                .ok_or_else(|| format!("invalid component slot {slot} for {}", raw.id))?;
            self.resolve(member, depth + 1)?
        } else {
            Arc::clone(&original)
        };
        let mut linked = Arc::clone(raw);
        inherit_values(&mut linked, &original, &placement, |attr| {
            !attr.marked(overrides)
        });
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
    owner_of: &mut impl FnMut(&'a str, &'a str),
) {
    let owner = layer
        .component
        .definition()
        .map_or(main, |definition| &definition.id);
    owner_of(&layer.id, owner);
    sources.insert(layer.id.clone(), Arc::clone(layer));
    for child in layer.children() {
        members(child, owner, sources, owner_of);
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

fn inherit_paint(layer: &mut Arc<Layer>, source: &Layer, follows: impl Fn(Attribute) -> bool) {
    if follows(Attribute::Fill)
        && (layer.fill_color_ref != source.fill_color_ref
            || layer.fill != source.fill
            || layer.export.hide_fill != source.export.hide_fill
            || layer.gradient != source.gradient
            || layer.primary_image() != source.primary_image()
            || layer.additional_fills != source.additional_fills
            || layer.fill_hit != source.fill_hit
            || layer.fill_opacity.to_bits() != source.fill_opacity.to_bits())
    {
        let next = Arc::make_mut(layer);
        next.fill_color_ref.clone_from(&source.fill_color_ref);
        next.fill.clone_from(&source.fill);
        next.gradient.clone_from(&source.gradient);
        if next.primary_image() != source.primary_image() {
            next.exchange_picture(&mut source.primary_image().map(crate::media::Image::copy_of));
        }
        next.additional_fills.clone_from(&source.additional_fills);
        next.fill_opacity = source.fill_opacity;
        next.fill_hit = source.fill_hit;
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

fn inherit_layout(
    layer: &mut Arc<Layer>,
    source: &Layer,
    placement: &Layer,
    follows: impl Fn(Attribute) -> bool + Copy,
) {
    if layer.layout != source.layout {
        let mut layout = layer.layout.clone();
        layout.take_groups(&source.layout, follows);
        if layout != layer.layout {
            Arc::make_mut(layer).layout = layout;
        }
    }
    if follows(Attribute::Grids) && layer.grids != source.grids {
        Arc::make_mut(layer).grids.clone_from(&source.grids);
    }
    if follows(Attribute::FixedScroll) && layer.scrolling != source.scrolling {
        Arc::make_mut(layer).scrolling = source.scrolling;
    }
    if layer.item != placement.item {
        let item = crate::layout::ItemLayout::from_groups(|attr| {
            if follows(attr) {
                placement.item
            } else {
                layer.item
            }
        });
        if layer.item != item {
            Arc::make_mut(layer).item = item;
        }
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

fn inherit_actions(layer: &mut Arc<Layer>, placement: &Layer) {
    if layer.interactions != placement.interactions {
        Arc::make_mut(layer)
            .interactions
            .clone_from(&placement.interactions);
    }
    if layer.click != placement.click {
        Arc::make_mut(layer).click.clone_from(&placement.click);
    }
    let anchored = |action: &crate::prototype::Click| {
        matches!(action,
        crate::prototype::Click::OpenOverlay { relative_to: Some(anchor), .. } if anchor == &placement.id)
    };
    if anchored(&layer.click) || layer.interactions.iter().any(|e| anchored(e.action())) {
        let id = layer.id.clone();
        for anchor in Arc::make_mut(layer).overlay_anchors_mut() {
            if anchor == &placement.id {
                anchor.clone_from(&id);
            }
        }
    }
}

fn inherit_values(
    layer: &mut Arc<Layer>,
    source: &Layer,
    placement: &Layer,
    follows: impl Fn(Attribute) -> bool + Copy,
) {
    let same_position = !matches!(placement.component, Component::Main(_));
    if follows(Attribute::Name) && layer.name != source.name {
        Arc::make_mut(layer).name.clone_from(&source.name);
    }
    inherit_paint(layer, source, follows);
    inherit_layout(layer, source, placement, follows);
    if follows(Attribute::Click) {
        inherit_actions(layer, placement);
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
        bounds.x = placement.bounds.x;
    }
    if same_position && follows(Attribute::Y) {
        bounds.y = placement.bounds.y;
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
    inherit_content(layer, source, follows);
}

fn inherit_content(layer: &mut Arc<Layer>, source: &Layer, follows: impl Fn(Attribute) -> bool) {
    let property = match &layer.kind {
        Kind::Text { .. } => Attribute::Text,
        Kind::Path { .. } => Attribute::Path,
        Kind::Image { .. }
        | Kind::Board { .. }
        | Kind::Group { .. }
        | Kind::Rectangle
        | Kind::Ellipse
        | Kind::SvgDefinitions { .. } => return,
    };
    if layer.kind == source.kind {
        return;
    }
    if property != Attribute::Text {
        if follows(property) {
            Arc::make_mut(layer).kind.clone_from(&source.kind);
        }
        return;
    }
    let mut next = if follows(Attribute::Typography) {
        source.kind.clone()
    } else {
        layer.kind.clone()
    };
    let content = if follows(Attribute::Text) {
        &source.kind
    } else {
        &layer.kind
    };
    let formatting = if follows(Attribute::Ranges) {
        &source.kind
    } else {
        &layer.kind
    };
    if let (
        Kind::Text {
            text,
            ranges,
            options,
            ..
        },
        Kind::Text { text: copy, .. },
        Kind::Text {
            text: original,
            ranges: styles,
            ..
        },
    ) = (&mut next, content, formatting)
    {
        options.paragraphs = options.paragraphs.remap(text, copy, None);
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
        self.fill_color_ref.is_some()
            || self.fill.is_some()
            || self.fill_opacity.is_some()
            || self.fill_hit.is_some()
            || self.gradient.is_some()
            || self.fill_image.is_some()
            || self.asset.is_some()
            || self.fit.is_some()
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

    /// Частичная правка отключает наследование всей группы свойств.
    pub(crate) const fn edits_inherited_group(&self, layer: &Layer) -> bool {
        self.edits_fill()
            || self.edits_stroke()
            || matches!(layer.kind, Kind::Text { .. })
                && (self.edits_typography() || self.width.is_some() || self.height.is_some())
    }

    /// Перед первой локальной правкой берём остальные значения группы из актуального оригинала.
    pub(crate) fn keep_inherited_groups(&mut self, raw: &Layer, components: &Components) {
        let preserve_tokens = self.bindings.is_none();
        if preserve_tokens {
            self.detach_edited_tokens(raw);
        }
        if self.edits_typography() {
            let original = components.origin(raw, Attribute::Typography);
            if original.id != raw.id {
                self.keep_typography(raw, original, preserve_tokens);
            }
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
                        .is_none_or(|s| s.same_paint(&original.stroke));
                    self.keep_binding(raw, original, Slot::StrokeColor, color);
                    let mut bindings = self.bindings.take().unwrap_or_else(|| raw.bindings.clone());
                    original.keep_stroke_widths(
                        self.stroke.as_ref().unwrap_or(&original.stroke),
                        &mut bindings,
                    );
                    if raw.bindings != bindings {
                        self.bindings = Some(bindings);
                    }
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

    /// Отдельная метрика отключает наследование всей типографики, но не текста и диапазонов.
    fn keep_typography(&mut self, raw: &Layer, source: &Layer, preserve_tokens: bool) {
        let Kind::Text {
            options,
            family,
            size,
            weight,
            tracking,
            line_height,
            ..
        } = &source.kind
        else {
            return;
        };
        if preserve_tokens {
            for (slot, keep) in [
                (Slot::Typography, !self.edits_metrics()),
                (Slot::FontFamily, self.family.is_none()),
                (Slot::FontSize, self.size.is_none()),
                (Slot::FontWeight, self.weight.is_none()),
                (Slot::Tracking, self.tracking.is_none()),
                (Slot::LineHeight, self.line_height.is_none()),
            ] {
                self.keep_binding(raw, source, slot, keep);
            }
        }
        self.text_options.get_or_insert_with(|| options.clone());
        self.family.get_or_insert_with(|| family.clone());
        self.size.get_or_insert(*size);
        self.weight.get_or_insert(*weight);
        self.line_height.get_or_insert(*line_height);
        self.tracking.get_or_insert(*tracking);
    }

    fn keep_fill(&mut self, raw: &Layer, source: &Layer) {
        let solid = self.fill.is_some();
        if self.fill_color_ref.is_none() && raw.fill_color_ref != source.fill_color_ref {
            self.fill_color_ref = Some(source.fill_color_ref.clone());
        }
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
        if self.fill_image.is_none() && raw.primary_image() != source.primary_image() {
            self.fill_image = Some(crate::media::ImageChange(
                source.primary_image().map(crate::media::Image::copy_of),
            ));
        }
        if self.additional_fills.is_none() && raw.additional_fills != source.additional_fills {
            self.additional_fills = Some(source.additional_fills.clone());
        }
        if raw.fill_hit != source.fill_hit {
            self.fill_hit.get_or_insert(source.fill_hit);
        }
        if raw.fill_opacity.to_bits() != source.fill_opacity.to_bits() {
            self.fill_opacity.get_or_insert(source.fill_opacity);
        }
        if raw.export.hide_fill != source.export.hide_fill {
            self.hide_fill_on_export
                .get_or_insert(source.export.hide_fill);
        }
    }

    pub(crate) fn mark_overrides(
        &mut self,
        layer: &Layer,
        placement: Option<crate::layout::ItemLayout>,
        layout_changes: &[Attribute],
    ) {
        let edits_fill = self.edits_fill();
        let edits_stroke = self.edits_stroke();
        let edits_typography = self.edits_typography();
        let Component::Instance { overrides, .. } = &layer.component else {
            return;
        };
        if self.component.is_some() || !self.overrides.is_empty() {
            return;
        }
        let mut mark = |property| {
            if !Attribute::marked(property, overrides) {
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
            (Attribute::Typography, edits_typography),
            (
                Attribute::Path,
                self.path.is_some() || self.vector.is_some(),
            ),
            (
                Attribute::Image,
                edits_fill
                    && (self.fill_image.is_some()
                        || layer.fill_images().next().is_some()
                        || self
                            .additional_fills
                            .as_ref()
                            .is_some_and(|paints| paints.iter().any(|fill| fill.image.is_some()))),
            ),
            (
                Attribute::Click,
                self.click.is_some() || self.interactions.is_some(),
            ),
            (Attribute::ConstraintsH, self.constraints_h.is_some()),
            (Attribute::ConstraintsV, self.constraints_v.is_some()),
            (Attribute::ProportionLock, self.proportion_lock.is_some()),
        ] {
            if changed {
                mark(attr);
            }
        }
        for &attr in layout_changes {
            mark(attr);
        }
        if let (Some(item), Some(placement)) = (self.item, placement) {
            for attr in item.changed_attributes(placement) {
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
            fill_color_ref: changed(&raw.fill_color_ref, &layer.fill_color_ref),
            gradient: changed(&raw.gradient, &layer.gradient),
            fill_image: (raw.primary_image() != layer.primary_image()).then(|| {
                crate::media::ImageChange(layer.primary_image().map(crate::media::Image::copy_of))
            }),
            additional_fills: changed(&raw.additional_fills, &layer.additional_fills),
            opacity: changed(&raw.opacity, &layer.opacity),
            fill_hit: changed(&raw.fill_hit, &layer.fill_hit),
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

pub(crate) fn expand<'a>(
    document: &'a Document,
    op: &Operation,
    prepared: &mut Option<Components>,
    instance: impl FnOnce(&str) -> Option<&'a Layer>,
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
            let library = Components::for_edit(prepared, document)?;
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
            let library = Components::for_edit(prepared, document)?;
            let root = instance(id).ok_or("missing instance")?;
            library.plan_swap(root, component, &mut out)?;
        }
        Operation::ResetOverrides { id } | Operation::DetachInstance { id } => {
            let library = Components::for_edit(prepared, document)?;
            let root = instance(id).ok_or("missing instance")?;
            reset(
                library,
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

    /// Изменение уже локального поля после обновления соседей не должно закреплять устаревшие значения при повторе.
    #[test]
    fn replaying_a_second_margin_edit_after_a_parent_resize_keeps_max_width_inherited() {
        let doc=edit(&example(),json!([
        {"op":"set","id":"primary","fields":{"item":{"width":"fill","max_width":148}}},
        {"op":"set","id":"copy","fields":{"item":{"width":"fill","max_width":148,"margin":{"left":8}}}},
        {"op":"set","id":"primary","fields":{"item":{"width":"fill","max_width":96}}}
    ])).document;
        let second = edit(
            &doc,
            json!([{"op":"set","id":"copy","fields":{"item":{"width":"fill","max_width":96,"margin":{"left":12}}}}]),
        );
        assert_eq!(
            doc.replay(&second.inverse).expect("replay"),
            second.document
        );
        let restored = second.document.revert(&second.inverse).expect("undo");
        assert_eq!(restored.document, doc);
        let width = edit(
            &second.document,
            json!([{"op":"set","id":"copy","fields":{"width":73}}]),
        );
        let scene = Scene::for_document(
            &width.document,
            width.document.page_for("copy").expect("page"),
        )
        .expect("scene");
        let item = scene.get("copy").expect("copy").layer.item;
        assert_eq!(item.width, crate::layout::Sizing::Fixed);
        assert_eq!(item.max_width, Some(96.));
        assert_eq!(item.margin.left, 12.);
        assert_eq!(
            width
                .document
                .revert(&width.inverse)
                .expect("undo")
                .document,
            second.document
        );
    }

    /// Повторное изменение отступа учитывает унаследованную высоту дорожки, даже если локальная запись устарела.
    #[test]
    fn a_second_grid_padding_edit_after_a_parent_resize_keeps_tracks_inherited() {
        use super::{Attribute, Component, Components};
        use crate::layout::Layout;
        let grid = |width, height, top| {
            json!({
              "type":"grid","columns":[{"type":"pixels","value":width}],"rows":[{"type":"pixels","value":height}],
              "settings":{"padding":{"top":top}}
            })
        };
        let doc = edit(
            &example(),
            json!([
               {"op":"set","id":"primary","fields":{"layout":grid(180,28,0)}},
               {"op":"set","id":"copy","fields":{"layout":grid(180,28,8)}},
               {"op":"set","id":"primary","fields":{"layout":grid(158,34,0)}}
            ]),
        )
        .document;
        let update = edit(
            &doc,
            json!([{"op":"set","id":"copy","fields":{"layout":grid(158,34,16)}}]),
        );
        assert_eq!(
            doc.replay(&update.inverse).expect("replay"),
            update.document
        );
        assert_eq!(
            update
                .document
                .revert(&update.inverse)
                .expect("undo")
                .document,
            doc
        );
        let final_doc = edit(
            &update.document,
            json!([{"op":"set","id":"primary","fields":{"layout":grid(112,48,4)}}]),
        )
        .document;
        let copy = final_doc.layer("copy").expect("copy");
        let Component::Instance { overrides, .. } = &copy.component else {
            panic!("instance")
        };
        assert_eq!(
            overrides,
            &std::collections::BTreeSet::from([Attribute::LayoutPadding])
        );
        let expected: Layout = serde_json::from_value(grid(112, 48, 16)).expect("grid");
        let library = Components::collect(&final_doc).expect("components");
        assert_eq!(library.layout(copy), expected);
        let scene = Scene::for_document(&final_doc, final_doc.page_for("copy").expect("page"))
            .expect("scene");
        assert_eq!(scene.get("copy").expect("copy").layer.layout, expected);
    }

    /// При перестройке исходной панели в сетку остаются локальные отступы копии, но не режим её прежнего потока.
    #[test]
    fn switching_the_main_from_flex_to_grid_keeps_the_copys_padding_when_published() {
        use crate::layout::Layout;
        let grid = json!({"type":"grid","columns":[{"type":"fraction","value":1}],"rows":[{"type":"fraction","value":1},{"type":"fraction","value":1}],"settings":{"gap":{"row":12}}});
        let changes = json!([
            {"op":"set","id":"primary","fields":{"layout":{"type":"flex","direction":"column"}}},
            {"op":"set","id":"copy","fields":{"layout":{"type":"flex","direction":"column","settings":{"padding":{"top":8}}}}},
            {"op":"set","id":"primary","fields":{"layout":{"type":"free"}}},
            {"op":"set","id":"primary","fields":{"layout":grid}}
        ]);
        let doc = edit(&example(), changes).document;
        let mut expected: Layout = serde_json::from_value(grid).expect("grid");
        expected.settings_mut().expect("settings").padding.top = 8.;
        let check = |doc: &Document| {
            let copy = doc.layer("copy").expect("copy");
            let scene =
                Scene::for_document(doc, doc.page_for("copy").expect("page")).expect("scene");
            assert_eq!(scene.get("copy").expect("board").layer.layout, expected);
            assert_eq!(
                super::Components::collect(doc)
                    .expect("components")
                    .layout(copy),
                expected
            );
        };
        check(&doc);
        let published = edit(&doc, json!([{"op":"update_component","id":"copy"}]));
        assert_eq!(
            published.document.layer("primary").expect("main").layout,
            expected
        );
        check(&published.document);
        assert_eq!(
            doc.replay(&published.inverse).expect("replay"),
            published.document
        );
        assert_eq!(
            published
                .document
                .revert(&published.inverse)
                .expect("undo")
                .document,
            doc
        );
    }

    /// Передача отступов из одной копии оставляет свежий интервал в оригинале и отступы соседней копии.
    #[test]
    fn promoting_a_wrappers_padding_preserves_the_gap_direction_and_wrap_of_the_main() {
        use crate::layout::{Direction, Layout};
        let mut base =
            json!({"type":"flex","direction":"column","settings":{"gap":{"column":12,"row":12}}});
        let padded = |source: &serde_json::Value, padding: f32| {
            let mut next = source.clone();
            next["settings"]["padding"] = json!({"top":padding});
            next
        };
        let changes = json!([
            {"op":"set","id":"primary","fields":{"layout":base}},
            {"op":"instantiate","component":"component1","id":"peer","parent":"posters","x":104,"y":96},
            {"op":"set","id":"copy","fields":{"layout":padded(&base,8.)}},
            {"op":"set","id":"peer","fields":{"layout":padded(&base,4.)}}
        ]);
        let doc = edit(&example(), changes).document;
        base["settings"]["gap"]["row"] = json!(24);
        base["direction"] = json!("column_reverse");
        base["wrap"] = json!(true);
        let doc = edit(
            &doc,
            json!([{"op":"set","id":"primary","fields":{"layout":padded(&base,16.)}}]),
        )
        .document;
        let check = |doc: &Document, expected: f32| {
            let scene =
                Scene::for_document(doc, doc.page_for("copy").expect("page")).expect("scene");
            let components = super::Components::collect(doc).expect("components");
            for (id, top) in [("copy", 8.), ("peer", 4.)] {
                let layout = &scene.get(id).expect("button").layer.layout;
                assert_eq!(components.layout(doc.layer(id).expect("raw")), *layout);
                let Layout::Flex {
                    settings,
                    direction,
                    wrap,
                } = layout
                else {
                    panic!("flex")
                };
                assert_eq!(settings.gap.row, 24.);
                assert_eq!(settings.padding.top, top);
                assert_eq!(*direction, Direction::ColumnReverse);
                assert!(*wrap);
            }
            let parent = doc
                .layer("primary")
                .expect("main")
                .layout
                .settings()
                .expect("settings");
            assert_eq!(parent.padding.top, expected);
            assert_eq!(parent.gap.row, 24.);
        };
        check(&doc, 16.);
        let updated = edit(&doc, json!([{"op":"update_component","id":"copy"}]));
        check(&updated.document, 8.);
        assert_eq!(
            doc.replay(&updated.inverse).expect("replay"),
            updated.document
        );
        let undo = updated.document.revert(&updated.inverse).expect("undo");
        assert_eq!(undo.document, doc);
        check(&undo.document, 16.);
    }

    /// Внешняя правка меняет только одну часть раскладки и не создаёт лишних отметок при повторе.
    #[test]
    fn each_layout_container_field_has_its_own_override_and_origin() {
        use super::{Attribute, Component, Components};
        let frac = json!({"type":"fraction","value":1});
        let flex = json!({"type":"flex"});
        let grid = json!({"type":"grid","columns":[frac,frac],"rows":[frac]});
        for (attr, layout, field, value) in [
            (
                Attribute::LayoutPadding,
                &flex,
                "padding",
                json!({"right":12}),
            ),
            (Attribute::LayoutGap, &flex, "gap", json!({"column":16})),
            (Attribute::LayoutAlignItems, &flex, "align", json!("end")),
            (
                Attribute::LayoutJustifyItems,
                &grid,
                "justify_items",
                json!("center"),
            ),
            (
                Attribute::LayoutJustifyContent,
                &flex,
                "justify",
                json!("center"),
            ),
            (Attribute::LayoutAlignContent, &flex, "lines", json!("end")),
            (
                Attribute::LayoutFlexDirection,
                &flex,
                "direction",
                json!("column"),
            ),
            (Attribute::LayoutWrap, &flex, "wrap", json!(true)),
            (
                Attribute::LayoutGridDirection,
                &grid,
                "direction",
                json!("column"),
            ),
            (
                Attribute::LayoutGridColumns,
                &grid,
                "columns",
                json!([frac,{"type":"pixels","value":40}]),
            ),
            (
                Attribute::LayoutGridRows,
                &grid,
                "rows",
                json!([{"type":"pixels","value":24}]),
            ),
            (
                Attribute::LayoutGridCells,
                &grid,
                "cells",
                json!([{"cell":{"row":1,"column":1},"position":"manual"}]),
            ),
        ] {
            let doc = edit(
                &example(),
                json!([{"op":"set","id":"primary","fields":{"layout":layout}}]),
            )
            .document;
            let mut next = layout.clone();
            if matches!(
                field,
                "padding" | "gap" | "align" | "justify_items" | "justify" | "lines"
            ) {
                next["settings"] = json!({field:value});
            } else {
                next[field] = value;
            }
            let update = edit(
                &doc,
                json!([{"op":"set","id":"copy","fields":{"layout":next}}]),
            );
            let reopened: Document =
                serde_json::from_value(json!(update.document)).expect("reopen");
            let current = reopened.layer("copy").expect("copy");
            let Component::Instance { overrides, .. } = &current.component else {
                panic!("instance")
            };
            assert_eq!(overrides, &std::collections::BTreeSet::from([attr]));
            let components = Components::collect(&reopened).expect("components");
            assert_eq!(components.origin(current, attr).id, "copy");
            assert_eq!(components.origin(current, Attribute::Layout).id, "copy");
            assert_eq!(components.origin(current, Attribute::Item).id, "primary");
            assert_eq!(components.layout(current), current.layout);
            let scene = Scene::for_document(&reopened, reopened.page_for("copy").expect("page"))
                .expect("scene");
            assert_eq!(
                scene.get("copy").expect("board").layer.layout,
                current.layout
            );
            assert_eq!(doc.replay(&update.inverse).expect("replay"), reopened);
            assert_eq!(
                reopened.revert(&update.inverse).expect("undo").document,
                doc
            );
        }
    }

    /// Передача отступа оригиналу не должна перезаписывать его более свежие ограничения и отступ соседа.
    #[test]
    fn promoting_a_local_margin_retains_later_size_edits_and_another_copys_margin() {
        let doc=edit(&example(),json!([
        {"op":"instantiate","component":"component1","id":"peer","parent":"posters","x":104,"y":96},
        {"op":"instantiate","component":"component1","id":"local","parent":"posters","x":304,"y":96},
        {"op":"set","id":"primary","fields":{"item":{"width":"fill","max_width":148,"margin":{"left":4}}}},
        {"op":"set","id":"copy","fields":{"item":{"width":"fill","max_width":148,"margin":{"left":8}}}},
        {"op":"set","id":"local","fields":{"item":{"width":"fill","max_width":148,"margin":{"left":16}}}},
        {"op":"set","id":"primary","fields":{"item":{"width":"fill","max_width":96,"margin":{"left":12},"z_index":7}}}
    ])).document;
        let check = |doc: &Document, expected: f32| {
            let view =
                Scene::for_document(doc, doc.page_for("copy").expect("page")).expect("scene");
            let components = super::Components::collect(doc).expect("components");
            for (id, left) in [("copy", 8.), ("local", 16.), ("peer", expected)] {
                let item = view.get(id).expect("button").layer.item;
                assert_eq!(item.width, crate::layout::Sizing::Fill);
                assert_eq!(item.max_width, Some(96.));
                assert_eq!(item.margin.left, left);
                assert_eq!(item.z_index, Some(7));
                assert_eq!(components.item(doc.layer(id).expect("raw")), item);
            }
            assert_eq!(
                doc.layer("primary").expect("main").item.margin.left,
                expected
            );
        };
        check(&doc, 12.);
        let updated = edit(&doc, json!([{"op":"update_component","id":"copy"}]));
        check(&updated.document, 8.);
        let original = updated.document.revert(&updated.inverse).expect("undo");
        assert_eq!(original.document, doc);
        check(&original.document, 12.);
        let restored = original.document.replay(&updated.inverse).expect("replay");
        assert_eq!(restored, updated.document);
    }

    /// Каждая отметка хранится в архиве отдельно и возвращается к общему оригиналу после отмены.
    #[test]
    fn each_layout_item_change_marks_only_its_own_override_and_replays() {
        use super::{Attribute, Component, Components};
        let doc = example();
        for (attr, fields) in [
            (Attribute::ItemWidth, json!({"width":"fill"})),
            (Attribute::ItemHeight, json!({"height":"fill"})),
            (Attribute::ItemMargin, json!({"margin":{"left":9}})),
            (Attribute::ItemAlign, json!({"align":"center"})),
            (Attribute::ItemAbsolute, json!({"absolute":true})),
            (Attribute::ItemZIndex, json!({"z_index":4})),
            (Attribute::ItemMinWidth, json!({"min_width":12})),
            (Attribute::ItemMaxWidth, json!({"max_width":92})),
            (Attribute::ItemMinHeight, json!({"min_height":18})),
            (Attribute::ItemMaxHeight, json!({"max_height":36})),
            (Attribute::ItemCell, json!({"cell":{"row":2,"column":3}})),
            (Attribute::ItemCell, json!({"justify":"end"})),
        ] {
            let changed = edit(
                &doc,
                json!([{"op":"set","id":"copy","fields":{"item":fields}}]),
            );
            let reopened: Document =
                serde_json::from_value(json!(changed.document)).expect("reopen");
            let copy = reopened.layer("copy").expect("copy");
            let Component::Instance { overrides, .. } = &copy.component else {
                panic!("instance")
            };
            assert_eq!(overrides, &std::collections::BTreeSet::from([attr]));
            let components = Components::collect(&reopened).expect("components");
            assert_eq!(components.origin(copy, attr).id, "copy");
            assert_eq!(components.origin(copy, Attribute::Item).id, "copy");
            assert_eq!(components.origin(copy, Attribute::Layout).id, "primary");
            assert_eq!(components.item(copy), copy.item);
            assert_eq!(doc.replay(&changed.inverse).expect("replay"), reopened);
            assert_eq!(
                reopened.revert(&changed.inverse).expect("undo").document,
                doc
            );
        }
    }

    /// Единая отметка Item из старой версии должна оставлять локальными все параметры размещения.
    #[test]
    fn legacy_item_overrides_keep_the_whole_item_local_until_reset() {
        let mut doc = example();
        let raw = doc
            .pages
            .iter_mut()
            .flat_map(|p| &mut p.layers)
            .find(|l| l.id == "copy")
            .expect("copy");
        let layer = std::sync::Arc::make_mut(raw);
        let super::Component::Instance { overrides, .. } = &mut layer.component else {
            panic!("instance")
        };
        overrides.insert(super::Attribute::Item);
        let doc: Document = serde_json::from_value(json!(doc)).expect("saved");
        let source=edit(&doc,json!([{"op":"set","id":"primary","fields":{"item":{"width":"fill","height":"fill","max_width":120,"margin":{"left":14},"z_index":4}}}])).document;
        let components = super::Components::collect(&source).expect("components");
        let copy = source.layer("copy").expect("copy");
        let scene =
            Scene::for_document(&source, source.page_for("copy").expect("page")).expect("scene");
        assert_eq!(scene.get("copy").expect("copy").layer.item, copy.item);
        assert_eq!(
            components.origin(copy, super::Attribute::ItemMargin).id,
            "copy"
        );
        assert_eq!(
            components.origin(copy, super::Attribute::ItemMaxWidth).id,
            "copy"
        );
        let reset = edit(&source, json!([{"op":"reset_overrides","id":"copy"}]));
        let scene = Scene::for_document(
            &reset.document,
            reset.document.page_for("copy").expect("page"),
        )
        .expect("scene");
        assert_eq!(
            scene.get("copy").expect("copy").layer.item,
            source.layer("primary").expect("main").item
        );
        assert_eq!(
            reset
                .document
                .revert(&reset.inverse)
                .expect("undo")
                .document,
            source
        );
    }

    /// Меняем оригинал одной командой, не затрагивая положение карточек и личные подписи.
    #[test]
    fn updating_a_component_preserves_its_position_and_other_local_captions() {
        let doc = edit(&example(),json!([
            {"op":"instantiate","component":"component1","id":"peer","parent":"posters","x":104,"y":96},
            {"op":"instantiate","component":"component1","id":"local","parent":"posters","x":304,"y":96}
        ])).document;
        let label = |id: &str| doc.layer(id).expect("instance").children()[0].id.clone();
        let before = edit(
            &doc,
            json!([
                {"op":"set","id":"copy","fields":{"name":"Delivery","fill":"#313FA9","x":512}},
                {"op":"set","id":label("copy"),"fields":{"text":"Ship"}},
                {"op":"set","id":label("local"),"fields":{"text":"Local"}}
            ]),
        )
        .document;
        let after = edit(&before, json!([{"op":"update_component","id":"copy"}]));
        let origin = after.document.layer("primary").expect("main");
        assert_eq!(
            origin.bounds,
            doc.layer("primary").expect("previous").bounds
        );
        let scene = Scene::for_document(
            &after.document,
            after.document.page_for("peer").expect("page"),
        )
        .expect("scene");
        for (id, x, text) in [
            ("copy", 512., "Ship"),
            ("peer", 104., "Ship"),
            ("local", 304., "Local"),
        ] {
            let layer = &scene.get(id).expect("instance").layer;
            assert_eq!(layer.name, "Delivery");
            assert_eq!(layer.bounds.x, x);
            assert_eq!(layer.fill, origin.fill);
            assert!(
                matches!(&scene.get(&label(id)).expect("caption").layer.kind,Kind::Text{text:value,..} if value==text)
            );
        }
        assert_eq!(origin.fill, before.layer("copy").expect("copy").fill);
        assert!(
            matches!(&after.document.layer(&label("copy")).expect("copy").component,super::Component::Instance{overrides,..} if overrides.is_empty())
        );
        let undone = after.document.revert(&after.inverse).expect("undo");
        assert_eq!(undone.document, before);
        assert_eq!(
            undone
                .document
                .revert(&undone.inverse)
                .expect("redo")
                .document,
            after.document
        );
    }

    /// Передача ширины из копии не должна отключать растягивание карточки в родительском Flex.
    #[test]
    fn updating_only_the_stored_width_preserves_the_main_components_fill_sizing() {
        let before = edit(
            &example(),
            json!([
                {"op":"set","id":"primary","fields":{"item":{"width":"fill"}}},
                {"op":"set","id":"copy","fields":{"width":144,"item":{"width":"fill"}}}
            ]),
        )
        .document;
        let update = edit(&before, json!([{"op":"update_component","id":"copy"}]));
        let main = update.document.layer("primary").expect("main");
        assert_eq!(main.bounds.width, 144.);
        assert_eq!(main.item.width, crate::layout::Sizing::Fill);
        assert_eq!(
            update
                .document
                .revert(&update.inverse)
                .expect("undo")
                .document,
            before
        );
    }

    /// Меняем вложенную кнопку как в команде обновления основного компонента в Penpot.
    #[test]
    fn updating_a_card_adopts_the_swapped_button_and_reconnects_the_selected_copy() {
        let doc=edit(&nested_example(),json!([
            {"op":"insert","parent":"sample","layer":{"id":"alternate","name":"Alternate","fill":"#F9FAFB",
             "component":{"type":"main","id":"other-button"},"kind":{"type":"board","children":[
                {"id":"alternate-caption","name":"Caption","fill":"#222222","kind":{"type":"text","text":"More","size":16},
                 "bounds":{"x":12,"y":8,"width":72,"height":24}},
                {"id":"badge","name":"Badge","fill":"#FFDD00","kind":{"type":"rectangle"},"bounds":{"x":92,"y":8,"width":12,"height":12}}
             ]},"bounds":{"x":200,"y":580,"width":124,"height":40}}},
            {"op":"instantiate","component":"component2","id":"peer","parent":"posters","x":280,"y":120}
        ])).document;
        let slot = &doc.layer("card").expect("card").children()[1];
        let peer = &doc.layer("peer").expect("peer").children()[1];
        let original = &doc.layer("button").expect("slot").children()[0];
        let before = edit(
            &doc,
            json!([
                {"op":"set","id":peer.children()[0].id,"fields":{"text":"Local"}},
                {"op":"set","id":slot.children()[0].id,"fields":{"text":"Ship"}},
                {"op":"swap_component","id":slot.id,"component":"other-button"}
            ]),
        )
        .document;
        let selected = before.layer(&slot.id).expect("replacement");
        let applied = edit(&before, json!([{"op":"update_component","id":"card"}]));
        let result = &applied.document;
        let main = result.layer("button").expect("updated original");
        assert_eq!(main.component.source(), Some("alternate"));
        assert_eq!(main.children().len(), 2);
        assert_eq!(main.children()[0].id, original.id);
        let scene =
            Scene::for_document(result, result.page_for("card").expect("page")).expect("scene");
        for (id, text) in [(&slot.id, "Ship"), (&peer.id, "Local")] {
            let button = result.layer(id).expect("copy");
            assert_eq!(button.component.source(), Some("button"));
            assert_eq!(button.children().len(), 2);
            for (child, target) in button.children().iter().zip(main.children()) {
                assert_eq!(child.component.source(), Some(target.id.as_str()));
            }
            assert!(
                matches!(&scene.get(&button.children()[0].id).expect("caption").layer.kind,Kind::Text{text:t,..} if t==text)
            );
            assert_eq!(scene.get(id).expect("button").layer.bounds.width, 124.);
        }
        assert_eq!(
            result.layer(&slot.id).expect("selected").children()[1].id,
            selected.children()[1].id
        );
        assert_eq!(result.layer("primary"), doc.layer("primary"));
        assert_eq!(result.layer("alternate"), doc.layer("alternate"));
        let back = result.revert(&applied.inverse).expect("undo");
        assert_eq!(back.document.pages, before.pages);
        let replay = back.document.revert(&back.inverse).expect("redo");
        assert_eq!(replay.document, *result);
    }

    /// Передаём текст и типографику вложенному слоту, сохраняя исходную кнопку.
    #[test]
    fn updating_a_nested_slot_moves_text_and_typography_to_the_card_only() {
        use super::{Attribute, Component};
        let doc = nested_example();
        let slot = &doc.layer("button").expect("slot").children()[0];
        let caption = &doc.layer("card").expect("card").children()[1].children()[0];
        let before = edit(
            &doc,
            json!([
                {"op":"set","id":"card","fields":{"width":201}},
                {"op":"set","id":caption.id,"fields":{"text":"Ship","size":21}}
            ]),
        )
        .document;
        let change = edit(&before, json!([{"op":"update_component","id":"card"}]));
        let after = change.document;
        assert_eq!(after.layer("caption"), doc.layer("caption"));
        assert_eq!(after.layer("secondary").expect("main").bounds.width, 201.);
        let updated = after.layer(&slot.id).expect("slot text");
        assert!(matches!(&updated.kind,Kind::Text{text,..} if text=="Ship"));
        assert!(
            matches!(&updated.component,Component::Instance{overrides,..} if overrides.iter().copied().eq([Attribute::Text,Attribute::Typography]))
        );
        let resized = edit(
            &after,
            json!([{"op":"set","id":"caption","fields":{"size":18}}]),
        )
        .document;
        let size = |id: &str| {
            let scene =
                Scene::for_document(&resized, resized.page_for(id).expect("page")).expect("scene");
            let Kind::Text { size, text, .. } = &scene.get(id).expect("slot").layer.kind else {
                panic!("text")
            };
            assert_eq!(text, "Ship");
            *size
        };
        assert_eq!(size(&slot.id), 21.);
        assert_eq!(size(&caption.id), 21.);
        assert_eq!(
            after.revert(&change.inverse).expect("undo").document,
            before
        );
    }

    #[test]
    fn side_tokens_survive_an_instance_override_a_theme_switch_and_joining_the_sides() {
        use crate::tokens::{Slot, Token};
        let mut doc = example();
        for (set, offset) in std::sync::Arc::make_mut(&mut doc.tokens)
            .sets
            .iter_mut()
            .zip([0., 10.])
        {
            for (name, width) in [("t", 3.), ("r", 4.), ("b", 5.), ("l", 6.)] {
                set.tokens.insert(
                    name.into(),
                    Token::Number {
                        value: width + offset,
                    },
                );
            }
        }
        let bound=edit(&doc,json!([{"op":"set","id":"primary","fields":{
            "stroke":{"width":1,"sides":{"right":2,"bottom":2,"left":1},"color":"#000000"},
            "bindings":{"stroke_color":"Акцент","stroke_width_top":"t","stroke_width_right":"r","stroke_width_bottom":"b","stroke_width_left":"l"}
        }}])).document;
        let widths = |doc: &Document| {
            let scene =
                Scene::for_document(doc, doc.page_for("copy").expect("page")).expect("scene");
            scene.get("copy").expect("instance").layer.stroke.widths()
        };
        assert_eq!(widths(&bound), [3., 4., 5., 6.]);
        let overridden = edit(
            &bound,
            json!([{"op":"set","id":"copy","fields":{
                "stroke":{"width":1,"sides":{"right":2,"bottom":19,"left":1},"color":"#000000"}
            }}]),
        );
        assert_eq!(widths(&overridden.document), [3., 4., 19., 6.]);
        let copy = overridden.document.layer("copy").expect("copy");
        assert_eq!(copy.bindings.len(), 4);
        assert!(copy.bindings.contains_key(&Slot::StrokeColor));
        assert!(!copy.bindings.contains_key(&Slot::StrokeWidthBottom));
        assert_eq!(
            overridden
                .document
                .revert(&overridden.inverse)
                .expect("undo")
                .document,
            bound
        );
        let switched = edit(
            &overridden.document,
            json!([{"op":"set_theme","name":"Коралл"}]),
        )
        .document;
        assert_eq!(widths(&switched), [13., 14., 19., 16.]);
        let joined = edit(
            &switched,
            json!([{"op":"set","id":"copy","fields":{"stroke":{"width":1,"color":"#000000"}}}]),
        );
        let copy = joined.document.layer("copy").expect("joined");
        assert_eq!(widths(&joined.document), [13.; 4]);
        assert_eq!(copy.bindings[&Slot::StrokeWidth].name(), "t");
        assert_eq!(copy.bindings.len(), 2);
        let reset = edit(
            &joined.document,
            json!([{"op":"reset_overrides","id":"copy"}]),
        );
        assert_eq!(widths(&reset.document), [13., 14., 15., 16.]);
        assert_eq!(
            joined
                .document
                .revert(&joined.inverse)
                .expect("undo")
                .document,
            switched
        );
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
        assert!(apply("price1", json!([{"glyphs":true,"width":2}])).is_ok());
        assert!(apply("a", json!([{"glyphs":true,"width":2}])).is_err());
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

    /// Отмена замены карточки возвращает подпись и добавленное вручную содержимое вложенной кнопки.
    #[test]
    fn undoing_a_card_swap_recovers_local_content_inside_a_removed_button() {
        let doc = nested_example();
        let card = doc.layer("card").expect("outer instance");
        let title = &card.children()[0].id;
        let button = &card.children()[1];
        let caption = &button.children()[0].id;
        let local=edit(&doc,json!([
            {"op":"set","id":title,"fields":{"text":"Название"}},
            {"op":"set","id":caption,"fields":{"text":"Купить"}},
            {"op":"insert","parent":button.id,"layer":{"id":"local","name":"Badge","kind":{"type":"rectangle"},
             "bounds":{"x":4,"y":8,"width":12,"height":12},"fill":"#018879"}}
        ])).document;
        let ids = [caption.as_str(), "local"];
        let changed = edit(
            &local,
            json!([{"op":"swap_component","id":"card","component":"component1"}]),
        );
        assert!(ids.iter().all(|id| changed.document.layer(id).is_none()));
        assert!(
            matches!(&changed.document.layer(title).expect("retained title").kind,Kind::Text{text,..} if text=="Название")
        );
        assert_eq!(
            local.replay(&changed.inverse).expect("replay"),
            changed.document
        );
        let back = changed.document.revert(&changed.inverse).expect("undo");
        assert_eq!(back.document.layer("card"), local.layer("card"));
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

    /// Меняем оригинал после вставки карточки, чтобы в её копии остались старые значения.
    #[test]
    fn changing_an_inherited_image_keeps_the_current_source_or_crop_through_undo() {
        use crate::media::{Fit, Raster};
        let image = |width| {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(width, 4)
                .write_to(&mut png, image::ImageFormat::Png)
                .expect("encode");
            Raster::from_bytes(png.get_ref()).expect("image")
        };
        let doc = edit(
            &nested_example(),
            json!([
                {"op":"add_image","id":"first","image":image(8)},
                {"op":"add_image","id":"second","image":image(12)},
                {"op":"insert","parent":"primary","layer":{"id":"picture","name":"Photo","kind":{"type":"image","asset":"first"},
                "bounds":{"x":2,"y":2,"width":20,"height":20},"fill":"#FFFFFF"}}
            ]),
        ).document;
        let photo = &doc.layer("card").expect("card").children()[1].children()[1].id;
        let sibling = &doc.layer("copy").expect("copy").children()[1].id;
        let crop = json!({"crop":{"x":0.1,"y":0.2,"width":0.7,"height":0.6}});
        let fit: Fit = serde_json::from_value(crop.clone()).expect("crop");
        let current = edit(
            &doc,
            json!([
                {"op":"set","id":"picture","fields":{"asset":"second","fit":crop}}
            ]),
        )
        .document;
        let check = |document: &Document, id: &str, asset: &str, fit| {
            let scene = Scene::for_document(document, &document.pages[0]).expect("scene");
            let item = scene.get(id).expect("photo");
            assert_eq!(
                item.layer.kind,
                Kind::Image {
                    asset: asset.into(),
                    fit
                }
            );
        };
        check(&current, photo, "second", fit);
        for (fields, asset, placement) in [
            (json!({"fit":"contain"}), "second", Fit::Contain),
            (json!({"asset":"first"}), "first", fit),
        ] {
            let changed = edit(&current, json!([{"op":"set","id":photo,"fields":fields}]));
            check(&changed.document, photo, asset, placement);
            check(&changed.document, sibling, "second", fit);
            assert_eq!(
                current.replay(&changed.inverse).expect("replay"),
                changed.document
            );
            let restored = changed.document.revert(&changed.inverse).expect("undo");
            assert_eq!(restored.document, current);
            assert_eq!(
                restored
                    .document
                    .revert(&restored.inverse)
                    .expect("redo")
                    .document,
                changed.document
            );
        }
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

    /// Дубликат вложенной замены сохраняет свой слот и может сбрасываться независимо.
    #[test]
    fn copied_instances_keep_their_nested_swaps_and_reset_separately() {
        let doc = edit(&example(),json!([
            {"op":"insert","parent":"sample","layer":{"id":"tools","name":"Toolbar","component":{"type":"main","id":"toolbar"},
              "kind":{"type":"board"},"bounds":{"x":200,"y":500,"width":200,"height":40},"fill":"#018879"}},
            {"op":"instantiate","component":"component1","id":"slot","parent":"tools","x":10,"y":0},
            {"op":"instantiate","component":"toolbar","id":"bar","parent":"posters","x":20,"y":32}
        ])).document;
        let original = &doc.layer("bar").expect("bar").children()[0];
        let change = edit(
            &doc,
            json!([
                {"op":"swap_component","id":original.id,"component":"component2"},
                {"op":"duplicate_layers","page":"posters","copies":{"bar":"new-bar"},"dx":102},
                {"op":"set","id":"slot","fields":{"x":27}}
            ]),
        );
        let copy = change.document.layer("new-bar").expect("copy");
        assert_eq!(copy.bounds.x, 122.);
        let child = &copy.children()[0];
        assert_ne!(child.id, original.id);
        let scene =
            Scene::for_document(&change.document, &change.document.pages[0]).expect("instances");
        for id in [&original.id, &child.id] {
            let layer = &scene.get(id).expect("replacement").layer;
            assert_eq!(layer.component.source(), Some("secondary"));
            assert_eq!(layer.bounds.x, 27.);
        }
        let reset = edit(
            &change.document,
            json!([{"op":"reset_overrides","id":"new-bar"}]),
        );
        assert_eq!(
            reset
                .document
                .layer(&original.id)
                .expect("original")
                .component
                .source(),
            Some("secondary")
        );
        assert_eq!(
            reset
                .document
                .layer(&child.id)
                .expect("reset")
                .component
                .source(),
            Some("slot")
        );
        assert_eq!(
            reset
                .document
                .revert(&reset.inverse)
                .expect("undo reset")
                .document,
            change.document
        );
    }

    /// Вложенная кнопка берёт оформление выбранного варианта, а размещение и переход принадлежат слоту.
    #[test]
    fn swapping_a_nested_layout_button_keeps_its_fill_slot_until_locally_overridden() {
        use super::{Attribute, Components};
        let doc = edit(&example(),json!([
            {"op":"insert","parent":"sample","layer":{"id":"tools","name":"Toolbar","component":{"type":"main","id":"toolbar"},
                "kind":{"type":"board"},"bounds":{"x":200,"y":500,"width":320,"height":64},"fill":"#018879",
                "layout":{"type":"flex","direction":"column","settings":{"padding":{"left":16,"right":16}}}}},
            {"op":"instantiate","component":"component1","id":"swap-action","parent":"tools","x":0,"y":0},
            {"op":"set","id":"swap-action","fields":{"item":{"width":"fill","margin":{"left":8},"min_width":64,"z_index":3},
                "click":{"action":"back"}}},
            {"op":"instantiate","component":"toolbar","id":"bar","parent":"posters","x":20,"y":32}
        ])).document;
        let button = &doc.layer("bar").expect("toolbar").children()[0];
        let caption = &button.children()[0].id;
        let changed = edit(
            &doc,
            json!([
                {"op":"set","id":caption,"fields":{"text":"Готово"}},
                {"op":"swap_component","id":button.id,"component":"component2"}
            ]),
        );
        let scene = |doc: &Document| Scene::for_document(doc, &doc.pages[0]).expect("projection");
        let view = scene(&changed.document);
        let replaced = &view.get(&button.id).expect("button").layer;
        let slot = doc.layer("swap-action").expect("slot");
        assert_eq!(replaced.item, slot.item);
        assert_eq!(replaced.click, slot.click);
        assert_eq!(replaced.bounds.width, 280.);
        assert_eq!(replaced.fill, "#DADADA");
        assert!(
            matches!(&view.get(caption).expect("label").layer.kind, Kind::Text{text,..} if text=="Готово")
        );
        let origins = Components::collect(&changed.document).expect("components");
        assert_eq!(origins.origin(replaced, Attribute::Item).id, "swap-action");
        assert_eq!(origins.origin(replaced, Attribute::Click).id, "swap-action");
        assert_eq!(origins.origin(replaced, Attribute::Width).id, "secondary");
        let resized = edit(
            &changed.document,
            json!([
                {"op":"set","id":"bar","fields":{"width":240}},
                {"op":"set","id":"swap-action","fields":{"item":{"width":"fill","margin":{"left":12},"z_index":4}}}
            ]),
        );
        let view = scene(&resized.document);
        let current = &view.get(&button.id).expect("button").layer;
        assert_eq!(current.bounds.width, 196.);
        assert_eq!(current.item.z_index, Some(4));
        let local = edit(
            &resized.document,
            json!([
                {"op":"set","id":button.id,"fields":{"item":{"width":"fixed","z_index":11},"click":{"action":"none"}}}
            ]),
        );
        let view = scene(&local.document);
        let edited = &view.get(&button.id).expect("button").layer;
        assert_eq!(edited.bounds.width, 120.);
        assert_eq!(edited.item.z_index, Some(11));
        assert!(edited.click.is_none());
        let origins = Components::collect(&local.document).expect("components");
        assert_eq!(origins.origin(edited, Attribute::Item).id, button.id);
        let reset = edit(
            &local.document,
            json!([{"op":"reset_overrides","id":button.id}]),
        );
        let view = scene(&reset.document);
        let restored = &view.get(&button.id).expect("button").layer;
        assert_eq!(restored.bounds.width, 196.);
        assert_eq!(restored.click, slot.click);
        assert_eq!(restored.component.source(), Some("swap-action"));
        assert_eq!(
            changed
                .document
                .revert(&changed.inverse)
                .expect("undo")
                .document,
            doc
        );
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
