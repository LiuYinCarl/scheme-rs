//! Primitive dispatch group: numbers.

use std::rc::Rc;

use super::dispatch_equivalence;
use crate::builtins::{arity, arity_range, boolv, make_string, ret, want_radix, want_str};
use crate::error::EvalError;
use crate::eval::{Machine, State};
use crate::number;
use crate::value::Value;

pub(super) fn dispatch_numbers(
    m: &mut Machine,
    name: &str,
    args: Vec<Value>,
) -> Result<State, EvalError> {
    match name {
        // ---- numbers
        "+" => ret(number::add(&args)?),
        "-" => ret(number::sub(&args)?),
        "*" => ret(number::mul(&args)?),
        "/" => ret(number::div(&args)?),
        "=" | "<" | ">" | "<=" | ">=" => ret(number::compare(name, &args)?),
        "quotient" => {
            arity(name, &args, 2)?;
            ret(number::quotient(&args)?)
        }
        "remainder" => {
            arity(name, &args, 2)?;
            ret(number::remainder(&args)?)
        }
        "modulo" => {
            arity(name, &args, 2)?;
            ret(number::modulo(&args)?)
        }
        "gcd" => ret(number::gcd(&args)?),
        "lcm" => ret(number::lcm(&args)?),
        "numerator" => {
            arity(name, &args, 1)?;
            ret(number::numerator(&args[0])?)
        }
        "denominator" => {
            arity(name, &args, 1)?;
            ret(number::denominator(&args[0])?)
        }
        "floor" => {
            arity(name, &args, 1)?;
            ret(number::floor_op(&args[0])?)
        }
        "ceiling" => {
            arity(name, &args, 1)?;
            ret(number::ceiling_op(&args[0])?)
        }
        "truncate" => {
            arity(name, &args, 1)?;
            ret(number::truncate_op(&args[0])?)
        }
        "round" => {
            arity(name, &args, 1)?;
            ret(number::round_op(&args[0])?)
        }
        "rationalize" => {
            arity(name, &args, 2)?;
            ret(number::rationalize(&args[0], &args[1])?)
        }
        "expt" => {
            arity(name, &args, 2)?;
            ret(number::expt(&args)?)
        }
        "sqrt" => {
            arity(name, &args, 1)?;
            ret(number::sqrt_op(&args[0])?)
        }
        "abs" => {
            arity(name, &args, 1)?;
            ret(number::abs_op(&args[0])?)
        }
        "max" => ret(number::max_min(true, &args)?),
        "min" => ret(number::max_min(false, &args)?),
        "exp" => {
            arity(name, &args, 1)?;
            ret(number::exp_op(&args[0])?)
        }
        "log" => {
            arity(name, &args, 1)?;
            ret(number::log_op(&args[0])?)
        }
        "sin" | "cos" | "tan" | "asin" | "acos" => {
            arity(name, &args, 1)?;
            let x = number::to_f64(&args[0])?;
            let f = match name {
                "sin" => x.sin(),
                "cos" => x.cos(),
                "tan" => x.tan(),
                "asin" => x.asin(),
                _ => x.acos(),
            };
            ret(Value::Real(f))
        }
        "make-rectangular" => {
            arity(name, &args, 2)?;
            ret(number::make_rectangular(&args[0], &args[1])?)
        }
        "make-polar" => {
            arity(name, &args, 2)?;
            ret(number::make_polar(&args[0], &args[1])?)
        }
        "real-part" => {
            arity(name, &args, 1)?;
            ret(number::real_part(&args[0])?)
        }
        "imag-part" => {
            arity(name, &args, 1)?;
            ret(number::imag_part(&args[0])?)
        }
        "magnitude" => {
            arity(name, &args, 1)?;
            ret(number::magnitude(&args[0])?)
        }
        "angle" => {
            arity(name, &args, 1)?;
            ret(number::angle(&args[0])?)
        }
        "div" => {
            arity(name, &args, 2)?;
            ret(number::div_op(&args)?)
        }
        "mod" => {
            arity(name, &args, 2)?;
            ret(number::mod_op(&args)?)
        }
        "div0" => {
            arity(name, &args, 2)?;
            ret(number::div0_mod0(&args, "div0")?.0)
        }
        "mod0" => {
            arity(name, &args, 2)?;
            ret(number::div0_mod0(&args, "mod0")?.1)
        }
        "div-and-mod" => {
            arity(name, &args, 2)?;
            let (d, m) = (number::div_op(&args)?, number::mod_op(&args)?);
            ret(Value::Values(Rc::new(vec![d, m])))
        }
        "div0-and-mod0" => {
            arity(name, &args, 2)?;
            let (d, m) = number::div0_mod0(&args, "div0-and-mod0")?;
            ret(Value::Values(Rc::new(vec![d, m])))
        }
        "exact-integer-sqrt" => {
            arity(name, &args, 1)?;
            let (s, r) = number::exact_integer_sqrt(&args[0])?;
            ret(Value::Values(Rc::new(vec![s, r])))
        }
        "exact" => {
            arity(name, &args, 1)?;
            ret(number::inexact_to_exact(&args[0])?)
        }
        "inexact" => {
            arity(name, &args, 1)?;
            ret(number::exact_to_inexact(&args[0])?)
        }
        "atan" => {
            arity_range(name, &args, 1, 2)?;
            if args.len() == 2 {
                let y = number::to_f64(&args[0])?;
                let x = number::to_f64(&args[1])?;
                ret(Value::Real(y.atan2(x)))
            } else {
                let x = number::to_f64(&args[0])?;
                ret(Value::Real(x.atan()))
            }
        }
        "exact->inexact" => {
            arity(name, &args, 1)?;
            ret(number::exact_to_inexact(&args[0])?)
        }
        "inexact->exact" => {
            arity(name, &args, 1)?;
            ret(number::inexact_to_exact(&args[0])?)
        }
        "number->string" => {
            arity_range(name, &args, 1, 2)?;
            let radix = if args.len() == 2 {
                want_radix(name, &args[1])?
            } else {
                10
            };
            ret(make_string(number::number_to_string(&args[0], radix)?))
        }
        "string->number" => {
            arity_range(name, &args, 1, 2)?;
            let s = want_str(name, &args[0])?;
            let radix = if args.len() == 2 {
                want_radix(name, &args[1])?
            } else {
                10
            };
            let v = number::parse_number_radix(&s.borrow(), radix);
            ret(match v {
                Some(v) => v,
                None => Value::Bool(false),
            })
        }
        "zero?" | "positive?" | "negative?" | "odd?" | "even?" | "exact?" | "inexact?"
        | "number?" | "complex?" | "real?" | "rational?" | "integer?" | "real-valued?"
        | "rational-valued?" | "integer-valued?" | "finite?" | "infinite?" | "nan?" => {
            arity(name, &args, 1)?;
            let v = &args[0];
            let b = match name {
                "number?" | "complex?" => number::is_number(v),
                "real?" => number::is_real(v),
                "rational?" => number::is_rational(v),
                "integer?" => number::is_integer(v),
                "real-valued?" => number::is_real_valued(v),
                "rational-valued?" => number::is_rational_valued(v),
                "integer-valued?" => number::is_integer_valued(v),
                "finite?" => number::finite_p(v),
                "infinite?" => number::infinite_p(v),
                "nan?" => number::nan_p(v),
                "exact?" => number::is_exact(v),
                "inexact?" => number::is_inexact(v),
                "zero?" => {
                    number::want_num(name, v)?;
                    number::compare("=", &[v.clone(), Value::Int(num_bigint::BigInt::from(0))])?
                        .is_truthy()
                }
                "positive?" => {
                    number::want_num(name, v)?;
                    number::compare(">", &[v.clone(), Value::Int(num_bigint::BigInt::from(0))])?
                        .is_truthy()
                }
                "negative?" => {
                    number::want_num(name, v)?;
                    number::compare("<", &[v.clone(), Value::Int(num_bigint::BigInt::from(0))])?
                        .is_truthy()
                }
                "odd?" => {
                    let (i, _) = number::want_integer(name, v)?;
                    i % 2 != num_bigint::BigInt::from(0)
                }
                "even?" => {
                    let (i, _) = number::want_integer(name, v)?;
                    i % 2 == num_bigint::BigInt::from(0)
                }
                _ => unreachable!(),
            };
            ret(boolv(b))
        }

        _ => dispatch_equivalence(m, name, args),
    }
}
