# 审核报告：shadow-provider（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码与测试 + 旧 finding 逐条复核 + 上游基线/装配面核对；未跑 cargo） |
| crate 规模 | 17 个 `.rs` 文件 / 11671 行（`anthropic/tests.rs` 2909、`anthropic/mod.rs` 1323、`openai/mod.rs` 1280、`deepseek/mod.rs` 1156、`chat_completions_sse.rs` 908、`anthropic/sse.rs` 863、`lib.rs` 570、`backoff.rs` 558、`credential.rs` 498、`provider.rs` 425、`reduce.rs` 385、`debug.rs` 262、`capability.rs` 255、`sse_frame.rs` 178、`error.rs` 58、两个 `sse.rs` 21/22） |
| 依赖位置 | 唯一内部依赖 `shadow-protocol`（错误词汇/脱敏/`DEBUG_CATEGORY_*` 单源）；外部 `reqwest`（三适配器传输，非 081 明文 HTTP 单源消费方）+ `futures`/`tokio`/`serde`/`serde_json`/`thiserror`/`tracing`/`bytes`/`toml`；下游消费方 `shadow-cli`/`shadow-core`/`shadow-sdk`/`shadow-server`。`uuid`/`chrono`/`regex` 为**声明未用**依赖（见 PN-4） |
| 参照合约 | 004/021/028（三适配器）、045/055/056/080/091/095/100/216（可靠性、SSE、凭据、idle/重试）、084/090/093/094/096（anthropic wire/断点/预热/工具）、116/136/137/138（reasoning 持久化/预算钳制）、181/190/198（图片管线/反污染/oversize）、144（能力表）；另核对 036/083 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁（test/clippy/fmt/lifecycle）；未连真实上游 API；未审 `shadow-config/src/lib.rs` 的 `CredentialSource` 实现细节与非 provider crate 的 spec 场景（仅做 provider↔spec 过滤名绑定核对）；未审 CLI 侧 `accept_images` 装配的完整链路 |

## 0. 结论摘要

