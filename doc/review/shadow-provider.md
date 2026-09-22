# 审核报告：shadow-provider

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-22 |
| 审核方式 | 静态审查（逐行读码 + 全仓消费点计数 + 跨 crate 单源扫描）+ 实时基线（`cargo test -p shadow-provider` 210 passed、`cargo clippy -p shadow-provider --all-targets --all-features` 零警告零错误、`agent-spec lifecycle --code crates/shadow-provider` 逐 spec 跑 12 份相关合约） |
| crate 规模 | 11576 LOC（生产 4953 + 测试 6623；`anthropic/tests.rs` 2732、`openai/mod.rs` 1296、`anthropic/mod.rs` 1266、`deepseek/mod.rs` 1157、`chat_completions_sse.rs` 890、`anthropic/sse.rs` 837、`credential.rs` 631、`lib.rs` 536、`backoff.rs` 528、`provider.rs` 406、`reduce.rs` 385、`capability.rs` 255、`debug.rs` 223、`sse_frame.rs` 178、`deepseek/model_catalog.rs` 155、`error.rs` 58、两个 sse.rs 各 21/22） |
| 依赖位置 | 唯一内部依赖 `shadow-protocol`（错误词汇/脱敏/DEBUG_CATEGORY 单源）；外部 `reqwest`（三适配器 HTTP 传输，非 081「明文最小 HTTP 单源」的消费方，见「通过的检查项」）+ `futures`/`tokio`/`serde`/`serde_json`/`thiserror`/`tracing`/`bytes`/`uuid`/`chrono`/`regex`/`toml`；`keyring` 为可选 feature |
| 合约 | 004/021/028（三适配器本体）+ 037/045/055/056/080/084/091/095/108/216（可靠性、SSE、凭据、守卫修订链）+ 052/090/093/094/096/100/103/116（anthropic 断点/预热/形状）+ 136/138/144/150/181/182/190/191/198/207 |
| 需求追溯 | REQ-SHADOW-007（provider 能力抽象与三适配器）/ REQ-SHADOW-021（凭据与可靠性）/ REQ-SHADOW-025 |
| 审核范围 | 全部 17 个源码文件（含全部内联测试与 `anthropic/tests.rs`）、crate `CLAUDE.md`、12 份相关 spec 全文（含「边界 / 禁止做」与场景清单）、`shadow-contract/src/upstream.rs` 上游基线、CLI 侧 provider 装配（`shadow-cli/src/run.rs` 的 `build_provider` / `resolve_provider_key*`）与全仓单源旁路扫描（idle 常量 / 守卫清单 / 熔断中毒策略 / keyring 支路 / model_catalog 消费点） |

## 结论

这是全仓最成熟的一块：三适配器共享一套梳理得极细的可靠性外壳，**「同一不变量在兄弟面失效」这类历史缺陷基本已被 045/055/056/080/084/091/095/216 八轮修订清偿**——`is_retryable` / `is_permanent_client_error` / `ExponentialBackoff` / `CircuitBreaker` / `parse_retry_after` / `with_idle_timeout` / `STREAM_IDLE_MESSAGE` 全部单源且有结构守卫，`max_retries` 语义（重试数 = attempts−1）已对齐，429/503→`RateLimited`、4xx 不熔断、5xx 熔断、`Retry-After` 尊重、idle 唯一权威在 provider 层且读超时后备恒严大于空闲窗——这些都能从代码与守卫里逐条验证。Anthropic 侧的断点布局、预热截断、latch 语义与「12 个官方顶层参数」守卫也属同类高质量实现。

本轮**未发现 P1**；找到 2 条 P2 与 8 条 P3，其中价值最高的两条是同一形态——**「声明面比实现面宽」**：

1. **PR-1（P2）`keyring` 凭据腿全链零安装点**——spec 004/036 与 config 面（`credential = "keyring"`）都承诺「env → auth 文件 → keyring」的第三腿，但 `CredentialResolver::with_keyring` 在全仓**生产零调用**，`KeyringStore` 只在无人启用的 `keyring` feature 下编译。CLI 的 keyring 臂（`run.rs:366-370`）构造 resolver 时**不装 store**，因此即使显式 `--features keyring` 也永远读不到 OS keyring，`resolve()` 落 `NotFound` 并吐出**失真文案**「requires a build with the `keyring` feature」。
2. **PR-2（P2）Anthropic 预热失败在生产路径被静默吞掉**——`anthropic/mod.rs:835` `let _ = self.warm_up(&request).await;` 丢弃错误；而 `warm_up` 的文档（`mod.rs:676-687`）与 spec 028 场景「预热失败回退 …错误进入事件流」都声称错误会上浮。绑定测试 `test_warmup_failure_fallback` 直接调 `warm_up()` 断言错误，**恰好绕开了生产调用点**，所以「静默」这一事实被测试形态掩盖。

