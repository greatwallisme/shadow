2026-10-25

# shadow-provider 优化方案：把可靠性外壳收成一份

## 一、目标

`shadow-provider` 的问题不是缺能力，而是**同一个不变量被实现三遍**。

「breaker 门 → 有界重试 → 退避 + Retry-After → 永久错误不计费 → body 结束才记结果」
这套可靠性外壳，在三个适配器里各有一份实现：

| 适配器 | `stream_chat`（生产行） | crate 生产 LOC |
| --- | --- | --- |
| `crates/shadow-provider/src/openai/mod.rs:482` | 105 行 | 5,057（crate 总） |
| `crates/shadow-provider/src/deepseek/mod.rs:315` | 92 行 | |
| `crates/shadow-provider/src/anthropic/mod.rs:856` | 157 行 | |

逐函数比对（去注释、压空白后按序列相似度）：

| 函数 | openai~deepseek | openai~anthropic | deepseek~anthropic |
| --- | --- | --- | --- |
| `stream_chat` 主循环 | 59.5%（token 重合 80.3%） | 17.3%（token 66.7%） | 44.3% |
| `attempt_once` | 81.3% | 76.7% | 93.9% |
| `breaker_is_open` | 88.3% | **100.0%** | 88.3% |
| `record_failure` | **100.0%** | — | — |
| `record_success` | **100.0%** | — | — |

`stream_chat` 的相似度低于其他函数，差值全部来自各家自己的前奏（anthropic 的
warm-up + `latch_config`）与请求体构造，外壳部分完全同形。

这就是复发条件的来源：

- 2026-10-22 修「共享 CircuitBreaker 把并发流的每次重试都计成失败」时，三个文件都要改；
- `8f32982` 修「retried attempt 不记 breaker 失败」时，三个文件都要改，且必须新增
  「并发 503 回归测试」证明三家都修到。

## 二、已经发生的行为漂移（这是最该先看的证据）

三份副本不是「一样的代码写三遍」这么简单，它们**已经不一致**了：

`attempt_once` 里只有 openai 有「零配置端点容忍」分支：

```rust
// openai/mod.rs:455-470
if status == 400
    && let Some(param) = named_rejected_param(&message, body)
{
    let request_model = body["model"].as_str().unwrap_or_default();
    record_rejected_param(&self.config.base_url, request_model, param);
    return Err(ProviderError::ParamRejected { param: param.to_owned() });
}
```

`deepseek/mod.rs:246` 与 `anthropic/mod.rs:651` 的 `status =>` 分支直接
`reduce_upstream_error`，没有这段。

当前这**不是 bug**，因为 `deepseek` 不注入可选缓存参数（`rg prompt_cache_key
crates/shadow-provider/src/deepseek/mod.rs` 零命中），没有需要被拒的参数。
但它是「三份副本靠人工保持一致」的直接证据：一旦有人给 deepseek 加上缓存参数注入，
这个分支必须记得同步补上，而没有任何机制会提醒他。

## 三、根因：没有 owning type 承载这个不变量

现在的不变量分散在：
- 三个 `impl Provider for X` 的 `stream_chat` 方法体；
- `crates/shadow-provider/src/backoff.rs` 的 `ExponentialBackoff` + `CircuitBreaker` + 两个谓词；
- `crates/shadow-provider/src/lib.rs:76` 的 `with_idle_timeout` 与 `:124` 的
  `with_breaker_outcome`（这两个已经正确单源了，说明模式本身可行）。

外壳缺一个「拥有者」。补丁式修法（把 openai 的分支复制到 deepseek）只会让
第四份副本出现时问题更重。

## 四、更麻烦的一点：结构守卫在强制保留重复

`crates/shadow-provider/src/backoff.rs:398` 的 `test_breaker_predicate_single_source`
断言每个适配器文件**必须各自包含**：

```rust
assert!(
    collapsed.contains("breaker.lock().map_or(true,"),
    "{name} must read the breaker fail-closed on a poisoned lock"
);
assert!(
    collapsed.matches("ifletOk(mutbreaker)=self.breaker.lock(){").count() >= 2,
    "{name} must record breaker outcomes with the no-panic `if let Ok` form on BOTH arms"
);
```

这条守卫是在 `review 2026-09-25 PR-5` 时为正本清源而加的：当时三家的锁中毒策略不一致
（一家 `.expect` panic、一家 fail-open、一家 fail-closed），守卫的作用是钉住「三家同形」。

