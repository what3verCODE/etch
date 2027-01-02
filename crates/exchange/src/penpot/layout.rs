use super::{Tree, shape::number};
use etch_core::{
    document::{Kind, Layer},
    layout::{
        Align, Arrangement, Cell, Direction, Edges, Gap, GridCell, GridDirection, GridPosition,
        ItemLayout, Justify, Layout, Sizing, Track,
    },
};
use num_traits::ToPrimitive as _;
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
            direction: match source["layoutGridDir"].as_str() {
                Some("column") => GridDirection::Column,
                Some("row") | None => GridDirection::Row,
                _ => return None,
            },
            cells: Vec::new(),
            columns: tracks(&source["layoutGridColumns"])?,
            rows: tracks(&source["layoutGridRows"])?,
            settings,
        }),
        _ => None,
    }
}

/// Координаты Penpot начинаются с единицы, как и адреса Etch.
fn cell_address(cell: &Value) -> Option<Cell> {
    let address = Cell {
        row: i16::deserialize(&cell["row"]).ok()?,
        column: i16::deserialize(&cell["column"]).ok()?,
        row_span: u16::deserialize(&cell["rowSpan"]).ok()?,
        column_span: u16::deserialize(&cell["columnSpan"]).ok()?,
    };
    address.is_valid().then_some(address)
}

