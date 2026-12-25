//! Bytevector and UTF conversion builtins (R6RS 11.9).
//!
//! Extracted from `builtins.rs`; dispatch and argument helpers live in the
//! parent module.

use crate::error::EvalError;
use std::cell::RefCell;
use std::rc::Rc;

use num_bigint::BigInt;
use num_traits::{Signed, ToPrimitive};

use super::{arity, arity_range, make_string, want_str, want_usize};
use crate::number;
use crate::printer::write_to_string;
use crate::value::{intern, list_from_vec, proper_list, sym_str, Value};

pub(super) fn is_primitive(name: &str) -> bool {
    is_bytevector_primitive(name)
}

fn is_bytevector_primitive(name: &str) -> bool {
    matches!(
        name,
        "native-endianness"
            | "make-bytevector"
            | "bytevector"
            | "u8-list->bytevector"
            | "uint-list->bytevector"
            | "sint-list->bytevector"
    ) || name.starts_with("bytevector")
        || matches!(
            name,
            "string->utf8"
                | "utf8->string"
                | "string->utf16"
                | "utf16->string"
                | "string->utf32"
                | "utf32->string"
        )
}

// ---------------------------------------------------------------------------
// Bytevectors (R6RS 11.9)

pub(super) fn want_bytevector(name: &str, v: &Value) -> Result<Rc<RefCell<Vec<u8>>>, EvalError> {
    match v {
        Value::Bytevector(b) => Ok(b.clone()),
        _ => Err(format!("{}: not a bytevector: {}", name, write_to_string(v)).into()),
    }
}

pub(super) fn want_octet(name: &str, v: &Value) -> Result<u8, EvalError> {
    match v {
        Value::Int(i) => Ok(i
            .to_u8()
            .ok_or_else(|| format!("{}: not an octet: {}", name, write_to_string(v)))?),
        _ => Err(format!("{}: not an octet: {}", name, write_to_string(v)).into()),
    }
}

/// `make-bytevector`'s fill is an octet written in either sign convention:
/// R6RS 11.9 allows [-128, 255].
fn want_fill_octet(name: &str, v: &Value) -> Result<u8, EvalError> {
    match v {
        Value::Int(i) => match i.to_i16() {
            Some(n) if (-128..=255).contains(&n) => Ok((n & 0xff) as u8),
            _ => Err(format!("{}: fill not in [-128, 255]: {}", name, write_to_string(v)).into()),
        },
        _ => Err(format!("{}: not an octet: {}", name, write_to_string(v)).into()),
    }
}

fn want_exact_int(name: &str, v: &Value) -> Result<BigInt, EvalError> {
    match v {
        Value::Int(i) => Ok(i.clone()),
        _ => Err(format!("{}: not an exact integer: {}", name, write_to_string(v)).into()),
    }
}

/// `true` means little-endian. R6RS endianness objects are represented as the
/// symbols `little` / `big` (the `(endianness ...)` form yields them).
fn want_endianness(name: &str, v: &Value) -> Result<bool, EvalError> {
    match v {
        Value::Symbol(s) => match sym_str(*s).as_str() {
            "little" => Ok(true),
            "big" => Ok(false),
            other => Err(format!("{}: unknown endianness: {}", name, other).into()),
        },
        _ => Err(format!("{}: not an endianness: {}", name, write_to_string(v)).into()),
    }
}

fn want_size(name: &str, v: &Value) -> Result<usize, EvalError> {
    let n = want_usize(name, v)?;
    if n == 0 {
        return Err(format!("{}: size must be positive", name).into());
    }
    Ok(n)
}

fn want_range(name: &str, bv: &[u8], k: usize, size: usize) -> Result<(), EvalError> {
    if k.checked_add(size).map(|e| e <= bv.len()).unwrap_or(false) {
        Ok(())
    } else {
        Err(format!(
            "{}: range [{}, {}) out of bounds for bytevector of length {}",
            name,
            k,
            k.saturating_add(size),
            bv.len()
        )
        .into())
    }
}

fn bv_uint(bytes: &[u8], little: bool) -> BigInt {
    let mut n = BigInt::from(0u32);
    if little {
        for &b in bytes.iter().rev() {
            n = n * BigInt::from(256u32) + BigInt::from(b);
        }
    } else {
        for &b in bytes {
            n = n * BigInt::from(256u32) + BigInt::from(b);
        }
    }
    n
}

