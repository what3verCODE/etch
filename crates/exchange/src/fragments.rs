use etch_core::text::TextRange;

// Keep the first character's appearance when imported fragments split a glyph.
pub fn align_graphemes(text: &str, ranges: &mut Vec<TextRange>) -> bool {
    if ranges.is_empty() || text.is_ascii() && !text.contains("\r\n") {
        return false;
    }
    let mut positions = etch_core::text::grapheme_boundaries(text).peekable();
    let mut adjusted = false;
    for range in &mut *ranges {
        for bound in [&mut range.start, &mut range.end] {
            while positions.next_if(|&at| at < *bound).is_some() {}
            if let Some(&next) = positions.peek()
                && next != *bound
            {
                *bound = next;
                adjusted = true;
            }
        }
    }
    if adjusted {
        ranges.retain(|r| r.start < r.end);
    }
    adjusted
}
