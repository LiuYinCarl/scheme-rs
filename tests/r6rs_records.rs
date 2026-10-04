//! R6RS records: syntactic, procedural and inspection layers.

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

const POINT: &str = "
  (define-record-type (point make-point point?)
    (fields (immutable x point-x)
            (mutable y point-y set-point-y!))
    (nongenerative point-4893d957-e00b-11d9-817f-00111175eb9e))";

#[test]
fn syntactic_layer_basic_field_access() {
    let src = format!(
        "{POINT}
         (define p1 (make-point 1 2))
         (list (point? p1) (point? (vector)) (point-x p1) (point-y p1))"
    );
    assert_eq!(ev(&src), "(#t #f 1 2)");
}

#[test]
fn mutable_field_mutator_returns_unspecified_and_sets() {
    let src = format!(
        "{POINT}
         (define p1 (make-point 1 2))
         (let ((r (set-point-y! p1 17)))
           (list (unspecified? r) (point-y p1)))"
    );
    assert_eq!(ev(&src), "(#t 17)");
}

#[test]
fn subtype_and_protocol() {
    let src = format!(
        "{POINT}
         (define-record-type (cpoint make-cpoint cpoint?)
           (parent point)
           (protocol (lambda (n) (lambda (x y c) ((n x y) (cons 'rgb c)))))
           (fields (mutable rgb cpoint-rgb cpoint-rgb-set!)))
         (define p2 (make-cpoint 3 4 'red))
         (let ((p1 (make-point 1 2)))
           (list (point? p2) (cpoint? p2) (point? p1) (cpoint? p1)
                 (point-x p2) (cpoint-rgb p2)))"
    );
    assert_eq!(ev(&src), "(#t #t #t #f 3 (rgb . red))");
}

#[test]
fn protocol_can_transform_arguments() {
    // ex1: `(lambda a (p a))` packs all arguments into one field.
    let src = "
      (define-record-type (ex1 make-ex1 ex1?)
        (protocol (lambda (p) (lambda a (p a))))
        (fields (immutable f ex1-f)))
      (ex1-f (make-ex1 1 2 3))";
    assert_eq!(ev(src), "(1 2 3)");
}

#[test]
fn sealed_opaque_and_record_predicate() {
    let src = format!(
        "{POINT}
         (define-record-type ex3
           (parent point)
           (protocol (lambda (n) (lambda (x y t) ((n x y) t))))
           (fields (mutable thickness))
           (sealed #t) (opaque #t))
         (define r (make-ex3 1 2 17))
         (list (ex3? r) (ex3-thickness r)
               (begin (ex3-thickness-set! r 18) (ex3-thickness r))
               (record? r))"
    );
    assert_eq!(ev(&src), "(#t 17 18 #f)");
}

#[test]
fn nongenerative_uid_shares_the_type() {
    let src = format!(
        "{POINT}
         (define p1 (make-point 1 2))
         (equal? (record-rtd p1) (record-type-descriptor point))"
    );
    assert_eq!(ev(&src), "#t");
}

#[test]
fn procedural_layer() {
    let src = "
      (define rtd1 (make-record-type-descriptor
                    'rtd1 #f #f #f #f '#((immutable x1) (immutable x2))))
      (define rtd2 (make-record-type-descriptor
                    'rtd2 rtd1 #f #f #f '#((immutable x3) (immutable x4))))
      (define rtd3 (make-record-type-descriptor
                    'rtd3 rtd2 #f #f #f '#((immutable x5) (immutable x6))))
      (define protocol1 (lambda (p) (lambda (a b c) (p (+ a b) (+ b c)))))
      (define protocol2 (lambda (n) (lambda (a b c d e f)
                                      (let ((p (n a b c))) (p (+ d e) (+ e f))))))
      (define protocol3 (lambda (n) (lambda (a b c d e f g h i)
                                      (let ((p (n a b c d e f))) (p (+ g h) (+ h i))))))
      (define cd1 (make-record-constructor-descriptor rtd1 #f protocol1))
      (define cd2 (make-record-constructor-descriptor rtd2 cd1 protocol2))
      (define cd3 (make-record-constructor-descriptor rtd3 cd2 protocol3))
      (define make-rtd3 (record-constructor cd3))
      (define rtd3? (record-predicate rtd3))
      (define rtd3-x5 (record-accessor rtd3 0))
      (list (rtd3? (make-rtd3 1 2 3 4 5 6 7 8 9))
            (rtd3-x5 (make-rtd3 1 2 3 4 5 6 7 8 9)))";
    // x5 is rtd3's own first field: protocol3 fills it with (+ 7 8) = 15.
    assert_eq!(ev(src), "(#t 15)");
}

#[test]
fn procedural_accessors_and_mutators() {
    let src = "
      (define :point (make-record-type-descriptor
                      'point #f #f #f #f '#((mutable x) (mutable y))))
      (define :point-cd (make-record-constructor-descriptor :point #f #f))
      (define make-point (record-constructor :point-cd))
      (define point-x (record-accessor :point 0))
      (define point-x-set! (record-mutator :point 0))
      (define p1 (make-point 1 2))
      (let ((r (point-x-set! p1 5))) (list (unspecified? r) (point-x p1)))";
    assert_eq!(ev(src), "(#t 5)");
}

#[test]
fn inspection_layer() {
    let src = "
      (define rtd (make-record-type-descriptor
                   'foo #f 'my-uid #f #f '#((immutable a) (mutable b))))
      (list (record-type-descriptor? rtd)
            (record-type-name rtd)
            (record-type-parent rtd)
            (record-type-uid rtd)
            (record-type-generative? rtd)
            (record-type-sealed? rtd)
            (record-type-opaque? rtd)
            (record-type-field-names rtd)
            (record-field-mutable? rtd 0)
            (record-field-mutable? rtd 1))";
    assert_eq!(ev(src), "(#t foo #f my-uid #f #f #f #(a b) #f #t)");
}

#[test]
fn record_write_shows_fields() {
    let src = "
      (define rtd (make-record-type-descriptor 'p #f #f #f #f '#((immutable x))))
      (define mk (record-constructor (make-record-constructor-descriptor rtd #f #f)))
      (mk 42)";
    let env = standard_env_with(Dialect::R6rs);
    let v = eval_str(src, &env).unwrap();
    assert_eq!(write_to_string(&v), "#<record p 42>");
}

#[test]
fn bare_field_names_abbreviate_immutable() {
    // Report §6.2: a field spec may be just a field name, which abbreviates
    // `(immutable <name>)` with generated accessor names.
    assert_eq!(
        ev(
            "(define-record-type dual-number (fields epsilon primal perturbation))
            (list (dual-number-epsilon (make-dual-number 1 2 3))
                  (dual-number-primal (make-dual-number 1 2 3))
                  (dual-number-perturbation (make-dual-number 1 2 3)))"
        ),
        "(1 2 3)"
    );
    // Mixed bare and `(mutable ...)` specs.
    assert_eq!(
        ev("(define-record-type t (fields a (mutable b) (immutable c)))
            (let ((v (make-t 1 2 3)))
              (t-b-set! v 9)
              (list (t-a v) (t-b v) (t-c v)))"),
        "(1 9 3)"
    );
}
