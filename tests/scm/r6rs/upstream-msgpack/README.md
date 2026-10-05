# r6rs-msgpack（第三方 R6RS 库）

`msgpack.sls` 是 ktakashi/r6rs-msgpack 的 MessagePack 实现，逐字取自上游
（BSD-2-Clause，版权声明保留在文件头部）。

- 仓库：<https://github.com/ktakashi/r6rs-msgpack>
- 路径：`msgpack.sls`（库名 `(msgpack)`）

它是一份"真家伙"：500+ 行 R6RS，使用 `syntax-case`/`define-syntax`/
`datum->syntax`/`eval`/`environment`、`(rnrs mutable-pairs)`、位运算与
bytevector，正好用来压测解释器。驱动见 `tests/r6rs_msgpack.rs`。

已知上游怪癖（不是解释器问题）：负 fixint（`-32..-1`）编码用了
`(abs message)`，`(pack -1)` 得到 `#vu8(#xE1)` 而不是规范的 `#vu8(#xFF)`，
其自带测试也这么断言，故 round-trip 对 `-32..-1` 不成立；本测试只覆盖
其它取值。
