spec: task
name: "shadow-091-m3-anthropic-reliability-symmetry"
inherits: project
tags: [m3, review-fix, anthropic, provider, core, class-level, done]
estimate: 1d
---

## 意图

处置 M3 四轮评审确认的「适配器声明的可靠性参数必须真实生效」两个类级缺陷：
（1）core `run_provider_phase` 用 `tokio::time::timeout(self.stream_idle, stream.next())` 包裹
provider 流，默认 30s（`DEFAULT_STREAM_IDLE`）；provider 层 `with_idle_timeout` 的 Anthropic
窗口为 60s（`AnthropicConfig::stream_idle_timeout`，注释明示「Anthropic uses a longer
window」）。外层 30s 先于内层 60s 触发，适配器配置的更长窗口被结构性架空——用户显式配置的
可靠性参数无效，长思考/慢网关回合被 core 误判 `TimedOut`。放大器：anthropic thinking 流的
`thinking_delta`/`ping` 不产 ProviderChunk（093 范畴），合法静默期超过 30s 的回合必然被误杀。
（2）`AnthropicConfig.max_retries`（默认 3）从未被读取：`attempt_once` 无重试循环，
`stream_chat` 单次调用直接上抛——对照 openai（attempts 循环 + `ExponentialBackoff` +
`is_retryable`）与 deepseek（同构）,三适配器可靠性行为分叉，HLD §7 可靠性常数
（重试/退避/超时）在 anthropic 侧名存实亡。
本合约把「idle 窗口的权威归属 + 三适配器重试对称」固化为类级不变量。

## 已定决策

- **idle 窗口权威归属 provider 层**：core 层 `run_provider_phase` 的 `tokio::time::timeout`
  包裹**移除**——流的 idle 判定唯一权威是 provider 层 `with_idle_timeout` 包装（084 已建立
  的单源机制，三适配器全覆盖且 `test_idle_timeout_family_guard` 结构守卫在位）。core 的
  `stream_idle` 字段、`DEFAULT_STREAM_IDLE` 常量与 `with_stream_idle` 构造器**删除**（死配置
  不保留）；`run_provider_phase` 直接 `stream.next().await`。取消路径（`is_cancelled` 检查）
  语义保持：无外层 timeout 后取消仍经每次 poll 前的检查生效（流错误经 provider 层 idle 错误
  上抛，`LoopError::TimedOut` 的 idle 语义由 provider 层 `Upstream { "stream idle timeout" }`
  家族承载，错误族映射不变）。
- **anthropic 重试对称**：`stream_chat` 对 `attempt_once` 的 `Err` 路径增加有界重试——
  `attempts = self.config.max_retries + 1`（与 openai/deepseek 的「retries = 首次尝试后的
  重试次数」语义一致，`max_retries = 0` 仍做一次尝试）；仅对可重试错误重试：`RateLimited`
  与 `Network`（含 `Upstream` 中 503——现 `attempt_once` 已把 503 映射进 `RateLimited`，故
  判定集合为 `RateLimited | Network`；`is_retryable` 判定函数从 deepseek/openai 的私有副本
  收敛为 `capability.rs` 或 `backoff.rs` 的共享单源函数，三适配器共用）；退避用共享
  `ExponentialBackoff`（与 openai 同实例语义：每次重试前 `next_interval()`）。`Auth` /
  `InvalidRequest` / `BadFrame` 不重试。warm-up 路径的 `attempt_once` 失败**不重试**
  （warm_up 本身是尽力而为的前台预热，失败回退语义不变）。
- **上下文一致性**：`stream_chat` 首请求 warm-up（052 接线）在重试循环**之前**执行一次
  （现状不变）；重试循环只包裹真实请求的 `attempt_once`。429 `RateLimited` 重试消耗
  `max_retries` 预算后仍失败则上抛（熔断 `CircuitBreaker` 不在本合约引入——openai 侧的
  breaker 是 080 专案，anthropic 对齐到「有界重试」层级即满足对称性最小闭环）。
- 零回归纪律：002/005/052/084 既有场景原样通过——idle 家族 `test_idle_timeout_family` 与
  `test_idle_timeout_family_guard`、openai 重试 `test_openai_429_retries_with_backoff`、
  deepseek 重试 `test_max_retries_zero_still_attempts` 与 `test_max_retries_one_allows_one_retry`；
  core 侧删除 `with_stream_idle` 后，使用该构造器的既有测试改用 provider fixture 的短 idle
  配置等价迁移（测试意图：短 idle 快速失败——迁移后由 provider 层 idle 错误族承载同一断言）。

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs（`run_provider_phase` 去 timeout 包裹、
  `stream_idle`/`DEFAULT_STREAM_IDLE`/`with_stream_idle` 删除、受影响测试迁移）
- crates/shadow-provider/src/anthropic/mod.rs（`stream_chat` 重试循环）
- crates/shadow-provider/src/capability.rs 或 crates/shadow-provider/src/backoff.rs
  （`is_retryable` 共享单源；deepseek/openai 改为引用单源）