另有一族结构性问题（PR-4）与 protocol 的 PT-1 完全同形：**结构守卫用固定文件清单**，而 spec 084/216 明写该守卫要「封死第四适配器裸奔」——新增第四个 adapter 文件不会被任何守卫扫到。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| PR-1 | **P2** | `keyring` 凭据腿生产零安装点：`with_keyring` 全仓零调用，即使启用 feature 也不可达，且 Full profile 错误文案失真 | `credential.rs:215,301,346`；`shadow-cli/src/run.rs:360-380`；`shadow.toml.example:73` |
| PR-2 | **P2** | 预热失败被 `let _ =` 吞掉，与 `warm_up` 文档及 spec 028「错误进入事件流」相反；绑定测试绕开生产调用点 | `anthropic/mod.rs:835`（对照 `:676-687`、`tests.rs:519-548`） |
| PR-3 | P3 | `deepseek::model_catalog` 整模块生产零入口（死面），spec 004 的场景只覆盖它自己 | `deepseek/model_catalog.rs:1-155` |
| PR-4 | P3 | 家族守卫写死 3 个（SSE 守卫 2 个）文件路径，spec 声称的「封死第四适配器」不成立 | `lib.rs:298-301,330-333`；`chat_completions_sse.rs:693` |
| PR-5 | P3 | 三适配器熔断器锁中毒策略互不一致；openai 的 `.expect(...)` 与 crate 自身「poisoned locks recover」约定相反 | `openai/mod.rs:331,339,347`；`deepseek/mod.rs:179`；`anthropic/mod.rs:399` |
| PR-6 | P3 | `anthropic::STREAM_IDLE_TIMEOUT` 是重复字面量而非 re-export；默认值测试与家族守卫都漏 anthropic | `anthropic/mod.rs:29`；`lib.rs:56,110-118` |
| PR-7 | P3 | OpenAI 无条件发送 `prompt_cache_retention: "24h"`（spec 021 要求「对支持 24h retention 的模型」）；spec 021「idle 续命」无实现无测试 | `openai/mod.rs:306`；`openai/mod.rs:786-801` |
| PR-8 | P3 | Anthropic SSE `ErrorEvent` 的 payload 分支不可达（被顶层 `error` 早退拦截） | `anthropic/sse.rs:153,246,342` |
| PR-9 | P3 | spec 084 自相矛盾且与代码相反：决策/关键场景写 `ProviderError::Network`，负例场景与代码是 `Upstream` | `specs/shadow-084-...spec.md:30,35,61,83` vs `:112` |
| PR-10 | P3 | `warmup_status` / `WarmupStatus` 生产零消费者（仅测试引用） | `anthropic/mod.rs:274,385`；`tests.rs:719-725` |

## 详细发现

### PR-1（P2）`keyring` 凭据腿：声明在 config 面，安装在仓库里不存在

三份 spec 把凭据顺序钉成「env → auth 文件 → keyring」（004 已定决策、036、056 禁止做「不改变凭据来源优先级」），`shadow.toml.example:73` 也把 keyring 列为可选来源。实现侧：

```rust
// crates/shadow-provider/src/credential.rs:298-303
/// Installs an OS-keyring-backed store (used by the CLI when the `keyring`
/// feature is enabled).
#[must_use]
pub fn with_keyring(mut self, store: Arc<dyn SecretStore>) -> Self { ... }
```

全仓扫描结论（`rg -n 'with_keyring|KeyringStore'`）：两个符号的**唯一**调用点都在 `credential.rs` 自身的 `#[cfg(test)]` 里（`:510,533,538,546`）。CLI 的 keyring 臂是：

```rust
// crates/shadow-cli/src/run.rs:360-370
// Keyring requires a build with the `keyring` feature; the env
// fallback keeps the documented behavior.
let resolver = CredentialResolver::new(provider_env_var(provider_name), None);
match resolver.resolve() {
    Err(CredentialError::NotFound { .. }) => Err(
        "credential source `keyring` requires a build with the `keyring` feature; ..."),
```

