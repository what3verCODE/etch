//! Локальные настройки абзацев. Перенос по ширине рамки не создаёт абзац.
use super::{Align, Direction, PositionedLine, TextOptions};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    ops::{Range, RangeInclusive},
    sync::Arc,
};

/// Номер абзаца отсчитывается от нуля. Отсутствующие параметры наследуются от слоя.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Paragraph {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f32>,
}

impl Paragraph {
    /// Отбрасывает записи без собственных настроек.
    #[must_use]
    pub const fn inherits(self) -> bool {
        self.align.is_none() && self.direction.is_none() && self.line_height.is_none()
    }
}

/// Общие настройки хранятся на слое, здесь только отличия в порядке следования абзацев.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct Paragraphs(Arc<[Paragraph]>);

impl FromIterator<Paragraph> for Paragraphs {
    /// Убирает запись при возврате последнего свойства к настройкам слоя.
    fn from_iter<I: IntoIterator<Item = Paragraph>>(values: I) -> Self {
        Self(values.into_iter().filter(|p| !p.inherits()).collect())
    }
}

impl Paragraphs {
    /// Проверяет, нужны ли дополнительные данные для хранения и отрисовки.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Даёт доступ к сохранённым отличиям без выделения памяти для остальных абзацев.
    #[must_use]
    pub fn as_slice(&self) -> &[Paragraph] {
        &self.0
    }

    /// Проверяет порядок, число жёстких переносов и допустимый диапазон интерлиньяжа.
    pub(crate) fn valid(&self, bytes: impl Iterator<Item = u8>) -> bool {
        if self.is_empty() {
            return true;
        }
        let last = bytes.filter(|&c| c == b'\n').count();
        self.0.windows(2).all(|pair| pair[0].index < pair[1].index)
            && self.0.iter().all(|p| {
                p.index <= last
                    && !p.inherits()
                    && p.line_height
                        .is_none_or(|value| (0.1..=100.).contains(&value))
            })
    }

    /// Читает отличия от слоя, включая пустые абзацы.
    #[must_use]
    pub fn at(&self, index: usize) -> Paragraph {
        self.0
            .binary_search_by_key(&index, |p| p.index)
            .map_or_else(
                |_| Paragraph {
                    index,
                    ..Paragraph::default()
                },
                |i| self.0[i],
            )
    }

    /// Меняет только затронутые абзацы, оставляя соседние свойства без изменений.
    pub fn update(&mut self, indices: RangeInclusive<usize>, mut edit: impl FnMut(&mut Paragraph)) {
        if indices.is_empty() {
            return;
        }
        let start = self.0.partition_point(|p| p.index < *indices.start());
        let end = self.0.partition_point(|p| p.index <= *indices.end());
        let changed = indices.map(|index| {
            let mut item = self.at(index);
            edit(&mut item);
            item.index = index;
            item
        });
        *self = self.0[..start]
            .iter()
            .copied()
            .chain(changed)
            .chain(self.0[end..].iter().copied())
            .collect();
    }

    /// Общая команда слоя снимает местные переопределения именно выбранного свойства.
    pub fn reset(&mut self, mut clear: impl FnMut(&mut Paragraph)) {
        *self = self
            .0
            .iter()
            .copied()
            .map(|mut p| {
                clear(&mut p);
                p
            })
            .collect();
    }

    /// При разделении каждый новый абзац получает настройки первого. При слиянии первые сохраняются.
    #[must_use]
    pub fn remap(&self, old: &str, new: &str, selection: Option<Range<usize>>) -> Self {
        if self.is_empty() || old == new {
            return self.clone();
        }
        let (prefix, tail) = selection.map_or((usize::MAX, usize::MAX), |s| {
            (s.start, old.chars().count().saturating_sub(s.end))
        });
        let edit = super::ranges::changed(old, new, prefix, tail);
        let breaks = |part: &str| part.bytes().filter(|&b| b == b'\n').count();
        let removed = breaks(edit.before);
        let added = breaks(edit.after);
        if removed == 0 && added == 0 {
            return self.clone();
        }
        let start = breaks(edit.prefix);
        let mut result = Vec::with_capacity(self.0.len());
        for &p in self.0.iter() {
            if p.index < start {
                result.push(p);
            } else if p.index == start {
                result.extend((start..=start + added).map(|index| Paragraph { index, ..p }));
            } else if p.index > start + removed {
                result.push(Paragraph {
                    index: p.index - removed + added,
                    ..p
                });
            }
        }
        Self(result.into())
    }
}

impl TextOptions {
    /// Возвращает параметры очередной строки или фрагмента, учитывая пропуски пустых абзацев.
    #[must_use]
    pub fn line_options(&self, line: &PositionedLine, paragraph: &mut usize) -> (Align, Direction) {
        if self.paragraphs.is_empty() {
            return (self.align, self.direction);
        }
        *paragraph += line.text.bytes().take_while(|&b| b == b'\n').count();
        let item = self.paragraphs.at(*paragraph);
        (
            item.align.unwrap_or(self.align),
            item.direction.unwrap_or(self.direction),
        )
    }
}

