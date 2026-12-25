# DAP 调试器设计与 Lisp 系调试器调研

本文档是 scheme-rs 调试器的设计依据：先总结 Lisp 系主流调试器的交互模型，
再把它们映射到 Debug Adapter Protocol (DAP)，最后给出独立程序
`scheme-rs-dap` 的实现架构。调研时间：2026-12；主要资料来源见文末。

## 1. 调研：Lisp 系调试器都在做什么

Lisp 调试器的共同前提是**程序与调试器活在同一个镜像/REPL 里**，因此很少
依赖"启动一个被调试进程再断点暂停"的模型，而是围绕**条件（condition）、
重启（restart）、活动堆栈帧和交互式求值**设计。

| 系统 | 核心机制 | 值得借鉴的设计 | 在 scheme-rs 的约束 |
|---|---|---|---|
| **Common Lisp: SLIME / SWANK / SLDB** | `*debugger-hook*` 拦截条件；SWANK 协议把条件、restart 列表、backtrace 帧发给 Emacs；每帧可在该帧词法环境中 `eval` | 1) 停下来的第一屏同时给出 condition + restarts + backtrace；2) 帧导航（up/down）；3) `sldb-eval-in-frame` 在选中帧环境求值；4) 步进（依实现而异）；5) 交互式 inspect | 条件系统已有 R6RS conditions，但没有 restart。帧内求值和 backtrace 可以直接吸收；restart 留作扩展 |
| **SLY**（SLIME 的 fork） | 同类 SLDB，协议更现代；支持 `sly-db` 的帧/重启/步进 | 同 SLIME；调试器状态与 REPL 共享一个连接 | 同样适用 |
| **SBCL / LispWorks / Allegro 原生调试器** | 条件系统 + restart；`trace`、`break`、`step`、`inspect`、`time`；LispWorks 有 GUI 调试器 | "错误不是终止，而是进入调试器并可选择重启"；`inspect` 对象浏览器 | scheme-rs 错误目前是 `Result<_, String>`，不可恢复；v1 先在错误点停住，continue 后按原逻辑退出 |
| **Guile** | VM trap / breakpoint 基础设施；`source properties` 侧表把源码行列挂到刚分配的 datum；VM 栈 + 源码属性 | 1) 用低层 trap 机制实现断点；2) 文件读取时记录 source properties（历史上因 symbol/interned 原子无法挂属性而有局限）；3) 栈帧带源码位置 | 对应 scheme-rs 的显式续延栈 + reader side-table span；原子不可挂 span 的局限也相同，用"继承外层表达式 span"规避 |
| **Chez Scheme** | `trace`（正确区分 tail/non-tail 缩进）、交互式 debugger、interactive inspector、object inspector、`where` 定位对象 | 追踪格式；出错后交互式 inspect；把 continuation 暴露给用户检查 | 已有 `trace`；v1 提供 `inspect`/`variables` 基础版，复用 `printer` |
| **MIT/GNU Scheme** | 命令行调试器；subproblem/reduction 概念；`trace`；`break`；`where` | "subproblem/reduction" 解释求值过程，便于教学式步进 | 可用于 CLII 的 `where`/`list` 提示；不做完整 reduction 历史 |
| **Gambit** | REPL 内建 `,b` 断点、`,s` 单步、停住后进入 nested REPL；`step-level-set!` | 调试命令是 REPL 的元命令，停住时直接进嵌套 REPL；断点/单步在 REPL 内完成 | CLI 调试器采用同样的嵌套命令循环：停住时可求值表达式 |
| **Chicken: Feathers** | 编译期 `-d3` 注入 debug events；Tcl/Tk 前端；显示源码、按行断点、单步、参数/全局树视图、调用踪迹（不是严格栈）、C 视图 | 1) 源码行上标注 debug event；2) 值树按需展开；3) 诚实说明"调用踪迹"而非栈 | 值按需展开对应 DAP `variablesReference`；scheme-rs 显式栈比 Feathers 更容易给真栈 |
| **Racket: DrRacket** | 代数 stepper（按 reduction 展示 before/after，用 continuation marks 插桩）；`errortrace` 提供表达式级上下文；`debug` 库 | 1) 步进展示"下一个 redex → 结果"；2) 插桩（instrumentation）不改源码；3) 源码位置由展开过程保留 | 显式续延机可在每个 `Eval` 事件处暂停；v1 做行级而不是 redex 级步进，red ex 历史留作增强 |
| **Geiser** | Emacs 与多种 Scheme 的连接；REPL、求值、文档、跳转；调试能力随后端（Guile/Racket/Chicken/...）而异 | 编辑器集成以 REPL 连接为中心；错误在 REPL 中展开 | DAP 负责编辑器集成，CLI 保留 REPL 体验 |
| **Clojure: CIDER debugger** | instrumentation 注入断点/步进钩子；`#break`；命令 `n` next、`i` step in、`o` step out、`c` continue、`q` quit；`cider-inspect`；异常断点 | 无源码修改的插桩、断点/步进/异常过滤、inspect 值；与 REPL 连接共享状态 | 不能改源码也能插桩：scheme-rs 在求值器 hook 处拦截，无需改写程序文本 |
| **Clojure: FlowStorm** | 记录整个执行 trace（含函数调用、参数、返回值、局部变量），离线/在线时间旅行调试 | 值浏览器、调用树、时间旅行 | v1 不做全量 trace 记录（性能/内存代价大）；显式栈 + 可选 trace 是后续方向 |
| **Emacs Lisp: Edebug** | 源码级插桩（instrumentation），支持 step/next/continue、断点、条件断点、watchpoint、求值 | 条件断点、求值窗口、单步命令语义按"表达式"定义 | 支持条件断点；watchpoint 留待后续 |

