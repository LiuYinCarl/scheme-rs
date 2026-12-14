# R6RS 支持计划（测试先行）

本文件是 scheme-rs 增加 R6RS 支持的总计划。原则：**进度以语料通过率
为准，不以"看起来实现了"为准**；测试先行，实现逐步推高通过率，且
R5RS 现有行为全程保持全绿。

## 目标与判定标准

目标是"能正确运行大部分 R6RS 程序"，判定标准是
`tests/scm/r6rs/upstream/` 三个语料的通过率：

| 语料 | 内容 | 断言数（约） |
|---|---|---|
| `r6rs.scm` | R6RS 报告正文全部示例，按章节分组 | 579 |
| `r6rs-lib.scm` | R6RS 标准库报告全部示例，按库分组 | 388 |
| `r6rs-more.scm` | `syntax-case`/`library`/卫生边界的实现级回归 | 104 |

来源、许可、适配方式见 [../tests/scm/r6rs/README.md](../tests/scm/r6rs/README.md)。
标准文档（PDF + 可 grep 的 LaTeX/HTML 源码）用
`bash scripts/fetch-r6rs-refs.sh` 下载到 `references/r6rs/`（gitignore）。

不是目标的东西：

- 不追求成为 R6RS 的"参考实现"：库的完整度按语料覆盖为准，边缘情形
  按报告措辞实现，不做报告没要求的扩展；
- 不为性能做专门优化；R6RS 只要求语义正确，现有的显式续延机不变；
- 不破坏 R5RS：R6RS 是第二种语言模式，R5RS 的默认行为、三套套件与
  15 个真实程序必须一直全绿。

## 现状差距

已具备、可直接复用的部分（这是起点好的原因）：

- 显式续延机：正确尾调用、multi-shot `call/cc`、`dynamic-wind`
  的 common-tail 算法（`src/eval.rs`）；
- 卫生 `syntax-rules`、重命名解析（`src/syntax_rules.rs`、`src/env.rs`）；
- 数字塔的精确整数/有理数、`exact?`/`inexact?` 传染规则
  （`src/number.rs`）；
- 测试基础设施：进程内求值、字符串端口捕获、白名单/基线机制
  （`tests/r5rs_suites.rs`、本计划的 harness）。

缺口按影响排序：

| 缺口 | 位置 | 规模 |
|---|---|---|
| 库系统（`library`/`import`/`export`/import set） | `src/env.rs`、`src/builtins.rs` 的 `require` | 大 |
| `syntax-case` 与语法对象 | `src/syntax_rules.rs`、`src/value.rs` | 大 |
| 条件与异常（`raise`/`guard`/`condition` 体系） | `src/eval.rs` 的错误模型 | 大 |
| R6RS I/O（transcoder、bytevector 端口、自定义端口） | `src/port.rs` | 大 |
| 数字塔补全（复数、`div/mod`、`fx`/`fl`/bitwise） | `src/number.rs`、`src/builtins.rs` | 中 |
| 记录、哈希表、枚举 | 新 `Value` 变体 | 中 |
| 词法/读取器（大小写、`#vu8`、`#\x..`、`#\|..\|#`、`#;`） | `src/reader.rs` | 中 |
| 核心派生形式（`letrec*`、`case-lambda`、`let-values`…） | `src/eval.rs` | 小 |
| Unicode 字符串/字符 | `src/builtins.rs` + 依赖 | 中 |

## 语言模式与兼容性策略

R6RS 与 R5RS 有几处**不可共存**的差异，必须显式分模式，不能偷偷改默认：

1. **大小写**：R6RS 标识符大小写敏感；现行 reader 按 R5RS 折叠小写
   （`docs/r5rs-compliance.md` 已记录该取舍）。两者只能一模式一个。
2. **body 内的 define**：R6RS 是 `letrec*`（从左到右逐个赋值），R5RS
   是 letrec 语义（全部求值完再统一赋值）。现行 `BodyInit` 是后者，
   R5RS pitfall 1.x 依赖它，不能改默认。
