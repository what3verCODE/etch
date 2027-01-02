//! Пропорциональное изменение размеров фигуры вместе с её содержимым.
use super::{Document, Kind, Layer, Operation, Properties};
use crate::{
    component::Components,
    layout::{Edges, Layout, Sizing, Track},
    text::{Growth, PositionedLine},
};
use std::sync::Arc;

fn edges(values: &mut Edges, factor: f32) {
    values.left *= factor;
    values.top *= factor;
    values.right *= factor;
    values.bottom *= factor;
}

fn scale_layout(layer: &Layer, fields: &mut Properties, factor: f32, root: bool) {
    let mut layout = layer.layout.clone();
    match &mut layout {
        Layout::Free => (),
        Layout::Flex { settings, .. } => {
            edges(&mut settings.padding, factor);
            settings.gap.row *= factor;
            settings.gap.column *= factor;
        }
        Layout::Grid { columns, rows, .. } => {
            for track in columns.iter_mut().chain(rows) {
                if let Track::Pixels { value } = track {
                    *value *= factor;
                }
            }
        }
    }
    fields.layout = (layout != layer.layout).then_some(layout);
    let mut item = layer.item;
    edges(&mut item.margin, factor);
    for value in [
        &mut item.min_width,
        &mut item.max_width,
        &mut item.min_height,
        &mut item.max_height,
    ]
    .into_iter()
    .flatten()
    {
        *value *= factor;
    }
    if root {
        item.width = Sizing::Fixed;
        item.height = Sizing::Fixed;
    }
    // Явный размер фиксирует оси только у того слоя, за ручку которого тянул пользователь.
    if item != layer.item || item.width != Sizing::Fixed || item.height != Sizing::Fixed {
        fields.item = Some(item);
    }
}

fn scale_text(layer: &Layer, fields: &mut Properties, factor: f32, root: bool) {
    let Kind::Text {
        size,
        tracking,
        ranges,
        options,
        ..
    } = &layer.kind
    else {
        return;
    };
    fields.size = Some(size * factor);
    if *tracking != 0. {
        fields.tracking = Some(tracking * factor);
    }
    // Межстрочный множитель не меняется. Локальный кегль и трекинг заданы в пикселях.
    if ranges
        .iter()
        .any(|r| r.style.size.is_some() || r.style.tracking.is_some())
    {
        let mut spans = ranges.clone();
        for range in &mut spans {
            let style = &mut range.style;
            style.size = style.size.map(|n| n * factor);
            style.tracking = style.tracking.map(|n| n * factor);
            style.typography = None;
        }
        fields.ranges = Some(spans);
    }
    if options.style.is_some() || options.growth != Growth::Fixed {
        let mut next = options.clone();
        next.style = None;
        if root {
            next.growth = Growth::Fixed;
        }
        fields.text_options = Some(next);
    }
}

fn fields(layer: &Layer, factor: f32, root: bool) -> Result<Properties, String> {
    if root && layer.locked {
        return Err("Нельзя масштабировать заблокированный слой".into());
    }
    if !factor.is_finite() || factor <= 0. {
        return Err("Неверный коэффициент масштаба".into());
    }
    let frame = layer.bounds;
    let mut next = Properties {
        x: (!root && frame.x != 0.).then_some(frame.x * factor),
        y: (!root && frame.y != 0.).then_some(frame.y * factor),
        width: Some(frame.width * factor),
        height: Some(frame.height * factor),
        ..Properties::default()
    };
    scale_layout(layer, &mut next, factor, root);
    scale_text(layer, &mut next, factor, root);
    if layer.radius != 0. || layer.radii.is_some() {
        next.radius = Some(layer.radius * factor);
        next.radii = layer.radii.map(|all| all.map(|radius| radius * factor));
    }
    if layer.stroke.width != 0. {
        let mut line = layer.stroke.clone();
        line.width *= factor;
        next.stroke = Some(line);
    }
    if !layer.additional_strokes.is_empty() {
        let mut lines = layer.additional_strokes.clone();
        for line in &mut lines {
            line.width *= factor;
        }
        next.additional_strokes = Some(lines);
    }
    if !layer.effects.is_empty() {
        let mut effects = layer.effects.clone();
        for shadow in &mut effects.shadows {
            shadow.x *= factor;
            shadow.y *= factor;
            shadow.spread *= factor;
            shadow.blur *= factor;
        }
        for blur in effects.blur.iter_mut().chain(&mut effects.background_blur) {
            blur.radius *= factor;
        }
        next.effects = Some(effects);
    }
    Ok(next)
}

