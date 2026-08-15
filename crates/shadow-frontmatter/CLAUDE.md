# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-frontmatter — markdown frontmatter 切分单源

每个 markdown 承载 crate（agents / skills / instructions / memory）的主题文件都以同样的
`---` 分界 frontmatter 块开头。块切分规则**只实现一次**在本 crate，保证同一文件在任何
消费方解析结果一致：

- CRLF 容错（Windows checkout 解析一致）
- 末行 `---` 无尾换行也能闭合块（EOF 前可选 CR）

**字段解析留在各消费 crate**——字段集按领域不同。

## 边界

- 保持零依赖、极小面（约 100 行）；不要往这里加任何领域字段知识

## 验证

```bash
cargo test -p shadow-frontmatter
cargo clippy -p shadow-frontmatter --all-targets
```
