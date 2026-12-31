use eframe::egui::{self, Key, Rect, Ui};

pub(super) struct Rename {
    pub id: String,
    original: String,
    value: String,
    focus: bool,
}

impl Rename {
    pub fn new(id: &str, name: &str) -> Self {
        Self {
            id: id.into(),
            original: name.into(),
            value: name.into(),
            focus: true,
        }
    }

    pub fn edit(
        slot: &mut Option<Self>,
        ui: &mut Ui,
        rect: Rect,
        label: &str,
        current: &str,
    ) -> Result<Option<String>, String> {
        let Some(draft) = slot else {
            return Ok(None);
        };
        let response = ui.place(
            rect,
            egui::TextEdit::singleline(&mut draft.value)
                .id_salt((label, &draft.id))
                .desired_width(f32::INFINITY),
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, label));
        if std::mem::take(&mut draft.focus) {
            response.request_focus();
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
                let start = egui::text::CCursor::new(0);
                let end = egui::text::CCursor::new(draft.value.chars().count());
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(start, end)));
                state.store(ui.ctx(), response.id);
            }
            return Ok(None);
        }
        let cancel = ui.input(|i| i.key_pressed(Key::Escape));
        if !cancel && !response.lost_focus() && !ui.input(|i| i.key_pressed(Key::Enter)) {
            return Ok(None);
        }
        response.surrender_focus();
        let name = draft.value.trim();
        let result = if cancel || name.is_empty() || name == draft.original || name == current {
            Ok(None)
        } else if current == draft.original {
            Ok(Some(name.to_owned()))
        } else {
            Err(format!("{label} уже изменилось"))
        };
        *slot = None;
        result
    }
}