### 1.1 Python / Ruby 第三方调试器

Python 与 Ruby 的第三方调试器把"停顿点即 REPL"做得更成熟，以下是主要项目
及其可借鉴的轻量特性：

| 系统 | 优势 | scheme-rs 借鉴 |
|---|---|---|
| **Python pdb** | 标准库命令行调试器：`pp` 美化打印、`longlist`/`ll` 更大源码窗口、`ignore ID [COUNT]` 忽略若干次命中、`help [CMD]`、`list first,last` | CLI 增加 `pp`、`longlist`/`ll`、`ignore`、`help COMMAND` |
| **Python pdb++** | `list` 粘性上下文（sticky mode）、语法高亮、更聪明的 `pp`/`p` 显示、隐藏无关栈帧 | 源码列表与当前行按当前帧环境着色；步进保持安静，不重复打印横幅 |
| **Python ipdb / pudb / debugpy** | 帧内 IPython 补全、全屏多窗格（源码/变量/栈/断点）、IDE 断点与变量展开 | 已有选帧求值、补全、scopes/variables/inspect；继续保留 CLI 轻量入口 |
| **Ruby byebug** | 断点/条件/命中次数、`display`/`undisplay`、`var local`、`list`、`pp`、nested `irb` | 已有断点条件、display、locals/globals、pretty-print 与裸表达式求值 |
| **Ruby pry / pry-byebug** | `whereami` 显示当前上下文与行号、`ls` 查看局部变量、`show-source`、彩色输出、nested REPL | `list`/停住行直接展示上下文，`locals` 增加 `ls` 别名，借用 `whereami` 的当前行标记 |
| **Ruby debug gem** | 官方调试器：`catch`、watchpoint、record/replay（时间旅行）、`info`/`var`/`frame` | 异常断点、display 表达式与帧导航已有简化版本；record/replay 属于后续大特性 |

### 1.2 调研结论

1. **Lisp 调试器的灵魂是交互式、可求值的停顿点**：停住后不只是看栈，还能在
   选中帧的词法环境里求值、检查对象。DAP 的 `evaluate` + `scopes` +
   `variables` 正好表达这三件事。
2. **编辑器协议现状**：Lisp 生态的成熟调试协议是 SWANK/SLYNK（Common Lisp）、
   nREPL + CIDER middleware（Clojure）、DrRacket 内部协议，**几乎没有成熟
   的 DAP 实现**（GitHub 上 DAP 相关 Lisp 仓库屈指可数）。因此 scheme-rs 做
   DAP 没有可以直接照搬的适配器，需要自己把 Scheme 语义映射到 DAP 词汇。
3. **源码位置是核心难点**：Guile、Racket、Chicken 都投入在 reader/expander
   保留位置。scheme-rs 的 reader 目前不记录位置、Value 不含 span，且宏展开
   会生成新 datum。v1 用 side-table（按对象身份）记录源码位置，合成表达式
   继承外层位置；不改动 Value 表示。
4. **求值器形态反而有利**：scheme-rs 的 trampoline 有显式续延栈（自然对应
   调用栈）和稳定的 `Eval` 事件（自然对应断点/步进安全点），`call/cc` 快照
   会连同调试帧一起保存，天然支持"跨续延重入后继续调试"。
5. **重启（restart）暂不实现**：R6RS conditions 没有 restart 协议；v1 提供
   exception break + 帧内求值 + 变量检查，restart 作为后续扩展。
6. **Lisp 传统命令最有用的一组**（SLIME/Gambit/CIder 的交集）：`continue`、
   `next`/`step`（step into）、`finish`（step out）、`break`、`delete`、
   `backtrace`/`bt`、`frame`、`locals`、`print`/`eval`、`inspect`、`list`、
   `where`、`help`、`quit`。CLI 与 DAP 共用同一引擎，两种入口都支持。