/// При движении указателя используем те же координаты, но не перевёрстываем подпись на каждом кадре.
fn preview(layer: &mut Layer, factor: f32, root: bool) -> Result<(), String> {
    let lines = layer.positioned_lines().map(<[PositionedLine]>::to_vec);
    fields(layer, factor, root)?.exchange(layer)?;
    if let Some(mut lines) = lines {
        for line in &mut lines {
            line.bounds.x *= factor;
            line.bounds.y *= factor;
            line.bounds.width *= factor;
            line.bounds.height *= factor;
        }
        layer.remember_lines(lines);
    }
    if let Kind::Group { children } | Kind::Board { children } = &mut layer.kind {
        for child in children {
            preview(Arc::make_mut(child), factor, false)?;
        }
    }
    Ok(())
}

impl Layer {
    /// Масштабирует только временную геометрию уже рассчитанного слоя.
    ///
    /// # Errors
    /// Возвращает ошибку для недопустимых размеров и заблокированных слоёв.
    pub fn preview_scale(&self, factor: f32) -> Result<Self, String> {
        let mut result = self.clone();
        preview(&mut result, factor, true)?;
        Ok(result)
    }
}

/// Как при изменении размера с блокировкой, правки поддерева остаются внутри одной транзакции.
/// Унаследованная блокировка должна остаться унаследованной, включая исходное запасное значение.
fn restore_lock(document: &Document, layer: &Layer) -> Result<Operation, String> {
    use crate::component::{Attribute, Component};
    let mut fields = Properties {
        locked: Some(true),
        ..Properties::default()
    };
    if let Component::Instance { overrides, .. } = &layer.component
        && !overrides.contains(&Attribute::Locked)
    {
        let stored = document.layer(&layer.id).ok_or("missing child")?;
        fields.locked = stored.locked.then_some(true);
        fields.overrides.insert(Attribute::Locked, false);
    }
    Ok(Operation::set(layer.id.clone(), fields))
}

/// В свободной раскладке масштабируются и координаты, и размеры. В потоке координаты задаёт родитель.
fn append(
    document: &Document,
    layer: &Layer,
    factor: f32,
    position: Option<(Option<f32>, Option<f32>)>,
    managed: bool,
    edits: &mut Vec<Operation>,
) -> Result<(), String> {
    let mut change = fields(layer, factor, position.is_some())?;
    if let Some((x, y)) = position {
        change.x = x;
        change.y = y;
    } else if managed {
        change.x = None;
        change.y = None;
    }
    if layer.locked {
        edits.push(Operation::set(
            layer.id.clone(),
            Properties {
                locked: Some(false),
                ..Properties::default()
            },
        ));
    }
    edits.push(Operation::set(layer.id.clone(), change));
    for child in layer.children() {
        append(
            document,
            child,
            factor,
            None,
            !layer.layout.is_free() && !child.item.absolute,
            edits,
        )?;
    }
    if layer.locked {
        edits.push(restore_lock(document, layer)?);
    }
    Ok(())
}

pub(super) fn expand(
    document: &Document,
    id: &str,
    factor: f32,
    x: Option<f32>,
    y: Option<f32>,
    components: &mut Option<Components>,
) -> Result<Vec<Operation>, String> {
    let path = document.locate(id)?;
    let (&root, indices) = path.path.split_first().ok_or("missing layer")?;
    let root = &document.pages[path.page].layers[root];
    // Родительская раскладка может менять размеры карточки. Остальные корни страницы независимы.
    let projected = crate::scene::project_layer(
        root,
        &document.tokens.resolve()?,
        Components::for_edit(components, document)?,
        document,
        Some(&mut crate::text::Typesetter::default()),
    )?;
    let mut layer = projected.as_ref().unwrap_or(root);
    for &index in indices {
        if layer.locked {
            return Err("Нельзя масштабировать дочерний слой заблокированной группы".into());
        }
        layer = layer.children().get(index).ok_or("missing layer")?;
    }
    let mut edits = Vec::new();
    append(document, layer, factor, Some((x, y)), false, &mut edits)?;
    Ok(edits)
}

