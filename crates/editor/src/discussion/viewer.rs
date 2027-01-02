use super::{Target, pin_button};
use crate::{Editor, section, style};
use eframe::egui::{self, Align2, Pos2, Rect, Stroke, Ui, vec2};
use etch_core::{document::Page, protocol::Anchor};

impl Editor {
    /// Показывает только привязанные к текущей доске обсуждения, сохраняя черновики редактора.
    pub(crate) fn board_discussions(
        &mut self,
        ui: &mut Ui,
        viewport: Rect,
        panel: Rect,
        page: &Page,
        project: impl Fn(&Anchor) -> Option<Pos2>,
        new: Option<Anchor>,
    ) {
        let view = std::sync::Arc::clone(&self.view);
        if let Some(anchor) = new
            && self.actor.can_comment()
        {
            self.discussion.show(&page.id, Target::New(anchor), true);
        }
        let threads = view
            .state
            .threads
            .iter()
            .enumerate()
            .filter_map(|(index, thread)| Some((index + 1, thread, project(&thread.anchor)?)));
        let painter = ui.painter().with_clip_rect(viewport);
        for (number, thread, center) in threads
            .clone()
            .filter(|(_, _, pos)| viewport.contains(*pos))
        {
            let rect = Rect::from_center_size(center, vec2(28., 28.)).intersect(viewport);
            let name = format!("Открыть обсуждение №{number}");
            let response = pin_button(ui, rect, ("board-thread", &thread.id), &name);
            if response.clicked() {
                self.discussion
                    .show(&page.id, Target::Existing(thread.id.clone()), false);
            }
            let color = if thread.resolved && !response.hovered() {
                self.colors.dim
            } else {
                self.colors.accent
            };
            painter.circle(center, 13., color, Stroke::new(1.5, self.colors.panel));
            painter.text(
                center,
                Align2::CENTER_CENTER,
                number,
                style::font(12., true),
                self.colors.well,
            );
        }
        ui.painter().rect_filled(panel, 0., self.colors.panel);
        let mut right = section(ui, panel.shrink(12.), "board-discussions");
        let head = style::row(&mut right, 32.);
        ui.painter().text(
            head.left_center(),
            Align2::LEFT_CENTER,
            "КОММЕНТАРИИ",
            style::font(12., true),
            self.colors.text,
        );
        let active = self
            .discussion
            .pages
            .get(&page.id)
            .is_some_and(|draft| match &draft.target {
                Target::Existing(id) => threads.clone().any(|(_, thread, _)| thread.id == *id),
                Target::New(anchor) => project(anchor).is_some_and(|center| {
                    painter.circle(
                        center,
                        10.,
                        self.colors.accent,
                        Stroke::new(2., self.colors.well),
                    );
                    self.actor.can_comment()
                }),
            });
        if active {
            self.thread_detail(&mut right, page, head, false);
            return;
        }
        if self.actor.can_comment() {
            right.weak("Щёлкни на доске, чтобы оставить комментарий.");
        }
        if threads.clone().next().is_none() {
            right.label("На этой доске нет обсуждений");
            return;
        }
        egui::ScrollArea::vertical().show(&mut right, |ui| {
            for (number, thread, _) in threads {
                let Some(message) = thread.messages.last() else {
                    continue;
                };
                let status = if thread.resolved {
                    " · закрыто"
                } else {
                    ""
                };
                if ui
                    .add(
                        egui::Button::new(format!("#{number}{status}   {}", message.text))
                            .truncate(),
                    )
                    .clicked()
                {
                    self.discussion
                        .show(&page.id, Target::Existing(thread.id.clone()), false);
                }
            }
        });
    }
}
