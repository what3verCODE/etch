use eframe::egui;
use etch_client::{Remote, Space};
use std::sync::mpsc;

enum Step {
    Setup,
    Login,
    Register,
    Choose(Remote, Vec<Space>),
}

type LoginResult = Result<(Remote, Vec<Space>), String>;
struct Credentials {
    url: String,
    login: String,
    password: String,
    step: Step,
    registration: bool,
    message: String,
    pending: Option<mpsc::Receiver<LoginResult>>,
    done: mpsc::Sender<Remote>,
}

impl Credentials {
    fn request(
        &mut self,
        ctx: egui::Context,
        work: impl FnOnce() -> Result<(Remote, Vec<Space>), String> + Send + 'static,
    ) {
        let (send, receive) = mpsc::channel();
        self.pending = Some(receive);
        self.message.clear();
        std::thread::spawn(move || {
            if send.send(work()).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(receive) = &self.pending else { return };
        let result = match receive.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("Вход прерван".into()),
        };
        self.pending = None;
        match result {
            Ok((service, spaces)) if spaces.len() > 1 => self.step = Step::Choose(service, spaces),
            Ok((service, _)) => {
                if self.done.send(service).is_ok() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Err(error) => self.message = error,
        }
    }

    fn form(&mut self, ui: &mut egui::Ui) {
        let (action, label) = match &self.step {
            Step::Setup => {
                ui.label("Создай аккаунт владельца для доступа к существующим макетам.");
                ("setup", "Создать аккаунт")
            }
            Step::Login => ("login", "Войти"),
            Step::Register => ("register", "Зарегистрироваться"),
            Step::Choose(service, spaces) => {
                ui.label("Выбери пространство");
                for space in spaces {
                    if ui.button(&space.name).clicked() {
                        let service = service.clone();
                        let id = space.id.clone();
                        self.request(ui.ctx().clone(), move || {
                            service.switch_space(&id)?;
                            Ok((service, Vec::new()))
                        });
                        break;
                    }
                }
                return;
            }
        };
        ui.label("Логин");
        ui.text_edit_singleline(&mut self.login);
        ui.label("Пароль");
        let password = ui.add(egui::TextEdit::singleline(&mut self.password).password(true));
        if !matches!(self.step, Step::Login) {
            ui.small("Не менее 12 символов");
        }
        if ui.button(label).clicked()
            || (password.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
        {
            let url = self.url.clone();
            let login = self.login.clone();
            let password = std::mem::take(&mut self.password);
            self.request(ui.ctx().clone(), move || {
                Remote::sign_in(&url, action, &login, &password)
            });
        }
        if self.registration && !matches!(self.step, Step::Setup) {
            let existing = matches!(self.step, Step::Login);
            if ui
                .link(if existing {
                    "Создать аккаунт"
                } else {
                    "Уже есть аккаунт? Войти"
                })
                .clicked()
            {
                self.step = if existing {
                    Step::Register
                } else {
                    Step::Login
                };
                self.password.clear();
                self.message.clear();
            }
        }
    }
}

impl eframe::App for Credentials {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll(ui.ctx());
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.set_max_width(320.);
                ui.add_space(28.);
                ui.heading("Etch");
                ui.weak(&self.url);
                ui.add_space(15.);
                if self.pending.is_some() {
                    ui.spinner();
                } else {
                    self.form(ui);
                }
                if !self.message.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &self.message);
                }
            });
        });
    }
}

/// Открывает сеанс на время работы редактора. Закрытие формы отменяет вход.
///
/// # Errors
/// Сервер недоступен или не удалось открыть окно.
pub fn login(url: &str) -> Result<Option<Remote>, String> {
    let status = Remote::account_status(url)?;
    let (done, result) = mpsc::channel();
    let app = Credentials {
        url: url.into(),
        login: String::new(),
        password: String::new(),
        step: if status.setup {
            Step::Setup
        } else {
            Step::Login
        },
        registration: status.registration,
        message: String::new(),
        pending: None,
        done,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([430., 420.])
            .with_icon(etch_ui::icon()),
        centered: true,
        ..eframe::NativeOptions::default()
    };
    eframe::run_native("Вход в Etch", options, Box::new(move |_| Ok(Box::new(app))))
        .map_err(|e| e.to_string())?;
    match result.try_recv() {
        Ok(service) => Ok(Some(service)),
        Err(mpsc::TryRecvError::Disconnected | mpsc::TryRecvError::Empty) => Ok(None),
    }
}