旧报告 10 条 finding（PR-1..PR-10）**本轮全部清偿，零挂账**：keyring 腿整体退役且 004/036/056 原地归真；预热失败经 `provider_warmup` 调试报告 + `tracing::warn!` 显式可诊断且新增生产路径测试；`deepseek::model_catalog` 死模块删除；家族守卫改为按内容（`impl Provider for`）派生；熔断锁中毒策略三面统一为失败关闭并加结构守卫；anthropic idle 常量改为 re-export；OpenAI `24h` 无条件下发且 021 文本归真；anthropic SSE 死分支 `ErrorEvent` 删除；084 的 `Network` 过时文本改正；`warmup_status` 获得生产消费者。本轮**未发现 P1/P2**。新发现 8 条（1 条 P3 语义面、2 条 P3 测试/文档/依赖卫生、5 条 P4），其中最值得处理的是 **PN-1（DeepSeek 适配器无 parts 投影，`content_parts` 可漏进其请求体）** 与 **PN-2/PN-4（截断语义测试空转 + 三个声明未用依赖）**。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| PR-1..PR-10 | 已清偿 | 旧 10 条全部修复/变更/删除（详见 §1） | — |
| PN-1 | **P3** | DeepSeek `build_body` 不投影/剥离 `content_parts`，能力位被旁路（`accept_images` 覆盖或图片会话换 provider 续跑）时内部字段漏入请求体 | `deepseek/mod.rs:197` vs `openai/mod.rs:551`；`run.rs:808-818` |
| PN-2 | **P3** | `test_max_tokens_zero_warmup_body` 仍按已退役的 `truncate(1)`「首条 user」语义构造并注释，夹具首/末 user 重合致断言空转，无法暴露截断策略回归 | `anthropic/tests.rs:691-726`；`specs/shadow-090:137-144` |
| PN-3 | P4 | `test_warmup_comment_matches_behavior` 的失败文案仍引用已退役的 `truncate(1)` 行为 | `anthropic/tests.rs:905-918` |
| PN-4 | **P3** | `uuid`/`chrono`/`regex` 三个声明未用依赖（疑似删除 `model_catalog` 的残留），增大编译面与供应链面 | `Cargo.toml:24-26` |
| PN-5 | P4 | `--debug` 请求 trace 整包序列化消息，含图片 base64 `data`，trace 膨胀且与 181 审计投影口径不一致 | `debug.rs:75-79`；`provider.rs:36-49` |
| PN-6 | P4 | chat-completions/anthropic 解析把「键存在即为错误」判定，`{"error":null}` 会被报成上游错误 | `chat_completions_sse.rs:272`；`anthropic/sse.rs:250` |
| PN-7 | P4 | OpenAI 重试预算为私有常量，兄弟适配器可配 `max_retries`，`[provider.openai]` 无法覆盖 | `openai/mod.rs:182` |
| PN-8 | P4 | OpenAI `project_messages` 序列化失败时静默产出 `{}`（丢弃该消息）而非上浮 | `openai/mod.rs:548` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| PR-1 | keyring 凭据腿生产零安装点、文案失真 | **已修复（整体退役）** | `Cargo.toml:30-31`（无 `keyring` feature）；`credential.rs:3-6`（链固定 env→auth file，注明退役）；`credential.rs:204-243`（`CredentialResolver` 仅 env_var/auth_file/env_reader 三字段，无 keyring 槽位）；`run.rs:343-356`（配置 keyring 来源显式报错，不指「构建特性」）；spec 004:20-21 / 036:22-24/36 / 056:41-42（均原地归真） |
| PR-2 | 预热失败被 `let _ =` 静默吞掉 | **已修复** | `anthropic/mod.rs:874`（保存结果）、`:878-885`（`warmup_report` 经 `warmup_status()` 出口）、`:886-891`（`tracing::warn!`）；`warm_up` 零派发臂改为携带原因的 `InvalidRequest` Err（`anthropic/mod.rs:770-780`）；`debug.rs:113-126`；spec 028:106-124 新增「生产路径预热失败产出诊断信号」场景；测试 `anthropic/tests.rs:519`、`:624` |
| PR-3 | `deepseek::model_catalog` 整模块生产零入口 | **已消失（删除）** | `crates/shadow-provider/src/deepseek/` 仅 `mod.rs`/`sse.rs`；全仓 `grep model_catalog` 零命中 |
| PR-4 | 家族守卫写死文件清单 | **已修复** | `lib.rs:135-147` `adapter_sources()` 按内容（production 段含 `impl Provider for`）派生；`lib.rs:150-163` 唯一 Responses 扫描；`lib.rs:364`/`:382` 两守卫走该派生；`chat_completions_sse.rs:689-731` 家族改由 `"{}/chat/completions"` 引号字面量派生；`openai/mod.rs:745` 复用共享守卫 |
| PR-5 | 熔断锁中毒策略三面不一致 | **已修复** | deepseek:178/183/190、openai:338-351、anthropic:405-418 统一 `map_or(true,..)`（失败关闭）+ 写路径 `if let Ok`；结构守卫 `backoff.rs:383-424` 断言三面同形且两臂均不 panic |
| PR-6 | anthropic 第二份 idle 常量字面量 | **已修复** | `anthropic/mod.rs:27-31` 改 `pub use crate::STREAM_IDLE_TIMEOUT;`；`lib.rs:169-190` 默认值测试断言三适配器 + 结构守卫禁再定义 |
| PR-7 | OpenAI 无条件 24h + 021「idle 续命」死决策 | **已修复（收口）** | `openai/mod.rs:6-8`（模块注释）、`:304-308`（无条件发送）；spec 021:24-26 原地修订（无条件发送、idle 续命退役）；测试 `test_prompt_cache_key_routing` 钉无条件 |
| PR-8 | anthropic SSE `ErrorEvent` 分支不可达 | **已修复** | `anthropic/sse.rs:246-259` 单一错误入口（同时接住 `{"type":"error"}` 与顶层 `error`），死变体删除；测试 `test_error_frame_surfaces_upstream`（`anthropic/sse.rs:835`） |
| PR-9 | spec 084 自相矛盾且与代码相反 | **已修复** | spec 084:30-33/65-66/88/117 已全改 `ProviderError::Upstream { status: 0 }` |
| PR-10 | `warmup_status`/`WarmupStatus` 零消费者 | **已修复** | `debug.rs:113-126` `warmup_report` 消费 `WarmupStatus`；`anthropic/mod.rs:878-885` 为生产调用点（`stream_chat` 内）；测试 `anthropic/tests.rs:869` |

