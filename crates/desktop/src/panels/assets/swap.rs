//! Замена компонента в правой панели, рядом с текущим именем и списком библиотек.
use super::{Group, Index};
use crate::{After, Canvas, Editor, Rail, actions::alignment::Targets, worker::View};
use eframe::egui::{self, Key, Ui, vec2};
use etch_core::{
    document::{Kind, Page},
    edit::Operation,
    scene::{Item, Scene},
};
use num_traits::ToPrimitive as _;
use std::collections::{BTreeSet, HashSet};

pub(in crate::panels) struct SwapPicker {
    document: String,
    revision: u64,
    selection: Vec<(String, String)>,
    index: Index,
    disabled: HashSet<String>,
    library: Option<String>,
    path: String,
    query: String,
    entries: Vec<Entry>,
    focus: bool,
    thumbnails: bool,
}

enum Entry {
    Folder(String),
    Component(usize),
}

/// Поле единственной панели замены имеет постоянный ID для проверки фокуса до отрисовки.
fn search_id() -> egui::Id {
    egui::Id::unique("component-swap-query")
}

impl Editor {
    /// egui уже снял фокус с поля поиска. Это нажатие Escape не должно снимать выделение на холсте.
    pub(crate) fn blur_swap_search(&self, ctx: &egui::Context) -> bool {
        self.inspector.swap.is_some()
            && ctx.memory(|memory| memory.had_focus_last_frame(search_id()))
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape))
    }

    /// Нажатие на название копии открывает замену в той же панели.
    pub(in crate::panels) fn swap_button(&mut self, ui: &mut Ui, items: &[&Item]) {
        let Some(first) = items.first() else {
            return;
        };
        let view = &self.view;
        let kind = first.layer.kind.shape_type();
        let Some(info) = view.components.definition_for(&first.layer) else {
            return;
        };
        if !items.iter().all(|item| {
            item.layer.kind.shape_type() == kind
                && view.components.definition_for(&item.layer).is_some()
        }) {
            return;
        }
        if !view.components.mains.contains_key(&info.id) {
            ui.weak("Оригинал удалён");
            return;
        }
        let common = items
            .iter()
            .all(|item| view.components.definition_for(&item.layer) == Some(info));
        let name = match items {
            [item] => item
                .layer
                .name
                .rsplit('/')
                .map(str::trim)
                .find(|part| !part.is_empty())
                .unwrap_or(&item.layer.name),
            _ if common => &view.components.mains[&info.id].name,
            _ => "Несколько значений",
        };
        let path = common.then(|| {
            let main = &view.components.mains[&info.id];
            crate::panels::component::title(main, info).replace(" / ", " • ")
        });
        let label = format!("Компонент {name}");
        let button = ui.add_sized(
            [(ui.available_width() - 38.).max(40.), 46.],
            egui::Button::new(""),
        );
        let area = button.rect.shrink(5.);
        let painter = ui.painter().with_clip_rect(area);
        let mut baseline = area.left_center();
        if let Some(path) = &path {
            baseline.y -= 8.;
            painter.text(
                baseline + vec2(0., 16.),
                egui::Align2::LEFT_CENTER,
                path,
                crate::style::font(11., false),
                ui.visuals().weak_text_color(),
            );
        }
        painter.text(
            baseline,
            egui::Align2::LEFT_CENTER,
            name,
            crate::style::font(12., true),
            ui.visuals().text_color(),
        );
        let button = button.on_hover_text(path.as_deref().unwrap_or(name));
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, button.enabled(), &label)
        });
        if button.clicked() && self.pending.is_none() {
            self.inspector.swap = Some(Box::new(SwapPicker::new(self, items)));
        }
    }

    /// Смена вкладки, выделения или документа завершает работу со старым списком компонентов.
    pub(in crate::panels) fn swap_panel(
        &mut self,
        ui: &mut Ui,
        page: &Page,
        scene: &Scene,
    ) -> bool {
        let Some(mut picker) = self.inspector.swap.take() else {
            return false;
        };
        if self.rail != Rail::Design
            || !self.actor.can_edit()
            || picker.document != self.view.state.document.id
            || picker.revision != self.view.state.revision
            || !picker
                .selection
                .iter()
                .map(|(id, _)| id)
                .eq(&self.canvas.selection)
        {
            return false;
        }
        let targets = Targets::new(self, scene);
        self.align_controls(ui, scene, &targets);
        if ui.button("←  КОМПОНЕНТ").clicked() {
            return true;
        }
        ui.horizontal(|ui| {
            ui.add_enabled_ui(false, |ui| self.swap_button(ui, &targets.items));
            if let [item] = targets.items.as_slice() {
                self.component_menu(ui, item, scene, page);
            }
        });
        if !picker.show(ui, self) {
            self.inspector.swap = Some(picker);
        }
        true
    }
}

