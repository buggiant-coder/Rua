//! Byte-budget string helpers that never split a UTF-8 character.
//!
//! Truncating by raw byte index panics when the offset lands inside a
//! multi-byte character. Rua text routinely mixes CJK with ASCII (Memory
//! content, chat history, file paths), so every byte-budget helper clamps to a
//! character boundary instead of assuming ASCII input.

/// Marker inserted between the head and tail of an elided string.
const ELISION: &str = "\n...\n";

/// Longest prefix of `text` that is at most `max_bytes` long and ends on a
/// character boundary.
pub fn prefix(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Keep the head and tail of `text` within `max_bytes`, joined by an elision
/// marker. Returns `text` unchanged when it already fits.
pub fn elide_middle(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let Some(remaining) = max_bytes.checked_sub(ELISION.len()) else {
        return prefix(text, max_bytes).to_string();
    };
    let head_budget = remaining / 2;
    let tail_budget = remaining - head_budget;
    let head = prefix(text, head_budget);
    let tail = suffix(text, tail_budget);
    format!("{head}{ELISION}{tail}")
}

/// Longest suffix of `text` that is at most `max_bytes` long and starts on a
/// character boundary.
pub fn suffix(text: &str, max_bytes: usize) -> &str {
    let mut start = text.len().saturating_sub(max_bytes);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}