impl crate::edit::Properties {
    /// Переносит собственные параметры при замене текста, сохраняя у экземпляра связь с оригиналом.
    pub(crate) fn remap_paragraphs(&mut self, layer: &crate::document::Layer) {
        use crate::{
            component::{Attribute, Component},
            document::Kind,
        };
        let (Some(next), Kind::Text { text, options, .. }) = (&self.text, &layer.kind) else {
            return;
        };
        if self.text_options.is_some() || options.paragraphs.is_empty() || next == text {
            return;
        }
        let paragraphs = options.paragraphs.remap(text, next, None);
        if paragraphs == options.paragraphs {
            return;
        }
        self.text_options = Some(TextOptions {
            paragraphs,
            ..options.clone()
        });
        if self.component.is_none()
            && let Component::Instance { overrides, .. } = &layer.component
            && !overrides.contains(&Attribute::Typography)
        {
            self.overrides.entry(Attribute::Typography).or_insert(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{document::Document, edit::Operation, scene::Scene};
    use serde_json::json;

    /// Меняет текст и параметры готового слоя, чтобы проверить тот же путь, что при работе с файлом.
    fn change(fields: serde_json::Value) -> Operation {
        Operation::set(
            "print-a".into(),
            serde_json::from_value(fields).expect("properties"),
        )
    }

    /// Проверка на границе формата запрещает дубликаты и несуществующие абзацы.
    #[test]
    fn rejects_empty_unordered_or_invalid_paragraph_overrides() {
        for values in [
            json!([{"index":1}]),
            json!([{"index":2,"align":"center"}]),
            json!([{"index":0,"line_height":0.0}]),
            json!([{"index":0,"line_height":100.1}]),
            json!([{"index":0,"align":"right"},{"index":0,"direction":"rtl"}]),
            json!([{"index":1,"align":"right"},{"index":0,"direction":"rtl"}]),
        ] {
            let update = change(json!({"text":"Первая\n","text_options":{"paragraphs":values}}));
            assert!(Document::starter().apply(&[update]).is_err());
        }
    }

    /// Перенос в узкой рамке продолжает абзац. В пустом абзаце тоже действует интерлиньяж.
    #[test]
    fn wrapped_paragraphs_and_empty_lines_keep_their_own_alignment_and_height() {
        let update = change(
            json!({"text":"А\nОчень длинная строка для узкой колонки\n\nБ","width":70,"height":300,"size":12,"line_height":1.0,
            "text_options":{"paragraphs":[{"index":1,"align":"right","line_height":1.5},{"index":2,"line_height":2.0}]}}),
        );
        let applied = Document::starter().apply(&[update]).expect("layout");
        let doc = &applied.document;
        let scene = Scene::for_document(doc, &doc.pages[0]).expect("project");
        let lines = scene
            .get("print-a")
            .expect("caption")
            .layer
            .positioned_lines()
            .expect("lines");
        assert!(lines.len() > 4);
        for (index, line) in lines.iter().enumerate() {
            let bounds = line.bounds;
            if index == 0 || index == lines.len() - 1 {
                assert!(bounds.x.abs() < 0.001 && (bounds.height - 12.).abs() < 0.001);
            } else if index == lines.len() - 2 {
                assert_eq!(line.text, "\n");
                assert!((bounds.height - 24.).abs() < 0.001);
            } else {
                assert!((bounds.x + bounds.width - 70.).abs() < 0.001);
                assert!((bounds.height - 18.).abs() < 0.001);
            }
        }
    }

    /// Повторная вставка двух тех же строк с разными стилями не объединяет их оформление.
    #[test]
    fn retyping_identical_lines_keeps_their_individual_paragraph_settings() {
        use super::{Align, Paragraphs};
        let text = "Адрес\nСрок\nСрок\nИтого";
        let mut styles = Paragraphs::default();
        styles.update(1..=2, |p| {
            p.align = Some(if p.index == 1 {
                Align::Center
            } else {
                Align::Right
            });
        });
        let same = styles.remap(text, text, Some(6..15));
        assert_eq!(same, styles);
        assert_eq!(same.at(1).align, Some(Align::Center));
        assert_eq!(same.at(2).align, Some(Align::Right));
        let more = same.remap(text, "Адрес\nСрок\nСрок\nСрок\nИтого", Some(6..6));
        assert_eq!(more.at(1).align, Some(Align::Center));
        assert_eq!(more.at(2).align, Some(Align::Center));
        assert_eq!(more.at(3).align, Some(Align::Right));
        assert!(more.at(4).inherits());
    }

    /// Вставка новой строки делит абзац, а удаление переноса оставляет параметры первого.
    #[test]
    fn splitting_and_joining_paragraphs_survives_reload_replay_and_undo() {
        let doc=Document::starter().apply(&[change(json!({
            "text":"А\nБВ\nГ","text_options":{"paragraphs":[{"index":1,"align":"right","line_height":1.5},{"index":2,"direction":"rtl"}]}
        }))]).expect("caption").document;
        let split = doc
            .apply(&[change(json!({"text":"А\nБ\nВ\nГ"}))])
            .expect("split");
        let wire = serde_json::to_vec(&split.document).expect("save");
        let reopened: Document = serde_json::from_slice(&wire).expect("load");
        let paragraphs = |doc: &Document| {
            serde_json::to_value(&doc.layer("print-a").expect("caption").kind).expect("text")["options"]["paragraphs"].clone()
        };
        assert_eq!(
            paragraphs(&reopened),
            json!([{"index":1,"align":"right","line_height":1.5},{"index":2,"align":"right","line_height":1.5},{"index":3,"direction":"rtl"}])
        );
        let merge = reopened
            .apply(&[change(json!({"text":"АБВ\nГ"}))])
            .expect("join");
        assert_eq!(
            paragraphs(&merge.document),
            json!([{"index":1,"direction":"rtl"}])
        );
        assert_eq!(
            reopened.replay(&merge.inverse).expect("replay"),
            merge.document
        );
        let back = merge
            .document
            .revert(&merge.inverse)
            .expect("undo join")
            .document;
        assert_eq!(back, reopened);
        assert_eq!(
            back.revert(&split.inverse).expect("undo split").document,
            doc
        );
    }
}