3. **绑定面**：R6RS 顶层程序只有一个 `(import ...)`，绑定来自库；
   现在是一个全局环境 + `require` 磁盘加载。

方案：引入 `Dialect { R5rs, R6rs }`。

- 选择方式：源文件首行 `#!r6rs`；CLI `--r6rs`；`.sls` 后缀；
  REPL 提供切换命令（细节在 P1 定）。
- reader 接收选项（大小写、扩展词法），不再读线程全局开关；
- `read`/`get-datum` 等运行时读取沿用**当前程序**的模式；
- body 语义按 dialect 选择 `BodyInit` 的 sequential 标志；
- `import` 在 R6RS 模式下解析为真正的库导入，R5RS 模式的 `require`
  保持现状。

## 阶段划分

每阶段结束必须 `bash scripts/test.sh` 全绿，并更新 `baseline/`。验收
一律写成语料里的章节名，避免"感觉差不多了"。

### P0 基础设施（已完成，提交 `e6ddbef`）

- 标准文档落盘 + 可复现下载脚本（带 sha256 校验）；
- 语料 vendor（逐字，附许可与来源）；
- `prelude.scm` harness + 基线棘轮 + selftest；
- 本计划书。

验收：`r6rs_harness_selftest` 全过；三个语料报告 `0/N`（reader 未就绪
属预期），R5RS 全套不受影响。

### P1 词法与读取器（已完成）

- `Dialect`/`ReadOptions` 贯通 reader、`read`、REPL、CLI；
- R6RS 大小写敏感；
- `#| ... |#`（可嵌套）、`#;`、`#vu8(...)`、`#\xHH`、`#\xNNNN;`、
  `\xNN;` 字符串转义、`|...|` 标识符、`+inf.0`/`-inf.0`/`+nan.0`、
  `#!r6rs`；
- body 语义切换 + `letrec*`。

验收：R6RS 词法全部就绪；`r6rs.scm` 除复数字面量（归 P3）外可完整读出。

已完成：`Dialect` 与 `ReadOptions`、大小写敏感、`#!r6rs`（CLI `--r6rs`、
`.sls` 后缀自动启用）、块/数据注释、`[ ]`、`|...|`、R6RS 字符名与
`#\x...`、字符串转义与行延续、`#'`/`` #` ``/`#,`/`#,@`、`s|f|d|l`
指数标记与 `<mantissa width>`（`1.1|53`）、`#vu8(...)` 与完整的
`(rnrs bytevectors)` 核心过程、`letrec*`，以及 R6RS body 的内部 define
采用 letrec* 语义（R5RS 仍是批量赋值，pitfall 套件保持通过）。REPL 的
输入校验/提示/加载记录也按 `Env` 上的方言读取。

注：R6RS 报告里没有 `#!eof`（它不是标准词法），故不实现。`r6rs.scm`
目前读到 `3+4i`（复数，P3）为止。

### P2 核心表达式与派生形式（已完成）

- `letrec*`、`when`、`unless`、`case-lambda`、`let-values`、
  `let*-values`、`define-values`、`assert`、`(rnrs control)` 的 `do`；
- 多值在 body/顶层 define 中的语义。

验收：`r6rs.scm` 的 11.4/11.5/11.16–11.18 段通过。

已实现全部形式（`letrec*` 见 P1）。语料验收要等 P3 解决 `3+4i` 复数字面量
之后才能越过 11.7 读到 11.16–11.18 段。

另补齐了 R6RS 的 quasiquote 语义（report §11.17）：多操作数
`(unquote e ...)` / `(unquote-splicing e ...)` 按元素插入（splicing 时
拼接列表），以及嵌套的 `,,@x` 会把内层 splice 的元素变成外层 `unquote`
的多个操作数。R5RS 模式仍是单操作数，"多操作数即 malformed"的行为由
dialect 分派（`tests/r6rs_quasiquote.rs`）。

