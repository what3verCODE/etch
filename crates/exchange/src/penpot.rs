mod archive;
mod component;
mod constraints;
mod effects;
mod exports;
mod external;
mod gradient;
mod grid;
mod layout;
mod legacy;
mod prototype;
mod recovery;
mod scopes;
mod shape;
mod strokes;
mod svg;
mod tokens;
mod typography;

use archive::Archive;
use etch_core::document::{Document, Layer, Page, PluginData, new_id, valid_id};
use etch_core::media::{self, Raster};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    io::{Read, Seek},
    sync::Arc,
};

/// Число дополнительных файлов в одном документе с учётом основного файла.
pub const MAX_LIBRARIES: usize = 127;

const ROOT: &str = "00000000-0000-0000-0000-000000000000";

#[derive(Clone, Debug, Serialize)]
pub struct Issue {
    pub page: Option<String>,
    pub layer: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub source: String,
    pub name: String,
    pub files: Vec<String>,
    pub pages: usize,
    pub layers: usize,
    pub images: usize,
    pub typographies: usize,
    pub gradients: usize,
    pub boolean_groups: usize,
    pub masks: usize,
    pub shadows: usize,
    pub blurs: usize,
    pub svg_definitions: usize,
    pub themes: usize,
    pub tokens: usize,
    pub bound_layers: usize,
    pub saved_paints: usize,
    pub saved_families: usize,
    pub libraries: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub library_links: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub external_libraries: Arc<BTreeMap<String, etch_core::library::ExternalLibrary>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub remapped_ids: BTreeMap<String, BTreeMap<String, String>>,
    pub components: usize,
    pub instances: usize,
    pub linked_layers: usize,
    pub interactions: usize,
    pub flows: usize,
    pub guides: usize,
    pub grids: usize,
    pub exports: usize,
    pub plugin_data: usize,
    pub issues: Vec<Issue>,
}

pub struct Preview {
    pub document: Document,
    pub report: Report,
}

/// Читает бинарный экспорт Penpot v1 или ZIP v3 без извлечения файлов на диск.
///
/// # Errors
/// Returns an error for an invalid manifest, broken layer tree, or unsafe archive size.
pub fn read(reader: impl Read + Seek, selected: Option<&str>) -> Result<Preview, String> {
    Package::open(reader)?.preview(selected)
}

/// A Penpot source held open while the user picks a file by ID.
pub struct Package<R> {
    archive: Archive<R>,
    manifest: Manifest,
}

impl<R: Read + Seek> Package<R> {
    /// # Errors
    /// Rejects an unreadable or invalid Penpot archive.
    pub fn open(reader: R) -> Result<Self, String> {
        let mut archive = Archive::open(reader)?;
        let mut manifest: Manifest = archive.json("manifest.json")?;
        if manifest.version != 1 || manifest.kind != "penpot/export-files" {
            return Err(format!(
                "unsupported Penpot manifest version {}",
                manifest.version
            ));
        }
        let mut ids = std::collections::HashSet::new();
        if manifest.files.is_empty() {
            return Err("invalid or duplicate file identifier".into());
        }
        let libraries: std::collections::HashSet<_> = manifest
            .relations
            .iter()
            .map(|(_, library)| library.as_str())
            .collect();
        for file in &mut manifest.files {
            if !valid_id(&file.id) || !ids.insert(file.id.as_str()) {
                return Err("invalid or duplicate file identifier".into());
            }
            if file.name.trim().is_empty() || file.name.len() > 512 {
                return Err("invalid file name in Penpot manifest".into());
            }
            file.library = libraries.contains(file.id.as_str());
        }
        Ok(Self { archive, manifest })
    }

    #[must_use]
    pub fn files(&self) -> &[FileInfo] {
        &self.manifest.files
    }

    /// Возвращает единственный основной документ, если выбор однозначен.
    #[must_use]
    pub fn default_file(&self) -> Option<&FileInfo> {
        self.manifest.default_file()
    }

    /// # Errors
    /// Returns an error if the requested file or its contents cannot be imported.
    pub fn preview(self, selected: Option<&str>) -> Result<Preview, String> {
        self.preview_with_libraries(selected, Vec::new())
    }

    /// Отложенные библиотеки из манифеста. Привязка проверяется для выбранного файла.
    #[must_use]
    pub fn external_libraries(&self) -> &[ExternalInfo] {
        &self.manifest.external_libraries
    }

    /// Дополнительный файл можно указать и для старой связи без записи externalLibraries.
    #[must_use]
    pub fn needs_libraries(&self) -> bool {
        !self.manifest.external_libraries.is_empty()
            || self
                .manifest
                .relations
                .iter()
                .any(|(_, id)| !self.manifest.files.iter().any(|file| file.id == *id))
    }

    /// Читает поставщиков из явно выбранных архивов до создания документа.
    ///
    /// # Errors
    /// Возвращает ошибку для несовместимого или неоднозначного источника.
    pub fn preview_with_libraries(
        mut self,
        selected: Option<&str>,
        libraries: Vec<R>,
    ) -> Result<Preview, String> {
        let file = match selected {
            Some(id) => self
                .manifest
                .files
                .iter()
                .find(|file| file.id == id)
                .ok_or("file ID absent from export")?,
            None => self
                .manifest
                .default_file()
                .ok_or("select a file ID from the export")?,
        };
        let id = file.id.clone();
        if !libraries.is_empty() {
            external::attach(&mut self, &id, libraries)?;
        }
        let selected = self
            .manifest
            .files
            .iter()
            .find(|f| f.id == id)
            .ok_or("missing selected document")?;
        preview(&mut self.archive, &self.manifest, selected)
    }
}

fn preview(
    archive: &mut Archive<impl Read + Seek>,
    manifest: &Manifest,
    file: &FileInfo,
) -> Result<Preview, String> {
    let names = manifest
        .files
        .iter()
        .map(|f| f.id.clone())
        .collect::<Vec<_>>();
    let mut report = Report {
        source: file.id.clone(),
        name: file.name.clone(),
        files: names,
        pages: 0,
        layers: 0,
        images: 0,
        typographies: 0,
        gradients: 0,
        boolean_groups: 0,
        masks: 0,
        shadows: 0,
        blurs: 0,
        svg_definitions: 0,
        themes: 0,
        tokens: 0,
        bound_layers: 0,
        saved_paints: 0,
        saved_families: 0,
        libraries: Vec::new(),
        library_links: manifest.library_links.clone(),
        external_libraries: Arc::default(),
        remapped_ids: BTreeMap::new(),
        components: 0,
        instances: 0,
        linked_layers: 0,
        interactions: 0,
        flows: 0,
        guides: 0,
        grids: 0,
        exports: 0,
        plugin_data: 0,
        issues: Vec::new(),
    };
    let mut document = Document::new(&new_id(), &file.name, Vec::new());
    let files = dependencies(file, manifest, &mut report)?;
    let mut paths = archive.paths(&files)?;
    let mut colors = ColorIds::new();
    let mut sources = Vec::new();
    for source in files {
        let entries = paths
            .remove(source.id.as_str())
            .ok_or("missing file index")?;
        let contents = read_sources(
            archive,
            &mut report,
            &mut document,
            source,
            entries,
            colors.entry(source.id.clone()).or_default(),
        )?;
        sources.push((source, contents));
    }
    let links = tokens::Links::prepare(
        &mut sources,
        &manifest.relations,
        &mut document,
        &mut report,
    )?;
    let values = document.tokens.resolve()?;
    report.themes = document.tokens.themes.len();
    report.tokens = values.0.len();
    let mut aliases = recovery::Aliases::prepare(&sources, &mut report);
    let mut scopes = Vec::new();
    for (file, contents) in sources {
        let start = document.pages.len();
        let mut scope = scopes::Scope {
            file,
            colors: &colors,
            pages: start..start + contents.pages.len(),
            owners: HashMap::new(),
        };
        let pages = build_pages(
            archive,
            &mut report,
            &document,
            contents,
            &mut scope,
            &values,
            &mut aliases,
        )?;
        document.pages.extend(pages);
        scopes.push(scope);
    }
    scopes::separate(&mut document, &scopes, &mut report);
    links.attach(&mut document, &values, &mut report);
    component::link(&mut document, &mut report);
    report.pages = document.pages.len();
    report.flows = document.pages.iter().map(|p| p.flows.len()).sum();
    report.guides = document.pages.iter().map(|p| p.guides.len()).sum();
    report.images = document.images.len();
    report.typographies = document.typographies.len();
    document.external_libraries = Arc::clone(&report.external_libraries);
    document.validate()?;
    Ok(Preview { document, report })
}

fn dependencies<'a>(
    file: &'a FileInfo,
    manifest: &'a Manifest,
    report: &mut Report,
) -> Result<Vec<&'a FileInfo>, String> {
    let mut files = vec![file];
    let mut seen = std::collections::HashSet::from([file.id.as_str()]);
    let mut index = 0;
    while index < files.len() {
        if index > MAX_LIBRARIES {
            return Err("too many linked libraries".into());
        }
        for (consumer, library) in &manifest.relations {
            if consumer != &files[index].id || !seen.insert(library) {
                continue;
            }
            if let Some(dependency) = manifest.files.iter().find(|f| &f.id == library) {
                files.push(dependency);
                report.libraries.push(library.clone());
            }
        }
        index += 1;
    }
    external::collect(&files, manifest, report)?;
    Ok(files)
}

#[derive(Deserialize, Serialize)]
pub struct FileInfo {
    pub id: String,
    pub name: String,
    #[serde(skip_deserializing)]
    pub library: bool,
    #[serde(rename = "tokensSource", skip_serializing)]
    tokens_source: Option<String>,
    #[serde(default, rename = "isShared", skip_serializing)]
    is_shared: bool,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(rename = "type")]
    kind: String,
    version: u32,
    files: Vec<FileInfo>,
    #[serde(default)]
    relations: Vec<(String, String)>,
    #[serde(default, rename = "externalLibraries")]
    external_libraries: Vec<ExternalInfo>,
    #[serde(skip)]
    library_links: BTreeMap<String, String>,
}

#[derive(Deserialize)]
pub struct ExternalInfo {
    pub id: String,
    pub name: Option<String>,
    pub slug: Option<String>,
    #[serde(rename = "usedBy")]
    used_by: Option<Vec<String>>,
}

impl Manifest {
    /// Библиотеки загружаются вместе с потребителем и не требуют отдельного выбора.
    fn default_file(&self) -> Option<&FileInfo> {
        let mut roots = self.files.iter().filter(|file| !file.library);
        let file = roots.next()?;
        roots.next().is_none().then_some(file)
    }
}