#[cfg(test)]
mod tests {
    use crate::{
        document::{Bounds, Document, Kind},
        edit::Operation,
        layout::{Layout, Track},
        scene::Scene,
    };
    use serde_json::{Value, json};

    fn document(layers: Value) -> Document {
        let operations: Vec<Operation> = serde_json::from_value(layers).expect("operations");
        Document::starter()
            .apply(&operations)
            .expect("setup")
            .document
    }

    fn scale(id: &str, factor: f32) -> Operation {
        Operation::Scale {
            id: id.into(),
            factor,
            x: None,
            y: None,
        }
    }

    #[test]
    fn scaling_a_flex_card_preserves_the_measured_margin_gap_and_proportions() {
        let doc = document(json!([
            {"op":"insert","parent":"sample","layer":{
                "id":"card","name":"Board","bounds":{"x":150,"y":210,"width":260,"height":180},"fill":"#ffffff",
                "layout":{"type":"flex","direction":"row","settings":{"gap":{"column":20},"padding":{"left":24,"right":24,"top":28,"bottom":28}}},
                "kind":{"type":"board","children":[
                    {"id":"disc","name":"Ellipse","kind":{"type":"ellipse"},"bounds":{"x":176,"y":28,"width":54,"height":52},"fill":"#b1b2b5"},
                    {"id":"shape","name":"Rectangle","kind":{"type":"rectangle"},"bounds":{"x":24,"y":28,"width":132,"height":92},"fill":"#b1b2b5","radius":8}
                ]}
            }}
        ]));
        let scaled = doc.apply(&[scale("card", 2.)]).expect("scale");
        let projected =
            Scene::for_document(&scaled.document, &scaled.document.pages[1]).expect("scene");
        let card = &projected.get("card").expect("board").layer;
        let settings = card.layout.settings().expect("flex");
        assert_eq!(settings.gap.column.to_bits(), 40_f32.to_bits());
        assert_eq!(settings.padding.left.to_bits(), 48_f32.to_bits());
        assert_eq!(settings.padding.top.to_bits(), 56_f32.to_bits());
        let shape = &projected.get("shape").expect("rectangle").layer;
        assert_eq!(shape.bounds, Bounds::new(48., 56., 264., 184.));
        assert_eq!(shape.radius.to_bits(), 16_f32.to_bits());
        assert_eq!(
            projected.get("disc").expect("ellipse").layer.bounds,
            Bounds::new(352., 56., 108., 104.)
        );
        assert_eq!(
            scaled
                .document
                .revert(&scaled.inverse)
                .expect("undo")
                .document,
            doc
        );
    }

    #[test]
    fn scale_changes_only_fixed_tracks_and_keeps_mixed_text_ranges_and_paragraph_spacing() {
        let doc = document(json!([
            {"op":"insert","parent":"sample","layer":{
                "id":"card","name":"Card","bounds":{"x":100,"y":100,"width":240,"height":96},"fill":"#ffffff",
                "layout":{"type":"grid","columns":[{"type":"pixels","value":70},{"type":"fraction","value":1}],"rows":[{"type":"pixels","value":96}]},
                "kind":{"type":"board","children":[
                    {"id":"card-title","name":"Example","kind":{"type":"text","text":"Card","size":14,"tracking":1,"line_height":1.2,
                        "ranges":[{"start":1,"end":3,"style":{"size":18,"tracking":0.5,"weight":700}}]
                    },"bounds":{"x":0,"y":0,"width":64,"height":26},"fill":"#202020"}
                ]}
            }}
        ]));
        let scaled = doc.apply(&[scale("card", 1.5)]).expect("scale");
        let card = scaled.document.layer("card").expect("grid");
        let Layout::Grid { columns, rows, .. } = &card.layout else {
            panic!("grid")
        };
        assert_eq!(
            columns,
            &[Track::Pixels { value: 105. }, Track::Fraction { value: 1. }]
        );
        assert_eq!(rows, &[Track::Pixels { value: 144. }]);
        let text = scaled.document.layer("card-title").expect("label");
        let Kind::Text {
            size,
            tracking,
            ranges,
            line_height,
            ..
        } = &text.kind
        else {
            panic!("label")
        };
        assert_eq!(size.to_bits(), 21_f32.to_bits());
        assert_eq!(tracking.to_bits(), 1.5_f32.to_bits());
        assert_eq!(line_height.to_bits(), 1.2_f32.to_bits());
        assert_eq!(ranges[0].start, 1);
        assert_eq!(ranges[0].end, 3);
        assert_eq!(ranges[0].style.weight, Some(700));
        assert_eq!(ranges[0].style.size, Some(27.));
        assert_eq!(ranges[0].style.tracking, Some(0.75));
        assert_eq!(
            doc.replay(&scaled.inverse).expect("reopen"),
            scaled.document
        );
        assert_eq!(
            scaled
                .document
                .revert(&scaled.inverse)
                .expect("undo")
                .document,
            doc
        );
    }

