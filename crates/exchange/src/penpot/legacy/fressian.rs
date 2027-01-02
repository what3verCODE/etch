//! Чтение подмножества Fressian из бинарных экспортов Penpot.
//! Формат кодов описан в org.fressian.impl.Codes. Таблицы ссылок живут в пределах объекта.
use serde_json::{Map, Number, Value};
use uuid::Uuid;

type Result<T> = std::result::Result<T, &'static str>;

const MAX_DEPTH: u8 = 64;
const MAX_ALLOC: usize = 384 * 1024 * 1024;
const MAX_TAGS: usize = 1024;
const MAX_REFS: usize = 250_000;
const END: u8 = 0xfd;

/// В строках данных и ключах плагинов дефисы значимы. Меняются только ключи Clojure.
#[derive(Clone)]
enum Item {
    Keyword(String),
    Data(Value),
}

impl Item {
    /// Значения перечислений сохраняют написание из экспорта.
    fn value(self) -> Value {
        match self {
            Self::Keyword(name) => Value::String(name),
            Self::Data(value) => value,
        }
    }

    /// Приводит имена полей к записи, используемой в JSON экспорта v3.
    fn key(self) -> Result<String> {
        match self {
            Self::Keyword(name) => {
                let mut upper = false;
                let mut key = String::with_capacity(name.len());
                for ch in name.chars() {
                    if ch == '-' {
                        upper = true;
                    } else {
                        key.push(if upper { ch.to_ascii_uppercase() } else { ch });
                        upper = false;
                    }
                }
                Ok(key)
            }
            Self::Data(Value::String(name)) => Ok(name),
            Self::Data(_) => Err("invalid map key"),
        }
    }

    /// В кэше Penpot находятся только скалярные ключи и их части.
    const fn cached_size(&self) -> Result<usize> {
        match self {
            Self::Keyword(s) | Self::Data(Value::String(s)) => Ok(s.len()),
            Self::Data(_) => Err("unsupported cached object"),
        }
    }
}

#[derive(Clone, Copy)]
enum Tag {
    Keyword,
    Map,
    Point,
    Matrix,
    Collection,
    Instant,
}

struct Reader<'a> {
    bytes: &'a [u8],
    refs: Vec<Option<Item>>,
    tags: Vec<Tag>,
    remaining: usize,
}

/// Запрещает второй объект в пределах одной заявленной длины.
pub(super) fn decode(bytes: &[u8]) -> Result<Value> {
    let mut reader = Reader {
        bytes,
        refs: Vec::new(),
        tags: Vec::new(),
        remaining: MAX_ALLOC,
    };
    let value = reader.item(0)?.value();
    if !reader.bytes.is_empty() {
        return Err("trailing Fressian data");
    }
    Ok(value)
}

