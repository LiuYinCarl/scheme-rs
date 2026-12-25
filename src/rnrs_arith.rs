//! R6RS arithmetic libraries.
//!
//! Covers `(rnrs arithmetic fixnums)`, `(rnrs arithmetic flonums)` and
//! `(rnrs arithmetic bitwise)`.
//!
//! Fixnums are 64-bit exact integers: `fixnum-width` is 64, and every `fx`
//! operation checks its result against `[least-fixnum, greatest-fixnum]`,
//! signalling an error on overflow (R6RS 11.2). Bitwise operations work on
//! arbitrary-precision exact integers with two's-complement semantics, which
//! is what `num-bigint`'s bit operations implement.

use crate::error::EvalError;
use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{One, Signed, ToPrimitive, Zero};

use crate::number;
use crate::printer::write_to_string;
use crate::value::Value;

pub const FIXNUM_WIDTH: u32 = 64;

/// Every name exported by the three arithmetic libraries.
pub const NAMES: &[&str] = &[
    // (rnrs arithmetic fixnums)
    "fixnum?",
    "fixnum-width",
    "least-fixnum",
    "greatest-fixnum",
    "fx=?",
    "fx<?",
    "fx>?",
    "fx<=?",
    "fx>=?",
    "fxzero?",
    "fxpositive?",
    "fxnegative?",
    "fxodd?",
    "fxeven?",
    "fxmax",
    "fxmin",
    "fx+",
    "fx-",
    "fx*",
    "fxdiv",
    "fxmod",
    "fxdiv-and-mod",
    "fxdiv0",
    "fxmod0",
    "fxdiv0-and-mod0",
    "fx+/carry",
    "fx-/carry",
    "fx*/carry",
    "fxnot",
    "fxand",
    "fxior",
    "fxxor",
    "fxif",
    "fxbit-count",
    "fxlength",
    "fxfirst-bit-set",
    "fxbit-set?",
    "fxcopy-bit",
    "fxbit-field",
    "fxcopy-bit-field",
    "fxarithmetic-shift",
    "fxarithmetic-shift-left",
    "fxarithmetic-shift-right",
    "fxrotate-bit-field",
    "fxreverse-bit-field",
    "fixnum->flonum",
    // (rnrs arithmetic flonums)
    "flonum?",
    "real->flonum",
    "fl=?",
    "fl<?",
    "fl>?",
    "fl<=?",
    "fl>=?",
    "flunordered?",
    "flinteger?",
    "flzero?",
    "flpositive?",
    "flnegative?",
    "flodd?",
    "fleven?",
    "flfinite?",
    "flinfinite?",
    "flnan?",
    "flmax",
    "flmin",
    "fl+",
    "fl*",
    "fl-",
    "fl/",
    "flabs",
    "fldiv",
    "flmod",
    "fldiv-and-mod",
    "fldiv0",
    "flmod0",
    "fldiv0-and-mod0",
    "flnumerator",
    "fldenominator",
    "flfloor",
    "flceiling",
    "fltruncate",
    "flround",
    "flexp",
    "fllog",
    "flsin",
    "flcos",
    "fltan",
    "flasin",
    "flacos",
    "flatan",
    "flsqrt",
    "flexpt",
    // (rnrs arithmetic bitwise)
    "bitwise-not",
    "bitwise-and",
    "bitwise-ior",
    "bitwise-xor",
    "bitwise-if",
    "bitwise-bit-count",
    "bitwise-length",
    "bitwise-first-bit-set",
    "bitwise-bit-set?",
    "bitwise-copy-bit",
    "bitwise-bit-field",
    "bitwise-copy-bit-field",
    "bitwise-arithmetic-shift",
    "bitwise-arithmetic-shift-left",
    "bitwise-arithmetic-shift-right",
    "bitwise-rotate-bit-field",
    "bitwise-reverse-bit-field",
];

pub fn is_primitive(name: &str) -> bool {
    NAMES.contains(&name)
}

