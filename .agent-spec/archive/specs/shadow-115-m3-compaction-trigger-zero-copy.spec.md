spec: task
name: "shadow-115-m3-compaction-trigger-zero-copy"
inherits: project
tags: [m3, review-fix, core, compaction, class-level, efficiency, done]
depends: [shadow-104-m3-auto-compaction-preserves-unsent-user]
estimate: 0.5d
---

## 意图

处置 M3 八轮评审效率 finding：**compact_for_turn 每轮无条件全量深拷贝**——`self.messages.get()[..sent_count()].to_vec()` 与 `self.messages.unsent().to_vec()`（agent/mod.rs:341-342）在**每个 run_turn** 执行（即使 micro 与 threshold 两个触发都不命中）；`micro_compact`/`compact` 签名均为 `&[ChatMessage]` 可借用切片，仅 `restore_unsent` 需要 clone——大会话（数千消息、数万 token）每轮全量 `ChatMessage` 深拷贝（String/tool_calls 深拷贝）是 104 修复引入的效率回归。

事实链：`let sent = self.messages.get()[..self.messages.sent_count()].to_vec();` + `let unsent = self.messages.unsent().to_vec();`（341-342）无条件执行；`micro_compact(&sent, ...)`（346）与 `compact(&sent, ...)`（367）接收 `&[ChatMessage]`；`restore_unsent(unsent)`（371/386）消费 Vec。

**决策副作用成本（R8 反思强制前置④）**：104 的"分离 sent/unsent"决策未规定实现方式——借用即可满足两个触发路径，仅触发后的 restore 需要所有权转移。

## 已定决策

- **借用优先（作用域隔离）**：`compact_for_turn` 的 sent/unsent 取**借用切片**，但借用作用域**限定在触发调用内**——`let outcome = { let sent = &self.messages.get()[..self.messages.sent_count()]; compactor.micro_compact(sent, self.last_assistant_at).await };`——触发返回后借用结束，`apply_compaction_outcome`/`restore_unsent`（&mut self）在借用作用域之外调用（直接函数级借用会与 &mut self 冲突无法编译）；仅 restore 路径 `unsent.to_vec()` 拷贝一次。
- **无触发路径零拷贝**：两个触发都不命中时（绝大多数轮），本轮对 messages 零深拷贝——`estimate_tokens_messages` 的遍历已是借用扫描。
- **结构守卫（反向实现捕获）**：断言 `compact_for_turn` 函数体不含 `to_vec()`（或仅出现在 restore 调用点）——回退到每轮全量拷贝测试必须红。
- **零回归纪律**：104 既有场景原样通过——`test_auto_compaction_preserves_unsent_user_prompt`、`test_auto_compaction_unsent_never_in_summary`、`test_micro_compaction_keeps_unsent_user`（行为不变，仅拷贝策略）。

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs（compact_for_turn 借用化 + 测试）

### 禁止做
- 不允许触发不命中时对 messages 全量深拷贝（借用切片即完成条件）
- 不允许改动 `micro_compact`/`compact`/`restore_unsent` 的签名语义（仅调用点借用化）
- 不允许测试断言性能数值（用结构守卫断言拷贝点，避免脆性基准）

## 完成条件

场景: 无触发轮零深拷贝（critical）
  测试:
    过滤: test_compact_for_turn_no_full_copy_when_idle
    层级: 单元
  当 检查 compact_for_turn 函数体
  那么 无 to_vec() 调用（或仅 restore 路径）
  并且 两触发路径均传借用切片（`estimate_tokens_messages` 遍历亦为借用扫描）

场景: 触发后 restore 语义不变（零回归）
  测试:
    过滤: test_auto_compaction_preserves_unsent_user_prompt
    层级: 单元
  当 越阈轮触发压缩（既有场景 `test_auto_compaction_preserves_unsent_user_prompt`、`test_auto_compaction_unsent_never_in_summary`、`test_micro_compaction_keeps_unsent_user` 原样通过）
  那么 未发送 user 消息仍为请求最后一条

场景: 借用化后无触发轮仍正常运行（异常路径）
  测试:
    过滤: test_compact_for_turn_borrow_path_runs_turn
    层级: 单元
  假设 借用化的 compact_for_turn（无 to_vec 路径）
  当 运行一轮（无压缩触发）
  那么 轮正常完成且消息未被修改

<!-- lint-ack: verification-metadata-suggestion — 零拷贝守卫为结构断言，无需人工审核 -->
<!-- lint-ack: precedence-fallback-coverage — 「借用优先、触发才拷贝」的次序由守卫断言函数体拷贝点，实现细节即场景主题 -->
