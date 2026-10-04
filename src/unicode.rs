//! Unicode support for the R6RS `(rnrs unicode)` procedures.
//!
//! R6RS's character-level case operations use *simple* case mappings (a
//! character maps to at most one character), while the string-level ones use
//! *full* mappings (e.g. `(string-upcase "Straße")` => `"STRASSE"`). Case
//! folding comes from the `unicode-casefold` crate; normalization from
//! `unicode-normalization`; general categories from
//! `unicode-general-category`.

use unicode_casefold::{Locale, UnicodeCaseFold, Variant};
use unicode_general_category::get_general_category;
use unicode_normalization::UnicodeNormalization;

/// Simple uppercase: keep the character when the full mapping is longer.
pub fn char_upcase(c: char) -> char {
    simple_or(c, c.to_uppercase())
}

/// Simple lowercase (note: `ς` stays `ς`; final-sigma handling is only
/// relevant for strings).
pub fn char_downcase(c: char) -> char {
    simple_or(c, c.to_lowercase())
}

/// Simple titlecase: a titlecase character maps to itself, otherwise the
/// simple uppercase mapping is used.
pub fn char_titlecase(c: char) -> char {
    if is_title_case(c) {
        c
    } else {
        char_upcase(c)
    }
}

/// Simple case folding (`Σ`/`ς` => `σ`, `ß` => `ß`).
pub fn char_foldcase(c: char) -> char {
    simple_or(c, c.case_fold_with(Variant::Simple, Locale::NonTurkic))
}

/// Like `simple`, but with the original character for the fallback.
fn simple_or(orig: char, mut it: impl Iterator<Item = char>) -> char {
    let first = it.next().unwrap_or(orig);
    if it.next().is_none() {
        first
    } else {
        orig
    }
}

pub fn is_title_case(c: char) -> bool {
    get_general_category(c).abbreviation() == "Lt"
}

pub fn general_category(c: char) -> &'static str {
    get_general_category(c).abbreviation()
}

pub fn string_upcase(s: &str) -> String {
    s.to_uppercase()
}

/// Full lowercase, including Unicode's final-sigma rule.
pub fn string_downcase(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        if *c == 'Σ' && final_sigma(&chars, i) {
            out.push('ς');
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

pub fn string_foldcase(s: &str) -> String {
    s.case_fold_with(Variant::Full, Locale::NonTurkic).collect()
}

/// Titlecase the first cased character of every word and lowercase the rest.
pub fn string_titlecase(s: &str) -> String {
    let mut out = String::new();
    let mut at_word_start = true;
    for c in s.chars() {
        if is_cased(c) {
            if at_word_start {
                out.push(char_titlecase(c));
                at_word_start = false;
            } else {
                out.push(char_downcase(c));
            }
        } else {
            out.push(c);
            if !is_word_continuing(c) {
                at_word_start = true;
            }
        }
    }
    out
}

pub fn normalize(kind: &str, s: &str) -> String {
    match kind {
        "nfd" => s.nfd().collect(),
        "nfc" => s.nfc().collect(),
        "nfkd" => s.nfkd().collect(),
        _ => s.nfkc().collect(),
    }
}

fn is_cased(c: char) -> bool {
    c.is_uppercase() || c.is_lowercase()
}

/// Characters that do not break a word: letters, digits and apostrophes.
fn is_word_continuing(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}')
}

/// Unicode's Final_Sigma condition: `Σ` is final when preceded (ignoring
/// case-ignorable characters) by a cased letter and not followed by one.
fn final_sigma(chars: &[char], i: usize) -> bool {
    let before = chars[..i]
        .iter()
        .rev()
        .find(|c| !is_case_ignorable(**c))
        .map(|c| is_cased(*c))
        .unwrap_or(false);
    let after = chars[i + 1..]
        .iter()
        .find(|c| !is_case_ignorable(**c))
        .map(|c| is_cased(*c))
        .unwrap_or(false);
    before && !after
}

fn is_case_ignorable(c: char) -> bool {
    matches!(general_category(c), "Mn" | "Me" | "Cf" | "Lm" | "Sk")
        || matches!(
            c,
            '\'' | '\u{2019}' | '.' | ':' | '\u{00B7}' | '\u{2018}' | '\u{2027}' | '\u{05F4}'
        )
}
