//! Search is scoped to the current page. Its rows follow the same order as the expanded tree.
use super::{Layers, Search};
use crate::{
    Editor, Library, Rail, Zoom,
    canvas::{MAX_SELECTION, TOO_MANY},
    style::{Icon, slot},
};
use eframe::egui::{self, Key, Modifiers, Rect, Ui};
use etch_core::{
    document::{Kind, Layer, Page},
    scene::Scene,
};
use std::sync::{Arc, Weak};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    #[default]
    Names,
    Text,
}

impl Scope {
    pub(super) fn value(self, layer: &Layer) -> Option<&str> {
        match (self, &layer.kind) {
            (Self::Names, _) => Some(&layer.name),
            (Self::Text, Kind::Text { text, .. }) => Some(text),
            (Self::Text, _) => None,
        }
    }

    pub(super) const fn title(self) -> &'static str {
        match self {
            Self::Names => "Имена",
            Self::Text => "Текст",
        }
    }
}

#[derive(Default)]
pub(super) struct Index {
    scene: Weak<Scene>,
    scope: Scope,
    entries: Vec<(usize, String)>,
}

impl Index {
    fn build(scene: &Arc<Scene>, scope: Scope) -> Self {
        let mut entries = Vec::with_capacity(scene.items.len());
        let mut seen = vec![false; scene.items.len()];
        // In reverse paint order the frontmost descendant comes first.
        // Emit its not-yet-seen parents before it, outermost first.
        for leaf in (0..scene.items.len()).rev() {
            let start = entries.len();
            let mut next = Some(leaf);
            while let Some(index) = next
                && !seen[index]
            {
                seen[index] = true;
                let item = &scene.items[index];
                if let Some(value) = scope.value(&item.layer) {
                    entries.push((index, value.to_lowercase()));
                }
                next = item.parent;
            }
            entries[start..].reverse();
        }
        Self {
            scene: Arc::downgrade(scene),
            scope,
            entries,
        }
    }

    pub(super) fn filter(
        &mut self,
        scene: &Arc<Scene>,
        scope: Scope,
        query: &str,
        rows: &mut Vec<usize>,
    ) {
        if self.scene.as_ptr() != Arc::as_ptr(scene) || self.scope != scope {
            *self = Self::build(scene, scope);
        }
        let query = query.to_lowercase();
        rows.extend(
            self.entries
                .iter()
                .filter_map(|(id, name)| name.contains(&query).then_some(*id)),
        );
    }
}

impl Layers {
    pub(super) fn current(&self, scene: &Scene, selection: &[String]) -> Option<usize> {
        let [id] = selection else { return None };
        self.row_index(scene, id)
    }

    pub(in crate::panels) fn stop_search(&mut self) {
        self.search = Search::Closed;
        self.query.clear();
        self.replacement = None;
        self.scope = Scope::Names;
    }
}

impl Editor {
    pub(crate) fn open_layer_search(&mut self, replace: bool) {
        self.preferences.panels = true;
        self.layers.focus_search();
        self.library = Library::Layers;
        if self.rail == Rail::History {
            self.rail = Rail::Design;
        }
        if replace {
            self.layers.replacement.get_or_insert_default();
        }
    }

    fn searching_layers(&self) -> bool {
        self.preferences.panels
            && self.library == Library::Layers
            && self.layers.search != Search::Closed
    }

    pub(crate) fn filtering_layers(&self) -> bool {
        self.searching_layers() && !self.layers.query.is_empty()
    }

    pub(crate) fn close_layer_search(&mut self) -> bool {
        if !self.searching_layers() {
            return false;
        }
        if self
            .layers
            .replacement
            .as_mut()
            .is_some_and(super::replace::Form::cancel_review)
        {
            return true;
        }
        self.layers.stop_search();
        self.layers.reveal = true;
        self.update_rows();
        true
    }

    pub(crate) fn select_all_layers(&mut self, scene: &Scene, page: &Page) {
        let selected: Vec<_> = if self.filtering_layers() {
            self.layers
                .rows
                .iter()
                .map(|&index| &scene.items[index])
                .filter(|item| !item.locked && item.visible_bounds.is_some())
                .take(MAX_SELECTION + 1)
                .map(|item| item.layer.id.clone())
                .collect()
        } else {
            page.layers
                .iter()
                .filter(|layer| !layer.hidden && !layer.locked)
                .take(MAX_SELECTION + 1)
                .map(|layer| layer.id.clone())
                .collect()
        };
        if selected.len() > MAX_SELECTION {
            self.flash(TOO_MANY);
        } else {
            self.canvas.selection = selected;
        }
    }