fn bv_sint(bytes: &[u8], little: bool) -> BigInt {
    let n = bv_uint(bytes, little);
    let bits = 8 * bytes.len();
    let half = BigInt::from(1u32) << (bits - 1);
    if n >= half {
        n - (BigInt::from(1u32) << bits)
    } else {
        n
    }
}

fn uint_to_bv(name: &str, n: &BigInt, size: usize, little: bool) -> Result<Vec<u8>, EvalError> {
    if n.is_negative() {
        return Err(format!("{}: negative value: {}", name, n).into());
    }
    if n.bits() > (size as u64) * 8 {
        return Err(format!("{}: value {} does not fit in {} byte(s)", name, n, size).into());
    }
    let mut out = vec![0u8; size];
    let mut x = n.clone();
    let mask = BigInt::from(0xffu32);
    for i in 0..size {
        let byte = (&x & &mask).to_u8().unwrap_or(0);
        out[if little { i } else { size - 1 - i }] = byte;
        x >>= 8;
    }
    Ok(out)
}

fn sint_to_bv(name: &str, n: &BigInt, size: usize, little: bool) -> Result<Vec<u8>, EvalError> {
    let bits = (size as u64) * 8;
    let half = BigInt::from(1u32) << (bits - 1);
    let min = -&half;
    let max = &half - BigInt::from(1u32);
    if n < &min || n > &max {
        return Err(format!(
            "{}: value {} does not fit in {} signed byte(s)",
            name, n, size
        )
        .into());
    }
    let unsigned = if n.is_negative() {
        n + (BigInt::from(1u32) << bits)
    } else {
        n.clone()
    };
    uint_to_bv(name, &unsigned, size, little)
}

fn fixed_ref(
    name: &str,
    args: &[Value],
    size: usize,
    signed: bool,
    native: bool,
) -> Result<Value, EvalError> {
    let (k, little) = if native {
        arity(name, args, 2)?;
        (want_usize(name, &args[1])?, cfg!(target_endian = "little"))
    } else {
        arity(name, args, 3)?;
        (
            want_usize(name, &args[1])?,
            want_endianness(name, &args[2])?,
        )
    };
    let b = want_bytevector(name, &args[0])?;
    let bv = b.borrow();
    want_range(name, &bv, k, size)?;
    let chunk = &bv[k..k + size];
    Ok(Value::Int(if signed {
        bv_sint(chunk, little)
    } else {
        bv_uint(chunk, little)
    }))
}

fn fixed_set(
    name: &str,
    args: &[Value],
    size: usize,
    signed: bool,
    native: bool,
) -> Result<Value, EvalError> {
    let (k, n_arg, little) = if native {
        arity(name, args, 3)?;
        (
            want_usize(name, &args[1])?,
            &args[2],
            cfg!(target_endian = "little"),
        )
    } else {
        arity(name, args, 4)?;
        (
            want_usize(name, &args[1])?,
            &args[2],
            want_endianness(name, &args[3])?,
        )
    };
    let n = want_exact_int(name, n_arg)?;
    let bytes = if signed {
        sint_to_bv(name, &n, size, little)?
    } else {
        uint_to_bv(name, &n, size, little)?
    };
    let b = want_bytevector(name, &args[0])?;
    {
        let mut bv = b.borrow_mut();
        want_range(name, &bv, k, size)?;
        bv[k..k + size].copy_from_slice(&bytes);
    }
    Ok(Value::Unspecified)
}

/// IEEE-754 single/double reference (`native` picks the host byte order).
fn ieee_ref(name: &str, args: &[Value], size: usize, native: bool) -> Result<Value, EvalError> {
    let (k, little) = if native {
        arity(name, args, 2)?;
        (want_usize(name, &args[1])?, cfg!(target_endian = "little"))
    } else {
        arity(name, args, 3)?;
        (
            want_usize(name, &args[1])?,
            want_endianness(name, &args[2])?,
        )
    };
    let b = want_bytevector(name, &args[0])?;
    let bv = b.borrow();
    want_range(name, &bv, k, size)?;
    let chunk = &bv[k..k + size];
    let x = if size == 4 {
        let mut a = [0u8; 4];
        a.copy_from_slice(chunk);
        (if little {
            f32::from_le_bytes(a)
        } else {
            f32::from_be_bytes(a)
        }) as f64
    } else {
        let mut a = [0u8; 8];
        a.copy_from_slice(chunk);
        if little {
            f64::from_le_bytes(a)
        } else {
            f64::from_be_bytes(a)
        }
    };
    Ok(Value::Real(x))
}