fn check_arity(name: &str, args: &[Value]) -> Result<(), EvalError> {
    use crate::builtins::{arity, arity_range};
    let any = usize::MAX;
    match name {
        "fixnum-width" | "least-fixnum" | "greatest-fixnum" => arity(name, args, 0),
        "fixnum?" | "fixnum->flonum" | "real->flonum" | "flonum?" => arity(name, args, 1),
        "fxzero?" | "fxpositive?" | "fxnegative?" | "fxodd?" | "fxeven?" | "fxnot"
        | "fxbit-count" | "fxlength" | "fxfirst-bit-set" => arity(name, args, 1),
        "fxmax" | "fxmin" | "flmax" | "flmin" => arity_range(name, args, 1, any),
        "fxdiv"
        | "fxmod"
        | "fxdiv-and-mod"
        | "fxdiv0"
        | "fxmod0"
        | "fxdiv0-and-mod0"
        | "fx+/carry"
        | "fx-/carry"
        | "fx*/carry"
        | "fxbit-set?"
        | "fxarithmetic-shift"
        | "fxarithmetic-shift-left"
        | "fxarithmetic-shift-right" => arity(name, args, 2),
        "fxif" | "fxcopy-bit" | "fxbit-field" | "fxreverse-bit-field" => arity(name, args, 3),
        "fxcopy-bit-field" | "fxrotate-bit-field" => arity(name, args, 4),
        "fxand" | "fxior" | "fxxor" | "fx+" | "fx-" | "fx*" => Ok(()),
        "bitwise-not" | "bitwise-bit-count" | "bitwise-length" | "bitwise-first-bit-set" => {
            arity(name, args, 1)
        }
        "bitwise-if" => arity(name, args, 3),
        "bitwise-bit-set?" => arity(name, args, 2),
        "bitwise-copy-bit" | "bitwise-bit-field" | "bitwise-reverse-bit-field" => {
            arity(name, args, 3)
        }
        "bitwise-copy-bit-field" | "bitwise-rotate-bit-field" => arity(name, args, 4),
        "bitwise-arithmetic-shift"
        | "bitwise-arithmetic-shift-left"
        | "bitwise-arithmetic-shift-right" => arity(name, args, 2),
        "bitwise-and" | "bitwise-ior" | "bitwise-xor" => Ok(()),
        "flinteger?" | "flzero?" | "flpositive?" | "flnegative?" | "flodd?" | "fleven?"
        | "flfinite?" | "flinfinite?" | "flnan?" | "flabs" | "flnumerator" | "fldenominator"
        | "flfloor" | "flceiling" | "fltruncate" | "flround" | "flexp" | "fllog" | "flsin"
        | "flcos" | "fltan" | "flasin" | "flacos" | "flsqrt" => arity(name, args, 1),
        "fl+" | "fl*" | "fl-" | "fl/" | "fl=?" | "fl<?" | "fl>?" | "fl<=?" | "fl>=?"
        | "flunordered?" => Ok(()),
        "fldiv" | "flmod" | "fldiv-and-mod" | "fldiv0" | "flmod0" | "fldiv0-and-mod0"
        | "flexpt" => arity(name, args, 2),
        "flatan" => arity_range(name, args, 1, 2),
        _ => Ok(()),
    }
}

pub fn dispatch(name: &str, args: &[Value]) -> Result<Value, EvalError> {
    check_arity(name, args)?;
    // `real->flonum`/`fixnum->flonum` are the flonum names that do not start
    // with `fl`.
    if name.starts_with("fl") || name == "real->flonum" || name == "fixnum->flonum" {
        flonum_dispatch(name, args)
    } else if name.starts_with("bitwise-") {
        bitwise_dispatch(name, args)
    } else {
        fixnum_dispatch(name, args)
    }
}

// ---------------------------------------------------------------------------
// Shared helpers

fn want_big(name: &str, v: &Value) -> Result<BigInt, EvalError> {
    match v {
        Value::Int(i) => Ok(i.clone()),
        _ => Err(format!("{}: not an exact integer: {}", name, write_to_string(v)).into()),
    }
}

fn want_fx(name: &str, v: &Value) -> Result<i64, EvalError> {
    match v {
        Value::Int(i) => Ok(i
            .to_i64()
            .ok_or_else(|| format!("{}: not a fixnum: {}", name, i))?),
        _ => Err(format!("{}: not a fixnum: {}", name, write_to_string(v)).into()),
    }
}

