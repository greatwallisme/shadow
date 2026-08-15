# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-instructions — 项目指令文件覆写层（合约 023）

发现 `AGENTS.md` / `CLAUDE.md` 指令文件并构建**稳定系统提示前缀**（HLD §7.1）。

## 模块

- `loader.rs` — 发现与优先级语义（多级目录 / 用户级与项目级合并）
- 内联 `tests`

## 边界

- 项目未受信（`projectTrust`，`shadow-config`）前不读取项目 instructions（安全硬约束）
- 指令前缀是缓存稳定前缀的组成部分（005）：加载时序与拼接次序变化都会破缓存
- frontmatter 切分单源在 `shadow-frontmatter`

## 验证

```bash
cargo test -p shadow-instructions --test discovery
cargo clippy -p shadow-instructions --all-targets
agent-spec lifecycle --code crates/shadow-instructions specs/shadow-023-project-instruction-files.spec.md
```