即：**未装 store**。`CredentialResolver::resolve_keyring`（`:346-352`）在 `keyring_store: None` 时直接 `Ok(None)`，所以这条臂永远落 `NotFound` 分支；「requires a build with the `keyring` feature」这句在**特性已启用**的构建里是假陈述（真实原因是没人调用 `with_keyring`）。同时没有任何 crate 启用 `shadow-provider/keyring`（`crates/*/Cargo.toml` 无命中），所以 `KeyringStore`/`SecretStore for KeyringStore` 在任何 shipped 构建里都不编译。

**后果**：`credential = "keyring"` 是 config schema 上合法、实现上永远失败的一项；用户按文档把 key 存进系统钥匙串后，得到的是一句把责任推给「构建特性」的错误。项目已在 `doc/dev-plan.md:235`（207 记录）实证过「CLI 从未安装 keyring store」，但 spec 未修订、config 面未退役、错误文案未校正——属「已知事实未收敛成合约语句」。

**建议（二选一，按 025 纪律不留模糊态）**：①真接线——CLI 在启用 feature 时 `resolver.with_keyring(Arc::new(KeyringStore::new("shadow")))`，并把 004/036 的 keyring 腿与一个真能跑的集成测试（可用 `MemoryStore` 之外的 OS 无关替身）配对；②退役——删 `KeyringStore`/`with_keyring`/`SecretStore` 的 keyring 实现，config 面移除 `credential = "keyring"`，错误文案改为「本版本不提供 OS 钥匙串来源」。

### PR-2（P2）Anthropic 预热失败在生产路径被丢弃，与自身文档和 spec 场景相反

`warm_up` 的文档与签名都承诺错误可观测：

```rust
// crates/shadow-provider/src/anthropic/mod.rs:680-681
/// On failure the provider falls back to un-warmed requests, the error enters
/// the event stream, and the latch is released ...
pub async fn warm_up(&self, request: &ChatRequest) -> Result<(), ProviderError> {
```

生产调用点：

```rust
// crates/shadow-provider/src/anthropic/mod.rs:834-836
if should_warm {
    let _ = self.warm_up(&request).await;
}
```

`let _ =` 吞掉一切：Provider trait 只有一个 `Result<Streaming, _>` 出口，没有事件通道，`tracing` 也没有——所以「the error enters the event stream」在当前接口下**不可能成立**，实现选择了彻底静默（仅 `warmup_status()` 变了，而它又零消费者，见 PR-10）。spec 028 的绑定场景写明：

> 场景: 预热失败回退 / 假设 预热请求失败 / 当 处理 / 那么 回退到无预热请求且**错误进入事件流**

而绑定测试 `test_warmup_failure_fallback`（`tests.rs:519-548`）是这样取证的：

```rust
let error = provider.warm_up(&system_and_two_turns()).await
    .expect_err("warm-up against a closed port fails");
```

它直接调 `warm_up()`，因此**结构上不可能发现生产调用点丢弃了返回值**。真实后果：首轮预热因网络抖动失败时，用户拿到的是一个「正常」的回合（只是缓存全 miss、成本变高），没有任何诊断线索；这正是本系列反复处理的「静默失败」形态（SUMMARY §D）。

**建议**：给 `Provider` 家族加一条既有的注入面（与 `debug_sink`（191）同构）或在 `stream_chat` 的错误分类里把预热失败降级为一条 `tracing::warn!` + 一个可诊断计数；至少把 `let _ =` 改成带日志的显式忽略（`if let Err(e) = ... { tracing::warn!(...) }`），并把文档改成与实现一致。补一条「生产路径预热失败仍产出可诊断信号」的测试，替代目前只调 `warm_up()` 的形态。

### PR-3（P3）`deepseek::model_catalog` 整模块生产零入口

`deepseek/mod.rs:7` 只有一行 `pub mod model_catalog;`。全仓消费点计数（排除 provider 自身）：

| 符号 | 全仓外部引用 | 生产引用 |
| --- | --- | --- |
| `ModelCatalog` | 2（均为 `shadow-config` 里**同名不同型**的 `Outbound::ModelCatalog`） | 0 |
| `ModelInfo` / `load_offline` / `set_models` / `save` / `contains` | 0 | 0 |

即模块的 155 行（含 `ModelCatalogError`、`ModelCatalogCache`）**只被自己的测试使用**，而 spec 004 的 `模型目录离线缓存` 场景绑定 `test_model_catalog_offline_cache`——正是「spec 场景只覆盖死代码」的组合（SUMMARY §A 的形态：过滤名可解析、测试通过、生产不可达）。按 025「死面随退役删除，不留零调用 API」，建议删除该模块并同步 004 的排除范围，或把它接到真实使用点（`build_provider` 的模型名校验/模型切换命令）后再保留。

