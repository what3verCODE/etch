use etch_core::{
    document::{Document, new_id},
    protocol::{Action, Actor, Write},
};
use etch_exchange::{Export, Format, Size, penpot, portable, svg};
use std::{
    ffi::OsString,
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
};

pub const HELP: &str =
    "etch [--profile DIR] [--role designer|agent|commenter|viewer|spectator] [COMMAND]
  --document ID [--page ID | --layer ID]  open a document, a page or a specific layer
  --thread LINK                       open an etch:// comment at its current position
  LINK                                open a copied etch:// page, board or comment link
  FILE.etch | FILE.penpot             preview in a window before creating a copy
  --benchmark                         open the 10,100-layer scene
  --measure                           run the route on --benchmark or --document ID --layer ID
  --measure-open                      report startup timings and close without editing
  mcp                                 run an MCP stdio client
  serve                               start the local document service
  import FILE.penpot [--file ID]      preview the import or list files when a choice is required
         [--library FILE.penpot ...]  supply a missing Penpot library (repeat for more archives)
  import FILE.svg                     preview an editable SVG board
  import FILE.etch                    preview an independent editable copy
         [--apply [--project ID] [--accept-losses]]  create a new editable document
  export OUT.etch --document ID       save all pages and media, excluding history and access
  export OUT.zip --document ID --page ID --presets [--layer ID ...]
  export OUT --document ID --page ID [--layer ID ...]
         [--scale N | --width PX [--height PX] | --height PX] [--quality 1..100]
         [--format png|jpg|webp|svg|pdf [--suffix TEXT]]
         [--multipage]                one top-level board per PDF page
    Use .png, .jpg, .jpeg, .webp, .svg or .pdf for a page or combined selection.
    Repeat --layer for multiple objects. Use OUT.zip with --format for separate files.
    --presets uses saved export settings from selected layers or all visible layers on the page.
    Omit size, format, suffix, quality and --multipage when using --presets.
    For --multipage, omit --layer for all visible boards or list board IDs in page order.
    One dimension preserves proportions. JPEG defaults to quality 95, WebP to lossless.";

pub fn run(
    cmd: &str,
    mut args: impl Iterator<Item = OsString>,
    profile: PathBuf,
    actor: Actor,
) -> Result<(), String> {
    let path = PathBuf::from(args.next().ok_or("expected file path")?);
    if cmd == "import" {
        let mut selected = None;
        let mut libraries = Vec::new();
        let mut project = None;
        let mut apply = false;
        let mut losses = false;
        while let Some(flag) = args.next() {
            match flag.to_str() {
                Some("--file") if selected.is_none() => selected = Some(value(args.next())?),
                Some("--library") => {
                    let library = PathBuf::from(args.next().ok_or("expected library path")?);
                    if libraries.len() >= penpot::MAX_LIBRARIES
                        || libraries.contains(&library)
                        || library == path
                    {
                        return Err("duplicate or excessive library archive".into());
                    }
                    libraries.push(library);
                }
                Some("--project") if project.is_none() => project = Some(value(args.next())?),
                Some("--file" | "--project") => {
                    return Err("select only one file and project".into());
                }
                Some("--apply") => apply = true,
                Some("--accept-losses") => losses = true,
                _ => return Err("unknown import option, see --help".into()),
            }
        }
        if !apply && (losses || project.is_some()) {
            return Err("--project and --accept-losses require --apply".into());
        }
        let source =
            BufReader::new(File::open(&path).map_err(|e| format!("cannot open import: {e}"))?);
        let is_svg = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
        let is_etch = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("etch"));
        if (is_svg || is_etch) && !libraries.is_empty() {
            return Err("--library applies only to Penpot archives".into());
        }
        if (is_svg || is_etch) && selected.is_some() {
            return Err("--file applies only to Penpot archives".into());
        }
        let (document, report, warnings) = if is_etch {
            let preview = portable::read(source)?;
            (
                preview.document,
                serde_json::to_string(&preview.report),
                !preview.report.issues.is_empty(),
            )
        } else if is_svg {
            let name = path
                .file_stem()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or("SVG");
            let preview = svg::read(source, name)?;
            (
                preview.document,
                serde_json::to_string(&preview.report),
                !preview.report.issues.is_empty(),
            )
        } else {
            let package = penpot::Package::open(source)?;
            if selected.is_none() && package.default_file().is_none() {
                let choices =
                    serde_json::json!({"selection_required": true, "files": package.files()});
                println!("{choices}");
                if apply {
                    return Err("select a document with --file ID before importing".into());
                }
                return Ok(());
            }
            let sources = open_libraries(&libraries)?;
            let preview = package.preview_with_libraries(selected.as_deref(), sources)?;
            (
                preview.document,
                serde_json::to_string(&preview.report),
                !preview.report.issues.is_empty(),
            )
        };
        let report = report.map_err(|e| e.to_string())?;
        println!("{report}");
        if !apply {
            return Ok(());
        }
        if !losses && warnings {
            return Err(
                "import has limitations, review the report before using --accept-losses".into(),
            );
        }
        import_document(profile, actor, document, project)?;
    } else {
        export(&path, args, profile, actor)?;
    }
    Ok(())
}

/// Открывает только перечисленные пользователем экспорты после выбора основного документа.
fn open_libraries(paths: &[PathBuf]) -> Result<Vec<BufReader<File>>, String> {
    paths
        .iter()
        .map(|file| {
            File::open(file)
                .map(BufReader::new)
                .map_err(|why| format!("cannot open library: {why}"))
        })
        .collect()
}

