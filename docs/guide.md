# scheme-rs 使用指南

R5RS Scheme 解释器。启动：`cargo run` 进入 REPL，`cargo run -- file.scm` 执行文件。

REPL 特性：`In [n]:` 编号提示符、多行编辑（括号未闭合回车自动续行，可
跨行修改，历史整体召回）、Tab 补全、语法高亮
（`--no-highlight` 关闭）、实时错误提示（词法错误与顶层未绑定符号以
暗灰色文字显示在光标后，`--no-hint` 关闭）、历史记录持久化、
`(exit)` 或 Ctrl-D 退出、Ctrl-C 丢弃当前输入。

## 特殊形式

`quote 'x` `quasiquote \`x`（`,` `,@`）`lambda` `define` `set!` `if`
`begin` `let` `let*` `letrec`（含 named-let）`cond`（`else` `=>`）
`case`（含 `=>`）`and` `or` `do` `delay`/`force` `define-syntax`
`let-syntax` `letrec-syntax`（完整 syntax-rules，卫生宏）

```scheme
(define (fact n) (if (= n 0) 1 (* n (fact (- n 1)))))
(let loop ((i 0) (acc '())) (if (= i 5) (reverse acc) (loop (+ i 1) (cons i acc))))
(define-syntax swap! (syntax-rules () ((_ a b) (let ((t a)) (set! a b) (set! b t)))))
```

## 数字

精确整数（无界 BigInt）/ 精确分数 / 浮点，自动传染；进制与精确性前缀
`#b #o #d #x #e #i` 可组合。

`+ - * /` `=` `<` `>` `<=` `>=` `quotient remainder modulo` `gcd lcm`
`numerator denominator` `floor ceiling truncate round rationalize`
`expt sqrt abs max min` `exact->inexact inexact->exact`
`number->string string->number`（支持 radix）`zero? positive? negative?`
`odd? even? exact? inexact? number? complex? real? rational? integer?`
`exp log sin cos tan asin acos atan`

```scheme
(/ 6 4)        ; => 3/2      精确分数
(+ 1/3 0.5)    ; => 0.833…   精确遇浮点则浮点
#e1.5          ; => 3/2      #e 强制精确
(sqrt 16)      ; => 4        完全平方得精确整数
(number->string 255 16)       ; => "ff"
```

## 等价谓词

`eq?`（同一对象）`eqv?`（值等价，数字/字符比较值）`equal?`（递归比较，
环形结构安全）

```scheme
(eqv? 1.0 1.0)         ; => #t
(equal? '(1 (2)) '(1 (2)))  ; => #t
```

## 点对与列表

`cons car cdr` `set-car! set-cdr!` `caar`…`cddddr`（全部 28 个）
`null? pair? list?`（环形安全）`list length append reverse`
`list-tail list-ref` `memq memv member` `assq assv assoc`

```scheme
(append '(1 2) '(3))   ; => (1 2 3)
(assq 'b '((a . 1) (b . 2)))  ; => (b . 2)
```

## 符号 / 字符 / 字符串 / 向量

`symbol? symbol->string string->symbol`

`char? char=? char<? …`（含 `char-ci=` 系列）`char-alphabetic?`
`char-numeric? char-whitespace? char-upper-case? char-lower-case?`
`char->integer integer->char char-upcase char-downcase`

`string? make-string string string-length string-ref string-set!`
`string=? string<? …`（含 `-ci` 系列）`substring string-append`
`string->list list->string string-copy string-fill!`

`vector? make-vector vector vector-length vector-ref vector-set!`
`vector->list list->vector vector-fill!`

```scheme
(string-append "hi" "-" "there")  ; => "hi-there"
(vector-ref #(a b c) 1)           ; => b
```

## 控制

`procedure? apply map for-each`（多表、call/cc 安全）
`call/cc call-with-current-continuation`（多射续延）
`values call-with-values` `dynamic-wind` `eval`
`scheme-report-environment null-environment interaction-environment`