### PR-4（P3）家族守卫写死文件清单，「第四适配器」不受约束

spec 084 明写该守卫的作用是「家族完备是结构事实，**未来第四适配器同样受约束**」，spec 216 也把「封死第四适配器裸奔」列为类级不变量。实际实现是三处**私有清单**：

```rust
// crates/shadow-provider/src/lib.rs:298-301（test_idle_timeout_family_guard）
for rel in [
    "crates/shadow-provider/src/deepseek/mod.rs",
    "crates/shadow-provider/src/openai/mod.rs",
    "crates/shadow-provider/src/anthropic/mod.rs",
] {
```

`lib.rs:330-333`（`test_stream_read_timeout_backstop_exceeds_idle_window`）是同一份清单的第二个副本；`chat_completions_sse.rs:693` 的 `test_adapters_share_sse_parser` 写死 `["src/deepseek/sse.rs", "src/openai/sse.rs"]`。新增 `src/<vendor>/mod.rs` 时，这三个守卫**都不会报红**——清单漂移与 protocol PT-1（守卫文件清单 + 窄针双重失效）是同一形态。相对的正面例子是同 crate 的 `test_no_responses_api`（`lib.rs` 与 `openai/mod.rs` 各一份，但都 `walk(src_dir)` 递归扫全目录，新增适配器自动纳入；代价是同一守卫存在两份实现）。

**建议**：把「适配器清单」改为**目录扫描**（`src/*/mod.rs` 里凡含 `stream_chat` 的实现体即须过守卫），或在 `capability.rs` 维护一份被三处守卫共同消费的 `ADAPTER_MODULES` 常量；同时把重复的 `test_no_responses_api` 收敛为一份（另一份改为引用）。

### PR-5（P3）熔断器锁中毒：三适配器三种策略，其中一种与 crate 自己的约定相反

| 适配器 | `breaker_is_open` | 记录路径 | 中毒时行为 |
| --- | --- | --- | --- |
| deepseek | `self.breaker.lock().map_or(true, \|b\| b.is_open())`（`mod.rs:179`） | `if let Ok(..)` | **失败关闭**（视为已跳闸） |
| openai | `.expect("openai breaker lock not poisoned")`（`mod.rs:331,339,347`） | `.expect(..)` | **panic** |
| anthropic | `.is_ok_and(\|b\| b.is_open())`（`mod.rs:399`） | `if let Ok(..)` | **失败打开**（放行请求） |

openai 的写法与同文件 `set_effort` 的注释自相矛盾：

```rust
// crates/shadow-provider/src/openai/mod.rs:243-245
// Poisoned locks recover, never silently drop (the `PolicyGate`
// convention): a silent no-op would report success while doing nothing
```

同一适配器里 `effort_override` 走「恢复」、`breaker` 走 `.expect` 直接 panic。**可达性**：毒化只可能来自持锁 panic，而三个锁临界区都不含可 panic 语句，所以实际触发概率极低（这点在打分上已计入）；但「三适配器可靠性行为对称」是 045/080/091 反复确立的类级不变量，这里是该族最后一块未对齐的面。建议统一为 deepseek 的 `map_or` 形态（失败关闭 + 记录，且与「Poisoned locks recover」约定一致），并给 `test_breaker_predicate_single_source` 加一条中毒策略断言。

### PR-6（P3）`anthropic::STREAM_IDLE_TIMEOUT` 是第二个字面量，且默认值测试/家族守卫都漏了它

lib.rs 把该常量定义为 crate 级单源：

```rust
// crates/shadow-provider/src/lib.rs:50-56
/// ... Crate-level single source for every chat adapter (HLD §7
/// reliability-constant symmetry, contract 084); ...
pub const STREAM_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_mins(1);
```

deepseek 正确 re-export（`deepseek/mod.rs:26` `pub use crate::STREAM_IDLE_TIMEOUT;`），openai 直接引用 `crate::STREAM_IDLE_TIMEOUT`（`openai/mod.rs:138`）；而 anthropic 另起一份**同值字面量**：

```rust
// crates/shadow-provider/src/anthropic/mod.rs:27-29
/// Default stream idle timeout (60s, family-aligned with the crate default
/// since contract 216; ...).
pub const STREAM_IDLE_TIMEOUT: Duration = Duration::from_mins(1);
```