**成立时的判断是对的**：它确实阻止了漂移。但它的实现方式把「副本存在」写成了不变量本身。
一旦外壳收成一份，这条守卫会**变红**——而它变红不代表回归，代表它要改写。
这一点必须在施工时明确处理，不能靠改断言让它闭嘴：

优化后的守卫应该是「`breaker.lock().map_or(true,` 在 crate 内**有且仅有一处**，
且三个适配器都不含它」，方向从「每家都要有」翻转为「只允许一家有」。

## 五、设计

### 5.1 新增 owning type

```rust
// crates/shadow-provider/src/reliability.rs

/// One adapter's per-vendor pieces. The reliability envelope (breaker gate,
/// bounded retries, backoff, Retry-After, permanent-error accounting,
/// body-completion outcome) lives ONCE in `ReliableDispatch` and calls these.
pub trait DispatchPolicy: Send + Sync + std::fmt::Debug {
    /// Builds the wire body once per dispatch cycle (fixed across retries).
    fn build_body(&self, request: &ChatRequest) -> serde_json::Value;

    /// Parses this vendor's SSE bytes.
    fn parse_sse(&self, bytes: BytesStream) -> Streaming;

    /// Vendor-specific post-response interpretation run BEFORE the shared
    /// `reduce_upstream_error` fallback. Returning `Some` short-circuits.
    /// The OpenAI capability-discovery arm is the one production instance;
    /// the default returns `None` (the DeepSeek/Anthropic current shape).
    fn classify_status(
        &self,
        _status: u16,
        _message: &str,
        _body: &serde_json::Value,
    ) -> Option<ProviderError> {
        None
    }

    /// Trace label for the `provider = ...` field of retry warnings.
    fn name(&self) -> &'static str;
}
```

### 5.2 外壳：唯一的循环

```rust
pub struct ReliableDispatch<P: DispatchPolicy> {
    policy: P,
    config: ReliabilityConfig,
    breaker: Arc<Mutex<CircuitBreaker>>,
    debug_sink: Option<DebugSink>,
    prelude: Option<Box<dyn DispatchPrelude>>,
}

pub struct ReliabilityConfig {
    pub max_retries: u32,
    pub stream_idle_timeout: Duration,
}

impl<P: DispatchPolicy> ReliableDispatch<P> {
    pub async fn dispatch(&self, request: ChatRequest) -> Result<Streaming, ProviderError> {
        // 1. breaker gate
        // 2. body = policy.build_body(&request)  [once per cycle]
        // 3. debug request_report               [once per cycle]
        // 4. loop { breaker re-check; attempt; classify; record }
        // 5. on 200: with_idle_timeout(policy.parse_sse(bytes)) -> with_breaker_outcome
        // 6. ReportingStream::box_stream
    }
}
```

### 5.3 anthropic 的前奏不能丢

anthropic 在 breaker 门之前有 warm-up + `latch_config`，其余两家没有。这是能力差异，
**不能删**，用可选前奏表达：

```rust
/// Vendor work that must run BEFORE the breaker gate, once per dispatch.
/// Anthropic's warm-up is the only production instance: the pre-write is
/// deliberately not breaker-gated (contract 100), and `latch_config` must
/// accept the config snapshot before the body is built.
pub trait DispatchPrelude: Send + Sync + std::fmt::Debug {
    fn prelude<'a>(
        &'a self,
        request: &'a ChatRequest,
        sink: &Option<DebugSink>,
    ) -> BoxFuture<'a, Result<(), ProviderError>>;
}
```

anthropic 的 `should_warm`（`NotWarmed -> Warming` 的单临界区迁移，contract 100）、
`warmup_report`、`warm_up` 失败降级为 warn 的三段逻辑原样搬进
`AnthropicPrelude::prelude`，一行不减。

### 5.4 三家各自剩下的东西

| 适配器 | 需要实现的 |
| --- | --- |
| openai | `build_body`、`parse_sse`、`classify_status`（能力发现分支）、`name` |
| deepseek | `build_body`、`parse_sse`、`name`（`classify_status` 用默认 `None`） |
| anthropic | `build_body`（含 snapshot 参数）、`parse_sse`、`name` + `DispatchPrelude` |

`EffortLevel` 也要搬家：现在 `deepseek/mod.rs:20` 反向
`use crate::openai::EffortLevel`，同层适配器依赖 vendor-specific 模块。
`EffortLevel` 是跨厂商概念（deepseek 的 `reasoning_effort_verbatim` 注释明确说
「端点原生接受 max（DeepSeek）」），应移到 `provider.rs` 或新 `effort.rs`。

## 六、必须保留的约束（逐条核对表）

