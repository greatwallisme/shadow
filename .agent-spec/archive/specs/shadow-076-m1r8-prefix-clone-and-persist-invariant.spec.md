spec: task
name: "shadow-076-m1r8-prefix-clone-and-persist-invariant"
inherits: project
tags: [m1, review-fix, efficiency, core, altitude, done]
depends: [shadow-068-m1r7-core-efficiency, shadow-065-m1r7-interactive-persist, shadow-072-m1r7-invariant-guards]
estimate: 1.5d
---
## 意图

处置 M1 第八轮评审发现的两个深层改进项。(1) request_cache 前缀逐 phase 全量克隆（LOW 效率，
直证）：`build_request` 命中路径执行 `cache.messages.clone()` + `extend_from_slice`（agent/mod.rs:868），
长会话（100K token 历史）每个 provider phase 都完整复制一次 Vec<ChatMessage>（含全部历史 String
堆分配），一个 N-phase turn 共 N 次全量复制——068 声称的「增量记忆化」实际只省了系统提示重物化。
(2) UserPrompt 持久化对称性的守卫深度不足（LOW altitude）：interactive/run 仍是各自手写的
inject+persist 调用点约定，072 守卫用 `non_test.contains("agent.user_prompt_event")` 源码
grep 检查——可被注释/字符串字面量绕过，且未来新入口模式仍靠作者记忆。本合约把前者改为
Arc 共享前缀 + 增量尾部，把后者升级为单点驱动 API（类型级不变量取代 grep 约定）。

## 已定决策

- **Arc 前缀缓存**：`RequestCache.messages` 类型改为 `Arc<[ChatMessage]>`（或
  `Arc<Vec<ChatMessage>>`）；命中路径构造请求消息时 = `Arc` 前缀的借用迭代 + 仅尾部新消息
  拷贝（`ChatRequest.messages` 若为 `Vec<ChatMessage>` 则尾部 push；系统提示随前缀入 Arc）。
  失效路径（revision 变化）重建一次 Arc。每 phase 的复制量从 O(全部历史) 降为 O(本 phase
  增量消息)；`ChatRequest` 的公开形状不变（构造侧吸收），wire 字节零变化（前缀稳定第一法则，
  CI guard `run_ci_guard` 字节稳定门禁必须继续通过）
- **单点 prompt 驱动 API**：新增 `AgentLoop::submit_prompt(&mut self, text: &str) ->
Result<Event, LoopError>`（或等价单入口）：一次调用完成 inject + 返回 user_prompt_event，
事件持久化仍由持有 store 的调用方执行（core 不依赖 rollout，依赖方向红线）；interactive 与
run 的两处手写对全部改走此入口，`persist_user_prompt` 保留为薄包装（store append + submit
产物）。守卫从 `non_test.contains` 升级为：非测试源码中 `agent.inject(` 的调用点必须全部
紧邻 submit_prompt 语义（或 inject 在生产仅剩 submit_prompt 内部一个调用点——**收口到
零散调用点消失**，结构断言非 grep 字面量）
- 两项均行为不变：请求 wire 字节、事件 JSONL、audit 投影零变化；072 既有守卫（CLI 提示
  持久化对称）随收口自然强化而非删除

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs（RequestCache 类型 + build_request + submit_prompt + 测试）
- crates/shadow-core/src/context/mod.rs（仅当 MessageStore 需暴露借用切片辅助）
- crates/shadow-cli/src/interactive.rs、crates/shadow-cli/src/run.rs（调用点收口 + 测试）
- crates/shadow-cli/tests/invariant_guards.rs（守卫升级）

### 禁止做
- 不改 `ChatRequest` / wire 序列化形状（034 冻结面；字节稳定是第一法则）
- 不改 `MessageStore` 的 revision/冻结语义（005/068 冻结）
- 不让 shadow-core 依赖 shadow-rollout（依赖方向红线：core 不碰持久化）
- 不引入 `RwLock`/异步锁进请求构建热路径（单任务所有权下 Arc 只读共享即可）
- 不删除 072 既有对称守卫（升级替代可以，守卫数量不得减少）

