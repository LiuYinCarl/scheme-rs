//! R6RS numeric tower tests: complex numbers, the type-predicate split
//! between `real?` and `real-valued?`, exactness, and integer division.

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
fn complex_literals_round_trip() {
    assert_eq!(ev("'3+4i"), "3+4i");
    assert_eq!(ev("'-2.5+0.0i"), "-2.5+0.0i");
    assert_eq!(ev("'-2.5-0.0i"), "-2.5-0.0i");
    assert_eq!(ev("'+i"), "0+1i");
    assert_eq!(ev("'-i"), "0-1i");
    assert_eq!(ev("(number? '1.1@2.2)"), "#t");
    assert_eq!(ev("(imag-part '3+4i)"), "4");
}

#[test]
fn rationalize_handles_infinities() {
    // Report §11.7.4.3 examples with infinite arguments.
    assert_eq!(ev("(rationalize +inf.0 3)"), "+inf.0");
    assert_eq!(ev("(nan? (rationalize +inf.0 +inf.0))"), "#t");
    assert_eq!(ev("(rationalize 3 +inf.0)"), "0.0");
    assert_eq!(ev("(rationalize (exact .3) 1/10)"), "1/3");
}

#[test]
fn boolean_and_symbol_equality() {
    assert_eq!(ev("(boolean=? #t #t #t)"), "#t");
    assert_eq!(ev("(boolean=? #t #f)"), "#f");
    assert_eq!(ev("(symbol=? 'a 'a 'a)"), "#t");
    assert_eq!(ev("(symbol=? 'a 'b)"), "#f");
    assert_eq!(
        scheme_rs::error::strip(&ev_err("(boolean=? 1 2)")).to_string(),
        "boolean=?: not a boolean: 1"
    );
}

#[test]
fn complex_arithmetic() {
    assert_eq!(ev("(+ 1+2i 3+4i)"), "4+6i");
    assert_eq!(ev("(- 1+2i 3+4i)"), "-2-2i");
    assert_eq!(ev("(* 1+2i 3+4i)"), "-5+10i");
    assert_eq!(ev("(/ 1+2i 0+1i)"), "2-1i");
    assert_eq!(ev("(+ 1/2+1/3i 1/2+2/3i)"), "1+1i");
    // Inexact contagion makes the whole result inexact.
    assert_eq!(ev("(+ 1+2i 0.5)"), "1.5+2.0i");
}

#[test]
fn type_predicates_split_real_and_real_valued() {
    assert_eq!(ev("(real? -2.5+0.0i)"), "#f");
    assert_eq!(ev("(real? -2.5+0i)"), "#t");
    assert_eq!(ev("(real-valued? -2.5+0.0i)"), "#t");
    assert_eq!(ev("(integer? 3+0i)"), "#t");
    assert_eq!(ev("(integer-valued? 3.0+0.0i)"), "#t");
    assert_eq!(ev("(rational-valued? 6/10+0.0i)"), "#t");
    assert_eq!(ev("(complex? 3+4i)"), "#t");
    assert_eq!(ev("(rational? +nan.0)"), "#f");
    assert_eq!(ev("(integer? -inf.0)"), "#f");
    assert_eq!(ev("(real-valued? +nan.0+0i)"), "#t");
}

#[test]
fn exactness_and_conversions() {
    assert_eq!(ev("(exact? 1+2i)"), "#t");
    assert_eq!(ev("(inexact? 1.0+2i)"), "#t");
    assert_eq!(ev("(exact 0.5)"), "1/2");
    assert_eq!(ev("(inexact 1/2)"), "0.5");
    assert_eq!(ev("(exact 1.5+2.5i)"), "3/2+5/2i");
    assert_eq!(ev("(inexact 1/2+1/4i)"), "0.5+0.25i");
    assert_eq!(ev("(eqv? 0.0 -0.0)"), "#f");
    assert_eq!(ev("(eqv? 1 1.0)"), "#f");
    assert_eq!(ev("(eqv? 1+2i 1+2i)"), "#t");
}

