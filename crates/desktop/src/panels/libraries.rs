mod preview;
pub use preview::LibraryUpdate;

use crate::{After, Command, Editor};
use eframe::egui::{self, Ui};
use etch_core::{
    document::Document,
    library::{self, Mode},
    protocol::{Action, Summary},
};
use std::sync::Arc;

fn offered(current: &Document, source: &Summary) -> Option<Mode> {
    if source.id == current.id {
        return None;
    }
    if let Some(link) = library::linked(current).find(|link| link.source == source.id) {
        return (source.revision > link.revision).then_some(Mode::Update);
    }
    Some(Mode::Link)
}

impl Editor {
    pub(super) fn library_assets(&mut self, ui: &mut Ui, links: &[usize]) {
        let view = Arc::clone(&self.view);
        let doc = &view.state.document;
        let editable = self.actor.can_edit();
        if !editable && links.is_empty() && doc.external_libraries.is_empty() {
            return;
        }
        egui::CollapsingHeader::new("БИБЛИОТЕКИ")
            .default_open(true)
            .show(ui, |ui| {
                if editable
                    && ui
                        .small_button("Подключить или обновить…")
                        .on_hover_text("Выбрать документ в каталоге")
                        .clicked()
                {
                    self.send(Command::Catalog);
                }
                if !doc.external_libraries.is_empty() {
                    ui.collapsing(format!("Не подключены   {}",doc.external_libraries.len()),|ui|{
                        ui.weak("Чтобы восстановить связи, при повторном импорте приложи архивы библиотек.");
                        egui::ScrollArea::vertical().id_salt(("pending",&doc.id)).max_height(96.).show(ui,|ui|{
                            for (id, library) in &*doc.external_libraries {
                                let name=library.name.as_deref().unwrap_or(id);
                                ui.add(egui::Label::new(name).truncate()).on_hover_text(format!("{id} · {}",library.slug.as_deref().unwrap_or(name)));
                            }
                        });
                    });
                }
                if !links.is_empty() {
                    egui::ScrollArea::vertical()
                        .id_salt(("libraries", &doc.id))
                        .max_height(96.)
                        .show_rows(ui, 28., links.len(), |ui, range| {
                            for &index in &links[range] {
                                let page = &doc.pages[index];
                                let Some(link) = &page.library else { continue };
                                ui.push_id(&link.source, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.set_height(28.);
                                        if editable {
                                            ui.menu_button("···", |ui| {
                                                self.unlink_menu(ui, &link.source);
                                            });
                                        }
                                        ui.weak(format!("r{}", link.revision));
                                        if ui
                                            .add(
                                                egui::Button::new(&page.name)
                                                    .frame(false)
                                                    .truncate(),
                                            )
                                            .on_hover_text(format!(
                                                "{} · Открыть образцы для просмотра",
                                                page.name
                                            ))
                                            .clicked()
                                        {
                                            self.go_to(&page.id);
                                        }
                                    });
                                });
                            }
                        });
                }
                if doc.pages[self.page].library.is_some() {
                    ui.weak("Страница библиотеки доступна только для просмотра.");
                }
            });
        ui.separator();
    }

    fn unlink_menu(&mut self, ui: &mut Ui, source: &str) {
        if ui
            .add_enabled(
                self.pending.is_none(),
                egui::Button::new("Отвязать библиотеку"),
            )
            .on_hover_text("Образцы и стили станут локальными. Экземпляры сохранят связь с ними.")
            .clicked()
        {
            self.submit(
                Action::UnlinkLibrary {
                    base: self.view.state.revision,
                    source: source.to_owned(),
                },
                After::Stay,
            );
            ui.close();
        }
    }

    pub(super) fn catalog_library(&mut self, ui: &mut Ui, source: &Summary) -> bool {
        if !self.actor.can_edit() || source.id == self.view.state.document.id {
            return false;
        }
        let Some(mode) = offered(&self.view.state.document, source) else {
            ui.weak("Подключена");
            return false;
        };
        let label = match mode {
            Mode::Link => "Подключить",
            Mode::Update => "Обновить",
        };
        if !ui
            .add_enabled(self.pending.is_none(), egui::Button::new(label).small())
            .on_hover_text(format!(
                "{label} библиотеку компонентов «{}» · r{}",
                source.name, source.revision
            ))
            .clicked()
        {
            return false;
        }
        if mode == Mode::Update {
            self.send(Command::PreviewLibrary(source.id.clone()));
            return false;
        }
        self.submit(
            Action::SyncLibrary {
                base: self.view.state.revision,
                source: source.id.clone(),
                revision: source.revision,
                mode,
            },
            After::Stay,
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use etch_core::{
        component::{Component, Definition},
        document::{Bounds, Kind, Layer, Page},
    };

    #[test]
    fn catalog_offers_link_then_only_newer_revisions_of_another_document() {
        let local = Document::starter();
        let mut main = Layer::new(
            "card",
            "Card",
            Kind::Board {
                children: Vec::new(),
            },
            Bounds::new(0., 0., 40., 20.),
            "#FFFFFF",
        );
        main.component = Component::Main(Box::new(Definition {
            id: "card-type".into(),
            ..Definition::default()
        }));
        let mut page = Page::new("mains", "Components");
        page.layers.push(Arc::new(main));
        let source = Document::new("source", "Library", vec![page]);
        let mut item = Summary {
            id: source.id.clone(),
            name: source.name.clone(),
            revision: 3,
            pages: 1,
            location: etch_core::protocol::ProjectLocation::Drafts,
            project: None,
            project_name: None,
        };
        assert_eq!(offered(&source, &item), None);
        assert_eq!(offered(&local, &item), Some(Mode::Link));
        let consumer = library::sync(&local, &source, 3, Mode::Link)
            .expect("link")
            .document;
        assert_eq!(offered(&consumer, &item), None);
        item.revision = 2;
        assert_eq!(offered(&consumer, &item), None);
        item.revision = 4;
        assert_eq!(offered(&consumer, &item), Some(Mode::Update));
    }
}
