//! Чтение вложенных контейнеров без буферизации каждого поддерева на каждом уровне.
use super::{Kind, Layer};
use serde::{
    Deserialize, Deserializer,
    de::{
        DeserializeSeed, IntoDeserializer as _, MapAccess, Visitor, value::MapAccessDeserializer,
    },
};
use std::{fmt, sync::Arc};

/// Сериализатор Etch ставит type первым. Для остальных порядков ключей сохраняем обычный разбор.
pub(super) fn read<'de, D: Deserializer<'de>>(input: D) -> Result<Kind, D::Error> {
    input.deserialize_map(Shape)
}

struct Shape;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Container {
    #[serde(default)]
    children: Vec<Arc<Layer>>,
}

impl<'de> Visitor<'de> for Shape {
    type Value = Kind;

    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("тип слоя")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut rest: M) -> Result<Kind, M::Error> {
        let key = rest.next_key::<String>()?;
        let tag = if key.as_deref() == Some("type") {
            let tag = rest.next_value::<String>()?;
            if matches!(tag.as_str(), "group" | "board") {
                let Container { children } =
                    Container::deserialize(MapAccessDeserializer::new(rest))?;
                return Ok(if tag == "group" {
                    Kind::Group { children }
                } else {
                    Kind::Board { children }
                });
            }
            Some(tag)
        } else {
            None
        };
        Kind::deserialize(MapAccessDeserializer::new(Fields { key, tag, rest }))
    }
}

/// Возвращает прочитанный префикс исходному десериализатору, сохраняя порядок и дубликаты ключей.
struct Fields<M> {
    key: Option<String>,
    tag: Option<String>,
    rest: M,
}

impl<'de, M: MapAccess<'de>> MapAccess<'de> for Fields<M> {
    type Error = M::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, M::Error> {
        if let Some(key) = self.key.take() {
            return seed.deserialize(key.into_deserializer()).map(Some);
        }
        self.rest.next_key_seed(seed)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, M::Error> {
        if let Some(tag) = self.tag.take() {
            return seed.deserialize(tag.into_deserializer());
        }
        self.rest.next_value_seed(seed)
    }
}

#[cfg(test)]
mod tests {
    use crate::document::{Kind, Layer};

    #[test]
    fn nested_boards_at_the_supported_depth_reopen_with_their_entire_hierarchy() {
        let mut layer = r##"{"id":"leaf","name":"Leaf","bounds":{"x":0,"y":0,"width":1,"height":1},"fill":"#2255AA","kind":{"type":"rectangle"}}"##.to_owned();
        for i in 0..24 {
            layer = format!(
                r##"{{"id":"board-{i}","name":"Board","bounds":{{"x":0,"y":0,"width":10,"height":10}},"fill":"#2255AA","kind":{{"type":"board","children":[{layer}]}}}}"##
            );
        }
        let root: Layer = serde_json::from_str(&layer).expect("nested boards");
        let mut current = &root;
        for i in (0..24).rev() {
            assert_eq!(current.id, format!("board-{i}"));
            current = &current.children()[0];
        }
        assert_eq!(current.id, "leaf");
    }

    #[test]
    fn layer_kind_accepts_arbitrary_key_order_without_losing_validation() {
        for kind in [
            r#"{"type":"board","children":[]}"#,
            r#"{"type":"group"}"#,
            r#"{"children":[],"type":"board"}"#,
            r#"{"type":"text","text":"А","size":12,"bold":true}"#,
            r#"{"text":"А","type":"text","size":12}"#,
            r#"{"type":"rectangle"}"#,
            r#"{"type":"group","children":null}"#,
            r#"{"type":"group","type":"board"}"#,
            r#"{"type":"board","children":[],"children":[]}"#,
            r#"{"type":"group","unknown":1}"#,
            r#"{"children":[],"type":"group","unknown":1}"#,
            r#"{"type":"text","text":"А","text":"Б","size":12}"#,
            r#"{"type":"invalid"}"#,
            "{}",
        ] {
            let layer = format!(
                r##"{{"id":"x","name":"X","bounds":{{"x":0,"y":0,"width":10,"height":10}},"fill":"#2255AA","kind":{kind}}}"##
            );
            let actual = serde_json::from_str::<Layer>(&layer).map(|l| l.kind);
            let expected = serde_json::from_str::<Kind>(kind);
            assert_eq!(
                actual.is_ok(),
                expected.is_ok(),
                "{kind} {actual:?} {expected:?}"
            );
            assert_eq!(actual.ok(), expected.ok(), "{kind}");
        }
    }
}
