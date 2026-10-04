;; Harness self-test: exercises the prelude through code that the current
;; (pre-R6RS) interpreter can already run. If this fails, the harness itself
;; is broken and the upstream-suite numbers mean nothing.

(import (core) (test-lite))

(test-begin "harness self-test")
(test-equal "arith" (+ 1 2) => 3)
(test-equal "list" '(1 2 3) => (1 2 3))
(test-equal "symbol" 'foo => foo)
(test-equal "string" "abc" => "abc")
(test-equal "vector" '#(1 2) => #(1 2))
(test-eq "eq" 'x => x)
(test-equal "lambda" ((lambda (x) (* x x)) 7) => 49)
(test-equal "values" (call-with-values (lambda () (values 1 2)) list) => (1 2))
(test-eval! (define %%r6rs-selftest-x 41))
(test-equal "test-eval! define" (+ %%r6rs-selftest-x 1) => 42)
(test-eval! (define (%%r6rs-selftest-f x) (+ x 1)))
(test-equal "test-eval! lambda define" (%%r6rs-selftest-f 41) => 42)
(test-end)
