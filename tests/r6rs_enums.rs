//! R6RS enumerations.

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

#[test]
fn enumeration_set_operations() {
    let src = "
      (define e (make-enumeration '(a b c d)))
      (define make (enum-set-constructor e))
      (define ab (make '(a b)))
      (define bc (make '(b c)))
      (list (enum-set->list e)
            (enum-set->list ab)
            (enum-set-member? 'a ab)
            (enum-set-member? 'c ab)
            (enum-set->list (enum-set-union ab bc))
            (enum-set->list (enum-set-intersection ab bc))
            (enum-set->list (enum-set-difference ab bc))
            (enum-set->list (enum-set-complement ab)))";
    assert_eq!(ev(src), "((a b c d) (a b) #t #f (a b c) (b) (a) (c d))");
}

#[test]
fn subset_equality_and_indexer() {
    let src = "
      (define all (make-enumeration '(red green blue)))
      (define mk (enum-set-constructor all))
      (define rg (mk '(red green)))
      (define x (enum-set-indexer all))
      (list (enum-set-subset? rg all)
            (enum-set-subset? all rg)
            (enum-set=? all (mk '(red green blue)))
            (x 'red)
            (x 'blue)
            (x 'missing))";
    assert_eq!(ev(src), "(#t #f #t 0 2 #f)");
}

#[test]
fn projection_restricts_to_universe() {
    let src = "
      (define a (make-enumeration '(x y z)))
      (define b (make-enumeration '(y z w)))
      (enum-set->list (enum-set-projection a b))";
    assert_eq!(ev(src), "(y z)");
}

#[test]
fn define_enumeration_syntax() {
    let src = "
      (define-enumeration color (red green blue) color-of)
      (define c (color-of red))
      (list c
            (enum-set-member? c color)
            (color-of red green)
            (enum-set->list color))";
    assert_eq!(ev(src), "(red #t (red green) (red green blue))");
}