7. **Python/Ruby 调试器的轻量增强**（pdb/pdb++、byebug、pry）：`pp`、
   `longlist`/`ll`、`ignore ID [COUNT]`、`help COMMAND`、`ls` 别名都能复用
   现有引擎与源码表，优先纳入 CLI；全屏 TUI、时间旅行与 watchpoint 留作
   后续扩展。

## 2. 目标与非目标（v1）

### 目标

- 独立可执行程序 **`scheme-rs-dap`**：
  - 默认/`--stdio`：DAP 适配器，读写带 `Content-Length` 头的 JSON-RPC。
  - 带程序文件参数：交互式 CLI 调试器（rustyline 提示符、命令补全、行内提示、
    历史记录；停住时可直接输入 Scheme 表达式求值）。
- 源码行断点（含条件断点、命中次数，行号自动对齐）、函数断点、日志点、异常断点、单步（stepIn/next/stepOut）、
  continue、pause、stackTrace、scopes、variables、evaluate、setVariable（基础）、
  output 事件、terminate/disconnect。
- 单线程模型（DAP thread id 1），与 scheme-rs 当前单线程求值一致。
- 无调试会话时求值器零行为变化；测试与性能门禁保持全绿。

### 非目标（留作后续）

- restart / 条件系统重启（需要先有 Scheme 层 restart 协议）。
- 时间旅行/全量 trace（FlowStorm 式）、反向执行。
- 多线程调试与 ptrace 注入任意进程（远程 TCP attach 与本地 PID attach 已支持，
  但目标需以对应方式启动/本身就是 scheme-rs 进程）。
- redex 级代数 stepper（Racket 式）、宏展开步进。
- 对 `load`/`require` 动态载入文件的源码映射（v1 只映射 launch 的主文件；
  `load` 产生的表达式继承调用点位置）。

## 3. 架构

```
              ┌──────────────────────────────┐
  VS Code /   │  scheme-rs-dap (独立二进制)   │
  Emacs dap-  │                              │
  mode ──DAP──►  ① DAP transport (stdio)    │
              │  ② CLI 交互前端 (rustyline)   │
              │  ③ debug engine (断点/步进)   │
              └──────────────┬───────────────┘
                             │ 线程内调试上下文（Rc/RefCell）
              ┌──────────────▼───────────────┐
              │ scheme_rs library            │
              │  reader ──► SourceMap spans  │
              │  eval   ──► eval hooks       │
              │  Env/ContFrame ──► 帧/变量    │
              └──────────────────────────────┘
```

- **本地 PID attach 模式**：`scheme-rs file.scm`（Unix）在启动时创建一个
  轻量 PID attach 端点（`$XDG_RUNTIME_DIR/scheme-rs-attach-<pid>.sock`；未设置
  `XDG_RUNTIME_DIR` 时为 `$TMPDIR/scheme-rs-<uid>/scheme-rs-attach-<pid>.sock`，
  私有目录 0700、socket 0600，启动时清理同用户的失效 socket；可通过
  `SCHEME_RS_NO_ATTACH` 关闭）。客户端连接前**不安装 DebugSession/求值 hook**
  （仅每 Eval 一次 thread-local `has_attach` 快路径），因此普通运行几乎无开销。
  `scheme-rs-dap --attach PID` 把 DAP stdio 字节流代理到该 Unix socket；目标
  进程内的监听线程用 `run_attached_io` 提供 DAP 服务。客户端 `attach` +
  `configurationDone` 后，服务器把断点/过滤配置发布到 `ConfigMailbox` 并置位
  pause/armed；求值线程在下一条求值处（`before_eval` 中由
  `attach::maybe_activate`）创建 DebugSession、应用配置并停住（reason=pause，
  类似 GDB attach 停住），不要求当前表达式有源码 span——宏展开/脱糖生成的
  合成循环也会暂停（此时首帧位置可能是未知/line 0）。此后复用与启动调试完全
  相同的 DebugSession/Inspect 逻辑。`disconnect`/`terminate` 在 attached 模式下
  只 detach（发 Quit，frontend 调用 `session.detach()`；暂停中的线程被唤醒、
  运行中的线程在下一个安全点 detach），目标程序继续执行，监听线程关闭 socket
  结束本次会话。不依赖 ptrace，仅支持 Unix；每个进程一次 attach 会话。首次暂停
  的调用栈只含当前帧，之后新发生的调用会进入栈/历史。`--attach` 客户端会在
  XDG_RUNTIME_DIR 与私有临时目录两个候选路径中查找端点，并兼容额外的 `--stdio`
  标志。