#[test]
fn rectangular_accessors() {
    assert_eq!(ev("(make-rectangular 1.1 2.2)"), "1.1+2.2i");
    assert_eq!(ev("(real-part 1.1+2.2i)"), "1.1");
    assert_eq!(ev("(imag-part 1.1+2.2i)"), "2.2");
    assert_eq!(ev("(real-part 5)"), "5");
    assert_eq!(ev("(imag-part 5)"), "0");
    assert_eq!(ev("(real-part (make-rectangular 1 0))"), "1");
    // Exact magnitude of 3+4i is exactly 5.
    assert_eq!(ev("(magnitude 3+4i)"), "5");
    assert_eq!(ev("(magnitude -3)"), "3");
    assert_eq!(ev("(angle -1)"), "3.141592653589793");
    assert_eq!(ev("(angle -1.0-0.0i)"), "-3.141592653589793");
}

#[test]
fn sqrt_log_and_expt() {
    assert_eq!(ev("(sqrt 4)"), "2");
    assert_eq!(ev("(sqrt -4)"), "0+2i");
    assert_eq!(ev("(sqrt -5)"), "0.0+2.23606797749979i");
    assert_eq!(ev("(sqrt +inf.0)"), "+inf.0");
    assert_eq!(ev("(sqrt -inf.0)"), "0.0+inf.0i");
    assert_eq!(ev("(log -1.0+0.0i)"), "0.0+3.141592653589793i");
    assert_eq!(ev("(log -1.0-0.0i)"), "0.0-3.141592653589793i");
    assert_eq!(ev("(expt 5 3)"), "125");
    assert_eq!(ev("(expt 5 -3)"), "1/125");
    assert_eq!(ev("(exp 0)"), "1.0");
    assert_eq!(ev("(expt 0 5+.0000312i)"), "0.0");
    assert_eq!(
        ev("(number->string (expt 0 -5+.0000312i))"),
        "\"+nan.0+nan.0i\""
    );
}

#[test]
fn integer_division_family() {
    assert_eq!(ev("(div 123 10)"), "12");
    assert_eq!(ev("(mod 123 10)"), "3");
    assert_eq!(ev("(div 123 -10)"), "-12");
    assert_eq!(ev("(mod 123 -10)"), "3");
    assert_eq!(ev("(div -123 10)"), "-13");
    assert_eq!(ev("(mod -123 10)"), "7");
    assert_eq!(ev("(div -123 -10)"), "13");
    assert_eq!(ev("(mod -123 -10)"), "7");
    assert_eq!(ev("(div0 123 10)"), "12");
    assert_eq!(ev("(mod0 123 10)"), "3");
    assert_eq!(ev("(div0 -123 10)"), "-12");
    assert_eq!(ev("(mod0 -123 10)"), "-3");
    assert_eq!(ev("(div0 -123 -10)"), "12");
    assert_eq!(ev("(mod0 -123 -10)"), "-3");
    assert_eq!(
        ev("(call-with-values (lambda () (div-and-mod 123 10)) list)"),
        "(12 3)"
    );
    assert_eq!(
        ev("(call-with-values (lambda () (exact-integer-sqrt 4)) list)"),
        "(2 0)"
    );
    assert_eq!(
        ev("(call-with-values (lambda () (exact-integer-sqrt 5)) list)"),
        "(2 1)"
    );
    assert!(ev_err("(div 1 0)").contains("division by zero"));
    assert!(ev_err("(exact-integer-sqrt -1)").contains("negative"));
}

#[test]
fn number_string_round_trip() {
    assert_eq!(ev("(number->string 1+2i)"), "\"1+2i\"");
    assert_eq!(ev("(number->string -2.5+0.0i)"), "\"-2.5+0.0i\"");
    assert_eq!(ev("(number->string (sqrt -1.0))"), "\"0.0+1.0i\"");
    assert_eq!(ev("(string->number \"3+4i\")"), "3+4i");
    assert_eq!(ev("(string->number \"+i\")"), "0+1i");
    assert_eq!(ev("(string->number \"not-a-number\")"), "#f");
}
