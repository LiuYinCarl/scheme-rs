;;; R6RS (rnrs hashtables) glue (see src/hashtable.rs).
;;;
;;; Native eq/eqv/equal hashtables live in Rust; hashtables created with a
;;; custom hash/equivalence pair are represented as a Scheme record holding an
;;; association list, so the equivalence procedure is called through the
;;; ordinary evaluator.

(define (make-eq-hashtable . k) (%%make-native-hashtable 'eq))
(define (make-eqv-hashtable . k) (%%make-native-hashtable 'eqv))
(define (make-equal-hashtable . k) (%%make-native-hashtable 'equal))

(define-record-type (%%custom-ht %%make-custom-ht %%custom-ht?)
  (fields (immutable hash %%custom-ht-hash)
          (immutable equiv %%custom-ht-equiv)
          (mutable entries %%custom-ht-entries %%custom-ht-entries-set!)
          (mutable mutable? %%custom-ht-mutable? %%custom-ht-mutable-set!)))

(define (%%custom-check-mutable who ht)
  (if (not (%%custom-ht-mutable? ht))
      (error (string-append who ": hashtable is immutable"))))

(define (make-hashtable hash equiv . k)
  (cond ((eq? equiv eq?) (make-eq-hashtable))
        ((eq? equiv eqv?) (make-eqv-hashtable))
        ((eq? equiv equal?) (make-equal-hashtable))
        (else (%%make-custom-ht hash equiv '() #t))))

(define (hashtable? obj)
  (or (%%native-hashtable? obj) (%%custom-ht? obj)))

(define (%%custom-assoc es equiv key)
  (cond ((null? es) #f)
        ((equiv key (car (car es))) (car es))
        (else (%%custom-assoc (cdr es) equiv key))))

(define (hashtable-ref ht key default)
  (if (%%native-hashtable? ht)
      (%%hashtable-ref ht key default)
      (let ((e (%%custom-assoc (%%custom-ht-entries ht) (%%custom-ht-equiv ht) key)))
        (if e (cdr e) default))))

(define (hashtable-set! ht key obj)
  (if (%%native-hashtable? ht)
      (%%hashtable-set! ht key obj)
      (begin
        (%%custom-check-mutable "hashtable-set!" ht)
        (let ((e (%%custom-assoc (%%custom-ht-entries ht) (%%custom-ht-equiv ht) key)))
          (if e
              (begin (set-cdr! e obj) (if #f #f))
              (%%custom-ht-entries-set!
               ht
               (cons (cons key obj) (%%custom-ht-entries ht))))))))

(define (hashtable-delete! ht key)
  (if (%%native-hashtable? ht)
      (%%hashtable-delete! ht key)
      (begin
        (%%custom-check-mutable "hashtable-delete!" ht)
        (let ((equiv (%%custom-ht-equiv ht)))
          (%%custom-ht-entries-set!
           ht
           (let loop ((es (%%custom-ht-entries ht)))
             (cond ((null? es) '())
                   ((equiv key (car (car es))) (cdr es))
                   (else (cons (car es) (loop (cdr es)))))))))))

(define (hashtable-contains? ht key)
  (if (%%native-hashtable? ht)
      (%%hashtable-contains? ht key)
      (if (%%custom-assoc (%%custom-ht-entries ht) (%%custom-ht-equiv ht) key)
          #t
          #f)))

(define (hashtable-size ht)
  (if (%%native-hashtable? ht)
      (%%hashtable-size ht)
      (length (%%custom-ht-entries ht))))

(define (hashtable-keys ht)
  (if (%%native-hashtable? ht)
      (%%hashtable-keys ht)
      (list->vector (map car (%%custom-ht-entries ht)))))

(define (hashtable-entries ht)
  (if (%%native-hashtable? ht)
      (%%hashtable-entries ht)
      (values (list->vector (map car (%%custom-ht-entries ht)))
              (list->vector (map cdr (%%custom-ht-entries ht))))))

(define (hashtable-update! ht key proc default)
  (hashtable-set! ht key (proc (hashtable-ref ht key default))))

(define (hashtable-copy ht . rest)
  (if (%%native-hashtable? ht)
      (apply %%hashtable-copy ht rest)
      (let ((mutable (if (pair? rest) (car rest) #f)))
        (if (not (boolean? mutable))
            (error "hashtable-copy: expected a boolean"))
        (if (and (pair? rest) (pair? (cdr rest)))
            (error "hashtable-copy: expected 1 to 2 args"))
        (%%make-custom-ht
         (%%custom-ht-hash ht)
         (%%custom-ht-equiv ht)
         (map (lambda (p) (cons (car p) (cdr p)))
              (%%custom-ht-entries ht))
         mutable))))

(define (hashtable-clear! ht . rest)
  (if (%%native-hashtable? ht)
      (apply %%hashtable-clear! ht rest)
      (begin
        (if (pair? rest)
            (error "hashtable-clear!: expected 1 arg"))
        (%%custom-check-mutable "hashtable-clear!" ht)
        (%%custom-ht-entries-set! ht '()))))

(define (hashtable-mutable? ht)
  (if (%%native-hashtable? ht)
      (%%hashtable-mutable? ht)
      (%%custom-ht-mutable? ht)))

(define (hashtable-equivalence-function ht)
  (if (%%native-hashtable? ht)
      (case (%%native-hashtable-kind ht)
        ((eq) eq?)
        ((eqv) eqv?)
        (else equal?))
      (%%custom-ht-equiv ht)))

(define (hashtable-hash-function ht)
  (if (%%native-hashtable? ht)
      (case (%%native-hashtable-kind ht)
        ((eq) #f)
        ((eqv) #f)
        (else equal-hash))
      (%%custom-ht-hash ht)))
