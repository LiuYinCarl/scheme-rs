//! Primitive dispatch group: strings.

use super::dispatch_vectors;
use crate::builtins::{
    arity, arity_range, boolv, cmp_ord, list_from_vec, make_string, ret, want_char, want_str,
    want_usize, want_usize_as,
};
use crate::error::EvalError;
use crate::eval::{Machine, State};
use crate::value::{proper_list, Value};

pub(super) fn dispatch_strings(
    m: &mut Machine,
    name: &str,
    args: Vec<Value>,
) -> Result<State, EvalError> {
    match name {
        // ---- strings
        "string?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Str(_))))
        }
        "make-string" => {
            arity_range(name, &args, 1, 2)?;
            let k = want_usize_as(name, "bad length", &args[0])?;
            let fill = if args.len() == 2 {
                want_char(name, &args[1])?
            } else {
                ' '
            };
            ret(make_string(std::iter::repeat_n(fill, k).collect()))
        }
        "string" => {
            let mut s = String::new();
            for a in &args {
                s.push(want_char(name, a)?);
            }
            ret(make_string(s))
        }
        "string-length" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let n = s.borrow().chars().count();
            ret(Value::Int(num_bigint::BigInt::from(n)))
        }
        "string-ref" => {
            arity(name, &args, 2)?;
            let s = want_str(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let c = s.borrow().chars().nth(k);
            match c {
                Some(c) => ret(Value::Char(c)),
                None => Err("string-ref: index out of range".into()),
            }
        }
        "string-set!" => {
            arity(name, &args, 3)?;
            let s = want_str(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let c = want_char(name, &args[2])?;
            let mut chars: Vec<char> = s.borrow().chars().collect();
            if k >= chars.len() {
                return Err("string-set!: index out of range".into());
            }
            chars[k] = c;
            *s.borrow_mut() = chars.into_iter().collect();
            ret(Value::Unspecified)
        }
        "string=?" | "string-ci=?" | "string<?" | "string>?" | "string<=?" | "string>=?"
        | "string-ci<?" | "string-ci>?" | "string-ci<=?" | "string-ci>=?" => {
            if args.len() < 2 {
                return ret(Value::Bool(true));
            }
            let ci = name.starts_with("string-ci");
            let suffix = name
                .trim_start_matches("string-ci")
                .trim_start_matches("string");
            let mut result = true;
            for w in args.windows(2) {
                let sa = want_str(name, &w[0])?;
                let sb = want_str(name, &w[1])?;
                let ord = if ci {
                    crate::unicode::string_foldcase(&sa.borrow())
                        .cmp(&crate::unicode::string_foldcase(&sb.borrow()))
                } else {
                    sa.borrow().as_str().cmp(sb.borrow().as_str())
                };
                result = result && cmp_ord(suffix, ord);
            }
            ret(boolv(result))
        }
        "string-upcase"
        | "string-downcase"
        | "string-titlecase"
        | "string-foldcase"
        | "string-normalize-nfd"
        | "string-normalize-nfc"
        | "string-normalize-nfkd"
        | "string-normalize-nfkc" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let t = s.borrow().clone();
            let out = match name {
                "string-upcase" => crate::unicode::string_upcase(&t),
                "string-downcase" => crate::unicode::string_downcase(&t),
                "string-titlecase" => crate::unicode::string_titlecase(&t),
                "string-foldcase" => crate::unicode::string_foldcase(&t),
                "string-normalize-nfd" => crate::unicode::normalize("nfd", &t),
                "string-normalize-nfc" => crate::unicode::normalize("nfc", &t),
                "string-normalize-nfkd" => crate::unicode::normalize("nfkd", &t),
                _ => crate::unicode::normalize("nfkc", &t),
            };
            ret(make_string(out))
        }
        "substring" => {
            arity(name, &args, 3)?;
            let s = want_str(name, &args[0])?;
            let start = want_usize(name, &args[1])?;
            let end = want_usize(name, &args[2])?;
            let chars: Vec<char> = s.borrow().chars().collect();
            if end > chars.len() || start > end {
                return Err("substring: bad range".into());
            }
            ret(make_string(chars[start..end].iter().collect()))
        }
        "string-append" => {
            let mut out = String::new();
            for a in &args {
                out.push_str(&want_str(name, a)?.borrow());
            }
            ret(make_string(out))
        }
        "string->list" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let chars: Vec<Value> = s.borrow().chars().map(Value::Char).collect();
            ret(list_from_vec(chars))
        }
        "list->string" => {
            arity(name, &args, 1)?;
            let items =
                proper_list(&args[0]).ok_or_else(|| "list->string: not a list".to_string())?;
            let mut s = String::new();
            for it in items {
                s.push(want_char(name, &it)?);
            }
            ret(make_string(s))
        }
        "string-copy" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let c = s.borrow().clone();
            ret(make_string(c))
        }
        "string-fill!" => {
            arity(name, &args, 2)?;
            let s = want_str(name, &args[0])?;
            let c = want_char(name, &args[1])?;
            let n = s.borrow().chars().count();
            *s.borrow_mut() = std::iter::repeat_n(c, n).collect();
            ret(Value::Unspecified)
        }

        _ => dispatch_vectors(m, name, args),
    }
}