    #[test]
    fn the_scale_preview_keeps_the_baseline_and_the_offset_of_an_imported_label() {
        use crate::text::PositionedLine;
        let doc = document(json!([
            {"op":"insert","parent":"sample","layer":{
                "id":"scale-title","name":"Card title","fill":"#121212",
                "kind":{"type":"text","text":"Card","size":14,"ranges":[{"start":1,"end":3,"style":{"size":18}}]},
                "bounds":{"x":37,"y":24,"width":96,"height":30}
            }}
        ]));
        let mut label = doc.layer("scale-title").expect("title").clone();
        label.remember_lines(vec![PositionedLine {
            text: "Card".into(),
            bounds: Bounds::new(8., 20., 42., 16.),
        }]);
        let preview = label.preview_scale(1.5).expect("preview");
        assert_eq!(preview.bounds, Bounds::new(37., 24., 144., 45.));
        let lines = preview.positioned_lines().expect("preview text");
        assert_eq!(lines[0].text, "Card");
        assert_eq!(lines[0].bounds, Bounds::new(12., 30., 63., 24.));
        let Kind::Text { ranges, .. } = &preview.kind else {
            panic!("text")
        };
        assert_eq!(ranges[0].style.size, Some(27.));
        assert_eq!(
            label.positioned_lines().expect("original text")[0].bounds,
            Bounds::new(8., 20., 42., 16.)
        );
    }

    #[test]
    fn scaling_a_flex_child_preserves_its_insets_limits_and_responsive_width() {
        use crate::layout::Sizing;
        let doc = document(json!([
            {"op":"set","id":"board","fields":{"layout":{"type":"flex","direction":"row","settings":{"gap":{"row":6}}}}},
            {"op":"set","id":"a","fields":{"item":{
                "width":"fill","min_width":42,"max_width":180,"min_height":18,"max_height":228,
                "margin":{"left":8,"right":6,"top":4,"bottom":2}
            }}}
        ]));
        let scaled = doc.apply(&[scale("board", 2.)]).expect("rescale");
        let board = scaled.document.layer("board").expect("board");
        assert_eq!(
            board.layout.settings().expect("flex").gap.row.to_bits(),
            12_f32.to_bits()
        );
        let child = scaled.document.layer("a").expect("child").item;
        assert_eq!(child.width, Sizing::Fill);
        assert_eq!((child.min_width, child.max_width), (Some(84.), Some(360.)));
        assert_eq!(
            (child.min_height, child.max_height),
            (Some(36.), Some(456.))
        );
        assert_eq!(
            child.margin,
            crate::layout::Edges {
                left: 16.,
                right: 12.,
                top: 8.,
                bottom: 4.
            }
        );
        assert_eq!(
            scaled
                .document
                .revert(&scaled.inverse)
                .expect("undo")
                .document,
            doc
        );
    }

