spec: task
name: "shadow-104-m3-auto-compaction-preserves-unsent-user"
inherits: project
tags: [m3, review-fix, core, compaction, class-level, request-shape, done]
depends: [shadow-102-m3-compaction-production-trigger]
estimate: 2d
---

## 意图

处置 M3 七轮评审最高危 finding：**自动压缩吞掉刚注入的未发送 user 消息**——102 生产驱动（`compact_for_turn`）在 `run_turn` 起始对含新注入 user 消息的 store 整库压缩：`TruncatingGenerator` 的 `truncate_tokens` 保留**最旧** 20k token 前导前缀把尾部新 prompt 切掉，`rebuild` 产出**仅 system 角色**的摘要消息 → 本轮 provider 请求零非 system 消息：Anthropic `build_body` 的 `messages=[]` 硬 400、阈值轮恒失败；OpenAI/DeepSeek 模型回复旧问题、用户请求被吞。

事实链：CLI 三模式均先 `inject`/`submit_prompt` 再 `run_turn`（run.rs:689）；`compact_for_turn`（agent/mod.rs:333-380）对 `self.messages.get()`（含新 user 消息）整库 `compact()`；`TruncatingGenerator`（compaction/mod.rs:187-199）`truncate_tokens(&joined, cap)` 前导截断；`rebuild`（compaction/mod.rs:405-438）只回 `[system summary]`；anthropic `build_body` 把 leading system 消息全放顶层 `system` 字段、`messages` 恒为非 system 映射（anthropic/mod.rs:466-473）——空数组即 400。`test_auto_compaction_fires_in_turn` 用 ScriptedProvider 应答一切请求 + 只断言 `after < before`，掩盖了请求形状缺陷。

**交互推演（本合约强制前置）**：自动压缩的输入必须排除**未发送**（unsent）user 消息；压缩结果 + 未发送 user 消息重追加为最后的 user 轮；压缩后本轮请求必须以该 user 消息结尾（Anthropic 空 messages / 丢失 prompt 两种失败形态都不可出现）。修复触碰的既有机制：`MessageStore.sent_count`（context/mod.rs:118，`mark_sent` 置 `sent_count = len`）需暴露「未发送区间」读取 API——家族约束：任何压缩/重建路径都不得把未发送消息折叠进摘要。

## 已定决策

- **压缩输入排除未发送消息**：`compact_for_turn` 从 store 分离出未发送消息（`sent_count..len` 区间），只对已发送前缀调用 `compactor.micro_compact`/`compact`；压缩结果经 `apply_compaction_outcome` 替换后，把未发送消息**原样重追加**为最后的 user 轮（保持注入顺序，未发送消息不重发、不折叠）。
- **请求形状守卫（反向实现捕获力）**：新测试用捕获请求的 provider 断言——越阈自动压缩轮发出的请求 `messages` 非空、最后一条为 role user 且内容等于新注入的 prompt；Anthropic 适配器侧 `build_body` 对纯 system 输入的消息映射已有既有守卫（空 `messages` 形状不得出现）。
- **未发送区间单源**：`MessageStore` 新增 `sent_count()`/`unsent()` 访问器（唯一读取点，`mark_sent`/`try_mutate`/`prune_orphaned_tool_calls` 的 `sent_count` 语义不变）；压缩与事件驱动全部经该访问器，不在 agent 侧复制 `sent_count` 计算。
- **micro 路径同约束**：`micro_compact` 的 `drop_stale_tails` 若触发，同样先分离未发送消息——micro 只对已发送前缀取尾窗，未发送 user 消息恒保留为最后消息（尾窗与未发送区间重叠时以未发送消息为准，绝不丢弃）。
- **零回归纪律**：102 既有场景原样通过——`test_auto_compaction_fires_in_turn`、`test_auto_compaction_once_per_turn`、`test_auto_compaction_busy_skips_not_aborts`、`test_micro_compaction_fires_in_turn`、`test_micro_compaction_short_circuits_auto`（其断言 `after < before` 保留，新测试补充请求形状维度）。

- [104 修订 2026-10-05 批3b]（第三方复审 C-13）微压缩恒等 no-op 抑制：
  `drop_stale_tails` 在 head_end >= tail_start（无中段可丢，如重建后仅追加
  两条消息的 rebuild_head_len==len−2 形态）时返回与原等价的标记，
  `compact_for_turn` 不发 Compaction(Micro) 事件、不标记 post-compact、不
  重置 idle 锚——等价 no-op 不再虚发事件扰动缓存稳态窗与 lazy 去重集
  （173 评审轮修词法游走退化后的残留主源收口）；配判别测试。

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs（compact_for_turn / apply_compaction_outcome / 相关测试）
- crates/shadow-core/src/context/mod.rs（MessageStore 未发送区间访问器，仅新增不改既有语义）
- crates/shadow-core/src/compaction/mod.rs（若需暴露已发送前缀辅助，仅当实现需要）
- crates/shadow-core/src/compaction/tests.rs、crates/shadow-core/src/agent/mod.rs 测试

