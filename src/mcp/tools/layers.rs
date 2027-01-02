//! Поиск по документу и проверка связей до изменения экземпляра.
use super::{super::Session, context::LayerKind, read_at};
use etch_core::{
    component::{Attribute, Components},
    document::{Kind, Layer},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Search {
    document: String,
    version: Option<u64>,
    revision: Option<u64>,
    /// Case-insensitive substring in the effective layer name or text.
    query: Option<String>,
    kind: Option<LayerKind>,
    /// Main and instance roots of this component ID, including nested instances.
    component: Option<String>,
    /// Shapes with this effective asset ID in any image fill.
    asset: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Inspect {
    document: String,
    version: Option<u64>,
    revision: Option<u64>,
    layer: String,
}

/// Обходит слои в порядке дерева, без расчёта геометрии и растеризации страниц.
fn visit<'a>(layers: &'a [Arc<Layer>], parent: &'a str, read: &mut impl FnMut(&'a Layer, &'a str)) {
    for layer in layers {
        read(layer, parent);
        visit(layer.children(), &layer.id, read);
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Catalog {
    document: String,
    version: Option<u64>,
    revision: Option<u64>,
}

/// Собирает ссылки на оригиналы вместе со страницами за один проход по дереву.
pub(super) fn catalog(session: &mut Session, args: &Catalog) -> Result<Value, String> {
    let state = read_at(session, &args.document, args.version, args.revision)?;
    let document = &state.document;
    let mut mains = std::collections::BTreeMap::new();
    for page in &document.pages {
        visit(&page.layers, &page.id, &mut |main, _| {
            if let Some(definition) = main.component.definition() {
                mains.insert(
                    &definition.id,
                    json!({"id":definition.id,"page":page.id,"layer":main.id,"name":main.name,
                "definition":definition,"bounds":main.bounds}),
                );
            }
        });
    }
    let entries: Vec<_> = mains.into_values().collect();
    let libraries: Vec<_> = etch_core::library::linked(document)
        .map(|link| json!({"source":link.source,"revision":link.revision}))
        .collect();
    Ok(
        json!({"revision":state.revision,"components":entries,"deleted_originals":document.deleted_components.keys().collect::<Vec<_>>(),"libraries":libraries,"external_libraries":document.external_libraries}),
    )
}

/// Идентификатор относится только к корням компонентов, включая вложенные экземпляры.
fn component_id<'a>(library: &'a Components, layer: &'a Layer) -> Option<&'a str> {
    layer
        .component
        .definition()
        .or_else(|| library.definition_for(layer))
        .map(|d| d.id.as_str())
}

/// Прямоугольник с фотографией может унаследовать обычный цвет, и наоборот.
fn effective_kind(library: &Components, layer: &Layer) -> LayerKind {
    match &layer.kind {
        Kind::Image { .. } | Kind::Rectangle => {
            LayerKind::from(&library.origin(layer, Attribute::Fill).kind)
        }
        kind => LayerKind::from(kind),
    }
}

/// Поиск учитывает унаследованный текст, даже если на диске осталась предыдущая строка.
fn contains(library: &Components, layer: &Layer, query: &str) -> bool {
    library
        .origin(layer, Attribute::Name)
        .name
        .to_lowercase()
        .contains(query)
        || (matches!(layer.kind, Kind::Text { .. })
            && matches!(&library.origin(layer,Attribute::Text).kind,Kind::Text {text,..} if text.to_lowercase().contains(query)))
}

/// Считает совпадения во всех страницах, материализует только запрошенное окно.
pub(super) fn find(session: &mut Session, args: &Search) -> Result<Value, String> {
    super::validate_search(args.limit, args.query.as_deref())?;
    let state = read_at(session, &args.document, args.version, args.revision)?;
    let library = Components::collect(&state.document)?;
    let query = args.query.as_deref().map(str::to_lowercase);
    let offset = args.offset.unwrap_or_default();
    let mut total = 0;
    let mut layers = Vec::new();
    for page in &state.document.pages {
        visit(&page.layers, &page.id, &mut |layer, parent| {
            if args
                .kind
                .is_some_and(|kind| effective_kind(&library, layer) != kind)
                || args.asset.as_deref().is_some_and(|asset| {
                    !library
                        .origin(layer, Attribute::Fill)
                        .fill_images()
                        .any(|(id, _)| id == asset)
                })
                || args
                    .component
                    .as_deref()
                    .is_some_and(|id| component_id(&library, layer) != Some(id))
                || query
                    .as_deref()
                    .is_some_and(|q| !contains(&library, layer, q))
            {
                return;
            }
            total += 1;
            if total <= offset || layers.len() >= args.limit.unwrap_or(200) {
                return;
            }
            let name = &library.origin(layer, Attribute::Name).name;
            let asset = args.asset.as_deref().or_else(|| {
                library
                    .origin(layer, Attribute::Fill)
                    .fill_images()
                    .next()
                    .map(|(id, _)| id)
            });
            layers.push(
                json!({"id":layer.id,"page":page.id,"parent":parent,"name":name,
                "kind":{"type":effective_kind(&library,layer),"child_count":layer.children().len()},
                "component_id":component_id(&library,layer),"asset":asset}),
            );
        });
    }
    let next = offset.saturating_add(layers.len());
    Ok(
        json!({"revision":state.revision,"layers":layers,"total":total,"next_offset":(next<total).then_some(next)}),
    )
}

/// Для каждого источника указывает страницу и следующий переход, в том числе через другую библиотеку.
fn sources(
    doc: &etch_core::document::Document,
    library: &Components,
    layer: &Layer,
) -> Result<Vec<Value>, String> {
    let mut result = Vec::new();
    let mut next = layer.component.source();
    while let Some(id) = next {
        let source = library.source(id).ok_or("missing source")?;
        let page = doc.page_for(id).ok_or("missing source page")?;
        result.push(json!({"id":id,"name":library.origin(source,Attribute::Name).name,"page":page.id,"component":source.component}));
        next = source.component.source();
    }
    Ok(result)
}

/// Показывает владельца значения до подстановки переменных и расчёта раскладки.
fn origins(library: &Components, layer: &Layer) -> Value {
    let owner = |attr| &library.origin(layer, attr).id;
    let mut fields = json!({"name":owner(Attribute::Name),"fill":owner(Attribute::Fill),"stroke":owner(Attribute::Stroke),
        "opacity":owner(Attribute::Opacity),"layout":owner(Attribute::Layout),"item":owner(Attribute::Item),
        "x":owner(Attribute::X),"y":owner(Attribute::Y),"click":owner(Attribute::Click),
        "width":owner(Attribute::Width),"height":owner(Attribute::Height)});
    fields["item_width"] = json!(owner(Attribute::ItemWidth));
    fields["item_height"] = json!(owner(Attribute::ItemHeight));
    fields["item_margin"] = json!(owner(Attribute::ItemMargin));
    fields["item_align"] = json!(owner(Attribute::ItemAlign));
    fields["item_absolute"] = json!(owner(Attribute::ItemAbsolute));
    fields["item_z_index"] = json!(owner(Attribute::ItemZIndex));
    fields["item_min_width"] = json!(owner(Attribute::ItemMinWidth));
    fields["item_max_width"] = json!(owner(Attribute::ItemMaxWidth));
    fields["item_min_height"] = json!(owner(Attribute::ItemMinHeight));
    fields["item_max_height"] = json!(owner(Attribute::ItemMaxHeight));
    fields["item_cell"] = json!(owner(Attribute::ItemCell));
    if !layer.layout.is_free() {
        fields["layout_padding"] = json!(owner(Attribute::LayoutPadding));
        fields["layout_gap"] = json!(owner(Attribute::LayoutGap));
        fields["layout_align_items"] = json!(owner(Attribute::LayoutAlignItems));
        fields["layout_justify_content"] = json!(owner(Attribute::LayoutJustifyContent));
        fields["layout_align_content"] = json!(owner(Attribute::LayoutAlignContent));
        match layer.layout {
            etch_core::layout::Layout::Flex { .. } => {
                fields["layout_flex_direction"] = json!(owner(Attribute::LayoutFlexDirection));
                fields["layout_wrap"] = json!(owner(Attribute::LayoutWrap));
            }
            etch_core::layout::Layout::Grid { .. } => {
                fields["layout_justify_items"] = json!(owner(Attribute::LayoutJustifyItems));
                fields["layout_grid_direction"] = json!(owner(Attribute::LayoutGridDirection));
                fields["layout_grid_columns"] = json!(owner(Attribute::LayoutGridColumns));
                fields["layout_grid_rows"] = json!(owner(Attribute::LayoutGridRows));
                fields["layout_grid_cells"] = json!(owner(Attribute::LayoutGridCells));
            }
            etch_core::layout::Layout::Free => (),
        }
    }
    match layer.kind {
        Kind::Text { .. } => {
            fields["text"] = json!(owner(Attribute::Text));
            fields["typography"] = json!(owner(Attribute::Typography));
            fields["ranges"] = json!(owner(Attribute::Ranges));
        }
        _ if layer.fill_images().next().is_some() => {
            fields["image"] = json!(owner(Attribute::Image));
        }
        _ => {}
    }
    fields
}

/// Показывает цепочку от выбранного слоя к его источникам и владельцев отдельных свойств.
pub(super) fn inspect(session: &mut Session, args: &Inspect) -> Result<Value, String> {
    let state = read_at(session, &args.document, args.version, args.revision)?;
    let doc = &state.document;
    let page = doc.page_for(&args.layer).ok_or("missing layer")?;
    let scene = session.scene(&state, page)?;
    let item = scene.get(&args.layer).ok_or("missing layer")?;
    let library = Components::collect(doc)?;
    let layer = &item.layer;
    let mut instances = Vec::new();
    for current in std::iter::successors(Some(item), |item| {
        item.parent.and_then(|i| scene.items.get(i))
    }) {
        if let Some(definition) = library.definition_for(&current.layer) {
            instances.push(json!({"id":current.layer.id,"name":current.layer.name,"component_id":definition.id}));
        }
    }
    Ok(
        json!({"revision":state.revision,"page":page.id,"layer":layer.id,"component":layer.component,
        "component_id":component_id(&library,layer),"sources":sources(doc,&library,layer)?,
        "instances":instances,"origins":origins(&library,layer)}),
    )
}
