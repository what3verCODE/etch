//! Рамка ввода использует размеры документа независимо от масштаба холста и минимальной области нажатия.
use super::{TextDraft, formatting::Attributes};
use etch_core::{
    document::{Bounds, Kind, Layer},
    layout::Sizing,
    scene::{Item, Scene},
    text::{Growth, Typesetter},
};
use std::sync::Arc;

/// В открытом поле меняется одна подпись. Переиспользуем выбранные файлы шрифтов и только её последний расчёт.
#[derive(Default)]
pub(super) struct Preview {
    typesetter: Typesetter,
    last: Option<Measured>,
}

struct Measured {
    source: Arc<Layer>,
    managed: bool,
    text: String,
    attributes: Attributes,
    width: f32,
    height: f32,
}

impl Measured {
    /// При перемещении слоя размеры черновика сохраняются в новой позиции.
    const fn bounds(&self, frame: Bounds) -> Bounds {
        Bounds {
            width: self.width,
            height: self.height,
            ..frame
        }
    }
}

/// Ширина Fill в управляемом контейнере ограничивает перенос и при исходной автоширине.
pub(super) fn constrained(item: &Item, scene: &Scene) -> bool {
    item.layer.item.width == Sizing::Fill && item.managed(scene)
}

impl TextDraft {
    /// Импортированная рамка сохраняется, пока пользователь не меняет текст или оформление.
    pub(crate) fn bounds(&mut self, item: &Item, scene: &Scene) -> Bounds {
        let attributes = &self.formatting.attributes;
        if attributes.growth == Growth::Fixed
            || self.text == self.original && !self.formatting.changed()
        {
            return item.bounds;
        }
        let managed = item.managed(scene);
        let preview = &mut self.formatting.preview;
        if let Some(last) = &preview.last
            && Arc::ptr_eq(&last.source, &item.layer)
            && last.managed == managed
            && last.text == self.text
            && &last.attributes == attributes
        {
            return last.bounds(item.bounds);
        }
        let mut sample = item.layer.as_ref().clone();
        let Kind::Text {
            text,
            ranges,
            options,
            ..
        } = &mut sample.kind
        else {
            return item.bounds;
        };
        text.clone_from(&self.text);
        attributes.ranges.as_ref().clone_into(ranges);
        options.paragraphs.clone_from(&attributes.paragraphs);
        options.growth = attributes.growth;
        options.vertical_align = attributes.vertical_align;
        let constrained = constrained(item, scene);
        if preview
            .typesetter
            .measure_draft(&mut sample, constrained)
            .is_err()
        {
            return item.bounds;
        }
        let width = sample.bounds.width;
        let height = if managed && sample.item.height == Sizing::Fill {
            item.bounds.height
        } else {
            sample.bounds.height
        };
        let measured = preview.last.insert(Measured {
            source: Arc::clone(&item.layer),
            managed,
            text: self.text.clone(),
            attributes: attributes.clone(),
            width,
            height,
        });
        measured.bounds(item.bounds)
    }
}