impl SwapPicker {
    /// Начинаем с общей папки выбранных компонентов. Зацикливающие ссылки показываем недоступными.
    fn new(editor: &Editor, items: &[&Item]) -> Self {
        let view = &editor.view;
        let scene = &view.scenes[editor.page];
        let mut index = Index::default();
        index.refresh(view, None);
        let mut disabled = HashSet::new();
        let selection = items
            .iter()
            .filter_map(|item| {
                let mut parent = item.parent;
                while let Some(i) = parent {
                    let owner = &scene.items[i];
                    if let Some(definition) = owner
                        .layer
                        .component
                        .definition()
                        .or_else(|| view.components.definition_for(&owner.layer))
                    {
                        disabled.insert(definition.id.clone());
                    }
                    parent = owner.parent;
                }
                Some((
                    item.layer.id.clone(),
                    view.components.definition_for(&item.layer)?.id.clone(),
                ))
            })
            .collect();
        let mut current = items
            .iter()
            .filter_map(|item| view.components.definition_for(&item.layer));
        let first = current.next();
        let mut library = first.and_then(|d| d.library.clone());
        let mut path = first.map_or_else(String::new, |d| d.path.clone());
        for other in current {
            if other.library != library {
                library = None;
                path.clear();
                break;
            }
            while !path.is_empty()
                && path != other.path
                && !other.path.starts_with(&format!("{path} / "))
            {
                path.truncate(parent_path(&path).len());
            }
        }
        let mut panel = Self {
            document: view.state.document.id.clone(),
            revision: view.state.revision,
            selection,
            index,
            disabled,
            library,
            path,
            entries: Vec::new(),
            query: String::new(),
            focus: true,
            thumbnails: false,
        };
        panel.refresh(view);
        panel
    }

    /// Поиск охватывает все папки только текущей библиотеки.
    fn refresh(&mut self, view: &View) {
        self.entries.clear();
        let query = self.query.trim().to_lowercase();
        let mut folders = BTreeSet::new();
        let entries = self.index.entries(Group::Components);
        for (i, entry) in entries.iter().enumerate() {
            let Some(info) = view.components.mains[&entry.id].component.definition() else {
                continue;
            };
            if info.library != self.library {
                continue;
            }
            if !query.is_empty() {
                if self.index.matches(Group::Components, i, &query) {
                    self.entries.push(Entry::Component(i));
                }
            } else if info.path == self.path {
                self.entries.push(Entry::Component(i));
            } else {
                let rest = if self.path.is_empty() {
                    Some(info.path.as_str())
                } else {
                    info.path
                        .strip_prefix(&self.path)
                        .and_then(|name| name.strip_prefix(" / "))
                };
                if let Some(folder) = rest.and_then(|name| name.split(" / ").next()) {
                    folders.insert(folder.to_owned());
                }
            }
        }
        self.entries
            .splice(..0, folders.into_iter().map(Entry::Folder));
        if !self.thumbnails && query.is_empty() {
            self.entries.sort_by_cached_key(|entry| match entry {
                Entry::Folder(name) => name.to_lowercase(),
                Entry::Component(i) => view.components.mains[&entries[*i].id].name.to_lowercase(),
            });
        }
    }