```scheme
(map + '(1 2) '(10 20))                 ; => (11 22)
(call/cc (lambda (k) (+ 1 (k 42))))     ; => 42
(call-with-values (lambda () (values 1 2)) +)  ; => 3
```

## I/O

`input-port? output-port? current-input-port current-output-port`
`open-input-file open-output-file close-input-port close-output-port`
`read read-char peek-char eof-object? char-ready?`
`write display newline write-char flush-output` `load`
`call-with-input-file call-with-output-file`
`with-input-from-file with-output-to-file`
`open-input-string open-output-string get-output-string call-with-output-string`
`error`

```scheme
(call-with-output-string (lambda (p) (write '(1 "a") p)))  ; => "(1 \"a\")"
(load "util.scm")   ; REPL 中成功会打印 ; loaded util.scm
```

## 扩展（非 R5RS，详见 extensions.md）

`runtime` `current-milliseconds` `random random-seed`
`cd current-directory` `file-exists? delete-file`
`pretty-print` `trace untrace`

```scheme
(random-seed 42) (random 100)   ; 可复现随机数
(trace 'fact) (fact 3) (untrace 'fact)   ; 打印调用轨迹
```

模块库（需主动加载，见 extensions.md）：

- `(require 'list)` / `(require 'string)` — 列表/字符串工具，含 OCaml
  `List`/`String` 风格函数（`filter-map mapi init split merge`
  `string-map string-fold` 等）
- `(require 'option)` / `(require 'result)` — 可空值与错误值（OCaml 风格）
- `(require 'vector)` / `(require 'stream)` — 向量工具与惰性流
- `(require 'map)` / `(require 'set)` — 有序映射与集合
- `(require 'format)` / `(require 'buffer)` — 格式化与字符串缓冲

各模块的完整函数清单见 extensions.md。

```scheme
(require 'list)
(sort '(3 1 2) <)           ; => (1 2 3)
(reduce + 0 (iota 100))     ; => 4950
```

## REPL 专属

- `(time expr)` — 计时并打印 `; time: X.XXX ms`
- `(load "path")` — 成功打印 `; loaded path`
- `(unload "path")` / `(reload "path")` — 回滚/重载一次 load（只回滚命名
  空间绑定，文件副作用不撤销）
- `(view)` — 高亮显示本会话所有求值成功的顶层定义
- `(view 'name)` — 只看某个定义（含重定义历史中的最新版本）
- `(view "path")` — 高亮显示文件内容
- `(exit)` — 退出

## 调试器

独立程序 `scheme-rs-dap`（`cargo build` 后位于 `target/debug/`）：

```bash
scheme-rs-dap program.scm   # 交互式终端调试器：停住后可输入命令或直接求值 Scheme 表达式
scheme-rs-dap               # DAP 适配器（stdio），供编辑器/IDE 接入
```

终端命令：`break LINE|NAME [if EXPR]`（行断点或函数断点，行号会自动对齐到
下一条可执行表达式）、`tbreak LINE [if EXPR]`（一次性临时断点）、
`until [LINE]`、`dprintf LINE FMT`（不停止的日志点，`{EXPR}` 插值）、
`condition ID [EXPR]`（设置/清除断点条件）、`ignore ID [COUNT]`（忽略
接下来 COUNT 次命中，0 清除）、`enable ID` / `disable ID`、
`delete [ID|LINE]`、`info breakpoints|locals|globals|frame|stack|display`、
`continue`、`next`、`step`、`step-expr`/`sx`（子表达式级步进）、`finish`、
`backtrace`（尾调用标记）、`calls [N]`（有界调用历史）、`frame N`、`up`/`down`、
`locals`/`ls`、`globals`、`print EXPR`、`pp EXPR`（Scheme pretty-printer）、
`eval EXPR`、`expand [EXPR]`/`ex`（`syntax-rules` 宏展开）、`inspect EXPR`
（嵌套结构美化打印）、`display EXPR` / `undisplay [N]`（每次停住自动打印）、
`list [LINE|-]`（连续翻页/回退）、`longlist [LINE]`/`ll`（更大窗口）、
`where`、`winds`（dynamic-wind 链）、`capture [NAME]` / `resume NAME VALUE`
（续延捕获与多shot恢复）、`run`、`quit`、`help [COMMAND]`。
支持命令补全、行内提示、语法高亮、多行输入与历史（`--no-hint`/
`--no-highlight` 关闭）；TTY 下输出（调用栈、源码、变量等）带颜色，
`--no-color` 或环境变量 `NO_COLOR` 关闭。

