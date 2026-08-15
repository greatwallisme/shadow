# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-commands — 斜杠命令系统（合约 014）

## 模块

- `commands.rs` — 斜杠命令分派：内置（`/status`、`/help`）+ 用户命令（markdown 体或 Lua 脚本）；
  插件命令隔离在 `plugin:<name>:<cmd>` 命名空间防碰撞；未知命令返回 `CommandError::UnknownCommand`
- 内联 `tests`

## 边界

- Lua 扩展命令经 `shadow-lua`（`LuaSandbox`/`RegisteredCommand`）执行，勿在此做沙箱逻辑
- `/experimental` 命令逻辑（`ExperimentalCommand`）在 `shadow-flags`，不在此 crate

## 验证

```bash
cargo test -p shadow-commands
cargo clippy -p shadow-commands --all-targets
agent-spec lifecycle --code crates/shadow-commands specs/shadow-014-slash-commands.spec.md
```
