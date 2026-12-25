//! R6RS arithmetic libraries: fixnums, flonums, bitwise.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::printer::write_to_string;

fn ev(src: &str) -> String {
    let env = standard_env_with(Dialect::R6rs);
    match eval_str(src, &env) {
        Ok(v) => write_to_string(&v),
        Err(e) => panic!("eval failed for {:?}: {}", src, e),
    }
}

fn ev_err(src: &str) -> String {
    let env = standard_env_with(Dialect::R6rs);
    match eval_str(src, &env) {
        Err(e) => e.to_string(),
        Ok(v) => panic!(
            "expected an error for {:?}, got {}",
            src,
            write_to_string(&v)
        ),
    }
}

#[test]
fn bitwise_operations() {
    assert_eq!(ev("(bitwise-not 0)"), "-1");
    assert_eq!(ev("(bitwise-and #b1100 #b1010)"), "8");
    assert_eq!(ev("(bitwise-and)"), "-1");
    assert_eq!(ev("(bitwise-ior 1 2 4)"), "7");
    assert_eq!(ev("(bitwise-xor 5 3)"), "6");
    assert_eq!(ev("(bitwise-if #b1100 #b1010 #b0101)"), "9");
    assert_eq!(ev("(bitwise-first-bit-set 0)"), "-1");
    assert_eq!(ev("(bitwise-first-bit-set 1)"), "0");
    assert_eq!(ev("(bitwise-first-bit-set -4)"), "2");
    assert_eq!(ev("(bitwise-bit-count #b1011)"), "3");
    assert_eq!(ev("(bitwise-length #b1011)"), "4");
    assert_eq!(ev("(bitwise-bit-set? #b1000 3)"), "#t");
    assert_eq!(ev("(bitwise-bit-set? #b1000 2)"), "#f");
    assert_eq!(ev("(bitwise-copy-bit 0 3 1)"), "8");
    assert_eq!(ev("(bitwise-bit-field #b110110 2 5)"), "5");
    assert_eq!(ev("(bitwise-copy-bit-field #b0000 0 2 #b11)"), "3");
    assert_eq!(ev("(bitwise-arithmetic-shift 1 10)"), "1024");
    assert_eq!(ev("(bitwise-arithmetic-shift -5 -1)"), "-3");
    assert_eq!(ev("(bitwise-arithmetic-shift-left 3 2)"), "12");
    assert_eq!(ev("(bitwise-arithmetic-shift-right 12 2)"), "3");
    assert_eq!(ev("(bitwise-reverse-bit-field #b1010010 1 4)"), "88");
    assert_eq!(ev("(bitwise-rotate-bit-field #b1010 0 4 1)"), "5");
}

#[test]
fn fixnum_basics_and_overflow() {
    assert_eq!(ev("(fixnum? 5)"), "#t");
    assert_eq!(ev("(fixnum? (expt 2 100))"), "#f");
    assert_eq!(ev("(fixnum-width)"), "64");
    assert_eq!(ev("(least-fixnum)"), "-9223372036854775808");
    assert_eq!(ev("(greatest-fixnum)"), "9223372036854775807");
    assert_eq!(ev("(fx+ 1 2 3)"), "6");
    assert_eq!(ev("(fx* 2 3 4)"), "24");
    assert_eq!(ev("(fx- 10 3 2)"), "5");
    assert_eq!(ev("(fxmax 3 9 2)"), "9");
    assert_eq!(ev("(fxmin 3 9 2)"), "2");
    assert_eq!(ev("(fx<? 1 2 3)"), "#t");
    assert_eq!(ev("(fxzero? 0)"), "#t");
    assert_eq!(ev("(fxodd? 3)"), "#t");
    assert!(ev_err("(fx+ (greatest-fixnum) 1)").contains("fixnum overflow"));
    assert!(ev_err("(fx* (greatest-fixnum) 2)").contains("fixnum overflow"));
}

