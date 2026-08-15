# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-rollout — 会话持久化（合约 003）

## 结构

- `store.rs` — 会话存储：append-only JSONL 事件日志，位于 `<project>/.shadow/sessions/`（HLD §2）。
  首行是 `shadow_protocol::SessionHeader`，其后每行一个 `shadow_protocol::Event`。
  **文件即状态，零数据库依赖（禁 SQLite/嵌入式库，PRD §1.3）**。含会话树与 resume
- 旧 `version` → 当前版本的迁移在 `shadow-contract` `migration` 模块；加载时迁移（事件保全），
  未知未来版本拒绝

## 边界

- resume 必须走迁移路径（M4 评审教训：曾有 resume 绕过迁移的断层）
- 会话导出必须过敏感键 redaction（清单单源 `shadow-protocol`）
- session JSONL 格式受 shadow-034 契约冻结；`shadow-protocol` 的 `CURRENT_SESSION_VERSION` bump 必须伴随 `shadow-contract` 迁移步骤

## 验证

```bash
cargo test -p shadow-rollout
cargo clippy -p shadow-rollout --all-targets
agent-spec lifecycle --code crates/shadow-rollout specs/shadow-003-session-persistence.spec.md
```
