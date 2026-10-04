;;; R6RS record glue (see src/records.rs).
;;;
;;; `define-record-type` expands to definitions that call these procedures:
;;; the protocol plumbing lives here so that protocols are ordinary Scheme
;;; procedures with no Rust-side callback.

(define (make-record-constructor-descriptor rtd parent-cd protocol)
  (let ((cd (%%make-cd rtd parent-cd protocol)))
    (%%rtd-set-cd! rtd cd)
    cd))

(define (record-constructor cd)
  (let ((rtd (%%cd-rtd cd))
        (parent-cd (%%cd-parent cd))
        (protocol (%%cd-protocol cd)))
    (cond
     (protocol
      (if parent-cd
          (protocol
           (lambda parent-args
             (lambda own-args
               (let ((r (apply (record-constructor parent-cd) parent-args)))
                 (%%record-extend! r rtd own-args)
                 r))))
          (protocol (lambda args (%%record-make rtd args)))))
     (else
      ;; The default protocol fills all fields (parent fields first) in order.
      (lambda args (%%record-make rtd args))))))

(define (record-predicate rtd)
  (lambda (obj) (%%record-is-a? rtd obj)))

(define (record-accessor rtd k)
  (lambda (obj) (%%record-ref rtd k obj)))

(define (record-mutator rtd k)
  (lambda (obj v) (%%record-set! rtd k obj v)))
