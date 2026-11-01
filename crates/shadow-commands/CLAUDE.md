# shadow-commands — 斜杠命令系统（014）

## 模块

- `commands.rs` — 斜杠命令分派：内置（`/status`、`/help`）+ 用户命令（markdown 体或 Lua 脚本）；插件命令隔离在 `plugin:<name>:<cmd>` 命名空间防碰撞；未知命令返回 `CommandError::UnknownCommand`；MCP server prompt 命令节点（226：`Command::McpPrompt`，命名单源 `mcp__<server>__<prompt>`，参数按位 zip `zip_prompt_arguments`；同步分派器只报路由契约，`prompts/get` 执行面在 shadow-cli 交互环拦截）
- 内联 `tests`

## 模板变量面（REQ-SHADOW-042-COMMANDS）

用户命令的 **Markdown 正文**在 dispatch 时经 `shadow-protocol::template_render` 单源渲染
（`with_render_cells` 挂宿主共享 cell——`/cd`、`/effort` 翻转对下一次 dispatch 立即可见；
未挂 cells 时全部形式保留原文）：

| 变量 | 渲染为 | 本面行为 |
| --- | --- | --- |
| `${SHADOW_PROJECT_DIR}` | 项目 cwd（活 cell） | 渲染 |
| `${SHADOW_SESSION_ID}` | 会话 id（活 cell） | 有值渲染；无会话保留原文 |
| `${SHADOW_EFFORT}` | effort 档（活 cell） | 有值渲染；未设置保留原文 |
| `${SHADOW_SKILL_DIR}` | —（command 无 skill 目录来源） | **恒保留原文** |

```markdown
<!-- ~/.shadow/commands/deploy.md -->
检查 ${SHADOW_PROJECT_DIR} 的未提交变更；会话 ${SHADOW_SESSION_ID}。
```

Lua 命令与内置命令不渲染；参数提交经 `zip_prompt_arguments` 按位注入（无 CC 的 args
声明数组形状）。

## 边界

- Lua 扩展命令经 `shadow-lua`（`LuaSandbox`/`RegisteredCommand`）执行，勿在此做沙箱逻辑
- `/experimental` 命令逻辑在 `shadow-flags`（221 接线）：此处只有 `Builtin::Experimental`
  壳（穷举枚举 + 非交互 usage 文案），交互面由 shadow-cli 的 `route_submit` 拦截并持
  `FlagState`

## 验证

```bash
cargo test -p shadow-commands
cargo clippy -p shadow-commands --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-commands.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-commands.spec.md   # 跨 crate 一律 --code .
```