### 禁止做
- 不允许自动压缩轮发出的请求 `messages` 为空或最后一条不是未发送的 user 消息（两种失败形态同罚：Anthropic 400 与 prompt 丢失）
- 不允许把未发送 user 消息折叠进摘要（`truncate_tokens` 前导截断会切掉它）
- 不允许在 agent 侧复制 `sent_count` 语义（必须经 MessageStore 访问器单源）
- 不允许测试只用「轮不崩」断言（必须断言请求形状，测试要能捕获反向实现：把修复撤掉测试必须红）

## 完成条件

场景: 越阈自动压缩保留新注入 user 消息（critical）
  测试:
    过滤: test_auto_compaction_preserves_unsent_user_prompt
    层级: 单元
  假设 存在装配 truncating compactor（小窗口 4_000）的 AgentLoop
  假设 已注入 30 轮大消息使估算越阈
  当 注入新 user 消息 "fresh prompt" 并运行 run_turn
  那么 捕获到的 provider 请求 messages 非空
  并且 请求最后一条消息 role 为 user
  并且 该 user 消息内容包含 "fresh prompt"
  并且 事件流含一个 reason="threshold" 的 Compaction 事件

场景: 压缩后摘要不吞未发送消息（反向实现捕获）
  测试:
    过滤: test_auto_compaction_unsent_never_in_summary
    层级: 单元
  假设 越阈会话且存在未发送 user 消息
  当 自动压缩轮运行
  那么 压缩摘要文本不包含未发送消息的内容
  并且 压缩后 store 最后一条消息即未发送 user 消息

场景: micro 压缩保留未发送 user 消息
  测试:
    过滤: test_micro_compaction_keeps_unsent_user
    层级: 单元
  假设 空闲超 30 分钟（时钟注入贯穿 Compactor 与 AgentLoop）且存在未发送 user 消息
  当 run_turn 起始触发 micro 压缩
  那么 store 最后一条消息为该未发送 user 消息
  并且 事件流含一个 strategy="micro" 的 Compaction 事件

场景: 无未发送消息时行为不变（零回归）
  测试:
    过滤: test_auto_compaction_fires_in_turn
    层级: 单元
  当 越阈会话直接运行（无新注入）
  那么 压缩后消息全部为已发送
  并且 估算 token 数 after < before

场景: Anthropic 请求形状守卫
  测试:
    过滤: test_end_to_end_anthropic_nonempty_messages_after_compact
    层级: 单元
  假设 AnthropicProvider 的 build_body 输入为压缩后消息列表（含摘要与 user 轮）
  当 构建请求体
  那么 body["messages"] 为非空数组
  并且 body["messages"] 最后一条 role 为 "user"

场景: compactor Busy 时未发送消息保留（异常路径）
  测试:
    过滤: test_auto_compaction_busy_keeps_unsent_user
    层级: 单元
  假设 越阈会话且已注入未发送 user 消息
  假设 压缩互斥锁被并发轮持有
  当 run_turn 运行
  那么 压缩轮被跳过（Busy）
  并且 未发送 user 消息仍为 store 最后一条消息
  并且 本轮 provider 请求正常发出且最后一条为 user 消息

<!-- lint-ack: precedence-fallback-coverage — 「分离未发送→压缩已发送前缀→重追加」的次序结果由「越阈自动压缩保留新注入 user 消息」与「压缩后摘要不吞未发送消息」两场景断言，次序本身是过程细节 -->
<!-- lint-ack: bdd-rule-grouping — 场景按守卫维度（请求形状/摘要边界/micro/零回归/异常）平铺，维度即规则，无需二次分组 -->
<!-- lint-ack: external-io-error-strength — Busy 异常路径经 tokio 互斥锁模拟（lock_for_test）验证，锁状态即被测行为面，无真实外部 I/O -->
<!-- lint-ack: verification-metadata-suggestion — Busy 异常路径由锁夹具计算验证，无需人工审核 -->
<!-- lint-ack: bdd-implementation-detail-step — 「输入」为 provider 构建请求体的参数面，属行为接口而非 UI 过程 -->

场景: 微压缩 no-op 不发事件（2026-10-05 批3b修订新增）
  测试:
    过滤: test_micro_compact_noop_emits_no_event
    层级: 单元
  当 rebuild_head_len == len−2（重建后仅追加两条消息）触发 micro 压缩
  那么 不发 Compaction(Micro) 事件、不标记 post-compact、store 保持等价
