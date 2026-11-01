# shadow-frontmatter — markdown frontmatter 单源（块切分 + 列表值语法）

每个 markdown 承载 crate（agents / skills / instructions / memory）的主题文件都以同样的 `---` 分界 frontmatter 块开头。共享语法**只实现一次**在本 crate：

- 块切分：CRLF 容错（Windows checkout 解析一致）+ UTF-8 BOM 剥离 + 定界符行尾空白忽略 +
  混合行尾按位置取最先闭合 + 末行 `---` 无尾换行也能闭合（闭合行后仅剩的尾随 CR/空白一并
  消费，不落 body）；空 frontmatter 双形态历史行为冻结（`---\n---` 拒、`---\n\n---` 空块），
  块切分语义由 shadow-220 合约冻结
- 列表值语法：`parse_list`（2026-09-21 SK-7/AG-3 收敛；2026-10-05 批3b修订引号语义归真）——方括号包裹可选；**段首引号开组**：引号段为整体条目，段内空白/逗号不分隔（`["a b"]` 是一条 `a b`），词中引号是字面字符（`don't.md` 保持一条）；分隔器种类取决于是否存在**非引号内**逗号（有=按逗号切，无=按空白切）；skills `paths`/`allowed-tools` 与 agents `tools` 同源，禁止消费 crate 自写列表切分
- 布尔值语法：`parse_bool`（2026-09-22 AG-7 收敛）——`true/yes/on/1` / `false/no/off/0`（大小写不敏感、容忍首尾空白，toml 超集）；skills/config 共用，禁止消费 crate 自写布尔解析

**领域字段集留在各消费 crate**——字段叫什么、必不必备、值域如何，按领域不同。

## 边界

- 保持零依赖、极小面；不往这里加任何领域字段知识（字段集/字段语义不落本 crate）

## 验证

```bash
cargo test -p shadow-frontmatter
cargo clippy -p shadow-frontmatter --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-frontmatter.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-frontmatter.spec.md   # 跨 crate 一律 --code .
```
