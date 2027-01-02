//! A search hit uses folded bytes, while text styles use Unicode scalar offsets.
//! Map only complete graphemes and preserve the style of each unchanged span.
use etch_core::text::{TextRange, grapheme_boundaries};

struct Boundary {
    byte: usize,
    folded: usize,
    scalar: usize,
}

fn boundaries(value: &str) -> Vec<Boundary> {
    let mut chars = value.chars();
    let (mut previous, mut byte, mut folded) = (0, 0, 0);
    grapheme_boundaries(value)
        .map(|scalar| {
            for ch in chars.by_ref().take(scalar - previous) {
                byte += ch.len_utf8();
                folded += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
            }
            previous = scalar;
            Boundary {
                byte,
                folded,
                scalar,
            }
        })
        .collect()
}

struct Hit {
    first: usize,
    last: usize,
    end: usize,
}

pub(super) struct Change {
    pub value: String,
    pub count: usize,
    pub ranges: Vec<TextRange>,
}

impl Change {
    pub(super) fn new(
        value: &str,
        query: &str,
        replacement: &str,
        ranges: &[TextRange],
        limit: usize,
    ) -> Result<Self, String> {
        if query.is_empty() {
            return Err("Введи запрос для замены".into());
        }
        let points = boundaries(value);
        let point = |byte| {
            points
                .binary_search_by_key(&byte, |p| p.folded)
                .map_err(|_| {
                    "Совпадение затрагивает часть составного символа. Уточни поиск.".to_owned()
                })
        };
        let inserted = replacement.chars().count();
        let mut output = String::new();
        let mut hits = Vec::new();
        let mut previous = 0;
        let mut end = 0;
        for (byte, found) in value.to_lowercase().match_indices(query) {
            let first = point(byte)?;
            let last = point(byte + found.len())?;
            if &value[points[first].byte..points[last].byte] == replacement {
                continue;
            }
            let unchanged = &value[points[previous].byte..points[first].byte];
            if output.len() + unchanged.len() + replacement.len() > limit {
                return Err(format!("После замены превышен предел в {limit} байт"));
            }
            output.push_str(unchanged);
            output.push_str(replacement);
            end += points[first].scalar - points[previous].scalar + inserted;
            hits.push(Hit { first, last, end });
            previous = last;
        }
        output.push_str(&value[points[previous].byte..]);
        if output.len() > limit {
            return Err(format!("После замены превышен предел в {limit} байт"));
        }
        let ranges = if ranges.is_empty() {
            vec![]
        } else {
            shifted(ranges, &points, &hits, replacement, &output)?
        };
        Ok(Self {
            value: output,
            count: hits.len(),
            ranges,
        })
    }
}

fn shifted(
    ranges: &[TextRange],
    points: &[Boundary],
    hits: &[Hit],
    replacement: &str,
    output: &str,
) -> Result<Vec<TextRange>, String> {
    let new: Vec<_> = grapheme_boundaries(replacement).collect();
    let inserted = replacement.chars().count();
    let offset = |position| {
        let n = hits.partition_point(|hit| points[hit.first].scalar < position);
        let Some(hit) = hits[..n].last() else {
            return position;
        };
        let end = points[hit.last].scalar;
        if position >= end {
            return hit.end + (position - end);
        }
        // Inside a hit, keep a style boundary on its corresponding replacement
        // grapheme. A shorter replacement drops any now-empty trailing runs.
        let original = points.partition_point(|p| p.scalar < position);
        hit.end - inserted + new.get(original - hit.first).copied().unwrap_or(inserted)
    };
    let mut result = Vec::new();
    let mut valid = grapheme_boundaries(output).peekable();
    for span in ranges {
        let start = offset(span.start);
        let end = offset(span.end);
        if start == end {
            continue;
        }
        for index in [start, end] {
            while valid.next_if(|&boundary| boundary < index).is_some() {}
            if valid.peek() != Some(&index) {
                return Err("Замена разделяет составной символ на границе оформления".into());
            }
        }
        result.push(TextRange {
            start,
            end,
            style: span.style.clone(),
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::{Change, TextRange};
    use etch_core::text::InlineStyle;

    fn italic(start: usize, end: usize) -> TextRange {
        TextRange {
            start,
            end,
            style: InlineStyle {
                italic: Some(true),
                ..InlineStyle::default()
            },
        }
    }

    #[test]
    fn lowercasing_can_expand_a_grapheme_and_a_replacement_can_span_many_scalars() {
        let value = "İb, i\u{307}B";
        let change = Change::new(
            value,
            "i\u{307}b",
            "🧑‍🎨X",
            &[italic(0, 1), italic(6, 7)],
            128,
        )
        .expect("two matches");
        assert_eq!(change.value, "🧑‍🎨X, 🧑‍🎨X");
        assert_eq!(change.count, 2);
        assert_eq!(change.ranges, [italic(0, 3), italic(9, 10)]);
        assert!(Change::new(value, "i", "y", &[], 128).is_err());
    }

    #[test]
    fn deletion_keeps_surviving_runs_and_rejects_an_oversized_or_empty_query() {
        let change = Change::new(
            "one▪ONE",
            "one",
            "",
            &[italic(0, 3), italic(3, 4), italic(4, 7)],
            64,
        )
        .expect("delete");
        assert_eq!(change.value, "▪");
        assert_eq!(change.ranges, [italic(0, 1)]);
        assert!(Change::new("abc", "b", "yy", &[], 3).is_err());
        assert!(Change::new("abc", "", "x", &[], 10).is_err());
        assert!(Change::new("ab", "b", "\u{0301}", &[italic(0, 1)], 10).is_err());
        let unchanged = Change::new("A a", "a", "a", &[], 3).expect("only uppercase");
        assert_eq!(unchanged.count, 1);
        assert_eq!(unchanged.value, "a a");
    }
}