- **远程 TCP attach 模式**：见 4.1；`--listen` 在 TCP 上提供同一套 DAP 协议，
  target 仍是本进程内嵌的解释器 worker。
- **独立二进制但复用库**：`src/bin/scheme-rs-dap.rs` 是独立可执行文件
  （`cargo build` 同时生成 `scheme-rs` 与 `scheme-rs-dap`），链接
  `scheme_rs` 库，不修改 `scheme-rs` CLI 的默认行为。
- **调试前端与引擎解耦**：引擎在 `src/debug.rs` 内提供
  `DebugSession`（断点表、步进策略、暂停标志、源码映射）与 `StopContext`
  （当前表达式/环境/续延栈，帧枚举、变量展开、帧内求值）。前端只负责
  协议编解码/终端交互。
- **在求值线程内停住**：两种前端都让求值在"停住点"同步等待命令：
  - CLI：主线程直接进入命令循环（嵌套 REPL，Gambit 风格）。
  - DAP：求值在 worker 线程；停住时 worker 等待来自主线程转发（stdin
    读取线程）的命令通道；检查类请求由 worker 用 Scheme 值执行并回传 JSON。
  - 原因：scheme-rs 的 `Value`/`Env` 是 `Rc`（!Send），不能跨线程共享；
    把 Scheme 操作固定在 worker 线程最自然。

### 3.1 源码位置（SourceMap）

- `reader` 新增 `read_program_with_spans(source, default_dialect, file_name)`
  → `(Dialect, Vec<Value>, SourceMap)`。
- `SourceMap` 是 side-table：以 `Rc<RefCell<Pair>>` 的指针地址为 key，值为
  `(Value 强引用, SourceSpan { file, start_line, start_col, end_line, end_col })`。
  强引用既避免地址复用导致误匹配，也让位置表在调试会话内稳定。
- 读入 list/quote 等构造时记录每个新建 pair 的 span（顶层表达式从 `(` 或
  前缀引用的起始字符算起）。
- **合成表达式**（宏展开、`let`→`lambda` 脱糖等）没有自己的 span：
  `Machine` 保存 `cur_span`，每压一帧时把当前 `(cur_span, cur_env)` 存入
  `ContFrame` 的调试字段；弹帧时恢复。因此子表达式继承外层 span，步进和
  栈回溯始终有合理位置。
- **原子局限**：interned symbol/数字本身不可挂 span；其求值事件继承外层
  表达式的 span。因此断点应设在含调用/特殊形式的行上（与 Guile source
  properties 的历史局限同类，文档明确说明）。

### 3.2 求值器 hook

`eval.rs` 在 `Machine` 上增加：

```rust
pub struct DebugFrame {
    pub span: Option<SourceSpan>,
    pub env: Option<Rc<Env>>,
    pub label: Option<String>, // 可选：闭包名/调用名
}
pub struct Machine {
    // 既有 cont/winds
    pub cur_span: Option<SourceSpan>,
    pub cur_env: Option<Rc<Env>>,
}
pub struct ContFrame { kind, parent, pub debug: Option<DebugFrame> }
```

`run` 循环里仅在启用了调试线程上下文时调用 hook：

1. `State::Eval(expr, env)` 前：`debug::on_eval(&m, &expr, &env)`。
   - 若 `expr` 在 SourceMap 中则更新 `m.cur_span`；更新 `m.cur_env`。
   - 命中行断点（行号 + 条件成立 + 命中计数达标）→ 停住（reason=breakpoint）。
   - 暂停请求（pause/CLI Ctrl-C）→ 停住（reason=pause）。
   - 步进策略匹配 → 停住（reason=step）。
   - 返回 `Continue` 则继续求值。
2. `Machine::push`：记录当前 `debug` 快照到新帧；`pop`（普通路径与
   `Rc::try_unwrap` 路径）恢复 `cur_span/cur_env`。
3. 过程应用 `apply` 处：可选记录调用名（闭包没有名字时用 `#<procedure>`，
   内建用名字），用于栈帧 label；同时为 stepIn 的"进入函数"提供安全点
   （函数体首个 `Eval` 事件已经能触发）。
4. 错误路径：在 `run` 返回 `Err` 之前，若启用了异常断点，则进入停住状态
   （reason=exception），此时栈仍是出错瞬间的续延栈；继续后按原逻辑
   `print_trace`/返回错误并终止程序。

调试上下文是 thread-local；`run` 正常路径只多做一次 `Option` 检查。
停住后进入前端回调循环。

### 3.3 帧与变量模型

- **栈帧**：停住时，第 0 帧是当前 `Eval(expr, env)`；随后沿续延栈
  `cont` 列出携带 `DebugFrame` 的帧（从最内层到最外层）。每帧包含：
  - `id`（本次停顿内稳定，用于 `frameId`/`variablesReference`）
  - `name`（帧 label，如 `call (+ ...)` / `#<procedure>` 或表达式摘要）
  - `source` 文件、`line`、`column`（span 起点；无 span 时省略 source）
  - `env: Rc<Env>`（用于 scopes/evaluate）
