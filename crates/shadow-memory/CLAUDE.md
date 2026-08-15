# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-memory — 跨会话结构化记忆与 auto-dream（合约 025）

记忆 = 纯 markdown 主题文件目录 + `MEMORY.md` 索引。
**无向量、无 embedding、无语义检索（PRD §1.3 硬约束）。**

## 结构与常量

- `MemoryStore::open(base, project_root)` — 打开存储；`append` 追加主题文件并更新索引
- 回忆 = 常驻系统提示的 `MEMORY.md` 索引 + 对主题文件的 grep（`grep_recall`，
  受扫描上限与单轮返回条数硬帽约束，常量在 lib.rs 顶部集中定义）
- 索引硬帽：至多 200 行 / 25 KiB（`write_index_capped`）
- `DreamPass::run` — dream 整合（手动 `/dream` 或会话尾空闲触发），四阶段，`.consolidate-lock` 下运行；
  锁获取必须原子（历史 TOCTOU 教训）
- `absolutize_dates` — 相对日期写盘前转绝对日期

## 边界

- frontmatter 切分用 `shadow-frontmatter` 单源；字段集（`MemoryType` 等）留在本 crate
- 不要为记忆做任何「智能」检索扩展——grep 是设计决定，不是欠账

## 验证

```bash
cargo test -p shadow-memory
cargo clippy -p shadow-memory --all-targets
agent-spec lifecycle --code crates/shadow-memory specs/shadow-025-auto-memory.spec.md
```