body 处理按 report §10 的展开过程实现：内部 `define` 现在会为后续 form
遮蔽同名的外层关键字/宏（例如 `(define lambda list)` 之后的 `(lambda x x)`
是对 `list` 的调用），并且会检测"定义绑定的标识符此前已被用来确定某个
更早 form 的含义"这一限制（报告要求按语法违规处理）。R6RS body 用一个
body 局部环境承载定义占位与宏重命名，保证宏模板里的自由标识符解析到与
运行时相同的 location（`tests/r6rs_core.rs` 的
`expansion_process_restriction_is_a_syntax_violation` 等）。

词法/常量语义也按报告收口：R6RS 下 `#(...)` 是向量的外部表示、不是表达式
（必须 `quote`），`#vu8(...)` 才是表达式；`quote` 得到的向量是常量，
`vector-set!`/`vector-fill!` 改动常量按 `&assertion` 处理（`Value::Vector`
现在带 immutable 标志，`crate::value::freeze_literals`）。R5RS 模式不变。

### P3 数字塔（已完成）

- 复数（`make-rectangular` 等）与实数的完整谓词/运算；
- `div`/`mod`/`div0`/`mod0`/`div-and-mod`/`exact-integer-sqrt`；
- `(rnrs arithmetic fixnums)`、`flonums`、`bitwise`；
- `+inf.0`/`+nan.0` 打印与比较。

验收：`r6rs-lib.scm` 第 3/4 章通过。

已完成：复数的表示（`Value::Complex`，实部/虚部各为实数；**精确零虚部
规范化掉**，以区分 `(real? -2.5+0i)` 与 `(real? -2.5+0.0i)`）、直角/极坐标
字面量与打印、`real?`/`real-valued?`/`rational?`/`integer?` 等类型谓词、
`+ - * / =`、`make-rectangular`/`make-polar`/`real-part`/`imag-part`/
`magnitude`/`angle`/`exact`/`inexact`、复数的 `sqrt`/`exp`/`log`/`expt`、
`div`/`mod`/`div0`/`mod0`/`div-and-mod`/`div0-and-mod0`/
`exact-integer-sqrt`、`finite?`/`infinite?`/`nan?`，以及
`eqv?` 区分 `+0.0`/`-0.0` 与 `+inf.0`/`+nan.0` 打印。

另已完成三个算术库（`src/rnrs_arith.rs`）：`(rnrs arithmetic bitwise)`
全部过程、`(rnrs arithmetic fixnums)`（fixnum 定义为 64 位精确整数，
溢出报实现限制，含 `fx+/carry` 等三组进位过程）、
`(rnrs arithmetic flonums)` 全部过程。

已知（报告允许的）偏差：

- `(* 0 +inf.0)`、`(* 0 +nan.0)`、`(* 1.0 0)` 返回 IEEE 结果；
  R6RS 11.7.4.3 明确允许"精确 0"或 IEEE 两种结果，本实现选后者。
- `(magnitude 1.1@2.2)`/`(angle 1.1@2.2)` 因内部用直角坐标存储而不保证
  与输入完全相等（要精确需按极坐标存储复数值）。
- `(expt 0 -5)` 报除零错误（R5RS 语义），而报告该情形是 unspecified。

另补齐：`boolean=?`/`symbol=?`；`rationalize` 在任一参数为无穷时的 degenerate
区间按报告示例处理（`(rationalize +inf.0 3)` → `+inf.0`、`(rationalize 3
+inf.0)` → `0.0`、双无穷 → nan）。

### P4 库系统（已完成）

- `library` 形式、`export`、`import`（`only`/`except`/`prefix`/`rename`）、
  import set 与版本；
- `(rnrs ...)` 库清单，先本地实现后按需 Scheme 化；
- 一等环境 + `(rnrs eval)` 的 `eval`；
- 删除 P0 的 no-op `import` stub。

