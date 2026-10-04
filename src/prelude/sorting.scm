;;; R6RS (rnrs sorting).

(define (%%merge-sort less? lst)
  (define (merge a b)
    (if (null? a)
        b
        (if (null? b)
            a
            (if (less? (car b) (car a))
                (cons (car b) (merge a (cdr b)))
                (cons (car a) (merge (cdr a) b))))))
  (define (split lst)
    (let loop ((slow lst) (fast (cdr lst)) (left '()))
      (if (or (null? fast) (null? (cdr fast)))
          (values (reverse (cons (car slow) left)) (cdr slow))
          (loop (cdr slow) (cddr fast) (cons (car slow) left)))))
  (if (or (null? lst) (null? (cdr lst)))
      lst
      (call-with-values (lambda () (split lst))
        (lambda (left right)
          (merge (%%merge-sort less? left) (%%merge-sort less? right))))))

(define (list-sort less? lst)
  (%%merge-sort less? lst))

(define (vector-sort less? vec)
  (list->vector (%%merge-sort less? (vector->list vec))))

(define (vector-sort! less? vec)
  (let ((sorted (%%merge-sort less? (vector->list vec))))
    (let loop ((i 0) (l sorted))
      (if (null? l)
          (if #f #f)
          (begin (vector-set! vec i (car l)) (loop (+ i 1) (cdr l)))))))