**旧 finding 仍存在：0 条。**

## 2. 本轮新发现

### PN-1（P3）DeepSeek 适配器缺 parts 投影，`content_parts` 可漏入其请求体

`deepseek/mod.rs:197-203` 直接 `json!({ "messages": request.messages, ... })`，不投影、不剥离内部字段；OpenAI 兄弟面有 `project_messages`（`openai/mod.rs:533-551`，显式 `object.remove("content_parts")` 并把图片转 `image_url`）。spec 181:73-76 把「parts 面 ChatMessage 对 deepseek 请求体零可达」当作既定事实，但该保证只在**入图时**由 core 的能力位门 `submit_prompt_with_images`（`shadow-core/src/agent/events.rs:521`）兑现；`reconstruct_messages`（`shadow-cli/src/run.rs:808-818`）从会话重建图片 parts 时**不再过能力位**，`restore_messages`（`shadow-core/src/agent/events.rs:428`）也不门控。于是两条可达路径：(a) 图片会话（anthropic/openai 建）在配置切到 deepseek 后续跑；(b) CLI 的 `provider.<name>.accept_images` 布尔覆盖（`run.rs:187-205`，无能力位交叉校验）被设为 true。此时 deepseek 请求体携带 `content_parts`（含 `type:"image"` 与 base64），上游 400。`deepseek/mod.rs:1130-1149` 的测试注释声称「ANY session shape」，但夹具只有纯文本，覆盖不到。

**建议修法**：让 DeepSeek 也走一处消息投影（剥离 `content_parts`；遇图片按 Text-only 语义降级或显式 `InvalidRequest`），或在 core 恢复/装配面按能力位过滤 parts；二者取其一即可让 181 的「零可达」变成结构性事实，同时把该测试夹具补一条 parts 负例。

### PN-2（P3）截断语义测试空转，与 100/116 定案相反

`anthropic/tests.rs:691-726` 手工复刻 `warm_up` 的 body 后写死 `messages.truncate(1)`，注释仍称「system blocks + the FIRST user message」「keeps exactly the first user turn」；而生产 `warm_up` 已改用 `warmup_message_prefix`（`anthropic/mod.rs:755-758`，保留到**最后一个** user），spec 100/116 明确「最后一 user 消息保留是 100 定案」。夹具 `system_and_two_turns()`（`tests.rs:60-66`）映射后只有 `[user, assistant]`，首 user 恰是末 user，故 `truncate(1)` 与生产结果巧合一致——该断言无法区分两种策略，会漏掉截断策略回归。spec 090 的 Rule `warmup-prefix-shape`（`specs/shadow-090:137-144`，绑定本测试）同样仍写「恰含 1 条消息（首条 user）」，90 未随 100/116 修订。

**建议修法**：把该测试夹具改成多 user 轮次（如 `[user, assistant, user]`），断言消息数为「到最后一个 user」而非 1；同步修订 090 的场景措辞（或标注由 100/116 取代），使其与生产 helper 和 116 的禁止项一致。

### PN-3（P4）`test_warmup_comment_matches_behavior` 文案仍指退役行为

`anthropic/tests.rs:905-918` 仅断言生产注释不含 `carries no user-turn messages`，失败文案仍写「must match the truncate(1) behavior」——该表述本身已被 100/116 退役。断言可用但守卫语义/stale 文案会误导。建议改为断言注释描述「last user」保留语义。

### PN-4（P3）三个声明未用的依赖

`Cargo.toml:24-26`（`uuid`/`chrono`/`regex`）在 `src/**` 中零引用（`grep -rIn "Uuid|chrono|Regex|Utc|DateTime"` 零命中），疑似删除 `deepseek::model_catalog`（PR-3）后的残留。它们不产生编译警告，故门禁全绿也难以发现；后果是编译时长、依赖图与供应链面被无谓放大。建议直接从 `Cargo.toml` 删除（或引入 `cargo-machete`/`cargo-udeps` 类门禁防回归）。

### PN-5（P4）`--debug` 请求 trace 整包序列化，含图片 base64