fn fx(i: i64) -> Value {
    Value::Int(BigInt::from(i))
}

fn fx_of_big(name: &str, x: BigInt) -> Result<Value, EvalError> {
    Ok(x.to_i64()
        .map(fx)
        .ok_or_else(|| format!("{}: fixnum overflow", name))?)
}

fn want_index(name: &str, v: &Value) -> Result<usize, EvalError> {
    match v {
        Value::Int(i) => Ok(i
            .to_usize()
            .ok_or_else(|| format!("{}: bad index: {}", name, i))?),
        _ => Err(format!("{}: bad index: {}", name, write_to_string(v)).into()),
    }
}

/// R6RS 11.4: only exact integers are accepted by the bitwise library.
fn want_bit_index(name: &str, v: &Value) -> Result<usize, EvalError> {
    want_index(name, v)
}

/// Guard against `(bitwise-arithmetic-shift 1 1000000000)` allocating forever.
const MAX_SHIFT: usize = 1 << 20;

fn trailing_zeros_big(x: &BigInt) -> u64 {
    // Only called for nonzero x; `x & -x` isolates the lowest set bit.
    let low = x & -x;
    let (_, bytes) = low.to_bytes_le();
    for (i, b) in bytes.iter().enumerate() {
        if *b != 0 {
            return (i as u64) * 8 + u64::from(b.trailing_zeros());
        }
    }
    0
}

fn field_mask(width: usize) -> BigInt {
    (BigInt::one() << width) - BigInt::one()
}

// ---------------------------------------------------------------------------
// (rnrs arithmetic bitwise)

fn bitwise_dispatch(name: &str, args: &[Value]) -> Result<Value, EvalError> {
    match name {
        "bitwise-not" => want_big(name, &args[0]).map(|n| Value::Int(!n)),
        "bitwise-and" => {
            let mut acc = BigInt::from(-1);
            for a in args {
                acc &= want_big(name, a)?;
            }
            Ok(Value::Int(acc))
        }
        "bitwise-ior" => {
            let mut acc = BigInt::zero();
            for a in args {
                acc |= want_big(name, a)?;
            }
            Ok(Value::Int(acc))
        }
        "bitwise-xor" => {
            let mut acc = BigInt::zero();
            for a in args {
                acc ^= want_big(name, a)?;
            }
            Ok(Value::Int(acc))
        }
        "bitwise-if" => {
            let mask = want_big(name, &args[0])?;
            let then = want_big(name, &args[1])?;
            let els = want_big(name, &args[2])?;
            Ok(Value::Int((&mask & &then) | (!&mask & &els)))
        }
        "bitwise-bit-count" => {
            let x = want_big(name, &args[0])?;
            let y = if x.is_negative() { !&x } else { x };
            let n = y.to_biguint().map(|u| u.count_ones()).unwrap_or_default();
            Ok(Value::Int(BigInt::from(n)))
        }
        "bitwise-length" => {
            let x = want_big(name, &args[0])?;
            let y = if x.is_negative() { !&x } else { x };
            let n = y.to_biguint().map(|u| u.bits()).unwrap_or_default();
            Ok(Value::Int(BigInt::from(n)))
        }
        "bitwise-first-bit-set" => {
            let x = want_big(name, &args[0])?;
            if x.is_zero() {
                return Ok(Value::Int(BigInt::from(-1)));
            }
            Ok(Value::Int(BigInt::from(trailing_zeros_big(&x))))
        }
        "bitwise-bit-set?" => {
            let x = want_big(name, &args[0])?;
            let i = want_bit_index(name, &args[1])?;
            Ok(Value::Bool(((&x >> i) & BigInt::one()) == BigInt::one()))
        }
        "bitwise-copy-bit" => {
            let x = want_big(name, &args[0])?;
            let i = want_bit_index(name, &args[1])?;
            let bit = want_bit_index(name, &args[2])?;
            let mask = BigInt::one() << i;
            let out = match bit {
                0 => x & !mask,
                1 => x | mask,
                b => return Err(format!("{}: bit must be 0 or 1, got {}", name, b).into()),
            };
            Ok(Value::Int(out))
        }
        "bitwise-bit-field" => {
            let x = want_big(name, &args[0])?;
            let start = want_bit_index(name, &args[1])?;
            let end = want_bit_index(name, &args[2])?;
            if end < start {
                return Err(format!("{}: end < start", name).into());
            }
            Ok(Value::Int((&x >> start) & field_mask(end - start)))
        }
        "bitwise-copy-bit-field" => {
            let to = want_big(name, &args[0])?;
            let start = want_bit_index(name, &args[1])?;
            let end = want_bit_index(name, &args[2])?;
            let from = want_big(name, &args[3])?;
            if end < start {
                return Err(format!("{}: end < start", name).into());
            }
            let mask = field_mask(end - start) << start;
            let from_field = (&from & field_mask(end - start)) << start;
            Ok(Value::Int((&to & !&mask) | from_field))
        }
        "bitwise-arithmetic-shift" => {
            let x = want_big(name, &args[0])?;
            let k = want_fx(name, &args[1])?;
            shift(&x, k).map(Value::Int)
        }
        "bitwise-arithmetic-shift-left" => {
            let x = want_big(name, &args[0])?;
            let k = want_fx(name, &args[1])?;
            if k < 0 {
                return Err(format!("{}: negative shift", name).into());
            }
            shift(&x, k).map(Value::Int)
        }
        "bitwise-arithmetic-shift-right" => {
            let x = want_big(name, &args[0])?;
            let k = want_fx(name, &args[1])?;
            if k < 0 {
                return Err(format!("{}: negative shift", name).into());
            }
            shift(&x, -k).map(Value::Int)
        }
        "bitwise-rotate-bit-field" => {
            let x = want_big(name, &args[0])?;
            let start = want_bit_index(name, &args[1])?;
            let end = want_bit_index(name, &args[2])?;
            let count = want_index(name, &args[3])?;
            rotate_field(&x, start, end, count).map(Value::Int)
        }
        "bitwise-reverse-bit-field" => {
            let x = want_big(name, &args[0])?;
            let start = want_bit_index(name, &args[1])?;
            let end = want_bit_index(name, &args[2])?;
            reverse_field(&x, start, end).map(Value::Int)
        }
        _ => Err(format!("unbound variable: {}", name).into()),
    }
}