今天值相同（都 `from_mins(1)`），但「三适配器同值」（084/216）这条不变量现在**没有任何守卫覆盖 anthropic**：`test_openai_stream_idle_timeout_default`（`lib.rs:110-118`）只断言 openai 与 deepseek 两个默认值——测试名与注释（「three adapters, one value」）和实际断言不符；`test_idle_timeout_family_guard` 只检查 `with_idle_timeout` 是否出现，不检查常量同源。改 crate 级常量为 30s 时 anthropic 保持 60s 且全绿。建议 anthropic 改为 `pub use crate::STREAM_IDLE_TIMEOUT;`（与 deepseek 同形），并把默认值断言补上第三个适配器。

### PR-7（P3）OpenAI 无条件发送 24h 保留期；spec 021 的两个先决条件在实现里都不存在

```rust
// crates/shadow-provider/src/openai/mod.rs:303-306
// Explicit cache control: exact full-auto cache prefix with a stable
// key (clamped to 64 chars) and 24h retention for supporting models.
body["prompt_cache_key"] = json!(cache_key(&request.model));
body["prompt_cache_retention"] = json!("24h");
```

注释写「for supporting models」，代码里**没有任何模型能力判定点**：`prompt_cache_retention` 对每个 model id、每个 base_url 都发。spec 021 的已定决策是「**对支持 24h retention 的模型**显式 `prompt_cache_retention: "24h"`；idle 续命（>5min 前置 warm 请求）」——前半句的先决条件未实现，后半句（idle 续命）**无实现、无测试、无能力位**（`capability.rs:159` 的 `warm_up_supported: false`）。绑定测试 `test_prompt_cache_key_routing` 反而把无条件发送**钉死**为期望行为（`assert_eq!(body["prompt_cache_retention"], json!("24h"))`）。

**精确的可证部分**：这是 spec 文本与生产/测试行为的分歧（可从仓库内证实）。**未证部分**：不支持该保留期的模型或第三方兼容端点收到 `"24h"` 时上游是否 400——仓库内没有该信息，`shadow-contract/src/upstream.rs` 的基线是 provider 粒度的（不记字段），我未做外网取证，故不在此断言。建议把两处收口成同一决策：要么按模型族条件发送并补场景，要么把 021 的决策文本改成「一律发送 24h」并删掉「idle 续命」行（死决策随实现退役）。

### PR-8（P3）Anthropic SSE 的 `ErrorEvent` payload 分支不可达

```rust
// crates/shadow-provider/src/anthropic/sse.rs:246-252
if value.get("error").is_some() {
    return Err(ProviderError::Upstream {
        status: 200,
        message: value.get("error").map_or_else(..., ToString::to_string),
    });
}
```

这段早退在同一次调用的**前面**，而 Anthropic 的错误事件格式固定是 `{"type":"error","error":{...}}`（顶层必有 `error` 键）。因此 `AnthropicEvent::ErrorEvent { error: Option<Value> }`（`:153`）与它的处理臂（`:342`）只可能在**畸形**输入（`{"type":"error"}` 无 `error` 键）上被构造。行为上两条路径产出的都是 `Upstream { status: 200 }`，所以这不是功能缺陷，而是一条**永不执行的真分支**——与 095 处置的「重试循环死分支」同类（该轮的理由是「伪造错误类型会掩盖真实上抛错误误导诊断」）。建议删掉 `ErrorEvent` 变体（早退已覆盖），或把早退移进该变体，只保留一个错误入口。

### PR-9（P3）spec 084 内部自相矛盾，且与代码相反

同一份 spec 里两种互斥说法并存：

- `:30`「**idle 错误家族单源**：超时错误归入 `ProviderError::Network` 家族」；`:35`「以 `ProviderError::Network` 家族错误结束流」；`:61` 禁止做「不新增 ProviderError 变体（idle 断流归 Network 家族，沿用 deepseek 映射）」；`:83` 关键场景「三面均在 2s 内以 `ProviderError::Network` 家族错误结束流」。
- `:112` 负例场景「错误家族随共享单源 `with_idle_timeout` 保持 deepseek 既有 **`Upstream`** 映射」。

代码与测试站在后者：`lib.rs:91-96` 构造 `ProviderError::Upstream { status: 0, message: STREAM_IDLE_MESSAGE }`，`test_idle_timeout_family`（`lib.rs`）断言 `matches!(error, ProviderError::Upstream { .. })`，`deepseek` 的 `test_deepseek_idle_timeout_ends_stalled_stream` 同样断言 `Upstream`；spec 095 更把 `Upstream + STREAM_IDLE_MESSAGE` 明确裁定为「091 已裁决的机制，补编译期锚点，不是重新设计」。结论：084 的四处 `Network` 说法是 095/216 之前的过时文本，216 的「原地修订」只补了常量冻结条款，没改家族措辞——一份 spec 里 critical 场景与它的绑定测试断言相反，`agent-spec lifecycle` 因只做过滤名解析而不报错。建议 084 原地修订：把 `:30/:35/:61/:83` 的 `Network` 家族改为 `Upstream { status: 0, message == STREAM_IDLE_MESSAGE }`。

