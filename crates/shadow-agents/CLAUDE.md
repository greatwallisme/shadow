# shadow-agents — 自定义 agent 定义与优先级（018）

## 模块

- `agent.rs` — 自定义 agent 定义模型
- `loader.rs` — 加载与优先级语义（多来源同名 agent 的解析次序）

## 模板变量面（REQ-SHADOW-042-AGENTS）

agent 正文（system prompt 身份层）在 **spawn 时**（`compose_child_prefix`）经
`shadow-protocol::template_render` 单源渲染，cwd/会话 id/effort 读**活 cell**（会话中
`/cd`、`/effort` 翻转对下一次 spawn 立即可见）：

| 变量 | 渲染为 | 本面行为 |
| --- | --- | --- |
| `${SHADOW_PROJECT_DIR}` | 项目 cwd | 渲染 |
| `${SHADOW_SESSION_ID}` | 会话 id | 有值渲染；无会话保留原文 |
| `${SHADOW_EFFORT}` | effort 档 | 有值渲染；未设置保留原文 |
| `${SHADOW_SKILL_DIR}` | —（agent 无 skill 目录来源） | **恒保留原文** |

```markdown
<!-- .shadow/agents/reviewer.md 正文示例 -->
你在 ${SHADOW_PROJECT_DIR} 内做只读评审；会话 ${SHADOW_SESSION_ID}，effort=${SHADOW_EFFORT}。
```

## 边界

- frontmatter 切分与列表值语法（`parse_list`，SK-7/AG-3 收敛）用 `shadow-frontmatter` 单源；agent 专属字段集留在本 crate
- agent 定义影响 system prompt 组装——前缀稳定纪律（005）同样适用

## 验证

```bash
cargo test -p shadow-agents          # 含内联 tests
cargo clippy -p shadow-agents --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-agents.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-agents.spec.md   # 跨 crate 一律 --code .
```
