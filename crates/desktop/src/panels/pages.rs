//! Operations on the page list keep their own gesture and draft, independent of canvas tools.
use super::rename::Rename;
use crate::{
    After, Editor, section,
    style::{Icon, font, row, slot},
};
use eframe::egui::{self, Align2, Key, PointerButton, Rect, ScrollArea, Sense, Ui, vec2};
use etch_core::{
    document::{Page, new_id},
    edit::Operation,
};
use std::sync::Arc;

const HEIGHT: f32 = 32.;

#[derive(Default)]
pub struct Pages {
    active: Option<(String, usize)>,
    offset: f32,
    reveal: Option<String>,
    rename: Option<Rename>,
    drag: Option<Drag>,
}

struct Drag {
    id: String,
    base: u64,
    index: usize,
}

impl Pages {
    pub(crate) fn cancel_drag(&mut self) {
        self.drag = None;
    }

    fn request_rename(&mut self, page: &Page) {
        self.rename = Some(Rename::new(&page.id, &page.name));
        self.reveal = Some(page.id.clone());
    }

    fn reveal_offset(
        &mut self,
        pages: &[Page],
        selected: usize,
        height: f32,
        pending: bool,
    ) -> Option<f32> {
        let active = &pages[selected];
        let changed = self
            .active
            .as_ref()
            .is_none_or(|(id, index)| *id != active.id || *index != selected);
        if changed {
            self.active = Some((active.id.clone(), selected));
        }
        let requested = if pending {
            None
        } else {
            self.reveal
                .take()
                .and_then(|id| pages.iter().position(|page| page.id == id))
        };
        let index = requested.or_else(|| changed.then_some(selected))?;
        let top = f32::from(u16::try_from(index).ok()?) * HEIGHT;
        let offset = self.offset.min(top).max(top + HEIGHT - height);
        Some(offset.max(0.))
    }
}

impl Editor {
    pub(super) fn pages(&mut self, ui: &mut Ui, area: Rect, split: f32) {
        let view = Arc::clone(&self.view);
        let pages = &view.state.document.pages;
        self.page_header(ui, area, pages);
        let panel = slot(area, 0., 136., area.width(), split - 144.);
        let mut list = section(ui, panel, "pages");
        list.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::vertical().id_salt(&view.state.document.id);
        let state = &mut self.page_list;
        if !self.actor.can_edit()
            || state.rename.as_ref().is_some_and(|draft| {
                !pages
                    .iter()
                    .any(|page| page.id == draft.id && page.library.is_none())
            })
        {
            state.rename = None;
            state.drag = None;
        }
        let mut offset =
            state.reveal_offset(pages, self.page, panel.height(), self.pending.is_some());
        if state.drag.is_some() {
            offset = super::edge_scroll(ui, panel, state.offset, pages.len(), HEIGHT).or(offset);
        }
        if let Some(top) = offset {
            scroll = scroll.vertical_scroll_offset(top);
        }
        let mut drop_at = None;
        let output = scroll.show_rows(&mut list, HEIGHT, pages.len(), |ui, range| {
            for index in range {
                let rect = row(ui, HEIGHT);
                self.page_row(ui, rect, pages, index);
                if self.page_list.drag.is_some()
                    && let Some(point) = ui.input(|i| i.pointer.latest_pos())
                    && rect.intersect(panel).contains(point)
                {
                    let after = point.y >= rect.center().y;
                    let edge = if after { rect.bottom() } else { rect.top() };
                    ui.painter().hline(
                        rect.x_range(),
                        edge,
                        egui::Stroke::new(2., self.colors.accent),
                    );
                    drop_at = Some(index + usize::from(after));
                }
            }
        });
        self.page_list.offset = output.state.clamped_offset().y;
        self.finish_page_drag(ui, pages, drop_at);
    }

    fn page_header(&mut self, ui: &Ui, area: Rect, pages: &[Page]) {
        let colors = self.colors;
        ui.painter().text(
            area.min + vec2(20., 115.),
            Align2::LEFT_CENTER,
            "СТРАНИЦЫ",
            font(12., false),
            colors.dim,
        );
        Icon::Down.draw(ui.painter(), slot(area, 6., 109., 12., 12.), colors.dim);
        let index = self.page;
        for (x, icon, label, target) in [
            (
                90.,
                Icon::ArrowUp,
                "Предыдущая страница",
                index.checked_sub(1),
            ),
            (
                62.,
                Icon::ArrowDown,
                "Следующая страница",
                (index + 1 < pages.len()).then_some(index + 1),
            ),
        ] {
            let rect = slot(area, area.width() - x, 102., 26., 26.);
            if let Some(next) = target {
                if icon.button(ui, rect, label, false, colors).clicked() {
                    self.go_to(&pages[next].id);
                }
            } else {
                icon.draw(
                    ui.painter(),
                    rect.shrink(5.),
                    colors.dim.gamma_multiply(0.45),
                );
            }
        }
        if self.actor.can_edit()
            && pages.len() < 1024
            && Icon::Plus
                .button(
                    ui,
                    slot(area, area.width() - 34., 102., 26., 26.),
                    "Новая страница",
                    false,
                    colors,
                )
                .clicked()
        {
            let id = new_id();
            let mut number = pages.len() + 1;
            let name = loop {
                let candidate = format!("Страница {number}");
                if pages.iter().all(|page| page.name != candidate) {
                    break candidate;
                }
                number += 1;
            };
            let page = Page::new(&id, &name);
            self.edit(
                "Создать страницу",
                vec![Operation::AddPage { page, index: None }],
                After::Page(id),
            );
        }
    }

