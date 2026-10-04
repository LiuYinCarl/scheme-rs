//! R6RS quasiquotation semantics (report §11.17).
//!
//! The R6RS grammar differs from R5RS in two ways that matter here:
//!
//! * `(unquote <expr> ...)` / `(unquote-splicing <expr> ...)` may take
//!   several operands when they appear as a list/vector element; the values
//!   are inserted (splicing concatenates lists) in place of the form.
//! * nested forms like `,,@x` rebuild the enclosing `unquote` with the
//!   spliced elements as its operands.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::printer::write_to_string;

fn r6rs(src: &str) -> String {
    let env = standard_env_with(Dialect::R6rs);
    match eval_str(src, &env) {
        Ok(v) => write_to_string(&v),
        Err(e) => panic!("eval failed for {:?}: {}", src, e),
    }
}

#[test]
fn basic_unquote_and_splice() {
    assert_eq!(
        r6rs("(let ((name 'a)) `(list ,name ',name))"),
        "(list a 'a)"
    );
    assert_eq!(
        r6rs("`(a ,(+ 1 2) ,@(map abs '(4 -5 6)) b)"),
        "(a 3 4 5 6 b)"
    );
    assert_eq!(
        r6rs("`((foo ,(- 10 3)) ,@(cdr '(c)) . ,(car '(cons)))"),
        "((foo 7) . cons)"
    );
    assert_eq!(
        r6rs("`#(10 5 ,(expt 2 2) ,@(map (lambda (n) (expt n 2)) '(4 3)) 8)"),
        "#(10 5 4 16 9 8)"
    );
}

#[test]
fn multi_operand_unquote_inserts_each_value() {
    // (unquote e1 e2 e3) inserts all three values in a list template.
    assert_eq!(
        r6rs("(let ((name 'foo)) `((unquote name name name)))"),
        "(foo foo foo)"
    );
}

#[test]
fn multi_operand_unquote_splicing_concatenates() {
    assert_eq!(
        r6rs("(let ((name '(foo))) `((unquote-splicing name name name)))"),
        "(foo foo foo)"
    );
}

#[test]
fn multi_operand_unquote_in_expression_form() {
    assert_eq!(
        r6rs("(let ((x '(2 3)) (y '(4 5))) `(foo (unquote (append x y) (expt 3 2))))"),
        "(foo (2 3 4 5) 9)"
    );
}

#[test]
fn nested_comma_comma_splice_rebuilds_operands() {
    assert_eq!(
        r6rs("(let ((q '((append x y) (expt 3 2)))) ``(foo ,,@q))"),
        "`(foo (unquote (append x y) (expt 3 2)))"
    );
}

#[test]
fn nested_quasiquote_substitutes_only_at_depth_one() {
    assert_eq!(
        r6rs("`(a `(b ,(+ 1 2) ,(foo ,(+ 1 3) d) e) f)"),
        "(a `(b ,(+ 1 2) ,(foo 4 d) e) f)"
    );
    assert_eq!(
        r6rs("(let ((name1 'x) (name2 'y)) `(a `(b ,,name1 ,',name2 d) e))"),
        "(a `(b ,x ,'y d) e)"
    );
}
