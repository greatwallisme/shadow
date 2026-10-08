spec: task
name: "shadow-100-m3-anthropic-resilience"
inherits: project
tags: [m3, review-fix, provider, anthropic, class-level, done]
depends: [shadow-099-m3-role-alternation-after-failure]
estimate: 2d
---

## 意图

处置 M3 六轮评审确认的 anthropic 适配器三族韧性类级缺陷（均产自
`crates/shadow-provider/src/anthropic/mod.rs`）：

**(1) warm-up `messages.truncate(1)` 丢弃消息级 cache marker + tool-优先会话
warm-up 必 400。** `warm_up`（mod.rs:553-555）先 `build_body`（其
`map_messages` 把消息级 marker 放在**最后**一条消息的末块），随后
`messages.truncate(1)` 只保留第一条非系统消息——多非系统消息时消息级 marker
被丢弃，warm-up 实际只预热 system+tools 前缀，与注释「including that first
user turn」不符；resume 出 `[system, assistant(tool_use), tool]` 形状时保留的
`tool_use` 无后续 `tool_result`，Messages API 400 → WarmupState::Failed → 下轮仍
全 miss（warm-up 存在的意义被架空）。

**(2) 缺 CircuitBreaker 集成。** deepseek/openai 的 `stream_chat` 用
`CircuitBreaker`（breaker_is_open / record_failure / record_success）；anthropic
的 retry 循环（633-662 行）无熔断器——持续失败不快败、不记 streak，与 HLD §7
可靠性对称（091 家族）不一致。

**(3) 并发首请求双重发送 warm-up。** `stream_chat`（613-620 行）先读
`state.latch().is_ok_and(|warmup| NotWarmed)` 判定 then 调 `warm_up`，另一并发首
请求也可能读到 `NotWarmed` → 两个 `max_tokens:0` 预热请求同发。幂等但多一次网络
调用，且两线程同时进入预热+latch 路径。

本合约把「warm-up 消息级 marker 不因 truncate 丢失、tool-优先形状预热可合法、熔
断器与另两适配器对称、并发预热互斥」固化为类级不变量。

## 已定决策

- **warm-up 保留目标前缀而丢弃污染尾部**：`warm_up` 的
  `messages.truncate(1)` 改为「找到消息级 marker 所在的**末条消息**之前无 tool_use
  依赖的保留策略」：保留首批**连续的非 system 文本**消息直至（不含）tool 结果 /
  工具依赖位于 marker 之后——实际取最简正确形态：**truncate 到 marker 所在消息
  为止**（即保留第 1..marker_index 条），使消息级 marker 及其覆盖前缀保留在
  warm-up 请求里，与真实请求下一轮的 marker 前缀一致。
  - 若末条是 `tool_result`（resume 出 `[assistant(tool_use), tool]`），marker 需
    上移至倒数第二条（纯文本 assistant/tool_use），保持合法（tool_use 可缓存、
    tool_result 前需有 tool_use）。
  - 极端：无合法可保留前缀时，warm-up **跳过消息级 marker**（仅预热 system+tools，
    不发送非法请求），并把 WarmupState 置为 `Failed` 语义的 fallback（回退到不预热）。
    （钉定场景：`test_warmup_no_legal_prefix_degrades`）
  - 核心是不变量：**warm-up 请求的 wire 形状必须合法**（无 400），且**尽量预热
    真实请求将覆盖的消息级前缀**。
- **熔断器集成**：`AnthropicProvider` 增加 `breaker: Mutex<CircuitBreaker>` 字段；
  `stream_chat` retry 循环：
  - 循环入口检查 `breaker_is_open()` → 快败 `ProviderError::CircuitOpen`。
  - `attempt_once` 成功（含构造流前）`record_success()`。
  - `Err` 且非永久客户端错误（Auth/InvalidRequest）`record_failure()`；永久客户端
    错误不记 failure（与 openai/deepseek 同 discipline，contract 045）。
  - warm_up **不参与熔断器**（best-effort，与 retry 循环解耦，contract 052 视角）。
  - 与 openai/deepseek 的 `CircuitBreaker` 配置/阈值单源（backoff.rs 的
    `CircuitBreaker::new()`）一致。
  （钉定场景：`test_anthropic_breaker_opens_and_fast_fails`、
  `test_anthropic_breaker_recovers_on_success`、`test_anthropic_auth_error_does_not_trip_breaker`）
- **并发 warm-up 互斥**：`stream_chat` 的 warm-up 触发改为「比较并置」原子：在
  单个 `state` critical section 内检查 `warmup == NotWarmed` 并置为「预热中」
  标记（`Warming` 中间态），仅一个调用方获得预热权，其余直接跳过（不重复发）。
  预热完成/失败后置 `Warmed`/`Failed`/`Inapplicable`。别处若读到 `Warming` 视同
  「未完成预热」，不重复触发。
  - 保持 latch 原子性：`Warming` 只是预热状态的一个中间态，`latch` 字段不变更语义。
- **单源**：复用 `crate::backoff::{CircuitBreaker, is_retryable}` 与既有
  `latch_config`；不新增第二套熔断/互斥机制。
  （钉定场景：`test_warmup_not_breaker_gated`）
- 零回归纪律：091/094/095 既有场景原样通过——`test_anthropic_429_retries_with_backoff`、
  `test_anthropic_auth_error_no_retry`、`test_warmup_passes_strict_endpoint`、
  `test_thinking_session_skips_warmup`、`test_skip_marker_absent_on_single_message`、
  `test_warmup_body_omits_stream`、`test_max_tokens_zero_warmup_body`。
