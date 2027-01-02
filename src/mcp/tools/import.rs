//! Вставка из данных сообщения разворачивается в обычные действия редактора.
use etch_core::{
    document::{Bounds, Kind, Layer},
    edit::Operation,
    media::{Fit, Raster},
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
pub(super) enum EditOperation {
    Native(Operation),
    Insert(Import),
}

#[derive(Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Import {
    /// Insert a raster using its original size, one proportional side or two exact sides.
    ImportImage {
        id: String,
        parent: String,
        name: String,
        image: Arc<Raster>,
        #[serde(default)]
        x: f32,
        #[serde(default)]
        y: f32,
        width: Option<f32>,
        height: Option<f32>,
    },
    /// Insert editable inline SVG centered at the parent's origin. Use set to position it.
    CreateShapeFromSvg {
        id: String,
        parent: String,
        name: String,
        svg: String,
    },
}

/// Все операции, в том числе изображение и слой, отправляются с одним ключом и одной ревизией.
pub(super) fn expand(operations: Vec<EditOperation>) -> Result<Vec<Operation>, String> {
    let mut result = Vec::with_capacity(operations.len());
    for operation in operations {
        match operation {
            EditOperation::Native(edit) => result.push(edit),
            EditOperation::Insert(Import::ImportImage {
                id,
                parent,
                name,
                image,
                x,
                y,
                width,
                height,
            }) => {
                let [w, h] = image.dimensions();
                let (width, height) = match (width, height) {
                    (Some(a), Some(b)) => (a, b),
                    (Some(a), None) => (a, a * (h / w)),
                    (None, Some(b)) => (b * (w / h), b),
                    (None, None) => (w, h),
                };
                let bounds = Bounds::new(x, y, width, height);
                if !bounds.valid() {
                    return Err("invalid image dimensions or position".into());
                }
                let asset = format!("{id}_image");
                let layer = Layer::new(
                    &id,
                    &name,
                    Kind::Image {
                        asset: asset.clone(),
                        fit: Fit::Stretch,
                    },
                    bounds,
                    "#FFFFFF",
                );
                result.push(Operation::AddImage { id: asset, image });
                result.push(Operation::Insert {
                    parent,
                    index: None,
                    layer: Arc::new(layer),
                });
            }
            EditOperation::Insert(Import::CreateShapeFromSvg {
                id,
                parent,
                name,
                svg,
            }) => {
                let preview = etch_exchange::svg::read(svg.trim_start().as_bytes(), &name)?;
                // В MCP нет подтверждения частичной вставки. Возвращаем причину до записи всего пакета.
                if let Some(issue) = preview.report.issues.first() {
                    return Err(format!("SVG не вставлен. {}", issue.reason));
                }
                let (_, edits) = preview.into_insert(parent, (0., 0.), Some(id))?;
                result.extend(edits);
            }
        }
    }
    Ok(result)
}