`debug.rs:75-79` 的 `request_report` 对整份 `ChatRequest` 做 `serde_json::to_value` 后 `strip_sensitive_leaves`，而 `strip_sensitive_leaves` 只按凭证键名剥离（`shadow-protocol` `SENSITIVE_KEYS`），不识别 `ContentPart::Image.data`（`provider.rs:36-49`）。开启 `--debug` 时 live trace 会带整张图的 base64，与 spec 181 的审计投影口径（图片仅 `{media_type, byte_len}`）不一致，且显著放大 trace。建议在 `request_report` 里把 parts 面的 Image 归一为摘要（可直接复用 `ChatMessage::content_text()` 的 `[image …]` 形态）。

### PN-6（P4）`error` 键存在即判错（`null` 误报）

`chat_completions_sse.rs:272` 与 `anthropic/sse.rs:250` 用「键存在」判定上游错误；若上游发 `{"error":null}`，会被报成 `Upstream { status: 200, message: "null" }`。可达性极低，但语义上应判非 null。建议加 `!value["error"].is_null()` 条件（或在归一化时忽略空值）。

### PN-7（P4）OpenAI 重试预算不可配

`openai/mod.rs:182` 为 `const OPENAI_MAX_RETRIES: u32 = 3`，而 deepseek/anthropic 均有 `config.max_retries`（`deepseek/mod.rs:36`、`anthropic/mod.rs:83`）。spec 080 只钉「与 deepseek 同常数」，未要求可配；但 `[provider.openai]` 无法覆盖重试数是三面唯一不对称的可靠性旋钮，属易用性缺口。建议补 `max_retries` 配置或显式在文档声明「OpenAI 固定 3 次」。

### PN-8（P4）投影序列化失败静默产出空对象

`openai/mod.rs:548` `serde_json::to_value(message).unwrap_or_else(|_| json!({}))`：序列化失败时该消息被替换成 `{}` 静默丢弃。`ChatMessage` 的 `Serialize` 实际不会失败（可达性≈0），但「静默丢消息」是应避免的失败形态。建议改为 `expect("ChatMessage serializes")`（同 crate 对 `reqwest client builds` 的既有理由型写法）或显式上浮。

## 3. 性能优化建议

1. **重试时重建请求体（P3 级收益，改动小）**：`deepseek/mod.rs:234` 与 `openai/mod.rs:381` 都在 `attempt_once` 内 `build_body`，每次重试重新序列化整份 messages；anthropic 则在循环外构建一次（`anthropic/mod.rs:902` 传 `&Value`）。建议三面统一为「循环外 build 一次、`attempt_once` 收 `&Value`」，大历史下每次重试省一次 O(messages) 序列化。
2. **`cache_key` 每次重建**：`openai/mod.rs:515-522` 每次 `build_body` 都 `format!` + `char_indices`；model 在 provider 生命周期内固定，可在构造时缓存。
3. **debug trace 的重复序列化**：sink 挂接时，`request_report`（`debug.rs:75`）再序列化一遍刚 build 出的 body；可改为传入已构建 body 的引用。
4. **SSE 每事件一次中间分配**：`sse_frame.rs:read_event` 用 `buffer.drain(..=pos).collect::<Vec<u8>>()` 复制事件再解析；小事件下无碍，超大流可考虑在原 buffer 切片上解析后统一 drain。
5. **OpenAI 图片 trace**：见 PN-5，图片摘要化同时消除 trace 体积尖峰。

## 4. 易用性优化建议

1. **Full profile 缺凭据文案不含变量名**：deferred 到首轮后错误是 `authentication failed: no API key configured`（`deepseek/mod.rs:239`、`openai/mod.rs:369`、`anthropic/mod.rs:645`）。建议携带 `provider_env_var(name)`（如 `DEEPSEEK_API_KEY`），与 Minimal profile 的启动期文案（`run.rs:362-368`）对齐。
2. **显式 `credential = "file"` 路径不存在时静默降级**：`run.rs:334-342` 对 `NotFound` 返回 `Ok(None)`，问题被推到首轮 auth error；建议对「显式配置的来源」在启动期报错（与 048「分类启动错误」一致）。
3. **`[provider.openai] max_retries` 缺失**：见 PN-7。
4. **idle/超时错误无窗口信息**：idle 消息被 095 冻结为常量（正确，core 精确匹配），但用户看不到「多久没数据」；如需诊断，应把窗口经 `retry_backoff`/`StreamRetried`（216 core 面）携带，而非改错误串。
5. **`accept_images` 覆盖无文档且无能力位交叉校验**（`run.rs:187-205`）：与 PN-1 联动。建议要么按能力位校验（Text-only family 拒绝开启），要么在 spec 中立项说明。