    pub(crate) fn navigate_matches(&mut self, scene: &Scene, backwards: bool) {
        let count = self.layers.rows.len();
        if count == 0 {
            return;
        }
        let current = self.layers.current(scene, &self.canvas.selection);
        let row = if backwards {
            (current.unwrap_or(0) + count - 1) % count
        } else {
            current.map_or(0, |row| (row + 1) % count)
        };
        let item = &scene.items[self.layers.rows[row]];
        self.canvas.select(&item.layer.id, false);
        self.layers.reveal = true;
        let (x, y) = item.bounds.center();
        self.zoom = Some(Zoom::Center(x, y));
        self.rail = if self.actor.can_edit() {
            Rail::Design
        } else {
            Rail::Inspect
        };
    }

    pub(super) fn layer_search(
        &mut self,
        ui: &mut Ui,
        page: &Page,
        scene: &Scene,
        name: Rect,
    ) -> f32 {
        let id = ui.make_persistent_id("layer-search");
        let focused = ui.memory(|memory| memory.has_focus(id));
        let editable = self.actor.can_edit() && page.library.is_none();
        if !editable {
            self.layers.replacement = None;
        } else if focused && ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::H)) {
            self.layers.replacement.get_or_insert_default();
        }
        let next = focused
            && !self.layers.query.is_empty()
            && ui.input_mut(|input| {
                input.consume_key(Modifiers::NONE, Key::Enter)
                    || input.consume_key(Modifiers::SHIFT, Key::Enter)
            });
        let input = ui.place(
            name,
            egui::TextEdit::singleline(&mut self.layers.query)
                .id(id)
                .hint_text(match self.layers.scope {
                    Scope::Names => "Найти слой",
                    Scope::Text => "Найти текст",
                }),
        );
        if self.layers.search == Search::Focus {
            self.layers.search = Search::Active;
            input.request_focus();
        }
        self.switch_search_panel(&input);
        if input.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.close_layer_search();
        } else if input.changed() {
            self.refresh_search();
        }
        if self.layers.search == Search::Closed {
            return 0.;
        }
        if next {
            self.navigate_matches(scene, ui.input(|i| i.modifiers.shift));
            input.request_focus();
        }
        let mut row = slot(name, 0., 34., name.width() + 34., 28.);
        self.search_scope(ui, row, editable);
        let mut extra = 32.;
        if !self.layers.query.is_empty() {
            row = slot(row, 0., 32., row.width(), 28.);
            self.match_counter(ui, page, scene, row);
            extra += 32.;
        }
        if let Some(mut form) = self.layers.replacement.take() {
            row = slot(row, 0., 32., row.width(), 28.);
            extra += form.show(self, ui, row, page, scene);
            if self.layers.search != Search::Closed {
                self.layers.replacement = Some(form);
            }
        }
        extra
    }

    fn refresh_search(&mut self) {
        if let Some(form) = self.layers.replacement.as_mut() {
            form.cancel_review();
        }
        self.layers.jump_top = true;
        self.update_rows();
    }

    fn search_scope(&mut self, ui: &mut Ui, row: Rect, editable: bool) {
        let width = if editable {
            row.width() - 76.
        } else {
            row.width()
        };
        let scopes = [Scope::Names, Scope::Text];
        if let Some(index) = crate::panels::tabs(
            ui,
            slot(row, 0., 0., width, 28.),
            &scopes.map(Scope::title),
            usize::from(self.layers.scope == Scope::Text),
            self.colors,
        ) && self.layers.scope != scopes[index]
        {
            self.layers.scope = scopes[index];
            self.refresh_search();
        }
        if editable
            && ui
                .place(
                    slot(row, width + 4., 0., 72., 28.),
                    egui::Button::new("Замена").selected(self.layers.replacement.is_some()),
                )
                .on_hover_text("Найти и заменить  Ctrl+H")
                .clicked()
        {
            self.layers.replacement = self
                .layers
                .replacement
                .is_none()
                .then(super::replace::Form::default);
        }
    }

    fn match_counter(&mut self, ui: &mut Ui, page: &Page, scene: &Scene, row: Rect) {
        let width = row.width();
        let count = self.layers.rows.len();
        let counter = match self.layers.current(scene, &self.canvas.selection) {
            Some(i) => format!("{} из {count}", i + 1),
            None if count == 0 => "Не найдено".into(),
            None => format!("Найдено {count}"),
        };
        ui.place(
            slot(row, 0., 0., width - 112., 28.),
            egui::Label::new(counter).truncate(),
        );
        if count > 0 {
            if ui
                .place(
                    slot(row, width - 108., 0., 48., 26.),
                    egui::Button::new("Все"),
                )
                .on_hover_text("Выделить результаты  Ctrl+A")
                .clicked()
            {
                self.select_all_layers(scene, page);
            }
            for (icon, backward, x, tip) in [
                (
                    Icon::ArrowUp,
                    true,
                    width - 56.,
                    "Предыдущее совпадение  Shift+Enter",
                ),
                (
                    Icon::ArrowDown,
                    false,
                    width - 26.,
                    "Следующее совпадение  Enter",
                ),
            ] {
                if icon
                    .button(ui, slot(row, x, 0., 26., 26.), tip, false, self.colors)
                    .clicked()
                {
                    self.navigate_matches(scene, backward);
                }
            }
        }
    }
}
