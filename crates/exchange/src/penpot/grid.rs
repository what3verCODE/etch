use super::{
    Tree,
    shape::{hex_color, number},
};
use etch_core::{
    document::{Kind, Layer},
    grid::{Align, Bands, Grid, Square},
};
use num_traits::ToPrimitive as _;
use serde::Deserialize as _;
use serde_json::Value;

fn bands(params: &Value) -> Option<Bands> {
    let mut bands = Bands::default();
    if let Some(size) = params.get("size") {
        bands.size = if size.is_null() {
            None
        } else {
            let count = size.as_f64()?;
            if count.fract() != 0. {
                return None;
            }
            Some(count.to_u16()?)
        };
    }
    if !params["type"].is_null() {
        bands.align = Align::deserialize(&params["type"]).ok()?;
    }
    if !params["itemLength"].is_null() {
        bands.item_length = Some(number(&params["itemLength"])?);
    }
    if !params["margin"].is_null() {
        bands.margin = number(&params["margin"])?;
    }
    if let Some(gutter) = params.get("gutter") {
        bands.gutter = if gutter.is_null() {
            0.
        } else {
            number(gutter)?
        };
    }
    if bands.size.is_none() && bands.item_length.is_none() {
        bands.size = Bands::default().size;
    }
    Some(bands)
}