impl<'a> Reader<'a> {
    /// Ссылки на короткие ключи в потоке могут многократно увеличивать дерево в памяти.
    fn spend(&mut self, amount: usize) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(amount)
            .ok_or("Fressian object exceeds memory limit")?;
        Ok(())
    }

    /// Длины из входного потока проверяются до выделения памяти.
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let (bytes, rest) = self
            .bytes
            .split_at_checked(count)
            .ok_or("truncated Fressian object")?;
        self.bytes = rest;
        Ok(bytes)
    }

    /// Читает группу байтов фиксированной длины.
    fn fixed<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| "invalid byte length")
    }

    /// Возвращает очередной код, конец буфера не является концом коллекции.
    fn code(&mut self) -> Result<u8> {
        Ok(self.fixed::<1>()?[0])
    }

    /// Размеры и индексы используют те же упакованные целые, что и поля документа.
    fn count(&mut self) -> Result<usize> {
        let code = self.code()?;
        usize::try_from(self.integer(code)?).map_err(|_| "invalid Fressian size")
    }

    /// Старшие знаковые биты числа находятся в самом коде.
    fn integer(&mut self, code: u8) -> Result<i64> {
        let (length, bias) = match code {
            0xff => return Ok(-1),
            0x00..=0x3f => return Ok(i64::from(code)),
            0x40..=0x5f => (1, 0x50),
            0x60..=0x6f => (2, 0x68),
            0x70..=0x73 => (3, 0x72),
            0x74..=0x77 => (4, 0x76),
            0x78..=0x7b => (5, 0x7a),
            0x7c..=0x7f => (6, 0x7e),
            0xf8 => return Ok(i64::from_be_bytes(self.fixed()?)),
            _ => return Err("invalid Fressian integer"),
        };
        Ok(self
            .take(length)?
            .iter()
            .fold(i64::from(code) - bias, |n, byte| {
                (n << 8) | i64::from(*byte)
            }))
    }

    /// Строки Java могут разбиваться на несколько частей, включая границу суррогатной пары.
    fn string(&mut self, mut code: u8) -> Result<String> {
        let mut bytes = Vec::new();
        loop {
            let count = match code {
                0xda..=0xe1 => usize::from(code - 0xda),
                0xe2 | 0xe3 => self.count()?,
                _ => return Err("invalid Fressian string chunk"),
            };
            self.spend(count)?;
            bytes.extend_from_slice(self.take(count)?);
            if code != 0xe2 {
                break;
            }
            code = self.code()?;
        }
        decode_text(bytes)
    }

    /// Декодирует скаляр или коллекцию с ограниченной глубиной.
    fn item(&mut self, depth: u8) -> Result<Item> {
        if depth >= MAX_DEPTH {
            return Err("Fressian nesting limit");
        }
        self.spend(64)?;
        let nested = depth + 1;
        let code = self.code()?;
        let value = match code {
            0x00..=0x7f | 0xf8 | 0xff => Value::from(self.integer(code)?),
            0x80..=0x9f | 0xcc => return self.reference(code),
            0xcd => return self.remember(nested),
            0xa0..=0xaf | 0xef | 0xf0 | 0xca | 0xc0 => {
                let tag = self.tag(code, nested)?;
                return self.record(tag, nested);
            }
            0xc3 => {
                if self.code()? != 0xd9 || self.count()? != 16 {
                    return Err("invalid Fressian UUID");
                }
                Value::String(Uuid::from_bytes(self.fixed()?).to_string())
            }
            0xda..=0xe3 => Value::String(self.string(code)?),
            0xe4..=0xed => self.collection(code, nested, false)?,
            0xf5 | 0xf6 => Value::Bool(code == 0xf5),
            0xf7 => Value::Null,
            0xf9 => finite(f64::from(f32::from_be_bytes(self.fixed()?)))?,
            0xfa => finite(f64::from_be_bytes(self.fixed()?))?,
            0xfb | 0xfc => Value::from(code - 0xfb),
            _ => return Err("unsupported Fressian code"),
        };
        Ok(Item::Data(value))
    }

    /// Индекс резервируется до чтения вложенных элементов.
    fn remember(&mut self, depth: u8) -> Result<Item> {
        let index = self.refs.len();
        if index >= MAX_REFS {
            return Err("too many Fressian references");
        }
        self.refs.push(None);
        let item = self.item(depth)?;
        self.spend(item.cached_size()?)?;
        self.refs[index] = Some(item.clone());
        Ok(item)
    }

    /// Кольцевые ссылки и обращения к будущим значениям недопустимы.
    fn reference(&mut self, code: u8) -> Result<Item> {
        let index = if code == 0xcc {
            self.count()?
        } else {
            usize::from(code - 0x80)
        };
        let item = self
            .refs
            .get(index)
            .and_then(Option::as_ref)
            .ok_or("invalid Fressian reference")?;
        let size = item.cached_size()?;
        self.remaining = self
            .remaining
            .checked_sub(size)
            .ok_or("Fressian reference exceeds memory limit")?;
        Ok(item.clone())
    }

    /// Регистрирует тип записи вместе с проверкой ожидаемого числа полей.
    fn tag(&mut self, code: u8, depth: u8) -> Result<Tag> {
        let index = match code {
            0xca => return Ok(Tag::Keyword),
            0xc0 => return Ok(Tag::Map),
            0xef => {
                if self.tags.len() >= MAX_TAGS {
                    return Err("too many Fressian tags");
                }
                let name = self.item(depth)?.value();
                let tag = match (name.as_str(), self.count()?) {
                    (Some("clj/keyword"), 2) => Tag::Keyword,
                    (Some("clj/map" | "penpot/shape" | "penpot/geom/rect" | "linked/map"), 1) => {
                        Tag::Map
                    }
                    (Some("penpot/point"), 1) => Tag::Point,
                    (Some("penpot/matrix"), 1) => Tag::Matrix,
                    (Some("clj/list" | "clj/vector" | "clj/set" | "clj/seq" | "linked/set"), 1) => {
                        Tag::Collection
                    }
                    (Some("java/instant"), 1) => Tag::Instant,
                    _ => return Err("unsupported Fressian record or arity"),
                };
                self.tags.push(tag);
                return Ok(tag);
            }
            0xf0 => self.count()?,
            _ => usize::from(code - 0xa0),
        };
        self.tags
            .get(index)
            .copied()
            .ok_or("unknown Fressian record")
    }

    /// Принимает только формы записей, которые Penpot использует для своих данных.
    fn record(&mut self, tag: Tag, depth: u8) -> Result<Item> {
        let value = match tag {
            Tag::Keyword => {
                let namespace = self.item(depth)?.value();
                let Value::String(name) = self.item(depth)?.value() else {
                    return Err("invalid keyword");
                };
                return Ok(Item::Keyword(match namespace {
                    Value::Null => name,
                    Value::String(group) => format!("{group}/{name}"),
                    _ => return Err("invalid keyword namespace"),
                }));
            }
            Tag::Map => {
                let list = self.code()?;
                self.collection(list, depth, true)?
            }
            Tag::Collection => {
                let list = self.code()?;
                self.collection(list, depth, false)?
            }
            Tag::Point => self.coordinates(depth, &["x", "y"])?,
            Tag::Matrix => self.coordinates(depth, &["a", "b", "c", "d", "e", "f"])?,
            Tag::Instant => Value::from({
                let code = self.code()?;
                self.integer(code)?
            }),
        };
        Ok(Item::Data(value))
    }

    /// Точки и матрицы в бинарном файле записаны упорядоченными числами.
    fn coordinates(&mut self, depth: u8, fields: &[&str]) -> Result<Value> {
        let Value::Array(values) = self.item(depth)?.value() else {
            return Err("invalid coordinate list");
        };
        if fields.len() != values.len() || !values.iter().all(Value::is_number) {
            return Err("invalid coordinates");
        }
        Ok(Value::Object(
            fields
                .iter()
                .map(|name| (*name).to_owned())
                .zip(values)
                .collect(),
        ))
    }

    /// Обрабатывает и списки заданной длины, и закрытые маркером конца.
    fn collection(&mut self, code: u8, depth: u8, map: bool) -> Result<Value> {
        let mut count = match code {
            0xe4..=0xeb => Some(usize::from(code - 0xe4)),
            0xec => Some(self.count()?),
            0xed => None,
            _ => return Err("missing Fressian list"),
        };
        let mut fields = Map::new();
        let mut values = Vec::new();
        let mut key = None;
        loop {
            if let Some(left) = count.as_mut() {
                if *left == 0 {
                    break;
                }
                *left -= 1;
            } else if self.bytes.first() == Some(&END) {
                self.code()?;
                break;
            }
            let item = self.item(depth)?;
            if !map {
                values.push(item.value());
            } else if let Some(name) = key.take() {
                if fields.insert(name, item.value()).is_some() {
                    return Err("duplicate Fressian map key");
                }
            } else {
                key = Some(item.key()?);
            }
        }
        if key.is_some() {
            return Err("incomplete Fressian map");
        }
        Ok(if map {
            Value::Object(fields)
        } else {
            Value::Array(values)
        })
    }
}