fn ieee_set(name: &str, args: &[Value], size: usize, native: bool) -> Result<Value, EvalError> {
    let (k, x, little) = if native {
        arity(name, args, 3)?;
        (
            want_usize(name, &args[1])?,
            &args[2],
            cfg!(target_endian = "little"),
        )
    } else {
        arity(name, args, 4)?;
        (
            want_usize(name, &args[1])?,
            &args[2],
            want_endianness(name, &args[3])?,
        )
    };
    let v = number::to_f64(x)?;
    let bytes: Vec<u8> = if size == 4 {
        let f = v as f32;
        if little {
            f.to_le_bytes().to_vec()
        } else {
            f.to_be_bytes().to_vec()
        }
    } else if little {
        v.to_le_bytes().to_vec()
    } else {
        v.to_be_bytes().to_vec()
    };
    let b = want_bytevector(name, &args[0])?;
    {
        let mut bv = b.borrow_mut();
        want_range(name, &bv, k, size)?;
        bv[k..k + size].copy_from_slice(&bytes);
    }
    Ok(Value::Unspecified)
}

pub(super) fn dispatch(name: &str, args: &[Value]) -> Result<Value, EvalError> {
    match name {
        "native-endianness" => {
            arity(name, args, 0)?;
            Ok(Value::Symbol(intern(if cfg!(target_endian = "little") {
                "little"
            } else {
                "big"
            })))
        }
        "bytevector?" => {
            arity(name, args, 1)?;
            Ok(Value::Bool(matches!(&args[0], Value::Bytevector(_))))
        }
        "make-bytevector" => {
            arity_range(name, args, 1, 2)?;
            let k = want_usize(name, &args[0])?;
            let fill = if args.len() == 2 {
                want_fill_octet(name, &args[1])?
            } else {
                0
            };
            Ok(Value::Bytevector(Rc::new(RefCell::new(vec![fill; k]))))
        }
        "bytevector" => {
            let mut v = Vec::with_capacity(args.len());
            for a in args {
                v.push(want_octet(name, a)?);
            }
            Ok(Value::Bytevector(Rc::new(RefCell::new(v))))
        }
        "bytevector-length" => {
            arity(name, args, 1)?;
            let b = want_bytevector(name, &args[0])?;
            let len = b.borrow().len();
            Ok(Value::Int(BigInt::from(len)))
        }
        "bytevector=?" => {
            arity(name, args, 2)?;
            let a = want_bytevector(name, &args[0])?;
            let b = want_bytevector(name, &args[1])?;
            let equal = {
                let av = a.borrow();
                let bv = b.borrow();
                *av == *bv
            };
            Ok(Value::Bool(equal))
        }
        "bytevector-fill!" => {
            arity_range(name, args, 2, 4)?;
            let b = want_bytevector(name, &args[0])?;
            let fill = want_octet(name, &args[1])?;
            let len = b.borrow().len();
            let start = if args.len() >= 3 {
                want_usize(name, &args[2])?
            } else {
                0
            };
            let end = if args.len() >= 4 {
                want_usize(name, &args[3])?
            } else {
                len
            };
            if start > end || end > len {
                return Err(format!("{}: bad range [{}, {})", name, start, end).into());
            }
            b.borrow_mut()[start..end].fill(fill);
            Ok(Value::Unspecified)
        }
        "bytevector-copy!" => {
            arity(name, args, 5)?;
            let src = want_bytevector(name, &args[0])?;
            let sstart = want_usize(name, &args[1])?;
            let tgt = want_bytevector(name, &args[2])?;
            let tstart = want_usize(name, &args[3])?;
            let count = want_usize(name, &args[4])?;
            {
                let sv = src.borrow();
                want_range(name, &sv, sstart, count)?;
            }
            {
                let tv = tgt.borrow();
                want_range(name, &tv, tstart, count)?;
            }
            // A snapshot handles overlapping ranges and the src == tgt case.
            let tmp: Vec<u8> = {
                let sv = src.borrow();
                sv[sstart..sstart + count].to_vec()
            };
            tgt.borrow_mut()[tstart..tstart + count].copy_from_slice(&tmp);
            Ok(Value::Unspecified)
        }
        "bytevector-copy" => {
            arity_range(name, args, 1, 3)?;
            let b = want_bytevector(name, &args[0])?;
            let len = b.borrow().len();
            let start = if args.len() >= 2 {
                want_usize(name, &args[1])?
            } else {
                0
            };
            let end = if args.len() >= 3 {
                want_usize(name, &args[2])?
            } else {
                len
            };
            if start > end || end > len {
                return Err(format!("{}: bad range [{}, {})", name, start, end).into());
            }
            let out = b.borrow()[start..end].to_vec();
            Ok(Value::Bytevector(Rc::new(RefCell::new(out))))
        }
        "bytevector-u8-ref" => {
            arity(name, args, 2)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let bv = b.borrow();
            want_range(name, &bv, k, 1)?;
            Ok(Value::Int(BigInt::from(bv[k])))
        }
        "bytevector-s8-ref" => {
            arity(name, args, 2)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let bv = b.borrow();
            want_range(name, &bv, k, 1)?;
            Ok(Value::Int(BigInt::from(bv[k] as i8)))
        }
        "bytevector-u8-set!" => {
            arity(name, args, 3)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let v = want_octet(name, &args[2])?;
            {
                let mut bv = b.borrow_mut();
                want_range(name, &bv, k, 1)?;
                bv[k] = v;
            }
            Ok(Value::Unspecified)
        }
        "bytevector-s8-set!" => {
            arity(name, args, 3)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let v = want_exact_int(name, &args[2])?;
            let v = v
                .to_i8()
                .ok_or_else(|| format!("{}: not a signed octet: {}", name, v))?;
            {
                let mut bv = b.borrow_mut();
                want_range(name, &bv, k, 1)?;
                bv[k] = v as u8;
            }
            Ok(Value::Unspecified)
        }
        "bytevector-uint-ref" => {
            arity(name, args, 4)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let little = want_endianness(name, &args[2])?;
            let size = want_size(name, &args[3])?;
            let bv = b.borrow();
            want_range(name, &bv, k, size)?;
            Ok(Value::Int(bv_uint(&bv[k..k + size], little)))
        }
        "bytevector-sint-ref" => {
            arity(name, args, 4)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let little = want_endianness(name, &args[2])?;
            let size = want_size(name, &args[3])?;
            let bv = b.borrow();
            want_range(name, &bv, k, size)?;
            Ok(Value::Int(bv_sint(&bv[k..k + size], little)))
        }
        "bytevector-uint-set!" => {
            arity(name, args, 5)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let n = want_exact_int(name, &args[2])?;
            let little = want_endianness(name, &args[3])?;
            let size = want_size(name, &args[4])?;
            let bytes = uint_to_bv(name, &n, size, little)?;
            {
                let mut bv = b.borrow_mut();
                want_range(name, &bv, k, size)?;
                bv[k..k + size].copy_from_slice(&bytes);
            }
            Ok(Value::Unspecified)
        }
        "bytevector-sint-set!" => {
            arity(name, args, 5)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let n = want_exact_int(name, &args[2])?;
            let little = want_endianness(name, &args[3])?;
            let size = want_size(name, &args[4])?;
            let bytes = sint_to_bv(name, &n, size, little)?;
            {
                let mut bv = b.borrow_mut();
                want_range(name, &bv, k, size)?;
                bv[k..k + size].copy_from_slice(&bytes);
            }
            Ok(Value::Unspecified)
        }
        "bytevector->u8-list" => {
            arity(name, args, 1)?;
            let b = want_bytevector(name, &args[0])?;
            let items: Vec<Value> = b
                .borrow()
                .iter()
                .map(|&x| Value::Int(BigInt::from(x)))
                .collect();
            Ok(list_from_vec(items))
        }
        "u8-list->bytevector" => {
            arity(name, args, 1)?;
            let items =
                proper_list(&args[0]).ok_or_else(|| format!("{}: not a proper list", name))?;
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(want_octet(name, &it)?);
            }
            Ok(Value::Bytevector(Rc::new(RefCell::new(out))))
        }
        "bytevector->uint-list" | "bytevector->sint-list" => {
            arity(name, args, 3)?;
            let signed = name == "bytevector->sint-list";
            let b = want_bytevector(name, &args[0])?;
            let little = want_endianness(name, &args[1])?;
            let size = want_size(name, &args[2])?;
            let bv = b.borrow();
            if bv.len() % size != 0 {
                return Err(format!(
                    "{}: bytevector length {} is not a multiple of {}",
                    name,
                    bv.len(),
                    size
                )
                .into());
            }
            let items: Vec<Value> = bv
                .chunks(size)
                .map(|c| {
                    Value::Int(if signed {
                        bv_sint(c, little)
                    } else {
                        bv_uint(c, little)
                    })
                })
                .collect();
            Ok(list_from_vec(items))
        }
        "uint-list->bytevector" | "sint-list->bytevector" => {
            arity(name, args, 3)?;
            let items =
                proper_list(&args[0]).ok_or_else(|| format!("{}: not a proper list", name))?;
            let little = want_endianness(name, &args[1])?;
            let size = want_size(name, &args[2])?;
            let signed = name == "sint-list->bytevector";
            let mut out = Vec::with_capacity(items.len() * size);
            for it in items {
                let n = want_exact_int(name, &it)?;
                let bytes = if signed {
                    sint_to_bv(name, &n, size, little)?
                } else {
                    uint_to_bv(name, &n, size, little)?
                };
                out.extend_from_slice(&bytes);
            }
            Ok(Value::Bytevector(Rc::new(RefCell::new(out))))
        }
        "bytevector-u16-ref" => fixed_ref(name, args, 2, false, false),
        "bytevector-s16-ref" => fixed_ref(name, args, 2, true, false),
        "bytevector-u16-set!" => fixed_set(name, args, 2, false, false),
        "bytevector-s16-set!" => fixed_set(name, args, 2, true, false),
        "bytevector-u16-native-ref" => fixed_ref(name, args, 2, false, true),
        "bytevector-s16-native-ref" => fixed_ref(name, args, 2, true, true),
        "bytevector-u16-native-set!" => fixed_set(name, args, 2, false, true),
        "bytevector-s16-native-set!" => fixed_set(name, args, 2, true, true),
        "bytevector-u32-ref" => fixed_ref(name, args, 4, false, false),
        "bytevector-s32-ref" => fixed_ref(name, args, 4, true, false),
        "bytevector-u32-set!" => fixed_set(name, args, 4, false, false),
        "bytevector-s32-set!" => fixed_set(name, args, 4, true, false),
        "bytevector-u32-native-ref" => fixed_ref(name, args, 4, false, true),
        "bytevector-s32-native-ref" => fixed_ref(name, args, 4, true, true),
        "bytevector-u32-native-set!" => fixed_set(name, args, 4, false, true),
        "bytevector-s32-native-set!" => fixed_set(name, args, 4, true, true),
        "bytevector-u64-ref" => fixed_ref(name, args, 8, false, false),
        "bytevector-s64-ref" => fixed_ref(name, args, 8, true, false),
        "bytevector-u64-set!" => fixed_set(name, args, 8, false, false),
        "bytevector-s64-set!" => fixed_set(name, args, 8, true, false),
        "bytevector-u64-native-ref" => fixed_ref(name, args, 8, false, true),
        "bytevector-s64-native-ref" => fixed_ref(name, args, 8, true, true),
        "bytevector-u64-native-set!" => fixed_set(name, args, 8, false, true),
        "bytevector-s64-native-set!" => fixed_set(name, args, 8, true, true),
        "bytevector-ieee-single-ref" => ieee_ref(name, args, 4, false),
        "bytevector-ieee-single-native-ref" => ieee_ref(name, args, 4, true),
        "bytevector-ieee-double-ref" => ieee_ref(name, args, 8, false),
        "bytevector-ieee-double-native-ref" => ieee_ref(name, args, 8, true),
        "bytevector-ieee-single-set!" => ieee_set(name, args, 4, false),
        "bytevector-ieee-single-native-set!" => ieee_set(name, args, 4, true),
        "bytevector-ieee-double-set!" => ieee_set(name, args, 8, false),
        "bytevector-ieee-double-native-set!" => ieee_set(name, args, 8, true),
        "string->utf8" => {
            arity(name, args, 1)?;
            let s = want_str(name, &args[0])?.borrow().clone();
            Ok(Value::Bytevector(Rc::new(RefCell::new(s.into_bytes()))))
        }
        "utf8->string" => {
            arity(name, args, 1)?;
            let b = want_bytevector(name, &args[0])?;
            let bv = b.borrow();
            Ok(make_string(String::from_utf8_lossy(&bv).into_owned()))
        }
        "string->utf16" | "string->utf32" => {
            arity_range(name, args, 1, 2)?;
            let s = want_str(name, &args[0])?.borrow().clone();
            let little = if args.len() == 2 {
                want_endianness(name, &args[1])?
            } else {
                false
            };
            let mut out = Vec::new();
            if name == "string->utf16" {
                for u in s.encode_utf16() {
                    out.extend_from_slice(&if little {
                        u.to_le_bytes()
                    } else {
                        u.to_be_bytes()
                    });
                }
            } else {
                for c in s.chars() {
                    let u = c as u32;
                    out.extend_from_slice(&if little {
                        u.to_le_bytes()
                    } else {
                        u.to_be_bytes()
                    });
                }
            }
            Ok(Value::Bytevector(Rc::new(RefCell::new(out))))
        }
        "utf16->string" => {
            arity_range(name, args, 2, 3)?;
            let b = want_bytevector(name, &args[0])?;
            let bv = b.borrow().clone();
            let mut little = want_endianness(name, &args[1])?;
            let mandatory = args.len() == 3 && !matches!(&args[2], Value::Bool(false));
            // Optional BOM decides the byte order when it is not mandatory.
            let mut start = 0;
            if !mandatory && bv.len() >= 2 {
                if bv[0] == 0xFE && bv[1] == 0xFF {
                    little = false;
                    start = 2;
                } else if bv[0] == 0xFF && bv[1] == 0xFE {
                    little = true;
                    start = 2;
                }
            }
            if (bv.len() - start) % 2 != 0 {
                return Err(format!("{}: odd byte count", name).into());
            }
            let units: Vec<u16> = bv[start..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| {
                    if little {
                        u16::from_le_bytes([c[0], c[1]])
                    } else {
                        u16::from_be_bytes([c[0], c[1]])
                    }
                })
                .collect();
            Ok(make_string(String::from_utf16_lossy(&units)))
        }
        "utf32->string" => {
            arity_range(name, args, 2, 3)?;
            let b = want_bytevector(name, &args[0])?;
            let bv = b.borrow().clone();
            let mut little = want_endianness(name, &args[1])?;
            let mandatory = args.len() == 3 && !matches!(&args[2], Value::Bool(false));
            let mut start = 0;
            if !mandatory && bv.len() >= 4 {
                if bv[0] == 0x00 && bv[1] == 0x00 && bv[2] == 0xFE && bv[3] == 0xFF {
                    little = false;
                    start = 4;
                } else if bv[0] == 0xFF && bv[1] == 0xFE && bv[2] == 0x00 && bv[3] == 0x00 {
                    little = true;
                    start = 4;
                }
            }
            if (bv.len() - start) % 4 != 0 {
                return Err(format!("{}: byte count not a multiple of 4", name).into());
            }
            let mut s = String::new();
            for c in bv[start..].as_chunks::<4>().0 {
                let u = if little {
                    u32::from_le_bytes([c[0], c[1], c[2], c[3]])
                } else {
                    u32::from_be_bytes([c[0], c[1], c[2], c[3]])
                };
                s.push(char::from_u32(u).unwrap_or('\u{FFFD}'));
            }
            Ok(make_string(s))
        }
        _ => Err(format!("unbound variable: {}", name).into()),
    }
}
