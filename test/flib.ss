;;; Fixture for the R6RS `include` example in tests/scm/r6rs/upstream
;;; (r6rs-lib.scm), which does `(include "./test/flib.ss")`.
(define f (lambda (x) (g (* x x))))
