# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-flags — 特性开关（合约 024）

实验性、未发布特性的两级门控：

## 模块

- `registry.rs` — `FlagState`：运行时开关，经 `/experimental` 命令浏览与切换
  （`ExperimentalCommand` 在 `shadow-commands`）
- `bin/flag_demo.rs` — `shadow-flag-demo`：build-time 演示 bin

## 关键不变量

- **运行时翻转旗标不得改变 cache key**：`FlagState::cache_key` 只指纹旗标**名**，
  值切换不影响稳定前缀（005 latch 纪律）
- Build-time：`demo-buildtime` Cargo feature 经 `#[cfg]` 死码消除——字面量只在 feature 开启时
  编入产物（集成测试对编译后二进制断言）
- 过期旗标从可切换面移除，运行时值被忽略

## 验证

```bash
cargo test -p shadow-flags --test buildtime
cargo clippy -p shadow-flags --all-targets
agent-spec lifecycle --code crates/shadow-flags specs/shadow-024-feature-flags.spec.md
```
