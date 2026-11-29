//! Regression coverage for byte-budget string helpers.
//!
//! The incidents these lock down: `dream_index_memory` panicked at
//! `&combined[..200]` and `/history` panicked at `&s[..40]` because a byte
//! budget landed inside a multi-byte CJK character. Panicking tasks do not take
//! the process down, but they kill the work in flight: the dream job died
//! together with the cron scheduler loop, and `/history` returned nothing to
//! the user.

use rua_agent::text::{elide_middle, prefix, suffix};

/// 3-byte characters offset by an ASCII prefix, so byte index 4 lands inside a
/// character and reproduces the original panic.
const MIXED: &str = "ab在 Android 设备上编译 Rua 仓库需要设置 TMPDIR";

#[test]
fn prefix_clamps_to_a_character_boundary() {
    for max_bytes in 0..=MIXED.len() {
        let cut = prefix(MIXED, max_bytes);
        assert!(cut.len() <= max_bytes);
        assert!(MIXED.starts_with(cut));
    }
}

#[test]
fn prefix_never_exceeds_the_budget() {
    assert_eq!(prefix(MIXED, 0), "");
    assert_eq!(prefix(MIXED, 2), "ab");
    // Index 3 continues the two-byte character at 2..; it must back off to 2.
    assert_eq!(prefix(MIXED, 3), "ab");
    assert_eq!(prefix(MIXED, 5), "ab在");
}

#[test]
fn prefix_returns_the_whole_text_when_it_fits() {
    assert_eq!(prefix(MIXED, MIXED.len()), MIXED);
    assert_eq!(prefix(MIXED, MIXED.len() + 100), MIXED);
}

#[test]
fn suffix_clamps_to_a_character_boundary() {
    for max_bytes in 0..=MIXED.len() {
        let tail = suffix(MIXED, max_bytes);
        assert!(tail.len() <= max_bytes);
        assert!(MIXED.ends_with(tail));
    }
}

#[test]
fn suffix_handles_the_original_history_budget() {
    // `/history` used `&s[s.len() - 40..]`, which panics whenever the tail of a
    // CJK message does not start on a character boundary.
    for max_bytes in 0..=MIXED.len() {
        let _ = suffix(MIXED, max_bytes);
    }
    assert!(suffix(MIXED, 4).chars().count() <= 4);
}

#[test]
fn elide_middle_survives_a_multibyte_budget() {
    let long = MIXED.repeat(20);
    for max_bytes in 0..=200 {
        let out = elide_middle(&long, max_bytes);
        assert!(out.len() <= max_bytes);
        assert!(out.is_char_boundary(out.len()));
    }
}

#[test]
fn elide_middle_keeps_both_ends_and_marks_the_gap() {
    let long = format!("{MIXED}{}", "x".repeat(500));
    let out = elide_middle(&long, 120);
    assert!(out.starts_with("ab在"));
    assert!(out.contains("..."));
    assert!(out.ends_with('x'));
    assert!(out.len() <= 120);
}

#[test]
fn elide_middle_returns_short_text_unchanged() {
    assert_eq!(elide_middle(MIXED, MIXED.len()), MIXED);
    assert_eq!(elide_middle(MIXED, MIXED.len() + 100), MIXED);
}

#[test]
fn elide_middle_degrades_when_the_budget_cannot_hold_the_marker() {
    let long = MIXED.repeat(20);
    let out = elide_middle(&long, 3);
    assert!(out.len() <= 3);
}
