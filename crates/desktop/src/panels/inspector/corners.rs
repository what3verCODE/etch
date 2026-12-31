use super::{decimal, numeric_fields};
use crate::{
    Editor,
    panels::tokens::{Radius, corner_order},
};
use eframe::egui::Ui;
use etch_core::{
    document::Layer,
    scene::Item,
    tokens::{Binding, Slot},
};

fn binding(layer: &Layer, index: usize) -> Option<&Binding> {
    layer
        .bindings
        .get(&Slot::CORNERS[index])
        .or_else(|| layer.bindings.get(&Slot::Radius))
}

fn changed(before: &Layer, now: &Layer, index: Option<usize>) -> bool {
    if before.transform.flip_x != now.transform.flip_x
        || before.transform.flip_y != now.transform.flip_y
    {
        return true;
    }
    let old = before.corner_values();
    let new = now.corner_values();
    let different =
        |i: usize| old[i].to_bits() != new[i].to_bits() || binding(before, i) != binding(now, i);
    index.map_or_else(|| (0..4).any(different), different)
}

impl Editor {
    pub(super) fn corner_controls(&mut self, ui: &mut Ui, item: &Item) {
        let layer = &item.layer;
        if !layer.supports_corners() {
            return;
        }
        let values = layer.corner_values();
        let same = values.iter().all(|r| r.to_bits() == values[0].to_bits());
        let mut expanded = self
            .inspector
            .corners
            .as_ref()
            .filter(|(id, _)| id == &layer.id)
            .map_or_else(|| layer.radii.is_some(), |(_, open)| *open);
        ui.horizontal(|ui| {
            if ui
                .toggle_value(&mut expanded, "По углам")
                .on_hover_text("Показать отдельное поле для каждого угла")
                .changed()
            {
                self.inspector.corners = Some((layer.id.clone(), expanded));
            }
            ui.colored_label(self.colors.dim, "Радиус")
                .on_hover_text("Изменить сразу все четыре угла");
            self.corner_input(ui, item, "Радиус", None, same.then_some(values[0]));
        });
        if !expanded {
            return;
        }
        let [tl, tr, br, bl] = corner_order(layer);
        let labels = [
            [
                ("ВЛ", "Верхний левый угол", tl),
                ("ВП", "Верхний правый угол", tr),
            ],
            [
                ("НЛ", "Нижний левый угол", bl),
                ("НП", "Нижний правый угол", br),
            ],
        ];
        for labels in labels {
            ui.columns(2, |columns| {
                for (column, (short, name, i)) in labels.into_iter().enumerate() {
                    columns[column].horizontal(|ui| {
                        ui.colored_label(self.colors.dim, short).on_hover_text(name);
                        self.corner_input(ui, item, name, Some(i), Some(values[i]));
                    });
                }
            });
        }
    }

    fn corner_input(
        &mut self,
        ui: &mut Ui,
        item: &Item,
        name: &str,
        index: Option<usize>,
        value: Option<f32>,
    ) {
        let layer = &item.layer;
        let revision = self.view.state.revision;
        let Some(draft) = self.inspector.entry(
            ui,
            (&layer.id, name),
            value.map(decimal).as_deref(),
            revision,
            &[item],
        ) else {
            return;
        };
        if draft.base != revision
            && draft
                .layers
                .first()
                .is_none_or(|before| changed(before, layer, index))
        {
            self.error = Some(format!(
                "Поле «{name}» уже изменилось. Проверь новое значение."
            ));
            return;
        }
        match numeric_fields(layer, "Радиус", &draft.value) {
            Ok((number, _)) => {
                let fields = self.radius_edit(layer, index, Radius::Number(number));
                self.update_field(revision, layer, fields);
            }
            Err(reason) => self.error = Some(reason.into()),
        }
    }
}
