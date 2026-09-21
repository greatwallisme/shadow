# shadow-frontmatter — markdown frontmatter 单源（块切分 + 列表值语法）

每个 markdown 承载 crate（agents / skills / instructions / memory）的主题文件都以同样的 `---` 分界 frontmatter 块开头。共享语法**只实现一次**在本 crate：

- 块切分：CRLF 容错（Windows checkout 解析一致）；末行 `---` 无尾换行也能闭合块（EOF 前可选 CR）
- 列表值语法：`parse_list`（2026-09-21 SK-7/AG-3 收敛）——方括号包裹可选，逗号或空白切分、引号剥离；skills `paths`/`allowed-tools` 与 agents `tools` 同源，禁止消费 crate 自写列表切分

**领域字段集留在各消费 crate**——字段叫什么、必不必备、值域如何，按领域不同。

## 边界

- 保持零依赖、极小面；不往这里加任何领域字段知识（字段集/字段语义不落本 crate）

## 验证

```bash
cargo test -p shadow-frontmatter
cargo clippy -p shadow-frontmatter --all-targets
```
