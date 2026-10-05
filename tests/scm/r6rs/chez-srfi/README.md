# chez-srfi（部分引入）

本目录从 <https://github.com/weinholt/chez-srfi>（MIT，见同目录
`LICENSE`）引入可移植的 SRFI 库，配合 `tests/r6rs_chez_srfi.rs` 运行其
测试逻辑。

已引入：

| 库 | 文件 | 说明 |
|---|---|---|
| `(srfi :5 let)` | `srfi/%3a5.sls`、`srfi/%3a5/let.sls` | SRFI 5 的 `let`：支撑 rest 参数与 define 风格；库内把 `let` 重命名成 `rnrs:let` 再定义自己的 `let`，正好压测库系统与 `with-syntax` 卫生 |
| `(srfi :39 parameters)` | `srfi/%3a39.sls`、`srfi/%3a39/parameters.sls` | `make-parameter`/`parameterize` |

`tests/r6rs_chez_srfi.rs` 的用例取自 chez-srfi 的 `tests/let.sps`（缺少的
SRFI 64 断言改写成本仓库的断言）。

文件名沿用 scheme-libraries 的 `%3a`（冒号编码）约定；解释器的库加载器
同时尝试 `:` 与 `%3a` 两种路径。

尚未引入的：SRFI 1 的参考实现过于依赖 `(srfi private …)`/`(prer6rs …)`
框架与 procedure transformer 的展开期求值；SRFI 64 依赖 SRFI 1，因此
chez-srfi 的 `tests/*.sps`（用 SRFI 64 的 `check`）暂时无法整体运行。