fn shift(x: &BigInt, k: i64) -> Result<BigInt, EvalError> {
    if k >= 0 {
        let k = usize::try_from(k).map_err(|_| "shift: too large".to_string())?;
        if k > MAX_SHIFT {
            return Err("shift: too large (implementation limit)".into());
        }
        Ok(x << k)
    } else {
        let k = usize::try_from(-(k as i128)).map_err(|_| "shift: too large".to_string())?;
        Ok(x >> k)
    }
}

fn rotate_field(x: &BigInt, start: usize, end: usize, count: usize) -> Result<BigInt, EvalError> {
    if end < start {
        return Err("rotate-bit-field: end < start".into());
    }
    let width = end - start;
    if width == 0 {
        return Ok(x.clone());
    }
    let count = count % width;
    let mask = field_mask(width);
    let field = (x >> start) & &mask;
    let rotated = if count == 0 {
        field
    } else {
        ((&field << count) | (&field >> (width - count))) & &mask
    };
    Ok((x & !(&mask << start)) | (rotated << start))
}

fn reverse_field(x: &BigInt, start: usize, end: usize) -> Result<BigInt, EvalError> {
    if end < start {
        return Err("reverse-bit-field: end < start".into());
    }
    let width = end - start;
    if width == 0 {
        return Ok(x.clone());
    }
    let mask = field_mask(width);
    let mut field = (x >> start) & &mask;
    let mut rev = BigInt::zero();
    for _ in 0..width {
        rev = (rev << 1) | (&field & BigInt::one());
        field >>= 1;
    }
    Ok((x & !(&mask << start)) | (rev << start))
}

// ---------------------------------------------------------------------------
// (rnrs arithmetic fixnums)

fn fixnum_compare(name: &str, args: &[Value], op: &str) -> Result<Value, EvalError> {
    let mut vals = Vec::with_capacity(args.len());
    for a in args {
        vals.push(want_fx(name, a)?);
    }
    let ok = vals.windows(2).all(|w| match op {
        "=" => w[0] == w[1],
        "<" => w[0] < w[1],
        ">" => w[0] > w[1],
        "<=" => w[0] <= w[1],
        _ => w[0] >= w[1],
    });
    Ok(Value::Bool(ok))
}

