;;; string 模块测试：OCaml String 风格的新函数
(require 'string)

;;; string-upcase / string-downcase
(check "ABC" (string-upcase "abC"))
(check "abc" (string-downcase "AbC"))
(check "" (string-upcase ""))
(check "123" (string-upcase "123"))
(check "a-b" (string-downcase "A-B"))

;;; string-capitalize / string-uncapitalize
(check "Hello" (string-capitalize "hELLO"))
(check "Hello" (string-capitalize "hello"))
(check "" (string-capitalize ""))
(check "A" (string-capitalize "a"))
(check "hello" (string-uncapitalize "Hello"))
(check "hello World" (string-uncapitalize "Hello World"))
(check "" (string-uncapitalize ""))

;;; string-concat（与 string-join 等价，参数顺序相反）
(check "a-b-c" (string-concat "-" '("a" "b" "c")))
(check "" (string-concat "-" '()))
(check "solo" (string-concat "-" '("solo")))
(check "a-b-c" (string-concat "-" '("a" "b" "c")))

;;; string-index
(check 0 (string-index "abc" #\a))
(check 2 (string-index "abc" #\c))
(check #f (string-index "abc" #\z))
(check #f (string-index "" #\a))

;;; string-map
(check "ABC" (string-map char-upcase "abc"))
(check "" (string-map char-upcase ""))
(check "xyz" (string-map (lambda (c) c) "xyz"))

;;; string-iteri：用副作用把 (下标 字符) 收集到端口里
(check "0:a,1:b,2:c,"
       (let ((p (open-output-string)))
         (string-iteri (lambda (i c)
                         (display i p)
                         (display ":" p)
                         (display c p)
                         (display "," p))
                       "abc")
         (get-output-string p)))
(check "" (let ((p (open-output-string)))
            (string-iteri (lambda (i c) (display c p)) "")
            (get-output-string p)))

;;; string-fold
(check "cba" (string-fold (lambda (acc c) (string-append (string c) acc)) "" "abc"))
(check 3 (string-fold (lambda (acc c) (+ acc 1)) 0 "abc"))
(check "" (string-fold (lambda (acc c) (string-append acc (string c))) "" ""))

;;; string-for-all
(check #t (string-for-all char-alphabetic? "abc"))
(check #f (string-for-all char-alphabetic? "ab1"))
(check #t (string-for-all char-alphabetic? ""))

;;; string-exists
(check #t (string-exists char-numeric? "ab1"))
(check #f (string-exists char-numeric? "abc"))
(check #f (string-exists char-numeric? ""))

;;; string-repeat
(check "ababab" (string-repeat "ab" 3))
(check "" (string-repeat "ab" 0))
(check "" (string-repeat "" 5))
(check "x" (string-repeat "x" 1))
;;; 大 n 的正确性（长度 + 内容抽样，原 O(n^2) 实现在此规模下也明显变慢）
(check 2000 (string-length (string-repeat "ab" 1000)))
(check "ab"
       (substring (string-repeat "ab" 1000) 1998 2000))

;;; string-join
(check "a-b" (string-join '("a" "b") "-"))
(check "a-b-c" (string-join '("a" "b" "c") "-"))
(check "" (string-join '() "-"))
(check "solo" (string-join '("solo") "-"))
(check "ab" (string-join '("a" "b") ""))
(check "-a-" (string-join '("" "a" "") "-"))
(check "a, b, c" (string-join '("a" "b" "c") ", "))
(check 3999 (string-length
              (string-join (let loop ((i 0) (acc '()))
                             (if (= i 1000)
                                 acc
                                 (loop (+ i 1) (cons "abc" acc))))
                           "-")))

;;; string-contains?
(check 2 (string-contains? "hello" "ll"))
(check #f (string-contains? "hello" "zz"))
(check 0 (string-contains? "hello" ""))
(check 0 (string-contains? "" ""))
(check #f (string-contains? "" "a"))
(check #f (string-contains? "ab" "abc"))
(check 2 (string-contains? "aaab" "ab"))
(check 0 (string-contains? "aaaa" "aa"))
(check 0 (string-contains? "abc" "abc"))