#[test]
fn fixnum_division_and_carries() {
    assert_eq!(ev("(fxdiv 123 10)"), "12");
    assert_eq!(ev("(fxmod -123 10)"), "7");
    assert_eq!(ev("(fxdiv0 -123 10)"), "-12");
    assert_eq!(ev("(fxmod0 -123 10)"), "-3");
    assert_eq!(
        ev("(call-with-values (lambda () (fxdiv-and-mod 123 10)) list)"),
        "(12 3)"
    );
    // (greatest-fixnum) + 1 = least-fixnum + 1 * 2^64
    assert_eq!(
        ev("(call-with-values (lambda () (fx+/carry (greatest-fixnum) 1)) list)"),
        "(-9223372036854775808 1)"
    );
    assert_eq!(
        ev("(call-with-values (lambda () (fx*/carry (expt 2 40) (expt 2 40))) list)"),
        "(0 65536)"
    );
}

#[test]
fn fx_bitwise_mirrors() {
    assert_eq!(ev("(fxfirst-bit-set 1)"), "0");
    assert_eq!(ev("(fxfirst-bit-set -4)"), "2");
    assert_eq!(ev("(fxreverse-bit-field #b1010010 1 4)"), "88");
    assert_eq!(ev("(fxand #b1100 #b1010)"), "8");
    assert_eq!(ev("(fxnot 0)"), "-1");
    assert_eq!(ev("(fxarithmetic-shift 1 10)"), "1024");
}

#[test]
fn flonum_predicates() {
    assert_eq!(ev("(flonum? 1.0)"), "#t");
    assert_eq!(ev("(flonum? 1)"), "#f");
    assert_eq!(ev("(real->flonum 1)"), "1.0");
    assert_eq!(ev("(fl=? 0.0 -0.0)"), "#t");
    assert_eq!(ev("(fl<? 0.0 -0.0)"), "#f");
    assert_eq!(ev("(flnegative? -0.0)"), "#f");
    assert_eq!(ev("(flinteger? 2.0)"), "#t");
    assert_eq!(ev("(flodd? 3.0)"), "#t");
    assert_eq!(ev("(flfinite? +inf.0)"), "#f");
    assert_eq!(ev("(flinfinite? +inf.0)"), "#t");
    assert_eq!(ev("(flnan? +nan.0)"), "#t");
    assert_eq!(ev("(flunordered? +nan.0 1.0)"), "#t");
}

#[test]
fn flonum_arithmetic_and_transcendentals() {
    assert_eq!(ev("(fl+ 1.5 2.5)"), "4.0");
    assert_eq!(ev("(fl* 2.0 3.0)"), "6.0");
    assert_eq!(ev("(fl/ 1.0 0.0)"), "+inf.0");
    assert_eq!(ev("(fl/ -1.0 0.0)"), "-inf.0");
    assert_eq!(ev("(flnan? (fl/ 0.0 0.0))"), "#t");
    assert_eq!(ev("(flnumerator 0.75)"), "3.0");
    assert_eq!(ev("(fldenominator 0.75)"), "4.0");
    assert_eq!(ev("(flnumerator +inf.0)"), "+inf.0");
    assert_eq!(ev("(flnumerator -0.0)"), "-0.0");
    assert_eq!(ev("(flfloor 2.7)"), "2.0");
    assert_eq!(ev("(flceiling -2.7)"), "-2.0");
    assert_eq!(ev("(fltruncate -2.7)"), "-2.0");
    assert_eq!(ev("(flround 2.5)"), "2.0");
    assert_eq!(ev("(flround 3.5)"), "4.0");
    assert_eq!(ev("(flexp -inf.0)"), "0.0");
    assert_eq!(ev("(fllog 0.0)"), "-inf.0");
    assert_eq!(ev("(flnan? (fllog -inf.0))"), "#t");
    assert_eq!(ev("(flsqrt +inf.0)"), "+inf.0");
    assert_eq!(ev("(flsqrt -0.0)"), "-0.0");
    assert_eq!(ev("(flexpt 2.0 10.0)"), "1024.0");
}

#[test]
fn fixnum_to_flonum_and_restriction_conditions() {
    assert_eq!(ev("(fixnum->flonum 42)"), "42.0");
    assert_eq!(ev("(fixnum->flonum -7)"), "-7.0");
    // (rnrs arithmetic flonums) restriction condition types.
    assert_eq!(ev("(no-nans-violation? (make-no-nans-violation))"), "#t");
    assert_eq!(
        ev("(no-infinities-violation? (make-no-infinities-violation))"),
        "#t"
    );
    assert_eq!(
        ev("(implementation-restriction-violation? (make-no-nans-violation))"),
        "#t"
    );
}
