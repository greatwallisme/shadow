# shadow-sanitize — 提示注入防御（033）

清洗是纵深防御的一层，**从不清除对权限管道的需求**：注入的 `rm -rf` 由 `shadow-execpolicy` 拦截。

## 深度层次

1. `unicode.rs` — 外部文本进模型上下文前剥除不可见 / bidi / tag 字符（`strip_invisible`）
2. `boundary.rs` — 外部内容（工具输出、MCP 结果、文件、网页）包裹进带标签数据块（`wrap_data_block`）；data-boundary 标记拼写是模型防御指令的 key，**不得改动**
   - 参数化逃逸 `escape_delimiter_pairs`（2026-09-23 修订）：`(定界符, 逃逸拼写)` 对把调用方命名的定界符串改写为固定逃逸拼写（`ESCAPED_BEGIN_TAG`/`ESCAPED_END_TAG`），prefix-free 纪律与固定块同构；多定界符共享同一逃逸拼写时预存拼写只打一层 marker（产物去重）；消费面=023 指令前缀（三 tier 全量改写）
   - `neutralize_angle_brackets` 全仓单源（ASCII 尖括号→全角）：skills/agents 清单、memory 渲染面、172 reminder 头部、023 前缀共用
3. 权限门兜底 — 见 `shadow-execpolicy`（测试在本 crate 断言）
4. 可观测性 — 可疑发现成为会话事件 `suspicious_content`，`--debug` 可见

## 接线

- 清洗须真正到达 bash/read/grep 等边界工具输入面（M4 评审教训：曾只做到一半）；清洗单源 `sanitize_for_model_context`，禁止旁路自拼
- MCP 信任分级：untrusted 服务器输出强制清洗；trusted 输出仍过边界隔离

## 验证

```bash
cargo test -p shadow-sanitize --test defense
cargo clippy -p shadow-sanitize --all-targets
agent-spec lifecycle --code crates/shadow-sanitize specs/shadow-033-prompt-injection-defense.spec.md
```
