# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-skills — Agent Skills（合约 017）

## 模块

- `discovery.rs` — SKILL.md 发现
- `skill.rs` — `SkillLoader` / `Skill`：SKILL.md 解析（frontmatter 切分单源在 `shadow-frontmatter`）
- `manager.rs` — `SkillManager`：增量 `skill_listing` 注入，`sentSkillNames` 去重；
  gitignore 风格 `paths` 条件激活；双重调用门控（`user-invocable` / `disable-model-invocation`）

## 边界

- skill_listing 注入是稳定前缀的一部分——注入时序变化会破坏缓存前缀（005 latch 纪律）
- 不做语义匹配 / 向量检索；激活只由 `paths` 与显式调用决定

## 验证

```bash
cargo test -p shadow-skills          # 含内联 tests
cargo clippy -p shadow-skills --all-targets
agent-spec lifecycle --code crates/shadow-skills specs/shadow-017-skills.spec.md
```