验收：上游文件的 `import` 行不再需要 stub；`r6rs.scm` 全部章节可跑。

已完成（`src/library.rs`）：`library` 形式、`export`/`(rename ...)` 导出、
`import` 与四种 import set（`only`/`except`/`prefix`/`rename`）、按名字
解析库、从磁盘加载 `foo/bar.sls`（含循环依赖检测）、导入绑定共享 location
（库内部 `set!` 对导入方可见）、宏可导出且保持卫生。harness 的
`(test-lite)` 已改成真正的库，`(core)` 作为标准环境别名注册，no-op
`import` stub 已删除；语料现在真的在跑 `(import (core) (test-lite))`。

已知偏差（待 P4 收尾）：

- 所有 `(rnrs X)` 子库目前都 re-export 整个标准环境，尚未按报告拆分每个
  库的导出清单（`(rnrs base)` 与 `(rnrs unicode)` 现在导出相同集合）。
- R6RS 模式顶层环境预置了 `(rnrs)` 绑定，相当于隐式 `(import (rnrs))`；
  "未导入即未绑定"的严格校验尚未实施。
- 库版本引用（`(rnrs base (6))`）只参与名字匹配，不做版本校验。
- `(rnrs eval)` 暂用现有的 `eval`/`environment`，未提供真正的一等环境
  以 import set 构造。
- `for` import set 的 phase level 被接受但忽略（所有子库都 re-export 整个
  标准环境）。
- **库体**（`library` 的顶层）允许用 `define`/`define-syntax` 遮蔽自己
  import 进来的绑定（程序顶层仍按报告禁止）。这是为了跑通 Ypsilon 语料里
  自造 `define-values`/`define-record-type` 的库；严格 R6RS 会把库内
  "导入 + 定义同名"判为冲突。

收尾完成：每个 `(rnrs X)` 子库按报告各章的导出清单拆分
（`src/library_exports.rs`，由报告 HTML 收割生成，26 库 1297 项），
库体内"未导入即 unbound"对过程绑定生效；内建派生形式（guard/
case-lambda/let-values/define-values/assert/case/identifier-syntax/
define-condition-type/define-enumeration/define-record-type）展开里
引用的过程绑定改经 `core_ref` 卫生锚定标准环境，窄导入下照常工作。
关键字（guard/do/with-syntax 等）仍按名字解析，关键字级别的导入
严格性未实施（见 compliance 文档）。

### P5 记录、哈希表、枚举（已完成）

- `define-record-type` 全套（描述符、构造器描述符、继承、`sealed`/
  `opaque`/`nongenerative`）；
- `(rnrs hashtables)`（含自定义 hash/等价）；
- `(rnrs enums)`。

验收：`r6rs-lib.scm` 第 5/6/7 章通过。

已完成记录三库（`src/records.rs` + `src/prelude/records.scm`）：

- `(rnrs records procedural)`：`make-record-type-descriptor`、
  `make-record-constructor-descriptor`、`record-constructor`、
  `record-predicate`、`record-accessor`、`record-mutator`；
- `(rnrs records syntactic)`：`define-record-type` 的全部子句
  （`fields` 显式/隐式命名、`parent`、`parent-rtd`、`protocol`、
  `sealed`、`opaque`、`nongenerative`），协议按报告语义调用；
- `(rnrs records inspection)`：`record?`、`record-rtd`、类型名/父/uid/
  generative?/sealed?/opaque?/field-names/field-mutable?。

实现要点：RTD 存自身字段，实例把所有父类字段展平存放；协议用 Scheme
胶水（`src/prelude/records.scm`）实现，所以协议是普通的一等过程；子类型
构造通过"先按父构造器造记录、再 `%%record-extend!` 追加自身字段"完成。
另外补了语料需要的 `unspecified?`，并让 `write` 记录时打印字段值
（Ypsilon 风格，R6RS 未规定记录的外部表示）。

另已完成：

