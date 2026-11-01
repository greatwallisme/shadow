# shadow-audit — 审计日志（031）

审计复用会话 JSONL 作为真源：工具调用、消息、权限决策已作为类型化事件落盘；本 crate 把事件投影为可审计、已脱敏的导出，并提供**永不阻塞主会话**的追加路径——审计写失败只记录并作为 `error` 事件浮出，不中断 agent。

## 边界

- 脱敏：敏感字段写盘/导出前替换 `<redacted>`；敏感键清单 re-export 自 `shadow-protocol` 单源，**不得自建清单漂移**
- redaction 匹配实现须有界（历史上有清洗匹配死循环教训）

## 验证

```bash
cargo test -p shadow-audit --test audit
cargo clippy -p shadow-audit --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-audit.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-audit.spec.md   # 跨 crate 一律 --code .
```