### PR-10（P3）`warmup_status` / `WarmupStatus` 零消费者

`AnthropicProvider::warmup_status`（`mod.rs:385`）与 `WarmupStatus`（`:274`）的全仓引用只在 `anthropic/tests.rs`（`:539,719-725,1153,...`）。同 crate 的 `test_is_warmed_up_removed`（`tests.rs:706-716`）刚以「零生产消费者」为由删掉了 `is_warmed_up`/`latch_snapshot`，并留注释说明「`warmup_status` remains the public observability face（contract 103）」——即清理时**刻意留下**这一对。保留是可辩护的（它是未来 TUI/doctor 的观测口），但按 025 的「死面随退役删除、不留零调用 API」纪律，当前形态与刚被删掉的两个 API 同类；且 PR-2 的静默问题正需要这样一个出口。建议二选一：把它接到真实消费者（`doctor` 的凭据/缓存报告或 TUI 状态行），或与 `is_warmed_up` 一并退役。

## 通过的检查项

- **代码纪律**：`cargo clippy -p shadow-provider --all-targets --all-features` 零警告零错误（含 `keyring` feature 编译）；全 crate 无 file 级 `#!\[allow\]`/`#!\[expect\]`，唯一 item 级属性是 `chat_completions_sse.rs:149` 的 `#\[expect(clippy::struct_excessive_bools, reason = "...")\]`（带理由）；生产段零 `unwrap()` / `todo!()` / `unimplemented!()` / `panic!`，仅 4 处带理由的 `expect`（三处 `expect("reqwest client builds")` + `model_catalog.rs:93`）+ 3 处 openai 熔断锁 `expect`（见 PR-5）；`panic!` 全部落在 `#[cfg(test)]` 段。
- **无 Responses API（红线）**：`test_no_responses_api` 以运行时拼装 needle（`["v1","responses"].join("/")`）递归扫 `src/`，杜绝字面量自命中；三适配器端点分别为 `/chat/completions`（deepseek/openai）与 `/v1/messages`（anthropic），`to_string` 层面无 `responses` 传输。
- **可靠性外壳单源且对称**：`backoff.rs` 是 `is_retryable`（`RateLimited | Network`）、`is_permanent_client_error`（`Auth | InvalidRequest | Upstream 4xx | PromptTooLong | RequestTooLarge`）、`ExponentialBackoff`（500ms×2ⁿ±20% 抖动、30s 封顶、**每实例种子**：`test_jitter_differs_across_instances`）、`CircuitBreaker`（5 次/30s、cooldown 后重置 streak）、`parse_retry_after`（秒数/HTTP-date 回落/120s 封顶）的唯一来源，`test_breaker_predicate_single_source` 与 `test_is_retryable_single_source` 双向扫源码防私有副本；三适配器的重试环**同型**（循环内 `Ok` 即返回流、耗尽即上抛末次真实错误，无伪造终分支——095 的收敛落在三处同型的 `stream_chat`（`deepseek/mod.rs:300`、`openai/mod.rs:423`、`anthropic/mod.rs:802`））。
- **状态码语义**：429/503 → `RateLimited`（可重试 + 熔断计数），401 → `Auth`（零重试、零熔断），其余 4xx → `reduce_upstream_error` → `Upstream`（一律永久、不熔断），5xx → 熔断计数；`max_retries` 是**重试次数**（`attempts = max_retries + 1`，`max_retries = 0` 仍派发一次），`test_max_retries_zero_still_attempts` / `test_max_retries_one_allows_one_retry` / `test_default_max_retries_allows_three` 三面钉死。
- **idle 家族**：`with_idle_timeout`（`lib.rs:75-102`）是唯一包装（`test_idle_timeout_family_guard` 扫三源），`STREAM_IDLE_MESSAGE` 单源且 core 经符号消费（095 的跨 crate 锚点，`test_with_idle_timeout_uses_shared_constant` 断言消息字节等于常量且生产源码字面量仅出现一次），错误走 `Upstream { status: 0 }`（与 095 裁定一致）；读超时后备恒 `request_timeout + stream_idle_timeout`（`test_stream_read_timeout_backstop_exceeds_idle_window`），保证 idle 唯一权威在任何配置下不被传输层抢先。
- **SSE 帧层（sse_frame.rs）**：4 MiB 上限**在终止符判定之前**检查（055 的修复点，`test_sse_terminated_huge_event_capped` 用 5 MiB 单帧验证「带终止符也不能绕过」）；`scanned` 游标使扫描只覆盖新增尾部（不随未定格流二次方增长）；严格 UTF-8（坏字节报错而非 U+FFFD）；多行 `data:` 按 SSE 规范以 `\n` 重组；LF/CRLF 双分隔符取先到者；EOF 残留事件仍投递（`test_multi_line_data_reassembled` / `test_invalid_utf8_surfaces_error` / `test_unframed_stream_capped`）。
- **Chat-Completions 解析单源（chat_completions_sse.rs）**：DeepSeek/OpenAI 共用 `parse_sse` + 参数化 usage mapper（`test_adapters_share_sse_parser` 断言两个 wrapper 都含 `shared_parse_sse(bytes, *_usage, true)` 且无 `SseState`/`parse_data`/`flush_tool_fragments` 副本）；坏帧报 `BadFrame`（不静默 `Ok(vec![])`）、非流响应报错（无 `data:` 载荷）、错误后流终止、usage 单帧去重、`MissingUsage` 上浮、同帧 `content`+`tool_calls`+`reasoning_content` 三者都不丢——055 列出的 7 条逐条有测试。`deepseek_usage` 的三级优先（原生命名对 → 网关 `cached_tokens` → `prompt_tokens` 兜底）与 `saturating_sub` 防下溢都有用例题。
- **Anthropic 断点与 wire 形状**：断点 ≤4（`MAX_BREAKPOINTS` + `plan_breakpoints` 的 `debug_assert`）、identity 头不缓存而静态核心块带 1h TTL、tools marker 落在**翻译后**的最后一个工具（`translate_tools` 拒绝把 OpenAI `{type,function}` 包装直送 `tools`——096 的 400 面）、消息级 marker 与 `plan_breakpoints` 共享 `message_marker_placed` 单源（`debug_assert_eq!` 钉「声明布局 == wire 落点」）、`skipCacheWrite` 无消息级 marker、marker 永不落 thinking 块、`OFFICIAL_TOP_LEVEL_PARAMS` 12 键穷举守卫 + `reasoning_effort` 不得出现在生产源码守卫；并行 tool_result 合并为单条 user、相邻 plain user 合并（角色交替约束）、`tool_use`/`tool_result` 配对与热身截断（截到最后一个 user，保证 API「必须以 user 结尾」）都有测试。
- **预热语义**：`max_tokens: 0` 预热同时去掉 `stream` 键（官方互斥）、thinking 会话短路为 `Inapplicable` **不发请求**（官方互斥）、无合法前缀时降级不发请求、失败释放 latch、latch 的 thinking/effort 快照一致性校验在（`test_warmup_body_omits_stream` / `test_thinking_session_skips_warmup` / `test_warmup_no_legal_prefix_degrades` / `test_failed_warmup_releases_latch_for_config_retry` / `test_effort_latch_flip_rejected`）；`test_anthropic_warm_up_invoked_production` 用**会校验 body** 的 stub（`max_tokens==0` 且无 `stream`/`thinking` 才回 200）确保不是空转。
- **凭据纪律**：`Secret` 的 `Debug`/`Display` 固定输出 `Secret(redacted)`，三份 config（deepseek/openai/anthropic）派生 Debug 经 `Secret` 天然脱敏；`CredentialResolver` 手写 Debug 不含 secret；优先级 env → file → keyring 有 `test_credential_resolution_order`；空白 env/空 `api_key` 视为未配置并回退（052/056）；坏 auth 文件（坏 TOML / 错类型 / 缺键）显式上浮（`test_from_auth_file_malformed_errors`）；`set` 对 env/auth file 返回显式 `Unsupported`（045）；`test_credential_not_in_logs` 断言 `{:?}`/`{}`/resolver Debug 三路都不含明文。
- **脱敏单源（191）**：`debug.rs` 经 `shadow_protocol::strip_sensitive_leaves` 产出 request trace，无 sink 时**绝不运行 builder**（`test_report_never_runs_builder_without_sink`）；`ReportingStream` 仅拦 `Usage` 喷一条 response trace，其余原样透传；`DebugSink` 的 Debug 打印 `DebugSink(..)`（不渲闭包）。
- **缓存前缀纪律**：`ChatRequest`/`ChatMessage` 的加法字段全部 `serde(skip_serializing_if)`，181 的 parts 面与 plain 面互斥且 plain 序列化字节不变（`test_openai_projection_strips_internal_parts_field`、`test_anthropic_plain_text_session_bytes_unchanged`）；`cache_key` 的 64 字符截断按 `char_indices` 做边界安全（多字节模型名不 panic）；三适配器 base_url 均 `trim_end_matches('/')` 后再拼路径（052，`test_all_adapters_base_url_normalized` 用真实回环记录请求行）；OpenAI 对 parts 面的 `content_parts` 内部字段做投影剥离。
- **类型化错误归约（reduce.rs）**：PTL 三家文案 + `context_length_exceeded` 代码锚、`RequestTooLarge`（413 / `request_too_large` / 媒体尺寸 family）、锚串具体到不误伤普通 400、截断正文「恰终于锚串」不 panic（b5a00b6 C3 的回归测试在列）、PTL 优先于 oversize 锚；`is_permanent_client_error` 已把两个新变体并入永久族（198 的「新变体必须枚举进所有既有 match 面」纪律）。
- **spec 场景 ↔ 测试对齐**：12 份相关 spec 用 `agent-spec lifecycle --code crates/shadow-provider` 逐份跑（004/021/028/037/080/091/095/216 的 skip 全部是**跨 crate 绑定**：`test_provider_base_url_config_overrides_default` 在 `shadow-cli/src/run.rs:4967`、`test_phase_timeout_still_applies`/`test_core_no_outer_stream_timeout`/`test_stream_idle_timeout_kind_is_timeout` 在 `shadow-core/src/agent/mod.rs`、`test_reload_*` 在 `shadow-cli/tests/cli.rs`——已逐一 grep 确认存在，非空绑定；045/055/056/084 在本 crate 内全 pass 零 skip）。

