# Larceny R6RS 程序语料

本目录是从 Larceny 的 `test/R6RS/` 选取的**可移植 R6RS 顶层程序**，用来
在报告示例语料之外端到端地跑真实程序（完整源码、多库协作、错误处理）。

## 来源与许可

- 仓库：<https://github.com/larcenists/larceny>
- 路径：`test/R6RS/`
- 许可：见同目录 `COPYRIGHT`（保留版权声明即可复制/再分发）。

选入的文件（逐字，未改动）：

| 文件 | 用途 |
|---|---|
| `hello.sch` | 最小 R6RS 程序（`(rnrs io simple)`） |
| `fib.sch` | 从 stdin 读数并计算，验证 `read`/端口 |
| `regression.sch` | Larceny 的 R6RS 回归（ticket 515/536/539…），失败即 `assertion-violation` |
| `cpointR6.sch` | R6RS 记录库报告里的 `point` 例子（句法 + 检查层） |
| `grabbag.sch` | 一次 import 几乎所有 `(rnrs ...)` 库 |
| `exceptions.sch` | 条件/异常系统，程序末尾故意非续延重抛 |
| `nothing.sch` / `nothingBig.sch` | 最小 R6RS 程序（分别 import `(rnrs base)` 与 `(rnrs)`） |
| `cmdline.sch` | `(rnrs programs)` 的 `command-line` |

驱动见 `tests/r6rs_larceny.rs`（进程内以 R6RS 模式求值、捕获输出）。
同目录的 `earley.sch`/`nboyer.sch` 是需读入规模参数的基准程序（输入 1000/5
会让树遍历解释器跑数分钟），未纳入测试。