- **词法作用域**：`Env` 链逐帧收集 `vars` 中的 `Sym -> location`（值取
  `RefCell` 当前值）。把最内层到全局拆成 scopes：
  - `Locals`：当前帧闭包/let 链中最近的最多 N 层（默认取整个 env 链，
    名字去重，内层遮蔽外层）；
  - `Globals`：根环境绑定（可单独一个 scope，或并入其余层）。
  实际实现：每个 frame 的 `scopes` 返回 `Locals`（该帧 env 链）与
  `Globals`（根 env），变量名用 `display_name` 呈现，重名时内层优先。
- **变量展开**：`variablesReference > 0` 对应一个 `Value` 的延迟展开记录，
  仅在本次停顿时有效。pair 展开为 `car`/`cdr`（或列表索引 0..n，带
  `indexedVariables` 提示）；vector/bytevector/Values 展开下标；R6RS
  record 按字段名展开（支持 setVariable 改字段）；hashtable 按条目展开；
  string 长度有限；其余原子无子项。循环结构用访问过的 `Rc` 地址集合
  截断（显示 `<cycle>`）。展开不复制 Scheme 值到跨线程，DAP 侧只回传
  JSON 文本。
- **帧内求值**：在选中 frame 的 `env` 下用 `eval::eval_program`（单 form）
  求值；求值期间临时抑制调试 hook（避免重入断点），结果用 `printer`
  渲染；可返回 `variablesReference` 以便展开结果。全局 REPL 求值使用根 env。

### 3.4 步进语义（行级）

记当前停顿的 `(span, depth)`，`depth` = 续延栈上带调试帧的数量（近似
调用深度；尾调用不增深度，符合"尾调用不耗栈"）：

- **stepIn**：继续到下一个 `Eval` 事件，其 `(file, line)` 与停顿位置不同
  且 span 已知。同一行的子表达式不重复停。
- **next**（step over）：继续到下一个满足 `(file, line) != 当前` 且
  `depth <= 停顿 depth` 的 `Eval` 事件。进入更深层调用时不停。
- **stepOut**（finish）：继续到下一个 `depth < 停顿 depth` 的 `Eval` 事件
  （返回调用者后的第一条表达式）；若程序结束则发送 terminated。
- **pause**：DAP 主线程设置原子标志；worker 在下一个 `Eval` 安全点停住。
- 若停住位置无 span（纯合成代码），沿用最近一个已知 span 的位置。

### 3.5 断点行号对齐与函数断点

- **行号对齐**（参考 GDB/LLDB）：请求行若没有表达式起始，解析到文件中
  下一条有表达式的行（`resolve_line_from_starts`）；DAP `setBreakpoints`
  返回实际对齐后的 line 并 verified=true；CLI 打印 note 并使用对齐行。
- **函数断点**（参考 GDB `break func` / pdb / dlv）：`on_closure_enter`
  在参数绑定后拿到 callee 的 `env2` 与调用表达式头符号名；匹配名称的
  函数断点在此求值条件/hitCondition/日志点，并在函数体首个 `Eval` 停住
  （reason=breakpoint，hitBreakpointIds 为函数断点 id）；支持 enabled、
  condition、hitCondition、logMessage。直接调用 `(f ...)` 才能得到正确
  函数名（高阶过程/匿名 lambda 目前显示 `#<procedure>`）。

### 3.6 错误与异常

- 异常断点过滤器：`uncaught`（默认开启）与 `all`（所有 Scheme 错误）。
  `run` 错误分支先以 `unhandled=false` 调 hook：仅 `all` 停住（此时尚未
  运行 `guard` 处理器，所以被捕获的错误也能检查）；处理器返回 `None`
  后再以 `unhandled=true` 调 hook：仅 `uncaught` 且未同时选择 `all` 时
  停住，避免重复停。继续后错误照常交给 `guard` 或按未捕获退出。
- 停住后发送 `stopped`（reason=`exception`），可用 `evaluate`/`bt` 检查；
  `continue` 后按原路径打印 trace 并退出（DAP 发 `output` + `terminated`）。
- 未捕获错误在非调试运行路径不变。
- **日志点（logpoint）**：断点带 `log_message` 时命中只做 `{EXPR}` 插值
  并通过 `output` 发送，不进入 stopped；支持 condition/hitCondition 与
  CLI `dprintf`。

## 4. DAP 映射

### 4.1 传输与生命周期

