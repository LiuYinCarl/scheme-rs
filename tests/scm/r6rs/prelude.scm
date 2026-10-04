;;; scheme-rs R6RS conformance harness prelude.
;;;
;;; The suites in tests/scm/r6rs/upstream/ were written for Ypsilon and start
;;; with `(import (core) (test-lite))`. Until scheme-rs grows a real library
;;; system this prelude supplies the subset of Ypsilon's `(test-lite)` API the
;;; suites actually use, plus a no-op `import`.
;;;
;;; Reporting protocol parsed by tests/r6rs_suites.rs:
;;;   #PASS<TAB>section<TAB>name
;;;   #FAIL<TAB>section<TAB>name
;;; Lines starting with ';' carry human-readable diagnostics only.
;;;
;;; This file is loaded before the R6RS reader work lands, so it must stay
;;; readable by the current reader and must not touch R6RS-only bindings at
;;; load time. `guard` and the condition predicates are referenced only inside
;;; a procedure body or a macro template, i.e. when a violation test actually
;;; runs; until conditions are implemented those tests report an eval error
;;; rather than a false pass.

(library (test-lite)
  (export format
          test-begin
          test-end
          test-report
          test-comment
          test-section-begin
          test-eval!
          test-equal
          test-equal-evaluated
          test-eq
          test-eqv
          test-values
          test-assert
          test-violation
          test-lexical-exception
          test-syntax-violation
          test-assertion-violation
          test-i/o-error
          collect)
  (import (core))

;; Ypsilon's `(test-lite)` driver calls `(apply collect #t '())` at the end of
;; a suite to flush the report. Our harness parses `#PASS`/`#FAIL` lines as
;; they are emitted, so this is a no-op.
(define (collect . args) (if #f #f))

(define %%r6rs-section "-")
(define %%r6rs-pass-count 0)
(define %%r6rs-fail-count 0)

(define (%%r6rs-emit-pass name)
  (set! %%r6rs-pass-count (+ %%r6rs-pass-count 1))
  (display "#PASS")
  (display "\t")
  (display %%r6rs-section)
  (display "\t")
  (display name)
  (newline))

(define (%%r6rs-emit-fail name expected got)
  (set! %%r6rs-fail-count (+ %%r6rs-fail-count 1))
  (display "#FAIL")
  (display "\t")
  (display %%r6rs-section)
  (display "\t")
  (display name)
  (newline)
  (display "; expected: ")
  (write expected)
  (newline)
  (display "; got:      ")
  (write got)
  (newline))

(define (%%r6rs-check name got expected)
  (if (equal? got expected)
      (%%r6rs-emit-pass name)
      (%%r6rs-emit-fail name expected got)))

(define (%%r6rs-check-eq name got expected)
  (if (eq? got expected)
      (%%r6rs-emit-pass name)
      (%%r6rs-emit-fail name expected got)))

(define (%%r6rs-check-eqv name got expected)
  (if (eqv? got expected)
      (%%r6rs-emit-pass name)
      (%%r6rs-emit-fail name expected got)))

(define (%%r6rs-check-true name got)
  (if got
      (%%r6rs-emit-pass name)
      (%%r6rs-emit-fail name #t got)))

(define (%%r6rs-eval expr)
  (eval expr (interaction-environment)))

;; Ypsilon's `(core)` ships a `format`; the suites use it for section headers
;; and for one expected-value expression. Harness scaffolding, like `import`.
;; Supported directives: ~a ~s ~% ~& ~! ~~.
(define (%%r6rs-format-into port fmt args)
  (let loop ((cs (string->list fmt)) (args args))
    (cond ((null? cs)
           (if (null? args)
               (if #f #f)
               (error "format: too many arguments" args)))
          ((char=? (car cs) #\~)
           (if (null? (cdr cs))
               (error "format: dangling ~ at end of format string")
               (let ((d (cadr cs)))
                 (cond ((char=? d #\a)
                        (if (null? args)
                            (error "format: not enough arguments for ~a")
                            (begin (display (car args) port)
                                   (loop (cddr cs) (cdr args)))))
                       ((char=? d #\s)
                        (if (null? args)
                            (error "format: not enough arguments for ~s")
                            (begin (write (car args) port)
                                   (loop (cddr cs) (cdr args)))))
                       ((char=? d #\%)
                        (newline port)
                        (loop (cddr cs) args))
                       ((char=? d #\&)
                        (newline port)
                        (loop (cddr cs) args))
                       ((char=? d #\!)
                        (loop (cddr cs) args))
                       ((char=? d #\~)
                        (write-char #\~ port)
                        (loop (cddr cs) args))
                       (else (error "format: unknown directive ~" d))))))
          (else
           (write-char (car cs) port)
           (loop (cdr cs) args)))))

(define (%%r6rs-sprintf fmt args)
  (let ((port (open-output-string)))
    (%%r6rs-format-into port fmt args)
    (get-output-string port)))

(define (format dest . rest)
  (cond ((eq? dest #t)
         (display (%%r6rs-sprintf (car rest) (cdr rest)))
         (if #f #f))
        ((eq? dest #f)
         (%%r6rs-sprintf (car rest) (cdr rest)))
        ((output-port? dest)
         (display (%%r6rs-sprintf (car rest) (cdr rest)) dest)
         (if #f #f))
        ((string? dest)
         ;; destination omitted: (format "~s" obj)
         (%%r6rs-sprintf dest rest))
        (else (error "format: bad destination" dest))))

;; Violation tests: expect `expr` to raise a condition satisfying `pred`.
;; `guard` is not implemented yet, so these forms currently error out and are
;; counted as failing (never as passing).
(define (%%r6rs-check-condition name expr pred)
  (call-with-current-continuation
   (lambda (k)
     (guard (c (else
                (if (pred c)
                    (%%r6rs-emit-pass name)
                    (%%r6rs-emit-fail name 'condition c))
                (k #f)))
       (let ((v (%%r6rs-eval expr)))
         (%%r6rs-emit-fail name 'condition v)
         (k #f))))))

;; the suites are written against `(test-lite)`
(define (test-begin name)
  (set! %%r6rs-section name)
  (display "; section: ")
  (display name)
  (newline))

(define (test-end)
  (display "#SECTION-END")
  (display "\t")
  (display %%r6rs-section)
  (display "\t")
  (display %%r6rs-pass-count)
  (display "\t")
  (display %%r6rs-fail-count)
  (newline))

(define (test-report) (if #f #f))
(define (test-comment comment) (if #f #f))
(define (test-section-begin name)
  (test-begin name))

(define-syntax test-eval!
  (syntax-rules ()
    ((_ expr) (%%r6rs-eval 'expr))))

(define-syntax test-equal
  (syntax-rules (=>)
    ((_ name expr => expected) (%%r6rs-check name (%%r6rs-eval 'expr) 'expected))
    ((_ expr => expected) (%%r6rs-check "" (%%r6rs-eval 'expr) 'expected))
    ((_ name expr expected) (%%r6rs-check name (%%r6rs-eval 'expr) 'expected))
    ((_ expr expected) (%%r6rs-check "" (%%r6rs-eval 'expr) 'expected))))

(define-syntax test-equal-evaluated
  (syntax-rules (=>)
    ((_ name expr => expected)
     (%%r6rs-check name (%%r6rs-eval 'expr) (%%r6rs-eval 'expected)))
    ((_ expr => expected)
     (%%r6rs-check "" (%%r6rs-eval 'expr) (%%r6rs-eval 'expected)))))

(define-syntax test-eq
  (syntax-rules (=>)
    ((_ name expr => expected) (%%r6rs-check-eq name (%%r6rs-eval 'expr) 'expected))
    ((_ expr => expected) (%%r6rs-check-eq "" (%%r6rs-eval 'expr) 'expected))
    ((_ expr expected) (%%r6rs-check-eq "" (%%r6rs-eval 'expr) 'expected))))

(define-syntax test-eqv
  (syntax-rules (=>)
    ((_ name expr => expected) (%%r6rs-check-eqv name (%%r6rs-eval 'expr) 'expected))
    ((_ expr => expected) (%%r6rs-check-eqv "" (%%r6rs-eval 'expr) 'expected))
    ((_ expr expected) (%%r6rs-check-eqv "" (%%r6rs-eval 'expr) 'expected))))

(define-syntax test-values
  (syntax-rules ()
    ((_ expected expr)
     (%%r6rs-check ""
                    (call-with-values (lambda () (%%r6rs-eval 'expr)) list)
                    (call-with-values (lambda () (%%r6rs-eval 'expected)) list)))))

(define-syntax test-assert
  (syntax-rules ()
    ((_ name expr) (%%r6rs-check-true name (%%r6rs-eval 'expr)))
    ((_ expr) (%%r6rs-check-true "" (%%r6rs-eval 'expr)))))

(define-syntax test-violation
  (syntax-rules ()
    ((_ name expr) (%%r6rs-check-condition name 'expr (lambda (c) (violation? c))))
    ((_ expr) (%%r6rs-check-condition "" 'expr (lambda (c) (violation? c))))))

(define-syntax test-lexical-exception
  (syntax-rules ()
    ((_ name expr) (%%r6rs-check-condition name 'expr (lambda (c) (lexical-violation? c))))
    ((_ expr) (%%r6rs-check-condition "" 'expr (lambda (c) (lexical-violation? c))))))

(define-syntax test-syntax-violation
  (syntax-rules ()
    ((_ name expr) (%%r6rs-check-condition name 'expr (lambda (c) (syntax-violation? c))))
    ((_ expr) (%%r6rs-check-condition "" 'expr (lambda (c) (syntax-violation? c))))))

(define-syntax test-assertion-violation
  (syntax-rules ()
    ((_ name expr) (%%r6rs-check-condition name 'expr (lambda (c) (assertion-violation? c))))
    ((_ expr) (%%r6rs-check-condition "" 'expr (lambda (c) (assertion-violation? c))))))

(define-syntax test-i/o-error
  (syntax-rules ()
    ((_ name expr) (%%r6rs-check-condition name 'expr (lambda (c) (i/o-error? c))))
    ((_ expr) (%%r6rs-check-condition "" 'expr (lambda (c) (i/o-error? c))))))

  ) ; library (test-lite)