fn cells(layer: &mut Layer, data: &Value) -> Option<()> {
    if data.is_null() {
        return Some(());
    }
    let Kind::Board { children } = &mut layer.kind else {
        return None;
    };
    let Layout::Grid { cells, .. } = &mut layer.layout else {
        return None;
    };
    let mut invalid = false;
    let mut seen = std::collections::HashSet::new();
    for cell in data.as_object()?.values() {
        let Some(address) = cell_address(cell) else {
            invalid = true;
            continue;
        };
        if !seen.insert((address.row, address.column)) {
            invalid = true;
            continue;
        }
        let name = cell["areaName"]
            .as_str()
            .filter(|name| name.chars().count() <= 256 && !name.contains(char::is_control));
        invalid |= !cell["areaName"].is_null() && name.is_none();
        let position = match cell["position"].as_str() {
            Some("auto") => Some(GridPosition::Auto),
            Some("manual") => Some(GridPosition::Manual),
            Some("area") => Some(GridPosition::Area),
            None if cell["position"].is_null() && name.is_none() => None,
            _ => {
                invalid = true;
                Some(GridPosition::Manual)
            }
        };
        if let Some(position) = position {
            cells.push(GridCell {
                cell: address,
                position,
                area_name: name.map(str::to_owned),
            });
        }
        let Some(ids) = cell["shapes"].as_array() else {
            invalid = true;
            continue;
        };
        if ids.is_empty() {
            continue;
        }
        let [id] = ids.as_slice() else {
            invalid = true;
            continue;
        };
        let Some(child) = children.iter_mut().find(|child| id == &child.id) else {
            invalid = true;
            continue;
        };
        let item = &mut Arc::make_mut(child).item;
        item.cell = Some(address);
        if !cell["alignSelf"].is_null() {
            item.align = align(&cell["alignSelf"]);
        }
        item.justify = align(&cell["justifySelf"]);
    }
    cells.sort_unstable_by_key(|slot| (slot.cell.row, slot.cell.column));
    (!invalid).then_some(())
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
            z_index: source["layoutItemZIndex"]
                .as_f64()
                .filter(|value| value.fract() == 0.)
                .and_then(|value| value.to_i32()),
            align: align(&source["layoutItemAlignSelf"]),
            justify: None,
            cell: None,
        };
        if !source["layoutItemZIndex"].is_null() && layer.item.z_index.is_none() {
            self.issue(
                &layer.id,
                "Некорректный Z-index, применён порядок по умолчанию",
            );
        }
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

    /// Маркер первого трека в Penpot допускает сжатие до нуля. Остальные треки остаются видимы.
    #[test]
    fn a_collapsed_fixed_grid_track_survives_import_and_keeps_the_adjacent_button() {
        let archive = linked_archive(true, |_, data| {
            if data["id"] == "button" || data["id"] == "buy" {
                let child = if data["id"] == "button" {
                    "original"
                } else {
                    "label"
                };
                data["layout"] = json!("grid");
                data["layoutGridColumns"] =
                    json!([{"type":"fixed","value":0},{"type":"flex","value":1}]);
                data["layoutGridRows"] = json!([{"type":"fixed","value":40}]);
                data["layoutGridCells"] = json!({
                    "a":{"column":1,"row":1,"columnSpan":1,"rowSpan":1,"position":"auto","shapes":[]},
                    "b":{"column":2,"row":1,"columnSpan":1,"rowSpan":1,"position":"manual","shapes":[child]}
                });
            }
        });
        let preview = read(archive, None).expect("collapsed column");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let document = preview.document;
        let scene = Scene::for_document(&document, &document.pages[0]).expect("layout");
        let board = scene.get("buy").expect("grid");
        let grid = board.layer.grid_geometry().expect("tracks");
        let columns: Vec<_> = grid.tracks(etch_core::document::Axis::X).collect();
        assert_eq!(columns, [(0., 0.), (0., board.bounds.width)]);
        assert_eq!(
            scene
                .get("label")
                .expect("adjacent layer")
                .layer
                .item
                .cell
                .expect("address")
                .column,
            2
        );
    }

    /// Местный порядок наложения отделён от координат ячейки и порядка слоёв.
    #[test]
    fn a_grid_instance_keeps_its_local_stacking_index() {
        let archive = linked_archive(true, |_, data| {
            if data["id"] == "button" || data["id"] == "buy" {
                data["layout"] = json!("grid");
                data["layoutGridColumns"] = json!([{"type":"flex","value":1}]);
            }
            if data["id"] == "original" {
                data["layoutItemZIndex"] = json!(4.0);
            }
            if data["id"] == "label" {
                data["layoutItemZIndex"] = json!(-2);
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
        assert_eq!(
            doc.layer("original").expect("original").item.z_index,
            Some(4)
        );
        assert_eq!(
            scene.get("label").expect("grid child").layer.item.z_index,
            Some(-2)
        );
    }

    /// Пустая именованная область остаётся в сетке и после сохранения экземпляра.
    #[test]
    fn grid_direction_and_empty_named_areas_survive_import_and_reopen() {
        let archive = linked_archive(true, |_, data| {
            if data["id"] == "button" || data["id"] == "buy" {
                let id = if data["id"] == "button" {
                    "original"
                } else {
                    "label"
                };
                data["layout"] = json!("grid");
                data["layoutGridDir"] = json!("column");
                data["layoutGridColumns"] =
                    json!([{"type":"flex","value":1},{"type":"flex","value":1}]);
                data["layoutGridRows"] =
                    json!([{"type":"flex","value":1},{"type":"flex","value":1}]);
                data["layoutGridCells"] = json!({
                    "a":{"column":1,"row":1,"columnSpan":1,"rowSpan":1,"position":"auto","shapes":[id]},
                    "b":{"column":2,"row":1,"columnSpan":1,"rowSpan":2,"position":"area","areaName":"Actions","shapes":[]},
                    "c":{"column":1,"row":2,"columnSpan":1,"rowSpan":1,"position":"manual","shapes":[]}
                });
            }
        });
        let preview = read(archive, None).expect("import");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        let saved = serde_json::to_string(&doc).expect("save");
        let reopened: etch_core::document::Document = serde_json::from_str(&saved).expect("reopen");
        let scene = Scene::for_document(&reopened, &reopened.pages[0]).expect("scene");
        let grid = json!(&scene.get("buy").expect("board").layer.layout);
        assert_eq!(grid["direction"], "column");
        let cells = grid["cells"].as_array().expect("map");
        assert_eq!(cells.len(), 3);
        assert!(cells.iter().any(|slot| slot["position"] == "manual"));
        assert!(cells.iter().any(|slot| slot["position"] == "auto"));
        let named = cells
            .iter()
            .find(|slot| slot["position"] == "area")
            .expect("area");
        assert_eq!(named["area_name"], "Actions");
        assert_eq!(named["cell"]["row_span"], 2);
    }

    /// Ошибочный индекс и повреждённая пустая ячейка не уничтожают соседнее ручное размещение.
    #[test]
    fn invalid_z_and_grid_metadata_raise_issues_without_discarding_valid_neighbors() {
        for index in [json!(2.5), json!("4"), json!(2_147_483_648_u64)] {
            let archive = linked_archive(true, |_, data| {
                if data["id"] == "buy" {
                    data["layout"] = "grid".into();
                    data["layoutGridColumns"] = json!([{"type":"flex","value":1}]);
                    data["layoutGridCells"] = json!({
                        "malformed":{"position":"manual","column":1,"row":1,"rowSpan":1,"columnSpan":1,"shapes":42},
                        "valid":{"position":"manual","column":1,"row":2,"rowSpan":1,"columnSpan":1,"shapes":["label"]}
                    });
                    data["touched"] = json!(["layout-container"]);
                }
                if data["id"] == "label" {
                    data["layoutItemZIndex"] = index.clone();
                    data["touched"] = json!(["layout-item"]);
                }
            });
            let preview = read(archive, None).expect("recoverable");
            assert_eq!(
                preview.report.issues.len(),
                2,
                "{:?}",
                preview.report.issues
            );
            let item = &preview.document.layer("label").expect("label").item;
            assert_eq!(item.z_index, None);
            assert_eq!(item.cell.expect("valid neighbor").row, 2);
        }
    }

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