## 建议优先级

1. **PR-1**：config 面承诺的凭据来源不可达、且错误文案在启用 feature 时失真——要么接线（一次 `with_keyring` + 一条真集成测试），要么退休（删 `KeyringStore`/`with_keyring` + 改 config/文案）。二者都小，模糊态成本最高。
2. **PR-2**：静默失败，且「测试形态绕开生产调用点」是可复制的取证缺陷——顺手把 `let _ =` 换成带日志的忽略并补生产路径测试，能同时提升诊断面。
3. **PR-4**：与 protocol PT-1 同形，修一次挡一类（守卫改目录扫描 / 共享适配器清单常量），是「未来第四个适配器」唯一的结构保障。
4. **PR-9/PR-7**：两份 spec 的过时/矛盾文本（084 家族、021 条件式保留期 + idle 续命死决策），建议随下一次触碰这些文件时原地修订，避免继续用不存在的机制为守卫背书。
5. **PR-3 / PR-10**：死面收敛（`model_catalog` 模块、`warmup_status` 对）——接线或按 025 退役，勿留零调用公开面。
6. **PR-5 / PR-6 / PR-8**：三处小的一致性收口（熔断中毒策略统一为失败关闭、anthropic 常量改 re-export + 补第三个默认值断言、删 `ErrorEvent` 死分支）。

