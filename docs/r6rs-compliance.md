# R6RS 符合性清单

本文列出 scheme-rs 对 R6RS 的覆盖情况、有意偏差与已知取舍。验证依据是
`tests/scm/r6rs/upstream/` 的三个语料（Ypsilon，BSD-3-Clause，见该项目
`README.md`）：报告正文示例、标准库示例、实现级回归。总计划与阶段记录见
[r6rs-plan.md](r6rs-plan.md)。

当前通过率（`cargo test --test r6rs_suites -- --nocapture`）：

| 语料 | 断言 | 失败 | 出错的顶层 form |
|---|---|---|---|
| `r6rs.scm`（报告正文） | 571/571 | 0 | 3 |
| `r6rs-lib.scm`（标准库） | 298/298 | 0 | 6 |
| `r6rs-more.scm`（实现级回归） | 29/29 | 0 | 4 |

此外 `tests/r6rs_larceny.rs` 端到端跑 Larceny 的真实 R6RS 程序
（`test/R6RS/`，见 `tests/scm/r6rs/upstream-larceny/`）：6/6 通过，
包括 Larceny 的 R6RS 回归程序（ticket 515/536/539）与记录/异常示例。
`tests/r6rs_msgpack.rs` 加载第三方库 r6rs-msgpack（`(msgpack)`，BSD-2：
`syntax-case`/`eval`/`environment`/bytevector 位运算）并核对它的
pack/unpack 精确编码。
`tests/r6rs_chez_srfi.rs` 运行引入的 chez-srfi 可移植库
（`tests/scm/r6rs/chez-srfi`，MIT）：SRFI 5 `let`（含 `tests/let.sps`
的全部用例）与 SRFI 39 `parameters`。

## 语言模式

R6RS 是 `Dialect::R6rs`，与默认的 R5RS 模式共存、互不影响：

- 启用方式：源文件首行 `#!r6rs`、CLI `--r6rs`、`.sls`/`.r6rs` 后缀；
- reader 按 `#!r6rs` 切换大小写敏感与 R6RS 词法；
- body 内 `define` 用 `letrec*` 语义；`letrec` 未初始化引用按 `&assertion`；
- `import` 解析为真正的库导入；R5RS 的 `require` 保持原样。

R5RS 的默认行为、三套套件与真实程序全程全绿（`bash scripts/test.sh`）。

## 完整支持的部分

- **词法**：大小写敏感、`#|...|#`（嵌套）、`#;`、`[ ]`、`|...|`、R6RS
  字符名与 `#\x...`、字符串 `\x..;` 与行延续、`#'`/`` #` ``/`#,`/`#,@`、
  `#vu8(...)`、`s|f|d|l` 指数与 `<mantissa width>`、`+inf.0`/`+nan.0`、
  复数字面量（`3+4i`、`+i`、`1.1@2.2`）。
- **核心表达式**：`letrec*`、`when`、`unless`、`case-lambda`、
  `let-values`/`let*-values`、`define-values`、`assert`、`do`、`guard`；
  报告 §10 的展开过程限制（定义与已用绑定冲突时报语法违规）。
- **quasiquotation**：多操作数 `(unquote e ...)`/`(unquote-splicing e ...)`
  与嵌套 `,,@`。
- **数字塔**：完整复数（直角/极坐标、精确零虚部规范化）、
  `div`/`mod`/`div0`/`mod0`/`div-and-mod`/`exact-integer-sqrt`、
  `(rnrs arithmetic fixnums)`/`flonums`/`bitwise`、`boolean=?`/`symbol=?`、
  `rationalize` 的无穷退化区间、`fixnum->flonum`、`&no-infinities`/
  `&no-nans` 限制条件。
- **库系统**：`library`/`export`/`(rename ...)`/`import` 与
  `only`/`except`/`prefix`/`rename`/`for` import set、按名字解析、磁盘
  `.sls` 加载（含循环依赖检测）、导入绑定共享 location、宏导出保持卫生、
  `(rnrs eval)` 的 `eval`/`environment`；内建派生语法（`let`/`cond`…）也作为
  库绑定，可被 `only`/`rename`/`prefix` 导入（chez-srfi 的 `(srfi :5 let)`
  这类库依赖 `(rename (rnrs) (let ...))`）；**每个 `(rnrs X)` 子库按报告
  各章的导出清单拆分**（`src/library_exports.rs`，报告收割生成），`(only
  (rnrs base) …)` 之外的过程在库体里是 unbound；内建派生形式展开里引用的
  过程绑定（call/cc、call-with-values、memv、record-constructor 等）经
  卫生引用锚定标准环境，窄导入下照常工作。
