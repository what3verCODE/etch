//! Each form owns its path and the reply to its current native dialog.
use eframe::egui::{self, Context, Ui};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    #[cfg(not(target_arch = "wasm32"))]
    Documents,
    Library,
    #[cfg(not(target_arch = "wasm32"))]
    Import,
    #[cfg(not(target_arch = "wasm32"))]
    Image,
    Save(&'static str),
}

impl Target {
    /// Выбирает файл системным диалогом для указанной операции.
    #[cfg(target_arch = "wasm32")]
    pub(super) const fn choose(_target: Self, _input: &str) -> Option<PathBuf> {
        None
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn choose(self, input: &str) -> Option<PathBuf> {
        let dialog = rfd::FileDialog::new();
        let mut dialog = match self {
            Self::Library => dialog
                .set_title("Открыть библиотеку Penpot")
                .add_filter("Penpot", &["penpot"]),
            Self::Documents => dialog
                .set_title("Открыть документ")
                .add_filter("Etch и Penpot", &["etch", "penpot"]),
            Self::Image => dialog
                .set_title("Выбрать изображение")
                .add_filter("Изображения", &["png", "jpg", "jpeg", "webp"]),
            Self::Import => dialog
                .set_title("Импортировать")
                .add_filter(
                    "Документы и изображения",
                    &["etch", "penpot", "svg", "png", "jpg", "jpeg", "webp"],
                )
                .add_filter("Etch и Penpot", &["etch", "penpot"])
                .add_filter("Изображения", &["svg", "png", "jpg", "jpeg", "webp"]),
            Self::Save("jpg") => dialog
                .set_title("Выбрать новый файл")
                .add_filter("JPEG", &["jpg", "jpeg"]),
            Self::Save(extension) => dialog
                .set_title("Выбрать новый файл")
                .add_filter(extension.to_uppercase(), &[extension]),
        };
        let path = std::path::Path::new(input);
        let folder = input.ends_with(['/', '\\']) || (!input.is_empty() && path.is_dir());
        if let Some(directory) = if folder { Some(path) } else { path.parent() }
            && !directory.as_os_str().is_empty()
        {
            dialog = dialog.set_directory(directory);
        }
        if !folder && let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str) {
            dialog = dialog.set_file_name(name);
        } else if let Self::Save(extension) = self {
            let name = match extension {
                "etch" => "Документ",
                "etchinvite" => "Приглашение",
                _ => "Экспорт",
            };
            dialog = dialog.set_file_name(format!("{name}.{extension}"));
        }
        match self {
            Self::Documents | Self::Import | Self::Image | Self::Library => dialog.pick_file(),
            Self::Save(_) => dialog.save_file(),
        }
    }
}

struct Pending {
    target: Target,
    original: String,
    reply: Receiver<Option<PathBuf>>,
}

pub struct Field {
    pub(super) text: String,
    pending: Option<Pending>,
    error: Option<String>,
}

impl From<String> for Field {
    fn from(text: String) -> Self {
        Self {
            text,
            ..Self::empty()
        }
    }
}

impl Field {
    pub const fn empty() -> Self {
        Self {
            text: String::new(),
            pending: None,
            error: None,
        }
    }

    pub const fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn input(&self) -> &str {
        self.text.trim().trim_matches('"')
    }

    fn start(
        &mut self,
        ctx: &Context,
        target: Target,
        choose: impl FnOnce(Target, &str) -> Option<PathBuf> + Send + 'static,
    ) {
        let (sender, reply) = mpsc::channel();
        let input = self.input().to_owned();
        let wake = ctx.clone();
        let result = crate::background::run(move || {
            if sender.send(choose(target, &input)).is_ok() {
                wake.request_repaint();
            }
        });
        self.error = None;
        match result {
            Ok(()) => {
                self.pending = Some(Pending {
                    target,
                    original: self.text.clone(),
                    reply,
                });
            }
            Err(why) => self.error = Some(format!("Не удалось открыть окно выбора файла. {why}")),
        }
    }

    fn poll(&mut self, target: Target) -> bool {
        let Some(pending) = &self.pending else {
            return false;
        };
        let reply = pending.reply.try_recv();
        if matches!(reply, Err(TryRecvError::Empty)) {
            return false;
        }
        let current = pending.target == target && pending.original == self.text;
        self.pending = None;
        if !current {
            return false;
        }
        let mut path = match reply {
            Ok(Some(path)) => path,
            Ok(None) => return false,
            Err(_) => {
                self.error =
                    Some("Окно выбора файла закрылось с ошибкой. Укажи путь вручную.".into());
                return false;
            }
        };
        if let Target::Save(extension) = target
            && path.extension().is_none()
        {
            path.set_extension(extension);
        }
        let Ok(value) = path.into_os_string().into_string() else {
            self.error = Some("Не удалось отобразить путь. Выбери имя в кодировке UTF-8.".into());
            return false;
        };
        self.text = value;
        true
    }

