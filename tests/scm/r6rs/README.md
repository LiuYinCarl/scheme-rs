# R6RS 一致性语料

本目录放 R6RS 一致性的测试语料与 harness。实现进度以这里的通过率
为准，而不是以"看起来实现了"为准。

## 来源与许可

`upstream/` 下的三个文件逐字取自 Ypsilon 的测试集（BSD-3-Clause，
见 `upstream/LICENSE.ypsilon`）：

| 文件 | 内容 | 上游路径 |
|---|---|---|
| `r6rs.scm` | R6RS 报告正文的示例，按章节分组 | `test/r6rs.scm` |
| `r6rs-lib.scm` | R6RS 标准库报告的示例，按库分组 | `test/r6rs-lib.scm` |
| `r6rs-more.scm` | 实现级回归（`syntax-case`、`library`、卫生边界等） | `test/r6rs-more.scm` |

- 仓库：<https://github.com/fujita-y/ypsilon>
- 提交：`94b47a7256836dac1be918d0c9155b5a7307c76e`（2026-05-04）
- 许可：BSD-3-Clause，`upstream/LICENSE.ypsilon`

只做了两处适配，都在 harness 侧、不改动上游文件：

1. 上游首行的 `(import (core) (test-lite))` 现在走真正的库系统：
   `(core)` 由 harness 注册为标准环境的别名，`prelude.scm` 本身就是一个
   `(library (test-lite) ...)`。
2. `prelude.scm` 复刻了上游 `(test-lite)` 中本语料用到的 API
   （`test-begin/end`、`test-equal`、`test-eval!`、各 violation 断言），
   并把结果按 `#PASS`/`#FAIL` 行写到当前输出端口。

上游 `include` 示例用到相对路径 `./test/flib.ss`、`./test/glib.ss`；仓库
根部的 `test/` 放了这两个小 fixture（README 之外的兼容数据）。

## 运行

```sh
# 全套（普通 cargo test 就会跑，失败即回归）
bash scripts/test.sh

# 看进度与逐条失败原因
cargo test --test r6rs_suites -- --nocapture

# 实现推进后更新基线（会把当前通过的用例写进 baseline/）
R6RS_BLESS=1 cargo test --test r6rs_suites
```

## 基线机制

`baseline/<suite>.txt` 每份记录：

- 首行 `# fnv1a64 <hash>`：锁定 `upstream/` 对应文件的字节级摘要，
  语料被改动/截断时测试立刻报错（改语料必须同步改摘要）。
- 其余每行一个当前必须继续通过的用例名（`章节/用例名`）。

`tests/r6rs_suites.rs` 断言"基线中的用例全部通过"，因此实现只能前进、
不能悄悄退化；新通过的用例不阻塞测试，跑一次 `R6RS_BLESS=1` 收进基线。
初始基线为空，是因为当前 reader 还读不了这些 R6RS 文件——这不是
"通过"，进度报告会显示 `0/N`。

violation 类断言（`test-assertion-violation` 等）在条件系统实现前会
走 `guard` 报错，计为失败；harness 绝不把"没等到异常"当成通过。
