//! Child placement during an explicit resize in the parent's coordinate system.

use crate::{
    component::Components,
    document::{Bounds, Document, Kind, Layer},
    edit::{Operation, Properties},
    tokens::{Resolved, Slot},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Horizontal {
    /// Keep the left edge in a board, scale inside a group.
    #[default]
    Auto,
    Left,
    Right,
    LeftRight,
    Center,
    Scale,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Vertical {
    /// Keep the top edge in a board, scale inside a group.
    #[default]
    Auto,
    Top,
    Bottom,
    TopBottom,
    Center,
    Scale,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct Proportions {
    pub locked: bool,
}

enum Anchor {
    Start,
    End,
    Both,
    Center,
    Scale,
}

impl Anchor {
    fn place(self, start: f32, size: f32, old: f32, new: f32) -> (f32, f32) {
        let delta = new - old;
        if delta == 0. {
            return (start, size);
        }
        match self {
            Self::Start => (start, size),
            Self::End => (start + delta, size),
            Self::Both => (start, (size + delta).max(0.01)),
            Self::Center => (delta.mul_add(0.5, start), size),
            Self::Scale => {
                let ratio = new / old;
                (start * ratio, (size * ratio).max(0.01))
            }
        }
    }
}

impl Layer {
    /// Preview a resize on an already projected layer. Unchanged children remain shared.
    ///
    /// # Errors
    /// Returns an error when the requested size or a resulting layout is out of bounds.
    pub fn preview_resize(&self, width: f32, height: f32) -> Result<Self, String> {
        let mut preview = self.clone();
        let bounds = Bounds {
            width,
            height,
            ..self.bounds
        };
        preview.resize_in_layout(bounds, Some(&mut crate::text::Typesetter::default()))?;
        Ok(preview)
    }

    /// Resolve a child in local axes. Automatic flow layout owns all non-absolute children.
    #[must_use]
    pub fn within_resized_parent(&self, parent: &Self, after: Bounds) -> Bounds {
        self.placed(
            parent.bounds,
            after,
            matches!(parent.kind, Kind::Group { .. }),
            parent.layout.is_free(),
        )
    }

    fn placed(&self, before: Bounds, after: Bounds, group: bool, free: bool) -> Bounds {
        let old = self.bounds;
        if self.locked
            || (!free && !self.item.absolute)
            || (before.width.to_bits() == after.width.to_bits()
                && before.height.to_bits() == after.height.to_bits())
        {
            return old;
        }
        let horizontal = match self.constraints_h {
            Horizontal::Auto if group => Anchor::Scale,
            Horizontal::Auto | Horizontal::Left => Anchor::Start,
            Horizontal::Right => Anchor::End,
            Horizontal::LeftRight => Anchor::Both,
            Horizontal::Center => Anchor::Center,
            Horizontal::Scale => Anchor::Scale,
        };
        let vertical = match self.constraints_v {
            Vertical::Auto if group => Anchor::Scale,
            Vertical::Auto | Vertical::Top => Anchor::Start,
            Vertical::Bottom => Anchor::End,
            Vertical::TopBottom => Anchor::Both,
            Vertical::Center => Anchor::Center,
            Vertical::Scale => Anchor::Scale,
        };
        let extent = self.transform.extent(old);
        let (x, width) = horizontal.place(extent.x, extent.width, before.width, after.width);
        let (y, height) = vertical.place(extent.y, extent.height, before.height, after.height);
        let mut next = Bounds::new(x, y, width, height);
        if self.transform.rotation % 180. != 0. {
            next = self.resized_extent(extent, next);
        }
        if self.bindings.contains_key(&Slot::Width) {
            next.width = old.width;
        }
        if self.bindings.contains_key(&Slot::Height) {
            next.height = old.height;
        }
        next
    }

    /// Layout computes sizes on projected layers only. Rebase their anchors against
    /// the size already projected to avoid accumulating offsets across nested layouts.
    pub(crate) fn project_anchors(
        &mut self,
        after: Bounds,
        mut typesetter: Option<&mut crate::text::Typesetter>,
    ) -> Result<(), String> {
        if !after.valid() {
            return Err(format!("layout overflow on {}", self.id));
        }
        let before = std::mem::replace(&mut self.bounds, after);
        if before.width.to_bits() == after.width.to_bits()
            && before.height.to_bits() == after.height.to_bits()
        {
            return Ok(());
        }
        let group = matches!(self.kind, Kind::Group { .. });
        let free = self.layout.is_free();
        let (Kind::Board { children } | Kind::Group { children }) = &mut self.kind else {
            return Ok(());
        };
        for child in children {
            let next = child.placed(before, after, group, free);
            if next != child.bounds {
                Arc::make_mut(child).resize_in_layout(next, typesetter.as_deref_mut())?;
            }
        }
        Ok(())
    }

    pub(crate) fn resize_in_layout(
        &mut self,
        after: Bounds,
        mut typesetter: Option<&mut crate::text::Typesetter>,
    ) -> Result<(), String> {
        let before = self.bounds;
        self.project_anchors(after, typesetter.as_deref_mut())?;
        if !self.layout.is_free()
            && (before.width.to_bits() != after.width.to_bits()
                || before.height.to_bits() != after.height.to_bits())
        {
            crate::layout::arrange(self, typesetter)?;
        }
        Ok(())
    }

    fn resized_extent(&self, before: Bounds, after: Bounds) -> Bounds {
        let old = self.bounds;
        let sx = after.width / before.width;
        let sy = after.height / before.height;
        if (sx - 1.).abs() < f32::EPSILON && (sy - 1.).abs() < f32::EPSILON {
            return Bounds::new(
                old.x + (after.x - before.x),
                old.y + (after.y - before.y),
                old.width,
                old.height,
            );
        }
        // Keep the transformed center and the two side lengths. The model
        // represents rotation and reflection, but has no shear component.
        let (cos, sin) = self.transform.vector((1., 0.));
        let width = (old.width * (cos * sx).hypot(sin * sy)).max(0.01);
        let height = (old.height * (sin * sx).hypot(cos * sy)).max(0.01);
        let (cx, cy) = after.center();
        Bounds::new(
            width.mul_add(-0.5, cx),
            height.mul_add(-0.5, cy),
            width,
            height,
        )
    }
}

struct Resize<'a> {
    document: &'a Document,
    components: Option<Components>,
    tokens: Option<Resolved>,
    edits: Vec<Operation>,
}

impl Resize<'_> {
    fn effective(&mut self, raw: &Arc<Layer>) -> Result<Arc<Layer>, String> {
        if raw.component.source().is_some() && self.components.is_none() {
            self.components = Some(Components::collect(self.document)?);
        }
        let layer = match &self.components {
            Some(components) => components.inherit(raw)?,
            None => Arc::clone(raw),
        };
        if !layer.bindings.is_empty() && self.tokens.is_none() {
            self.tokens = Some(self.document.tokens.resolve()?);
        }
        match &self.tokens {
            Some(tokens) => tokens.apply(&layer),
            None => Ok(layer),
        }
    }

    fn children(&mut self, parent: &Layer, after: Bounds) -> Result<(), String> {
        if after.width.to_bits() == parent.bounds.width.to_bits()
            && after.height.to_bits() == parent.bounds.height.to_bits()
        {
            return Ok(());
        }
        for raw in parent.children() {
            let child = self.effective(raw)?;
            let previous = child.bounds;
            let next = child.within_resized_parent(parent, after);
            if previous == next {
                continue;
            }
            let changed =
                |before: f32, after: f32| (before.to_bits() != after.to_bits()).then_some(after);
            let fields = Properties {
                x: changed(previous.x, next.x),
                y: changed(previous.y, next.y),
                width: changed(previous.width, next.width),
                height: changed(previous.height, next.height),
                ..Properties::default()
            };
            self.edits.push(Operation::set(child.id.clone(), fields));
            self.children(&child, next)?;
        }
        Ok(())
    }
}

fn lock_ratio(before: Bounds, fields: &mut Properties) -> Result<(), String> {
    match (fields.width, fields.height) {
        (Some(width), None) => fields.height = Some(before.height * (width / before.width)),
        (None, Some(height)) => fields.width = Some(before.width * (height / before.height)),
        (Some(width), Some(height)) => {
            let expected = before.height * (width / before.width);
            if (expected - height).abs() > 1e-5 * height.max(expected) {
                return Err("width and height disagree with proportion_lock, change one dimension or unlock proportions".into());
            }
        }
        (None, None) => {}
    }
    Ok(())
}

// Only explicit user edits enter here. Generated child sets and history replay
// use the exact positions recorded by the first application.
pub(crate) fn expand(
    document: &Document,
    id: &str,
    fields: &Properties,
) -> Result<Vec<Operation>, String> {
    let mut resize = Resize {
        document,
        components: None,
        tokens: None,
        edits: Vec::new(),
    };
    let raw = document
        .shared_layer(id)
        .ok_or_else(|| format!("missing layer {id}"))?;
    let mut layer = resize.effective(raw)?;
    let mut fields = fields.clone();
    if fields.proportion_lock.unwrap_or(layer.proportions.locked) {
        lock_ratio(layer.bounds, &mut fields)?;
    }
    let after = Bounds {
        width: fields.width.unwrap_or(layer.bounds.width),
        height: fields.height.unwrap_or(layer.bounds.height),
        ..layer.bounds
    };
    if !after.valid() {
        return Err(format!("invalid dimensions for {id}"));
    }
    if let Some(layout) = &fields.layout {
        Arc::make_mut(&mut layer).layout.clone_from(layout);
    }
    // The final lock covers the descendants too. Unlock first when replaying
    // the inverse so that every generated child edit keeps its normal checks.
    let lock_after = fields.locked == Some(true) && !layer.children().is_empty();
    if lock_after {
        fields.locked = None;
    }
    resize.edits.push(Operation::set(id.into(), fields));
    resize.children(&layer, after)?;
    if lock_after {
        resize.edits.push(Operation::set(
            id.into(),
            Properties {
                locked: Some(true),
                ..Properties::default()
            },
        ));
    }
    Ok(resize.edits)
}

#[cfg(test)]
mod tests {
    use crate::{
        document::{Bounds, Document},
        edit::{Applied, Operation},
        scene::Scene,
    };
    use serde_json::{Value, json};

    fn operations(data: Value) -> Vec<Operation> {
        serde_json::from_value(data).expect("constraint operations")
    }

    fn edit(doc: &Document, data: Value) -> Applied {
        doc.apply(&operations(data)).expect("resize")
    }

    fn bounds(doc: &Document, id: &str) -> Bounds {
        doc.layer(id).expect("shape").bounds
    }

    #[test]
    fn an_instance_inherits_each_rule_independently_and_detaching_freezes_the_result() {
        use super::{Horizontal, Vertical};
        let setup=edit(&Document::starter(),json!([
            {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
            {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":780,"y":0},
            {"op":"set","id":"a","fields":{"constraints_h":"right","constraints_v":"center","proportion_lock":true}}
        ])).document;
        let child = &setup.layer("copy").expect("instance").children()[0].id;
        let rendered = |doc: &Document| {
            let scene = Scene::for_document(doc, &doc.pages[1]).expect("projection");
            let layer = &scene.get(child).expect("instance child").layer;
            (
                layer.constraints_h,
                layer.constraints_v,
                layer.proportions.locked,
                layer.bounds,
            )
        };
        assert_eq!(
            rendered(&setup),
            (
                Horizontal::Right,
                Vertical::Center,
                true,
                bounds(&setup, "a")
            )
        );
        let changed = edit(
            &setup,
            json!([
                {"op":"set","id":child,"fields":{"constraints_h":"left_right"}},
                {"op":"set","id":"a","fields":{"constraints_h":"scale","constraints_v":"bottom"}},
                {"op":"set","id":"copy","fields":{"width":740,"height":420}}
            ]),
        );
        assert_eq!(
            rendered(&changed.document),
            (
                Horizontal::LeftRight,
                Vertical::Bottom,
                true,
                Bounds::new(80., 150., 300., 180.)
            )
        );
        assert_eq!(bounds(&changed.document, "a"), bounds(&setup, "a"));
        let detached = edit(
            &changed.document,
            json!([
                {"op":"detach_instance","id":"copy"},
                {"op":"set","id":"a","fields":{"constraints_v":"scale","proportion_lock":false}}
            ]),
        );
        assert_eq!(rendered(&detached.document), rendered(&changed.document));
        assert_eq!(
            detached
                .document
                .revert(&detached.inverse)
                .expect("undo detach")
                .document,
            changed.document
        );
        assert_eq!(
            changed
                .document
                .revert(&changed.inverse)
                .expect("undo resize")
                .document,
            setup
        );
    }

    #[test]
    fn resizing_a_hidden_flex_board_preserves_flow_and_updates_only_absolute_offsets() {
        let source=edit(&Document::starter(),json!([
            {"op":"set","id":"board","fields":{"transform":{"flip_x":true}}},
            {"op":"insert","parent":"board","layer":{"id":"panel","name":"Panel","kind":{"type":"board","children":[
                {"id":"child","name":"Flow","kind":{"type":"ellipse"},"fill":"#121212","bounds":{"x":13,"y":17,"width":60,"height":40},
                "constraints_h":"right","constraints_v":"bottom"},
                {"id":"pin","name":"Absolute","kind":{"type":"ellipse"},"fill":"#121212","bounds":{"x":120,"y":60,"width":60,"height":40},
                "constraints_h":"right","constraints_v":"bottom","item":{"absolute":true}}]},
                "fill":"#223344","bounds":{"x":100,"y":80,"width":200,"height":120},
                "layout":{"type":"flex","settings":{"justify":"center","align":"center"}},
                "hidden":true,"constraints_h":"left_right","constraints_v":"top_bottom"}}
        ])).document;
        let change = edit(
            &source,
            json!([{"op":"set","id":"board","fields":{"width":760,"height":460}}]),
        );
        assert_eq!(
            bounds(&change.document, "panel"),
            Bounds::new(100., 80., 320., 220.)
        );
        assert_eq!(
            bounds(&change.document, "pin"),
            Bounds::new(240., 160., 60., 40.)
        );
        assert_eq!(bounds(&change.document, "child"), bounds(&source, "child"));
        let visible = edit(
            &change.document,
            json!([{"op":"set","id":"panel","fields":{"hidden":false}}]),
        )
        .document;
        let scene = Scene::for_document(&visible, &visible.pages[1]).expect("projection");
        let panel = scene.get("panel").expect("panel");
        assert_eq!(
            panel.local(scene.get("child").expect("child").bounds.center()),
            (160., 110.)
        );
        assert_eq!(
            panel.local(scene.get("pin").expect("pin").bounds.center()),
            (270., 180.)
        );
        assert_eq!(
            change
                .document
                .revert(&change.inverse)
                .expect("undo resize")
                .document,
            source
        );
    }

    #[test]
    fn locked_children_and_token_bound_sizes_are_not_overwritten_by_parent_constraints() {
        let mut document = Document::starter();
        for set in &mut std::sync::Arc::make_mut(&mut document.tokens).sets {
            set.tokens
                .insert("unit".into(), crate::tokens::Token::Number { value: 70. });
        }
        let source=edit(&document,json!([
            {"op":"set","id":"a","fields":{"constraints_h":"left_right","constraints_v":"bottom","bindings":{"width":"unit"}}},
            {"op":"set","id":"b","fields":{"constraints_h":"right","constraints_v":"bottom","locked":true}}
        ])).document;
        let change = edit(
            &source,
            json!([{"op":"set","id":"board","fields":{"width":840,"height":440}}]),
        );
        let scene =
            Scene::for_document(&change.document, &change.document.pages[1]).expect("projection");
        assert_eq!(
            scene.get("a").expect("token size").layer.bounds,
            Bounds::new(80., 170., 70., 180.)
        );
        assert_eq!(
            change.document.layer("a").expect("a").bindings,
            source.layer("a").expect("a").bindings
        );
        assert_eq!(bounds(&change.document, "b"), bounds(&source, "b"));
        assert_eq!(
            change
                .document
                .revert(&change.inverse)
                .expect("undo")
                .document,
            source
        );
    }

    #[test]
    fn a_fill_board_projects_pinned_children_against_its_effective_flex_or_grid_size() {
        for layout in [
            json!({"type":"flex"}),
            json!({"type":"grid","columns":[{"type":"fraction","value":1}],"rows":[{"type":"fraction","value":1}]}),
        ] {
            let setup=edit(&Document::starter(),json!([
                {"op":"delete","id":"a"},{"op":"delete","id":"b"},
                {"op":"insert","parent":"board","layer":{"id":"panel","name":"Panel","kind":{"type":"board","children":[
                    {"id":"pin","name":"Pin","kind":{"type":"ellipse"},"fill":"#121212","bounds":{"x":120,"y":60,"width":60,"height":40},
                    "constraints_h":"right","constraints_v":"bottom","item":{"absolute":true}}]},
                    "fill":"#223344","bounds":{"x":0,"y":0,"width":200,"height":120},
                    "layout":{"type":"flex"},"item":{"width":"fill","height":"fill"}}},
                {"op":"set","id":"board","fields":{"layout":layout}}
            ])).document;
            let projected = |doc: &Document| {
                let scene = Scene::for_document(doc, &doc.pages[1]).expect("projection");
                (
                    scene.get("panel").expect("fill board").bounds,
                    scene.get("pin").expect("pin").bounds,
                )
            };
            let original = (
                Bounds::new(0., 0., 640., 360.),
                Bounds::new(560., 300., 60., 40.),
            );
            assert_eq!(projected(&setup), original);
            let change = edit(
                &setup,
                json!([{"op":"set","id":"board","fields":{"width":960,"height":540}}]),
            );
            let expected = (
                Bounds::new(0., 0., 960., 540.),
                Bounds::new(880., 480., 60., 40.),
            );
            assert_eq!(projected(&change.document), expected);
            assert_eq!(projected(&change.document), expected);
            assert_eq!(bounds(&change.document, "pin"), bounds(&setup, "pin"));
            let undo = change.document.revert(&change.inverse).expect("undo");
            assert_eq!(projected(&undo.document), original);
            assert_eq!(undo.document, setup);
        }
    }

    #[test]
    fn a_quarter_turned_child_stretches_along_the_parent_edges_and_cannot_invert() {
        let source=edit(&Document::starter(),json!([
            {"op":"set","id":"a","fields":{"transform":{"rotation":90,"flip_x":true},"constraints_h":"left_right","constraints_v":"bottom"}},
            {"op":"set","id":"b","fields":{"constraints_h":"left_right","constraints_v":"top_bottom"}}
        ])).document;
        let initial = Scene::for_document(&source, &source.pages[1]).expect("before");
        let extent = initial.get("a").expect("a").extent();
        let wide = edit(
            &source,
            json!([{"op":"set","id":"board","fields":{"width":760,"height":420}}]),
        );
        let scene = Scene::for_document(&wide.document, &wide.document.pages[1]).expect("after");
        assert_eq!(
            scene.get("a").expect("a").extent(),
            Bounds::new(extent.x, extent.y + 60., extent.width + 120., extent.height)
        );
        let narrow = edit(
            &source,
            json!([{"op":"set","id":"board","fields":{"width":320,"height":100}}]),
        );
        let child = bounds(&narrow.document, "b");
        assert_eq!(child, Bounds::new(360., 90., 0.01, 0.01));
        assert_eq!(
            narrow
                .document
                .revert(&narrow.inverse)
                .expect("undo")
                .document,
            source
        );
    }

    #[test]
    fn previewing_a_resized_flex_board_moves_absolute_and_managed_children_without_writing() {
        let source=edit(&Document::starter(),json!([
            {"op":"set","id":"a","fields":{"item":{"absolute":true},"constraints_h":"right","constraints_v":"bottom"}},
            {"op":"set","id":"board","fields":{"layout":{"type":"flex","settings":{"justify":"center","align":"center"}}}}
        ])).document;
        let scene = Scene::for_document(&source, &source.pages[1]).expect("flex");
        let board = &scene.get("board").expect("board").layer;
        let preview = board.preview_resize(704., 408.).expect("drag");
        let applied = edit(
            &source,
            json!([{"op":"set","id":"board","fields":{"width":704,"height":408}}]),
        )
        .document;
        let committed = Scene::for_document(&applied, &applied.pages[1]).expect("commit");
        assert_eq!(
            committed.get("board").expect("resized").layer.as_ref(),
            &preview
        );
        assert_eq!(
            board.children()[0].bounds,
            Bounds::new(80., 90., 200., 180.)
        );
        assert_eq!(
            board.children()[1].bounds,
            Bounds::new(220., 90., 200., 180.)
        );
        assert!(board.preview_resize(f32::NAN, 90.).is_err());
    }

    #[test]
    fn a_single_resize_can_lock_the_parent_after_all_anchored_descendants_move() {
        let source = edit(
            &Document::starter(),
            json!([{"op":"set","id":"a","fields":{"constraints_h":"right"}}]),
        )
        .document;
        let change = edit(
            &source,
            json!([{"op":"set","id":"board","fields":{"width":712,"locked":true}}]),
        );
        assert_eq!(
            bounds(&change.document, "a"),
            Bounds::new(152., 90., 200., 180.)
        );
        assert!(change.document.layer("board").expect("board").locked);
        let attempt = operations(json!([{"op":"set","id":"a","fields":{"x":5}}]));
        assert!(change.document.apply(&attempt).is_err());
        let undo = change.document.revert(&change.inverse).expect("undo");
        assert_eq!(undo.document, source);
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            change.document
        );
        let unlocked = edit(
            &change.document,
            json!([{"op":"set","id":"board","fields":{"width":640,"locked":false}}]),
        );
        assert_eq!(unlocked.document, source);
    }

    #[test]
    fn old_layers_keep_their_json_and_an_axis_can_be_changed_independently() {
        let doc = Document::starter();
        let layer = serde_json::to_value(doc.layer("a")).expect("old layer");
        for key in ["constraints_h", "constraints_v", "proportion_lock"] {
            assert!(layer.get(key).is_none());
        }
        let setup = edit(
            &doc,
            json!([
                {"op":"set","id":"a","fields":{"constraints_h":"right","constraints_v":"bottom","proportion_lock":true}},
                {"op":"set","id":"a","fields":{"constraints_v":"center"}}
            ]),
        );
        let current = serde_json::to_value(setup.document.layer("a")).expect("updated");
        assert_eq!(current["constraints_h"], "right");
        assert_eq!(current["constraints_v"], "center");
        assert_eq!(current["proportion_lock"], true);
        assert_eq!(
            setup
                .document
                .revert(&setup.inverse)
                .expect("undo")
                .document,
            doc
        );
        for bad in [
            json!({"constraints_h":"top"}),
            json!({"constraints_v":"left"}),
            json!({"proportion_lock":"false"}),
        ] {
            assert!(
                serde_json::from_value::<Operation>(json!({"op":"set","id":"a","fields":bad}))
                    .is_err()
            );
        }
    }

    #[test]
    fn a_board_resize_honours_both_axes_and_replays_every_affected_layer() {
        let before=edit(&Document::starter(),json!([
            {"op":"set","id":"a","fields":{"constraints_h":"right","constraints_v":"bottom"}},
            {"op":"set","id":"b","fields":{"constraints_h":"center","constraints_v":"center"}},
            {"op":"insert","parent":"board","layer":{"id":"both","name":"Stretch","kind":{"type":"rectangle"},"fill":"#123456",
                "bounds":{"x":20,"y":30,"width":100,"height":80},"constraints_h":"left_right","constraints_v":"top_bottom"}},
            {"op":"insert","parent":"board","layer":{"id":"scaled","name":"Scale","kind":{"type":"rectangle"},"fill":"#123456",
                "bounds":{"x":50,"y":10,"width":80,"height":20},"constraints_h":"scale","constraints_v":"scale"}},
            {"op":"insert","parent":"board","layer":{"id":"fixed","name":"Top left","kind":{"type":"rectangle"},"fill":"#FFFFFF",
                "bounds":{"x":13,"y":27,"width":85,"height":12}}}
        ])).document;
        let change = edit(
            &before,
            json!([
                {"op":"set","id":"board","fields":{"width":960,"height":540,"x":55,"y":42}}
            ]),
        );
        let result = &change.document;
        assert_eq!(bounds(result, "a"), Bounds::new(400., 270., 200., 180.));
        assert_eq!(bounds(result, "b"), Bounds::new(520., 180., 200., 180.));
        assert_eq!(bounds(result, "both"), Bounds::new(20., 30., 420., 260.));
        assert_eq!(bounds(result, "scaled"), Bounds::new(75., 15., 120., 30.));
        assert_eq!(bounds(result, "fixed"), bounds(&before, "fixed"));
        assert_eq!(before.replay(&change.inverse).expect("replay"), *result);
        let undo = result.revert(&change.inverse).expect("undo");
        assert_eq!(undo.document, before);
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            *result
        );
        let conflict = edit(result, json!([{"op":"set","id":"a","fields":{"x":410}}]));
        assert!(conflict.document.revert(&change.inverse).is_err());
    }

    #[test]
    fn nested_boards_reflow_in_local_axes_even_when_their_parent_is_reflected_and_rotated() {
        let before=edit(&Document::starter(),json!([
            {"op":"set","id":"board","fields":{"transform":{"rotation":90,"flip_y":true}}},
            {"op":"insert","parent":"board","layer":{"id":"nested","name":"Nested","kind":{"type":"board","children":[
                {"id":"pin","name":"Pin","kind":{"type":"ellipse"},"fill":"#121212","bounds":{"x":120,"y":60,"width":60,"height":40},
                "constraints_h":"right","constraints_v":"bottom"}]},"fill":"#223344","bounds":{"x":100,"y":80,"width":200,"height":120},
                "constraints_h":"left_right","constraints_v":"top_bottom"}}
        ])).document;
        let result = edit(
            &before,
            json!([{"op":"set","id":"board","fields":{"width":760,"height":460}}]),
        )
        .document;
        assert_eq!(
            bounds(&result, "nested"),
            Bounds::new(100., 80., 320., 220.)
        );
        assert_eq!(bounds(&result, "pin"), Bounds::new(240., 160., 60., 40.));
        let scene = Scene::for_document(&result, &result.pages[1]).expect("projection");
        let parent = scene.get("board").expect("board");
        let child = scene.get("pin").expect("pin");
        assert_eq!(parent.local(child.bounds.center()), (370., 260.));
    }

    #[test]
    fn locking_proportions_uses_the_current_dimensions_and_never_ignores_an_explicit_conflict() {
        let before = edit(
            &Document::starter(),
            json!([{"op":"set","id":"a","fields":{"proportion_lock":true}}]),
        )
        .document;
        let wide = edit(
            &before,
            json!([{"op":"set","id":"a","fields":{"width":300}}]),
        );
        assert_eq!(
            bounds(&wide.document, "a"),
            Bounds::new(80., 90., 300., 270.)
        );
        let narrow = edit(
            &wide.document,
            json!([{"op":"set","id":"a","fields":{"height":90}}]),
        );
        assert_eq!(
            bounds(&narrow.document, "a"),
            Bounds::new(80., 90., 100., 90.)
        );
        let invalid =
            operations(json!([{"op":"set","id":"a","fields":{"width":111,"height":222}}]));
        assert!(before.apply(&invalid).is_err());
        let unlocked = edit(
            &before,
            json!([{"op":"set","id":"a","fields":{"width":111,"height":222,"proportion_lock":false}}]),
        );
        assert_eq!(
            bounds(&unlocked.document, "a"),
            Bounds::new(80., 90., 111., 222.)
        );
        assert_eq!(
            wide.document.revert(&wide.inverse).expect("undo").document,
            before
        );
    }

    #[test]
    fn a_layout_manages_flow_children_while_absolute_children_follow_their_anchors() {
        let before=edit(&Document::starter(),json!([
            {"op":"set","id":"a","fields":{"constraints_h":"right","constraints_v":"bottom"}},
            {"op":"set","id":"b","fields":{"constraints_h":"right","constraints_v":"bottom","item":{"absolute":true}}},
            {"op":"set","id":"board","fields":{"layout":{"type":"flex"}}}
        ])).document;
        let change = edit(
            &before,
            json!([{"op":"set","id":"board","fields":{"width":840,"height":440}}]),
        );
        assert_eq!(bounds(&change.document, "a"), bounds(&before, "a"));
        assert_eq!(
            bounds(&change.document, "b"),
            Bounds::new(560., 170., 200., 180.)
        );
        assert_eq!(
            change
                .document
                .revert(&change.inverse)
                .expect("undo")
                .document,
            before
        );
    }
}
