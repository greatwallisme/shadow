# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-sanitize — 提示注入防御（合约 033）

清洗是纵深防御的一层，**从不清除对权限管道的需求**：注入的 `rm -rf` 由 `shadow-execpolicy` 拦截。

## 深度层次

1. `unicode.rs` — Unicode 清洗：外部文本进入模型上下文前剥除不可见 / bidi / tag 字符（`strip_invisible`）
2. `boundary.rs` — 边界隔离：外部内容（工具输出、MCP 结果、文件、网页）包裹进带标签的数据块
   （`wrap_data_block`），其中的指令无法冒充系统提示；data-boundary 标记拼写是模型防御指令的 key，**不得改动**
3. 权限门兜底 — 见 `shadow-execpolicy`（测试在本 crate 断言）
4. 可观测性 — 可疑发现成为会话事件 `suspicious_content`，`--debug` 可见

## 接线

- 清洗须真正到达 bash/read/grep 等边界工具的输入面（M4 评审教训：曾只做到一半）。
  清洗单源 `sanitize_for_model_context` 统一供各消费面，禁止旁路自拼
- MCP 信任分级（`McpTrust`）：untrusted 服务器输出强制清洗；trusted 输出仍过边界隔离

## 验证

```bash
cargo test -p shadow-sanitize --test defense
cargo clippy -p shadow-sanitize --all-targets
agent-spec lifecycle --code crates/shadow-sanitize specs/shadow-033-prompt-injection-defense.spec.md
```
