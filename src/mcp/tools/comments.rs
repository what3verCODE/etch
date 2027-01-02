use crate::mcp::Session;
use etch_core::document::{Document, Layer, Page};
use etch_core::protocol::{Anchor, Thread};
use etch_core::team::Identity;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::sync::Arc;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Comments {
    document: String,
    /// Current page of the marker, which can differ from its permanent link.
    page: Option<String>,
    /// Use false for open discussions, true for resolved, omit for both.
    resolved: Option<bool>,
    /// Only threads where the current user wrote a message, including replies.
    #[serde(default)]
    mine: bool,
    /// Case-insensitive substring in any message, including replies.
    query: Option<String>,
    /// Suppress message bodies. Open a single result using `get_thread` and its link.
    #[serde(default)]
    summary: bool,
    offset: Option<usize>,
    /// Between 1 and 1000. Omit to keep the full list.
    limit: Option<usize>,
    /// Supply the first response's sequence on subsequent pages to detect concurrent changes.
    sequence: Option<u64>,
}

impl Comments {
    /// Поиск и авторство могут относиться к разным репликам одной ветки.
    fn matches(&self, thread: &Thread, query: Option<&str>, identity: &Identity) -> bool {
        self.resolved.is_none_or(|status| thread.resolved == status)
            && (!self.mine || thread.includes_author(identity.role, identity.member.as_ref()))
            && query.is_none_or(|text| thread.find_message(text).is_some())
    }
}

/// Look up requested layer anchors in a single traversal. A moved mark can be on
/// any page, while an orphan still belongs to the page of its permanent link.
fn marker_pages<'a>(document: &'a Document, threads: &[&'a Thread]) -> HashMap<&'a str, &'a Page> {
    fn visit<'a>(
        layers: &'a [Arc<Layer>],
        page: &'a Page,
        wanted: &mut HashSet<&'a str>,
        found: &mut HashMap<&'a str, &'a Page>,
    ) {
        for layer in layers {
            if wanted.is_empty() {
                break;
            }
            if wanted.remove(layer.id.as_str()) {
                found.insert(&layer.id, page);
            }
            visit(layer.children(), page, wanted, found);
        }
    }
    let mut ids = threads
        .iter()
        .filter_map(|t| match &t.anchor {
            Anchor::Layer { id, .. } => Some(id.as_str()),
            Anchor::Point { .. } => None,
        })
        .collect::<HashSet<_>>();
    if ids.len() < 4 {
        return ids
            .into_iter()
            .filter_map(|id| document.page_for(id).map(|p| (id, p)))
            .collect();
    }
    let mut found = HashMap::with_capacity(ids.len());
    for page in &document.pages {
        visit(&page.layers, page, &mut ids, &mut found);
    }
    found
}

/// Применяет фильтры ко всем веткам до выбора запрошенной порции.
fn selected<'a>(
    document: &'a Document,
    threads: &'a [Thread],
    args: &Comments,
    identity: &Identity,
) -> (Vec<(&'a Thread, Option<&'a Page>)>, usize) {
    let query = args.query.as_ref().map(|q| q.to_lowercase());
    let offset = args.offset.unwrap_or_default();
    let limit = args.limit.unwrap_or(usize::MAX);
    let matching = threads
        .iter()
        .filter(|t| args.matches(t, query.as_deref(), identity))
        .collect::<Vec<_>>();
    // Without a page filter no location check is needed to count skipped threads.
    let subset = if args.page.is_none() {
        &matching[offset.min(matching.len())..offset.saturating_add(limit).min(matching.len())]
    } else {
        &matching[..]
    };
    let layers = marker_pages(document, subset);
    let mut total = 0;
    let mut rows = Vec::new();
    for &thread in subset {
        let page = thread.current_page_with(document, |id| layers.get(id).copied());
        if let Some(target) = &args.page {
            if page.is_none_or(|page| &page.id != target) {
                continue;
            }
            total += 1;
            if total <= offset || rows.len() >= limit {
                continue;
            }
        }
        rows.push((thread, page));
    }
    (
        rows,
        if args.page.is_none() {
            matching.len()
        } else {
            total
        },
    )
}

/// Читает обсуждения с учётом актуальной учётной записи клиента и позиции в журнале.
pub(super) fn read(
    session: &mut Session,
    args: &Comments,
    identity: &Identity,
) -> Result<Value, String> {
    super::validate_search(args.limit, args.query.as_deref())?;
    let state = session.read(&args.document)?;
    if args
        .sequence
        .is_some_and(|expected| expected != state.sequence)
    {
        return Err(
            "discussions or document changed, restart get_comments without sequence or offset"
                .into(),
        );
    }
    if let Some(page) = &args.page
        && !state.document.pages.iter().any(|p| &p.id == page)
    {
        return Err("missing page".into());
    }
    let (selected, total) = selected(&state.document, &state.threads, args, identity);
    let mut threads = Vec::new();
    let mut scenes = HashMap::new();
    for (thread, page) in selected {
        let id = page.map_or(&thread.page, |p| &p.id);
        let position = match (page, &thread.anchor) {
            (None, _) => None,
            (Some(_), Anchor::Point { x, y, .. }) => Some((*x, *y)),
            (Some(page), Anchor::Layer { .. }) => {
                let scene = match scenes.entry(&page.id) {
                    Entry::Occupied(e) => e.into_mut(),
                    Entry::Vacant(e) => e.insert(session.scene(&state, page)?),
                };
                thread.position(scene)
            }
        };
        let mut row = json!({"id":thread.id,"link":thread.link(&state.document.id),"page":id,
            "anchor":thread.anchor,"position":position,"resolved":thread.resolved,"message_count":thread.messages.len()});
        if !args.summary {
            row["messages"] = json!(thread.messages);
        }
        threads.push(row);
    }
    let next = args
        .offset
        .unwrap_or_default()
        .saturating_add(threads.len());
    Ok(
        json!({"document":state.document.id,"revision":state.revision,"sequence":state.sequence,
        "threads":threads,"total":total,"next_offset":(next<total).then_some(next)}),
    )
}