- `(rnrs hashtables)`（`src/hashtable.rs` + `src/prelude/hashtables.scm`）：
  `make-eq/eqv/equal-hashtable`、`make-hashtable`、`hashtable?`/`ref`/
  `set!`/`delete!`/`contains?`/`size`/`keys`/`entries`/`update!`/`copy`/
  `clear!`/`mutable?`/`equivalence-function`/`hash-function` 与
  `equal-hash`/`string-hash`/`string-ci-hash`/`symbol-hash`。原生
  eq/eqv/equal 表在 Rust；自定义 hash/equiv 的表是 Scheme 关联表，
  等价过程通过求值器正常调用（测试用"按字符串长度等价"锁定）。
  已知取舍：条目按插入顺序线性扫描（O(n)），尚未做真正的哈希分桶。
- `(rnrs enums)`（`src/prelude/enums.scm` + `define-enumeration` 特殊形式）：
  `make-enumeration`、`enum-set-universe/indexer/constructor`、
  `enum-set->list`、`enum-set-member?/subset?/=?`、
  `enum-set-union/intersection/difference/complement/projection`。

### P6 条件与异常（已完成）

- `condition`/`condition-type`/`define-condition-type` 与标准条件类；
- `raise`、`raise-continuable`、`with-exception-handler`、`guard`；
- 错误模型从 `Result<_, String>` 改为可处理的条件对象；
- 抛出时 `dynamic-wind` 的 after 必须执行，`guard` 能续行。

验收：全部 `test-*-violation` 断言通过，且 harness 收紧到校验条件类型。

已完成（`src/conditions.rs` + `src/prelude/conditions.scm`）：

- 条件对象：复合条件（`Value::Condition`）、`condition`、`condition?`、
  `simple-conditions`、`condition-predicate`、`condition-accessor`；
- `define-condition-type`（含父类型、字段、条件感知的谓词/访问器）与全部
  标准条件类型（`&condition`/`&warning`/`&serious`/`&error`/`&violation`/
  `&assertion`/`&irritants`/`&who`/`&non-continuable`/`&lexical`/`&syntax`/
  `&undefined` 以及 `&i/o` 层次结构）；
- `raise`、`raise-continuable`、`with-exception-handler`、`guard`；
- `assertion-violation`、`syntax-violation`；`error` 保持 R5RS 语义。

内部错误现在是**可捕获的**：`src/error.rs` 给参数/类型错误（`&assertion`）、
宏展开错误（`&syntax`）、datum 词法错误（`&lexical`）、I/O 错误打分类标记，
`run` 出错时把错误转成对应条件并交给最内层 Scheme handler（`guard` 的
escape 续延天然生效）。`print_trace` 和对外错误文本会剥掉标记。

已知取舍：

- 带外（Rust）错误被路由到 handler 时已丢失机器的 dynamic-wind 环境，
  因此那种路径下 after thunk 不会重新执行（与既有 R5RS 文档一致）；
- handler 返回后 Rust 路径按"返回其值"处理（guard 总是 escape，不受影响）。

### P7 Unicode 字符串与字符（已完成）

- `string-upcase`/`downcase`/`foldcase`/`titlecase`（含
  `Straße → STRASSE`）、`char-general-category`、`char-title-case?`、
  `string-normalize-{nfd,nfc,nfkd,nfkc}`（引入 Unicode 数据依赖）。

验收：`r6rs-lib.scm` 第 1/2 章通过。

已完成（`src/unicode.rs` + `src/builtins.rs`，新增依赖
`unicode-normalization`/`unicode-general-category`/`unicode-casefold`）：

- 字符级**简单**大小写映射 `char-upcase`/`char-downcase`/`char-titlecase`/
  `char-foldcase`（`ß` 无单字符大写 → 保持 `ß`；`ς` → `Σ`/`σ`）；
  字符级 `char-ci=?` 系列改用简单折叠；