- stdio 上使用 DAP 标准 `Content-Length: N\r\n\r\n` + UTF-8 JSON。
- **远程 attach（TCP DAP 服务端）**：`scheme-rs-dap --listen [HOST:]PORT
  [program.scm]`（参考 `debugpy --listen`、`rdbg --open/--attach`）。带程序时
  先载入并校验源码，在 TCP 上等待一个 DAP 客户端；客户端发送 `attach`
  （可带 `stopOnEntry`）后，`configurationDone` 启动 worker；不带程序时由
  客户端的 `launch` 请求提供 `program`（远程 launch）。TCP 与 stdio 共用
  同一 `ServerState`/协议实现，只是读写流不同。
- 请求/响应/事件带 `seq`；未知请求回 `success:false` + message（或空响应
  视协议惯例）。遵循 `initialize` 里的 `linesStartAt1` /
  `columnsStartAt1`（断点与栈帧坐标双向转换，支持 0 基客户端）。
- 启动顺序：`initialize` →（响应 capabilities）→ `launch`（记录 program，
  读取源码并生成 SourceMap；暂不执行）→ `setBreakpoints` /
  `setExceptionBreakpoints`（可多次，更新表）→ `configurationDone` →
  启动 worker。若 `stopOnEntry` 为真，在首个 `Eval` 事件停住（reason=entry）。
- `disconnect`/`terminate`：通知 worker 中止（设置终止标志，在下一个安全点
  退出；若停在命令循环则直接返回 Quit），回响应，发 `terminated` 事件。

### 4.2 请求

| DAP 请求 | 支持 | 说明 |
|---|---|---|
| `initialize` | ✅ | capabilities：`supportsConfigurationDoneRequest`、`supportsConditionalBreakpoints`、`supportsHitConditionalBreakpoints`、`supportsEvaluateForHovers`、`supportsTerminateRequest`、`supportsExceptionInfoRequest`（基础）、`supportsCompletionsRequest`、`exceptionBreakpointFilters`；遵循 `linesStartAt1`/`columnsStartAt1` |
| `launch` | ✅ | `program`、`args`（作为 `(command-line)` 之后可忽略/传入参数环境）、`stopOnEntry`、`cwd`；`program` 必填 |
| `attach` | ✅ | 预载程序的服务端（`--listen ... program.scm` 或进程内 PID attach 端点）直接使用；attach 后首个安全点暂停；stdio 且未预载程序时报错 |
| `restart` | ✅ | 终止旧 worker（旧事件按 worker id 丢弃），以相同程序/断点/stopOnEntry 启动新 worker |
| `configurationDone` | ✅ | 开始执行 |
| `setBreakpoints` | ✅ | 按 source path 整文件替换；支持 `condition`、`hitCondition`（`N`/`==N`/`>=N`/`%N`）、`logMessage`（`{expr}` 插值）；无表达式的行自动对齐到下一条可执行行；返回 verified/实际 line/id |
| `setFunctionBreakpoints` | ✅ | 按函数名设断点，支持 condition/hitCondition/logMessage；在函数体入口停住并返回 hitBreakpointIds |
| `setExceptionBreakpoints` | ✅ | filters: `uncaught`（unhandled）/ `all`（含 guard 捕获，在处理器前停） |
| `threads` | ✅ | 单线程：`{id:1, name:"main"}` |
| `stackTrace` | ✅ | 从停住帧沿续延栈；`totalFrames` 完整；支持 `startFrame`/`levels` |
| `scopes` | ✅ | `Locals`、`Globals` |
| `variables` | ✅ | 按 `variablesReference` 展开 pair/vector/bytevector/Values/record/hashtable |
| `evaluate` | ✅ | 支持 `frameId`、`context`（watch/repl/hover 均按表达式求值）；结果可带 `variablesReference` |
| `setVariable` | 基础 | 在选中 frame 的 env 中按名字更新 location，或改 record 字段/列表/向量元素 |
| `continue` | ✅ | 清除单步状态，运行至下一断点/异常/结束 |
| `next` / `stepIn` / `stepOut` | ✅ | 行级步进，见 3.4 |
| `pause` | ✅ | `allThreadsStopped` 语义；设置原子标志 |
| `disconnect` / `terminate` | ✅ | 终止 worker/会话 |
| `source` | 可选 | 返回源码文本（便于客户端显示没有本地文件的源码）；基础实现 |
| `exceptionInfo` | ✅ | 返回异常描述、breakMode（unhandled/always）与 `details`（message/typeName/fullTypeName） |
| `completions` | ✅ | 在选中帧/全局环境按前缀补全 Scheme 符号与关键字 |
| `loadedSources` | ✅ | 返回已加载的主程序 source（name/path） |
| `modules` | 非目标 | 空成功 |

### 4.3 事件

