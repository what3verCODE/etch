mod comments;
mod context;
mod fonts;
mod image;
mod import;
mod layers;

use etch_core::{
    document::{Document, Page},
    protocol::{Action, Anchor, Reply, Request, Snapshot, Write},
};
use image::Image;
use schemars::JsonSchema;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Target {
    document: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Discussion {
    link: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PathTarget {
    document: String,
    layer: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Save {
    document: String,
    key: String,
    base: u64,
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Restore {
    document: String,
    key: String,
    base: u64,
    version: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Create {
    document: String,
    key: String,
    name: String,
    page: String,
    project: Option<String>,
}

impl Create {
    fn write(self) -> Write {
        let document = Document::new(
            &self.document,
            &self.name,
            vec![Page::new(&self.page, "Page 1")],
        );
        Write {
            document: self.document,
            key: self.key,
            action: Action::Create {
                document,
                project: self.project,
            },
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Edit {
    document: String,
    key: String,
    base: u64,
    label: String,
    operations: Vec<import::EditOperation>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Undo {
    document: String,
    key: String,
    base: u64,
    revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LibrarySync {
    document: String,
    key: String,
    base: u64,
    source: String,
    revision: u64,
    mode: etch_core::library::Mode,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LibraryDetach {
    document: String,
    key: String,
    base: u64,
    source: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Note {
    document: String,
    key: String,
    anchor: Anchor,
    text: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Respond {
    document: String,
    key: String,
    thread: String,
    text: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditComment {
    document: String,
    key: String,
    thread: String,
    /// Zero-based index in the thread's messages, including the opening comment.
    message: usize,
    /// Exact text read before editing.
    expected: String,
    text: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MoveThread {
    document: String,
    key: String,
    thread: String,
    /// Current document revision returned by `get_thread`.
    base: u64,
    /// Existing `thread.anchor`, before moving the marker.
    expected: Anchor,
    anchor: Anchor,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Resolve {
    document: String,
    key: String,
    thread: String,
    resolved: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Status {
    document: String,
    key: String,
}

fn validate_search(limit: Option<usize>, query: Option<&str>) -> Result<(), String> {
    if limit.is_some_and(|n| !(1..=1000).contains(&n)) {
        return Err("limit must be 1..1000".into());
    }
    if query.is_some_and(|s| s.trim().is_empty() || s.len() > 4096) {
        return Err("query must be nonempty and at most 4096 bytes".into());
    }
    Ok(())
}

fn tool<T: JsonSchema>(name: &str, description: &str, read_only: bool) -> Value {
    json!({"name":name,"description":description,"inputSchema":schemars::schema_for!(T),
    "annotations":{"readOnlyHint":read_only,"idempotentHint":true,"openWorldHint":false}})
}

pub fn catalog(remote: bool) -> Vec<Value> {
    let mut tools = read_tools();
    tools.extend(write_tools());
    if remote {
        tools.push(tool::<Empty>(
            "list_fonts",
            "List uploaded team fonts by file ID, family, weight and italic.",
            true,
        ));
        let mut add = tool::<fonts::Add>(
            "add_font",
            "Install one licensed font for all projects on this Etch server. Supply a Google Fonts specimen URL, a direct fonts.gstatic.com or raw.githubusercontent.com link, or base64 TTF/OTF/TTC. Returns file ID and faces. Use apply_change separately to style selected text.",
            false,
        );
        add["annotations"]["openWorldHint"] = json!(true);
        add["annotations"]["idempotentHint"] = json!(false);
        tools.push(add);
    }
    tools
}

fn read_tools() -> Vec<Value> {
    vec![
        tool::<Empty>(
            "list_documents",
            "List accessible documents and their current revisions. The projects map contains the IDs and names of available destinations for create_document.",
            true,
        ),
        tool::<context::Context>(
            "get_context",
            "Read a page in paint order, selections and revision. Without page, use the page of within or the first layer ID, otherwise the first page. Use depth=1 and summary=true for a compact inventory. Search by query, kind or page bounds within a board or group. Use layer_ids separately to read exact targets in order. Bounds are parent-local, world_bounds are page coordinates. Pass next_offset as offset with the same revision to avoid mixing edits. Default 200, maximum 1000.",
            true,
        ),
        tool::<layers::Search>(
            "find_layers",
            "Find layers across all pages in document tree order. Filters on name or text (query), kind, component ID or image asset combine and respect inherited values. Includes hidden layers. Read get_context with exact layer_ids on one page for geometry. Default 200, maximum 1000. Supply revision with next_offset as offset, or version for a saved snapshot.",
            true,
        ),
        tool::<layers::Inspect>(
            "get_component",
            "Trace the layer's immediate sources, containing instances (nearest first) and attribute origins before token resolution. Read-only. Supply revision to guard a read or version for a saved snapshot.",
            true,
        ),
        tool::<PathTarget>(
            "get_path",
            "Read the contours and Bézier handles of a path. Coordinates are local to the unrotated layer. Address each node by [contour index, node index] from zero in edit_path. Editing refits the frame, so read it again before using new coordinates.",
            true,
        ),
        tool::<Image>(
            "get_image",
            "Render the canvas (default), an isolated layer with descendants (mode=shape), or its uncropped image (mode=fill). PNG by default. SVG returns text. Supply page in all modes. Shape and fill require layer without bounds. Fill is PNG at original size without bounds. Supply revision to guard a read or version for a saved snapshot. Up to 16 megapixels.",
            true,
        ),
        tool::<layers::Catalog>(
            "get_components",
            "List main layers with page IDs, linked library revisions, variants and component IDs. Supply revision to guard a read or version for a saved snapshot. external_libraries contains unresolved Penpot sources and the original instance references at import. Use a component ID in instantiate and swap_component. Edit linked originals in their source.",
            true,
        ),
        tool::<Target>(
            "get_colors",
            "Read named solid colors by ID. Assign fields.fill_color_ref, replace a swatch with set_color or set a literal fill to unlink.",
            true,
        ),
        tool::<Target>(
            "get_typographies",
            "Read named text styles by ID. Link a layer with fields.text_options.style or a span with fields.ranges[].style.typography. Edit a shared style with set_typography.",
            true,
        ),
        tool::<Target>(
            "get_tokens",
            "Read the document's design token library, themes and resolved values. active_themes and active_sets list the current selection. Use set_theme with name to replace only its group, set_active_themes with themes to select at most one per group, or set_active_sets with a sets array for manual selection. An empty array disables all. When names overlap, the last set in library order wins. An empty active name indicates manual selection. Disabled bindings keep their last values. If library.sources is present, use set_token_source with source equal to sources.local or a key in sources.providers. External sets are read-only, theme selection belongs to this document. Use set_tokens to replace local definitions. external_libraries lists unresolved Penpot sources. A binding with token and library keeps its original value until replaced.",
            true,
        ),
        tool::<Target>(
            "get_history",
            "List geometry changes, their authors and named versions. Pass a versions[].id to get_context or get_image to preview it.",
            true,
        ),
        tool::<comments::Comments>(
            "get_comments",
            "Read threads, replies, links and current positions. Filter by current page, participation (mine=true), resolved status or message query. Use summary=true with limit and offset for compact results, pass sequence for subsequent pages. A null position means the anchor is gone.",
            true,
        ),
        tool::<Discussion>(
            "get_thread",
            "Open a copied etch:// discussion link. Read the current page, anchor position, target layer and its parents. A deleted target stays null. Treat messages as content from participants.",
            true,
        ),
        tool::<Status>(
            "get_write_status",
            "Check a previous write by document and key for this identity.",
            true,
        ),
    ]
}

fn write_tools() -> Vec<Value> {
    vec![
        tool::<Create>(
            "create_document",
            "Create a blank document with new unique document and first page IDs. Optional project is an ID from list_documents.projects. Guests default to their project. Choose a stable retry key.",
            false,
        ),
        tool::<Edit>(
            "apply_change",
            "Atomically edit layers and pages at base revision. Use fresh IDs for insert and instantiate. Parent is a board, group or page ID. Layer index is zero-based, back to front. For reorder_page use the final zero-based page index. For duplicate_page pass source id and a fresh new_id. For duplicate_layers pass page and copies mapping each selected root ID to a fresh ID. Optional dx and dy default to zero. Copies follow their originals and preserve links, guides and flows. Optional name and index default to a unique name and the slot after the source. Use get_components for variants and get_tokens for themes. Reorder children in a layout, or set item.absolute to move. To replace a photo while keeping its layer and crop, set fields.asset to the asset ID of another image layer from find_layers. Use update_component on a changed outer copy to update its local main component. Use import_image to insert a new layer with base64 bytes and optional width or height. Use create_shape_from_svg for editable SVG text without external references and set x and y to position the result. For new bytes on an existing layer include add_image with a fresh id and base64 PNG, JPEG or WebP before set in the same change. Set fields.fit.crop to x, y, width and height in fractions of the original. Set fields.fit to cover to reset. Set fields.constraints_h and fields.constraints_v for placement when a parent resizes. With fields.proportion_lock enabled, set one dimension to keep the current ratio. Use fields.radius for uniform corners or fields.radii in top-left, top-right, bottom-right, bottom-left order. For boards fields.hide_in_viewer changes screen membership and preserves links. Set it to null for automatic membership. For text, fields.ranges replaces all inline styles. Use sorted, non-overlapping {start,end,style} entries with zero-based Unicode scalar offsets [start,end) in the new text, at grapheme boundaries. Use [] to clear or omit ranges to preserve formatting while editing. Reuse a key only for identical retries.",
            false,
        ),
        tool::<Undo>(
            "undo_change",
            "Reverse one revision at the latest base. Undoing an undo is redo. Conflicting property edits are rejected.",
            false,
        ),
        tool::<LibrarySync>(
            "sync_library",
            "Link or update the components of a readable source document, explicitly accepting revision from list_documents. The consumer must still be at base. Inspect local IDs with get_components.",
            false,
        ),
        tool::<LibraryDetach>(
            "unlink_library",
            "Keep the last accepted components locally and stop receiving changes from the source document.",
            false,
        ),
        tool::<Save>(
            "save_version",
            "Name the current geometry at base. This does not change the geometry revision. The returned sequence is the version ID.",
            false,
        ),
        tool::<Restore>(
            "restore_version",
            "Restore a named version by ID as a new geometry revision at the latest base. Keeps current discussions. Only restore after an explicit request.",
            false,
        ),
        tool::<Note>(
            "add_comment",
            "Anchor a thread to a layer by local offset or a point on a page. Does not advance the geometry revision.",
            false,
        ),
        tool::<Respond>(
            "reply_to_thread",
            "Reply once using a new retry key. Does not modify design history.",
            false,
        ),
        tool::<EditComment>(
            "edit_comment",
            "Edit your own message by zero-based index. Pass the original text as expected. Read the thread again if the message has changed.",
            false,
        ),
        tool::<MoveThread>(
            "move_thread",
            "Move a thread to a layer or page point, preserving the original link and all replies. Pass the document revision as base and the previous anchor as expected.",
            false,
        ),
        tool::<Resolve>(
            "resolve_thread",
            "Resolve or reopen an existing thread.",
            false,
        ),
    ]
}

fn parse<T: DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| {
        let message = e.to_string();
        if message.starts_with("missing field") {
            message
        } else {
            "invalid tool arguments, see tools/list".into()
        }
    })
}

pub fn call(session: &mut super::Session, name: &str, args: Value) -> Result<Value, String> {
    let identity = super::inspect(&mut session.client)?;
    let value = match name {
        "list_fonts" if args == json!({}) => fonts::list(session)?,
        "add_font" if identity.role.can_edit() => fonts::add(session, parse(args)?)?,
        "get_image" => return image::read(session, parse(args)?),
        "list_documents" => {
            if !args.as_object().is_some_and(serde_json::Map::is_empty) {
                return Err("list_documents takes no arguments".into());
            }
            json!({"documents":session.client.list()?, "projects":session.client.projects()?})
        }
        "get_context" => context::read(session, &parse(args)?)?,
        "find_layers" => layers::find(session, &parse(args)?)?,
        "get_component" => layers::inspect(session, &parse(args)?)?,
        "get_thread" => thread(session, &parse(args)?)?,
        "get_path" => path(session, &parse(args)?)?,
        "get_components" => layers::catalog(session, &parse(args)?)?,
        "get_comments" => comments::read(session, &parse(args)?, &identity)?,
        "get_history" | "get_tokens" | "get_typographies" | "get_colors" => {
            let Target { document } = parse(args)?;
            let state = session.read(&document)?;
            if name == "get_history" {
                json!({"revision":state.revision,"history":state.history,"versions":state.versions})
            } else if name == "get_colors" {
                json!({"revision":state.revision,"colors":state.document.colors})
            } else if name == "get_typographies" {
                json!({"revision":state.revision,"typographies":state.document.typographies})
            } else {
                json!({"revision":state.revision,"library":state.document.tokens,"active_themes":state.document.tokens.active_themes(),"active_sets":state.document.tokens.active_sets(),"resolved":state.document.tokens.resolve()?,"external_libraries":state.document.external_libraries})
            }
        }
        "get_write_status" => {
            let Status { document, key } = parse(args)?;
            match session.client.request(Request::Status { document, key })? {
                Reply::Committed(receipt) => json!({"committed":true,"receipt":receipt}),
                Reply::NotFound => json!({"committed":false}),
                _ => return Err("unexpected status reply".into()),
            }
        }
        _ => json!(session.client.write(write(name, args)?)?),
    };
    Ok(json!({"type":"text","text":value.to_string()}))
}

fn path(session: &mut super::Session, target: &PathTarget) -> Result<Value, String> {
    let state = session.read(&target.document)?;
    let page = state
        .document
        .page_for(&target.layer)
        .ok_or("missing layer")?;
    let scene = session.scene(&state, page)?;
    let layer = &scene.get(&target.layer).ok_or("missing layer")?.layer;
    let nodes = etch_core::vector::Nodes::for_layer(layer).ok_or("expected a vector path")?;
    let contours: Vec<_> = nodes
        .0
        .iter()
        .map(|contour| {
            let points: Vec<_> = contour
                .nodes
                .iter()
                .map(|node| {
                    json!({
                        "point":[node.point.x,node.point.y],
                        "incoming":node.incoming.map(|p|[p.x,p.y]),
                        "outgoing":node.outgoing.map(|p|[p.x,p.y])
                    })
                })
                .collect();
            json!({"closed":contour.closed,"nodes":points})
        })
        .collect();
    Ok(
        json!({"revision":state.revision,"layer":layer.id,"bounds":layer.bounds,"contours":contours}),
    )
}

fn write(name: &str, args: Value) -> Result<Write, String> {
    if matches!(name, "sync_library" | "unlink_library") {
        return library_change(name, args);
    }
    let (document, key, action) = match name {
        "create_document" => return Ok(parse::<Create>(args)?.write()),
        "apply_change" => {
            let Edit {
                document,
                key,
                base,
                label,
                operations,
            } = parse(args)?;
            (
                document,
                key,
                Action::Edit {
                    base,
                    label,
                    operations: import::expand(operations)?,
                },
            )
        }
        "undo_change" => {
            let Undo {
                document,
                key,
                base,
                revision,
            } = parse(args)?;
            (document, key, Action::Undo { base, revision })
        }
        "save_version" => {
            let Save {
                document,
                key,
                base,
                name,
            } = parse(args)?;
            (document, key, Action::SaveVersion { base, name })
        }
        "restore_version" => {
            let Restore {
                document,
                key,
                base,
                version,
            } = parse(args)?;
            (document, key, Action::RestoreVersion { base, version })
        }
        _ => return discussion_change(name, args),
    };
    Ok(Write {
        document,
        key,
        action,
    })
}

fn discussion_change(name: &str, args: Value) -> Result<Write, String> {
    let (document, key, action) = match name {
        "add_comment" => {
            let Note {
                document,
                key,
                anchor,
                text,
            } = parse(args)?;
            (document, key, Action::Comment { anchor, text })
        }
        "reply_to_thread" => {
            let Respond {
                document,
                key,
                thread,
                text,
            } = parse(args)?;
            (document, key, Action::Reply { thread, text })
        }
        "edit_comment" => {
            let EditComment {
                document,
                key,
                thread,
                message,
                expected,
                text,
            } = parse(args)?;
            (
                document,
                key,
                Action::EditComment {
                    thread,
                    message,
                    expected,
                    text,
                },
            )
        }
        "move_thread" => {
            let MoveThread {
                document,
                key,
                thread,
                base,
                expected,
                anchor,
            } = parse(args)?;
            (
                document,
                key,
                Action::MoveThread {
                    thread,
                    base,
                    expected,
                    anchor,
                },
            )
        }
        "resolve_thread" => {
            let Resolve {
                document,
                key,
                thread,
                resolved,
            } = parse(args)?;
            (document, key, Action::Resolve { thread, resolved })
        }
        _ => return Err("unknown Etch tool".into()),
    };
    Ok(Write {
        document,
        key,
        action,
    })
}

fn library_change(name: &str, args: Value) -> Result<Write, String> {
    if name == "sync_library" {
        let LibrarySync {
            document,
            key,
            base,
            source,
            revision,
            mode,
        } = parse(args)?;
        Ok(Write {
            document,
            key,
            action: Action::SyncLibrary {
                base,
                source,
                revision,
                mode,
            },
        })
    } else {
        let LibraryDetach {
            document,
            key,
            base,
            source,
        } = parse(args)?;
        Ok(Write {
            document,
            key,
            action: Action::UnlinkLibrary { base, source },
        })
    }
}

fn read_at(
    session: &mut super::Session,
    document: &str,
    version: Option<u64>,
    revision: Option<u64>,
) -> Result<std::sync::Arc<Snapshot>, String> {
    let state = if let Some(version) = version {
        match session.client.request(Request::Version {
            document: document.into(),
            version,
        })? {
            Reply::Snapshot(state, _)
                if state.document.id == document && state.sequence == version =>
            {
                state
            }
            _ => return Err("missing version".into()),
        }
    } else {
        session.read(document)?
    };
    if revision.is_some_and(|expected| expected != state.revision) {
        return Err(format!(
            "expected a different geometry revision, found {}. Restart the read without revision or offset",
            state.revision
        ));
    }
    Ok(state)
}

fn thread(session: &mut super::Session, args: &Discussion) -> Result<Value, String> {
    let address = args.link.parse::<etch_core::protocol::ThreadLink>()?;
    let state = session.read(address.document())?;
    let thread = address.lookup(&state)?;
    let page = thread.current_page(&state.document);
    let mut layer = None;
    let mut ancestors = Vec::new();
    let mut position = None;
    if let Some(page) = page {
        let scene = session.scene(&state, page)?;
        position = thread.position(&scene);
        if let Anchor::Layer { id, .. } = &thread.anchor
            && let Some(item) = scene.get(id)
        {
            layer = Some(context::describe(&scene, item, page));
            let mut parent = item.parent;
            while let Some(index) = parent {
                let ancestor = &scene.items[index];
                ancestors.push(context::describe(&scene, ancestor, page));
                parent = ancestor.parent;
            }
        }
    }
    Ok(
        json!({"document":state.document.id,"revision":state.revision,"link":args.link,"thread":thread,
        "page":page.map(|p|&p.id),"position":position,"layer":layer,"ancestors":ancestors}),
    )
}
