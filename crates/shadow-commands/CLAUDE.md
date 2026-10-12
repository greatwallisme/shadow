# shadow-commands — 斜杠命令系统（014）

## 模块

- `commands.rs` — 斜杠命令分派：内置（`/status`、`/help`）+ 用户命令（markdown 体或 Lua 脚本）；插件命令隔离在 `plugin:<name>:<cmd>` 命名空间防碰撞；未知命令返回 `CommandError::UnknownCommand`；MCP server prompt 命令节点（226：`Command::McpPrompt`，命名单源 `mcp__<server>__<prompt>`，参数按位 zip `zip_prompt_arguments`；同步分派器只报路由契约，`prompts/get` 执行面在 shadow-cli 交互环拦截）
- 内联 `tests`

## 边界

- Lua 扩展命令经 `shadow-lua`（`LuaSandbox`/`RegisteredCommand`）执行，勿在此做沙箱逻辑
- `/experimental` 命令逻辑在 `shadow-flags`（221 接线）：此处只有 `Builtin::Experimental`
  壳（穷举枚举 + 非交互 usage 文案），交互面由 shadow-cli 的 `route_submit` 拦截并持
  `FlagState`

## 验证

```bash
cargo test -p shadow-commands
cargo clippy -p shadow-commands --all-targets
agent-spec lifecycle --code . specs/capabilities/shadow-commands.spec.md   # 跨 crate 一律 --code .
```
