use super::{Tree, shape::number};
use etch_core::{
    document::{Kind, Layer},
    layout::{
        Align, Arrangement, Cell, Direction, Edges, Gap, ItemLayout, Justify, Layout, Sizing, Track,
    },
};
use serde::Deserialize as _;
use serde_json::Value;
use std::sync::Arc;

fn sizing(value: &Value) -> Sizing {
    match value.as_str() {
        Some("fill") => Sizing::Fill,
        Some("auto") => Sizing::Hug,
        _ => Sizing::Fixed,
    }
}

fn align(value: &Value) -> Option<Align> {
    match value.as_str() {
        Some("start") => Some(Align::Start),
        Some("center") => Some(Align::Center),
        Some("end") => Some(Align::End),
        Some("stretch") => Some(Align::Stretch),
        _ => None,
    }
}

fn justify(value: &Value) -> Option<Justify> {
    Some(match value.as_str()? {
        "start" => Justify::Start,
        "center" => Justify::Center,
        "end" => Justify::End,
        "stretch" => Justify::Stretch,
        "space-between" => Justify::SpaceBetween,
        "space-around" => Justify::SpaceAround,
        "space-evenly" => Justify::SpaceEvenly,
        _ => return None,
    })
}

fn edges(data: &Value, simple: bool, keys: [&str; 4]) -> Edges {
    let [top, right, bottom, left] = keys.map(|key| number(&data[key]).unwrap_or_default());
    if simple {
        Edges {
            top,
            right,
            bottom: top,
            left: right,
        }
    } else {
        Edges {
            top,
            right,
            bottom,
            left,
        }
    }
}

fn tracks(data: &Value) -> Option<Vec<Track>> {
    if data.is_null() {
        return Some(Vec::new());
    }
    data.as_array()?
        .iter()
        .map(|track| {
            let value = number(&track["value"]);
            Some(match track["type"].as_str()? {
                "fixed" => Track::Pixels { value: value? },
                "auto" => Track::Auto,
                "flex" => Track::Fraction { value: value? },
                "percent" => Track::Percent { value: value? },
                _ => return None,
            })
        })
        .collect()
}

fn container(source: &Value) -> Option<Layout> {
    if source["layout"].is_null() {
        return Some(Layout::Free);
    }
    let settings = Arrangement {
        padding: edges(
            &source["layoutPadding"],
            source["layoutPaddingType"] == "simple",
            ["p1", "p2", "p3", "p4"],
        ),
        gap: Gap {
            column: number(&source["layoutGap"]["columnGap"]).unwrap_or_default(),
            row: number(&source["layoutGap"]["rowGap"]).unwrap_or_default(),
        },
        align: align(&source["layoutAlignItems"]).unwrap_or_default(),
        justify_items: align(&source["layoutJustifyItems"]),
        justify: justify(&source["layoutJustifyContent"]).unwrap_or_default(),
        lines: justify(&source["layoutAlignContent"]).unwrap_or(Justify::Stretch),
    };
    match source["layout"].as_str()? {
        "flex" => Some(Layout::Flex {
            direction: match source["layoutFlexDir"].as_str() {
                Some("row") | None => Direction::Row,
                Some("row-reverse") => Direction::RowReverse,
                Some("column") => Direction::Column,
                Some("column-reverse") => Direction::ColumnReverse,
                _ => return None,
            },
            wrap: source["layoutWrapType"] == "wrap",
            settings,
        }),
        "grid" => Some(Layout::Grid {
            columns: tracks(&source["layoutGridColumns"])?,
            rows: tracks(&source["layoutGridRows"])?,
            settings,
        }),
        _ => None,
    }
}

fn cells(layer: &mut Layer, data: &Value) -> Option<()> {
    if data.is_null() {
        return Some(());
    }
    let Kind::Board { children } = &mut layer.kind else {
        return None;
    };
    for cell in data.as_object()?.values() {
        let ids = cell["shapes"].as_array()?;
        if ids.is_empty() {
            continue;
        }
        let [id] = ids.as_slice() else { return None };
        let child = children.iter_mut().find(|child| id == &child.id)?;
        let item = &mut Arc::make_mut(child).item;
        item.cell = Some(Cell {
            row: i16::deserialize(&cell["row"]).ok()?,
            column: i16::deserialize(&cell["column"]).ok()?,
            row_span: u16::deserialize(&cell["rowSpan"]).ok()?,
            column_span: u16::deserialize(&cell["columnSpan"]).ok()?,
        });
        if !cell["alignSelf"].is_null() {
            item.align = align(&cell["alignSelf"]);
        }
        item.justify = align(&cell["justifySelf"]);
    }
    Some(())
}

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    pub(super) fn layout(&mut self, layer: &mut Layer, source: &Value) {
        layer.item = ItemLayout {
            width: sizing(&source["layoutItemHSizing"]),
            height: sizing(&source["layoutItemVSizing"]),
            min_width: number(&source["layoutItemMinW"]),
            min_height: number(&source["layoutItemMinH"]),
            max_width: number(&source["layoutItemMaxW"]),
            max_height: number(&source["layoutItemMaxH"]),
            margin: edges(
                &source["layoutItemMargin"],
                source["layoutItemMarginType"] == "simple",
                ["m1", "m2", "m3", "m4"],
            ),
            absolute: source["layoutItemAbsolute"] == true,
            align: align(&source["layoutItemAlignSelf"]),
            justify: None,
            cell: None,
        };
        if let Some(layout) = container(source) {
            layer.layout = layout;
            if matches!(layer.layout, Layout::Grid { .. })
                && cells(layer, &source["layoutGridCells"]).is_none()
            {
                self.issue(
                    &layer.id,
                    "У сетки не все ячейки удалось сопоставить со слоями",
                );
            }
        } else {
            self.issue(
                &layer.id,
                "Неизвестная раскладка, сохранены абсолютные координаты",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::linked_archive};
    use etch_core::scene::Scene;
    use serde_json::json;

    #[test]
    fn cell_alignment_can_override_the_imported_grids_two_defaults() {
        let archive = linked_archive(true, |_, data| {
            if data["id"] == "button" || data["id"] == "buy" {
                let id = if data["id"] == "button" {
                    "original"
                } else {
                    "label"
                };
                data["layout"] = json!("grid");
                data["layoutGridColumns"] = json!([{"type":"percent","value":100}]);
                data["layoutGridRows"] = json!([{"type":"fixed","value":40}]);
                data["layoutAlignItems"] = json!("start");
                data["layoutJustifyItems"] = json!("center");
                data["layoutGridCells"] = json!({"slot":{"column":1,"row":1,"rowSpan":1,"columnSpan":1,
                    "justifySelf":"end","alignSelf":"center","shapes":[id]}});
            }
        });
        let preview = read(archive, None).expect("import");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        let scene = Scene::for_document(&doc, &doc.pages[0]).expect("scene");
        let label = scene.get("label").expect("copy");
        assert_eq!((label.layer.bounds.x, label.layer.bounds.y), (16., 10.));
    }
}
