;;; R6RS (rnrs conditions) and (rnrs exceptions) glue.
;;;
;;; Condition types are record types deriving from `&condition`; compound
;;; conditions are handled by src/conditions.rs. The exception handler stack
;;; is a dynamically scoped list maintained with `dynamic-wind`, so captured
;;; continuations restore it on re-entry.

(define %%handlers '())

(define-record-type (&condition %%make-&condition %%condition-record?))

(define (%%condition->simples c)
  (if (%%compound-condition? c)
      (%%compound-simples c)
      (list c)))

(define (condition . parts)
  (if (and (= (length parts) 1) (condition? (car parts)))
      (car parts)
      (%%make-compound-condition
       (apply append (map %%condition->simples parts)))))

(define (condition? obj)
  (or (%%compound-condition? obj)
      (and (record? obj) (%%record-is-a? &condition obj))))

(define (simple-conditions c)
  (if (%%compound-condition? c)
      (%%compound-simples c)
      (list c)))

(define (condition-predicate rtd)
  (lambda (obj)
    (if (%%compound-condition? obj)
        (let loop ((s (%%compound-simples obj)))
          (cond ((null? s) #f)
                ((%%record-is-a? rtd (car s)) #t)
                (else (loop (cdr s)))))
        (and (record? obj) (%%record-is-a? rtd obj)))))

(define (condition-accessor rtd accessor)
  (lambda (obj)
    (if (%%compound-condition? obj)
        (let loop ((s (%%compound-simples obj)))
          (cond ((null? s)
                 (error "condition-accessor: no matching simple condition"))
                ((%%record-is-a? rtd (car s)) (accessor (car s)))
                (else (loop (cdr s)))))
        (accessor obj))))

;;; Standard condition types (R6RS 11.5 / 11.6).

(define-condition-type &message &condition
  make-message-condition message-condition?
  (message condition-message))
(define-condition-type &warning &condition
  make-warning warning?)
(define-condition-type &serious &condition
  make-serious-condition serious-condition?)
(define-condition-type &error &serious
  make-error error?)
(define-condition-type &violation &serious
  make-violation violation?)
(define-condition-type &assertion &violation
  make-assertion-violation assertion-violation?)
(define-condition-type &irritants &condition
  make-irritants-condition irritants-condition?
  (irritants condition-irritants))
(define-condition-type &who &condition
  make-who-condition who-condition?
  (who condition-who))
(define-condition-type &non-continuable &violation
  make-non-continuable-violation non-continuable-violation?)
(define-condition-type &implementation-restriction &violation
  make-implementation-restriction-violation implementation-restriction-violation?)
(define-condition-type &lexical &violation
  make-lexical-violation lexical-violation?)
(define-condition-type &syntax &violation
  make-syntax-violation syntax-violation?
  (form syntax-violation-form)
  (subform syntax-violation-subform))
(define-condition-type &undefined &violation
  make-undefined-violation undefined-violation?)
(define-condition-type &i/o &error
  make-i/o-error i/o-error?)
(define-condition-type &i/o-read &i/o
  make-i/o-read-error i/o-read-error?)
(define-condition-type &i/o-write &i/o
  make-i/o-write-error i/o-write-error?)
(define-condition-type &i/o-invalid-position &i/o
  make-i/o-invalid-position-error i/o-invalid-position-error?
  (position i/o-error-position))
(define-condition-type &i/o-filename &i/o
  make-i/o-filename-error i/o-filename-error?
  (filename i/o-error-filename))
(define-condition-type &i/o-file-protection &i/o-filename
  make-i/o-file-protection-error i/o-file-protection-error?)
(define-condition-type &i/o-file-is-read-only &i/o-file-protection
  make-i/o-file-is-read-only-error i/o-file-is-read-only-error?)
(define-condition-type &i/o-file-already-exists &i/o-filename
  make-i/o-file-already-exists-error i/o-file-already-exists-error?)
(define-condition-type &i/o-file-does-not-exist &i/o-filename
  make-i/o-file-does-not-exist-error i/o-file-does-not-exist-error?)
(define-condition-type &i/o-port &i/o
  make-i/o-port-error i/o-port-error?
  (port i/o-error-port))
(define-condition-type &i/o-decoding &i/o-port
  make-i/o-decoding-error i/o-decoding-error?)
(define-condition-type &i/o-encoding &i/o-port
  make-i/o-encoding-error i/o-encoding-error?
  (char i/o-encoding-error-char))

;; `(rnrs arithmetic flonums)` restriction conditions.
(define-condition-type &no-infinities &implementation-restriction
  make-no-infinities-violation no-infinities-violation?)
(define-condition-type &no-nans &implementation-restriction
  make-no-nans-violation no-nans-violation?)

;;; Exceptions (R6RS 11.8).

(define (with-exception-handler handler thunk)
  (let ((old %%handlers))
    (dynamic-wind
     (lambda () (set! %%handlers (cons handler old)))
     thunk
     (lambda () (set! %%handlers old)))))

(define (raise-continuable obj)
  (if (null? %%handlers)
      (%%uncaught obj)
      (let ((handler (car %%handlers))
            (old (cdr %%handlers))
            (saved %%handlers))
        (set! %%handlers old)
        (let ((result (handler obj)))
          (set! %%handlers saved)
          result))))

(define (raise obj)
  (if (null? %%handlers)
      (%%uncaught obj)
      (let ((handler (car %%handlers))
            (old (cdr %%handlers)))
        (set! %%handlers old)
        (handler obj)
        ;; A handler invoked by `raise` must not return. The handler may have
        ;; re-entered its own dynamic extent (e.g. `guard`'s `handler-k`),
        ;; which pushes itself back onto the stack; the non-continuable
        ;; re-raise must still target the outer handlers.
        (set! %%handlers old)
        (raise (condition
                (make-non-continuable-violation)
                (make-who-condition 'raise)
                (make-message-condition
                 "exception handler returned from a non-continuable raise"))))))

;;; assertion-violation / syntax-violation (report 11.14). The R5RS-style
;;; `error` primitive is left as is (it aborts with an error string, which
;;; `handle_runtime_error` turns into an `&error` + `&message` condition when
;;; a handler is installed).

(define (assertion-violation who message . irritants)
  (raise (apply condition
                (if who
                    (list (make-assertion-violation)
                          (make-who-condition who)
                          (make-message-condition message)
                          (make-irritants-condition irritants))
                    (list (make-assertion-violation)
                          (make-message-condition message)
                          (make-irritants-condition irritants))))))

(define (syntax-violation who message form . rest)
  (raise (apply condition
                (if who
                    (list (make-syntax-violation form (if (null? rest) #f (car rest)))
                          (make-who-condition who)
                          (make-message-condition message))
                    (list (make-syntax-violation form (if (null? rest) #f (car rest)))
                          (make-message-condition message))))))
