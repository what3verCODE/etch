//! Individual pages share the SVG renderer and font setup used by single-board PDF export.
use super::{Drawing, Export, Format, output::pdf_source};
use crate::destination::write_new;
use etch_core::document::{Document, Kind, Page};
use pdf_writer::{Content, Finish as _, Name, Pdf, Rect, Ref};
use std::{
    collections::{HashMap, HashSet},
    io::Write as _,
    path::Path,
};

const MAX_BYTES: usize = 128 * 1024 * 1024;
const TOO_LARGE: &str = "multi-page PDF exceeds 128 MiB";

/// Return visible top-level boards in page order, narrowed to selected boards when present.
#[must_use]
pub fn board_ids(page: &Page, selection: &[String]) -> Vec<String> {
    let selected: HashSet<_> = selection.iter().collect();
    let mut ids: Vec<_> = page
        .layers
        .iter()
        .filter(|layer| !layer.hidden && matches!(layer.kind, Kind::Board { .. }))
        .map(|layer| layer.id.clone())
        .collect();
    if ids.iter().any(|id| selected.contains(id)) {
        ids.retain(|id| selected.contains(id));
    }
    ids
}

impl Export<'_> {
    /// Save a PDF with one page per board. An empty selection uses all visible
    /// top-level boards in document order. Explicit IDs keep their supplied order.
    ///
    /// # Errors
    /// Rejects missing, hidden, nested or repeated boards, unsupported destinations
    /// and oversized output. No partially written PDF is published.
    pub fn save_multipage(&self, document: &Document, path: &Path) -> Result<(), String> {
        if Format::from_path(path)? != Format::Pdf {
            return Err("multi-page export requires a .pdf destination".into());
        }
        let drawing = Drawing::new(document, self.page)?;
        let all;
        let ids = if self.layers.is_empty() {
            all = board_ids(drawing.page, &[]);
            all.as_slice()
        } else {
            self.layers
        };
        if ids.is_empty() {
            return Err("no visible boards on this page".into());
        }
        let targets = super::targets(&drawing.scene, ids, self.size)?;
        let mut seen = HashSet::new();
        for (item, _) in &targets {
            let id = &item.layer.id;
            if !seen.insert(id)
                || item.parent.is_some()
                || !matches!(item.layer.kind, Kind::Board { .. })
            {
                return Err(format!(
                    "expected a distinct, visible, top-level board for each PDF page ({id})"
                ));
            }
        }
        write_new(path, |file| {
            let mut pdf = Pdf::new();
            let mut next = Ref::new(1);
            let root = next.bump();
            let pages = next.bump();
            pdf.catalog(root).pages(pages);
            let mut children = Vec::with_capacity(ids.len());
            for (item, area) in targets {
                let page = drawing
                    .svg(area, self.size, &[item], Format::Pdf)
                    .and_then(|svg| append(&mut pdf, &mut next, pages, &svg))
                    .map_err(|why| format!("exporting board {}: {why}", item.layer.id))?;
                children.push(page);
            }
            let count = i32::try_from(ids.len()).map_err(|_| "too many PDF pages")?;
            pdf.pages(pages).count(count).kids(children);
            let bytes = pdf.finish();
            if bytes.len() > MAX_BYTES {
                return Err(TOO_LARGE.into());
            }
            file.write_all(&bytes)
                .map_err(|why| format!("writing PDF: {why}"))
        })
    }
}

fn append(pdf: &mut Pdf, next: &mut Ref, parent: Ref, svg: &str) -> Result<Ref, String> {
    let (tree, options) = pdf_source(svg)?;
    let (chunk, graphic) =
        svg2pdf::to_chunk(&tree, options).map_err(|why| format!("encoding PDF page: {why}"))?;
    if pdf.len().saturating_add(chunk.len()) > MAX_BYTES {
        return Err(TOO_LARGE.into());
    }
    let mut ids = HashMap::new();
    chunk.renumber_into(pdf, |old| *ids.entry(old).or_insert_with(|| next.bump()));
    let graphic = ids.get(&graphic).ok_or("missing PDF page graphics")?;
    let width = tree.size().width();
    let height = tree.size().height();
    let page_id = next.bump();
    let stream = next.bump();
    let name = Name(b"Board");
    let mut page = pdf.page(page_id);
    page.parent(parent)
        .media_box(Rect::new(0., 0., width, height))
        .contents(stream);
    page.resources().x_objects().pair(name, *graphic);
    page.finish();
    let mut content = Content::new();
    content
        .transform([width, 0., 0., height, 0., 0.])
        .x_object(name);
    pdf.stream(stream, &content.finish());
    Ok(page_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn failed_batches_identify_the_bad_layer_and_release_the_destination() {
        use super::super::Size;
        let mut document = Document::starter();
        Arc::make_mut(&mut document.pages[0].layers[1])
            .bounds
            .height = 9_000.;
        let directory = tempfile::tempdir().expect("export folder");
        let archive = directory.path().join("assets.zip");
        let pages = directory.path().join("pages.pdf");
        for bad in ["missing-board", "event"] {
            let export = Export {
                page: "posters",
                layers: &["listing".into(), bad.into()],
                size: Size::Scale(1.),
            };
            let zip = export.save_zip(&document, &archive, Format::Svg, None, "");
            let pdf = export.save_multipage(&document, &pages);
            for result in [zip, pdf] {
                let error = result.expect_err("the last board is missing or oversized");
                assert!(
                    error.contains(bad),
                    "{bad} missing from diagnostic: {error}"
                );
            }
            assert_eq!(
                directory.path().read_dir().expect("empty folder").count(),
                0
            );
        }
        let one = Export {
            page: "posters",
            layers: &["listing".into()],
            size: Size::Scale(1.),
        };
        one.save_zip(&document, &archive, Format::Svg, None, "")
            .expect("retry archive");
        one.save_multipage(&document, &pages).expect("retry pages");
        directory.close().expect("release temporary files");
    }

    #[test]
    fn the_board_picker_follows_page_order_and_only_narrows_for_visible_top_level_boards() {
        let mut document = Document::starter();
        let page = &mut document.pages[0];
        assert_eq!(board_ids(page, &[]), ["listing", "event"]);
        assert_eq!(
            board_ids(page, &["event".into(), "listing".into()]),
            ["listing", "event"]
        );
        assert_eq!(
            board_ids(page, &["cover".into(), "event".into()]),
            ["event"]
        );
        assert_eq!(
            board_ids(page, &["cover".into(), "price".into()]),
            ["listing", "event"]
        );
        Arc::make_mut(&mut page.layers[1]).hidden = true;
        assert_eq!(board_ids(page, &["event".into()]), ["listing"]);
    }
}