    #[test]
    fn scaling_a_board_keeps_child_locks_and_cannot_target_them_directly() {
        let doc = document(json!([
            {"op":"set","id":"a","fields":{"locked":true}}
        ]));
        assert!(doc.apply(&[scale("a", 2.)]).is_err());
        let change = doc.apply(&[scale("board", 2.)]).expect("scale board");
        let shape = change.document.layer("a").expect("child");
        assert!(shape.locked);
        assert_eq!(shape.bounds, Bounds::new(160., 180., 400., 360.));
        assert!(
            change
                .document
                .apply(&[Operation::Move {
                    id: "a".into(),
                    dx: 1.,
                    dy: 2.
                }])
                .is_err()
        );
        assert_eq!(
            doc.replay(&change.inverse).expect("replay"),
            change.document
        );
        let undo = change.document.revert(&change.inverse).expect("undo");
        assert_eq!(undo.document, doc);
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            change.document
        );
    }

    #[test]
    fn an_inherited_lock_does_not_turn_into_an_override_on_a_scaled_instance() {
        use crate::component::{Attribute, Component};
        let doc = document(json!([
            {"op":"set","id":"board","fields":{"component":{"type":"main","id":"card"}}},
            {"op":"instantiate","component":"card","parent":"sample","id":"copy","x":680,"y":0},
            {"op":"set","id":"a","fields":{"locked":true}}
        ]));
        let id = &doc.layer("copy").expect("instance").children()[0].id;
        assert!(doc.apply(&[scale(id, 2.)]).is_err());
        let change = doc.apply(&[scale("copy", 2.)]).expect("scale instance");
        let scene =
            Scene::for_document(&change.document, &change.document.pages[1]).expect("scene");
        let projected = &scene.get(id).expect("child").layer;
        let Component::Instance {
            source, overrides, ..
        } = &projected.component
        else {
            panic!("copy")
        };
        assert_eq!(source, "a");
        assert!(!overrides.contains(&Attribute::Locked));
        assert!(projected.locked);
        assert_eq!(projected.bounds, Bounds::new(160., 180., 400., 360.));
        assert_eq!(doc.layer("a"), change.document.layer("a"));
        let unlock = serde_json::from_value::<Vec<Operation>>(json!([
            {"op":"set","id":"a","fields":{"locked":false}}
        ]))
        .expect("unlock");
        let open = change
            .document
            .apply(&unlock)
            .expect("main unlocked")
            .document;
        assert!(
            !Scene::for_document(&open, &open.pages[1])
                .expect("scene")
                .get(id)
                .expect("child")
                .locked
        );
        assert_eq!(
            doc.replay(&change.inverse).expect("replay"),
            change.document
        );
        let undo = change.document.revert(&change.inverse).expect("undo");
        assert_eq!(undo.document, doc);
        assert_eq!(
            undo.document.revert(&undo.inverse).expect("redo").document,
            change.document
        );
    }

    #[test]
    fn scaling_a_nested_card_starts_from_the_space_given_by_its_parent_and_obeys_its_lock() {
        use crate::layout::Sizing;
        let doc = document(json!([
            {"op":"delete","id":"b"},
            {"op":"set","id":"board","fields":{"layout":{"type":"flex","direction":"row",
                "settings":{"padding":{"left":10,"right":10,"top":10,"bottom":10}}}}},
            {"op":"set","id":"a","fields":{"item":{"width":"fill","height":"fill"}}}
        ]));
        let scene = Scene::for_document(&doc, &doc.pages[1]).expect("before");
        let before = &scene.get("a").expect("child").layer;
        assert_eq!(before.bounds, Bounds::new(10., 10., 620., 340.));
        let scaled = doc.apply(&[scale("a", 0.5)]).expect("scale child");
        let after =
            Scene::for_document(&scaled.document, &scaled.document.pages[1]).expect("after");
        let child = &after.get("a").expect("card").layer;
        assert_eq!(child.bounds, Bounds::new(10., 10., 310., 170.));
        assert_eq!(
            (child.item.width, child.item.height),
            (Sizing::Fixed, Sizing::Fixed)
        );
        assert_eq!(
            scaled
                .document
                .revert(&scaled.inverse)
                .expect("undo")
                .document,
            doc
        );
        let lock = serde_json::from_value::<Vec<Operation>>(json!([
            {"op":"set","id":"board","fields":{"locked":true}}
        ]))
        .expect("parent lock");
        let locked = doc.apply(&lock).expect("lock").document;
        assert!(locked.apply(&[scale("a", 0.5)]).is_err());
    }

    #[test]
    fn invalid_scale_and_later_edits_do_not_leave_half_a_card() {
        let doc = Document::starter();
        for factor in [-1., 0., f32::NAN, f32::INFINITY, f32::MAX] {
            assert!(doc.apply(&[scale("board", factor)]).is_err());
        }
        let scaled = doc.apply(&[scale("board", 1.5)]).expect("scale");
        let edited = scaled
            .document
            .apply(&[Operation::Move {
                id: "a".into(),
                dx: 4.,
                dy: 0.,
            }])
            .expect("move");
        assert!(edited.document.revert(&scaled.inverse).is_err());
        let board = edited.document.layer("board").expect("board");
        assert_eq!(board.bounds, Bounds::new(0., 0., 960., 540.));
    }
}