/// `(div0 x y)` for i64, rounding half to even.
fn div0_i64(x: i64, y: i64) -> (i64, i64) {
    let q = round_half_even_i128(i128::from(x), i128::from(y));
    let m = i128::from(x) - i128::from(y) * q;
    (q as i64, m as i64)
}

fn round_half_even_i128(x: i128, y: i128) -> i128 {
    // y != 0; round x/y to nearest integer, ties to even.
    let q = x / y;
    let r = x % y;
    if r == 0 {
        return q;
    }
    let twice = 2 * r.abs();
    let abs_y = y.abs();
    let bump = match twice.cmp(&abs_y) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => q % 2 != 0,
    };
    if bump {
        // r and y have opposite signs when the remainder is nonzero.
        q + if r.signum() == y.signum() { 1 } else { -1 }
    } else {
        q
    }
}

fn div_mod_i64(x: i64, y: i64) -> (i64, i64) {
    // mod is nonnegative and less than |y|.
    let m = i128::from(x).rem_euclid(i128::from(y).abs());
    let d = (i128::from(x) - m) / i128::from(y);
    (d as i64, m as i64)
}

fn fixnum_dispatch(name: &str, args: &[Value]) -> Result<Value, EvalError> {
    match name {
        "fixnum?" => Ok(Value::Bool(
            matches!(&args[0], Value::Int(i) if i.to_i64().is_some()),
        )),
        "fixnum-width" => Ok(Value::Int(BigInt::from(FIXNUM_WIDTH))),
        "least-fixnum" => Ok(fx(i64::MIN)),
        "greatest-fixnum" => Ok(fx(i64::MAX)),
        "fx=?" => fixnum_compare(name, args, "="),
        "fx<?" => fixnum_compare(name, args, "<"),
        "fx>?" => fixnum_compare(name, args, ">"),
        "fx<=?" => fixnum_compare(name, args, "<="),
        "fx>=?" => fixnum_compare(name, args, ">="),
        "fxzero?" => Ok(Value::Bool(want_fx(name, &args[0])? == 0)),
        "fxpositive?" => Ok(Value::Bool(want_fx(name, &args[0])? > 0)),
        "fxnegative?" => Ok(Value::Bool(want_fx(name, &args[0])? < 0)),
        "fxodd?" => Ok(Value::Bool(want_fx(name, &args[0])? % 2 != 0)),
        "fxeven?" => Ok(Value::Bool(want_fx(name, &args[0])? % 2 == 0)),
        "fxmax" | "fxmin" => {
            let mut best = want_fx(name, &args[0])?;
            for a in &args[1..] {
                let v = want_fx(name, a)?;
                if (name == "fxmax" && v > best) || (name == "fxmin" && v < best) {
                    best = v;
                }
            }
            Ok(fx(best))
        }
        "fx+" => {
            let mut acc = 0i64;
            for a in args {
                acc = acc
                    .checked_add(want_fx(name, a)?)
                    .ok_or_else(|| format!("{}: fixnum overflow", name))?;
            }
            Ok(fx(acc))
        }
        "fx*" => {
            let mut acc = 1i64;
            for a in args {
                acc = acc
                    .checked_mul(want_fx(name, a)?)
                    .ok_or_else(|| format!("{}: fixnum overflow", name))?;
            }
            Ok(fx(acc))
        }
        "fx-" => {
            if args.is_empty() {
                return Err("fx-: needs arguments".into());
            }
            let first = want_fx(name, &args[0])?;
            if args.len() == 1 {
                return Ok(first
                    .checked_neg()
                    .map(fx)
                    .ok_or_else(|| format!("{}: fixnum overflow", name))?);
            }
            let mut acc = first;
            for a in &args[1..] {
                acc = acc
                    .checked_sub(want_fx(name, a)?)
                    .ok_or_else(|| format!("{}: fixnum overflow", name))?;
            }
            Ok(fx(acc))
        }
        "fxdiv" | "fxmod" | "fxdiv-and-mod" => {
            let x = want_fx(name, &args[0])?;
            let y = want_fx(name, &args[1])?;
            if y == 0 {
                return Err(format!("{}: division by zero", name).into());
            }
            let (d, m) = div_mod_i64(x, y);
            match name {
                "fxdiv" => Ok(fx(d)),
                "fxmod" => Ok(fx(m)),
                _ => Ok(Value::Values(std::rc::Rc::new(vec![fx(d), fx(m)]))),
            }
        }
        "fxdiv0" | "fxmod0" | "fxdiv0-and-mod0" => {
            let x = want_fx(name, &args[0])?;
            let y = want_fx(name, &args[1])?;
            if y == 0 {
                return Err(format!("{}: division by zero", name).into());
            }
            let (d, m) = div0_i64(x, y);
            match name {
                "fxdiv0" => Ok(fx(d)),
                "fxmod0" => Ok(fx(m)),
                _ => Ok(Value::Values(std::rc::Rc::new(vec![fx(d), fx(m)]))),
            }
        }
        "fx+/carry" => {
            let x = want_fx(name, &args[0])?;
            let y = want_fx(name, &args[1])?;
            let sum = i128::from(x) + i128::from(y);
            let s = sum as i64;
            let c = ((sum - i128::from(s)) >> FIXNUM_WIDTH) as i64;
            Ok(Value::Values(std::rc::Rc::new(vec![fx(s), fx(c)])))
        }
        "fx-/carry" => {
            let x = want_fx(name, &args[0])?;
            let y = want_fx(name, &args[1])?;
            let diff = i128::from(x) - i128::from(y);
            let s = diff as i64;
            let c = ((diff - i128::from(s)) >> FIXNUM_WIDTH) as i64;
            Ok(Value::Values(std::rc::Rc::new(vec![fx(s), fx(c)])))
        }
        "fx*/carry" => {
            let x = want_fx(name, &args[0])?;
            let y = want_fx(name, &args[1])?;
            let prod = i128::from(x) * i128::from(y);
            let s = prod as i64;
            let c = ((prod - i128::from(s)) >> FIXNUM_WIDTH) as i64;
            Ok(Value::Values(std::rc::Rc::new(vec![fx(s), fx(c)])))
        }
        "fxnot"
        | "fxand"
        | "fxior"
        | "fxxor"
        | "fxif"
        | "fxbit-count"
        | "fxlength"
        | "fxfirst-bit-set"
        | "fxcopy-bit"
        | "fxbit-field"
        | "fxcopy-bit-field"
        | "fxarithmetic-shift"
        | "fxarithmetic-shift-left"
        | "fxarithmetic-shift-right"
        | "fxrotate-bit-field"
        | "fxreverse-bit-field" => {
            // Delegate to the arbitrary-precision implementation and check the
            // result (and every argument) against the fixnum range.
            let bitwise = format!("bitwise-{}", &name[2..]);
            let mut converted = Vec::with_capacity(args.len());
            for a in args {
                match a {
                    // Shift counts and bit indices are plain integers.
                    Value::Int(i) if !is_fx_operand(&bitwise) => {
                        converted.push(Value::Int(i.clone()))
                    }
                    _ => converted.push(Value::Int(BigInt::from(want_fx(name, a)?))),
                }
            }
            let out = bitwise_dispatch(&bitwise, &converted)?;
            fx_of_big(name, want_big(name, &out)?)
        }
        "fxbit-set?" => {
            let x = want_fx(name, &args[0])?;
            let i = want_index(name, &args[1])?;
            Ok(Value::Bool(
                ((&BigInt::from(x) >> i) & BigInt::one()) == BigInt::one(),
            ))
        }
        _ => Err(format!("unbound variable: {}", name).into()),
    }
}

