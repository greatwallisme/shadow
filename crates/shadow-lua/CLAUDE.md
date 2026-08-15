# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-lua — Lua 5.4 沙箱运行时与 stdlib（合约 015/016）

mlua **必须以 `feature = "vendored"` 编译**（内嵌 Lua 源码，不依赖系统 Lua 开发库，
保证 linux/macOS/windows 三平台同源——HLD 硬约束，已在 workspace 依赖钉死）。

## 模块

- `sandbox.rs` — `LuaSandbox`：构建 mlua VM，暴露唯一 `shadow.*` 白名单入口；
  分级 `SandboxTier`（`Project` 只给安全模块，`Global` 额外获得特权模块）
- `stdlib/`（**在 crate 根、`src/` 之外**，合约 016 允许变更边界特意如此）—— 14 个
  `shadow.*` 模块：安全面 12 个（`fs` `path` `json` `regex` `glob` `time` `env` `terminal`
  `hashing` `strings` `compression` `os`）+ Global tier 特权 2 个（`process` `http`，
  受沙箱超时约束）；按文件分组在 `fs.rs` / `text.rs` / `util.rs` / `process.rs` / `http.rs`
- `register.rs` — 脚本侧 `shadow.register_tool/register_hook/register_command` 注册面
- `tool.rs` — Lua 脚本作为工具暴露给 agent
- `tests.rs` + `stdlib/tests.rs` — 内联测试

## 边界

- 沙箱立场：脚本经白名单 API 访问能力，无任意 io/os；阻塞型原生调用（process/http）
  受沙箱超时约束（instruction-hook watchdog 无法打断原生调用）
- stdlib 14 模块集是 HLD 定案，不得随意增删
- slash 命令扩展由 `shadow-commands`（依赖本 crate）承载，勿在此做命令层逻辑

## 验证

```bash
cargo test -p shadow-lua
cargo clippy -p shadow-lua --all-targets
agent-spec lifecycle --code crates/shadow-lua specs/shadow-015-lua-runtime.spec.md
```