fn parse(data: &Value) -> Option<Grid> {
    let params = &data["params"];
    params.as_object()?;
    let mut grid = match data["type"].as_str()? {
        "square" => {
            let mut square = Square::default();
            if !params["size"].is_null() {
                square.size = number(&params["size"])?;
            }
            Grid::Square(square)
        }
        "column" => Grid::Column(bands(params)?),
        "row" => Grid::Row(bands(params)?),
        _ => return None,
    };
    let (display, color, opacity) = match &mut grid {
        Grid::Square(square) => (&mut square.display, &mut square.color, &mut square.opacity),
        Grid::Column(bands) | Grid::Row(bands) => {
            (&mut bands.display, &mut bands.color, &mut bands.opacity)
        }
    };
    if let Some(flag) = data.get("display") {
        *display = flag.as_bool()?;
    }
    let ink = &params["color"];
    if !ink.is_null() {
        let value = ink["color"]
            .as_str()
            .or_else(|| ink["value"].as_str())
            .or_else(|| ink["value"]["value"].as_str())?;
        *color = hex_color(value);
        if !ink["opacity"].is_null() {
            *opacity = number(&ink["opacity"])?;
        }
    }
    grid.valid().then_some(grid)
}

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    pub(super) fn grids(&mut self, layer: &mut Layer, data: &Value) {
        if data.is_null() {
            return;
        }
        let Some(grids) = data.as_array() else {
            self.issue(&layer.id, "Неверный формат сетки доски");
            return;
        };
        if !matches!(layer.kind, Kind::Board { .. }) && !grids.is_empty() {
            self.issue(
                &layer.id,
                "Пропущены сетки у слоя, который не является доской",
            );
            return;
        }
        for (index, entry) in grids.iter().enumerate() {
            if layer.grids.len() == Grid::MAX_PER_BOARD {
                self.issue(
                    &layer.id,
                    "Дополнительные сетки доски пропущены из-за ограничения количества",
                );
                break;
            }
            if let Some(grid) = parse(entry) {
                layer.grids.push(grid);
                self.report.grids += 1;
            } else {
                self.issue(
                    &layer.id,
                    &format!(
                        "Пропущена сетка доски №{} с неизвестными или некорректными параметрами",
                        index + 1
                    ),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::archive};
    use etch_core::grid::{Align, Grid};
    use serde_json::json;

    #[test]
    fn design_grids_have_no_effect_on_svg_or_png_for_either_board_or_page() {
        let load = |grids: &serde_json::Value| {
            let source = archive(1, &["a", "b"], &json!({"type":"frame","grids":grids}));
            read(source, None).expect("board").document
        };
        let plain = load(&json!([]));
        let guided = load(&json!([
            {"type":"square","params":{"size":6,"color":{"color":"#11AA77","opacity":1}},"display":true},
            {"type":"column","display":true,"params":{"size":2,"margin":3,"gutter":2}}
        ]));
        let directory = tempfile::tempdir().expect("exports");
        for layers in [vec![], vec!["a".to_owned()]] {
            let export = crate::Export {
                page: "p",
                layers: &layers,
                size: crate::Size::Scale(1.),
            };
            assert_eq!(
                export.svg(&plain).expect("plain"),
                export.svg(&guided).expect("grid")
            );
            let save = |doc: &etch_core::document::Document, label: &str| {
                let path = directory
                    .path()
                    .join(format!("{label}-{}.png", layers.len()));
                export.save(doc, &path, None).expect("png");
                std::fs::read(path).expect("saved export")
            };
            assert_eq!(save(&plain, "plain"), save(&guided, "grid"));
        }
    }

    #[test]
    fn penpot_grids_keep_colors_auto_sizing_directions_and_display_flags() {
        let source = archive(
            1,
            &["a", "b"],
            &json!({"type":"frame","grids":[
                {"type":"square","params":{"size":14.25,"color":{"color":"#456","opacity":0.55}},"display":false},
                {"type":"column","display":true,"params":{"size":6,"itemLength":null,"type":"stretch","margin":3,"gutter":2}},
                {"type":"row","display":true,"params":{"size":null,"itemLength":5.5,"type":"right","gutter":1,"margin":null,
                    "color":{"value":"#61BCEA","opacity":0.25}}}
            ]}),
        );
        let imported = read(source, None).expect("board");
        assert!(
            imported.report.issues.is_empty(),
            "{:?}",
            imported.report.issues
        );
        assert_eq!(
            serde_json::to_value(&imported.report).expect("report")["grids"],
            3
        );
        let [Grid::Square(square), Grid::Column(column), Grid::Row(row)] = imported
            .document
            .layer("a")
            .expect("board")
            .grids
            .as_slice()
        else {
            panic!("three frame grids")
        };
        assert_eq!(
            (
                square.size,
                square.color.as_str(),
                square.opacity,
                square.display
            ),
            (14.25, "#445566", 0.55, false)
        );
        assert_eq!(
            (
                column.size,
                column.item_length,
                column.align,
                column.margin,
                column.gutter
            ),
            (Some(6), None, Align::Stretch, 3., 2.)
        );
        assert_eq!(
            (row.size, row.item_length, row.align, row.margin, row.gutter),
            (None, Some(5.5), Align::Right, 0., 1.)
        );
        assert_eq!((row.color.as_str(), row.opacity), ("#61BCEA", 0.25));
        assert_eq!(imported.document.layer("outer").expect("parent").grids, []);
    }

    #[test]
    fn a_bad_grid_is_reported_at_its_board_and_keeps_its_valid_neighbors() {
        let source = archive(
            1,
            &["a", "b"],
            &json!({"type":"frame","grids":[
                {"type":"square","params":{"size":8},"display":true},
                {"type":"row","params":{"size":-2},"display":true},
                {"type":"unknown","params":{}},
                {"type":"square","params":{"size":0}},
                {"type":"square","params":{"size":12,"color":{"color":"#XXY"}}},
                {"type":"column","params":{"size":4.3}},
                {"type":"column","params":{"size":2.0,"gutter":0,"type":"center","itemLength":8}}
            ]}),
        );
        let imported = read(source, None).expect("board");
        assert_eq!(imported.report.issues.len(), 5);
        assert!(
            imported
                .report
                .issues
                .iter()
                .all(|issue| issue.layer.as_deref() == Some("a") && issue.reason.contains("сетк"))
        );
        let grids = &imported.document.layer("a").expect("board").grids;
        assert!(matches!(
            grids.as_slice(),
            [Grid::Square(_), Grid::Column(_)]
        ));
    }

    #[test]
    fn unsupported_grids_never_turn_plain_shapes_into_boards_or_overflow_the_document_limit() {
        let grid = json!({"type":"square","params":{"size":12}});
        for (kind, count) in [("rect", 0), ("frame", Grid::MAX_PER_BOARD)] {
            let source = archive(
                1,
                &["a", "b"],
                &json!({"type":kind,"grids":vec![grid.clone();24]}),
            );
            let imported = read(source, None).expect("preview");
            assert_eq!(
                imported.document.layer("a").expect("shape").grids.len(),
                count
            );
            assert!(
                imported
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.layer.as_deref() == Some("a")
                        && issue.reason.contains("сетк"))
            );
        }
    }
}