/// NaN и бесконечность нельзя заменять на отсутствующее свойство.
fn finite(value: f64) -> Result<Value> {
    Number::from_f64(value)
        .map(Value::Number)
        .ok_or("non-finite Fressian number")
}

/// Fressian Java кодирует части суррогатной пары по отдельности (CESU-8).
fn decode_text(bytes: Vec<u8>) -> Result<String> {
    let mut bytes = match String::from_utf8(bytes) {
        Ok(text) => return Ok(text),
        Err(error) => error.into_bytes(),
    };
    let mut read = 0;
    let mut write = 0;
    while read < bytes.len() {
        if let [
            0xed,
            a @ 0xa0..=0xaf,
            b @ 0x80..=0xbf,
            0xed,
            c @ 0xb0..=0xbf,
            d @ 0x80..=0xbf,
            ..,
        ] = &bytes[read..]
        {
            let high = (u32::from(a & 15) << 6) | u32::from(b & 63);
            let low = (u32::from(c & 15) << 6) | u32::from(d & 63);
            let ch =
                char::from_u32(0x1_0000 + (high << 10) + low).ok_or("invalid surrogate pair")?;
            write += ch.encode_utf8(&mut bytes[write..]).len();
            read += 6;
        } else {
            bytes[write] = bytes[read];
            read += 1;
            write += 1;
        }
    }
    bytes.truncate(write);
    String::from_utf8(bytes).map_err(|_| "invalid Fressian string")
}