本地按 PID attach（类似 `gdb attach PID` / `rdbg --attach`，Unix）：

```bash
./target/release/scheme-rs long_running.scm &   # 自动创建 $XDG_RUNTIME_DIR/scheme-rs-attach-<pid>.sock（或 $TMPDIR/scheme-rs-<uid>/...；0600）
./target/release/scheme-rs-dap --attach <PID>    # 终端/编辑器用 stdio DAP 接入该进程
```

`scheme-rs-dap --attach PID` 作为适配器命令配置在编辑器中即可（例如
nvim-dap：`args = { "--attach", tostring(config.pid) }`；同时带 `--stdio` 也兼容）。
目标解释器默认只创建端点（不安装求值 hook）；客户端 attach 后在下一条求值处
创建会话、下发预置断点并暂停（reason=pause），断点/步进/栈/变量/求值全部可用；
即使当前代码是宏展开/脱糖生成、没有源码 span（例如 `do` 循环），也会在下一次
求值暂停（此时位置可能显示为未知/line 0）。首次暂停可能只有当前帧，之后会记录
调用栈。`disconnect` 只 detach，目标进程继续执行。可用 `SCHEME_RS_NO_ATTACH=1`
禁用端点；端点位于 `$XDG_RUNTIME_DIR` 或 `$TMPDIR/scheme-rs-<uid>/`（0700 目录，
socket 0600），`--attach` 客户端会依次尝试这两个候选位置；REPL 暂不支持。每个
进程仅一次 attach 会话（detach 后端点关闭）。

远程 attach（类似 `debugpy --listen` / `rdbg --open`）：

```bash
scheme-rs-dap --listen 127.0.0.1:12345 program.scm   # 启动等待客户端 attach 的解释器
scheme-rs-dap --listen 12345 program.scm             # 仅端口，默认绑定 127.0.0.1
scheme-rs-dap --listen 127.0.0.1:12345               # 不预载程序，客户端 launch 指定 program
```

客户端直接连接该 TCP 端口并发送 DAP `initialize` → `attach`（或远程
`launch`）→ `setBreakpoints` → `configurationDone`。例如 nvim-dap（服务端已用 `--listen ... program.scm` 预载程序时）：

```lua
local dap = require("dap")
dap.adapters.scheme_rs_server = function(cb, config)
  cb({ type = "server", host = config.host or "127.0.0.1", port = config.port })
end
dap.configurations.scheme = {
  {
    type = "scheme_rs_server",
    request = "attach",
    name = "Attach to scheme-rs-dap --listen",
    host = "127.0.0.1",
    port = 12345,
    stopOnEntry = false,
  },
  {
    type = "scheme_rs_server",
    request = "launch",   -- 服务端未预载程序：远程 launch 指定 program
    name = "Remote launch via scheme-rs-dap --listen",
    host = "127.0.0.1",
    port = 12345,
    program = "${file}",
  },
}
```

DAP 支持 launch/restart、行/条件/命中次数断点（含行号对齐）、函数断点
（setFunctionBreakpoints）、日志点、异常断点（`uncaught`；`all` 含
Scheme `guard` 捕获的错误）、单步、pause、stackTrace、scopes/variables
（含 record/hashtable 展开）、evaluate、setVariable、completions、
exceptionInfo（details）、loadedSources 与 output 事件。完整调研、设计和
协议映射见 [dap-debugger.md](dap-debugger.md)。

## 杂项

`not boolean?`

## 已知限制（有意）

复数省略（负数 `sqrt` 报错）；`char-ready?` 恒 `#t`；报错不含源码位置。
完整清单见 [r5rs-compliance.md](r5rs-compliance.md)。
