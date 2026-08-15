# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-audit — 审计日志（合约 031）

审计复用会话 JSONL 作为真源：每个工具调用、消息、权限决策已作为类型化事件落盘。
本 crate 把这些事件投影为可审计、已脱敏的导出，并提供**永不阻塞主会话**的追加路径——
审计写失败只记录并作为 `error` 事件浮出流中，不中断 agent。

## 边界

- 脱敏：敏感字段（`api_key` / `key` / 密码 / token）写盘或导出前替换 `<redacted>`；
  敏感键清单 re-export 自 `shadow-protocol` 单源，**各面不得自建清单漂移**
- 注意 redaction 匹配的实现须有界（历史上有清洗匹配死循环教训）

## 验证

```bash
cargo test -p shadow-audit --test audit
cargo clippy -p shadow-audit --all-targets
agent-spec lifecycle --code crates/shadow-audit specs/shadow-031-auth-audit.spec.md
```