- 字符串级**完整**映射 `string-upcase`/`downcase`/`titlecase`/`foldcase`
  （`"Straße"` → `"STRASSE"`/`"strasse"`，`string-downcase` 实现 Unicode
  的 final-sigma 上下文规则，`string-titlecase` 按词边界处理撇号）；
- `char-title-case?`、`char-general-category`；`char-upper-case?`/
  `char-lower-case?` 改用 Lu/Ll 通用类别（`U+00AA` 是 Lo）；
- `string-normalize-nfd/nfc/nfkd/nfkc`；`string-ci=?` 系列改用完整折叠。

顺带（P5/P6 收尾）：`(rnrs lists)`（`for-all`/`exists` 返回最后一个真值/
第一个真值，与报告一致）、`(rnrs sorting)`。

### P8 I/O（已完成）

- transcode/编解码、bytevector 端口、`file-options`/`buffer-mode`；
- `(rnrs io ports)` 与 `(rnrs io simple)` 全量。

验收：`r6rs-lib.scm` 第 8 章通过。

已完成（`src/port.rs` + `src/builtins.rs` + `src/conditions.rs`）：

- side-by-side 端口：`open-bytevector-input-port`、`open-bytevector-output-port`
  （返回端口 + 提取过程）、`get-output-bytevector`；
- 字符/字节访问器：`get-char`、`lookahead-char`、`get-u8`、`lookahead-u8`、
  `put-char`、`put-u8`、`put-string`、`put-bytevector`、`get-string-n`、
  `get-bytevector-n`、`port-eof?`、`flush-output-port`、`close-port`、
  `call-with-port`；binary/textual 端口按报告 §8.3 严格划分；
- **转码层**：transcoder 的 codec（UTF-8/UTF-16/Latin-1，UTF-16 输入 BOM
  自动检测）参与字节↔字符解码与编码，eol-style 输入折叠/输出展开，
  error-handling-mode 的 ignore/replace/raise 两方向生效
  （`&i/o-decoding`/`&i/o-encoding`）；
- **自定义端口**：`make-custom-binary/textual-input/output(-input/output)-port`
  全部六个，`read!`/`write!`/`get-position`/`set-position!`/`close` 经
  `CustomPort` 求值机帧调用；`call-with-port` 的关闭钩子同样；
- `file-options` 的 no-create/no-fail/no-truncate 按 §8.2.2 生效，
  `&i/o-file-*` 细分条件带 filename/port 字段；
- transcoder：`native-transcoder`、`utf-8/utf-16/latin-1-codec`、
  `make-transcoder`（codec/eol/mode 校验）、`transcoder?`、
  `transcoded-port`（要求 binary 端口）、`port-transcoder`；
- 辅助语法 `(file-options ...)`、`(buffer-mode ...)`、`(eol-style ...)`、
  `(error-handling-mode ...)`；`open-file-input-port`/`open-file-output-port`/
  `open-file-input/output-port`（`no-truncate` 时保留原内容、定位到开头）。

已知取舍见 `docs/r6rs-compliance.md` 的 I/O 一节（UTF-16 输出无 BOM、
`read`/`get-datum` 在自定义端口上暂不支持、标准端口保持 textual）。

### P9 `syntax-case`（进行中）

- 语法对象/wrap，`syntax`/`quasisyntax`/`unsyntax`、
  `identifier-syntax`、`syntax-violation`；
- 现有 `syntax-rules` 保持兼容（可建立在同一语法对象之上）。

验收：`r6rs-more.scm` 的卫生/`syntax-case` 段通过。

已完成（`src/syntax_case.rs` + `src/eval.rs`/`src/syntax_rules.rs`）：

- 语法对象 `Value::Syntax`（datum + 词法环境 + 模式匹配树）；
- `quasisyntax`/`unsyntax`/`unsyntax-splicing`：把模板标识符做卫生重命名后
  复用 quasiquote 的求值机（`#,`/`#,@` 求值后插回），结果包成语法对象；
