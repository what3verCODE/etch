mod assets;
pub use assets::Assets;
mod catalog;
pub use catalog::Browser;
mod component;
mod inspector;
mod layers;
pub use layers::Layers;
pub use layers::branch_rows;
mod layout;
mod libraries;
pub use libraries::LibraryUpdate;
mod menu;
pub use menu::ShortcutHelp;
mod pages;
mod rename;
pub use pages::Pages;
mod tokens;
pub use tokens::TokenEditor;
mod typography;
pub use inspector::{Inspector, decimal};

use crate::{
    Editor, Library, Rail, Tool, Zoom, section,
    style::{Icon, Palette, font, hit, slot},
};
use eframe::egui::{self, Align2, Key, Rect, RichText, ScrollArea, Ui, vec2};
use etch_core::{
    document::{Document, Page, new_id},
    scene::Scene,
};
use std::sync::Arc;

fn edge_scroll(ui: &Ui, area: Rect, top: f32, rows: usize, height: f32) -> Option<f32> {
    use num_traits::ToPrimitive as _;
    let point = ui.input(|input| input.pointer.latest_pos())?;
    if !area.contains(point) {
        return None;
    }
    let step = ui.input(|input| input.stable_dt.min(0.05)) * 450.;
    let offset = if point.y < area.top() + 12. {
        (top - step).max(0.)
    } else if point.y > area.bottom() - 12. {
        // Clamp before hit testing, so the drop target stays under the pointer.
        let limit = rows.to_f32()?.mul_add(height, -area.height()).max(0.);
        (top + step).min(limit)
    } else {
        return None;
    };
    if (offset - top).abs() > f32::EPSILON {
        ui.ctx().request_repaint();
    }
    Some(offset)
}

fn tabs(ui: &Ui, area: Rect, labels: &[&str], selected: usize, colors: Palette) -> Option<usize> {
    ui.painter().rect_filled(area, 8, colors.well);
    let count = u16::try_from(labels.len()).unwrap_or(1);
    let width = (area.width() - 4.) / f32::from(count);
    let mut x = 2.;
    let mut chosen = None;
    for (i, label) in labels.iter().enumerate() {
        let rect = slot(area, x, 2., width, area.height() - 4.);
        let response = hit(ui, rect, label, label);
        let active = selected == i;
        if active || response.hovered() {
            ui.painter().rect_filled(rect, 7, colors.highlight);
        }
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            font(12., false),
            if active { colors.accent } else { colors.dim },
        );
        if response.clicked() {
            chosen = Some(i);
        }
        x += width;
    }
    chosen
}

/// Видимость и текущая точка захвата живут до закрытия окна. Выбранная ширина относится к профилю.
#[derive(Default)]
pub enum Sidebar {
    #[default]
    Open,
    Resizing(f32),
    Collapsed,
}

/// Для узких окон оставляем исходную адаптивную ширину и место под инструменты.
fn sidebar_limits(window: f32) -> (f32, f32) {
    let base = (window * 0.22).clamp(228., 318.);
    let limit = (window - base - crate::viewport::TOOLBAR_WIDTH).clamp(base, 500.);
    (base, limit)
}

impl Editor {
    pub(super) fn panel_widths(&self, window: f32) -> (f32, f32) {
        if !self.preferences.panels {
            return (0., 0.);
        }
        let (base, limit) = sidebar_limits(window);
        let width = if matches!(self.sidebar, Sidebar::Collapsed) {
            0.
        } else {
            self.preferences
                .sidebar_width
                .map_or(base, |w| f32::from(w).clamp(base, limit))
        };
        (width, base)
    }

    pub(super) fn expand_sidebar_button(&self, center: Rect) -> Option<Rect> {
        (self.preferences.panels && matches!(self.sidebar, Sidebar::Collapsed))
            .then(|| slot(center, 12., 48., 32., 44.))
    }