施工时逐条打勾，任何一条不满足就是简化：

- [ ] `max_retries` 是**首次之后**的重试次数，`0` 仍派发一次（contract 052）
- [ ] loop 形状：两个出口都 `return`，循环之后无代码，结构上不可能出现合成兜底错误（contract 095）
- [ ] `Retry-After` 覆盖**那一次**退避，用后即 `take()`（contract 216）
- [ ] body 在重试间固定，只构建一次（contract 191）
- [ ] breaker 在每次派发前**重新检查**，能中断进行中的重试循环
- [ ] 200 只在 **body 正常结束**时记 success；body 中途出错记 failure（2026-10-22 review fix）
- [ ] body 失败只在 `is_retryable` 类记 failure（客户端缺陷不开熔断）
- [ ] 永久客户端错误（auth/400/404）不记 failure（contract 045/052/108）
- [ ] 重试尝试本身不记 breaker failure（2026-10-22 修复的不变量）
- [ ] 锁中毒 fail-closed（`map_or(true,`），写入路径 no-panic（`if let Ok`）
- [ ] anthropic 的 warm-up 在 breaker 门前、只跑一次、失败降级为 warn 不阻塞
- [ ] `ParamRejected` 信号上抛给调度层，不消耗重试预算
- [ ] `--debug` 的 `request_report` 每 dispatch cycle 一条
- [ ] idle 超时包装在 SSE 与 breaker 包装的**内层**
- [ ] `ReportingStream::box_stream` 在最外层

## 七、测试与 spec 的连带影响

`specs/capabilities/shadow-provider.spec.md`（1859 行）里有 20+ 条场景的
`过滤:` 选择器绑在具体测试名上，例如：

```
### Rule: retries-count-semantics — 重试次数语义正确
  过滤: test_max_retries_one_allows_one_retry

### Rule: permanent-4xx-no-breaker — 永久 4xx 不触发熔断
  过滤: test_404_does_not_trip_circuit_breaker

### Rule: circuit-breaker-resets — 熔断器 cooldown 重置
  过滤: test_breaker_resets_after_cooldown
```

施工纪律：

1. **测试名一律不改**。外壳换了承载者，测试搬文件可以，改名不行——改名会让
   `agent-spec lifecycle` 静默失去覆盖，而 lint 不会报错。
2. `test_breaker_predicate_single_source`（`backoff.rs:398`）必须**改写方向**：
   从「每家都要有 `map_or(true,` 和 ≥2 处 `if let Ok`」改为「crate 内这类形状
   有且仅有一处（在 `reliability.rs`），三个适配器文件都不含它」。
3. 新增 `test_reliability_envelope_has_one_owner`：断言三个适配器的生产段不含
   `fn stream_chat` 的循环体（`while`/`loop` + `ExponentialBackoff`），且
   `reliability.rs` 含且仅含一个。
4. 三家各自的回归测试保留：`test_openai_circuit_breaker_opens_on_sustained_5xx`、
   并发 503 回归测试（`8f32982` 新增）、anthropic warm-up 失败诊断测试。

## 八、收益

| 项 | 现在 | 优化后 |
| --- | --- | --- |
| 可靠性不变量维护点 | 3 | 1 |
| 新增第四家厂商需要写 | 复制 ~250 行外壳 | 实现 4 个函数 + 按需 prelude |
| 「修一处漏两处」的结构条件 | 成立 | 消除 |
| 一致性守卫 | 断言「每家都有」 | 断言「只允许一家有」 |
| 能力 | 全集 | **全集不变** |

## 九、风险与处置

**风险 1：三家测试覆盖的差异会掩盖回归。**
对治：先把三家的 `stream_chat` 行为矩阵列成表（重试次数 / breaker 计数 / Retry-After /
warm-up / 能力发现），逐格确认新外壳都有对应断言，再动代码。

**风险 2：`DispatchPrelude` 引入 dyn，anthropic 从静态派发变虚调用。**
代价：每次 dispatch 一次 vtable 跳转，可忽略。但若坚持零成本，可把 `prelude` 做成
`Option<AnthropicPrelude>` 的泛型参数，代价是 `ReliableDispatch` 多一个类型参数、
三家签名不齐整。建议取 dyn：这是每次网络请求前的一次跳转，不是热路径。

**风险 3：`classify_status` 的默认 `None` 会让 deepseek 的未来能力发现静默缺失。**
对治：`classify_status` 的默认实现加 `debug_assert!` 与文档说明；同时在 spec 中
把「能力发现只在注入可选参数的适配器上生效」写成明文规则。
