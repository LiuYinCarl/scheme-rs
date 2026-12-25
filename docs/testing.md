# 测试体系

scheme-rs 的验证分五层：三套 Scheme 套件、真实程序实战、Rust 单元/
集成测试、覆盖率、criterion 基准。

## 统一入口：scripts/test.sh

本地与 CI 共用同一入口（CI 的 test job 就是 `bash scripts/test.sh`）：

```
scripts/test.sh              # 完整：cargo fmt --check → clippy → cargo test
scripts/test.sh --quick      # 快速冒烟：cargo test，跳过最慢的 4 个程序用例
scripts/test.sh --release    # 完整流程，release profile
scripts/test.sh --coverage   # cargo llvm-cov（阈值 70，与 CI 一致）
scripts/test.sh --debugger   # 只跑调试器相关套件（快速排查 DAP/CLI/attach 回归）
```

## 三套 Scheme 套件（tests/scm/）

由 `tests/r5rs_suites.rs` **进程内**运行（库 API 求值文件内容，不起
子进程）：chibi/examples 直接查套件自己的计数变量
（`*tests-run*`/`*tests-passed*`/`*tests-failed*`），pitfall 无计数器，
用 string port 替换 `current-output-port` 捕获全部输出后检查无
`Failure:` 且出现完成标记 `Passed: 8.3`。`cli::smoke_run_file` 覆盖 CLI 文件
执行路径；调试器/回归套件（`tests/dap_debugger.rs`、`tests/debug_cli.rs`、
`tests/debug_engine.rs`、`tests/regression_fixes.rs`）也会启动子进程覆盖
DAP/CLI/attach 路径：

| 套件 | 来源 | 覆盖点 | 结果 |
|---|---|---|---|
| `r5rs-tests.scm` | chibi-scheme 的 R5RS 套件 | 第 4/6 章的常规语义：各特殊形式、quasiquote 嵌套、等价谓词、数字、字符串/向量/列表、dynamic-wind 重入、卫生示例（`else`/`=>`/`unquote`/`...` 被局部绑定）、自定义 ellipsis | **188/189**，1 例白名单 |
| `r5rs_pitfall.scm` | SISC 的 R5RS 边界套件 | letrec+call/cc 重入（1.x）、尾位置应用（2.1）、卫生宏（3.x）、关键字可遮蔽（4.x）、#f/() 区分（5.x）、多射续延交错重入（7.x）、named-let 作用域（8.x） | **22/22** Passed，0 Failure |
| `r5rs-examples.scm` | 从 R5RS 报告 HTML 自动提取的示例（见下节） | 报告第 4/5/6 章几乎全部 `==>` 示例 | **253/253** |

pitfall 末尾还输出 "Map is call/cc safe, but probably not tail recursive
or inefficient."——这是该测试允许两种结果之一的信息行，我们的 map 用
显式续延帧实现，可任意重入（call/cc 安全）但不是尾递归风格。

**白名单机制**：`tests/r5rs_suites.rs` 顶部的 `KNOWN_FAILURES_*` 数组，
按子串匹配失败行。当前唯一条目（chibi 套件）：

```scheme
(test "Martin" (symbol->string 'Martin))
```

原因：R5RS 第 2 章规定标识符不区分大小写（"Upper and lower case forms
of a letter are never distinguished except within character and string
constants"），且报告 6.3.3 的示例就是 `(symbol->string 'Martin)` ⇒
`"martin"`（r5rs-examples 套件验证这一点）；chibi 是大小写敏感的
实现，对**同一表达式**期望 `"Martin"`。两者不可兼得，选择遵循 R5RS
报告（reader 折叠大小写，`string->symbol` 保持原样，故 pitfall 6.1
仍通过）。pitfall 与 examples 的白名单为空。

判定方式：chibi 不允许未在白名单内的 `[FAIL]` 行且计数恰为
(189 run, 188 passed)；pitfall 不允许 `Failure:` 行且必须跑到
`Passed: 8.3`；examples 要求 `*tests-failed*` 为 0（当前 253 个用例）。
三者都在同一测试进程内完成，不依赖子进程与 stdout 文本断言。