- **记录/哈希表/枚举**：三套记录库（句法/过程/检查层）、`(rnrs hashtables)`
  （含自定义 hash/等价）、`(rnrs enums)` 与 `define-enumeration`。
- **条件与异常**：复合 `condition`、`define-condition-type`、标准条件类型、
  `raise`/`raise-continuable`/`with-exception-handler`/`guard`。
- **Unicode**：完整大小写映射（含最终 sigma）、`char-general-category`、
  规范化（NFC/NFD/NFKC/NFKD）。
- **I/O**：bytevector 端口、字符/字节访问器；**真正的转码层**——
  transcoder 按 codec（UTF-8/UTF-16 含 BOM 自动检测/Latin-1）解码与编码
  字节，eol-style 在输入方向把所有行尾编码折叠成单个 linefeed、输出方向
  按 codec 展开各行尾（`none` 与 `lf` 等价），error-handling-mode 的
  ignore/replace/raise 三种行为在两个方向都实现；binary/textual 端口
  按报告 §8.3 划分（字节端口无 transcoder 为 binary，挂 transcoder 即
  textual；`transcoded-port` 要求 binary 端口）；`file-options` 的
  no-create/no-fail/no-truncate 按 §8.2.2 语义生效；`&i/o-*` 细分条件
  （decoding/encoding/filename/already-exists/does-not-exist/protection/
  read/write/port，含字段访问器）在出错时携带 port/filename/char；
  **自定义端口**：`make-custom-binary/textual-input/output(-input/output)-port`
  全部六个，`read!`/`write!`/`get-position`/`set-position!`/`close`
  经求值机帧调用（put-*/write/display/newline/flush、get-*/port-eof?/
  port-position/close-port 都走帧），`call-with-port` 的关闭钩子同样。
- **Bytevector 补全**：全部定宽整数访问器 + IEEE-754
  `bytevector-ieee-single/double-(native-)ref/set!`，以及
  `string->utf8/16/32`、`utf8/16/32->string`（含 BOM 检测与
  replacement 语义）。
- **`syntax-case`**：过程型 transformer、语法对象、`syntax`/
  `quasisyntax`/`unsyntax`、`with-syntax`、`syntax->datum`/`datum->syntax`、
  `identifier?`/`free-identifier=?`/`bound-identifier=?`/
  `generate-temporaries`、`identifier-syntax`/`make-variable-transformer`、
  `(... <template>)` 省略号转义；`define-syntax`/`let-syntax` 的右值可以是
  过程型 transformer（`lambda`），body 与 `let-syntax` 内的
  `identifier-syntax`（`make-variable-transformer`）同样生效；模式变量
  逃出 `syntax-case` 作用域、被嵌套 transformer 引用时按 §12.4 报语法
  违规（静态检查，模板/绑定位置的合法引用不误报）；syntax-rules 模板里的
  quasiquote 不再泄漏卫生重命名符号（宏生成宏输出的 quoted 数据以原名
  呈现）；`map`/`for-all`/`fold-right` 等列表过程对语法对象参数只剥外层
  包装，元素级语法对象与重命名保持原样（sweet-macros / issue 54 依赖）。
- **`(rnrs r5rs)`**：R6RS 报告里 R5RS 兼容库所需的绑定都在标准环境里。
- **`(rnrs programs)`/`(rnrs files)`/`(rnrs sorting)`**：
  `command-line`/`exit`、`file-exists?`/`delete-file`/`open-file-*`、
  `list-sort`/`vector-sort`/`vector-sort!`。
- **`(rnrs base)` 补全**：`boolean=?`/`symbol=?`、`vector-map`/
  `vector-for-each`/`string-for-each`。

## 有意的偏差与限制

### 库与导入

- 顶层程序禁止重定义导入的绑定（报告要求），但**库体**允许遮蔽（Ypsilon
  语料里自造 `define-values`/`define-record-type` 的库依赖这一点）；副作用
  是语料里 9 个"报告参考实现"用例（`r6rs.scm` 的 `and`/`or`、
  `r6rs-lib.scm` 的 `let`/`case`/`cond`/`with-syntax`/`identifier-syntax`）
  以顶层 `define-syntax` 重定义标准绑定——在报告里它们位于 `(rnrs base)`/
  `(rnrs syntax-case)` 库体内部（首次定义、非重定义），展平到语料顶层后
  被本实现的严格检查拒绝，计为顶层 form 出错；
- 库版本引用只参与名字匹配，不做版本校验；`for` 的 phase level 被接受
  但忽略（所有子库都在同一环境）；