## 5. 稳定性优化建议

1. **无总时长期限**：`read_timeout = request_timeout + idle`（三面 client builder）是「逐次读」上限，滴字节对端（<idle 间隔持续发字节）可同时避开 idle 与 read 超时，理论上可长时间挂住回合。这是 045/216 明示取舍（不打断流动流），但建议把「用户取消 / whole-turn 上限」作为唯一的兜底并显式记录。
2. **一次性 `shadow run` 也跑预热**：`warm_up_supported()=true`（`anthropic/mod.rs:808`）使每次进程首请求都多一次 `max_tokens:0` 往返；单回合 CLI 场景纯增延迟。可按「将会话续用」的装配信息跳过一次性调用（需 spec 支持）。
3. **三适配器重试环同型复制（~60 行 ×3）**：deepseek/openai/anthropic 的 `stream_chat` 重试骨架近乎逐字重复（差异只在 `provider =` 标签与结果构造）。结构守卫已保住语义对称，但漂移风险仍在；建议抽一层共享的「breaker 门 + 有界重试 + Retry-After 消费」泛型 helper。
4. **熔断器为进程内状态**：重启清零属预期；冷却结束后的首次失败不立即重开（`backoff.rs:record_failure` 先重置 streak）已验证，无需改动。仅提示多进程/多实例下无共享熔断语义（当前架构单活跃 provider，非缺陷）。

## 6. 通过的检查项

- **红线（禁 Responses API）**：`lib.rs:150-163` 运行时拼装 needle 递归扫 `src/`，唯一实现；`openai/mod.rs:745` 复用；三适配器端点分别 `/chat/completions`、`/chat/completions`、`/v1/messages`。
- **红线（禁 Ollama/llama.cpp、禁厂商分支）**：core 只读 `ProviderCapability`（`capability.rs`）；适配器无本地模型路径；`InputModality` 单源门控（`capability.rs:120-150`）。
- **缓存前缀稳定**：`ChatMessage`/`ChatRequest` 加法字段全 `skip_serializing_if`（`provider.rs:82-105`、`:154-180`）；OpenAI 剥离内部 `content_parts`（`openai/mod.rs:548-550`）；anthropic 纯文本字节不变测试在（`anthropic/tests.rs` `test_anthropic_plain_text_session_bytes_unchanged`）；`FlagState` 未在本 crate。
- **上游基线**：`shadow-contract/src/upstream.rs:38-63` 三 provider 的 pinned/owner 与适配器端点、owner 路径逐一对应。
- **代码纪律（静态）**：生产段零 `unwrap()`/`todo!()`/`unimplemented!()`/`panic!`/`unsafe`；仅 3 处 `expect("reqwest client builds")`（三面 client builder）+ 1 处 item 级 `#[expect(clippy::struct_excessive_bools, reason=...)]`（`chat_completions_sse.rs:149`）；无 file 级 `#![allow]/#![expect]`；`to_string` 无 `unwrap` 滥用。**未跑 clippy**，零警告结论待门禁核实。
- **可靠性单源**：`is_retryable`/`is_permanent_client_error`/`ExponentialBackoff`/`CircuitBreaker`/`parse_retry_after` 唯一定义于 `backoff.rs`（守卫 `test_breaker_predicate_single_source`、`test_is_retryable_single_source`）；429/503→`RateLimited`、401→`Auth`、其余 4xx→`Upstream`（永久、不熔断）、5xx 计数熔断；`max_retries`=重试数（0 仍派发一次）有 `test_max_retries_*` 三面钉死；`Retry-After` 120s 封顶（`backoff.rs:82-94`）。
- **idle 家族**：`with_idle_timeout`/`STREAM_IDLE_MESSAGE` 单源（`lib.rs:33-102`），错误 `Upstream { status: 0 }`，读超时后备恒 `request_timeout + stream_idle_timeout`，结构守卫扫内容派生的适配器集（`lib.rs:364-400`）。
- **凭据纪律**：`Secret` Debug/Display 固定 `Secret(redacted)`（`credential.rs:37-56`）；`CredentialResolver` 手写 Debug 不含密钥；空白 env/`api_key` 视为未配置回退；坏 auth 文件显式上浮；`set` 对 env/file 返回 `Unsupported`。
- **181 wire 纪律（除 PN-1）**：OpenAI 工具消息图片拆分为后续 user `image_url`（`openai/mod.rs:533+`）；anthropic 图片 tool_result 不产生空 text 块、parts user 并入合并 run；`content_parts` 不外漏的断言在。