## 真实程序实战（tests/scm/programs/）

`tests/r5rs_suites.rs` 的 `programs::*` 测试（每程序一个 #[test]，可
被 cargo test 并行调度）从磁盘读取第三方程序文件——`.scm` 文件是单一
事实来源，不内嵌进 Rust 代码——进程内求值全文（文件自带驱动段与
display），用 string port 捕获输出并逐行断言。来源与许可证见
`tests/scm/programs/README.md`。全部 **15/15 通过**，且整个过程没有
发现解释器求值 bug（仅有的两处适配是程序用了非 R5RS 特性：`when`
宏 shim、SICP 的 `1+`/`-1+` 改名——后者本就不是合法 R5RS 标识符）。

大型程序引入过程中发现并修复了一个真实的宏展开 bug：`expand_ell`
对某层 ellipsis 做绑定下降时按索引处理了作用域里**所有** Many 绑定
（包括长度不同的无关模式变量），导致 schelog 的 %rel 形态（外层迭代
与内层迭代变量不同）误报 "ellipsis length mismatch"。已修正为只下降
该模板项实际使用的变量（`tests/scheme_units.rs` 的
`syntax_rules_ellipsis_unrelated_lengths` 回归测试）。

tex2page（Dorai Sitaram，~12k 行）评估后放弃：现版本是 `#lang racket`
程序（`require` 大量 Racket 库），不属于 R5RS shim 能覆盖的范围。

注：进程内测试还顺带暴露并修复了一个潜在健壮性问题——长 cdr 链
（如 diviter 的 10 万元素表）在测试结束 drop 环境时会沿链递归爆
Rust 栈；`src/value.rs` 的 `Pair::drop` 已改为迭代拆链（子进程方式
下进程退出不扫堆，所以此前从未暴露）。

| 程序 | 验证内容 | 预期 vs 实际 | 本地耗时 |
|---|---|---|---|
| `gabriel/tak.scm` | Takeuchi 函数（普通递归压力） | 7 = 7 | 0.13 s |
| `gabriel/cpstak.scm` | CPS tak（闭包 + 尾调用压力） | 7 = 7 | 0.18 s |
| `gabriel/ack.scm` | Ackermann(3,7) | 1021 = 1021 | 2.36 s |
| `gabriel/diviter.scm` | 10 万元素表折半 | 50000 = 50000 | 0.35 s |
| `gabriel/fibc.scm` | call/cc Peano 算术 fib(20) | 6765 = 6765 | 0.22 s |
| `gabriel/deriv.scm` | 符号求导 ×10000 | 与 Gabriel 标准答案逐字一致 | 0.76 s |
| `gabriel/destruc.scm` | set-car!/set-cdr! 破坏性操作 | 结果结构逐字一致 | 0.52 s |
| `gabriel/nqueens.scm` | 八皇后 | 92 = 92 | 0.12 s |
| `gabriel/puzzle.scm` | Baskett 拼图回溯 + call/cc 逃逸 | 2005 = 2005 | 3.37 s |
| `gabriel/mazefun.scm` | 纯函数迷宫构造（定种子） | 迷宫矩阵逐字一致 | 0.16 s |
| `gabriel/nboyer.scm` | **Boyer-Moore 定理证明基准**（合一、重写、循环结构术语） | **95024 = 95024 rewrites，精确命中文件记录值** | 3.38 s |
| `sicp/mceval.scm` | SICP 4.1 元循环求值器 | fact=3628800、fib=144、高阶 42、map=(1 4 9 16)、let=3、guest 尾递归 done | 2.61 s |
| `sicp/amb.scm` | SICP 4.3 amb 非确定性求值器 | (3 20)、(1 2 3 4)、(1 6)，回溯全部正确 | 0.02 s |
| `sicp/regmach.scm`（886 行） | SICP 第 5 章寄存器机器模拟器 + 编译器 | factorial 机器 120、编译执行 fib(10)=55 | 0.23 s |
| `logic/schelog.scm`（740 行） | Schelog（Prolog-in-Scheme，syntax-rules + call/cc 重度使用） | 家谱查询、回溯、%member/%append/%is 全部正确 | 0.02 s |