- R6RS body 里处于**定义上下文**的 `let-syntax`/`letrec-syntax`：先用其
  关键字绑定展开内层 body，若产生内部定义就折回外层 body（与外层定义同
  region）；表达式上下文仍走运行时的独立作用域（R5RS 行为不变）；
- `define-syntax` 支持**过程型 transformer**：展开时把宏用法包成语法对象交给
  过程，用 `MacroExpand` 帧接收返回的语法对象并继续求值；`syntax-case`
  用 `SyntaxCase`/`SyntaxFender` 帧求值输入、匹配（含字面量、`_`、ellipsis、
  **3 元 fender 子句**、点对 pattern）并在绑定模式变量的子环境中求值输出；
- `syntax` 模板展开（模式变量替换 + 其余标识符按当前环境重命名，保持卫生；
  ellipsis 按匹配树迭代）、`(... <template>)` 省略号转义（每层嵌套加一层
  转义，`(... ...)` 生成字面 `...`）、`with-syntax`、`syntax->datum`、`datum->syntax`、
  `identifier?`、`free-identifier=?`、`bound-identifier=?`、
  `generate-temporaries`（参数可为列表或包列表的语法对象）；
  另：`datum->syntax` 按 template-id 的词法环境给已绑定标识符附加上下文
  （未绑定的保持原样，既支持库内省又保留 `loop`/`break` 捕获）；
- **标识符宏**：在表达式位置（裸符号）也会展开；`identifier-syntax`（一元与
  `set!` 二元形式）、`make-variable-transformer` 与 `set!` 的变量 transformer
  分派；
- `let-syntax`/`letrec-syntax` 的绑定右值可以是过程型 transformer（`lambda`），
  与 `define-syntax` 一致；
- R6RS 模式下禁止重定义导入绑定（`define`/`define-syntax`），这既更符合
  报告，也避免用户重定义 `let`/`cond`/`case` 污染标准过程。

已知限制：

- body/库体内的**过程型 transformer**（`(define-syntax k (lambda ...))`）
  会在展开期求值并安装；其自由标识符用 `free_identifiers` 近似收集，供
  §10 限制判定（能区分 transformer 内部被 `let`/`lambda` 绑定的标识符）；
- `bound-identifier=?` 按（含卫生重命名的）符号身份比较，`free-identifier=?`
  在双方都未绑定时按原始名字比较；`eval` 接受语法对象（取其 datum，保留
  重命名）；
- `syntax-rules` 支持 `(syntax-rules <ellipsis> ...)` 自定义省略号，且显式
  指定的省略号标识符若在使用处被绑定则报语法违规（`...` 被局部绑定时只是
  失去省略号含义）；SRFI-149 的混合 rank 扩展（`(a b ...) ...`、
  `[Var ... Var2 ...] ...`）已支持：每层省略号只推进有效深度最大的一组
  模式变量，混合深度不再误报长度不匹配。显式省略号按符号同一性匹配、
  默认 `...` 按 free-identifier 匹配（Larceny 的 renamed ellipsis 系列
  依赖）；宏模板 quasiquote 输出的数据会剥掉卫生重命名。

已收口：

- **模式变量逃逸**：模式变量被嵌套 `define-syntax`/`let-syntax`
  transformer 引用时按 §12.4 报语法违规——对 transformer 右值做静态
  上下文检查（识别 `syntax`/`syntax-case`/`with-syntax`/`let`/`lambda`/
  `define` 等核心绑定结构；`syntax-rules` 整个 spec 跳过，模式位置是
  绑定不是引用）。输出表达式里裸引用模式变量仍然合法（§12.3，求值得到
  匹配到的语法对象）；
- **局部 variable transformer**：body 与 `let-syntax` 里的
  `define-syntax name (identifier-syntax ...)` 与顶层一致地解包
  `make-variable-transformer`（`sc cnv 3`）；
- 列表过程（`find`/`for-all`/`exists`/`filter`/`partition`/`fold-left`/
  `fold-right`/`memp`）对语法对象参数只剥外层包装、保留元素级语法对象
  与重命名（sweet-macros，Ypsilon issue 54）。

