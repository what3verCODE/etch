//! Search is scoped to the current page. Its rows follow the same order as the expanded tree.
use super::{Layers, Search};
use crate::{
    Editor, Library, Rail, Zoom,
    canvas::{MAX_SELECTION, TOO_MANY},
    style::{Icon, slot},
};
use eframe::egui::{self, Key, Modifiers, Rect, Ui};
use etch_core::{
    component::Components,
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

/// Один слой может совпасть с несколькими типами, например с доской и компонентом.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LayerType {
    Board,
    Group,
    Mask,
    Component,
    Text,
    Image,
    Shape,
}

impl LayerType {
    const ALL: [Self; 7] = [
        Self::Board,
        Self::Group,
        Self::Mask,
        Self::Component,
        Self::Text,
        Self::Image,
        Self::Shape,
    ];

    const fn title(self) -> &'static str {
        match self {
            Self::Board => "Доски",
            Self::Group => "Группы",
            Self::Mask => "Маски",
            Self::Component => "Компоненты",
            Self::Text => "Тексты",
            Self::Image => "Изображения",
            Self::Shape => "Формы",
        }
    }

    pub(super) fn matches(self, layer: &Layer, components: &Components) -> bool {
        let component =
            || layer.component.definition().is_some() || components.definition_for(layer).is_some();
        match self {
            Self::Board => matches!(layer.kind, Kind::Board { .. }),
            Self::Group => {
                matches!(layer.kind, Kind::Group { .. })
                    && layer.combination.is_plain()
                    && !component()
            }
            Self::Mask => layer.combination.is_mask(),
            Self::Component => component(),
            Self::Text => matches!(layer.kind, Kind::Text { .. }),
            Self::Image => layer.image_assets().next().is_some(),
            // Фотография в Penpot — прямоугольник с растровой заливкой.
            Self::Shape => {
                layer.combination.is_boolean()
                    || matches!(
                        layer.kind,
                        Kind::Rectangle | Kind::Ellipse | Kind::Path { .. } | Kind::Image { .. }
                    )
            }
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
    pub(super) const fn filtering(&self) -> bool {
        !self.query.is_empty() || !self.filters.is_empty()
    }

    pub(super) fn current(&self, scene: &Scene, selection: &[String]) -> Option<usize> {
        let [id] = selection else { return None };
        self.row_index(scene, id)
    }

    pub(in crate::panels) fn stop_search(&mut self) {
        self.search = Search::Closed;
        self.query.clear();
        self.filters.clear();
        self.replacement = None;
        self.scope = Scope::Names;
    }
}

impl Editor {
    pub(crate) fn open_layer_search(&mut self, replace: bool) {
        let scope = if replace { Scope::Text } else { Scope::Names };
        let available = replace
            && self.actor.can_edit()
            && self.view.state.document.pages[self.page].library.is_none();
        let same_mode = available == self.layers.replacement.is_some();
        if self.searching_layers() && same_mode && self.layers.scope == scope {
            self.close_layer_search();
            return;
        }
        self.preferences.panels = true;
        self.library = Library::Layers;
        if self.rail == Rail::History {
            self.rail = Rail::Design;
        }
        if !same_mode {
            self.layers.query.clear();
            self.layers.replacement = available.then(super::replace::Form::default);
        }
        self.layers.focus_search();
        self.layers.scope = scope;
        self.refresh_search();
    }

    fn searching_layers(&self) -> bool {
        self.preferences.panels
            && self.library == Library::Layers
            && self.layers.search != Search::Closed
    }

    pub(crate) fn filtering_layers(&self) -> bool {
        self.searching_layers() && self.layers.filtering()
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
        } else if let Some(mode) = &self.isolation {
            mode.roots
                .iter()
                .filter(|id| scene.get(id).is_some_and(crate::canvas::selectable))
                .take(MAX_SELECTION + 1)
                .cloned()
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
        let replacement_id = ui.make_persistent_id("layer-replacement");
        let focused = ui.memory(|m| m.has_focus(id));
        let editable = self.actor.can_edit() && page.library.is_none();
        if !editable {
            self.layers.replacement = None;
        }
        if focused || ui.memory(|m| m.has_focus(replacement_id)) {
            for (key, replace) in [(Key::F, false), (Key::H, true)] {
                if ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, key)) {
                    self.open_layer_search(replace);
                    if self.layers.search == Search::Closed {
                        return 0.;
                    }
                }
            }
        }
        self.layer_types(ui, name);
        let width = if editable {
            if Icon::More
                .button(
                    ui,
                    slot(name, name.width() - 28., 1., 28., 28.),
                    "Найти и заменить",
                    self.layers.replacement.is_some(),
                    self.colors,
                )
                .clicked()
            {
                self.open_layer_search(self.layers.replacement.is_none());
            }
            name.width() - 64.
        } else {
            name.width() - 32.
        };
        let next = focused
            && self.layers.filtering()
            && ui.input_mut(|input| {
                input.consume_key(Modifiers::NONE, Key::Enter)
                    || input.consume_key(Modifiers::SHIFT, Key::Enter)
            });
        let input = ui.place(
            slot(name, 32., 0., width, 30.),
            egui::TextEdit::singleline(&mut self.layers.query)
                .id(id)
                .hint_text("Искать слои")
                .desired_width(f32::INFINITY),
        );
        input.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Искать слои"));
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
        let row = slot(name, 0., 34., name.width() + 34., 28.);
        let mut extra = 0.;
        if let Some(mut form) = self.layers.replacement.take() {
            extra = form.show(self, ui, row, page, scene);
            if self.layers.search == Search::Closed {
                return 0.;
            }
            self.layers.replacement = Some(form);
        } else {
            self.search_scope(ui, row);
            extra += 32.;
        }
        if self.layers.filtering() {
            self.match_counter(ui, page, scene, slot(row, 0., extra, row.width(), 28.));
            extra += 32.;
        }
        extra + self.active_filters(ui, slot(row, 0., extra, row.width(), 28.))
    }

    fn refresh_search(&mut self) {
        if let Some(form) = self.layers.replacement.as_mut() {
            form.cancel_review();
        }
        self.layers.jump_top = true;
        self.update_rows();
    }

    pub(super) fn search_scope(&mut self, ui: &mut Ui, row: Rect) {
        let half = row.width() / 2.;
        for (scope, x, label) in [
            (Scope::Text, 0., "Текст на холсте"),
            (Scope::Names, half, "Имена слоёв"),
        ] {
            let active = self.layers.scope == scope;
            if ui
                .place(
                    slot(row, x, 0., half, 28.),
                    egui::RadioButton::new(active, label),
                )
                .clicked()
                && !active
            {
                self.layers.scope = scope;
                self.refresh_search();
            }
        }
    }

    /// Выбор типа добавляет его к списку. Снять только этот фильтр можно под полем поиска.
    fn layer_types(&mut self, ui: &Ui, name: Rect) {
        let filters = &mut self.layers.filters;
        let button = Icon::Filter.button(
            ui,
            slot(name, 0., 1., 28., 28.),
            "Фильтр",
            !filters.is_empty(),
            self.colors,
        );
        let mut changed = false;
        egui::Popup::from_toggle_button_response(&button).show(|ui| {
            ui.set_width(name.width() - 18.);
            for kind in LayerType::ALL {
                let selected = filters.contains(&kind);
                if ui.selectable_label(selected, kind.title()).clicked() {
                    if !selected {
                        filters.push(kind);
                        changed = true;
                    }
                    ui.close();
                }
            }
        });
        if changed {
            self.refresh_search();
        }
    }

    fn active_filters(&mut self, ui: &mut Ui, row: Rect) -> f32 {
        if self.layers.filters.is_empty() {
            return 0.;
        }
        let mut removed = None;
        let mut filters = ui.new_child(egui::UiBuilder::new().max_rect(row));
        let height = filters
            .horizontal_wrapped(|ui| {
                for &kind in &self.layers.filters {
                    let title = kind.title();
                    let button = ui.button(format!("{title} ×"));
                    button.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            true,
                            format!("Снять фильтр {title}"),
                        )
                    });
                    if button.clicked() {
                        removed = Some(kind);
                    }
                }
            })
            .response
            .rect
            .height();
        if let Some(kind) = removed {
            self.layers.filters.retain(|other| *other != kind);
            self.refresh_search();
        }
        height + 4.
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
                .on_hover_text(format!(
                    "Выделить результаты  {}",
                    crate::style::shortcut(ui, Modifiers::COMMAND, Key::A)
                ))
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
