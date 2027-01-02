use super::{Action, After, Document, Editor, Mode, Summary, Ui, egui, library};
use etch_core::{document::Page, protocol::Snapshot};
use std::collections::BTreeMap;

pub struct LibraryUpdate {
    document: String,
    base: u64,
    id: String,
    revision: u64,
    name: String,
    changes: Vec<String>,
}

fn samples<'a>(doc: &'a Document, source: &str) -> Result<(&'a Page, &'a library::Link), String> {
    doc.pages
        .iter()
        .find_map(|page| {
            let link = page.library.as_deref()?;
            (link.source == source).then_some((page, link))
        })
        .ok_or_else(|| "Библиотека отключена".into())
}

fn compare<T: PartialEq>(
    changes: &mut Vec<String>,
    kind: &str,
    before: &BTreeMap<&str, &T>,
    after: &BTreeMap<&str, &T>,
    name: fn(&T) -> &str,
) {
    for (id, value) in after {
        let mark = match before.get(id) {
            Some(previous) if previous == value => continue,
            Some(_) => "Изменён",
            None => "Добавлен",
        };
        changes.push(format!("{mark} {kind} «{}»", name(value)));
    }
    for (id, value) in before {
        if !after.contains_key(id) {
            changes.push(format!("Убран из библиотеки {kind} «{}»", name(value)));
        }
    }
}

impl LibraryUpdate {
    /// Рассчитываем изменения на временной копии тем же способом, что при подтверждении.
    pub(crate) fn build(current: &Snapshot, source: &Snapshot) -> Result<Self, String> {
        let id = &source.document.id;
        let before = &current.document;
        let after =
            library::sync(before, &source.document, source.revision, Mode::Update)?.document;
        let (old, previous) = samples(before, id)?;
        let (new, next) = samples(&after, id)?;
        let mut changes = vec![];
        compare(
            &mut changes,
            "компонент",
            &old.layers
                .iter()
                .map(|l| (l.id.as_str(), l.as_ref()))
                .collect(),
            &new.layers
                .iter()
                .map(|l| (l.id.as_str(), l.as_ref()))
                .collect(),
            |l| &l.name,
        );
        compare(
            &mut changes,
            "цвет",
            &previous
                .color_ids()
                .filter_map(|k| Some((k, before.colors.get(k)?)))
                .collect(),
            &next
                .color_ids()
                .filter_map(|k| Some((k, after.colors.get(k)?)))
                .collect(),
            |v| &v.name,
        );
        compare(
            &mut changes,
            "стиль текста",
            &previous
                .typography_ids()
                .filter_map(|k| Some((k, before.typographies.get(k)?.as_ref())))
                .collect(),
            &next
                .typography_ids()
                .filter_map(|k| Some((k, after.typographies.get(k)?.as_ref())))
                .collect(),
            |v| &v.name,
        );
        changes.sort();
        Ok(Self {
            document: before.id.clone(),
            base: current.revision,
            id: id.clone(),
            revision: source.revision,
            name: source.document.name.clone(),
            changes,
        })
    }

    pub(crate) fn current(&self, editor: &Editor, docs: &[Summary]) -> bool {
        editor.actor.can_edit()
            && self.document == editor.view.state.document.id
            && self.base == editor.view.state.revision
            && docs
                .iter()
                .any(|d| d.id == self.id && d.revision == self.revision)
    }

    pub(crate) fn show(&self, editor: &mut Editor, ui: &mut Ui) -> (bool, bool) {
        ui.strong(format!("{} · r{}", self.name, self.revision));
        if self.changes.is_empty() {
            ui.weak("Нет изменений в ресурсах");
        }
        egui::ScrollArea::vertical()
            .max_height(220.)
            .show(ui, |ui| {
                for change in &self.changes {
                    ui.label(change);
                }
            });
        ui.horizontal(|ui| {
            let apply = ui
                .add_enabled(
                    editor.pending.is_none(),
                    egui::Button::new("Применить обновление"),
                )
                .clicked();
            if apply {
                editor.submit(
                    Action::SyncLibrary {
                        base: self.base,
                        source: self.id.clone(),
                        revision: self.revision,
                        mode: Mode::Update,
                    },
                    After::Stay,
                );
            }
            (apply, ui.button("Назад").clicked())
        })
        .inner
    }
}