## 7. 建议优先级

1. **PN-1**：让 DeepSeek 也做消息投影（或在 core 恢复面按能力位过滤）——这是 181「零可达」从「靠入口门」升级为「结构性事实」的最小闭环，同时补 parts 负例测试。
2. **PN-4**：删除 `uuid`/`chrono`/`regex` 三个未用依赖——零风险、立竿见影。
3. **PN-2 + PN-3 + spec 090**：改多 user 夹具、纠正截断语义注释与 090 场景措辞，使测试不再空转。
4. **PN-7 + 易用性 1/2**：OpenAI 重试可配、缺凭据/显式 file 来源的启动期报错，提升配置体验。
5. **PN-5**：debug trace 图片摘要化，对齐 181 审计投影口径。
6. **性能 1/2/3**：重试不再重建 body、缓存 `cache_key`、trace 复用已建 body。
7. **稳定性 2/3**：一次性会话跳过预热、抽共享重试 helper（可选，属结构优化）。
8. **PN-6/PN-8**：`error:null` 判错与投影静默丢消息两处小收口。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：OAuth 订阅类 provider（token 刷新 + keyring 落点）、Lua `registerProvider` 自定义 provider、corporate proxy / API gateway 三项 roadmap 能力全仓零实现；keyring 凭据腿已按 PR-1 退役（装配层显式报错）但配置/安全键/本地样例仍有 keyring 残留声明；三适配器能力模型结构对称，唯 OpenAI `fast`/`thinking` 与 Anthropic `thinking` 无生产接线（仅 builder/测试可达），使 Anthropic 的 `[effort]` 在生产为空转——归为「部分实现 + 文档未回改」。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `doc/prd.md:625`；`doc/prd-non-v1-inventory.md:27`（9a） | OAuth 订阅类 provider：Claude Pro/Max、ChatGPT、GitHub Copilot、xAI、OpenRouter；token 自动刷新；凭据入 keyring | 全仓零实现：`grep -ri oauth crates/` 无命中；无 `/login` `/logout` 命令；无异构 token 刷新 | 未实现 | `crates/`（grep 无）；`doc/prd-non-v1-inventory.md:27`；`doc/prd.md:625` |
| `doc/prd.md:624`；spec 004 已定决策；`doc/hld.md` §1.3 | keyring 作为 API-key 凭据来源（原第三来源） | 已退役：解析链固定 env → auth 文件；配置 `keyring` 来源在装配层显式报错；crate 无 `keyring` feature | 一致（退役） | `crates/shadow-provider/src/credential.rs:3-6`；`crates/shadow-cli/src/run.rs:342-356`；`crates/shadow-provider/Cargo.toml`（无 keyring feature） |
| `doc/prd.md:624`/`doc/prd.md:845`（2026-09-25 修订） | keyring 退役应在配置面/文档面收敛 | 残留：`shadow-config` 仍声明 `CredentialSource::Keyring`；execpolicy 仍把 `provider.*.keyring` 列为安全键；本地 `shadow.toml:64` 仍写「另有 keyring（系统钥匙串），默认构建不带此功能」 | 文档/配置未回改（残留） | `crates/shadow-config/src/lib.rs:107-108,322-323`；`crates/shadow-execpolicy/src/security.rs:142,223,228`；`shadow.toml:64` |
| `doc/prd.md:626`；inventory 9b:28 | Lua `registerProvider` 自定义 provider（代理路由/自托管端点/OAuth-SSO/自定义流式 API） | 全仓零实现：`shadow-lua` 无 `register_provider`，仅 PRD/盘点文档提及 | 未实现 | `crates/shadow-lua/src/`（grep 无）；`doc/prd-non-v1-inventory.md:28` |
| `doc/prd.md:628`；inventory 9c:29 | corporate proxy / API gateway 配置（对齐 codex network proxy spec） | 零实现：无 proxy 配置键；provider 层仅一处 jdoc 以「proxy hang」描述 idle 语义；每 provider `base_url` 是自建端点替代而非代理 | 未实现 | `crates/shadow-provider/src/lib.rs:69`；`crates/shadow-config/src/lib.rs`（无 proxy 键） |
| `doc/prd.md:508`（§6.10）；inventory 12:30 | 全 provider Thinking 对齐（v1 仅 DeepSeek，M2+ 全体） | 适配器层三家均实现推理参数（DeepSeek `reasoning_effort`；OpenAI `reasoning_effort`/`reasoning.fast`/`thinking`；Anthropic thinking budget 阶梯）；但 OpenAI `fast`/`thinking` 与 Anthropic `thinking` 仅 builder+测试可达，无配置键/命令/装配写入点，生产不可达；Anthropic `thinking` 默认 false 且 effort 只在 thinking 内上 wire，`[effort]` 对 Anthropic 生产无效果 | 部分实现 + 文档未回改 | `crates/shadow-provider/src/openai/mod.rs:116-120,161,168,323,326`；`crates/shadow-provider/src/anthropic/mod.rs:91,110,616-624`；`crates/shadow-provider/src/deepseek/mod.rs:220`；`crates/shadow-cli/src/run.rs:232,258,281`（唯一装配写入 `effort`） |
| spec 004 已定决策；`doc/prd.md:532-556`（§7.2 能力表） | 核心只依赖能力模型，三适配器填同一 `ProviderCapability` | 对称：`capability.rs` 定义全字段（含 136/144/181 扩展），DeepSeek/OpenAI 在同文件填充，Anthropic 在本适配器填充，字段齐备 | 一致 | `crates/shadow-provider/src/capability.rs:79-186`；`crates/shadow-provider/src/anthropic/mod.rs:995-1030` |
| spec 004 修订 PR-3；`doc/hld.md:144` | 模型目录 `[model] catalog_url` 离线缓存随 PR-3 退役，文档回改 | HLD/004/021 已回改；本地 `shadow.toml` 仍保留 `[model]` 段与 `# catalog_url` 注释（gitignore 私有文件） | 文档未回改（本地残留） | `doc/hld.md:144`；`shadow.toml:112-115` |
| `doc/hld.md` §7.8（上限 3 次） | 三适配器可靠性旋钮对齐 | OpenAI 重试为私有常量不可配，deepseek/anthropic 可配 `max_retries`；HLD 定案同为 3 次，故非违约，属对称性/易用性小缺口（同报告 PN-7） | 部分实现（对称性） | `crates/shadow-provider/src/openai/mod.rs:182`；`crates/shadow-provider/src/deepseek/mod.rs:36`；`crates/shadow-provider/src/anthropic/mod.rs:83` |

**明确 deferred / excluded（非差距）**

| 项 | 设计出处 | 性质 |
| --- | --- | --- |
| OAuth 订阅类 provider（含 token 刷新 + keyring 落点） | `doc/prd.md:625`；inventory 9a:27 | roadmap，明确非 v1 |
| Lua 自定义 provider 扩展（`registerProvider`） | `doc/prd.md:626`；inventory 9b:28 | roadmap |
| 网络代理（corporate proxy / API gateway） | `doc/prd.md:628`；inventory 9c:29 | roadmap（M2+） |
| OpenAI Responses API（`/v1/responses`） | `doc/prd.md:57`（§1.3） | 当前排除（唯一留重议口） |
| 本地模型（Ollama / llama.cpp） | `doc/prd.md:56`（§1.3） | 硬排除 |
| 向量 / embedding / 语义检索 | `doc/prd.md:53`（§1.3） | 硬排除 |
| keyring 作为 API-key 第三来源 | `doc/prd.md:624` 修订 | 已退役（设计内变动，非差距） |