| 事件 | 触发 |
|---|---|
| `initialized` | `initialize` 响应之后 |
| `stopped` | 断点/步进/入口/暂停/异常；带 `reason`, `threadId:1`, `allThreadsStopped:true`, `hitBreakpointIds` |
| `continued` | `continue`/`next`/`stepIn`/`stepOut` 响应后 |
| `output` | 被调试程序的 stdout/stderr（`category:"stdout"/"stderr"`）、日志点（`category:"console"`） |
| `breakpoint` | 条件/命中次数导致断点状态变化时可选（v1 在 verified 变化时发） |
| `terminated` / `exited` | 程序结束/被终止；`exited` 带 `exitCode` |
| `thread` | 启动时发 `thread` started/退出时 exited（按 DAP 惯例） |

### 4.4 命令映射到 CLI

CLI 调试器在停住时显示位置、当前表达式与源码行，然后进入带提示符的命令
循环（rustyline；支持历史 `~/.scheme-rs-dap_history`、命令 Tab 补全、行内
提示、语法高亮可复用/简化 repl.rs 的 helper）。步进停住采用 GDB 风格，
只显示新位置与当前表达式，不额外打印通用的 `Stopped.` 横幅；帮助提示仅在
入口停住时显示一次：

| 命令（别名） | 行为 |
|---|---|
| `help [COMMAND]` / `h` / `?` | 命令总览，或显示单个命令的别名/描述/用法 |
| `continue` / `c` | 运行到下一断点/结束 |
| `next` / `n` | 单步跳过 |
| `step` / `s` | 单步进入 |
| `step-expr` / `sx` | 步进到下一个被求值的表达式（含同一行内的子表达式） |
| `finish` / `o` | 运行到当前调用返回 |
| `until [LINE]` / `adv` | 无参数同 finish；有 LINE 设一次性临时断点并继续 |
| `up` / `u`、`down` / `dn` | 在调用栈中选外层/内层帧 |
| `break LINE\|NAME [if EXPR]` / `b` | 行断点（行号自动对齐到下一条可执行行）或函数断点；可带条件表达式 |
| `tbreak LINE [if EXPR]` / `tb` | 一次性临时断点，首次命中后删除 |
| `condition ID [EXPR]` / `cond` | 设置或清除断点 ID 的条件（行/函数断点均可） |
| `ignore ID [COUNT]` / `ig` | 忽略断点 ID 接下来 COUNT 次命中（0 清除，支持行/函数断点） |
| `enable ID` / `disable ID` | 启用/禁用断点 ID |
| `dprintf LINE FMT` / `dp` | 日志点：命中时插值 `{EXPR}` 打印，不停止 |
| `delete [ID\|LINE]` / `d` | 删除断点（无参数显示/清空） |
| `info breakpoints` / `i b` | 列出断点（含启用/禁用、条件、命中次数、日志点） |
| `info locals\|globals\|frame\|stack\|display` | `info` 子命令别名 |
| `backtrace` / `bt` | 打印栈帧（编号、函数/表达式、文件:行；当前帧高亮，尾调用标 `(tail call)`） |
| `calls [N]` | 显示最近 N 条闭包调用记录（有界历史，尾调用带标记） |
| `frame N` / `f N` | 选择当前检查帧 |
| `locals` / `ls` | 显示选中帧词法变量 |
| `globals` | 显示全局绑定（可截断） |
| `print EXPR` / `p` | 在选中帧环境求值并打印 |
| `pp EXPR` | 在选中帧环境求值并用 Scheme pretty-printer 打印 |
| `eval EXPR` / `e` | 同上（Gambit/SLDB 风格直接输入表达式也可） |
| `expand [EXPR]` / `ex` | 用当前帧环境反复展开最外层 `syntax-rules` 宏；无参数展开当前表达式 |
| `inspect EXPR` | 递归美化打印嵌套 list/vector/record/hashtable/values（深度/条数限制、环检测、颜色） |
| `display EXPR` / `disp`、`undisplay [N]` / `undisp` | 每次停住自动求值并打印；按编号删除或清空 |
| `list [LINE\|-]` / `l` / `li` | 显示源码片段；无参数连续翻页，`-` 回退，带当前行标记 |
| `longlist [LINE]` / `ll` | 显示更大的源码窗口（当前/指定行前后各 20 行） |
| `where` | 显示当前位置 |
| `winds` / `wind` | 显示当前 dynamic-wind 链（由外到内列出 before/after 钩子） |
| `capture [NAME]` | 捕获当前续延（续延栈 + dynamic-wind 链），默认名 `k1`、`k2`… |
| `resume NAME VALUE` | 让捕获点当前表达式以 VALUE（在选中帧环境求值）返回并继续；支持多次重入 |
| `run` / `r` | 从头重跑程序（重置断点/环境，保留断点） |
| `quit` / `q` | 退出调试器 |
| 其他文本 | 当作 Scheme 表达式在选中帧环境中求值（嵌套 REPL 语义） |