/// Bitwise operations whose operands are bit fields rather than fixnum values.
fn is_fx_operand(bitwise: &str) -> bool {
    matches!(
        bitwise,
        "bitwise-arithmetic-shift"
            | "bitwise-arithmetic-shift-left"
            | "bitwise-arithmetic-shift-right"
            | "bitwise-bit-set?"
            | "bitwise-copy-bit"
            | "bitwise-bit-field"
            | "bitwise-copy-bit-field"
            | "bitwise-rotate-bit-field"
            | "bitwise-reverse-bit-field"
    )
}

// ---------------------------------------------------------------------------
// (rnrs arithmetic flonums)

fn want_fl(name: &str, v: &Value) -> Result<f64, EvalError> {
    match v {
        Value::Real(f) => Ok(*f),
        Value::Int(i) => Ok(i
            .to_f64()
            .ok_or_else(|| format!("{}: not a flonum: {}", name, i))?),
        Value::Rational(r) => Ok(r
            .to_f64()
            .ok_or_else(|| format!("{}: not a flonum: {}", name, write_to_string(v)))?),
        _ => Err(format!("{}: not a flonum: {}", name, write_to_string(v)).into()),
    }
}

fn fl(f: f64) -> Value {
    Value::Real(f)
}

fn fl_compare(name: &str, args: &[Value], op: &str) -> Result<Value, EvalError> {
    let mut vals = Vec::with_capacity(args.len());
    for a in args {
        vals.push(want_fl(name, a)?);
    }
    let ok = vals.windows(2).all(|w| match op {
        "=" => w[0] == w[1],
        "<" => w[0] < w[1],
        ">" => w[0] > w[1],
        "<=" => w[0] <= w[1],
        "unordered" => w[0].is_nan() || w[1].is_nan(),
        _ => w[0] >= w[1],
    });
    Ok(Value::Bool(ok))
}