<!-- lint-ack: decision-coverage — 零回归条引用的测试多属 091/094/095 合约场景面，由各合约 lifecycle 守护 -->

## 边界

<!-- lint-ack: decision-coverage — warm-up 保留决策由 warmup-prefix-preservation
规则场景覆盖；熔断器集成决策由 circuit-breaker 规则场景覆盖；并发互斥决策由
concurrent-warmup-exclusion 规则场景覆盖；零回归由各场景覆盖；决策关键词为技术
中文表述未被 matcher 识别 -->

### 允许修改
- crates/shadow-provider/src/anthropic/mod.rs（warm_up truncate 策略 + marker 保留 +
  breaker 字段与流循环集成 + WarmupState::Warming 中间态 + 并发互斥）
- crates/shadow-provider/src/anthropic/tests.rs（新守卫 + 断言修正）
- crates/shadow-provider/src/backoff.rs（若需要暴露/复用 CircuitBreaker 的现有
  阈值，仅当不存在等价公开面）

### 禁止做
- 不允许 warm-up 请求带有非法 wire 形状（`[assistant(tool_use), tool]` 裁剪后仍
  发 tool_result 无 tool_use → 400；工具形状不合 → 400）
- 不允许 `messages.truncate(1)` 简单丢弃消息级 marker（会丢掉真实请求将覆盖的
  前缀——半完成修复）
- 不允许熔断器只集成 warm_up 而不集成 stream_chat 的 retry 循环，或反过来
  （两处一致，否则半完成）
- 不允许并发互斥用二次检查-再动作的竞态形态（必须在单个 critical section 内
  检查+置位，否则两线程同时拿到预热权）
- 不允许改变 CircuitBreaker 的阈值/开放语义或 is_retryable 单源
- 不改 warm-up 的 max_tokens:0 / 去 stream / 无 thinking 语义（094 已定案）
- 不新增依赖

## 完成条件

### Rule: warmup-prefix-preservation — warm-up 保留消息级 marker 且 wire 合法

场景: 多非系统消息的 warm-up 保留 marker 前缀（critical）
  标签: critical
  测试:
    过滤: test_warmup_preserves_message_marker_prefix
    层级: 单元
  假设 一 3 条非系统消息会话（user1, assistant, user2 且 marker 在最后消息）
  当 warm_up 构建请求并截断 messages
  那么 截断后的 messages 保留消息级 marker（或其覆盖前缀）
  并且 该请求 wire 形状合法（可通过 body 校验端点 200）

场景: tool-优先会话 warm-up 不 400（critical）
  标签: critical
  测试:
    过滤: test_warmup_tool_first_conversation_not_400
    层级: 单元
  假设 resume 出 `[system, assistant(tool_use), tool]` 形状
  当 warm_up 构建请求
  那么 不发送含孤立 tool_result 的非法请求（tool_result 前必配 tool_use）
  并且 warm-up 降级为系统+工具前缀预热（或合法消息级前缀），不进入 Failed
    （避免下轮仍全 miss）

场景: 无合法前缀时 warm-up 降级不 400
  测试:
    过滤: test_warmup_no_legal_prefix_degrades
    层级: 单元
  假设 会话无任何可保留的合法文本前缀
  当 warm_up
  那么 不发送非法请求，warm-up 降级（回退不预热），不 panic

### Rule: circuit-breaker — anthropic 与另两适配器熔断器对称

场景: break 后快败（critical）
  标签: critical
  测试:
    过滤: test_anthropic_breaker_opens_and_fast_fails
    层级: 单元
  当 连续失败达阈值使 breaker 打开
  那么 后续 stream_chat 立即返回 CircuitOpen（不发起网络请求）

场景: 永久客户端错误不记 failure（critical）
  标签: critical
  测试:
    过滤: test_anthropic_auth_error_does_not_trip_breaker
    层级: 单元
  当 Auth（invalid API key）错误发生
  那么 不调用 record_failure（与 openai/deepseek 同 discipline）
  并且 is_retryable(Auth) == false 不重试

场景: 成功恢复 breaker
  测试:
    过滤: test_anthropic_breaker_recovers_on_success
    层级: 单元
  当 失败后一次成功
  那么 调用 record_success，breaker 状态向关闭收敛

场景: warm_up 不参与熔断器
  测试:
    过滤: test_warmup_not_breaker_gated
    层级: 单元
  当 warm_up 在 breaker 打开时被调用
  那么 仍尽力发送（不被 CircuitOpen 快败拦截）

### Rule: concurrent-warmup-exclusion — 并发首请求仅一次预热

场景: 并发首请求只发一个 warm-up（critical）
  标签: critical
  测试:
    过滤: test_concurrent_first_requests_single_warmup
    层级: 单元
  当 两线程同时首调 stream_chat
  那么 至多一个除 thinking 外的 warm-up 请求发出
  并且 未拿到预热权的调用方跳过（不重复 max_tokens:0）

场景: Warming 中间态不重复触发
  测试:
    过滤: test_warming_state_no_retrigger
    层级: 单元
  假设 warm-up 进行中（Warming 中间态）
  当 另一首请求到达
  那么 不触发第二个 warm-up（视同未完成但已占用）

场景: 091/094 warm-up 零回归
  测试:
    过滤: test_warmup_passes_strict_endpoint
    层级: 集成
  当 064 strict-endpoint 场景执行
  那么 warm-up 通过 body 校验端点 200 且真实请求正常流式