## 完成条件

### Rule: prefix-clone-eliminated — 每 phase 复制量降为增量

场景: 命中路径不再全量克隆（critical）
  标签: critical
  测试:
    过滤: test_request_cache_hit_no_full_prefix_clone
    层级: 单元
  假设 已建立 request_cache（前缀 P 条消息）的循环，同一 turn 内 store 又追加 k 条
  当 第二次 build_request 执行
  那么 产生的请求消息 = 前缀 P + 尾部 k（内容等价断言），且新分配的消息对象数与 k 同阶
  （用计数分配器或 Arc 指针相等断言前缀段为同一份：Arc::ptr_eq 于前缀切片）

场景: 增量与全量重建字节等价（等价性，critical）
  标签: critical
  测试:
    过滤: test_incremental_request_matches_full_rebuild
    层级: 单元
  假设 多 phase turn（工具 backfill 追加消息）场景
  当 分别用增量路径与禁用缓存的重建路径构造请求
  那么 两者序列化字节完全一致（沿 068 既有 test_request_body_matches_full_rebuild 手法扩展）

场景: 缓存失效路径正确重建
  测试:
    过滤: test_request_cache_invalidation_rebuilds
    层级: 单元
  假设 缓存已建立后 store 发生 mutation（revision 变化）
  当 下一次 build_request
  那么 走重建路径且包含全部消息与系统提示（不残留旧前缀尾巴）

场景: wire 字节稳定门禁不回归（回归）
  测试:
    过滤: test_ci_guard_steady_state_prefix_stable
    层级: 单元
  当 运行 020 的 run_ci_guard 回放（既有 CI 门禁）
  那么 跨轮 wire-prefix 字节稳定断言继续通过（命中率门禁不受影响）

### Rule: prompt-submission-single-entry — prompt 提交单点收口（类型级不变量）

场景: 生产调用点全部走单入口（critical，结构守卫）
  标签: critical
  测试:
    过滤: test_prompt_submission_single_production_entry
    层级: 单元
  当 扫描非测试生产源码中 `agent.inject(`（或 inject 的等价调用形态）
  那么 生产源码仅剩 submit_prompt 内部一个调用点（interactive/run 的散点消失）；
  扫描为 AST 级或调用点级结构断言，非字符串 contains

场景: submit_prompt 语义 = inject + 事件构造
  测试:
    过滤: test_submit_prompt_injects_and_builds_event
    层级: 单元
  假设 空 AgentLoop
  当 submit_prompt("帮我重构")
  那么 消息 store 增加一条 user 消息（等价 inject），返回事件的 kind 为 UserPrompt
  且 turn_id = next_turn_id（与后续 run_turn 对齐）

场景: 守卫能抓回散点形态（阳性证明）
  测试:
    过滤: test_prompt_entry_guard_detects_scattered_inject
    层级: 单元
  假设 合成源码含生产路径直调 inject（绕过 submit_prompt）
  当 对其运行同一结构守卫
  那么 被标记违反（守卫非 grep 字面量、能抓真实回归）

场景: 空 prompt 拒绝语义保持（错误路径）
  测试:
    过滤: test_submit_prompt_rejects_empty
    层级: 单元
  当 submit_prompt("   ")（空白）
  那么 返回 InvalidInject 错误（沿 inject 既有语义）
  <!-- lint-ack: external-io-error-strength — 本场景是纯内存参数校验（无外部 I/O 边界），mock provider 即真实边界 -->

## 排除范围

- ChatRequest 的 zero-copy 端到端改造（provider 侧序列化直接消费 Arc）——provider 面属
  004/021/028，本合约只消除 core 侧复制
- rpc 模式的 prompt 接线（rpc 无持久化面，其 inject 调用点由 rpc 协议语义决定，
  不属于「持久化对称」类）
- MessageStore 的 Copy-on-Write 消息级共享（更深的内存优化，独立评估）