fn fl_div0(x: f64, y: f64) -> (f64, f64) {
    if !x.is_finite() || !y.is_finite() || y == 0.0 {
        return (x / y, f64::NAN);
    }
    let q = (x / y).round_ties_even();
    (q, x - y * q)
}

fn flonum_dispatch(name: &str, args: &[Value]) -> Result<Value, EvalError> {
    match name {
        "flonum?" => Ok(Value::Bool(matches!(&args[0], Value::Real(_)))),
        "fixnum->flonum" => {
            let x = want_fx(name, &args[0])?;
            Ok(fl(x as f64))
        }
        "real->flonum" => {
            let f = match &args[0] {
                Value::Real(f) => *f,
                other => number::to_f64(other)?,
            };
            Ok(fl(f))
        }
        "fl=?" => fl_compare(name, args, "="),
        "fl<?" => fl_compare(name, args, "<"),
        "fl>?" => fl_compare(name, args, ">"),
        "fl<=?" => fl_compare(name, args, "<="),
        "fl>=?" => fl_compare(name, args, ">="),
        "flunordered?" => fl_compare(name, args, "unordered"),
        "flinteger?" => {
            let f = want_fl(name, &args[0])?;
            Ok(Value::Bool(f.is_finite() && f.fract() == 0.0))
        }
        "flzero?" => Ok(Value::Bool(want_fl(name, &args[0])? == 0.0)),
        "flpositive?" => Ok(Value::Bool(want_fl(name, &args[0])? > 0.0)),
        "flnegative?" => Ok(Value::Bool(want_fl(name, &args[0])? < 0.0)),
        "flodd?" | "fleven?" => {
            let f = want_fl(name, &args[0])?;
            if !f.is_finite() || f.fract() != 0.0 {
                return Err(format!("{}: not an integer", name).into());
            }
            let odd = (f % 2.0).abs() == 1.0;
            Ok(Value::Bool(if name == "flodd?" { odd } else { !odd }))
        }
        "flfinite?" => Ok(Value::Bool(want_fl(name, &args[0])?.is_finite())),
        "flinfinite?" => Ok(Value::Bool(want_fl(name, &args[0])?.is_infinite())),
        "flnan?" => Ok(Value::Bool(want_fl(name, &args[0])?.is_nan())),
        "flmax" | "flmin" => {
            let mut best = want_fl(name, &args[0])?;
            for a in &args[1..] {
                let v = want_fl(name, a)?;
                if (name == "flmax" && v > best) || (name == "flmin" && v < best) {
                    best = v;
                }
            }
            Ok(fl(best))
        }
        "fl+" => {
            let mut acc = 0.0;
            for a in args {
                acc += want_fl(name, a)?;
            }
            Ok(fl(acc))
        }
        "fl*" => {
            let mut acc = 1.0;
            for a in args {
                acc *= want_fl(name, a)?;
            }
            Ok(fl(acc))
        }
        "fl-" => {
            if args.is_empty() {
                return Err("fl-: needs arguments".into());
            }
            let first = want_fl(name, &args[0])?;
            if args.len() == 1 {
                return Ok(fl(-first));
            }
            let mut acc = first;
            for a in &args[1..] {
                acc -= want_fl(name, a)?;
            }
            Ok(fl(acc))
        }
        "fl/" => {
            if args.is_empty() {
                return Err("fl/: needs arguments".into());
            }
            let first = want_fl(name, &args[0])?;
            if args.len() == 1 {
                return Ok(fl(1.0 / first));
            }
            let mut acc = first;
            for a in &args[1..] {
                acc /= want_fl(name, a)?;
            }
            Ok(fl(acc))
        }
        "flabs" => Ok(fl(want_fl(name, &args[0])?.abs())),
        "fldiv" | "flmod" | "fldiv-and-mod" => {
            let x = want_fl(name, &args[0])?;
            let y = want_fl(name, &args[1])?;
            if y == 0.0 {
                return Err(format!("{}: division by zero", name).into());
            }
            let d = (x / y).floor();
            let m = x - y * d;
            match name {
                "fldiv" => Ok(fl(d)),
                "flmod" => Ok(fl(m)),
                _ => Ok(Value::Values(std::rc::Rc::new(vec![fl(d), fl(m)]))),
            }
        }
        "fldiv0" | "flmod0" | "fldiv0-and-mod0" => {
            let x = want_fl(name, &args[0])?;
            let y = want_fl(name, &args[1])?;
            if y == 0.0 {
                return Err(format!("{}: division by zero", name).into());
            }
            let (d, m) = fl_div0(x, y);
            match name {
                "fldiv0" => Ok(fl(d)),
                "flmod0" => Ok(fl(m)),
                _ => Ok(Value::Values(std::rc::Rc::new(vec![fl(d), fl(m)]))),
            }
        }
        "flnumerator" | "fldenominator" => {
            let f = want_fl(name, &args[0])?;
            if !f.is_finite() {
                return Ok(fl(if name == "flnumerator" { f } else { 1.0 }));
            }
            if f == 0.0 {
                // Preserve -0.0 for the numerator; denominator is 1.
                return Ok(fl(if name == "flnumerator" { f } else { 1.0 }));
            }
            let r = BigRational::from_float(f).ok_or_else(|| format!("{}: bad flonum", name))?;
            let v = if name == "flnumerator" {
                r.numer().to_f64()
            } else {
                r.denom().to_f64()
            };
            Ok(fl(v.unwrap_or(f64::INFINITY)))
        }
        "flfloor" => Ok(fl(want_fl(name, &args[0])?.floor())),
        "flceiling" => Ok(fl(want_fl(name, &args[0])?.ceil())),
        "fltruncate" => Ok(fl(want_fl(name, &args[0])?.trunc())),
        "flround" => Ok(fl(want_fl(name, &args[0])?.round_ties_even())),
        "flexp" => Ok(fl(want_fl(name, &args[0])?.exp())),
        "fllog" => Ok(fl(want_fl(name, &args[0])?.ln())),
        "flsin" => Ok(fl(want_fl(name, &args[0])?.sin())),
        "flcos" => Ok(fl(want_fl(name, &args[0])?.cos())),
        "fltan" => Ok(fl(want_fl(name, &args[0])?.tan())),
        "flasin" => Ok(fl(want_fl(name, &args[0])?.asin())),
        "flacos" => Ok(fl(want_fl(name, &args[0])?.acos())),
        "flatan" => {
            if args.len() == 2 {
                let y = want_fl(name, &args[0])?;
                let x = want_fl(name, &args[1])?;
                Ok(fl(y.atan2(x)))
            } else {
                Ok(fl(want_fl(name, &args[0])?.atan()))
            }
        }
        "flsqrt" => Ok(fl(want_fl(name, &args[0])?.sqrt())),
        "flexpt" => {
            let x = want_fl(name, &args[0])?;
            let y = want_fl(name, &args[1])?;
            Ok(fl(x.powf(y)))
        }
        _ => Err(format!("unbound variable: {}", name).into()),
    }
}