#[cfg(test)]
mod tests {
    use super::decode;
    use serde_json::json;

    /// Примеры всех длин целого, включая оба знака и фиксированное представление.
    #[test]
    fn integer_prefixes_and_numeric_fields_keep_their_sign_and_precision() {
        for (prefix, bytes) in [
            (0x50_u8, 1),
            (0x68, 2),
            (0x72, 3),
            (0x76, 4),
            (0x7a, 5),
            (0x7e, 6),
        ] {
            let mut positive = vec![prefix + 1];
            positive.extend(std::iter::repeat_n(0, bytes - 1));
            positive.push(17);
            assert_eq!(decode(&positive), Ok(json!((1_i64 << (8 * bytes)) + 17)));
            positive[0] = prefix - 1;
            assert_eq!(decode(&positive), Ok(json!(17 - (1_i64 << (8 * bytes)))));
        }
        let mut data = vec![0xec, 10, 0x3f, 0xff, 0xf5, 0xf6, 0xf7, 0xfb, 0xfc, 0xf8];
        data.extend((-80_000_i64).to_be_bytes());
        data.push(0xf9);
        data.extend(1.25_f32.to_be_bytes());
        data.push(0xfa);
        data.extend((-4.125_f64).to_be_bytes());
        assert_eq!(
            decode(&data),
            Ok(json!([
                63, -1, true, false, null, 0, 1, -80000, 1.25, -4.125
            ]))
        );
        for n in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            let mut bytes = vec![0xfa];
            bytes.extend(n.to_be_bytes());
            assert!(decode(&bytes).is_err());
        }
    }

    /// Отдельный тип ключа остаётся отличим от пользовательской строки даже через ссылку.
    #[test]
    fn cached_records_preserve_plugin_keys_and_keyword_values() {
        let mut data = vec![0xed, 0xef, 0xe1];
        data.extend(b"clj/map");
        data.extend([1, 0xed, 0xcd, 0xef, 0xe3, 11]);
        data.extend(b"clj/keyword");
        data.extend([2, 0xf7, 0xcd, 0xe3, 9]);
        data.extend(b"parent-id");
        data.extend([
            0x80, 0x81, 1, 0xfd, 0xf0, 0, 0xe6, 0xcc, 0, 0xa1, 0xdc, b'v', b'1', 0xde, b'd', b'a',
            b't', b'a', 0xfd,
        ]);
        assert_eq!(
            decode(&data),
            Ok(json!([{"parentId":"parent-id","parent-id":1},{"parentId":"v1/data"}]))
        );
        for size in 0..data.len() {
            assert!(decode(&data[..size]).is_err(), "prefix {size}");
        }
    }

    /// Первую, вторую и последнюю ссылки из короткого диапазона нельзя смешивать.
    #[test]
    fn short_references_address_their_own_slots() {
        let mut bytes = vec![0xed];
        let mut expected = Vec::new();
        for letter in b'A'..=b'`' {
            bytes.extend([0xcd, 0xdb, letter]);
            expected.push(char::from(letter).to_string());
        }
        bytes.extend([0x80, 0x82, 0x9f, 0xcc, 31, 0xfd]);
        expected.extend(["A", "C", "`", "`"].map(str::to_string));
        assert_eq!(decode(&bytes), Ok(json!(expected)));

        let mut records = vec![0xed];
        records.extend(record("penpot/point", &[0xe6, 1, 2]));
        records.extend(record("clj/list", &[0xe4]));
        records.extend(record("java/instant", &[4]));
        records.extend([0xa0, 0xe6, 5, 6, 0xa1, 0xe5, 7, 0xa2, 8, 0xfd]);
        assert_eq!(
            decode(&records),
            Ok(json!([{"x":1,"y":2},[],4,{"x":5,"y":6},[7],8]))
        );
    }

    /// Объявленная длина не должна приводить к выделению памяти до чтения байтов.
    #[test]
    fn oversized_strings_fail_before_reading_the_declared_body() {
        let body = |size: i64| {
            let mut data = vec![0xe3, 0xf8];
            data.extend(size.to_be_bytes());
            decode(&data)
        };
        assert_eq!(body(1_048_576), Err("truncated Fressian object"));
        assert_eq!(
            body(402_653_185),
            Err("Fressian object exceeds memory limit")
        );
    }

    /// Собирает стандартное описание записи с одним аргументом.
    fn record(name: &str, value: &[u8]) -> Vec<u8> {
        let mut data = vec![0xef, 0xe3, u8::try_from(name.len()).expect("tag length")];
        data.extend(name.as_bytes());
        data.push(1);
        data.extend(value);
        data
    }

    /// Геометрия после распаковки имеет те же поля, что и у экспорта v3.
    #[test]
    fn records_require_the_expected_shapes_and_arity() {
        for name in ["penpot/shape", "penpot/geom/rect", "linked/map"] {
            assert_eq!(
                decode(&record(name, &[0xe6, 0xdb, b'x', 38])),
                Ok(json!({"x":38}))
            );
        }
        for name in ["clj/list", "clj/vector", "clj/set", "clj/seq", "linked/set"] {
            assert_eq!(decode(&record(name, &[0xe6, 1, 2])), Ok(json!([1, 2])));
        }
        assert_eq!(
            decode(&record("penpot/point", &[0xe6, 11, 22])),
            Ok(json!({"x":11,"y":22}))
        );
        assert_eq!(
            decode(&record("penpot/matrix", &[0xea, 1, 2, 3, 4, 5, 6])),
            Ok(json!({"a":1,"b":2,"c":3,"d":4,"e":5,"f":6}))
        );
        assert_eq!(
            decode(&record("java/instant", &[0x50, 218])),
            Ok(json!(218))
        );
        for data in [
            record("penpot/point", &[0xe5, 1]),
            record("penpot/point", &[0xe6, 1, 0xf7]),
            record("penpot/matrix", &[0xe7, 1, 2, 3]),
            record("penpot/shape", &[0]),
            record("clj/keyword", &[0]),
            record("unrecognized", &[0]),
        ] {
            assert!(decode(&data).is_err());
        }
    }

    /// Кириллица, суррогатная пара между чанками и обычный UTF-8 в одной строке.
    #[test]
    fn words_and_astral_characters_cross_chunk_boundaries() {
        let mut bytes = vec![
            0xe2, 5, 0xd0, 0xaf, 0xed, 0xa0, 0xbd, 0xe3, 7, 0xed, 0xb8, 0x83,
        ];
        bytes.extend("🙃".as_bytes());
        assert_eq!(decode(&bytes), Ok(json!("Я😃🙃")));
        assert_eq!(
            decode(&[0xe0, 0xed, 0xaf, 0xbf, 0xed, 0xbf, 0xbf]),
            Ok(json!("\u{10ffff}"))
        );
        assert_eq!(
            decode(&[0xe0, 0xed, 0xa0, 0x80, 0xed, 0xb0, 0x80]),
            Ok(json!("\u{10000}"))
        );
    }

    /// Враждебная длина, цикл в кэше и незакрытый список не должны приводить к панике.
    #[test]
    fn invalid_lengths_references_strings_and_collections_are_rejected() {
        let invalid: &[&[u8]] = &[
            &[],
            &[0x80],
            &[0xcd, 0x80],
            &[0xcd, 0xe4],
            &[0xcc, 0xff],
            &[0xa0],
            &[0xf0, 20],
            &[0xfe],
            &[0xe3, 0xff],
            &[0xe3, 0xf7],
            &[0xe2, 0, 0xf6],
            &[0xe2, 1, b'a'],
            &[0xdd, 0xed, 0xa0, 0x80],
            &[0xe0, 0xed, 0xa0, 0x80, 0xed, 0xa0, 0x80],
            &[0xdb, 0xff],
            &[0xed, 1],
            &[0xed, 0xfd, 0xfd],
            &[0xc0, 0xe5, 0xda],
            &[0xc0, 0xe6, 1, 1],
            &[0xc0, 0xe8, 0xda, 0, 0xda, 1],
            &[0xca, 0xf7, 0],
            &[0xca, 1, 0xdb, b'x'],
            &[0xc3, 0xd9, 15],
            &[0xc3, 0xe3, 16],
            &[0xec, 0xf8, 127, 255, 255, 255, 255, 255, 255, 255],
        ];
        for data in invalid {
            assert!(decode(data).is_err(), "{data:?}");
        }
        let mut lists = vec![0xe5; 63];
        lists.push(0);
        assert!(decode(&lists).is_ok());
        lists.insert(0, 0xe5);
        assert!(decode(&lists).is_err());
    }
}
