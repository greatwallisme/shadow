spec: task
name: "shadow-116-m3-warmup-prefix-cost-alignment"
inherits: project
tags: [m3, review-fix, provider, anthropic, class-level, caching, done]
depends: [shadow-100-m3-anthropic-resilience]
estimate: 0.5d
---

## 意图

处置 M3 八轮评审 finding：**warm-up 全会话截断的成本与命中对齐问题**——`warmup_message_prefix` 保留到最后一 user 消息（长会话预热请求发送全量会话，此前 `truncate(1)` 只发一条，首轮成本翻倍）；tool-first resume 形状（尾部 `[.., assistant(tool_use), tool]`）下 warm-up 的 message-level marker 落在 user 消息、真实请求的 marker 落在最后 tool 消息——"prime 下一个请求复用的精确前缀"目标在该形状下部分落空。

事实链：`warmup_message_prefix`（anthropic/mod.rs:774-779）取最后 user + 1；warm-up 截断点（user 消息）的 marker 与真实请求 `build_body → map_messages` 的最后消息 marker 不同位（`test_warmup_preserves_message_marker_prefix` 断言的是**全会话保留**形状——末尾即 user 时两者一致，tool 尾部时不一致）。

**决策副作用成本（R8 反思强制前置④）**：100 合约决策"截断到最后 user"只评估了合法性（不 400），未评估成本（长会话全量预热）与命中对齐（marker 位差）。

## 已定决策

- **成本与命中评估定案**：warm-up 保留到最后一 user 消息的**合法性收益**（tool 对不拆散、无 user 降级）保持；**成本控制**——首次请求为长会话（resume）时，预热请求与真实请求同前缀段命中已覆盖（system+tools+到 user 的前缀），user 之后的尾部段（tool 对）未预热——将该形状的命中局限与成本写入注释（文档化接受），不改变截断语义。
- **marker 对齐验证**：新增测试断言 tool-first resume 形状下 warm-up body 与真实请求 body 在**到 user 消息为止的前缀字节一致**（含 system/tools marker）——确认该段命中成立；尾部段（tool 消息）不预热属已文档化局限。
- **长会话成本注释**：`warmup_message_prefix` 文档注明"resume 长会话首轮预热发送全量前缀（一次性成本，换取后续轮命中）"——决策副作用显式记录。
- **零回归纪律**：100 既有场景原样通过——`test_warmup_tool_first_conversation_not_400`、`test_warmup_preserves_message_marker_prefix`、`test_warmup_no_legal_prefix_degrades`、`test_warmup_degrades_without_legal_prefix_no_panic`。〔116 修订 2026-09-25 复审 F-1〕降级语义不动（Failed + 零派发 + 回退，「禁止做」继续成立）；`warm_up` 对无 user 形状由 `Ok(())` 改为携带原因的 `InvalidRequest` Err，该测试断言随之归真，`provider_warmup` 诊断面在零派发臂也携带 error 细节（PR-2「不静默」闭环）。

## 边界

### 允许修改
- crates/shadow-provider/src/anthropic/mod.rs（注释/文档 + 若需暴露前缀比较辅助）
- crates/shadow-provider/src/anthropic/tests.rs（前缀对齐测试）

### 禁止做
- 不允许改变 warm-up 截断语义（最后一 user 消息保留是 100 定案）
- 不允许发送不含最后 user 消息的非法 warm-up（合法性不动）
- 不允许删除无 user 降级路径（degrade 语义不动）

## 完成条件

场景: tool-first resume 前缀段一致（critical）
  测试:
    过滤: test_warmup_prefix_alignment_tool_tail
    层级: 单元
  假设 会话尾部为 [.., assistant(tool_use), tool] 的 resume 形状
  当 构建 warm-up body 与真实请求 body
  那么 两者到最后一 user 消息为止的消息块字节一致
  并且 warm-up 不发送非法形状（工具对不拆散）

场景: 长会话成本文档化
  测试:
    过滤: test_warmup_prefix_docs_note_cost
    层级: 单元
  当 检查 warmup_message_prefix 文档注释
  那么 注明 resume 长会话的全量前缀成本

场景: 无 user 降级保留（零回归）
  测试:
    过滤: test_warmup_no_legal_prefix_degrades
    层级: 单元
  当 会话无 user 消息（既有场景 `test_warmup_tool_first_conversation_not_400`、`test_warmup_preserves_message_marker_prefix`、`test_warmup_no_legal_prefix_degrades`、`test_warmup_degrades_without_legal_prefix_no_panic` 原样通过）
  那么 warm-up 降级（Failed）且不发非法请求，且降级 Err 携带显式原因（〔116 修订 2026-09-25 复审 F-1〕）
