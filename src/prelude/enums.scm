;;; R6RS (rnrs enums). An enum set is a record holding the universe and the
;;; members (both lists of symbols, in universe order).

(define-record-type (%%enum-set %%make-enum-set %%enum-set?)
  (fields (immutable universe %%enum-universe)
          (immutable members %%enum-members)))

(define (make-enumeration symbols)
  (%%make-enum-set symbols symbols))

(define (enum-set-universe es)
  (%%make-enum-set (%%enum-universe es) (%%enum-universe es)))

(define (enum-set-indexer es)
  (lambda (sym)
    (let loop ((s (%%enum-universe es)) (i 0))
      (cond ((null? s) #f)
            ((eqv? (car s) sym) i)
            (else (loop (cdr s) (+ i 1)))))))

(define (enum-set-constructor es)
  (lambda (symbols)
    (%%make-enum-set (%%enum-universe es) symbols)))

(define (enum-set->list es)
  (%%enum-members es))

(define (enum-set-member? symbol es)
  (if (memv symbol (%%enum-members es)) #t #f))

(define (%%list-subset? a b)
  (let loop ((s a))
    (cond ((null? s) #t)
          ((memv (car s) b) (loop (cdr s)))
          (else #f))))

(define (enum-set-subset? a b)
  (and (%%list-subset? (%%enum-universe a) (%%enum-universe b))
       (%%list-subset? (%%enum-members a) (%%enum-members b))))

(define (enum-set=? a b)
  (and (enum-set-subset? a b) (enum-set-subset? b a)))

(define (enum-set-union a b)
  (if (eqv? (%%enum-universe a) (%%enum-universe b))
      (%%make-enum-set
       (%%enum-universe a)
       (let loop ((s (%%enum-universe a)) (out '()))
         (cond ((null? s) (reverse out))
               ((or (memv (car s) (%%enum-members a))
                    (memv (car s) (%%enum-members b)))
                (loop (cdr s) (cons (car s) out)))
               (else (loop (cdr s) out)))))
      (error "enum-set-union: different universes" a b)))

(define (enum-set-intersection a b)
  (%%make-enum-set
   (%%enum-universe a)
   (let loop ((s (%%enum-members a)) (out '()))
     (cond ((null? s) (reverse out))
           ((memv (car s) (%%enum-members b)) (loop (cdr s) (cons (car s) out)))
           (else (loop (cdr s) out))))))

(define (enum-set-difference a b)
  (%%make-enum-set
   (%%enum-universe a)
   (let loop ((s (%%enum-members a)) (out '()))
     (cond ((null? s) (reverse out))
           ((memv (car s) (%%enum-members b)) (loop (cdr s) out))
           (else (loop (cdr s) (cons (car s) out)))))))

(define (enum-set-complement es)
  (%%make-enum-set
   (%%enum-universe es)
   (let loop ((s (%%enum-universe es)) (out '()))
     (cond ((null? s) (reverse out))
           ((memv (car s) (%%enum-members es)) (loop (cdr s) out))
           (else (loop (cdr s) (cons (car s) out)))))))

(define (enum-set-projection a b)
  (%%make-enum-set
   (%%enum-universe b)
   (let loop ((s (%%enum-members a)) (out '()))
     (cond ((null? s) (reverse out))
           ((memv (car s) (%%enum-universe b)) (loop (cdr s) (cons (car s) out)))
           (else (loop (cdr s) out))))))
