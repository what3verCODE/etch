use crate::{
    Editor,
    style::{Icon, Palette, font, hit, row, slot},
    worker::View,
};
use eframe::egui::{self, Align2, ScrollArea, Ui, vec2};
use etch_core::{
    document::Page,
    protocol::{Actor, Snapshot, Thread},
    team::Member,
};
use std::sync::{Arc, Weak};

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Status {
    #[default]
    Open,
    Closed,
    All,
}

impl Status {
    const fn includes(self, closed: bool) -> bool {
        match self {
            Self::Open => !closed,
            Self::Closed => closed,
            Self::All => true,
        }
    }
}

#[derive(Default)]
pub(super) struct List {
    status: Status,
    query: String,
    current_page: bool,
    mine: bool,
    source: Weak<Snapshot>,
    page: usize,
    actor: Option<Actor>,
    member: Option<String>,
    matches: Vec<Hit>,
}

struct Hit {
    thread: usize,
    message: usize,
    preview: String,
}

pub(super) fn page<'a>(view: &'a View, thread: &Thread) -> Option<&'a Page> {
    let document = &view.state.document;
    thread.current_page_with(document, |id| {
        let index = view.scenes.iter().position(|s| s.get(id).is_some())?;
        document.pages.get(index)
    })
}

impl List {
    pub(super) fn include(&mut self, thread: &Thread) {
        if !self.status.includes(thread.resolved) {
            self.status = Status::All;
            self.source = Weak::new();
        }
    }

    fn controls(&mut self, ui: &mut Ui, colors: Palette) -> bool {
        let mut changed = false;
        let area = row(ui, 30.);
        let focus = Icon::Search
            .button(
                ui,
                slot(area, 0., 1., 28., 28.),
                "Найти в обсуждениях",
                false,
                colors,
            )
            .clicked();
        let search = ui.put(
            slot(area, 32., 0., area.width() - 64., 30.),
            egui::TextEdit::singleline(&mut self.query)
                .id_salt("comment-query")
                .hint_text("Текст или ответ")
                .desired_width(f32::INFINITY)
                .char_limit(1024),
        );
        changed |= search.changed();
        if focus {
            search.request_focus();
        }
        if !self.query.is_empty()
            && Icon::Close
                .button(
                    ui,
                    slot(area, area.width() - 28., 1., 28., 28.),
                    "Очистить поиск в обсуждениях",
                    false,
                    colors,
                )
                .clicked()
        {
            self.query.clear();
            changed = true;
            search.request_focus();
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            ui.spacing_mut().button_padding.x = 5.;
            for (status, label) in [
                (Status::Open, "Открытые"),
                (Status::Closed, "Закрытые"),
                (Status::All, "Все"),
            ] {
                changed |= ui
                    .selectable_value(&mut self.status, status, label)
                    .changed();
            }
        });
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(&mut self.current_page, "Эта страница")
                .changed();
            changed |= ui.checkbox(&mut self.mine, "С моим участием").changed();
        });
        if changed {
            self.source = Weak::new();
        }
        changed
    }

    pub(super) fn refresh(
        &mut self,
        view: &View,
        page_index: usize,
        actor: Actor,
        member: Option<&Member>,
    ) {
        if self.source.as_ptr() == Arc::as_ptr(&view.state)
            && (!self.current_page || self.page == page_index)
            && (!self.mine
                || self.actor == Some(actor) && self.member.as_ref() == member.map(|m| &m.id))
        {
            return;
        }
        self.source = Arc::downgrade(&view.state);
        self.page = page_index;
        self.actor = Some(actor);
        self.member = member.map(|m| m.id.clone());
        self.matches.clear();
        let query = self.query.to_lowercase();
        let current = &view.state.document.pages[page_index].id;
        for (index, thread) in view.state.threads.iter().enumerate().rev() {
            if self.status.includes(thread.resolved)
                && (!self.mine || thread.messages.iter().any(|m| m.authored_by(actor, member)))
                && let Some(message) = thread.find_message(&query)
                && (!self.current_page || page(view, thread).is_some_and(|p| p.id == *current))
            {
                self.matches.push(Hit {
                    thread: index,
                    message,
                    preview: excerpt(&thread.messages[message].text, &query),
                });
            }
        }
    }

    pub(super) fn threads(&self) -> impl Iterator<Item = usize> + '_ {
        self.matches.iter().rev().map(|hit| hit.thread)
    }

    pub(super) fn matched_message(&self, thread_index: usize) -> Option<usize> {
        if self.query.is_empty() {
            return None;
        }
        self.matches
            .iter()
            .find(|row| row.thread == thread_index)
            .map(|row| row.message)
    }
}