    /// Разделитель перекрывает край холста и сохраняет смещение места захвата внутри ручки.
    pub(super) fn sidebar_handle(&mut self, ui: &Ui, center: Rect) {
        use num_traits::ToPrimitive as _;
        if !self.preferences.panels {
            return;
        }
        if let Some(arrow) = self.expand_sidebar_button(center) {
            ui.painter().rect_filled(arrow, 7, self.colors.panel);
            if Icon::Right
                .button(ui, arrow, "Расширить боковую панель", false, self.colors)
                .clicked()
            {
                self.sidebar = Sidebar::Open;
            }
            return;
        }
        let edge = slot(center, 0., 52., 8., (center.height() - 52.).max(0.));
        let id = ui.make_persistent_id("left_sidebar_resize");
        let drag = ui
            .interact(edge, id, egui::Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if drag.hovered() || drag.dragged() {
            ui.painter().vline(
                edge.left(),
                edge.y_range(),
                egui::Stroke::new(1.5, self.colors.accent),
            );
        }
        if drag.drag_started() {
            self.sidebar = Sidebar::Resizing(center.left() - ui.max_rect().left());
        }
        if let Some(delta) = drag.total_drag_delta()
            && let Sidebar::Resizing(width) = self.sidebar
        {
            let (base, limit) = sidebar_limits(ui.max_rect().width());
            self.preferences.sidebar_width = (width + delta.x).round().clamp(base, limit).to_u16();
            ui.ctx().request_repaint();
        } else {
            self.sidebar = Sidebar::Open;
        }
    }

    fn switch_search_panel(&mut self, field: &egui::Response) {
        let (key, next) = match self.library {
            Library::Layers => (Key::I, Library::Assets),
            Library::Assets => (Key::L, Library::Layers),
        };
        if field.has_focus()
            && field
                .ctx
                .input_mut(|input| input.consume_key(egui::Modifiers::ALT, key))
        {
            field.surrender_focus();
            self.library = next;
            field.ctx.request_repaint();
        }
    }

    pub(super) fn left(&mut self, ui: &mut Ui, page: &Page, scene: &Scene) {
        let area = ui.max_rect();
        let colors = self.colors;
        self.file_header(ui, area, page, scene);
        let collapse = slot(area, area.width() - 40., 52., 28., 36.);
        if Icon::Left
            .button(ui, collapse, "Свернуть боковую панель", false, colors)
            .clicked()
        {
            self.sidebar = Sidebar::Collapsed;
        }
        let active = if self.rail == Rail::History {
            2
        } else {
            usize::from(self.library == Library::Assets)
        };
        if let Some(tab) = tabs(
            ui,
            slot(area, 12., 52., area.width() - 56., 36.),
            &["СЛОИ", "РЕСУРСЫ", "ИСТОРИЯ"],
            active,
            colors,
        ) {
            if tab == 2 {
                self.rail = Rail::History;
            } else {
                self.library = if tab == 0 {
                    Library::Layers
                } else {
                    Library::Assets
                };
                if self.rail == Rail::History {
                    self.rail = Rail::Design;
                }
            }
        }
        if self.library == Library::Assets {
            self.assets(&mut section(
                ui,
                slot(area, 14., 105., area.width() - 28., area.height() - 118.),
                "assets",
            ));
            return;
        }
        let split = (area.height() * 0.296).clamp(204., 350.);
        self.pages(ui, area, split);
        if self.view.state.document.pages[self.page].id == page.id {
            self.layer_tree(ui, page, scene, split);
        }
    }

    fn file_header(&mut self, ui: &mut Ui, area: Rect, page: &Page, scene: &Scene) {
        use etch_core::protocol::ProjectLocation;

        let colors = self.colors;
        let head = slot(area, 12., 4., area.width() - 24., 44.);
        let link = slot(head, 0., 0., head.width() - 32., head.height());
        let response = hit(ui, link, "file-header", "Открыть документы");
        let p = ui.painter();
        if response.hovered() {
            p.rect_filled(link, 6, colors.field);
        }
        Icon::Layers.draw(p, slot(head, 0., 6., 30., 30.), colors.text);
        let active = if self.offline.is_some() {
            egui::Color32::LIGHT_RED
        } else if self.pending.is_some() {
            egui::Color32::GOLD
        } else {
            colors.accent
        };
        p.circle_filled(head.min + vec2(39., 30.), 2.5, active);
        let title = slot(link, 47., 18., link.width() - 47., 24.);
        p.with_clip_rect(title).text(
            title.left_center(),
            Align2::LEFT_CENTER,
            &self.view.state.document.name,
            font(14., true),
            colors.text,
        );
        self.main_menu(ui, head, page, scene);
        let project = match &self.location {
            ProjectLocation::Drafts => "ЧЕРНОВИКИ",
            ProjectLocation::Shared => "ОБЩИЙ ДОСТУП",
            ProjectLocation::Named(name) => name,
        };
        let caption = slot(link, 36., 4., link.width() - 36., 15.);
        let project_link = section(ui, caption, "current-project").add(
            egui::Label::new(
                RichText::new(project)
                    .font(font(10., false))
                    .color(colors.dim),
            )
            .truncate()
            .sense(egui::Sense::click())
            .selectable(false),
        );
        project_link.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, project_link.enabled(), project)
        });
        if response
            .on_hover_ui(|ui| {
                ui.label(project);
                ui.label("Документы и настройки");
                if self.offline.is_some() {
                    ui.weak("Нет связи. Показаны последние доступные данные.");
                }
            })
            .clicked()
            || project_link.clicked()
        {
            self.send(crate::Command::Catalog);
        }
    }

    pub(super) fn right(&mut self, ui: &mut Ui, page: &Page, scene: &Scene) {
        let area = ui.max_rect();
        self.controls(ui, area, page, scene);
        let active = match self.rail {
            Rail::Design => 0,
            Rail::Prototype => 1,
            Rail::Inspect => 2,
            _ => 3,
        };
        if let Some(i) = tabs(
            ui,
            slot(area, 12., 48., area.width() - 24., 36.),
            &["ДИЗАЙН", "ПРОТОТИП", "ОСМОТР"],
            active,
            self.colors,
        ) {
            self.rail = match i {
                0 => Rail::Design,
                1 => Rail::Prototype,
                _ => Rail::Inspect,
            };
            if self.canvas.tool == Tool::Comment || self.rail == Rail::Prototype {
                self.choose(Tool::Move);
            }
        }
        let mut panel = section(
            ui,
            slot(area, 12., 98., area.width() - 24., area.height() - 111.),
            "properties",
        );
        if self.swap_panel(&mut panel, page, scene) {
            return;
        }
        if self.rail == Rail::Comments {
            self.comments(&mut panel, page);
            return;
        }
        // Автопрокрутка к типографике на время ввода не сдвигает свойства следующего выделения.
        let editing_text = self.rail == Rail::Design && self.inline.is_some();
        ScrollArea::vertical()
            .id_salt(("rail", active, editing_text))
            .show(&mut panel, |ui| {
                ui.set_min_width(ui.available_width());
                match self.rail {
                    Rail::Design => self.design(ui, page, scene),
                    Rail::Inspect => self.inspect(ui, scene),
                    Rail::Comments => (),
                    Rail::History => self.history(ui),
                    Rail::Prototype => self.prototype(ui, page, scene),
                }
                if matches!(self.rail, Rail::Design | Rail::Inspect) {
                    self.export_controls(ui);
                }
            });
    }

    fn snapping_controls(&mut self, ui: &mut Ui) {
        let shift = crate::style::keys(ui, egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT));
        let snap = crate::style::shortcut(ui, egui::Modifiers::COMMAND, Key::Backslash);
        ui.checkbox(&mut self.preferences.dynamic, "Выравнивание по объектам")
            .on_hover_text(snap);
        ui.checkbox(&mut self.preferences.guides.snap, "Привязка к направляющим")
            .on_hover_text(format!("{shift}+G    К видимым направляющим линеек."));
        ui.checkbox(
            &mut self.preferences.guides.grids,
            "Привязка к сеткам досок",
        )
        .on_hover_text(format!("{shift}+'    К линиям видимой сетки своей доски."));
        ui.checkbox(&mut self.preferences.pixels.snap, "Привязка к пикселям")
            .on_hover_text("Переключить клавишей запятой");
        ui.checkbox(&mut self.preferences.pixels.visible, "Пиксельная сетка")
            .on_hover_text("Shift+,    Видна при масштабе от 800%.");
    }

    fn controls(&mut self, ui: &mut Ui, area: Rect, page: &Page, scene: &Scene) {
        let colors = self.colors;
        let origin = area.width() - 183.;
        let avatar = slot(area, 14., 12., 24., 24.);
        ui.painter()
            .circle_filled(avatar.center(), 11., egui::Color32::from_rgb(223, 241, 111));
        ui.painter().text(
            avatar.center(),
            Align2::CENTER_CENTER,
            "ET",
            font(10., true),
            egui::Color32::BLACK,
        );
        if hit(ui, avatar, "theme", "Тема")
            .on_hover_text(format!(
                "Сменить тему   {}",
                crate::style::shortcut(ui, egui::Modifiers::ALT, Key::M)
            ))
            .clicked()
        {
            self.toggle_theme(ui.ctx());
        }
        let mut zoom = section(ui, slot(area, origin.max(42.), 10., 64., 32.), "zoom");
        let scale = self.canvas.camera.zoom;
        let percentage = format!("{:.0}%", scale * 100.);
        let button = zoom.button(RichText::new(&percentage).size(12.));
        egui::Popup::menu(&button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.horizontal(|ui| {
                    for (icon, label, factor) in [
                        (Icon::Minus, "Отдалить", 1. / etch_core::scene::Camera::STEP),
                        (Icon::Plus, "Приблизить", etch_core::scene::Camera::STEP),
                    ] {
                        let rect = ui.allocate_space(vec2(28., 28.)).1;
                        if icon.button(ui, rect, label, false, colors).clicked() {
                            self.zoom = Some(Zoom::Exact(scale * factor));
                        }
                        if icon == Icon::Minus {
                            ui.add_sized(vec2(52., 28.), egui::Label::new(&percentage));
                        }
                    }
                    if ui.button("Сброс").on_hover_text("Shift+0").clicked() {
                        self.zoom = Some(Zoom::Exact(1.));
                        ui.close();
                    }
                });
                for (label, command) in [
                    (
                        "Масштабировать, чтобы всё вместилось     Shift+1",
                        Zoom::All,
                    ),
                    ("Масштабировать до выбранного     Shift+2", Zoom::Selected),
                ] {
                    if ui.button(label).clicked() {
                        self.zoom = Some(command);
                        ui.close();
                    }
                }
                ui.separator();
                ui.checkbox(&mut self.preferences.rulers, "Линейки");
                ui.checkbox(
                    &mut self.preferences.guides.visible,
                    format!(
                        "Сетки и направляющие    {}",
                        crate::style::shortcut(ui, egui::Modifiers::COMMAND, Key::Quote)
                    ),
                );
                self.snapping_controls(ui);
                if ui.button("Скрыть панели    \\").clicked() {
                    self.preferences.panels = false;
                    ui.close();
                }
            });
        let mut x = area.width() - 116.;
        for (icon, label, rail) in [
            (Icon::Comment, "Комментарии  C", Rail::Comments),
            (Icon::History, "История", Rail::History),
            (Icon::Play, "Просмотр  G V", Rail::Prototype),
        ] {
            let active = self.rail == rail;
            if icon
                .button(ui, slot(area, x, 9., 31., 30.), label, active, colors)
                .clicked()
            {
                if rail == Rail::Prototype {
                    self.play(page, scene);
                    continue;
                }
                self.choose(if rail == Rail::Comments && !active {
                    Tool::Comment
                } else {
                    Tool::Move
                });
                self.rail = if active { Rail::Design } else { rail };
            }
            x += 36.;
        }
    }

    fn history(&mut self, ui: &mut Ui) {
        self.version_panel(ui);
        ui.horizontal(|ui| {
            ui.label("ИСТОРИЯ");
            if !self.actor.can_edit() {
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (icon, label, key, redo) in [
                    (Icon::Redo, "Повторить", Key::Y, true),
                    (Icon::Undo, "Отменить", Key::Z, false),
                ] {
                    let name = format!(
                        "{label}  {}",
                        crate::style::shortcut(ui, egui::Modifiers::COMMAND, key)
                    );
                    let rect = ui.allocate_space(vec2(28., 28.)).1;
                    if icon.button(ui, rect, &name, false, self.colors).clicked() {
                        self.undo(redo);
                    }
                }
            });
        });
        let view = Arc::clone(&self.view);
        for change in view.state.history.iter().rev() {
            ui.separator();
            ui.colored_label(
                self.colors.dim,
                format!(
                    "#{}    {}",
                    change.revision,
                    change
                        .member
                        .as_ref()
                        .map_or_else(|| change.author.name(), |m| m.name.as_str())
                ),
            );
            ui.horizontal_wrapped(|ui| {
                ui.label(&change.label);
                if self.actor.can_edit() && ui.small_button("Отменить").clicked() {
                    self.revert(change.revision);
                }
            });
        }
        ui.separator();
        ui.colored_label(self.colors.dim, "Исходный документ");
    }

    pub(super) fn welcome(&mut self, ui: &mut Ui) {
        if self.opening {
            ui.painter().rect_filled(ui.max_rect(), 0, self.colors.well);
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() - 112.).max(0.) * 0.5);
                ui.label(
                    RichText::new("Etch")
                        .size(30.)
                        .strong()
                        .color(self.colors.accent),
                );
                ui.add_space(16.);
                ui.spinner();
                ui.add_space(8.);
                ui.colored_label(self.colors.dim, "Открываю документ…");
            });
            return;
        }
        let area = ui.max_rect();
        let empty = self.documents.as_ref().is_none_or(Vec::is_empty);
        let height = if empty {
            if self.actor.can_edit() { 268. } else { 190. }
        } else {
            540.
        };
        let size = vec2(560., (area.height() - 70.).min(height));
        let card = Rect::from_center_size(area.center(), size);
        ui.painter().rect_filled(area, 0, self.colors.well);
        ui.painter().rect_filled(card, 14, self.colors.panel);
        let ui = &mut section(ui, card.shrink(28.), "welcome");
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Etch")
                    .size(23.)
                    .strong()
                    .color(self.colors.accent),
            );
            if let Some(member) = &self.member {
                ui.add_space(6.);
                let title = format!("{} · {}", member.name, crate::team::role_name(self.actor));
                ui.add(egui::Label::new(RichText::new(&title).color(self.colors.dim)).truncate())
                    .on_hover_text(title);
            }
        });
        ui.add_space(18.);
        let Some(documents) = self.documents.take() else {
            ui.spinner();
            return;
        };
        if documents.is_empty() {
            ui.heading("В проекте пока нет документов");
            ui.add_space(8.);
            ui.label(if self.actor.can_edit() {
                "Создай первый макет или перетащи сюда файл .etch или .penpot."
            } else {
                "Когда в проект добавят макет, он появится здесь автоматически."
            });
        } else {
            ui.heading("Документы проекта");
        }
        if self.actor.can_edit() {
            ui.add_space(16.);
            self.project_choice(ui);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(self.pending.is_none(), |ui| {
                    self.new_document(ui);
                    self.import_button(ui);
                });
            });
        }
        if !documents.is_empty() {
            ui.add_space(16.);
            self.catalog_rows(ui, &documents);
        }
        self.documents = Some(documents);
    }

    pub(super) fn refresh_catalog(&mut self, directory: crate::worker::Directory) {
        if self.documents.is_some() || self.view.catalog_only {
            self.projects.refresh(directory.projects);
            self.documents = Some(directory.documents);
            self.catalog_changed();
        }
    }

    pub(super) fn dismiss_catalog(&mut self) {
        self.browser = Browser::default();
        self.team = None;
        self.documents = None;
        self.send(crate::Command::CloseCatalog);
    }

    pub(super) fn catalog_changed(&mut self) {
        self.browser.invalidate();
        if !self.view.catalog_only
            && let Some(current) = self.documents.as_ref().and_then(|docs| {
                docs.iter()
                    .find(|row| row.id == self.view.state.document.id)
            })
        {
            self.location.clone_from(&current.location);
        }
    }

    fn catalog_rows(&mut self, ui: &mut Ui, documents: &[etch_core::protocol::Summary]) -> bool {
        let mut browser = std::mem::take(&mut self.browser);
        let close = browser.show(self, ui, documents);
        self.browser = browser;
        close
    }

    fn new_document(&mut self, ui: &mut Ui) -> bool {
        if ui
            .add_enabled(
                self.actor.can_edit(),
                egui::Button::new("+   Новый документ"),
            )
            .clicked()
        {
            let doc = Document::new(
                &new_id(),
                "Без названия",
                vec![Page::new(&new_id(), "Страница 1")],
            );
            self.import_document(doc);
            return true;
        }
        false
    }

    fn import_button(&mut self, ui: &mut Ui) -> bool {
        if ui
            .add_enabled(self.actor.can_edit(), egui::Button::new("Импорт…"))
            .clicked()
        {
            self.open_import();
            return true;
        }
        false
    }

    pub(super) fn catalog(&mut self, ctx: &egui::Context) {
        let Some(documents) = self.documents.take() else {
            return;
        };
        let mut open = true;
        let mut close = self.team.is_none()
            && !egui::Popup::is_any_open(ctx)
            && ctx.input(|i| i.key_pressed(Key::Escape))
            && !self.browser.clear_query();
        egui::Window::new("Документы")
            .open(&mut open)
            .default_width(560.)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0., 0.))
            .show(ctx, |ui| {
                if let Some(panel) = &mut self.team {
                    if panel.show(ui, &self.worker, &documents) {
                        self.team = None;
                    }
                    return;
                }
                close |= self.catalog_actions(ui, documents.iter().any(|d| d.id == "benchmark"));
                if let Some((id, report)) = &self.imported
                    && *id == self.view.state.document.id
                    && !report.issues.is_empty()
                    && ui.button("Отчёт об импорте").clicked()
                {
                    self.dialog = Some(crate::files::Dialog::Issues(Arc::clone(report)));
                    close = true;
                }
                ui.separator();
                close |= self.catalog_rows(ui, &documents);
                ui.separator();
                ui.horizontal(|ui| {
                    if self.service.is_none()
                        && crate::team::owner(self.actor, self.member.as_ref())
                        && ui.button("Команда и проекты").clicked()
                    {
                        self.team = Some(crate::team::Panel::open(&self.worker));
                    }
                    let rect = ui.allocate_space(vec2(30., 30.)).1;
                    if Icon::Sun
                        .button(ui, rect, "Тема", false, self.colors)
                        .clicked()
                    {
                        self.toggle_theme(ctx);
                    }
                    let info = format!(
                        "Etch {}    ·    {}",
                        env!("CARGO_PKG_VERSION"),
                        self.member.as_ref().map_or_else(
                            || crate::team::role_name(self.actor),
                            |member| member.name.as_str()
                        )
                    );
                    ui.add(egui::Label::new(&info).truncate())
                        .on_hover_text(info);
                });
            });
        if (open && !close) || self.team_pending() {
            self.documents = Some(documents);
        } else {
            self.dismiss_catalog();
        }
    }

    fn catalog_actions(&mut self, ui: &mut Ui, benchmark: bool) -> bool {
        let mut close = false;
        self.project_choice(ui);
        ui.horizontal(|ui| {
            close |= self.new_document(ui);
            if ui
                .add_enabled(
                    self.actor.can_edit() || benchmark,
                    egui::Button::new("Сцена 10 100"),
                )
                .clicked()
            {
                if benchmark {
                    self.send(crate::Command::Open("benchmark".into()));
                } else {
                    self.import_document(Document::benchmark());
                }
                close = true;
            }
            close |= self.import_button(ui);
        });

        close
    }
}