impl Report {
    fn plugin_fields(
        &mut self,
        data: &Value,
        page: Option<&str>,
        layer: Option<&str>,
    ) -> Option<Arc<PluginData>> {
        if data.is_null() || data.as_object().is_some_and(serde_json::Map::is_empty) {
            return None;
        }
        if let Ok(fields) = PluginData::deserialize(data) {
            self.plugin_data += 1;
            Some(Arc::new(fields))
        } else {
            self.warn(page, layer, "Некорректные данные pluginData пропущены");
            None
        }
    }

    fn unsupported_plugin_fields(&mut self, data: &Value, id: &str) {
        if !data.is_null() && data.as_object().is_none_or(|fields| !fields.is_empty()) {
            self.warn(
                None,
                None,
                &format!("Данные pluginData ресурса {id} не перенесены"),
            );
        }
    }

    fn warn(&mut self, page: Option<&str>, layer: Option<&str>, reason: &str) {
        self.issues.push(Issue {
            page: page.map(str::to_owned),
            layer: layer.map(str::to_owned),
            reason: reason.into(),
        });
    }
}

#[derive(Default)]
struct SourcePage {
    metadata: Option<Value>,
    // Keep an index of ZIP paths. Parse only the current ancestors and one child at a time.
    shapes: HashMap<String, String>,
}