- crates/shadow-provider/src/deepseek/mod.rs、crates/shadow-provider/src/openai/mod.rs
  （仅删除私有 `is_retryable` 副本改为共享单源引用；行为零变化）
- crates/shadow-provider/src/anthropic/tests.rs（新场景）
- crates/shadow-core/src/agent/tests.rs 或内联测试（受影响测试迁移）

### 禁止做
- 不改 `with_idle_timeout` 包装语义与 `STREAM_IDLE_TIMEOUT` 常量值（30s 默认 / anthropic
  60s；216 修订：默认放宽为 60s 家族同值，包装语义与「idle 唯一权威在 provider 层」
  不变，常数冻结由 216 承接）
- 不改 `test_idle_timeout_family` / `test_idle_timeout_family_guard`（084 家族守卫原样通过）
- 不为 anthropic 引入 `CircuitBreaker`（080 层级之外）
- 不改 `LoopError::TimedOut` 变体与 turn_timeout 语义（`with_turn_timeout` 的回合级超时
  不在本合约范围）
- 不改 warm_up 的失败回退语义（052 场景原样）
- 不新增依赖

## 完成条件

### Rule: idle-authority-single-source — idle 判定唯一权威在 provider 层

场景: core 不再叠加外层 idle timeout（critical）
  标签: critical
  测试:
    过滤: test_core_no_outer_stream_timeout
    层级: 单元
  当 守卫扫描 agent/mod.rs 非测试源码的 run_provider_phase
  那么 不存在 `tokio::time::timeout` 包裹 stream.next() 的模式且不存在 `stream_idle` 字段
  （idle 错误由 provider 层 with_idle_timeout 单源产生）

场景: anthropic 60s idle 窗口真实生效（critical）
  标签: critical
  测试:
    过滤: test_anthropic_idle_window_not_clamped
    层级: 集成
    替身: 本地 TCP 挂起流端点
  假设 anthropic provider 配置 `stream_idle_timeout` 为 200ms 的挂起流端点与 core `AgentLoop` 驱动的完整回合
  当 流在 200ms 内无 chunk 到达
  那么 回合以 provider 错误族（Upstream 含 idle 语义）失败且不先于 200ms 被 core 截断
  并且 anthropic 配置 idle 为长窗口（如 10s）时同一挂起流在 core 层无 30s 强制上限叠加

场景: 084 idle 家族守卫零回归
  测试:
    过滤: test_idle_timeout_family
    层级: 单元
  假设 084 修复后的三适配器 idle 家族基线
  当 家族测试执行
  那么 三适配器 idle 错误族原样通过（deepseek/openai/anthropic 全绿）

### Rule: anthropic-retry-symmetry — anthropic 有界重试与 openai/deepseek 对称

场景: anthropic 429 重试后成功（critical）
  标签: critical
  测试:
    过滤: test_anthropic_429_retries_with_backoff
    层级: 单元
  假设 端点对前 2 次请求回 429 与 RateLimited 语义响应、第 3 次回 SSE 200
  当 `stream_chat` 以 `max_retries` 为 3 的配置发起请求
  那么 请求成功返回流且端点收到 3 次请求（1 初始 + 2 重试）

场景: anthropic 重试预算耗尽上抛
  测试:
    过滤: test_anthropic_retries_exhausted_errors
    层级: 单元
  假设 端点对全部请求回 429
  当 `stream_chat` 以 `max_retries` 为 1 的配置发起请求
  那么 恰发 2 次请求（1 + 1 重试）后错误归入 `RateLimited` 族

场景: anthropic 不可重试错误不重试
  测试:
    过滤: test_anthropic_auth_error_no_retry
    层级: 单元
  假设 端点回 401
  当 `stream_chat` 发起请求
  那么 恰发 1 次请求且错误归入 `Auth` 族

场景: max_retries 为 0 仍做一次尝试
  测试:
    过滤: test_anthropic_max_retries_zero_still_attempts
    层级: 集成
    替身: 本地 TCP 错误端点
  假设 端点回网络错误且 `max_retries` 为 0
  当 `stream_chat` 发起请求
  那么 恰发 1 次请求且错误原样上抛

### Rule: is-retryable-single-source — 可重试判定三适配器单源

场景: is_retryable 共享单源守卫
  测试:
    过滤: test_is_retryable_single_source
    层级: 守卫
  当 守卫扫描 shadow-provider 三适配器源码
  那么 `is_retryable` 函数定义只存在一处（capability.rs 或 backoff.rs）且 deepseek/openai/anthropic 的重试判定均引用该单源（无私有副本）

场景: openai/deepseek 重试行为零回归
  测试:
    过滤: test_openai_429_retries_with_backoff
    层级: 单元
  假设 080/084 修复后的 openai/deepseek 重试基线
  当 `test_openai_429_retries_with_backoff` 与 deepseek 的 `test_max_retries_zero_still_attempts` / `test_max_retries_one_allows_one_retry` 执行
  那么 全部原样通过（单源收敛不改行为）
