;;; R6RS (rnrs lists).

;; Syntax objects are transparent to these list procedures: a macro fender
;; may pass `#'(...)` where a list is expected (scheme-libraries' `vanish`
;; and sweet-macros' `fold-right` do exactly that). Strip only the outer
;; syntax wrapper so element-level syntax objects and hygienic renames survive.
(define (%%un x) (if (syntax? x) (%%syntax-unwrap x) x))

(define (find proc list)
  (let loop ((l (%%un list)))
    (cond ((null? l) #f)
          ((proc (car l)) (car l))
          (else (loop (cdr l))))))

(define (for-all proc list . rest)
  (let loop ((ls (map %%un (cons list rest))) (result #t))
    (if (null? (car ls))
        result
        (let* ((heads (map car ls))
               (r (apply proc heads)))
          (if r (loop (map cdr ls) r) #f)))))

(define (exists proc list . rest)
  (let loop ((ls (map %%un (cons list rest))))
    (if (null? (car ls))
        #f
        (let* ((heads (map car ls))
               (r (apply proc heads)))
          (if r r (loop (map cdr ls)))))))

(define (filter proc list)
  (let loop ((l (%%un list)) (out '()))
    (cond ((null? l) (reverse out))
          ((proc (car l)) (loop (cdr l) (cons (car l) out)))
          (else (loop (cdr l) out)))))

(define (partition proc list)
  (let loop ((l (%%un list)) (yes '()) (no '()))
    (cond ((null? l) (values (reverse yes) (reverse no)))
          ((proc (car l)) (loop (cdr l) (cons (car l) yes) no))
          (else (loop (cdr l) yes (cons (car l) no))))))

(define (fold-left proc nil list1 . rest)
  (let loop ((acc nil) (ls (map %%un (cons list1 rest))))
    (if (null? (car ls))
        acc
        (loop (apply proc acc (map car ls)) (map cdr ls)))))

(define (fold-right proc nil list1 . rest)
  (let loop ((ls (map %%un (cons list1 rest))))
    (if (null? (car ls))
        nil
        (apply proc (append (map car ls) (list (loop (map cdr ls))))))))

(define (remp proc list)
  (filter (lambda (x) (not (proc x))) list))

(define (remove obj list)
  (filter (lambda (x) (not (equal? obj x))) list))

(define (remv obj list)
  (filter (lambda (x) (not (eqv? obj x))) list))

(define (remq obj list)
  (filter (lambda (x) (not (eq? obj x))) list))

(define (memp proc list)
  (let loop ((l (%%un list)))
    (cond ((null? l) #f)
          ((proc (car l)) l)
          (else (loop (cdr l))))))

(define (assp proc alist)
  (let loop ((l alist))
    (cond ((null? l) #f)
          ((proc (car (car l))) (car l))
          (else (loop (cdr l))))))

(define (member obj list . cmp)
  (if (not (list? list))
      (assertion-violation 'member "not a proper list" list))
  (let ((eq (if (null? cmp) equal? (car cmp))))
    (let loop ((l list))
      (cond ((null? l) #f)
            ((eq obj (car l)) l)
            (else (loop (cdr l)))))))

(define (assoc obj alist . cmp)
  (if (not (list? alist))
      (assertion-violation 'assoc "not a proper list" alist))
  (let ((eq (if (null? cmp) equal? (car cmp))))
    (let loop ((l alist))
      (cond ((null? l) #f)
            ((eq obj (car (car l))) (car l))
            (else (loop (cdr l)))))))

(define (cons* first . rest)
  (if (null? rest)
      first
      (cons first (apply cons* rest))))