    pub fn show(&mut self, ui: &mut Ui, label: &str, target: Target) -> egui::Response {
        if cfg!(target_arch = "wasm32") && matches!(target, Target::Save(_)) {
            if self.text.is_empty() {
                self.text = "Etch".into();
            }
            let label = ui.label("Имя файла");
            return ui
                .text_edit_singleline(&mut self.text)
                .labelled_by(label.id);
        }
        let field = ui
            .horizontal(|ui| {
                let width = (ui.available_width() - ui.spacing().item_spacing.x - 88.).max(60.);
                let mut field = ui.add(
                    egui::TextEdit::singleline(&mut self.text)
                        .id_salt(label)
                        .desired_width(width)
                        .hint_text(label),
                );
                field.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::TextInput, field.enabled(), label)
                });
                if self.poll(target) {
                    field.mark_changed();
                    ui.ctx().request_repaint();
                }
                if field.changed() {
                    self.error = None;
                }
                if ui
                    .add_enabled(!self.busy(), egui::Button::new("Обзор…"))
                    .clicked()
                {
                    self.start(ui.ctx(), target, Target::choose);
                }
                field
            })
            .inner;
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        field
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::Path, thread};

    fn finish(path: &mut Field, target: Target) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let changed = path.poll(target);
            if !path.busy() {
                return changed;
            }
            thread::yield_now();
        }
        panic!("no file dialog result")
    }

    #[test]
    fn cancelling_the_native_dialog_preserves_the_draft_and_never_opens_a_file() {
        let draft =
            std::env::temp_dir().join(format!("etch-{}.etch", etch_core::document::new_id()));
        let typed = format!("  \"{}\" ", draft.display());
        let mut path = Field::from(typed.clone());
        let target = Target::Save("etch");
        let ctx = Context::default();
        let (sent, received) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        path.start(&ctx, target, move |_, input| {
            sent.send((thread::current().id(), input.to_owned()))
                .expect("start");
            wait.recv_timeout(std::time::Duration::from_secs(5))
                .expect("cancel");
            None
        });
        let (worker, initial) = received
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker");
        assert_ne!(thread::current().id(), worker);
        assert_eq!(Path::new(&initial), draft);
        assert!(!path.poll(target));
        assert!(path.busy());
        release.send(()).expect("close");
        assert!(!finish(&mut path, target));
        assert_eq!(path.text, typed);
        assert!(!draft.exists());
    }

    #[test]
    fn choosing_a_save_destination_fills_in_the_extension_without_performing_a_write() {
        let ctx = Context::default();
        let mut path = Field::empty();
        for extension in [
            "png",
            "jpg",
            "webp",
            "svg",
            "pdf",
            "zip",
            "etch",
            "etchinvite",
        ] {
            let target = Target::Save(extension);
            let name =
                std::env::temp_dir().join(format!("Афиша {}", etch_core::document::new_id()));
            let saved = name.with_extension(extension);
            path.start(&ctx, target, move |_, _| Some(name));
            assert!(finish(&mut path, target));
            assert_eq!(Path::new(path.input()), saved);
            assert!(!saved.exists());
        }
    }

    #[test]
    fn late_answers_do_not_replace_a_new_file_name_or_change_the_selected_format() {
        let ctx = Context::default();
        let mut path = Field::from("first.png".to_owned());
        let target = Target::Save("png");
        path.start(&ctx, target, |_, _| Some("other.png".into()));
        path.text = "last.png".into();
        assert!(!finish(&mut path, target));
        assert_eq!(path.input(), "last.png");
        path.start(&ctx, target, |_, _| Some("other.png".into()));
        assert!(!finish(&mut path, Target::Save("pdf")));
        assert_eq!(path.input(), "last.png");
    }

    #[test]
    fn typing_in_the_frame_a_picker_returns_keeps_the_manual_path() {
        let ctx = Context::default();
        let mut path = Field::empty();
        let draw = |path: &mut Field, events| {
            let frame = egui::RawInput {
                events,
                ..egui::RawInput::default()
            };
            let mut output = ctx.run_ui(frame, |ui| {
                path.show(ui, "Путь к файлу", Target::Import)
                    .request_focus();
            });
            output.textures_delta.clear();
        };
        draw(&mut path, vec![]);
        let (sender, reply) = mpsc::channel();
        path.pending = Some(Pending {
            target: Target::Import,
            original: String::new(),
            reply,
        });
        sender
            .send(Some(PathBuf::from("старый.svg")))
            .expect("picker returned");
        draw(&mut path, vec![egui::Event::Text("мой.svg".into())]);
        assert_eq!(path.input(), "мой.svg");
        assert!(!path.busy());
    }
}
