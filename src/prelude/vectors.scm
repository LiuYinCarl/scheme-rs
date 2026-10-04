;;; R6RS `(rnrs base)` vector/string iteration procedures.
;;;
;;; They are written in Scheme so they can call back into user procedures
;;; through the evaluator's machine (multi-vector `map`/`for-each` already
;;; handle the shared continuation and the equal-length requirement).

(define (vector-map proc . vecs)
  (list->vector (apply map proc (map vector->list vecs))))

(define (vector-for-each proc . vecs)
  (apply for-each proc (map vector->list vecs)))

(define (string-for-each proc . strs)
  (apply for-each proc (map string->list strs)))
