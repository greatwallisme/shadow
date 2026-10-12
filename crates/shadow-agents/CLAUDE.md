# shadow-agents — 自定义 agent 定义与优先级（018）

## 模块

- `agent.rs` — 自定义 agent 定义模型
- `loader.rs` — 加载与优先级语义（多来源同名 agent 的解析次序）

## 边界

- frontmatter 切分与列表值语法（`parse_list`，SK-7/AG-3 收敛）用 `shadow-frontmatter` 单源；agent 专属字段集留在本 crate
- agent 定义影响 system prompt 组装——前缀稳定纪律（005）同样适用

## 验证

```bash
cargo test -p shadow-agents          # 含内联 tests
cargo clippy -p shadow-agents --all-targets
agent-spec lifecycle --code . specs/capabilities/shadow-agents.spec.md   # 跨 crate 一律 --code .
```