行内提示（Hinter）：按当前输入前缀给出下一条命令的剩余部分/参数形式，
例如输入 `b` 提示 `reak LINE [if EXPR]`，输入 `info b` 提示
`reakpoints`；Tab 补全命令、`info` 子命令与当前环境中的 Scheme 符号。
非 TTY 或 `--no-hint` / `--no-highlight` 时自动关闭交互装饰，行为与
scheme-rs REPL 一致。TTY 下输出带颜色：当前帧/位置青色、断点与临时断点
黄色、错误红色、停住原因加粗青色、源码行/调用栈/变量名按语法配色（`list`
与停住行使用当前选中帧环境，绑定名青色、宏/关键字紫色）；`--no-color` 或
`NO_COLOR` 关闭输出颜色，`--no-highlight` 只关闭输入行语法高亮。

Scheme 特有命令说明：`step-expr` 在每个 `Eval` 事件停住，可观察同一行内的
子表达式求值；`calls` 只保留最近 200 条调用记录，`bt` 的尾调用标记来自
求值器对同一续延指针的重入检测；`expand` 仅展开 `syntax-rules` 宏，过程
变换器（`syntax-case`/`identifier-syntax`）需要机器求值，会明确报错。
`capture`/`resume` 直接复用求值器的 `resume_continuation`：恢复时自动执行
dynamic-wind 的离开/进入钩子，且捕获的续延可多次重入（multi-shot）；不会
回滚已发生的副作用，且续延只属于捕获时所在的那次顶层求值。

## 5. 实现规划（对应 GitHub issues）

1. **源码位置**：reader span tracking + `SourceMap` + 单元测试。
2. **求值器 hook 与调试引擎**：`src/debug.rs`；Machine/ContFrame 调试字段；
   断点、步进、暂停、异常停住；帧/变量/求值。
3. **DAP 传输与适配器**：`Content-Length` 帧编解码；消息循环；全部
   请求/事件与 worker 命令通道；输出转发端口。
4. **CLI 调试器**：rustyline 命令循环、提示/补全/高亮、源码 list、
   公共命令实现。
5. **测试与文档**：DAP 集成测试（进程内驱动 + 子进程小型协议测试）、
   reader/debug 单元测试、`docs/guide.md`/README 用法、`scripts/test.sh`
   保持门禁。

## 6. 风险与边界

- **Rc 非 Send**：Scheme 值全部在 worker/主线程本地，DAP 主线程只持有
  `Send` 的 JSON 与命令通道；这是架构最主要的约束。
- **暂停延迟**：pause 在下一个 `Eval` 安全点生效，深度递归/内建循环中
  可能延迟；当前内建实现大多通过求值器 step 驱动，通常足够及时。
- **断点行号精度**：宏展开/脱糖后的合成代码继承外层 span；断点落在
  源文件表达式起始行有效，原子/纯注释行可能验证失败（`verified:false`）。
- **条件求值**：条件断点表达式在命中点的词法环境求值；求值过程临时关闭
  hook，避免断点递归；条件求值出错视为条件不成立并记录一条 output 日志。
- **并发**：单线程求值；DAP 请求顺序处理。暂停期间主线程仍读取 stdin，
  以便处理 `pause`/`disconnect`。
- **性能**：无调试会话时 hook 只做一次 thread-local `Option` 判断，
  不产生分配；测试中的基准不受影响。

## 7. 参考资料

- DAP specification: https://microsoft.github.io/debug-adapter-protocol/specification
- SLIME User Manual, SLDB: https://slime.common-lisp.dev/doc/html/Debugger.html
  （Examining frames / Restarts / Frame Navigation / Stepping）
- SLY: https://github.com/joaotavora/sly
- Guile Reference Manual: Debugging Infrastructure / Source Properties / Traps /
  Evaluation and the Scheme Stack
- Chez Scheme User Guide, Chapter 3 Debugging: https://cisco.github.io/ChezScheme/csug/debug.html
- MIT/GNU Scheme User Manual, Debugging: Subproblems and Reductions / The
  Command-Line Debugger
- Gambit Scheme Manual, Debugging / REPL commands
- CHICKEN Manual, Debugging (Feathers)
- Racket Reference 18.6 Debugging; Racket Guide: The Stepper
  (DrRacket algebraic stepper / continuation marks)
- Geiser manual: https://www.nongnu.org/geiser/
- CIDER Debugging: https://docs.cider.mx/cider/debugging/
- FlowStorm: https://github.com/jpmonettas/flow-storm-debugger
- Emacs Lisp Reference, Edebug