    fn page_row(&mut self, ui: &mut Ui, rect: Rect, pages: &[Page], index: usize) {
        let page = &pages[index];
        if self
            .page_list
            .rename
            .as_ref()
            .is_some_and(|draft| draft.id == page.id)
        {
            self.rename_page_input(ui, rect, page);
            return;
        }
        let editable = self.actor.can_edit() && page.library.is_none();
        let sense = if editable {
            Sense::click_and_drag()
        } else {
            Sense::click()
        };
        let response = ui.interact(rect, ui.make_persistent_id(&page.id), sense);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &page.name));
        let active = index == self.page;
        if !active
            && let Some(route) = &mut self.route
            && ui.clip_rect().contains(rect.center())
        {
            route.page(&page.id, rect.center());
        }
        let colors = self.colors;
        if active || response.hovered() {
            ui.painter().rect_filled(
                rect,
                0,
                if active {
                    colors.highlight
                } else {
                    colors.field
                },
            );
        }
        let ink = if active { colors.accent } else { colors.dim };
        let icon = if page.library.is_some() {
            Icon::Link
        } else {
            Icon::File
        };
        icon.draw(ui.painter(), slot(rect, 10., 9., 14., 14.), ink);
        ui.painter().with_clip_rect(rect).text(
            rect.left_center() + vec2(30., 0.),
            Align2::LEFT_CENTER,
            &page.name,
            font(12., false),
            ink,
        );
        if response.clicked() {
            self.go_to(&page.id);
        }
        if !editable {
            return;
        }
        if response.double_clicked() {
            self.page_list.request_rename(page);
        }
        if response.drag_started_by(PointerButton::Primary) {
            self.page_list.drag = Some(Drag {
                id: page.id.clone(),
                base: self.view.state.revision,
                index,
            });
        }
        response.context_menu(|ui| self.page_menu(ui, pages, index));
    }

    fn page_menu(&mut self, ui: &mut Ui, pages: &[Page], index: usize) {
        let page = &pages[index];
        if ui.button("Переименовать страницу").clicked() {
            self.page_list.request_rename(page);
            ui.close();
        }
        if ui
            .add_enabled(
                pages.len() < 1024,
                egui::Button::new("Дублировать страницу"),
            )
            .clicked()
        {
            let id = new_id();
            let command = Operation::DuplicatePage {
                id: page.id.clone(),
                new_id: id.clone(),
                name: None,
                index: None,
            };
            self.edit("Дублировать страницу", vec![command], After::Page(id));
            ui.close();
        }
        ui.separator();
        for (name, target) in [
            ("Переместить выше", index.saturating_sub(1)),
            ("Переместить ниже", (index + 1).min(pages.len() - 1)),
            ("В начало списка", 0),
            ("В конец списка", pages.len() - 1),
        ] {
            if ui
                .add_enabled(target != index, egui::Button::new(name))
                .clicked()
            {
                self.move_page(page, target);
                ui.close();
            }
        }
        ui.separator();
        if ui
            .add_enabled(pages.len() > 1, egui::Button::new("Удалить страницу"))
            .clicked()
        {
            self.edit(
                "Удалить страницу",
                vec![Operation::DeletePage {
                    id: page.id.clone(),
                }],
                After::Stay,
            );
            ui.close();
        }
    }

    fn move_page(&mut self, page: &Page, index: usize) {
        self.page_list.reveal = Some(page.id.clone());
        self.edit(
            "Переместить страницу",
            vec![Operation::ReorderPage {
                id: page.id.clone(),
                index,
            }],
            After::Stay,
        );
    }

    fn finish_page_drag(&mut self, ui: &Ui, pages: &[Page], drop_at: Option<usize>) {
        if ui.input(|input| input.key_pressed(Key::Escape)) {
            self.page_list.drag = None;
            return;
        }
        if ui.input(|input| input.pointer.primary_down()) {
            return;
        }
        let (Some(drag), Some(position)) = (self.page_list.drag.take(), drop_at) else {
            return;
        };
        if !ui.input(|input| input.pointer.button_released(PointerButton::Primary)) {
            return;
        }
        if drag.base != self.view.state.revision
            || pages.get(drag.index).is_none_or(|page| page.id != drag.id)
        {
            self.flash("Страницы изменились, повтори перемещение");
            return;
        }
        let index = position - usize::from(position > drag.index);
        if index != drag.index {
            self.move_page(&pages[drag.index], index);
        }
    }

    fn rename_page_input(&mut self, ui: &mut Ui, rect: Rect, page: &Page) {
        match Rename::edit(
            &mut self.page_list.rename,
            ui,
            rect.shrink2(vec2(8., 2.)),
            "Имя страницы",
            &page.name,
        ) {
            Ok(Some(name)) => self.edit(
                "Переименовать страницу",
                vec![Operation::RenamePage {
                    id: page.id.clone(),
                    name,
                }],
                After::Stay,
            ),
            Err(error) => self.error = Some(error),
            Ok(None) => (),
        }
    }
}
