//! R6RS Unicode character and string operations.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::printer::write_to_string;

fn ev(src: &str) -> String {
    let env = standard_env_with(Dialect::R6rs);
    match eval_str(src, &env) {
        Ok(v) => write_to_string(&v),
        Err(e) => panic!("eval failed for {:?}: {}", src, scheme_rs::error::strip(&e)),
    }
}

#[test]
fn simple_case_mappings() {
    assert_eq!(ev("(char-upcase #\\i)"), "#\\I");
    assert_eq!(ev("(char-downcase #\\i)"), "#\\i");
    assert_eq!(ev("(char-titlecase #\\i)"), "#\\I");
    assert_eq!(ev("(char-foldcase #\\i)"), "#\\i");
    // ß has no single-character uppercase: simple mappings keep it.
    assert_eq!(ev("(char-upcase #\\ß)"), "#\\ß");
    assert_eq!(ev("(char-titlecase #\\ß)"), "#\\ß");
    assert_eq!(ev("(char-foldcase #\\ß)"), "#\\ß");
    // Greek sigma: Σ -> σ, final ς -> Σ up / σ folded.
    assert_eq!(ev("(char-downcase #\\Σ)"), "#\\σ");
    assert_eq!(ev("(char-upcase #\\ς)"), "#\\Σ");
    assert_eq!(ev("(char-foldcase #\\ς)"), "#\\σ");
}

#[test]
fn case_insensitive_char_comparisons_use_foldcase() {
    assert_eq!(ev("(char-ci=? #\\z #\\Z)"), "#t");
    assert_eq!(ev("(char-ci<? #\\z #\\Z)"), "#f");
    assert_eq!(ev("(char-ci=? #\\ς #\\σ)"), "#t");
}

#[test]
fn general_categories_and_titlecase_predicate() {
    assert_eq!(ev("(char-title-case? #\\I)"), "#f");
    assert_eq!(ev("(char-title-case? #\\x01C5)"), "#t");
    assert_eq!(ev("(char-general-category #\\a)"), "Ll");
    assert_eq!(ev("(char-general-category #\\space)"), "Zs");
    assert_eq!(ev("(char-general-category #\\x10FFFF)"), "Cn");
    // U+00AA is Lo, not Ll.
    assert_eq!(ev("(char-lower-case? #\\x00AA)"), "#f");
    assert_eq!(ev("(char-whitespace? #\\x00A0)"), "#t");
}

#[test]
fn full_string_case_mappings() {
    assert_eq!(ev("(string-upcase \"Hi\")"), "\"HI\"");
    assert_eq!(ev("(string-downcase \"Hi\")"), "\"hi\"");
    assert_eq!(ev("(string-foldcase \"Hi\")"), "\"hi\"");
    // Full mappings expand ß.
    assert_eq!(ev("(string-upcase \"Straße\")"), "\"STRASSE\"");
    assert_eq!(ev("(string-downcase \"Straße\")"), "\"straße\"");
    assert_eq!(ev("(string-foldcase \"Straße\")"), "\"strasse\"");
    // Final sigma context.
    assert_eq!(ev("(string-downcase \"ΧΑΟΣΣ\")"), "\"χαοσς\"");
    assert_eq!(ev("(string-downcase \"ΧΑΟΣ Σ\")"), "\"χαος σ\"");
    assert_eq!(ev("(string-foldcase \"ΧΑΟΣΣ\")"), "\"χαοσσ\"");
}

#[test]
fn titlecase() {
    assert_eq!(ev("(string-titlecase \"kNock KNoCK\")"), "\"Knock Knock\"");
    assert_eq!(
        ev("(string-titlecase \"who's there?\")"),
        "\"Who's There?\""
    );
    assert_eq!(ev("(string-titlecase \"r6rs\")"), "\"R6rs\"");
    assert_eq!(ev("(string-titlecase \"R6RS\")"), "\"R6rs\"");
}

#[test]
fn case_insensitive_string_comparisons() {
    assert_eq!(ev("(string-ci=? \"z\" \"Z\")"), "#t");
    assert_eq!(ev("(string-ci<? \"z\" \"Z\")"), "#f");
    assert_eq!(ev("(string-ci=? \"Straße\" \"Strasse\")"), "#t");
    assert_eq!(ev("(string-ci=? \"Straße\" \"STRASSE\")"), "#t");
    assert_eq!(ev("(string-ci=? \"ΧΑΟΣ\" \"χαοσ\")"), "#t");
}

#[test]
fn normalization() {
    assert_eq!(ev("(string-normalize-nfd \"\\xE9;\")"), "\"e\u{301}\"");
    assert_eq!(ev("(string-normalize-nfc \"\\xE9;\")"), "\"é\"");
    assert_eq!(ev("(string-normalize-nfc \"\\x65;\\x301;\")"), "\"é\"");
    assert_eq!(
        ev("(string-normalize-nfd \"\\x65;\\x301;\")"),
        "\"e\u{301}\""
    );
}