impl Editor {
    pub(super) fn thread_list(&mut self, ui: &mut Ui) {
        let list = &mut self.discussion.list;
        let reset = list.controls(ui, self.colors);
        let view = Arc::clone(&self.view);
        list.refresh(&view, self.page, self.actor, self.member.as_ref());
        let count = list.matches.len();
        if view.state.threads.is_empty() {
            ui.add_space(8.);
            ui.weak(if self.actor.can_comment() {
                "Нажми на макет, чтобы оставить комментарий."
            } else {
                "В документе пока нет обсуждений."
            });
            return;
        }
        if count == 0 {
            ui.weak("Нет подходящих обсуждений");
            return;
        }
        ui.weak(format!(
            "Обсуждения   {count} из {}",
            view.state.threads.len()
        ));
        let mut scroll = ScrollArea::vertical().id_salt("discussions");
        if reset {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut open = None;
        scroll.show_rows(ui, ROW_HEIGHT, count, |ui, range| {
            for found in &list.matches[range] {
                if found.draw(ui, &view, self.colors) {
                    open = Some(&view.state.threads[found.thread]);
                }
            }
        });
        if let Some(thread) = open {
            self.visit(thread);
        }
    }
}

const ROW_HEIGHT: f32 = 74.;

fn excerpt(text: &str, query: &str) -> String {
    let mut prefix = 0;
    if !query.is_empty()
        && let Some(offset) = text.to_lowercase().find(query)
    {
        // A lowercase letter can expand to several code points. Count the prefix
        // in the original message before taking a short, case-preserving excerpt.
        let mut bytes = 0;
        for ch in text.chars() {
            if bytes >= offset {
                break;
            }
            bytes += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
            prefix += 1_usize;
        }
    }
    let start = prefix.saturating_sub(10);
    let mut shown = if start == 0 {
        String::new()
    } else {
        String::from("…")
    };
    shown.extend(
        text.chars()
            .skip(start)
            .take(128)
            .map(|c| if c.is_whitespace() { ' ' } else { c }),
    );
    shown
}

fn truncated(
    p: &egui::Painter,
    pos: egui::Pos2,
    align: Align2,
    text: String,
    face: egui::FontId,
    ink: egui::Color32,
) {
    let mut job = egui::text::LayoutJob::simple_singleline(text, face, ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(p.clip_rect().width().max(1.));
    let line = p.layout_job(job);
    p.galley(align.anchor_size(pos, line.size()).min, line, ink);
}

impl Hit {
    fn draw(&self, ui: &mut Ui, view: &View, colors: Palette) -> bool {
        let thread = &view.state.threads[self.thread];
        let message = &thread.messages[self.message];
        let author = message
            .member
            .as_ref()
            .map_or_else(|| message.author.name(), |m| &m.name);
        let rect = row(ui, ROW_HEIGHT);
        let response = hit(ui, rect, ("discussion", &thread.id), &message.text);
        let background = if response.hovered() || response.has_focus() {
            colors.highlight
        } else {
            colors.field
        };
        ui.painter().rect_filled(rect, 6, background);
        let rect = rect.shrink2(vec2(9., 6.));
        let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let number = self.thread + 1;
        let status = if thread.resolved {
            "Закрыто"
        } else {
            "Открыто"
        };
        let tag = p.text(
            rect.right_top(),
            Align2::RIGHT_TOP,
            status,
            font(12., false),
            if thread.resolved {
                colors.dim
            } else {
                colors.accent
            },
        );
        let mut heading = p.clip_rect();
        heading.max.x = tag.left() - 5.;
        truncated(
            &p.with_clip_rect(heading),
            rect.left_top(),
            Align2::LEFT_TOP,
            format!("#{number}  {author}"),
            font(12., true),
            colors.dim,
        );
        truncated(
            &p,
            rect.left_center(),
            Align2::LEFT_CENTER,
            self.preview.clone(),
            font(14., false),
            colors.text,
        );
        let name = page(view, thread).map_or("Страница удалена", |p| &p.name);
        let replies = thread.messages.len() - 1;
        let line = if replies == 0 {
            name.to_owned()
        } else {
            format!("Ответы   {replies}   ·   {name}")
        };
        truncated(
            &p,
            rect.left_bottom(),
            Align2::LEFT_BOTTOM,
            line,
            font(12., false),
            colors.dim,
        );
        response
            .on_hover_ui(|ui| {
                ui.label(&message.text);
            })
            .clicked()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_previews_keep_the_match_even_after_a_long_multiline_prefix() {
        let text = format!("{} сноска\nДоСТавка завтра", "İ".repeat(155));
        let shown = excerpt(&text, "доставка");
        assert!(shown.starts_with('…'));
        assert!(shown.contains("ДоСТавка завтра"));
        assert!(!shown.contains('\n'));
        assert_eq!(excerpt("Обычный\nответ", ""), "Обычный ответ");
    }
}
