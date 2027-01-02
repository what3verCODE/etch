//! Браузерная оболочка Etch.
#![cfg(target_arch = "wasm32")]

use eframe::egui;
use etch_editor::{Focus, WorkspaceLink};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn start(
    canvas: web_sys::HtmlCanvasElement,
    link: String,
    gallery: bool,
) -> wasm_bindgen_futures::js_sys::Promise {
    wasm_bindgen_futures::future_to_promise(async move {
        launch(canvas, link, gallery).await?;
        Ok(JsValue::UNDEFINED)
    })
}

#[expect(
    clippy::future_not_send,
    reason = "WebRunner использует DOM в потоке окна"
)]
async fn launch(
    canvas: web_sys::HtmlCanvasElement,
    link: String,
    gallery: bool,
) -> Result<(), JsValue> {
    let runner = eframe::WebRunner::new();
    let create: eframe::AppCreator<'static> = if gallery {
        Box::new(|_| Ok(Box::new(Gallery::default())))
    } else {
        let mut client = etch_client::Client::browser();
        let identity = client.identity().await?;
        client.load_fonts().await?;
        let (id, focus) = if link.is_empty() {
            (
                client.list().await?.into_iter().next().map(|d| d.id),
                Focus::Document,
            )
        } else {
            let target: WorkspaceLink = link.parse()?;
            (Some(target.document().to_owned()), Focus::Workspace(target))
        };
        let (_, create, _) = etch_editor::prepare(
            client,
            id.as_deref(),
            identity,
            std::path::PathBuf::new(),
            focus,
            Box::new(
                |_, _, _, _, _| Err("Приглашения доступны только локальному владельцу".into()),
            ),
        )
        .await?;
        create
    };
    runner
        .start(canvas, eframe::WebOptions::default(), create)
        .await
}

#[derive(Default)]
struct Gallery {
    light: bool,
    value: String,
    selected: bool,
}

impl eframe::App for Gallery {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let colors = etch_ui::theme(ui.ctx(), self.light);
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Etch UI");
            ui.checkbox(&mut self.light, "Светлая тема");
            let label = ui.label("Число");
            ui.text_edit_singleline(&mut self.value)
                .labelled_by(label.id);
            match etch_ui::parse_number(&self.value) {
                Ok(number) => {
                    ui.label(number.to_string());
                }
                Err(why) => {
                    ui.colored_label(ui.visuals().error_fg_color, why);
                }
            }
            ui.add_enabled(false, egui::Button::new("Недоступно"));
            let row = etch_ui::row(ui, 36.);
            if etch_ui::Icon::Board
                .button(
                    ui,
                    egui::Rect::from_min_size(row.min, egui::vec2(36., 36.)),
                    "Доска",
                    self.selected,
                    colors,
                )
                .clicked()
            {
                self.selected = !self.selected;
            }
        });
    }
}
