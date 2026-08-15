# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-hooks — 生命周期钩子系统（合约 013）

## 模块

- `event.rs` — 16 个 v1 核心 `HookEvent`
- `registry.rs` — `HookSpec`；钩子只可见 `allowed_env_vars` 白名单环境变量（秘密不泄漏给钩子命令）
- `runner.rs` / `http.rs` — 执行器

## 语义

- 4 种 `HookCommand`：`command` / `prompt` / `http` / `agent`
- 决策：`pre_tool_use` 可 `block` 工具或 `rewrite` 其输入；`config_change` exit 2 否决变更；
  `blocked` 在钩子设 `continue_on_block` 时软化为 `continue`
- 失败：`FailedAbort` 停止操作与后续钩子；`FailedContinue` 继续
- 执行：`sync`（awaited）或 `async`/`asyncRewake`（后台）；支持 `once` 配额与每钩子 `timeout`

## 验证

```bash
cargo test -p shadow-hooks --test four_kinds
cargo test -p shadow-hooks          # 含内联 tests
cargo clippy -p shadow-hooks --all-targets
agent-spec lifecycle --code crates/shadow-hooks specs/shadow-013-hooks-system.spec.md
```
