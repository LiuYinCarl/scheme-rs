//! Primitive dispatch group: chars.

use super::dispatch_strings;
use crate::builtins::{arity, assert_err, boolv, cmp_ord, ret, want_char, want_usize_as};
use crate::error::EvalError;
use crate::eval::{Machine, State};
use crate::value::{intern, Value};

pub(super) fn dispatch_chars(
    m: &mut Machine,
    name: &str,
    args: Vec<Value>,
) -> Result<State, EvalError> {
    match name {
        // ---- chars
        "char?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Char(_))))
        }
        "char=?" | "char<?" | "char>?" | "char<=?" | "char>=?" | "char-ci=?" | "char-ci<?"
        | "char-ci>?" | "char-ci<=?" | "char-ci>=?" => {
            if args.len() < 2 {
                return ret(Value::Bool(true));
            }
            let ci = name.starts_with("char-ci");
            let suffix = name
                .trim_start_matches("char-ci")
                .trim_start_matches("char");
            let mut result = true;
            for w in args.windows(2) {
                let a = want_char(name, &w[0])?;
                let b = want_char(name, &w[1])?;
                let ord = if ci {
                    crate::unicode::char_foldcase(a).cmp(&crate::unicode::char_foldcase(b))
                } else {
                    a.cmp(&b)
                };
                result = result && cmp_ord(suffix, ord);
            }
            ret(boolv(result))
        }
        "char-alphabetic?" | "char-numeric?" | "char-whitespace?" | "char-upper-case?"
        | "char-lower-case?" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            let b = match name {
                "char-alphabetic?" => c.is_alphabetic(),
                "char-numeric?" => c.is_numeric(),
                "char-whitespace?" => c.is_whitespace(),
                // R6RS: Lu / Ll general categories, not the derived
                // Uppercase/Lowercase properties (U+00AA is Lo).
                "char-upper-case?" => crate::unicode::general_category(c) == "Lu",
                _ => crate::unicode::general_category(c) == "Ll",
            };
            ret(boolv(b))
        }
        "char->integer" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(Value::Int(num_bigint::BigInt::from(c as u32)))
        }
        "integer->char" => {
            arity(name, &args, 1)?;
            let n = want_usize_as(name, "bad code point", &args[0])?;
            match u32::try_from(n).ok().and_then(char::from_u32) {
                Some(c) => ret(Value::Char(c)),
                None => Err(assert_err("integer->char: bad code point")),
            }
        }
        "char-upcase" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(Value::Char(crate::unicode::char_upcase(c)))
        }
        "char-downcase" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(Value::Char(crate::unicode::char_downcase(c)))
        }
        "char-titlecase" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(Value::Char(crate::unicode::char_titlecase(c)))
        }
        "char-foldcase" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(Value::Char(crate::unicode::char_foldcase(c)))
        }
        "char-title-case?" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(boolv(crate::unicode::is_title_case(c)))
        }
        "char-general-category" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(Value::Symbol(intern(crate::unicode::general_category(c))))
        }

        _ => dispatch_strings(m, name, args),
    }
}