耗时为 2026-08-30 在 Apple M5 上的实测（debug build）；`triangl.scm`
结果正确但单次 ~53 s 超 CI 预算，未收录。

## 示例提取工具（tools/extract_r5rs_examples.py）

用法：`extract_r5rs_examples.py ch7.html ch8.html ch9.html > out.scm`
（输入是 R5RS HTML 版报告的第 7/8/9 章，即"形式语法之前的全部章节"
里的示例所在的三个文件）。

工作原理：

1. **抓 `<tt>...</tt>` 块**：报告里示例代码都在 `<tt>` 中。`<tt>` 可
   嵌套（块内还可能有 `<tt>#f</tt>`），所以用深度计数而不是正则配对
   （曾经修过的嵌套 bug）。
2. **找 `==>` 箭头**：箭头前是表达式、箭头后是期望结果。粘在闭括号
   后的散文句号（`x))).`）会被剥掉，避免误当点对语法。
3. **过滤规则**（被滤掉时仍会"抢救"块内合法的顶层 `define`，因为
   后续示例可能依赖它们，例如 delay/force 例前的定义）：
   - 结果为 error/unspecified/非单一 datum（如 "a promise"、"a
     procedure"）的示例：error 的丢弃，unspecified 的保留表达式本身
     （副作用可能有顺序意义）；
   - 含元变量（`obj1`、`n1`、`q`、`<variable>` 等形式文法记号）的
     "伪示例"；
   - 复数示例（`3+4i`、`make-rectangular` 等，数字塔已支持矩形复数）；
   - 已知损坏或非标准片段：丢失 `#\` 前缀的 char 示例、元变量散文
     （`(char<=? (integer->char x) ...)`）、"implicit forcing"（
     `(+ (delay ...) 13)`，R5RS 明确标注为可选扩展）；
   - 期望值跨行的结果会继续吞行直到括号配平成恰好一个 datum。
4. 生成的文件自带 chibi 风格 `test` 宏与计数器，失败打印 `FAIL:`，
   末尾打印 `N out of M passed`。

手工修补记录（提取器无法自动恢复的损伤，已直接在生成文件里修复并
在任务记录中说明）：`make-promise` 定义（R5RS 4.2.5 原文有、提取时
丢失）按原文补回；一处跨行期望值被截断的 dynamic-wind 用例补全。

## 调试器测试方法与正规套件

调试器测试参考了三类成熟做法，并在 scheme-rs 中落地为分层测试：

- **GDB（DejaGnu `.exp`）**：`gdb/testsuite` 用 expect 风格脚本启动真实进程，
  `gdb_test "命令" "期望输出"` 逐条断言命令行交互、断点命中、步进位置；
  `attach.exp` 会启动一个真实 target，等待 PID/socket 后 attach，验证暂停、
  断点、detach 后 target 继续运行，并有明确 timeout 与清理步骤。
- **Python CPython（`Lib/test/test_pdb.py`）**：用 `Pdb` + `StringIO` 喂入
  脚本化的命令序列（`break`/`continue`/`print`/`where`/错误命令等），断言
  可读输出；另外用子进程测试真实 CLI 入口。优点是确定性高、失败输出可读。
- **Ruby `debug`/byebug**：Minitest 分层为单元测试（命令解析/session/命令
  处理器）与集成测试（启动真实 Ruby 进程，通过 PTY 或管道发送脚本化命令，
  统一 `Timeout.timeout` 并收集 stderr 作为失败诊断）。

scheme-rs 的对应分层：

1. **引擎单元/确定性测试** `tests/debug_engine.rs`：`ScriptFrontend` 用动作
   队列驱动 `DebugSession`，不依赖进程与终端，断言 stop reason/行号/帧/
   断点条件/步进/异常/callcc 重入。
2. **CLI 集成测试** `tests/debug_cli.rs` + `tests/debugger_e2e.rs`：子进程
   运行 `scheme-rs-dap program.scm`，脚本化 stdin 命令序列，断言 prompt 输出、
   源码列表、断点、`pp`/`expand`/`winds`/`capture`/`resume`、错误恢复与退出码；
   所有进程等待都有 timeout，失败时打印完整 stdout/stderr。
3. **DAP 协议集成测试** `tests/dap_debugger.rs`：内嵌 `DapClient`/`TcpDap`
   走真实 JSON-RPC 帧，覆盖 launch/attach/restart、断点/函数断点/日志点/
   异常、步进、栈/作用域/变量/求值/改值、completion、source、TCP listen。
4. **正式端到端回归套件** `tests/debugger_e2e.rs` + `tests/common/mod.rs`：
   共享带超时与 `Drop` 清理的进程/DAP 测试 harness，覆盖 CLI 脚本会话、
   DAP launch + 断点/作用域/变量/求值/改值、stepIn/stepOut 与 exceptionInfo、
   TCP `--listen` attach + `stopOnEntry`/断点、PID attach 的脱糖无 span 循环、
   socket 候选目录回退（客户端与目标 `XDG_RUNTIME_DIR` 不一致）、冗余
   `--stdio` 兼容、以及不存在 PID 的快速失败诊断。任何卡死都会在 8 秒内
   触发失败并输出子进程 stderr，不会挂住 CI。
5. **快速排查入口**：`bash scripts/test.sh --debugger`（或 `make test-debugger`）
   只运行 `--lib debug` 与 `debug_engine`/`debug_cli`/`dap_debugger`/
   `debugger_e2e` 四个集成套件，适合改调试器后秒级定位回归。

## Rust 测试结构

- `tests/r5rs_suites.rs`（20 个测试）：`suites::*`（三套件进程内）、
  `programs::*`（15 个真实程序进程内，各占一个测试以并行）、
  `libs::scheme_libs`（遍历 tests/scm/libs/*-test.scm，每个文件在全新
  环境里配 `check` 断言器求值，覆盖 src/libs/ 标准库模块）、
  `cli::smoke_run_file`（唯一的子进程冒烟测试）。
- `tests/scheme_units.rs`（55 个）：reader/printer 往返、精确算术与
  进制、`#` 占位数字、inexact 整函数、超越函数、5×10⁵ 尾递归与各
  尾位置、call/cc 多射重入、dynamic-wind 逃逸/重入、syntax-rules
  卫生（定义处解析、不捕获、嵌套/零次重复 ellipsis、`(... ...)`）、
  嵌套 quasiquote、等价谓词（含环形结构）、promise 缓存与重入、
  字符串端口、`values`、脚本未闭合报错（子进程）。