### P10 收尾

- `(rnrs r5rs)` 兼容库、`(rnrs programs)` 的 `command-line`/`exit`、
  `(rnrs files)`、`(rnrs sorting)`；
- 三个语料全部通过并锁进基线；
- 文档：`docs/r6rs-compliance.md`、`docs/r6rs-plan.md` 进度与取舍同步，
  README 更新语言模式说明。

已完成：`(rnrs files)`（`file-exists?`/`delete-file`/`open-file-*`）、
`(rnrs sorting)`（`list-sort`/`vector-sort`/`vector-sort!`）、
`(rnrs programs)`（`command-line`、`exit`）都已就位。剩余是若干
`syntax-case` 边缘语义（宏模板生成的内层 `syntax-rules` 同时出现替换进来的
`...` 与改名的 `...`，见 compliance 文档）与"子库导出拆分"（见上）。

## 测试与 CI 策略

- 普通 `cargo test` 即跑 R6RS 语料；`baseline/` 是"不许退化"的棘轮，
  新增通过用 `R6RS_BLESS=1 cargo test --test r6rs_suites` 收进基线；
- 每次 vendor 更新必须改 `# fnv1a64`，改语料与改基线在同一次提交里
  可审阅；
- 语料按顶层 form 逐条求值，一条失败不拖垮整份文件；读取失败会明确
  报告"corpus not readable yet"，绝不把 0 通过伪装成通过；
- violation 断言在 P6 之前只允许失败，harness 不把"没有异常"判为通过。

## 风险

| 风险 | 说明 | 缓解 |
|---|---|---|
| 库系统与现有全局环境冲突 | `GLOBAL_ENV` 是 ambient authority，`eval`/`load` 都依赖它 | P4 一并改为显式环境传递 |
| `syntax-case` 重构宏系统 | 现有卫生是重命名式，无语法对象 | P9 放最后；先保证 `syntax-rules` 回归 |
| 条件系统改动错误模型 | `run` 现在直接返回字符串错误 | P6 集中改，之前不动错误路径 |
| 大小写模式切换波及现有代码 | reader/`read`/`string->symbol` 行为 | P1 一次性贯通并加回归 |
| 语料来自实现（含实现级回归） | `r6rs-more.scm` 有 Ypsilon 特有行为 | 该语料单独基线，允许最后完成 |

## 进度跟踪

| 阶段 | 状态 | 备注 |
|---|---|---|
| P0 基础设施 | 已完成 | 文档/语料/harness/计划书落地（`e6ddbef`） |
| P1 词法与读取器 | 已完成 | reader 词法/bytevector/letrec*/body/REPL；复数字面量归 P3 |
| P2 核心派生形式 | 已完成 | 形式已实现；语料验收待 P3 越过复数字面量 |
| P3 数字塔 | 已完成 | 复数/除法族/fx/fl/bitwise 全部落地 |
| P4 库系统 | 已完成 | 机制/import set/磁盘加载/`for`/`environment`；子库导出清单按报告拆分（library_exports.rs） |
| P5 记录/哈希表/枚举 | 已完成 | 记录三库、哈希表、枚举全部落地 |
| P6 条件与异常 | 已完成 | 条件类型/raise/guard/handler、内部错误条件化 |
| P7 Unicode | 已完成 | 大小写/折叠/类别/规范化 |
| P8 I/O | 已完成 | 转码层（codec/BOM/eol/错误模式）、自定义端口六件套、file-options、&i/o-* 细分条件 |
| P9 `syntax-case` | 进行中 | 过程型 transformer/语法对象/quasisyntax/identifier-syntax/混合 rank 省略号/patvar 逃逸检查/局部 variable transformer 完成；余同模式双 `...` 一例 |
| P10 收尾 | 进行中 | programs/files/sorting 就位，compliance/README 已同步；余 syntax-case 同模式双 `...` 一例 |