- 顶层环境隐式 `(import (rnrs))`，"未导入即未绑定"的严格校验只在**库体**
  按 import set 生效，顶层不实施（语料与 REPL 依赖隐式全量）；
- 内建特殊形式（`guard`/`do`/`with-syntax`/`define-record-type`…）按名字
  解析、不经导入过滤——关键字级别的导入严格性未实施；其展开里引用的
  过程绑定已做卫生锚定，窄导入下语义完整；
- 子库导出清单按报告收割（`src/library_exports.rs`），`syntax-rules`
  按形状识别而非绑定，故不在导出表内；`define-values` 等报告之外的
  实现扩展只能经 `(rnrs)` 全量库获得。

### `syntax-case` / `syntax-rules`

- SRFI-149 的"省略号跟在含不同嵌套深度的子模板后"扩展（`(a b ...) ...`、
  `[Var ... Var2 ...] ...` 等混合 rank）已支持：每层省略号只推进
  **有效深度最大**的那组模式变量（剩余深度减去模板内已消耗的省略号），
  且要求这组等长；自定义省略号、被绑定的省略号标识符使 `...` 失去含义、
  显式指定的省略号标识符被绑定时报错也都实现；显式省略号按符号同一性
  （`bound-identifier=?`）匹配，默认 `...` 按 `free-identifier=?`（未绑定
  且根名为 `...`）匹配；
- Larceny 的 `be-like-begin-alt`/`renamed ellipsis and literal` 系列
  （宏模板里生成的内层 `syntax-rules` 用改名后的 `...` 当省略号）已支持；
  剩一例已知的实现差异：`(syntax-rules () ((n m dots ...) ...))` 这类
  **同一模式里同时出现**"外层模式变量替换进来的 `...`"与"模板引入的
  改名 `...`"时，本实现把两者都按默认省略号识别并报"同层多个省略号"
  （`r6rs-more` form 149），Larceny/Ypsilon 则把后者当省略号、前者当
  模式变量；
- `datum->syntax` 按 template-id 的词法环境给**已绑定**的标识符附加上下文
  （未绑定的保持原样，以便被模板引入的绑定捕获），库内省用例
  （`library inspection`）通过；
- body 内的过程型 transformer 在展开期求值（近似报告语义），其捕获的
  自由标识符用启发式分析参与 §10 判定；
- 模式变量逃逸检查是**静态近似**：识别 `syntax`/`quasisyntax`/
  `syntax-case`/`with-syntax`/`let`/`lambda`/`define` 等核心形式的绑定
  结构；`do`/`case` 等派生形式的绑定位置未逐一区分（绑定名恰与外层
  模式变量同名的极端写法可能误报）；
- `destructuring-match`/`destructuring-bind` 是 Ypsilon 的私有扩展宏，
  语料里也没有定义，维持 unbound（`r6rs-more` form 174–176）。

### 数字与常量

- `(expt 0 -5)` 报除零错误（报告该情形 unspecified，Ypsilon 返回
  `+nan.0+nan.0i`）；
- `(magnitude 1.1@2.2)`/`(angle 1.1@2.2)` 因内部用直角坐标存储不保证
  与输入完全相等。
- R6RS 下常量（`quote` 得到的向量）不可变，`vector-set!` 按 `&assertion`
  报错；R5RS 模式保持可变。

### I/O

- UTF-16 输出方向不带 BOM、默认大端（与 `string->utf16` 一致）；输入方向
  BOM 自动检测，无 BOM 时按大端；`read`/`get-datum` 在 raise 模式的
  transcoder 下不触发 `&i/o-decoding`（reader 走宽松路径，`get-char`/
  `get-line`/`get-string-*` 才传播 raise）；
- `lookahead-char`/`lookahead-u8` 在文件/bytevector 端口上的 peek 会把
  原始字节取入内部 pushback，`port-position` 反映的是逻辑位置
  （FileIn 类端口未提供 `port-position`，与此前一致）；
- `standard-input-port` 等三个标准端口保持 textual（报告里它们是
  binary）；
- `buffer-mode` 记录但不影响实际缓冲行为；`(file-options …)` 里报告之外
  的符号被忽略；
- `read`/`get-datum` 尚不支持自定义端口（reader 是同步拉取，未逐字符
  帧化）；其它字符/字节访问器全部经帧驱动。

### 其它

- 求值中途出错时，Scheme 写的 `dynamic-wind` after thunk 不执行（与 R5RS
  模式的既有取舍一致）；
- hashtable 是线性扫描（正确性优先，未做专门性能优化）。
