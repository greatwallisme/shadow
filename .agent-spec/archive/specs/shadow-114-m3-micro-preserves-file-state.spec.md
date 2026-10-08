spec: task
name: "shadow-114-m3-micro-preserves-file-state"
inherits: project
tags: [m3, review-fix, core, compaction, class-level, file-state, done]
depends: [shadow-104-m3-auto-compaction-preserves-unsent-user, shadow-110-m3-compaction-inputs-production-wiring]
estimate: 0.5d
---

## 意图

处置 M3 八轮评审 finding：**micro 压缩丢弃 `[file state]` system 公告**——`drop_stale_tails`（compaction/mod.rs:306-325）只保留第一条 system 消息 + 尾部 2 条；先前压缩轮 `rebuild` 放置的第二条 system（`[file state] read: ...`）被丢弃，outcome 携带 `FileState::default()`，`compact_for_turn` 不把 outcome.file_state 合并回 `self.file_state`——027 承诺的文件状态保留在 micro 轮失效；110 使 file_state 首次生产非空后该路径真实可达（interactive/run/rpc 生产默认）。

事实链：rebuild（compaction/mod.rs:412-427）产出 `[system summary, system file-state]` 两条 system；drop_stale_tails 的 `kept.push(system.clone())` 只处理 `messages.first()`（306-312）；outcome.file_state = `FileState::default()`（324）；`compact_for_turn` 的 apply/restore 不更新 `self.file_state`（agent/mod.rs:371-383）。

**管线交互（R8 反思强制前置③）**：file_state 数据流 = 装配重建 → rebuild 注入 system 公告 → **micro 压缩管线（drop_stale_tails）必须保留全部 system 公告**（summary 与 file-state 都是 system 角色，按位置区分而非按角色裁剪）；压缩后 `self.file_state` 与 outcome 的合并必须定义。

## 已定决策

- **drop_stale_tails 保留全部 leading system 消息**：`system_end(messages)` 之后的全部 system 消息（summary + file-state + 未来扩展）都保留在 kept 前缀——不再只保留 `messages.first()`；非 system 尾部仍按 `tail_start` 截断（既有语义不动）。
- **outcome.file_state 合并回 self**：`compact_for_turn` 在 micro 轮后 `self.file_state = outcome.file_state.clone()`（与现有 file_state 合并：outcome 为空时保留 self 现值）——后续轮次的压缩输入携带最新文件记录。
- **管线交互守卫（R8 反思③）**：新测试构造含 file-state 公告的会话（spilled 结果 + 先前压缩轮），空闲跨 `TIME_BASED_IDLE` 触发 micro，断言压缩后 store 仍含 `[file state]` 公告且 `self.file_state` 未丢失 spilled 路径——撤掉修复（回退只保留首条 system）测试必须红。
- **零回归纪律**：104 既有场景原样通过——`test_micro_compaction_keeps_unsent_user`、`test_micro_compaction_fires_in_turn`、`test_micro_compaction_short_circuits_auto`（micro 触发/短路语义不变）。

## 边界

### 允许修改
- crates/shadow-core/src/compaction/mod.rs（drop_stale_tails + 测试）
- crates/shadow-core/src/agent/mod.rs（compact_for_turn 的 file_state 合并 + 测试）

### 禁止做
- 不允许 micro 轮丢失会话已读文件记录（file-state 公告不得被裁剪）
- 不允许压缩后 `self.file_state` 与 outcome 不一致（合并必须定义）
- 不允许改动 `tail_start` 的非 system 尾窗语义（只改 leading system 保留）

## 完成条件

场景: micro 轮保留 file-state 公告（critical）
  测试:
    过滤: test_micro_compaction_preserves_file_state_announcement
    层级: 单元
  假设 会话含 spilled 工具结果且先前压缩轮已放置 [file state] 公告
  假设 空闲超 TIME_BASED_IDLE（时钟贯穿 Compactor 与 loop）
  当 下一轮触发 micro 压缩
  那么 压缩后 store 仍含 "[file state]" system 公告
  并且 公告中的 spilled 路径完整

场景: micro 轮后 self.file_state 不丢失
  测试:
    过滤: test_micro_compaction_keeps_self_file_state
    层级: 单元
  当 micro 轮触发后检查 AgentLoop 的 file_state
  那么 spilled 路径仍在 self.file_state.read 中

场景: 无 file-state 时行为不变（零回归）
  测试:
    过滤: test_micro_compaction_fires_in_turn
    层级: 单元
  当 无 file-state 公告的会话触发 micro（既有场景 `test_micro_compaction_fires_in_turn`、`test_micro_compaction_keeps_unsent_user`、`test_micro_compaction_short_circuits_auto` 原样通过）
  那么 kept 前缀仍为 system 首条 + 尾窗

场景: Busy 时 file-state 不动（异常路径）
  测试:
    过滤: test_micro_busy_keeps_file_state
    层级: 单元
  假设 会话含 file-state 公告且压缩锁被持有
  当 下一轮运行
  那么 micro 跳过（Busy）且 file-state 公告原样保留

<!-- lint-ack: verification-metadata-suggestion — file-state 保留由会话夹具（spilled 事件+压缩轮）计算验证，无外部 I/O 需人工审核 -->
<!-- lint-ack: precedence-fallback-coverage — 「保留全部 leading system」的次序由保留/零回归两场景断言，裁剪细节即场景主题 -->