    /// Папка и запрос действуют в рамках одной библиотеки.
    fn filters(&mut self, ui: &mut Ui, view: &View) -> bool {
        let doc = &view.state.document;
        let mut library = doc.name.as_str();
        for &i in &self.index.libraries {
            let page = &doc.pages[i];
            if page.library.as_ref().map(|link| &link.source) == self.library.as_ref() {
                library = &page.name;
            }
        }
        let field = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .id(search_id())
                .hint_text(format!("Поиск {library}"))
                .desired_width(f32::INFINITY),
        );
        field.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Поиск компонента для замены")
        });
        if std::mem::take(&mut self.focus) {
            field.request_focus();
        }
        let previous = self.library.clone();
        let thumbnails = self.thumbnails;
        egui::ComboBox::from_id_salt("swap-library")
            .selected_text(library)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.library, None, &doc.name);
                for &i in &self.index.libraries {
                    let page = &doc.pages[i];
                    if let Some(link) = &page.library {
                        ui.selectable_value(
                            &mut self.library,
                            Some(link.source.clone()),
                            &page.name,
                        );
                    }
                }
            });
        let mut reset = if previous == self.library {
            field.changed()
        } else {
            self.path.clear();
            self.query.clear();
            true
        };
        ui.horizontal(|ui| {
            let label = if self.library.is_none() {
                "ЛОКАЛЬНАЯ БИБЛИОТЕКА"
            } else {
                library
            };
            ui.add_sized(
                [(ui.available_width() - 66.).max(40.), 24.],
                egui::Label::new(label).truncate(),
            )
            .on_hover_text(label);
            ui.selectable_value(&mut self.thumbnails, false, "☷")
                .on_hover_text("Список");
            ui.selectable_value(&mut self.thumbnails, true, "▦")
                .on_hover_text("Сетка");
        });
        if self.query.trim().is_empty()
            && !self.path.is_empty()
            && ui
                .button(format!("←  {}", self.path.replace(" / ", " • ")))
                .clicked()
        {
            self.path.truncate(parent_path(&self.path).len());
            reset = true;
        }
        reset || self.thumbnails != thumbnails
    }

    /// Щелчок по строке заменяет все совместимые копии одной отменяемой правкой.
    fn show(&mut self, ui: &mut Ui, editor: &mut Editor) -> bool {
        let view = &editor.view;
        ui.label("ЗАМЕНИТЬ КОМПОНЕНТ");
        let reset = self.filters(ui, view);
        if reset {
            self.refresh(view);
        }
        if self.entries.is_empty() {
            ui.weak("Нет совпадений");
            return false;
        }
        let Some(choice) = self.list(ui, view, reset) else {
            return false;
        };
        let Some(entry) = self.entries.get(choice) else {
            return false;
        };
        match entry {
            Entry::Folder(name) => {
                if !self.path.is_empty() {
                    self.path.push_str(" / ");
                }
                self.path.push_str(name);
                self.refresh(view);
                false
            }
            Entry::Component(i) => {
                let entry = &self.index.entries(Group::Components)[*i];
                let operations = self
                    .selection
                    .iter()
                    .filter(|(_, component)| component != &entry.id)
                    .map(|(id, _)| Operation::SwapComponent {
                        id: id.clone(),
                        component: entry.id.clone(),
                    })
                    .collect::<Vec<_>>();
                if !operations.is_empty() {
                    editor.edit_at(self.revision, "Заменить компонент", operations, After::Stay);
                }
                true
            }
        }
    }

    /// В списке папки и компоненты перемешаны по имени. В сетке папки идут перед квадратными плитками.
    fn list(&self, ui: &mut Ui, view: &View, reset: bool) -> Option<usize> {
        let mut list =
            egui::ScrollArea::vertical().id_salt(("swap-components", &self.path, self.thumbnails));
        if reset {
            list = list.vertical_scroll_offset(0.);
        }
        let mut next = None;
        list.show_viewport(ui, |ui, viewport| {
            let width = ui.available_width();
            let gap = ui.spacing().item_spacing;
            let columns = ((width + gap.x) / (96. + gap.x))
                .floor()
                .to_usize()
                .unwrap_or(1)
                .max(1);
            let side = (width + gap.x) / columns.to_f32().unwrap_or(1.) - gap.x;
            let lines = if self.thumbnails {
                self.entries
                    .partition_point(|entry| matches!(entry, Entry::Folder(_)))
            } else {
                self.entries.len()
            };
            let mut top = 0.;
            for (indices, count, size) in [
                (0..lines, 1, vec2(width, 44.)),
                (lines..self.entries.len(), columns, vec2(side, side)),
            ] {
                let step = size + gap;
                let rows = indices.len().div_ceil(count);
                // В больших библиотеках рисуем только видимые строки каждой части списка.
                let first = ((viewport.top() - top) / step.y)
                    .floor()
                    .to_usize()
                    .unwrap_or(0);
                let end = ((viewport.bottom() - top) / step.y)
                    .ceil()
                    .to_usize()
                    .unwrap_or(0);
                for row in first..end.min(rows) {
                    let y = row.to_f32().unwrap_or_default().mul_add(step.y, top);
                    for col in 0..count {
                        let i = indices.start + row * count + col;
                        if i >= indices.end {
                            break;
                        }
                        let x = col.to_f32().unwrap_or_default() * step.x;
                        let rect = egui::Rect::from_min_size(ui.max_rect().min + vec2(x, y), size);
                        let builder = egui::UiBuilder::new().id_salt(i).max_rect(rect);
                        if ui
                            .scope_builder(builder, |ui| self.row(ui, view, &self.entries[i]))
                            .inner
                        {
                            next = Some(i);
                        }
                    }
                }
                top = rows.to_f32().unwrap_or_default().mul_add(step.y, top);
            }
            ui.set_min_height((top - gap.y).max(0.));
        });
        next
    }

    /// Текущий компонент отмечен, содержащий компонент виден, но выбрать его нельзя.
    fn row(&self, ui: &mut Ui, view: &View, entry: &Entry) -> bool {
        let i = match entry {
            Entry::Folder(name) => {
                return ui
                    .add_sized(
                        ui.max_rect().size(),
                        egui::Button::new(format!("▸ {name}")).truncate(),
                    )
                    .on_hover_text(name)
                    .clicked();
            }
            Entry::Component(i) => *i,
        };
        let entry = &self.index.entries(Group::Components)[i];
        let main = &view.components.mains[&entry.id];
        let name = if self.query.trim().is_empty() {
            &main.name
        } else {
            &entry.title
        };
        let selected = self
            .selection
            .iter()
            .all(|(_, component)| component == &entry.id);
        let same_kind = self.selection.first().is_some_and(|(_, id)| {
            matches!(view.components.mains[id].kind, Kind::Board { .. })
                == matches!(main.kind, Kind::Board { .. })
        });
        let enabled = !self.disabled.contains(&entry.id) && same_kind;
        if !enabled {
            ui.disable();
        }
        let action = ui
            .add_sized(ui.max_rect().size(), egui::Button::new(""))
            .on_hover_text(&entry.title);
        action.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, &entry.title)
        });
        let area = action.rect.shrink(if self.thumbnails { 5. } else { 2. });
        let mut preview = area;
        if !self.thumbnails {
            preview.set_width(area.height());
        }
        thumbnail(ui, view, &main.id, preview);
        if selected {
            ui.painter().rect_stroke(
                action.rect,
                6,
                ui.visuals().selection.stroke,
                egui::StrokeKind::Inside,
            );
        }
        if !self.thumbnails || action.hovered() || action.has_focus() {
            let mut caption = area;
            if self.thumbnails {
                caption.min.y = caption.max.y - 24.;
                ui.painter()
                    .rect_filled(caption, 3, ui.visuals().panel_fill);
            } else {
                caption.min.x = preview.max.x + 4.;
            }
            ui.painter().with_clip_rect(caption).text(
                caption.left_center() + vec2(4., 0.),
                egui::Align2::LEFT_CENTER,
                name,
                crate::style::font(12., false),
                ui.visuals().text_color(),
            );
        }
        action.clicked()
    }
}

/// Путь библиотеки состоит из сегментов, разделённых как в имени компонента.
fn parent_path(path: &str) -> &str {
    path.rsplit_once(" / ").map_or("", |(parent, _)| parent)
}

/// Рисует ветвь оригинала с текущими стилями и вложенными компонентами.
fn thumbnail(ui: &Ui, view: &View, id: &str, area: egui::Rect) {
    if !ui.is_rect_visible(area) {
        return;
    }
    let Some((scene, index)) = view.scenes.iter().find_map(|s| Some((s, s.index_of(id)?))) else {
        return;
    };
    let item = &scene.items[index];
    let mut canvas = Canvas::default();
    canvas.fit_bounds(area.shrink(3.), item.extent(), 0.);
    let painter = ui.painter().with_clip_rect(area);
    painter.rect_filled(area, 4, ui.visuals().faint_bg_color);
    let branch = scene.items[index..]
        .iter()
        .take_while(|node| node.layer.id == id || node.depth > item.depth)
        .filter(|node| !node.hidden())
        .map(|node| (node, ()));
    for (node, (), phase) in crate::viewport::paint_order(scene, branch) {
        view.paint_layer(&canvas, &painter, area, scene, node, phase);
    }
}