/// Расширение файла объекта в каталоге Penpot.
fn image_extension(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

fn read_image(
    archive: &mut Archive<impl Read + Seek>,
    path: &str,
    id: &str,
) -> Result<Raster, String> {
    let meta: Value = archive.json(path)?;
    if meta["id"] != id {
        return Err("media identifier mismatch".into());
    }
    let object = meta["mediaId"]
        .as_str()
        .filter(|id| valid_id(id))
        .ok_or("missing storage object")?;
    let info: Value = archive.related_json(path, &format!("objects/{object}.json"))?;
    if info["id"] != object {
        return Err("object identifier mismatch".into());
    }
    let mime = meta["mtype"].as_str().ok_or("missing image MIME type")?;
    let ext = image_extension(mime).ok_or_else(|| format!("unsupported media type {mime}"))?;
    let bytes = archive.related_bytes(
        path,
        &format!("objects/{object}.{ext}"),
        media::MAX_BYTES as u64,
    )?;
    let image = Raster::from_bytes(&bytes)?;
    if image.mime() != mime
        || info["size"]
            .as_u64()
            .is_some_and(|s| s != bytes.len() as u64)
    {
        return Err("image metadata mismatch".into());
    }
    Ok(image)
}

#[derive(Default)]
struct SourceFile {
    pages: BTreeMap<String, SourcePage>,
    components: HashMap<String, component::Main>,
    tokens: etch_core::tokens::Library,
    dormant: etch_core::tokens::Library,
    token_source: Option<String>,
    missing_source: Option<String>,
}

type ColorIds = BTreeMap<String, BTreeMap<String, String>>;

fn read_sources(
    archive: &mut Archive<impl Read + Seek>,
    report: &mut Report,
    document: &mut Document,
    file: &FileInfo,
    entries: Vec<String>,
    colors: &mut BTreeMap<String, String>,
) -> Result<SourceFile, String> {
    let mut data: FileInfo = archive.json(&format!("files/{}.json", file.id))?;
    if let Some(source) = &mut data.tokens_source
        && let Some(alias) = report.library_links.get(source)
    {
        source.clone_from(alias);
    }
    if data.id != file.id || data.name != file.name {
        return Err("file metadata disagrees with manifest".into());
    }
    let missing_source = pending_source(&data, file, report);
    let mut result = SourceFile {
        missing_source,
        tokens: tokens::read(archive, &data, report)?,
        token_source: data.tokens_source.filter(|id| *id != file.id),
        ..SourceFile::default()
    };
    let pages = &mut result.pages;
    let prefix = format!("files/{}/", file.id);
    let mut resources = BTreeMap::<String, usize>::new();
    for path in entries {
        let Some(suffix) = path
            .strip_prefix(&prefix)
            .and_then(|s| s.strip_suffix(".json"))
        else {
            continue;
        };
        let parts: Vec<_> = suffix.split('/').collect();
        match parts.as_slice() {
            ["pages", id] if valid_id(id) => {
                let source = pages.entry((*id).into()).or_default();
                source.metadata = Some(archive.json(&path)?);
            }
            ["pages", page, id] if valid_id(id) && valid_id(page) => {
                pages
                    .entry((*page).into())
                    .or_default()
                    .shapes
                    .insert((*id).into(), path);
            }
            ["pages", ..] => return Err("invalid page entry".into()),
            ["components", id] if valid_id(id) => {
                let raw: Value = archive.json(&path)?;
                report.unsupported_plugin_fields(&raw["pluginData"], id);
                component::register(&raw, id, &file.id, &mut result.components, report)?;
            }
            ["colors", id] if valid_id(id) => {
                let raw: Value = archive.json(&path)?;
                register_color(&raw, id, document, report, colors)?;
            }
            ["typographies", id] if valid_id(id) => {
                let raw: Value = archive.json(&path)?;
                report.unsupported_plugin_fields(&raw["pluginData"], id);
                typography::register(&raw, id, &file.id, document, report)?;
            }
            ["plugin-data"] => {
                let raw: Value = archive.json(&path)?;
                if report.source == file.id {
                    document.plugin_data = report.plugin_fields(&raw, None, None);
                } else {
                    report.unsupported_plugin_fields(&raw, &file.id);
                }
            }
            ["media", id] if valid_id(id) => match read_image(archive, &path, id) {
                Ok(image) => {
                    // Слои адресуют ресурс по ID без указания файла-источника.
                    if let Some(existing) = document.images.get(*id) {
                        if **existing != image {
                            return Err(format!("conflicting images with ID {id}"));
                        }
                    } else {
                        document.images.insert((*id).into(), Arc::new(image));
                    }
                }
                Err(reason) => report.warn(
                    None,
                    None,
                    &format!("Изображение {id} недоступно. {reason}"),
                ),
            },
            ["tokens"] if result.missing_source.is_some() => {
                result.tokens = tokens::dormant(&archive.json(&path)?, &result.tokens, report);
            }
            ["tokens"] if result.token_source.is_some() => {
                result.dormant = tokens::dormant(&archive.json(&path)?, &result.tokens, report);
            }
            ["tokens" | "tokens-status"] | ["thumbnails", ..] | [] => (),
            [kind, ..] => *resources.entry((*kind).into()).or_default() += 1,
        }
    }
    for (kind, count) in resources {
        report.warn(
            None,
            None,
            &format!("Ресурсы {kind} не перенесены ({count})"),
        );
    }
    result.check_mains(report);
    Ok(result)
}

fn pending_source(data: &FileInfo, file: &FileInfo, report: &mut Report) -> Option<String> {
    data.tokens_source.as_ref().and_then(|id| {
        let pending = Arc::make_mut(&mut report.external_libraries).get_mut(id)?;
        pending.used_by.insert(file.id.clone());
        pending.token_users.insert(file.id.clone());
        Some(id.clone())
    })
}

fn register_color(
    raw: &Value,
    id: &str,
    document: &mut Document,
    report: &mut Report,
    keys: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    report.unsupported_plugin_fields(&raw["pluginData"], id);
    if raw["id"] != id {
        return Err(format!("invalid color ID {id}"));
    }
    if let (Some(name), Some(color)) = (raw["name"].as_str(), raw["color"].as_str())
        && etch_core::document::rgb(&shape::hex_color(color)).is_some()
        && raw["gradient"].is_null()
        && raw["image"].is_null()
    {
        let name = raw["path"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map_or_else(|| name.to_owned(), |p| format!("{p}/{name}"));
        let paint = etch_core::document::NamedColor {
            name,
            color: shape::hex_color(color),
            opacity: raw
                .get("opacity")
                .map_or(Some(1.), shape::number)
                .ok_or("invalid color opacity")?,
        };
        let key = if document.colors.contains_key(id) {
            new_id()
        } else {
            id.to_owned()
        };
        if keys.insert(id.to_owned(), key.clone()).is_some() {
            return Err(format!("conflicting color ID {id}"));
        }
        Arc::make_mut(&mut document.colors).insert(key, paint);
    } else {
        report.warn(None, None, &format!("Не удалось перенести образец {id}"));
    }
    Ok(())
}

fn build_pages(
    archive: &mut Archive<impl Read + Seek>,
    report: &mut Report,
    document: &Document,
    source_file: SourceFile,
    scope: &mut scopes::Scope<'_>,
    tokens: &etch_core::tokens::Resolved,
    names: &mut HashMap<(String, String), recovery::Aliases>,
) -> Result<Vec<Page>, String> {
    let mut interactions = HashMap::new();
    let mut ordered = BTreeMap::new();
    let file = scope.file;
    for (id, source) in source_file.pages {
        let aliases = names
            .remove(&(file.id.clone(), id.clone()))
            .unwrap_or_default();
        let mut meta = source
            .metadata
            .ok_or_else(|| format!("missing page {id}"))?;
        aliases.page(&mut meta);
        if meta["id"] != id {
            return Err("page identifier mismatch".into());
        }
        let index = meta["index"].as_u64().ok_or("missing page index")?;
        let mut page = Page::new(&id, meta["name"].as_str().ok_or("missing page name")?);
        page.plugin_data = report.plugin_fields(&meta["pluginData"], Some(&id), None);
        if report.source != file.id {
            page.name = format!("{} · {}", file.name, page.name);
        }
        if let Some(background) = meta["background"]
            .as_str()
            .or_else(|| meta["options"]["background"].as_str())
        {
            page.background = shape::hex_color(background);
        }
        let mut tree = Tree {
            typesetter: etch_core::text::Typesetter::default(),
            mains: &source_file.components,
            aliases: &aliases,
            owners: &mut scope.owners,
            missing_source: source_file.missing_source.as_deref(),
            page: &id,
            images: &document.images,
            colors: scope.colors,
            file: &scope.file.id,
            styles: &document.typographies,
            tokens,
            archive,
            interactions: &mut interactions,
            shapes: source.shapes,
            report,
        };
        let root = tree.read_layer(ROOT)?;
        tree.report
            .unsupported_plugin_fields(&root["pluginData"], &id);
        page.layers = tree.children(&root, shape::Frame::default(), 0)?;
        tree.recover_missing_parents(&mut page)?;
        prototype::flows(&meta, &mut page, report);
        guides(&meta, &mut page, report);
        if ordered.insert(index, page).is_some() {
            return Err("duplicate page index".into());
        }
    }
    let mut pages: Vec<_> = ordered.into_values().collect();
    prototype::resolve(&mut pages, interactions, report);
    Ok(pages)
}

fn guides(meta: &Value, page: &mut Page, report: &mut Report) {
    use etch_core::document::{Axis, Guide, Kind};
    use etch_core::scene::Scene;
    let raw = meta
        .get("guides")
        .unwrap_or_else(|| &meta["options"]["guides"]);
    if raw.is_null() {
        return;
    }
    let Some(map) = raw.as_object() else {
        report.warn(Some(&page.id), None, "Неверный формат направляющих");
        return;
    };
    let mut scene = None;
    for (id, source) in map {
        let guide = (|| {
            if source["id"] != *id || !valid_id(id) {
                return None;
            }
            let axis = Axis::deserialize(&source["axis"]).ok()?;
            let mut position = shape::number(&source["position"])?;
            let board = source["frameId"].as_str().filter(|id| *id != ROOT);
            if let Some(target) = board {
                let item = scene.get_or_insert_with(|| Scene::new(page)).get(target)?;
                if !matches!(item.layer.kind, Kind::Board { .. }) {
                    return None;
                }
                position -= match axis {
                    Axis::X => item.bounds.x,
                    Axis::Y => item.bounds.y,
                };
            }
            Some(Guide {
                id: id.clone(),
                axis,
                position,
                board: board.map(str::to_owned),
                color: source["color"].as_str().map(shape::hex_color),
            })
        })();
        if let Some(guide) = guide {
            page.guides.push(guide);
        } else {
            report.warn(
                Some(&page.id),
                None,
                &format!("Направляющую {id} не удалось перенести"),
            );
        }
    }
}

struct Tree<'a, R> {
    typesetter: etch_core::text::Typesetter,
    mains: &'a HashMap<String, component::Main>,
    aliases: &'a recovery::Aliases,
    owners: &'a mut HashMap<String, scopes::Owner>,
    missing_source: Option<&'a str>,
    tokens: &'a etch_core::tokens::Resolved,
    page: &'a str,
    archive: &'a mut Archive<R>,
    images: &'a BTreeMap<String, Arc<Raster>>,
    colors: &'a ColorIds,
    file: &'a str,
    styles: &'a etch_core::text::Styles,
    interactions: &'a mut HashMap<String, Value>,
    shapes: HashMap<String, String>,
    report: &'a mut Report,
}

impl<R: Read + Seek> Tree<'_, R> {
    fn read_layer(&mut self, id: &str) -> Result<Value, String> {
        let path = self
            .shapes
            .remove(id)
            .ok_or_else(|| format!("missing or repeated layer {id}"))?;
        let shape: Value = self.archive.json(&path)?;
        if shape["id"] != id || (!shape["pageId"].is_null() && shape["pageId"] != self.page) {
            return Err(format!("wrong layer or page identifier in {path}"));
        }
        Ok(shape)
    }

    fn children(
        &mut self,
        source: &Value,
        origin: shape::Frame<'_>,
        depth: u8,
    ) -> Result<Vec<Arc<Layer>>, String> {
        let Some(ids) = source.get("shapes") else {
            return Ok(Vec::new());
        };
        let mut layers = Vec::new();
        for id in ids.as_array().ok_or("malformed children")? {
            if depth >= 24 {
                return Err("layer nesting exceeds limit".into());
            }
            let id = id.as_str().ok_or("missing child ID")?;
            let child = self.read_layer(id)?;
            if child["parentId"] != source["id"] {
                return Err(format!("invalid parent of {id}"));
            }
            layers.push(Arc::new(self.child(id, child, origin, depth + 1)?));
        }
        Ok(layers)
    }

    /// Применяет локальные ID после проверки исходной иерархии страницы.
    fn child(
        &mut self,
        id: &str,
        mut child: Value,
        origin: shape::Frame<'_>,
        depth: u8,
    ) -> Result<Layer, String> {
        let id = self.aliases.local(id);
        self.aliases.layer(&mut child);
        if (!self.report.libraries.is_empty() || !self.report.external_libraries.is_empty())
            && let Some(file) = child["componentFile"]
                .as_str()
                .filter(|file| valid_id(file))
        {
            self.owners.insert(
                id.to_owned(),
                scopes::Owner {
                    file: self
                        .report
                        .library_links
                        .get(file)
                        .cloned()
                        .unwrap_or_else(|| file.to_owned()),
                    component: child["componentId"].as_str().map(str::to_owned),
                },
            );
        }
        if let Some(data) = child.get_mut("interactions")
            && !data.is_null()
            && data.as_array().is_none_or(|events| !events.is_empty())
        {
            self.interactions.insert(id.into(), data.take());
        }
        let mut layer = self.layer(&child, id, origin, depth)?;
        layer.plugin_data =
            self.report
                .plugin_fields(&child["pluginData"], Some(self.page), Some(id));
        self.report.layers += 1;
        Ok(layer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::io::Cursor;
    use zip::{ZipWriter, write::SimpleFileOptions};

    use etch_core::document::{Bounds, Kind};

    pub(super) fn archive(version: u32, children: &[&str], extra: &Value) -> Cursor<Vec<u8>> {
        sample(version, children, extra, &json!({}))
    }

    fn sample(version: u32, children: &[&str], extra: &Value, guides: &Value) -> Cursor<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let mut write = |path: &str, value: Value| {
            zip.start_file(path, SimpleFileOptions::default())
                .expect("zip entry");
            serde_json::to_writer(&mut zip, &value).expect("json");
        };
        write("files/design.json", json!({"id":"design","name":"Афиша"}));
        write(
            "files/design/pages/p.json",
            json!({"id":"p","name":"Страница","index":0,"guides":guides}),
        );
        write(
            &format!("files/design/pages/p/{ROOT}.json"),
            json!({"id":ROOT,"type":"frame","name":"Root","shapes":["outer"]}),
        );
        write(
            "files/design/pages/p/outer.json",
            json!({"id":"outer","type":"frame","name":"Доска","x":220,"y":50,"width":200,"height":120,"parentId":ROOT,"shapes":children,"fills":[{"fillColor":"#FFFFFF"}]}),
        );
        let mut rect = json!({"id":"a","type":"rect","name":"Цена","x":240,"y":87,"width":70,"height":24,"parentId":"outer","fills":[{"fillColor":"#556677"}],"r1":3,"r2":3,"r3":3,"r4":3});
        for (key, value) in extra.as_object().expect("map") {
            rect[key] = value.clone();
        }
        write("files/design/pages/p/a.json", rect);
        write(
            "files/design/pages/p/b.json",
            json!({"id":"b","type":"text","name":"Цена","x":241,"y":90,"width":68,"height":20,"parentId":"outer","content":{"type":"root","children":[{"type":"paragraph-set","children":[{"type":"paragraph","children":[{"text":"100 ₽","fontSize":"15","fontWeight":"700","fills":[{"fillColor":"#111111"}]}]}]}]}}),
        );
        write(
            "manifest.json",
            json!({"type":"penpot/export-files","version":version,"files":[{"id":"design","name":"Афиша","features":[]}]}),
        );
        zip.finish().expect("archive")
    }

    #[test]
    fn swatches_with_the_same_id_in_two_files_follow_the_declared_owner() {
        let input = linked_archive(true, |path, value| {
            if let Some(owner) = match path {
                "files/lib/pages/ui/button.json" => Some("lib"),
                "files/lib/pages/ui/other.json" => Some("app"),
                _ => None,
            } {
                value["fills"][0]["fillColorRefId"] = json!("brand");
                value["fills"][0]["fillColorRefFile"] = json!(owner);
            }
        });
        let mut zip = ZipWriter::new_append(input).expect("archive");
        for (file, color) in [("lib", "#3344FF"), ("app", "#FF4433")] {
            zip.start_file(
                format!("files/{file}/colors/brand.json"),
                SimpleFileOptions::default(),
            )
            .expect("entry");
            serde_json::to_writer(
                &mut zip,
                &json!({"id":"brand","name":"Brand","color":color}),
            )
            .expect("color");
        }
        let preview = read(zip.finish().expect("zip"), None).expect("import");
        assert!(preview.report.issues.is_empty());
        let doc = preview.document;
        assert_eq!(doc.colors.len(), 2);
        for (id, color) in [("button", "#3344FF"), ("other", "#FF4433")] {
            let layer = doc.layer(id).expect("button");
            assert_eq!(doc.colors[&layer.fill_color_ref].color, color);
        }
    }

    #[test]
    fn equal_swatches_remain_independent_after_reopening_and_editing() {
        use etch_core::{edit::Operation, scene::Scene};
        let input = archive(
            1,
            &["a", "b"],
            &json!({"fills":[{"fillColor":"#112233","fillColorRefId":"brand","fillColorRefFile":"design"}]}),
        );
        let mut zip = ZipWriter::new_append(input).expect("open archive");
        for key in ["brand", "accent"] {
            zip.start_file(
                format!("files/design/colors/{key}.json"),
                SimpleFileOptions::default(),
            )
            .expect("entry");
            serde_json::to_writer(
                &mut zip,
                &json!({"id":key,"name":key,"path":"UI","color":"#112233"}),
            )
            .expect("color");
        }
        let preview = read(zip.finish().expect("zip"), None).expect("import");
        assert!(preview.report.issues.is_empty());
        let folder = tempfile::tempdir().expect("folder");
        let path = folder.path().join("colors.etch");
        crate::portable::save(&preview.document, &path).expect("save");
        let doc = crate::portable::read(std::fs::File::open(path).expect("file"))
            .expect("open")
            .document;
        assert_eq!(doc.colors["brand"].name, "UI/brand");
        let ops: Vec<Operation> = serde_json::from_value(json!([
            {"op":"set","id":"b","fields":{"fill_color_ref":"accent"}},
            {"op":"set_color","id":"brand","color":{"name":"Brand","color":"#ABCDEF"}}
        ]))
        .expect("operations");
        let changed = doc.apply(&ops).expect("edit");
        let scene =
            Scene::for_document(&changed.document, &changed.document.pages[0]).expect("render");
        assert_eq!(scene.get("a").expect("linked").layer.fill, "#ABCDEF");
        assert_eq!(scene.get("b").expect("independent").layer.fill, "#112233");
        let detach = serde_json::from_value::<Operation>(json!({
            "op":"set", "id":"a", "fields":{"fill_opacity":0.4}
        }))
        .expect("change opacity");
        let detached = changed.document.apply(&[detach]).expect("detach").document;
        let layer = detached.layer("a").expect("local paint");
        assert_eq!(layer.fill_color_ref, "");
        assert_eq!(layer.fill, "#ABCDEF");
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
    fn plugin_data_remains_opaque_through_edit_and_portable_copy() {
        let marker = json!({"plugin/acme":{"id":"0023","payload":"<a href='test'>проверка</a>"},
            "shared/labels":{"role":"Подпись"}});
        let input = linked_archive(true, |path, value| {
            if matches!(
                path,
                "files/app/pages/page/label.json" | "files/app/pages/page.json"
            ) {
                value["pluginData"] = marker.clone();
            }
        });
        let preview = read(input, None).expect("with opaque fields");
        let page = &preview.document.pages[0];
        let raw = serde_json::to_value(page).expect("page");
        assert_eq!(raw["plugin_data"], marker);
        assert!(raw["layers"][0].get("plugin_data").is_none());
        let report = serde_json::to_value(&preview.report).expect("import report");
        assert_eq!(report["plugin_data"], 2);
        assert!(!report.to_string().contains("plugin/acme"));
        let doc = preview
            .document
            .apply(&[etch_core::edit::Operation::set(
                "label".into(),
                etch_core::edit::Properties {
                    text: Some("Заказать".into()),
                    ..Default::default()
                },
            )])
            .expect("rename")
            .document;
        let dir = tempfile::tempdir().expect("destination");
        let path = dir.path().join("view.etch");
        crate::portable::save(&doc, &path).expect("export");
        let copy = crate::portable::read(std::fs::File::open(path).expect("copy")).expect("import");
        let label =
            serde_json::to_value(copy.document.layer("label").expect("label")).expect("encode");
        assert_eq!(label["plugin_data"], marker);
        assert_eq!(label["kind"]["text"], "Заказать");
        assert_eq!(copy.document.pages[0], doc.pages[0]);
    }

    #[test]
    fn file_plugin_data_is_saved_once_and_unrepresented_asset_fields_are_reported() {
        let marker = json!({"shared/export":{"purpose":"guide"}});
        let input = linked_archive(true, |path, value| {
            if path == "files/lib/components/blue.json" {
                value["pluginData"] = marker.clone();
            }
        });
        let mut zip = ZipWriter::new_append(input).expect("append");
        zip.start_file("files/app/plugin-data.json", SimpleFileOptions::default())
            .expect("zip");
        serde_json::to_writer(&mut zip, &marker).expect("marker");
        let preview = read(zip.finish().expect("package"), None).expect("preview");
        assert_eq!(preview.report.plugin_data, 1);
        assert!(
            preview
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("pluginData")
                    && issue.reason.contains("blue")
                    && !issue.reason.contains("guide"))
        );
        let dir = tempfile::tempdir().expect("destination");
        let path = dir.path().join("view.etch");
        crate::portable::save(&preview.document, &path).expect("export");
        let copy = crate::portable::read(std::fs::File::open(path).expect("copy")).expect("import");
        assert_eq!(
            serde_json::to_value(&copy.document.plugin_data).expect("fields"),
            marker
        );
        assert_ne!(copy.document.id, preview.document.id);
    }

    #[test]
    fn invalid_plugin_records_warn_without_including_private_keys_or_values() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"pluginData":{"secret":{"password":42}}}),
        );
        let preview = read(input, None).expect("preview");
        let issue = preview
            .report
            .issues
            .iter()
            .find(|i| i.reason.contains("pluginData"))
            .expect("warning");
        assert_eq!(issue.page.as_deref(), Some("p"));
        assert_eq!(issue.layer.as_deref(), Some("a"));
        assert!(!issue.reason.contains("secret"));
        assert!(!issue.reason.contains("password"));
        assert!(!issue.reason.contains("42"));
    }

    #[test]
    fn hide_fill_on_export_is_preserved_as_a_board_setting() {
        let board = |value| {
            let input = archive(
                1,
                &["a", "b"],
                &json!({"type":"frame","shapes":[],"hideFillOnExport":value}),
            );
            read(input, None).expect("frame")
        };
        let preview = board(json!(true));
        let scene =
            etch_core::scene::Scene::for_document(&preview.document, &preview.document.pages[0])
                .expect("scene");
        let layer = &scene.get("a").expect("imported board").layer;
        assert!(layer.export.hide_fill);
        assert!(layer.fill_opacity > 0.99);
        assert!(!scene.get("outer").expect("parent").layer.export.hide_fill);
        assert!(
            board(json!("yes"))
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("hideFillOnExport"))
        );
    }

    #[test]
    fn a_package_lists_duplicates_by_id_and_previews_just_the_selected_dependency() {
        let source = linked_archive(true, |path, value| match path {
            "manifest.json" => value["files"][1]["name"] = json!("Store"),
            "files/lib.json" => value["name"] = json!("Store"),
            _ => {}
        });
        let package = Package::open(source).expect("catalog");
        let [design, library] = package.files() else {
            panic!("two choices")
        };
        assert_eq!(design.name, library.name);
        assert_eq!(design.id, "app");
        assert_eq!(library.id, "lib");
        assert!(!design.library);
        assert!(library.library);
        let preview = package.preview(Some("lib")).expect("selected file");
        assert_eq!(preview.report.source, "lib");
        assert_eq!(preview.document.pages.len(), 1);
        assert_eq!(preview.document.pages[0].name, "Buttons");
        assert!(preview.document.layer("button").is_some());
        assert!(preview.document.layer("buy").is_none());
        assert!(Package::open(archive(2, &[], &json!({}))).is_err());
    }

    #[test]
    fn unrelated_files_require_a_choice_even_when_their_names_match() {
        let input = linked_archive(true, |path, value| match path {
            "manifest.json" => {
                value["relations"] = json!([]);
                value["files"][1]["name"] = json!("Store");
            }
            "files/lib.json" => value["name"] = json!("Store"),
            _ => {}
        });
        assert!(matches!(read(input.clone(), None), Err(reason) if reason.contains("select")));
        assert!(read(input.clone(), Some("absent")).is_err());
        let chosen = read(input, Some("lib")).expect("explicit choice");
        assert_eq!(chosen.report.source, "lib");
        assert!(chosen.document.layer("button").is_some());
        assert!(chosen.document.layer("buy").is_none());
    }

    #[test]
    fn duplicate_zip_entries_are_rejected_before_selecting_a_document() {
        let mut bytes = archive(1, &["a", "b"], &json!({})).into_inner();
        // Записываем одинаковые имена в локальных заголовках и в центральном каталоге ZIP.
        let name = b"files/design/pages/p/b.json";
        for start in 0..=bytes.len() - name.len() {
            if bytes[start..].starts_with(name) {
                bytes[start + name.len() - b"b.json".len()] = b'a';
            }
        }
        assert!(
            matches!(Package::open(Cursor::new(bytes)), Err(reason) if reason.contains("duplicate"))
        );
    }

    #[test]
    fn link_later_imports_warn_only_about_dependencies_of_the_selected_document() {
        let input = linked_archive(true, |path, value| {
            if path == "manifest.json" {
                value["externalLibraries"] = json!([
                    {"id":"colors","name":"Colors","slug":"colors","usedBy":["app"]},
                    {"id":"type","name":"Fonts","slug":"fonts","usedBy":["lib"]}
                ]);
            }
        });
        let app = read(input.clone(), None).expect("consumer");
        assert_eq!(app.report.issues.len(), 2);
        let library = read(input, Some("lib")).expect("library");
        assert_eq!(library.report.issues.len(), 1);
        assert!(library.report.issues[0].reason.contains("type"));
    }

    #[test]
    fn unreferenced_component_metadata_cannot_silently_disappear() {
        let input = linked_archive(true, |path, value| {
            if path == "files/lib/components/red.json" {
                value["mainInstanceId"] = json!("lost");
            }
        });
        let preview = read(input, None).expect("preview");
        assert!(
            preview
                .report
                .issues
                .iter()
                .any(|issue| issue.layer.as_deref() == Some("lost")
                    && issue.page.as_deref() == Some("ui"))
        );
    }

    /// Обе библиотеки ссылаются на один ключ документа, но не обязательно на одни пиксели.
    fn overlapping_media(second: u8) -> Cursor<Vec<u8>> {
        let mut zip = ZipWriter::new_append(linked_archive(true, |_, _| {})).expect("append");
        for (file, red) in [("app", 50), ("lib", second)] {
            let mut image = resvg::tiny_skia::Pixmap::new(1, 1).expect("image");
            image.fill(resvg::tiny_skia::Color::from_rgba8(red, 10, 20, 255));
            let bytes = image.encode_png().expect("png");
            for (path, data) in [
                (
                    format!("files/{file}/media/logo.json"),
                    json!({"id":"logo","mediaId":file,"mtype":"image/png"}),
                ),
                (
                    format!("objects/{file}.json"),
                    json!({"id":file,"size":bytes.len()}),
                ),
            ] {
                zip.start_file(path, SimpleFileOptions::default())
                    .expect("metadata");
                serde_json::to_writer(&mut zip, &data).expect("json");
            }
            zip.start_file(format!("objects/{file}.png"), SimpleFileOptions::default())
                .expect("asset");
            std::io::Write::write_all(&mut zip, &bytes).expect("image");
        }
        zip.finish().expect("archive")
    }

    #[test]
    fn a_library_can_share_an_image_but_cannot_replace_the_consumers_pixels() {
        let shared = read(overlapping_media(50), None).expect("shared image");
        assert_eq!(shared.document.images.len(), 1);
        assert!(shared.report.issues.is_empty());
        assert!(
            matches!(read(overlapping_media(60), None), Err(reason) if reason.contains("logo"))
        );
    }

    #[test]
    fn each_imported_library_must_match_its_manifest_entry() {
        for field in ["id", "name"] {
            let input = linked_archive(true, |path, value| {
                if path == "files/lib.json" {
                    value[field] = json!("other");
                }
            });
            assert!(matches!(read(input, None), Err(reason) if reason.contains("metadata")));
        }
    }

    fn with_library(include: bool) -> Preview {
        read(linked_archive(include, |_, _| {}), None).expect("valid archive")
    }

    pub(super) fn linked_archive(
        include: bool,
        mut edit: impl FnMut(&str, &mut Value),
    ) -> Cursor<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let mut write = |path: &str, mut value: Value| {
            edit(path, &mut value);
            zip.start_file(path, SimpleFileOptions::default())
                .expect("zip");
            serde_json::to_writer(&mut zip, &value).expect("json");
        };
        let app = json!({"id":"app","name":"Store"});
        let library = json!({"id":"lib","name":"UI"});
        let mut files = vec![app.clone()];
        if include {
            files.push(library.clone());
        }
        write(
            "manifest.json",
            json!({"type":"penpot/export-files","version":1,"files":files,"relations":[["app","lib"]]}),
        );
        write("files/app.json", app);
        write(
            "files/app/pages/page.json",
            json!({"id":"page","index":0,"name":"Product"}),
        );
        write(
            &format!("files/app/pages/page/{ROOT}.json"),
            json!({"id":ROOT,"type":"frame","shapes":["buy"]}),
        );
        write(
            "files/app/pages/page/buy.json",
            json!({"id":"buy","type":"frame","name":"Buy","parentId":ROOT,
              "shapes":["label"],"componentFile":"lib","componentId":"blue","componentRoot":true,"shapeRef":"button",
              "x":240,"y":110,"width":100,"height":40,"fills":[{"fillColor":"#3344FF"}]}),
        );
        write(
            "files/app/pages/page/label.json",
            json!({"id":"label","type":"text","name":"Label","parentId":"buy",
             "shapeRef":"original","touched":["text-content-text"],"x":248,"y":120,"width":84,"height":20,"content":{"text":"Купить","fontSize":14}}),
        );
        if include {
            write("files/lib.json", library);
            write(
                "files/lib/pages/ui.json",
                json!({"id":"ui","index":0,"name":"Buttons"}),
            );
            write(
                &format!("files/lib/pages/ui/{ROOT}.json"),
                json!({"id":ROOT,"type":"frame","shapes":["button","other"]}),
            );
            for (id, root, label, color) in [
                ("blue", "button", "original", "#3344FF"),
                ("red", "other", "redlabel", "#FF4433"),
            ] {
                write(
                    &format!("files/lib/components/{id}.json"),
                    json!({"id":id,"name":"Button","path":"Controls","mainInstanceId":root,"mainInstancePage":"ui",
                        "variantId":"buttons","variantProperties":[{"name":"Color","value":id}]}),
                );
                write(
                    &format!("files/lib/pages/ui/{root}.json"),
                    json!({"id":root,"type":"frame","name":"Button","parentId":ROOT,
                        "componentId":id,"componentFile":"lib","mainInstance":true,"componentRoot":true,"shapes":[label],
                        "x":0,"y":0,"width":100,"height":40,"fills":[{"fillColor":color}]}),
                );
                write(
                    &format!("files/lib/pages/ui/{label}.json"),
                    json!({"id":label,"type":"text","name":"Label","parentId":root,
                        "x":8,"y":10,"width":84,"height":20,"content":{"text":"Default","fontSize":14}}),
                );
            }
        }
        zip.finish().expect("finish")
    }

    #[test]
    fn penpot_mask_and_difference_remain_editable_groups_in_stacking_order() {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let mut write = |path: &str, data: Value| {
            zip.start_file(path, SimpleFileOptions::default())
                .expect("zip");
            serde_json::to_writer(&mut zip, &data).expect("json");
        };
        write(
            "manifest.json",
            json!({"type":"penpot/export-files","version":1,"files":[{"id":"design","name":"Logo"}]}),
        );
        write("files/design.json", json!({"id":"design","name":"Logo"}));
        write(
            "files/design/pages/p.json",
            json!({"id":"p","name":"Page","index":0}),
        );
        write(
            &format!("files/design/pages/p/{ROOT}.json"),
            json!({"id":ROOT,"type":"frame","name":"Root","shapes":["outer"]}),
        );
        for layer in [
            json!({"id":"outer","type":"group","parentId":ROOT,"shapes":["mask","cut"],"maskedGroup":true}),
            json!({"id":"mask","type":"circle","parentId":"outer"}),
            json!({"id":"cut","type":"bool","parentId":"outer","shapes":["body","hole"],"boolType":"difference"}),
            json!({"id":"body","type":"rect","parentId":"cut"}),
            json!({"id":"hole","type":"rect","parentId":"cut","x":40,"y":40,"width":20,"height":20}),
        ] {
            let mut raw = json!({"name":"Layer","x":0,"y":0,"width":100,"height":100,"fills":[{"fillColor":"#7766AA"}]});
            raw.as_object_mut()
                .expect("map")
                .extend(layer.as_object().expect("shape").clone());
            let id = layer["id"].as_str().expect("shape id");
            write(&format!("files/design/pages/p/{id}.json"), raw);
        }
        let preview = read(zip.finish().expect("container"), None).expect("import");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        let scene = etch_core::scene::Scene::for_document(&doc, &doc.pages[0]).expect("scene");
        assert_eq!(scene.hit((25., 25.)).expect("inside").layer.id, "cut");
        assert!(scene.hit((1., 1.)).is_none());
        assert!(scene.hit((50., 50.)).is_none());
        assert_eq!(doc.layer("cut").expect("group").fill, "#7766AA");
        let body = doc.layer("body").expect("child");
        assert_eq!(body.name, "Layer");
    }

    #[test]
    fn guides_keep_board_offsets_follow_moves_and_return_with_a_deleted_board() {
        let input = sample(
            1,
            &["a", "b"],
            &json!({}),
            &json!({
                "column":{"id":"column","axis":"x","position":244.5,"frameId":"outer","color":"#12AB65"},
                "line":{"id":"line","axis":"y","position":20,"frameId":null}
            }),
        );
        let doc = read(input, None).expect("guide export").document;
        let guides =
            |doc: &Document| serde_json::to_value(&doc.pages[0]).expect("page")["guides"].clone();
        let data = guides(&doc);
        assert!(data.as_array().is_some_and(|g| g.len() == 2));
        let column = data
            .as_array()
            .expect("guides")
            .iter()
            .find(|g| g["id"] == "column")
            .expect("column");
        assert_eq!(column["position"], 24.5);
        assert_eq!(column["board"], "outer");
        assert_eq!(column["color"], "#12AB65");
        let edit = |doc: &Document, op: Value| {
            doc.apply(&[serde_json::from_value(op).expect("operation")])
        };
        let moved = edit(&doc, json!({"op":"move","id":"outer","dx":45,"dy":0}))
            .expect("move")
            .document;
        assert_eq!(guides(&moved), data);
        let removed = edit(&moved, json!({"op":"delete","id":"outer"})).expect("delete");
        assert_eq!(
            guides(&removed.document)
                .as_array()
                .expect("remaining")
                .len(),
            1
        );
        assert_eq!(
            removed
                .document
                .revert(&removed.inverse)
                .expect("undo")
                .document,
            moved
        );
        assert!(edit(&doc,json!({"op":"set_guides","page":"p","guides":[{"id":"id","axis":"x","position":42,"board":"missing"}]})).is_err());
    }

    #[test]
    fn font_tokens_keep_the_saved_family_until_the_token_itself_changes() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"text","growType":"auto-width",
            "content":{"text":"Цена","fontFamily":"Archived Sans","fontSize":14},
            "appliedTokens":{"fontFamily":"body"}}),
        );
        let mut zip = ZipWriter::new_append(input).expect("append");
        zip.start_file("files/design/tokens.json", SimpleFileOptions::default())
            .expect("zip");
        let data = json!({
            "$metadata":{"activeThemes":["Day"],"tokenSetOrder":["day","night"],"activeSets":["day"]},
            "$themes":[{"name":"Day","selectedTokenSets":{"day":"enabled"}},
                       {"name":"Night","selectedTokenSets":{"night":"enabled"}}],
            "day":{"body":{"$type":"fontFamilies","$value":"Other"}},
            "night":{"body":{"$type":"fontFamilies","$value":"New family"}}
        });
        serde_json::to_writer(&mut zip, &data).expect("json");
        let doc = read(zip.finish().expect("finish"), None)
            .expect("preview")
            .document;
        let family = |doc: &Document| {
            let scene = etch_core::scene::Scene::for_document(doc, &doc.pages[0]).expect("resolve");
            let label = scene.get("a").expect("label");
            let Kind::Text { family, .. } = &label.layer.kind else {
                panic!("text")
            };
            (family.clone(), label.bounds.width)
        };
        assert_eq!(family(&doc), ("Archived Sans".to_owned(), 70.));
        let changed = doc
            .apply(&[etch_core::edit::Operation::SetTheme {
                name: "Night".into(),
            }])
            .expect("switch");
        assert_eq!(family(&changed.document).0, "New family");
        assert_eq!(
            family(
                &changed
                    .document
                    .revert(&changed.inverse)
                    .expect("undo")
                    .document
            ),
            family(&doc)
        );
    }

    #[test]
    fn editing_auto_width_text_reflows_and_resizing_keeps_the_chosen_width_on_undo() {
        use etch_core::scene::Scene;
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"text","growType":"auto-width","content":{"text":"Цена","fontSize":16,"lineHeight":1.5}}),
        );
        let original = read(input, None).expect("import").document;
        let shape = |doc: &Document| {
            Arc::clone(
                &Scene::for_document(doc, &doc.pages[0])
                    .expect("shape")
                    .get("a")
                    .expect("text")
                    .layer,
            )
        };
        assert_eq!(shape(&original).bounds, Bounds::new(20., 37., 70., 24.));
        let change = |doc: &Document, fields: Value| {
            doc.apply(&[
                serde_json::from_value(json!({"op":"set","id":"a","fields":fields})).expect("set"),
            ])
            .expect("edit")
        };
        let text = "Купить билеты на выставку";
        let longer = change(&original, json!({"text":text})).document;
        let wide = shape(&longer);
        assert!(
            wide.bounds.width > 100.,
            "long label grew to {}",
            wide.bounds.width
        );
        assert_eq!(wide.bounds.height.to_bits(), 24_f32.to_bits());
        let narrow = change(&longer, json!({"width":77}));
        let label = shape(&narrow.document);
        assert_eq!(label.bounds.width.to_bits(), 77_f32.to_bits());
        assert!(label.bounds.height >= 48.);
        let lines = label.positioned_lines().expect("reflow");
        assert!(lines.len() > 1 && lines.iter().all(|l| l.bounds.width <= 77.));
        assert_eq!(
            lines.iter().map(|l| l.text.as_str()).collect::<String>(),
            text
        );
        let last = lines.last().expect("line");
        let region = crate::Region {
            document: longer.id,
            page: "p".into(),
            layer: Some("a".into()),
            bounds: None,
            scale: None,
        };
        let output = region.svg(&narrow.document).expect("wrapped SVG");
        assert!(output.contains(&format!(">{}</text>", last.text)));
        let undo = narrow
            .document
            .revert(&narrow.inverse)
            .expect("undo resize");
        assert_eq!(shape(&undo.document).bounds, wide.bounds);
    }

    #[test]
    fn saved_lines_follow_the_layer_but_do_not_override_new_text_or_size() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "type":"text","content":{"text":"Первая\nСтрока","fontSize":10},
                "positionData":[
                    {"x":241.5,"y":98,"width":44.25,"height":11,"text":"Первая"},
                    {"x":245,"y":110,"width":32.5,"height":12,"text":"Строка"}
                ]
            }),
        );
        let doc = read(input, None).expect("positioned text").document;
        let region = crate::Region {
            document: doc.id.clone(),
            page: "p".into(),
            layer: Some("a".into()),
            bounds: None,
            scale: None,
        };
        let draw = |doc: &Document| region.svg(doc).expect("export");
        let before = draw(&doc);
        assert!(before.contains(r#"x="241.5" y="98""#), "{before}");
        assert!(before.contains(r#"x="245" y="110""#));
        assert!(before.contains(r#"textLength="44.25""#));
        assert!(before.contains(r#"textLength="32.5""#));
        let change = |fields: Value| {
            let edit =
                serde_json::from_value(json!({"op":"set","id":"a","fields":fields})).expect("set");
            doc.apply(&[edit]).expect("edit")
        };
        let moved = change(json!({"x":45}));
        assert!(draw(&moved.document).contains(r#"x="266.5" y="98""#));
        let edited = change(json!({"text":"Готово"}));
        let output = draw(&edited.document);
        assert!(output.contains("Готово") && !output.contains("Первая"));
        for fields in [
            json!({"size":16}),
            json!({"width":60}),
            json!({"tracking":0.1}),
        ] {
            assert!(!draw(&change(fields).document).contains(r#"textLength="44.25""#));
        }
        let restored = edited.document.revert(&edited.inverse).expect("undo");
        assert_eq!(draw(&restored.document), before);
    }

    #[test]
    fn importing_a_named_style_retains_the_link_paragraph_alignment_and_underline() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"text","growType":"auto-width","content":{
            "type":"root","children":[{"type":"paragraph-set","children":[{"type":"paragraph","textAlign":"center","children":[
            {"text":"Вход","typographyRefId":"title","textDecoration":"underline","fontSize":"14"}]}]}]}}),
        );
        let mut zip = ZipWriter::new_append(input).expect("add style");
        zip.start_file(
            "files/design/typographies/title.json",
            SimpleFileOptions::default(),
        )
        .expect("zip");
        serde_json::to_writer(&mut zip,&json!({"id":"title","name":"Кнопка","path":"Маленькая","fontSize":"18","fontWeight":"600",
          "letterSpacing":"0.2","lineHeight":"1.2","textTransform":"uppercase"})).expect("style");
        let preview = read(zip.finish().expect("archive"), None).expect("import");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.typographies, 1);
        let doc = preview.document;
        let scene = etch_core::scene::Scene::for_document(&doc, &doc.pages[0]).expect("scene");
        let Kind::Text {
            options,
            weight,
            size,
            ..
        } = &scene.get("a").expect("text").layer.kind
        else {
            panic!("text layer")
        };
        assert_eq!(options.style.as_deref(), Some("title"));
        assert_eq!((*weight, *size), (600, 18.));
        assert_eq!(options.align, etch_core::text::Align::Center);
        assert_eq!(options.decoration, etch_core::text::Decoration::Underline);
        let region = crate::Region {
            document: doc.id.clone(),
            page: "p".into(),
            layer: Some("outer".into()),
            bounds: None,
            scale: None,
        };
        let svg = region.svg(&doc).expect("export");
        assert!(svg.contains("ВХОД"));
        assert!(svg.contains("text-decoration=\"underline\""));
        assert!(svg.contains("text-anchor=\"middle\""));
    }

    #[test]
    fn empty_defs_are_addressable_and_invisible_but_unknown_svg_is_diagnosed() {
        let example = |tag: &str| {
            read(
                archive(
                    1,
                    &["a", "b"],
                    &json!({"type":"svg-raw",
          "content":{"tag":tag,"attrs":{},"content":[]},"svgDefs":{},"fills":[]}),
                ),
                None,
            )
            .expect("parse")
        };
        let ok = example("defs");
        assert!(ok.report.issues.is_empty());
        assert_eq!(ok.report.svg_definitions, 1);
        let scene = etch_core::scene::Scene::new(&ok.document.pages[0]);
        assert!(scene.get("a").is_some());
        assert_eq!(scene.hit((245., 89.)).expect("backdrop").layer.id, "outer");
        let unknown = example("filter");
        assert_eq!(unknown.report.issues[0].layer.as_deref(), Some("a"));
        assert_eq!(unknown.report.svg_definitions, 0);
        assert!(matches!(
            unknown.document.layer("a").expect("fallback").kind,
            Kind::Rectangle
        ));
    }

    #[test]
    fn path_gradients_use_the_svg_view_box_and_remain_editable_after_import() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"path","x":240,"y":87,"width":70,"height":24,
            "content":"M240 87h70v24h-70Z","fills":[],"svgAttrs":{"fill":"url(#linear)"},
            "svgViewbox":{"x":35,"y":2,"width":140,"height":48},
            "svgDefs":{"linear":{"tag":"linearGradient","attrs":{
                "id":"linear","gradientUnits":"userSpaceOnUse","x1":"35","y1":"2","x2":"175","y2":"2"},
                "content":[{"tag":"stop","attrs":{"offset":"0","stopColor":"#FF0000"}},
                          {"tag":"stop","attrs":{"offset":"100%","stopColor":"#0000FF"}}]}}}),
        );
        let preview = read(input, None).expect("gradient");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        let region = crate::Region {
            document: doc.id.clone(),
            page: "p".into(),
            layer: Some("outer".into()),
            bounds: None,
            scale: None,
        };
        let draw = |d: &Document| {
            resvg::tiny_skia::Pixmap::decode_png(&region.png(d).expect("png")).expect("pixels")
        };
        assert_eq!(doc.layer("a").expect("path").fill, "#000000");
        let before = draw(&doc);
        let left = before.pixel(21, 38).expect("red");
        let right = before.pixel(88, 38).expect("blue");
        assert!(left.red() > 245 && left.blue() < 10 && right.blue() > 245 && right.red() < 10);
        let changes = serde_json::from_value::<Vec<etch_core::edit::Operation>>(json!([
            {"op":"set","id":"a","fields":{"fill":"#07EF07"}}
        ]))
        .expect("fill");
        let applied = doc.apply(&changes).expect("solid");
        assert_eq!(
            draw(&applied.document)
                .pixel(21, 38)
                .expect("green")
                .green(),
            239
        );
        let undo = applied.document.revert(&applied.inverse).expect("undo");
        assert_eq!(draw(&undo.document).data(), before.data());
    }

    #[test]
    fn dashes_preserve_the_color_and_the_gaps_on_an_inner_border() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"fills":[],"r1":0,"r2":0,"r3":0,"r4":0,
            "strokes":[{"strokeStyle":"dashed","strokeColor":"#1100FF","strokeWidth":2,"strokeAlignment":"inner"}]}),
        );
        let preview = read(input, None).expect("dashes");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        let region = crate::Region {
            document: doc.id.clone(),
            page: "p".into(),
            layer: Some("outer".into()),
            bounds: None,
            scale: None,
        };
        let output =
            resvg::tiny_skia::Pixmap::decode_png(&region.png(&doc).expect("png")).expect("pixels");
        for (x, red) in [(25, 17), (39, 255), (51, 17), (63, 255)] {
            assert_eq!(output.pixel(x, 37).expect("stroke").red(), red);
        }
    }

    #[test]
    fn penpot_paths_already_contain_the_rotation_while_rectangles_need_the_matrix() {
        for kind in ["rect", "path"] {
            let input = archive(
                1,
                &["a", "b"],
                &json!({"type":kind,"rotation":90,
                 "transform":{"a":0,"b":1,"c":-1,"d":0,"e":0,"f":0},"flipX":true,"flipY":true,
                 "content":"M287,64 L287,134 L263,64 Z"}),
            );
            let preview = read(input, None).expect("rotated geometry");
            assert!(
                preview.report.issues.is_empty(),
                "{:?}",
                preview.report.issues
            );
            let doc = preview.document;
            let scene = etch_core::scene::Scene::for_document(&doc, &doc.pages[0]).expect("scene");
            let item = scene.get("a").expect("first");
            assert_eq!(item.extent(), Bounds::new(263., 64., 24., 70.));
            assert_eq!(scene.hit((275., 76.)).expect("inside").layer.id, "a");
            assert_eq!(scene.hit((246., 89.)).expect("outside").layer.id, "outer");
            let region = crate::Region {
                document: doc.id.clone(),
                page: "p".into(),
                layer: Some("outer".into()),
                bounds: None,
                scale: None,
            };
            let output = resvg::tiny_skia::Pixmap::decode_png(&region.png(&doc).expect("png"))
                .expect("pixels");
            assert_eq!(output.pixel(55, 26).expect("rotated fill").red(), 0x55);
            assert_eq!(output.pixel(26, 39).expect("board").red(), 255);
            assert_eq!(
                output.pixel(49, 72).expect("lower left").red(),
                if kind == "rect" { 0x55 } else { 255 }
            );
        }
    }

    #[test]
    fn library_variants_keep_nested_label_and_report_a_missing_dependency() {
        let missing = with_library(false);
        assert!(
            missing
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("lib"))
        );
        assert!(
            missing
                .report
                .issues
                .iter()
                .any(|issue| issue.layer.as_deref() == Some("buy"))
        );
        let good = with_library(true);
        assert!(good.report.issues.is_empty(), "{:?}", good.report.issues);
        let doc = good.document;
        assert_eq!(doc.pages.len(), 2);
        let operations = serde_json::from_value::<Vec<etch_core::edit::Operation>>(json!([
            {"op":"swap_component","id":"buy","component":"red"},
            {"op":"set","id":"redlabel","fields":{"size":18,"text":"Changed"}}
        ]))
        .expect("commands");
        let applied = doc.apply(&operations).expect("switch and edit");
        let saved = serde_json::to_vec(&applied.document).expect("save");
        let loaded: Document = serde_json::from_slice(&saved).expect("reopen");
        let scene =
            etch_core::scene::Scene::for_document(&loaded, &loaded.pages[0]).expect("resolve");
        assert_eq!(scene.get("buy").expect("button").layer.fill, "#FF4433");
        assert!(
            matches!(&scene.get("label").expect("label").layer.kind,Kind::Text{text,size:18.,..}if text=="Купить")
        );
        assert_eq!(loaded.revert(&applied.inverse).expect("undo").document, doc);
    }

    #[test]
    fn individual_corner_tokens_survive_penpot_import_theme_changes_and_undo() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "r1":7, "r2":0, "r3":7, "r4":3,
                "appliedTokens":{"r1":"large","r3":"large","r4":"small"}
            }),
        );
        let mut zip = ZipWriter::new_append(input).expect("append");
        zip.start_file("files/design/tokens.json", SimpleFileOptions::default())
            .expect("zip");
        serde_json::to_writer(&mut zip, &json!({
            "$metadata":{"activeThemes":["R/Day"],"tokenSetOrder":["day","night"],"activeSets":["day"]},
            "$themes":[{"group":"R","name":"Day","selectedTokenSets":{"day":"enabled"}},
                {"group":"R","name":"Night","selectedTokenSets":{"night":"enabled"}}],
            "day":{"large":{"$type":"borderRadius","$value":"7px"},"small":{"$type":"borderRadius","$value":"3px"}},
            "night":{"large":{"$type":"borderRadius","$value":"11px"},"small":{"$type":"borderRadius","$value":"5px"}}
        })).expect("tokens");
        let preview = read(zip.finish().expect("finish"), None).expect("preview");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        let values = |doc: &Document| {
            let scene = etch_core::scene::Scene::for_document(doc, &doc.pages[0]).expect("resolve");
            let layer = &scene.get("a").expect("rectangle").layer;
            assert_eq!(layer.bindings.len(), 3);
            layer.corner_values().map(f32::to_bits)
        };
        assert_eq!(values(&doc), [7., 0., 7., 3.].map(f32::to_bits));
        let night = doc
            .apply(&[etch_core::edit::Operation::SetTheme {
                name: "R/Night".into(),
            }])
            .expect("switch");
        assert_eq!(
            values(&night.document),
            [11., 0., 11., 5.].map(f32::to_bits)
        );
        assert_eq!(
            night
                .document
                .revert(&night.inverse)
                .expect("undo")
                .document,
            doc
        );
    }

    #[test]
    fn imports_dtcg_themes_and_preserves_a_saved_paint_until_its_token_changes() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"appliedTokens":{"fill":"button.bg","r1":"large","r2":"large","r3":"large","r4":"large"}}),
        );
        let mut zip = ZipWriter::new_append(input).expect("append");
        zip.start_file("files/design/tokens.json", SimpleFileOptions::default())
            .expect("zip");
        let data = json!({
            "$metadata":{"activeThemes":["Colors/Day"],"tokenSetOrder":["shared","day","night"],"activeSets":["shared","day"]},
            "$themes":[{"group":"Colors","name":"Day","selectedTokenSets":{"shared":"enabled","day":"enabled"}},
                {"group":"Colors","name":"Night","selectedTokenSets":{"shared":"enabled","night":"enabled"}}],
            "shared":{"button":{"bg":{"$type":"color","$value":"{ink}"}},"unit":{"$type":"spacing","$value":"1.5px"},"large":{"$type":"spacing","$value":"{unit} * 2"}},
            "day":{"ink":{"$type":"color","$value":"#010203"}},
            "night":{"ink":{"$type":"color","$value":"#90ABCD"}}
        });
        serde_json::to_writer(&mut zip, &data).expect("json");
        let preview = read(zip.finish().expect("finish"), None).expect("preview");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        assert_eq!(doc.tokens.active, "Colors/Day");
        let region = crate::Region {
            document: doc.id.clone(),
            page: "p".into(),
            layer: Some("outer".into()),
            bounds: None,
            scale: None,
        };
        let paint = |doc: &Document| {
            let scene = etch_core::scene::Scene::for_document(doc, &doc.pages[0]).expect("resolve");
            let layer = &scene.get("a").expect("button").layer;
            assert_eq!(layer.bindings.len(), 2);
            assert_eq!(layer.radius, 3.);
            let svg = region.svg(doc).expect("svg");
            assert!(svg.contains(&layer.fill));
            layer.fill.clone()
        };
        assert_eq!(paint(&doc), "#556677");
        let changed = doc
            .apply(&[etch_core::edit::Operation::SetTheme {
                name: "Colors/Night".into(),
            }])
            .expect("switch");
        assert_eq!(paint(&changed.document), "#90ABCD");
        // Обычное переключение обратно применяет токен, отмена сохраняет вид при импорте.
        let day = etch_core::edit::Operation::SetTheme {
            name: "Colors/Day".into(),
        };
        let again = changed
            .document
            .apply(std::slice::from_ref(&day))
            .expect("return");
        assert_eq!(paint(&again.document), "#010203");
        let off = etch_core::edit::Operation::SetActiveSets { sets: vec![] };
        let disabled = doc.apply(std::slice::from_ref(&off)).expect("disable");
        assert_eq!(paint(&disabled.document), "#556677");
        let refreshed = disabled.document.apply(&[day]).expect("enable");
        assert_eq!(paint(&refreshed.document), "#010203");
        let reopened: Document =
            serde_json::from_slice(&serde_json::to_vec(&refreshed.document).expect("save"))
                .expect("reopen");
        assert_eq!(
            paint(&reopened.apply(&[off]).expect("disable again").document),
            "#010203"
        );
        assert_eq!(
            reopened.revert(&refreshed.inverse).expect("undo").document,
            disabled.document
        );
        assert_eq!(
            paint(
                &changed
                    .document
                    .revert(&changed.inverse)
                    .expect("restore")
                    .document
            ),
            "#556677"
        );
    }

    #[test]
    fn transparent_rectangle_preserves_its_outline_and_the_underlying_board() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"fills":[],"opacity":0.5,"strokes":[
                {"strokeStyle":"solid","strokeColor":"#0000FF","strokeWidth":4,"strokeOpacity":1,"strokeAlignment":"inner"}
            ]}),
        );
        let preview = read(input, None).expect("preview");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        let region = crate::Region {
            document: doc.id.clone(),
            page: "p".into(),
            layer: Some("outer".into()),
            bounds: None,
            scale: None,
        };
        let pixels =
            resvg::tiny_skia::Pixmap::decode_png(&region.png(&doc).expect("render")).expect("png");
        let center = pixels.pixel(82, 50).expect("inside");
        assert_eq!(
            (center.red(), center.green(), center.blue()),
            (255, 255, 255)
        );
        let line = pixels.pixel(21, 46).expect("edge");
        assert!((126..=129).contains(&line.red()) && line.blue() == 255);
        assert_eq!(pixels.pixel(19, 46), Some(center));
    }

    #[test]
    fn imports_editable_svg_paths_with_holes_in_page_coordinates_and_clips_hit_testing() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"path","x":null,"y":null,"width":null,"height":null,
         "selrect":{"x":225,"y":54,"width":28,"height":24},
         "content":"M225 54 L253 54 L253 78 L225 78 Z M232 60 C234 60 244 60 245 60 L245 72 L232 72 Z",
         "svgAttrs":{"fillRule":"evenodd"},"fills":[{"fillColor":"#F08"}]}),
        );
        let preview = read(input, None).expect("path preview");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        let region = crate::Region {
            document: doc.id.clone(),
            page: "p".into(),
            layer: Some("outer".into()),
            bounds: None,
            scale: None,
        };
        let pixels = |doc: &Document| {
            resvg::tiny_skia::Pixmap::decode_png(&region.png(doc).expect("png")).expect("image")
        };
        let before = pixels(&doc);
        assert_eq!(before.pixel(8, 12).expect("filled").green(), 0);
        assert_eq!(before.pixel(17, 12).expect("hole").green(), 255);
        let scene = etch_core::scene::Scene::new(&doc.pages[0]);
        assert_eq!(scene.hit((228., 62.)).expect("body").layer.id, "a");
        assert_eq!(scene.hit((237., 62.)).expect("hole").layer.id, "outer");
        let changes=serde_json::from_value::<Vec<etch_core::edit::Operation>>(json!([
            {"op":"set","id":"a","fields":{"path":"M225 54 L253 54 L253 78 L225 78 Z","width":56,"x":50}}
        ])).expect("edit path");
        let applied = doc.apply(&changes).expect("filled");
        let after = pixels(&applied.document);
        assert_eq!(after.pixel(8, 12).expect("moved").green(), 255);
        assert_eq!(after.pixel(87, 12).expect("resized").green(), 0);
        assert_eq!(
            applied
                .document
                .revert(&applied.inverse)
                .expect("undo path")
                .document,
            doc
        );
    }

    #[test]
    fn imports_click_destinations_and_locates_missing_links_without_losing_the_shape() {
        let import = |destination: &str| {
            let input = archive(
                1,
                &["a", "b"],
                &json!({"interactions":[{"eventType":"click","actionType":"navigate","destination":destination}]}),
            );
            read(input, None).expect("preview")
        };
        let good = import("outer");
        assert!(good.report.issues.is_empty());
        assert_eq!(
            good.document.layer("a").expect("button").click.target(),
            Some("outer")
        );
        let broken = import("other");
        assert!(broken.document.layer("a").expect("button").click.is_none());
        assert!(
            broken
                .report
                .issues
                .iter()
                .any(|issue| issue.layer.as_deref() == Some("a") && issue.reason.contains("other"))
        );
    }

    fn two_pages(photo_fields: &Value) -> Cursor<Vec<u8>> {
        with_photo(photo_fields, &[])
    }

    fn with_photo(photo_fields: &Value, strokes: &[Value]) -> Cursor<Vec<u8>> {
        with_photo_shape(photo_fields, strokes, None)
    }

    /// Позволяет менять силуэт и краски фотографии, сохраняя исходные пиксели и переходы.
    fn with_photo_shape(
        photo_fields: &Value,
        strokes: &[Value],
        paints: Option<&(&str, Value)>,
    ) -> Cursor<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let mut entry = |path: &str, value: Value| {
            zip.start_file(path, SimpleFileOptions::default())
                .expect("zip");
            serde_json::to_writer(&mut zip, &value).expect("json");
        };
        let file = json!({"name":"Афиша","id":"f"});
        entry(
            "manifest.json",
            json!({"version":1,"type":"penpot/export-files","files":[file]}),
        );
        entry("files/f.json", file);
        for (page, index, children) in [
            ("p", 0, vec!["home", "details"]),
            ("second", 1, vec!["other"]),
        ] {
            entry(
                &format!("files/f/pages/{page}.json"),
                json!({"id":page,"index":index,"name":page,
                  "flows":if page=="p"{json!({"start":{"id":"start","name":"Начало","startingFrame":"nested"}})}else{json!({})}}),
            );
            entry(
                &format!("files/f/pages/{page}/{ROOT}.json"),
                json!({"id":ROOT,"type":"frame","shapes":children}),
            );
        }
        for (id, page, parent, x, children) in [
            ("home", "p", ROOT, 10, vec!["nested"]),
            ("nested", "p", "home", 12, vec!["photo"]),
            ("details", "p", ROOT, 50, vec![]),
            ("other", "second", ROOT, 5, vec!["copy"]),
        ] {
            entry(
                &format!("files/f/pages/{page}/{id}.json"),
                json!({"id":id,"name":"Доска","type":"frame","parentId":parent,"shapes":children,"x":x,"y":0,"width":20,"height":20,"fills":[{"fillColor":"#FFFFFF"}],
                       "strokes":if id == "details" { strokes } else { &[][..] }}),
            );
        }
        for (page, id, parent, links) in [
            (
                "p",
                "photo",
                "nested",
                json!([{"eventType":"click","actionType":"navigate","destination":"details"}]),
            ),
            (
                "second",
                "copy",
                "other",
                json!([{"eventType":"after-delay","delay":250,"actionType":"navigate","destination":"home"}]),
            ),
        ] {
            let mut image = json!({"id":"photo-id","width":2,"height":2,"mtype":"image/png"});
            if id == "photo" {
                for (field, value) in photo_fields.as_object().expect("photo fields") {
                    image[field] = value.clone();
                }
            }
            let (shape, fills) = paints
                .filter(|_| id == "photo")
                .cloned()
                .unwrap_or_else(|| ("rect", json!([{"fillImage":image}])));
            entry(
                &format!("files/f/pages/{page}/{id}.json"),
                json!({"id":id,"name":"Фотография","type":shape,"parentId":parent,"interactions":links,"x":15,"y":4,"width":10,"height":10,"fills":fills}),
            );
        }
        entry(
            "files/f/media/photo-id.json",
            json!({"id":"photo-id","mediaId":"asset","mtype":"image/png","width":2,"height":2,"name":"Кириллица"}),
        );
        let mut pixels = resvg::tiny_skia::Pixmap::new(2, 2).expect("pixels");
        pixels.fill(resvg::tiny_skia::Color::from_rgba8(25, 150, 225, 255));
        let bytes = pixels.encode_png().expect("png");
        entry(
            "objects/asset.json",
            json!({"id":"asset","contentType":"image/png","size":bytes.len()}),
        );
        zip.start_file("objects/asset.png", SimpleFileOptions::default())
            .expect("asset");
        std::io::Write::write_all(&mut zip, &bytes).expect("image");
        zip.finish().expect("zip")
    }

    /// Те же четыре слоя, которые открыты и выгружены через Penpot 2.19.6.
    #[test]
    fn a_photo_keeps_its_silhouette_and_position_above_or_below_a_tint() {
        let image = json!({"fillImage":{"id":"photo-id"},"fillOpacity":1});
        let tint = json!({"fillColor":"#146aef","fillOpacity":0.35});
        for (shape, fills, expected, front) in [
            ("rect", json!([tint, image]), "rectangle", false),
            ("circle", json!([image]), "ellipse", true),
            ("rect", json!([image, tint]), "image", true),
            ("circle", json!([tint, image]), "ellipse", false),
        ] {
            let count = fills.as_array().expect("stack").len();
            let preview = read(
                with_photo_shape(&json!({}), &[], Some(&(shape, fills))),
                None,
            )
            .expect("photo");
            assert!(
                preview.report.issues.is_empty(),
                "{:?}",
                preview.report.issues
            );
            let doc = preview.document;
            let layer = doc.layer("photo").expect("preserved shape");
            let raw = serde_json::to_value(layer).expect("portable copy");
            assert_eq!(raw["kind"]["type"], expected);
            assert_eq!(layer.additional_fills.len() + 1, count);
            assert_eq!(layer.image_assets().collect::<Vec<_>>(), ["photo-id"]);
            let paint = if !front {
                &raw["additional_fills"][0]["image"]
            } else if shape == "circle" {
                &raw["fill_image"]
            } else {
                &raw["kind"]
            };
            assert_eq!(paint["asset"], "photo-id");
            assert_eq!(paint["fit"], "stretch");
            assert_eq!(layer.fill_opacity, if front { 1. } else { 0.35 });
            assert_eq!(doc.images.len(), 1);
        }
    }

    #[test]
    fn image_strokes_share_media_and_report_only_the_missing_asset() {
        let preview = read(with_photo(&json!({}), &[
            json!({"strokeImage":{"id":"photo-id","keepAspectRatio":true},"strokeWidth":6,"strokeOpacity":0.5}),
            json!({"strokeImage":{"id":"broken"},"strokeWidth":2}),
            json!({"strokeImage":{"id":"photo-id"},"strokeWidth":3,"hidden":true}),
        ]), None).expect("image strokes");
        assert_eq!(
            preview.report.issues.len(),
            1,
            "{:?}",
            preview.report.issues
        );
        assert!(preview.report.issues[0].reason.contains("№2"));
        let doc = preview.document;
        assert_eq!(doc.images.len(), 1);
        let board = serde_json::to_value(doc.layer("details").expect("board")).expect("style");
        let primary = &board["stroke"];
        assert_eq!(primary["image"]["asset"], "photo-id");
        assert_eq!(primary["image"]["keep_aspect_ratio"], true);
        assert_eq!(primary["opacity"], 0.5);
        let lower = &board["additional_strokes"][0];
        assert_eq!(lower["image"]["asset"], "photo-id");
        assert_eq!(lower["hidden"], true);
    }

    /// Реальный жест с модификатором меняет окно, оставляя исходник на прежнем месте.
    #[test]
    fn importing_a_resized_image_window_preserves_the_original_pixels_and_offset() {
        let preview = read(
            two_pages(&json!({"transform":{"x":-24. / 61.,"y":0,"width":85. / 61.,"height":1}})),
            None,
        )
        .expect("cropped image");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = &preview.document;
        let photo = doc.layer("photo").expect("photo");
        let Kind::Image { asset, fit } = &photo.kind else {
            panic!("image")
        };
        let frame =
            doc.images[asset].frame(etch_core::document::Bounds::new(109., 84., 61., 85.), *fit);
        assert!((frame.x - 85.).abs() < 0.001 && (frame.width - 85.).abs() < 0.001);
        assert_eq!((frame.y, frame.height), (84., 85.));
        assert_eq!(doc.images.len(), 1);
    }

    #[test]
    fn image_fills_respect_the_aspect_flag_and_report_unknown_crops_on_the_right_layer() {
        use etch_core::media::Fit;
        for (fields, expected, warning) in [
            (json!({}), Fit::Stretch, false),
            (json!({"keepAspectRatio":false}), Fit::Stretch, false),
            (json!({"keepAspectRatio":true}), Fit::Cover, false),
            (
                json!({"keepAspectRatio":true,"crop":{"x":10}}),
                Fit::Cover,
                true,
            ),
            (
                json!({"keepAspectRatio":false,"transform":{"a":1}}),
                Fit::Stretch,
                true,
            ),
        ] {
            let preview = read(two_pages(&fields), None).expect("photo");
            let Kind::Image { fit, .. } = preview.document.layer("photo").expect("image").kind
            else {
                panic!("image missing")
            };
            assert_eq!(fit, expected, "{fields}");
            assert_eq!(
                preview.report.issues.len(),
                usize::from(warning),
                "{fields}"
            );
            if let Some(issue) = preview.report.issues.first() {
                assert_eq!(issue.page.as_deref(), Some("p"));
                assert_eq!(issue.layer.as_deref(), Some("photo"));
                assert!(issue.reason.contains("Кадрирование"));
            }
        }
    }

    #[test]
    fn migrates_the_two_page_example_with_a_shared_photo_nested_board_and_navigation() {
        let preview = read(two_pages(&json!({})), None).expect("preview");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        assert_eq!(doc.pages.len(), 2);
        let photo = doc.layer("photo").expect("photo");
        assert_eq!(photo.name, doc.layer("copy").expect("copy").name);
        assert_eq!(photo.bounds.x, 3.);
        assert_eq!(photo.click.target(), Some("details"));
        assert_eq!(doc.pages[0].flows[0].start, "nested");
        assert_eq!(preview.report.interactions, 2);
        let timer = &doc.layer("copy").expect("linked photo").interactions[0];
        assert!(
            matches!(timer,etch_core::prototype::Interaction::AfterDelay{delay_ms:250,
            action:etch_core::prototype::Click::Navigate{target:Some(target),page:Some(page),..}} if target=="home" && page=="p")
        );
        let region = crate::Region {
            document: doc.id.clone(),
            page: "p".into(),
            layer: Some("home".into()),
            bounds: None,
            scale: None,
        };
        let image = region.png(&doc).expect("render");
        let output = resvg::tiny_skia::Pixmap::decode_png(&image).expect("pixels");
        assert_eq!(output.pixel(8, 8).expect("photo").blue(), 225);
        assert_eq!(output.pixel(2, 2).expect("white").red(), 255);
        assert_eq!(
            serde_json::to_value(&doc).expect("persist")["images"]
                .as_object()
                .expect("images")
                .len(),
            1
        );
    }

    #[test]
    fn rejects_damaged_exports_and_disconnected_or_repeated_layers() {
        assert!(read(Cursor::new(b"not an export"), None).is_err());
        assert!(
            matches!(read(archive(42,&["a","b"],&json!({})),None),Err(message) if message.contains("version"))
        );
        for ids in [&["a", "a"][..], &["b"], &["no-such-object"], &["outer"]] {
            assert!(read(archive(1, ids, &json!({})), None).is_err());
        }
        let broken = archive(1, &["a", "b"], &json!({"parentId":"b"}));
        assert!(matches!(read(broken,None),Err(message) if message.contains("parent")));
    }

    #[test]
    fn missing_typefaces_are_reported_but_the_family_survives_import() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"text","content":{"type":"root","children":[{"type":"paragraph","children":[{"text":"Афиша","fontFamily":"Etch Missing Family 1547","fontSize":18}]}]}}),
        );
        let preview = read(input, None).expect("read");
        let layer = preview.document.layer("a").expect("text");
        assert!(matches!(&layer.kind,Kind::Text{family,..} if family=="Etch Missing Family 1547"));
        assert!(
            preview
                .report
                .issues
                .iter()
                .any(|issue| issue.layer.as_deref() == Some("a")
                    && issue.reason.contains("Etch Missing Family 1547"))
        );
    }

    #[test]
    fn a_loss_is_reported_against_the_stable_page_and_layer_id() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"type":"unrecognized-vector-format","interactions":[{"eventType":"click","actionType":"unknown-action"}]}),
        );
        let report = read(input, None).expect("preview").report;
        assert!(report.issues.len() >= 2);
        assert!(
            report
                .issues
                .iter()
                .all(|i| i.page.as_deref() == Some("p") && i.layer.as_deref() == Some("a"))
        );
    }

    #[test]
    fn imports_editable_layers_in_paint_order_with_parent_relative_coordinates() {
        let preview = read(archive(1, &["a", "b"], &json!({})), None).expect("valid Penpot export");
        assert_eq!(preview.report.layers, 3);
        assert!(preview.report.issues.is_empty());
        let doc = preview.document;
        assert_ne!(doc.id, "design");
        let layers = doc.layer("outer").expect("board").children();
        assert_eq!(layers[0].id, "a");
        assert_eq!(layers[1].id, "b");
        assert_eq!(layers[0].name, layers[1].name);
        assert_eq!(layers[0].bounds, Bounds::new(20., 37., 70., 24.));
        assert_eq!(layers[0].radius, 3.);
        assert_eq!(layers[1].fill, "#111111");
        assert!(matches!(&layers[1].kind,Kind::Text{text,size:15.,weight:700,..} if text=="100 ₽"));
        let applied = doc
            .apply(&[etch_core::edit::Operation::Move {
                id: "a".into(),
                dx: 24.,
                dy: 0.,
            }])
            .expect("editable");
        assert_eq!(applied.document.layer("a").expect("moved").bounds.x, 44.);
        assert_eq!(
            applied.document.layer("b").expect("unaffected").bounds.x,
            21.
        );
    }
}