- 边界套件 7 个文件（82 个），按模块一一对应：
  `tests/builtins_edge.rs`（16 个：arity 检查与错误文案、端口方向校验、
  promise forcing 记账、require 记忆化与路径穿越拒绝）、
  `tests/eval_edge.rs`（15 个：错误消息正确性、重复形参/绑定名拒绝、
  出错时原生端口钩子清理、map/for-each 等长检查）、
  `tests/io_edge.rs`（11 个：quote 缩写环检测、NUL 转义、多字节字符的
  pretty 宽度、宽松符号 token、文件端口有损 UTF-8 解码）、
  `tests/libs_edge.rs`（4 个：stdlib 错误分支——tests/scm/libs/ 的
  套件只能断言成功路径，error 分支在这里用 "ERROR: msg" 约定断言）、
  `tests/number_edge.rs`（8 个：expt 溢出/除零、rationalize 负误差、
  数字前缀解析、gcd/lcm、精确算术错误信息）、
  `tests/syntax_edge.rs`（17 个：datum 模式、宏生成宏的 aux literal、
  定义期 pattern 校验、并行 ellipsis 展开）、
  `tests/value_env_edge.rs`（11 个：同一字符串对象的 eqv?、
  Int↔Rational 的 eqv?、环形/共享结构的 equal?、rename 链解析与
  深度上限）。