## 附注

- 本报告只覆盖 `shadow-provider` 一个 crate；CLI 侧的 `build_provider`/`resolve_provider_key*` 仅在 **PR-1 的接线事实**上被引用，未做完整审核（其 base_url 接线与 profile 闸门见 037/080/207 各自的报告范围）。
- 各发现的置信度已按「可否自证」标注在正文中：PR-2/PR-3/PR-4/PR-9 为纯代码/文本事实（≥90）；PR-5/PR-6/PR-8 事实确凿但可达性低（80-85）；PR-7 的可证部分是 spec 分歧（85），上游是否 400 未取证（**不计入**），PR-10 可能属有意保留（70）。
- 反证记录（未进入报告）：①provider 依赖 `reqwest` **不**违反 081「明文 HTTP 单源」——`shadow-protocol` 的 `test_http_consumers_no_new_dependencies` 显式只覆盖 mcp/hooks/lua 三个消费方，provider 是 LLM 传输层，081/082 未主张覆盖它；②`ChatRequest` 的字段序声明与适配器 `json!` 实际键序不一致（`serde_json::Map` 默认 BTreeMap，最终按字母序）不构成前缀不稳定——两种情况都跨轮确定；③`is_retryable` 不含 `Upstream { 5xx }` 是 216 的刻意收窄（流中 5xx 由 core 流相位重试环承担，dispatch 级集合不变），非缺陷；④`stream_options.include_usage` 与 `require_usage = true` 硬编码：spec 055 已判「流缺 usage 时上浮错误」为既定行为，非本轮新发现。
