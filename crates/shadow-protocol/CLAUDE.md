# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-protocol — 事件契约与会话 wire schema 的唯一真源

`shadow-core` / `shadow-tui` / `shadow-cli` / `shadow-sdk` / `shadow-server` 共享的
类型化 `Event` 事件模型与 JSONL 会话文件格式的唯一定义点（HLD §2，合约 001 协议层）。
**任何组件不得自建事件词汇表或 wire schema。**

## 模块

- `event.rs` — `Event` / `EventKind`（内部标签 `snake_case`，serde 内部标签产生 `type` 判别符）；
  每事件一行 JSON：共享 envelope（`seq` / `ts` / `turn_id`）+ 变体字段
- `session.rs` — `SessionHeader`（会话文件首行，含 `FORMAT_ID = "shadow-session"` 与 `SessionVersion`）+ 会话 wire schema；
  `lib.rs` 的 `CURRENT_SESSION_VERSION` 在磁盘 schema 变化时必须 bump，并在 `shadow-contract` 加迁移步骤（HLD §2.5）
- 敏感键 redaction 单源：`api_key` / `key` / 密码 / token 等叶子键名的权威清单。
  所有 redaction 面（`shadow-audit`、`shadow-config` 显示守卫、`shadow-rollout` 导出、
  `shadow-ssh` 日志）从 re-export 匹配同一份清单，**不允许任何面自建清单漂移**

## 边界（合约硬约束）

- 本 crate 保持零内部依赖、无 I/O、无业务逻辑：它只是数据契约
- 新增事件变体 = 全系统词汇表扩展，须同步评审 TUI 渲染 / SDK RPC / server 转发 / rollout 持久化四个消费面
- schema 变更受 shadow-034 契约冻结约束：v1 后 session JSONL 格式只能走版本化迁移，禁止静默变更

## 验证

```bash
cargo test -p shadow-protocol
cargo clippy -p shadow-protocol --all-targets   # 零警告
```