- 调试器/回归套件：`tests/debug_engine.rs`（8 个：源位置、断点/条件/步进、
  call/cc 重入、顶层帧清理）、`tests/dap_debugger.rs`（23 个：DAP 生命周期、
  断点/函数断点/日志点/异常/步进/变量/求值/restart/TCP listen/PID attach 等）、
  `tests/debug_cli.rs`（16 个：CLI 命令、颜色/补全/上下文/重启/exit 等）、
  `tests/debugger_e2e.rs`（9 个：带 timeout/cleanup 的正式端到端调试器回归，
  覆盖 CLI 脚本会话、DAP launch/step/exception、TCP attach、PID attach 与
  socket 回退/参数校验）、`tests/regression_fixes.rs`（11 个：arity 防 panic、
  自定义 hashtable copy/immutability、binary port 混合读写、put-string 溢出、
  长 quasiquote、reader span 过滤、CLI 参数校验等）。
- crate 内 `#[cfg(test)]`（29 个：`src/repl.rs` 15 个 + `src/debug_cli.rs` 6 个 +
  `src/dap.rs` 3 个 + `src/source_map.rs` 2 个 + `src/debug.rs` 2 个 + `src/error.rs` 1 个）。

合计 454 个 Rust 测试（`cargo test -- --list`；含各 R5RS/R6RS 套件与上述
新增套件），CI 在 Ubuntu 与 macOS 双平台运行。

## R6RS 一致性（测试先行）

`tests/r6rs_suites.rs` 跑 `tests/scm/r6rs/upstream/` 下三份 R6RS 语料
（Ypsilon 的报告示例套件，共约 1071 条断言，来源与许可见
[../tests/scm/r6rs/README.md](../tests/scm/r6rs/README.md)）。语料通过
`tests/scm/r6rs/prelude.scm` 复刻的 `(test-lite)` API 报告结果，按顶层
form 逐条求值，一条失败不拖垮整份文件。

进度用 `baseline/<suite>.txt` 棘轮：记录语料字节摘要与"必须继续通过"
的用例集合，测试断言基线用例全部通过；新通过用
`R6RS_BLESS=1 cargo test --test r6rs_suites` 收进基线。
`r6rs_harness_selftest` 保证 harness 本身可用。

当前状态（2026-10-05）：R6RS reader 模式（大小写敏感、注释、字符/字符串
转义、`#'` 等）、bytevector 与完整数字塔（复数、fixnum/flonum/bitwise）、
库系统、记录/哈希表/枚举、条件与 `guard`、Unicode、bytevector 端口与
`syntax-case`/`quasisyntax` 都已落地。三份语料全部可完整读出：
`r6rs-report-examples` 571/571、`r6rs-stdlib-examples` 297/297 断言通过且
0 失败，`r6rs-more` 26/28（余 patvar 逃逸检查与一条 sweet-macros 结果差异）。
另有 `tests/r6rs_larceny.rs`：从 Larceny `test/R6RS/` 取的可移植 R6RS
顶层程序（`tests/scm/r6rs/upstream-larceny/`），以及
`tests/r6rs_msgpack.rs`、`tests/r6rs_chez_srfi.rs` 运行引入的第三方
R6RS 库。
报告里逐条打印失败原因（含 expected/got），基线记录的就是这些"必须继续
通过"的用例；覆盖范围与已知偏差见 [r6rs-compliance.md](r6rs-compliance.md)，
后续阶段见 [r6rs-plan.md](r6rs-plan.md)。

## 覆盖率

- 行覆盖率门禁：**70**（`scripts/test.sh --coverage` 与 CI 使用
  `--fail-under-lines 70`）。当前数值以 CI 上传的 coverage HTML/lcov artifact
  为准（本文不再固定过期数字）；历史记录见 workflow 注释。
- CI（`.github/workflows/ci.yml` 的 coverage job）：
  `cargo llvm-cov --all-features --workspace --lcov --output-path lcov.info
  --fail-under-lines 70`，HTML 报告与 lcov 上传 artifact。
- 本地生成：
  `cargo llvm-cov --all-features --workspace --summary-only`、
  `cargo llvm-cov report --html`（报告在 `target/llvm-cov/html/`）。

## criterion 基准

见 [benchmarks.md](benchmarks.md)（各用例测量内容、最新参考值、
测量环境与复现方法）。CI 的 bench job 只做记录（上传 artifact），
不设回归门禁。
