# 常用命令的一键入口。完整测试逻辑在 scripts/test.sh（本地与 CI 共用），
# 这里只做薄封装，避免两份逻辑漂移。

.PHONY: help build build-debugger release debugger run-debug dap repl test test-debugger quick coverage bench fmt clippy clean

help: ## 列出全部指令
	@grep -E '^[a-zA-Z_-]+:.*?## ' $(MAKEFILE_LIST) | \
		awk 'BEGIN {FS = ":.*?## "}; {printf "  make %-10s %s\n", $$1, $$2}'

build: ## 编译 debug 版（scheme-rs + scheme-rs-dap）
	cargo build --bins

build-debugger: ## 编译 debug 版调试器（target/debug/scheme-rs-dap）
	cargo build --bin scheme-rs-dap

release: ## 编译 release 版（scheme-rs + scheme-rs-dap）
	cargo build --release --bins

debugger: ## 编译 release 版调试器（target/release/scheme-rs-dap）
	cargo build --release --bin scheme-rs-dap

run-debug: debugger ## 交互式调试：make run-debug FILE=path/to/program.scm
	@test -n "$(FILE)" || (echo "usage: make run-debug FILE=path/to/program.scm" >&2; exit 2)
	./target/release/scheme-rs-dap "$(FILE)"

dap: debugger ## 启动 DAP 适配器（stdio）
	./target/release/scheme-rs-dap --stdio

repl: ## 进入 REPL
	cargo run

test: ## 完整测试门禁：fmt --check + clippy + cargo test（与 CI 一致）
	bash scripts/test.sh

test-debugger: ## 快速调试器回归：只跑 debug_engine/debug_cli/dap_debugger/debugger_e2e
	bash scripts/test.sh --debugger

quick: ## 快速冒烟：cargo test，跳过最慢的 4 个真实程序用例
	bash scripts/test.sh --quick

coverage: ## 行覆盖率报告（需要 cargo-llvm-cov，阈值 70）
	bash scripts/test.sh --coverage

bench: ## criterion 基准
	cargo bench --bench interpreter

fmt: ## 自动格式化
	cargo fmt

clippy: ## lint（-D warnings）
	cargo clippy --all-targets -- -D warnings

clean: ## 清理构建产物
	cargo clean
