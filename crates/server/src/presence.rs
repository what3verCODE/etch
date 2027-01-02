//! Ephemeral state for a window's authenticated connection. No document events or storage.
use super::{Server, valid_point};
use etch_core::{
    document::{Document, Layer},
    protocol::{Participant, Pointer, Reply, Selection},
    team::Identity,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

const EXPIRY: Duration = Duration::from_secs(3);
const FRAME_LIMIT: usize = 64;

type LayerIndex = Arc<HashSet<Box<str>>>;

pub struct Window {
    user: Identity,
    pub selection: Selection,
    // Shared only by windows on this page. Never retain layers or their resources.
    layers: LayerIndex,
    activity: Option<Activity>,
}

struct Activity {
    seen: Instant,
    position: Option<(f32, f32)>,
}

fn layer_ids(layers: &[Arc<Layer>]) -> LayerIndex {
    let mut ids = HashSet::new();
    let mut stack: Vec<_> = layers.iter().collect();
    while let Some(layer) = stack.pop() {
        ids.insert(layer.id.as_str().into());
        stack.extend(layer.children());
    }
    Arc::new(ids)
}

impl Server {
    pub(super) fn page_index(&self, selection: &Selection) -> Result<Option<&LayerIndex>, String> {
        if selection.layers.len() > 4096 {
            return Err("invalid selection".into());
        }
        Ok(self
            .selections
            .values()
            .find(|w| {
                w.selection.document == selection.document && w.selection.page == selection.page
            })
            .map(|window| &window.layers))
    }

    pub(super) fn select(
        &mut self,
        session: u64,
        user: Identity,
        selection: Selection,
    ) -> Result<(), String> {
        let layers = if let Some(index) = self.page_index(&selection)? {
            Arc::clone(index)
        } else {
            let state = self.snapshot(&selection.document)?;
            let page = state
                .document
                .pages
                .iter()
                .find(|p| p.id == selection.page)
                .ok_or("invalid selection")?;
            layer_ids(&page.layers)
        };
        let mut seen = HashSet::new();
        if !selection
            .layers
            .iter()
            .all(|id| layers.contains(id.as_str()) && seen.insert(id))
        {
            return Err("invalid selection".into());
        }
        let activity = self.selections.get_mut(&session).and_then(|previous| {
            if previous.selection.document == selection.document
                && previous.selection.page == selection.page
                && previous.user.member == user.member
            {
                previous.activity.take()
            } else {
                None
            }
        });
        self.selections.insert(
            session,
            Window {
                user,
                selection,
                layers,
                activity,
            },
        );
        Ok(())
    }

    pub(super) fn presence(
        &mut self,
        session: u64,
        pointer: Option<Pointer>,
        now: Instant,
    ) -> Result<Reply, String> {
        let Some(pointer) = pointer else {
            if let Some(window) = self.selections.get_mut(&session) {
                window.activity = None;
            }
            return Ok(Reply::Presence(Some(Vec::new())));
        };
        if pointer.position.is_some_and(|(x, y)| !valid_point(x, y)) {
            return Err("invalid pointer coordinates".into());
        }
        let same_page = |window: &Window| {
            window.selection.document == pointer.document && window.selection.page == pointer.page
        };
        let Some(window) = self.selections.get_mut(&session).filter(|w| same_page(w)) else {
            return Ok(Reply::Presence(None));
        };
        window.activity = Some(Activity {
            seen: now,
            position: pointer.position,
        });
        let peers = self
            .selections
            .iter()
            .filter_map(|(&id, window)| {
                let activity = window.activity.as_ref()?;
                if id == session
                    || !same_page(window)
                    || now.saturating_duration_since(activity.seen) >= EXPIRY
                {
                    return None;
                }
                Some(Participant {
                    session: id,
                    name: window.user.name().into(),
                    position: activity.position,
                    layers: window
                        .selection
                        .layers
                        .iter()
                        .take(FRAME_LIMIT)
                        .cloned()
                        .collect(),
                })
            })
            .collect();
        Ok(Reply::Presence(Some(peers)))
    }

    pub(super) fn update_access(&mut self) {
        self.selections.retain(|_, window| {
            let document = &window.selection.document;
            let user = &window.user;
            if !self.registry.visible(user, document) {
                return false;
            }
            if let Some(member) = &user.member
                && self.registry.accounts.project(&member.id).is_none()
                && self
                    .registry
                    .team
                    .members
                    .get(&member.id)
                    .is_none_or(|access| !access.role.can_inspect())
            {
                return false;
            }
            if self.registry.visible_project(user, document).is_none() {
                window.activity = None;
            }
            true
        });
    }

    /// Reject removed pages and layers before their IDs can be reused. A pointer
    /// update never scans the layer tree. Only structural edits need the index.
    pub(super) fn update_selections(&mut self, next: &Document) {
        let Some(previous) = self
            .documents
            .get(&next.id)
            .and_then(|entry| entry.snapshot.as_ref())
        else {
            return;
        };
        let mut pages = HashMap::new();
        self.selections.retain(|_, window| {
            let selection = &mut window.selection;
            if selection.document != next.id {
                return true;
            }
            let Some(page) = next.pages.iter().find(|p| p.id == selection.page) else {
                return false;
            };
            let available = pages.entry(&page.id).or_insert_with(|| {
                if previous
                    .document
                    .pages
                    .iter()
                    .any(|old| old.id == page.id && same_tree(&old.layers, &page.layers))
                {
                    return None;
                }
                Some(layer_ids(&page.layers))
            });
            if let Some(ids) = available {
                window.layers = Arc::clone(ids);
                selection
                    .layers
                    .retain(|layer| ids.contains(layer.as_str()));
            }
            true
        });
    }
}

fn same_tree(before: &[Arc<Layer>], after: &[Arc<Layer>]) -> bool {
    before.len() == after.len()
        && before.iter().zip(after).all(|(a, b)| {
            Arc::ptr_eq(a, b) || (a.id == b.id && same_tree(a.children(), b.children()))
        })
}