fn import_document(
    profile: PathBuf,
    actor: Actor,
    document: Document,
    project: Option<String>,
) -> Result<(), String> {
    let mut client = etch_server::connect(profile, actor)?;
    let receipt = client.write(Write {
        document: document.id.clone(),
        key: new_id(),
        action: Action::Create { document, project },
    })?;
    println!(
        "{}",
        serde_json::to_string(&receipt).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn value(arg: Option<OsString>) -> Result<String, String> {
    arg.ok_or("missing value")?
        .into_string()
        .map_err(|_| "invalid value".into())
}

fn read_for_export(profile: PathBuf, actor: Actor, id: &str) -> Result<Document, String> {
    let mut client = etch_server::connect(profile, actor)?;
    if !client.identity()?.role.can_inspect() {
        return Err("forbidden: export requires inspection access".into());
    }
    Ok(std::sync::Arc::unwrap_or_clone(client.read(id)?).document)
}

fn export_copy(
    path: &Path,
    mut args: impl Iterator<Item = OsString>,
    profile: PathBuf,
    actor: Actor,
) -> Result<(), String> {
    let option = args.next();
    let id = value(args.next())?;
    if option.as_deref() != Some(std::ffi::OsStr::new("--document")) || args.next().is_some() {
        return Err("expected export OUT.etch --document ID".into());
    }
    let report = portable::save(&read_for_export(profile, actor, &id)?, path)?;
    println!(
        "{}",
        serde_json::to_string(&report).map_err(|why| why.to_string())?
    );
    Ok(())
}

fn export(
    path: &Path,
    mut args: impl Iterator<Item = OsString>,
    profile: PathBuf,
    actor: Actor,
) -> Result<(), String> {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("etch"))
    {
        return export_copy(path, args, profile, actor);
    }
    let mut multipage = false;
    let mut presets = false;
    let mut document = None;
    let mut page = None;
    let mut layers = Vec::new();
    let mut scale = None;
    let mut width = None;
    let mut height = None;
    let mut quality = None;
    let mut format: Option<Format> = None;
    let mut suffix = None;
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--document") => document = Some(value(args.next())?),
            Some("--page") => page = Some(value(args.next())?),
            Some("--layer") => layers.push(value(args.next())?),
            Some("--multipage") if !multipage => multipage = true,
            Some("--presets") if !presets => presets = true,
            Some("--width") => width = Some(dimension(args.next())?),
            Some("--height") => height = Some(dimension(args.next())?),
            Some("--format") => format = Some(value(args.next())?.parse()?),
            Some("--suffix") => suffix = Some(value(args.next())?),
            Some("--quality") => quality = Some(compression(args.next())?),
            Some("--scale") => scale = Some(factor(args.next())?),
            _ => return Err("unknown export option, see --help".into()),
        }
    }
    let size = match (scale, width, height) {
        (scale, None, None) => Size::Scale(scale.unwrap_or(1.)),
        (None, Some(w), None) => Size::Width(w),
        (None, None, Some(h)) => Size::Height(h),
        (None, Some(w), Some(h)) => Size::Exact(w, h),
        _ => return Err("choose --scale or pixel dimensions".into()),
    };
    let document = document.ok_or("expected --document ID")?;
    let export = Export {
        page: page.as_deref().ok_or("expected --page ID")?,
        layers: &layers,
        size,
    };
    let archive = path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("zip"));
    if presets {
        if !archive {
            return Err("--presets requires a .zip destination".into());
        }
        if multipage
            || scale.is_some()
            || width.is_some()
            || height.is_some()
            || quality.is_some()
            || suffix.is_some()
            || format.is_some()
        {
            return Err("--presets cannot be combined with manual size, format, quality, suffix or --multipage".into());
        }
        let document = read_for_export(profile, actor, &document)?;
        return etch_exchange::save_presets(&document, export.page, export.layers, path);
    }
    let format = if archive {
        if layers.is_empty() {
            return Err("expected --layer ID for a ZIP archive".into());
        }
        format.ok_or("expected --format for a ZIP archive")?
    } else {
        if format.is_some() || suffix.is_some() {
            return Err("--format and --suffix require a ZIP archive".into());
        }
        Format::from_path(path)?
    };
    if quality.is_some() && !format.supports_quality() {
        return Err("--quality is only available for JPEG and WebP".into());
    }
    if multipage && (archive || format != Format::Pdf) {
        return Err("--multipage requires a .pdf destination".into());
    }
    let document = read_for_export(profile, actor, &document)?;
    if multipage {
        export.save_multipage(&document, path)
    } else if archive {
        export.save_zip(
            &document,
            path,
            format,
            quality,
            suffix.as_deref().unwrap_or_default(),
        )
    } else {
        export.save(&document, path, quality)
    }
}

fn compression(arg: Option<OsString>) -> Result<u8, String> {
    value(arg)?
        .parse()
        .ok()
        .filter(|q| (1..=100).contains(q))
        .ok_or_else(|| "expected quality from 1 to 100".into())
}

fn factor(arg: Option<OsString>) -> Result<f32, String> {
    let n: f32 = value(arg)?.parse().map_err(|_| "expected numeric scale")?;
    if !n.is_finite() || n <= 0. {
        return Err("expected a positive, finite scale".into());
    }
    Ok(n)
}

fn dimension(arg: Option<OsString>) -> Result<u16, String> {
    let pixels = value(arg)?
        .parse()
        .map_err(|_| "expected a size in pixels")?;
    if (1..=8192).contains(&pixels) {
        Ok(pixels)
    } else {
        Err("expected a size from 1 to 8192 pixels".into())
    }
}
