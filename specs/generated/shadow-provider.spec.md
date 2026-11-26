spec: capability
name: "shadow-provider"
tags: [capability]
satisfies: [REQ-SHADOW-007, REQ-SHADOW-021, REQ-SHADOW-025, REQ-SHADOW-050-PROVIDER]
---

## 意图

模型 provider 适配层（合约 080/084/091/093/095/100/108/135/136/138/144/150/181/198/216）。

这个 crate 保证的是**三家厂商的差异被收敛成一份 uniform 行为**，而收敛的方式不是抽象掉差异，
而是把差异写成**能力位**：

- **能力位而非厂商名。** `capability.rs` 声明每家的上下文/输出上限、缓存控制方式
  （`automatic` DeepSeek/Anthropic vs `explicit` OpenAI）、最小可缓存 token、是否要回放思考链。
  core 只看这些字段决定 cache-control 标记与 usage 读取方式——**任何 `if vendor == "..."` 都是缺陷**，
  它会在下一家适配器上变成没人发现的错误默认。
- **可靠性是共享的，不是每家的。** 退避阶梯（500ms 起、[0.8,1.2] 抖动、30s 封顶）、熔断器
  （5 次开、半开探针、成功清零）、"永久客户端错误"谓词（认证/非法请求/4xx 上游/两类 typed 超长）
  都只有一份实现；重试语义是「1 次初始 + N 次重试」，耗尽时上浮**最后一次真实错误**而不是合成兜底。
  流空闲超时由共享包装器统一施加，且读体背压推导为 `request_timeout + 空闲窗`。
- **请求体构造必须同时满足官方 schema 与缓存前缀。** 消息交替性（并行工具结果落同一条 user 消息）、
  OpenAI 的图像工具结果拆分必须落在**整个 tool 块之后**（2026-10-31 事故：插在 tool 消息之间会切断
  tool 块，上游 400 并毒化后续每个回合）、anthropic 不得合成空文本块、缓存断点只标文本块、
  `skip_cache_write` 一个消息级断点都不放。
- **凭据与诊断不泄漏。** 凭据链只有环境与 auth 文件（OS keyring 腿已退役），`Secret` 的 Debug 脱敏；
  诊断追踪在没有 sink 时**根本不构建**（否则白白序列化整个请求），且图像字节与凭据形状字段被整体剥除。

P0 红线：OpenAI 只走 `/chat/completions`，禁 Responses API（PRD §1.3）。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-provider/**：：；`provider.rs`（trait）、`capability.rs`（能力表）、`effort.rs`、`error.rs`、`credential.rs`；`deepseek/`（`mod.rs` + `sse.rs`）、`openai/`（`mod.rs` + `sse.rs`）、`anthropic/`（`mod.rs` +；`chat_completions_sse.rs`（共享 chat-completions 解析器）、`sse_frame.rs`（帧解码）；`backoff.rs`（退避 / 熔断 / 永久错误谓词）、`reliability.rs`（重试与熔断接线）；`reduce.rs`（PTL / RequestTooLarge 归约）、`debug.rs`（诊断上报）；`proxy.rs`（reqwest 代理投影面）、`lib.rs`、`tests.rs`、`tests/proxy_wiring.rs`

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁使用 OpenAI Responses API（只允许 `/chat/completions`，PRD §1.3）；禁 Ollama / llama.cpp 本地模型
- 禁按厂商名分支决策（必须读 `capability.rs` 的能力位——`if vendor == ...` 会在下一家适配器上变成 没人发现的错误默认）
- 禁让任何适配器私藏「永久客户端错误」判定副本（单源在 `backoff.rs`）
- 禁让熔断器/退避/流空闲超时各写一份（共享实现，读体背压推导为 `request_timeout + 空闲窗`）
- 禁在重试耗尽时上浮合成兜底错误（必须返回最后一次真实错误）
- 禁让 200 之后读体失败不计入熔断（它是失败），也禁让干净读体不算成功
- 禁让认证类永久错误开熔断或消耗重试预算
- 禁把 `max_retries=0` 读成「不发请求」（仍要发一次并上浮真实错误）
- 禁让 OpenAI 的图像工具结果拆分插在 tool 消息之间（必须落在整个 tool 块结束后——2026-10-31 事故 会切断 tool 块并毒化后续每个回合）
- 禁让 anthropic 合成 `text:""` 空文本块（Messages API 拒绝）；禁让并行工具结果分到多条消息
- 禁让缓存断点标到 tool_result 消息或思考块（只标文本块）；禁让 `skip_cache_write` 放消息级断点
- 禁让 API key 出现在错误信息、日志、会话事件或诊断追踪里（redaction 清单单源在 `shadow-protocol`）
- 禁在没有 sink 时构建诊断追踪（必须惰性）；禁让追踪携带图像 base64 或凭据形状字段
- 禁让 https 路径自建根证书库或 TLS 信任面（单源在 `shadow-protocol::http`）；禁第四份手写 HTTP 客户端
- 禁让上游 API 基线漂移不同步 `shadow-contract/src/upstream.rs`
- 禁把超过能力表上限的 `max_tokens` 静默截断（必须显式透传或按表解析）

## 完成条件

### Rule: deepseek-stream — DeepSeek 流式

场景: 流式请求成功（critical）
  标签: critical
  测试:
    过滤: test_deepseek_streaming_request
    层级: 集成
  假设 DeepSeek API key 已配置且模型为 `deepseek-v4-flash`
  当 发起流式请求
  那么 返回流式文本块且 usage 含 `prompt_cache_hit_tokens` 与 `prompt_cache_miss_tokens`

### Rule: provider-reliability — 可靠性

场景: 429 退避重试成功 等 6 项见证
  测试:
    过滤: test_429_exponential_backoff
    过滤: test_401_auth_failure
    过滤: test_credential_resolution_order
    过滤: test_credential_not_in_logs
    过滤: test_no_responses_api
    过滤: test_prompt_too_long_typed_error
    层级: 单元
  假设 429 退避重试成功：provider 先返回 `429` 错误再返回 200；401 认证失败：API key 无效；凭据解析顺序：环境变量与 auth 文件均配置了 API key；凭据不落日志：已配置 API key；非 Responses API：shadow-provider 代码；prompt-too-long 类型化归约：上游返回 prompt-too-long 类 400（三家适配器各形态）
  当 429 退避重试成功：发起请求；401 认证失败：发起请求；凭据解析顺序：解析凭据；凭据不落日志：检查会话事件流与日志；非 Responses API：检索 `/v1/responses` 端点；prompt-too-long 类型化归约：错误归约
  那么 以下各条同时成立：
    - 429 退避重试成功：自动重试且最终成功，重试间隔含退避
    - 401 认证失败：返回认证错误且不重试
    - 凭据解析顺序：环境变量优先于 auth 文件（[004 修订 2026-09-25 评审 PR-1] keyring 腿已退役）
    - 凭据不落日志：不存在 key 明文
    - 非 Responses API：不存在对应实现
    - prompt-too-long 类型化归约：产出 `PromptTooLong { used, limit }` 类型且非该类 400 仍归约 `Upstream`

场景: prompt-too-long 不计熔断 等 2 项见证
  测试:
    过滤: test_backoff_is_permanent_client_error_verdicts
    过滤: test_truncated_body_ending_at_anchor_does_not_panic
    层级: 单元
  假设 prompt-too-long 不计熔断：上游返回 prompt-too-long 类 400；截断 PTL 正文归约不 panic：错误正文恰终于识别锚串（截断或代理化）
  当 prompt-too-long 不计熔断：判定永久客户端错误；截断 PTL 正文归约不 panic：错误归约
  那么 以下各条同时成立：
    - prompt-too-long 不计熔断：`PromptTooLong` 判为永久错误不计熔断（与其 400 祖先同判）
    - 截断 PTL 正文归约不 panic：产出无数字 `PromptTooLong`（走回退路径）且过程零 panic

### Rule: openai-chat — Chat Completions

场景: 流式请求成功 等 3 项见证
  标签: critical
  测试:
    过滤: test_openai_chat_completions_stream
    过滤: test_openai_no_responses_api
    过滤: test_openai_compat_api_key_auth
    层级: 集成
  假设 流式请求成功：OpenAI 兼容 API key 已配置；非 Responses API：shadow-provider 代码；OpenAI 兼容 API-key 认证：OpenAI 兼容 API key 已配置
  当 流式请求成功：经 `/chat/completions` 发起流式请求；非 Responses API：检索 `/v1/responses` 端点；OpenAI 兼容 API-key 认证：认证并发起请求
  那么 以下各条同时成立：
    - 流式请求成功：返回流式文本块且退出码为 0
    - 非 Responses API：不存在对应实现
    - OpenAI 兼容 API-key 认证：返回 200 且凭据解析顺序为环境变量优先于 auth 文件

### Rule: openai-cache — 缓存

场景: prompt_cache_key 路由 等 6 项见证
  测试:
    过滤: test_prompt_cache_key_routing
    过滤: test_openai_rejected_param_strips_retries_and_sticks
    过滤: test_openai_stripped_param_capability_is_model_scoped
    过滤: test_openai_double_rejection_converges_without_loop
    过滤: test_openai_unnamed_400_stays_upstream_error
    过滤: test_usage_metric_mapping
    层级: 单元
  假设 prompt_cache_key 路由：宽容端点（未拒绝过注入参数）；严格端点参数拒绝自适应剥离：端点以 400 拒绝且错误体点名注入的可选参数；参数能力按端点与模型二元组隔离：模型 A 在某端点被点名拒绝；非点名 400 不触发剥离：400 错误体未点名任何注入参数；usage 度量映射：provider 返回 usage
  当 prompt_cache_key 路由：发起请求；严格端点参数拒绝自适应剥离：适配器识别点名；参数能力按端点与模型二元组隔离：同端点的模型 B 发起请求；双参数连续拒绝有界收敛：两个可选参数先后被点名拒绝；非点名 400 不触发剥离：适配器处理；usage 度量映射：解析
  那么 以下各条同时成立：
    - prompt_cache_key 路由：请求携带 `prompt_cache_key`（clamp 到 64 字符）与 `prompt_cache_retention: "24h"`，且前缀为精确全自动缓存（最小可缓存 `1024` tok）
    - 严格端点参数拒绝自适应剥离：记录（端点，模型）能力并上抛类型化信号；重试请求不含被拒参数且保留其余参数
    - 参数能力按端点与模型二元组隔离：模型 B 仍携带全部注入参数（能力不跨模型连坐）
    - 双参数连续拒绝有界收敛：每次发现剥离一个参数，至多两次修正后请求为裸形且成功（循环受参数数约束）
    - 非点名 400 不触发剥离：按普通上游错误上浮，绝不盲剥参数重试
    - usage 度量映射：命中 token 取自 `usage.prompt_tokens_details.cached_tokens`

场景: 能力模型填充
  测试:
    过滤: test_openai_capability_model
    层级: 单元
  假设 OpenAI 能力对象挂载到 core
  当 主循环读取能力
  那么 `controlMethod`=automatic 且 `warmUpSupported`=false

### Rule: inference-control — 推理控制

场景: Effort 档位映射 等 4 项见证
  测试:
    过滤: test_effort_level_mapping
    过滤: test_fast_mode_latch
    过滤: test_thinking_latch
    过滤: test_invalid_effort_rejected
    层级: 单元
  假设 Effort 档位映射：配置 Effort 为 `high`；fast 模式门闩纪律：会话内切换 `fast` mode；thinking 门闩纪律：会话内切换 `thinking` 配置；无效 Effort 档位拒绝：配置一个未定义的 Effort 档位
  当 Effort 档位映射：发起请求；fast 模式门闩纪律：检查请求字节；thinking 门闩纪律：检查请求字节；无效 Effort 档位拒绝：解析
  那么 以下各条同时成立：
    - Effort 档位映射：provider 请求携带对应推理参数且 CLI 优先于配置；OpenAI 面同样受钳制（effort=High 与 Max 的 wire 值均为 `high`，Max 被钳到 High））
    - fast 模式门闩纪律：变更遵循门闩纪律且破缓存归因可诊断
    - thinking 门闩纪律：变更遵循门闩纪律且破缓存归因可诊断
    - 无效 Effort 档位拒绝：返回无效配置错误

### Rule: breakpoint-layout — 断点布局

场景: 静态核心断点 等 3 项见证
  标签: critical
  测试:
    过滤: test_static_core_cache_control
    过滤: test_normal_request_marker_last
    过滤: test_skip_cache_write_no_message_marker
    层级: 单元
  假设 静态核心断点：Anthropic 适配器挂载；marker 落点正确：一轮请求；skipCacheWrite 不放消息级 marker：启用 `skipCacheWrite`
  当 静态核心断点：构建请求；marker 落点正确：放置消息级 marker；skipCacheWrite 不放消息级 marker：构造请求
  那么 以下各条同时成立：
    - 静态核心断点：system 静态核心带 `cache_control` 且身份头不缓存（最小可缓存 `1024` tok）
    - marker 落点正确：恰一个 marker 落最后一条消息末块且不落 thinking 块；028 的断点布局基线零回归（090 修订 2026-09-11 随 190 两个旧测试名更名：`test_message_marker_placement`→`test_normal_request_marker_last`、`test_skip_cache_write_marker_move`→`test_skip_cache_write_no_message_marker`，`test_plan_reflects_skip_cache_write_marker_shift` 折入后者删除））
    - skipCacheWrite 不放消息级 marker：messages 数组所有块均无 `cache_control` 且布局至多声明静态核心与工具两断点

### Rule: warmup — 预热

场景: 预热配置一致
  测试:
    过滤: test_warmup_config_consistency
    层级: 单元
  假设 预热请求已发出
  当 后续正常请求
  那么 thinking / effort 配置与预热一致且 `latch` 未翻转

### Rule: reliability — 可靠性

场景: usage 度量映射 等 5 项见证
  测试:
    过滤: test_anthropic_usage_mapping
    过滤: test_anthropic_capability_model
    过滤: test_warmup_failure_fallback
    过滤: test_warmup_failure_reports_diagnostic
    过滤: test_breakpoint_over_limit
    层级: 单元
  假设 usage 度量映射：provider 返回 usage；能力模型填充：Anthropic 能力对象挂载到 core；预热失败回退：预热请求失败；生产路径预热失败产出诊断信号：生产 `stream_chat` 路径上预热请求被真实端点拒绝且已挂接 debug sink；断点超限降级：断点数量超过 4
  当 usage 度量映射：解析；能力模型填充：主循环读取能力；预热失败回退：处理；生产路径预热失败产出诊断信号：后续正常请求照常发出并完成；断点超限降级：构建请求
  那么 以下各条同时成立：
    - usage 度量映射：命中 token 取自 `cache_read_input_tokens` 且创建取自 `cache_creation_input_tokens`
    - 能力模型填充：`controlMethod`=explicit 且 `warmUpSupported`=true
    - 预热失败回退：回退到无预热请求且失败经诊断面可见（[028 修订 2026-09-25 评审 PR-2] `provider_warmup` 调试报告 + tracing 警告；原「错误进入事件流」在 Provider trait 单 `Result` 出口下不可能 成立，文本归真），回合继续；无合法前缀的零派发降级（无 user 消息可收尾）同走该诊断面 （[028 修订 2026-09-25 复审 F-1]：降级为携带原因的 `InvalidRequest` Err，状态仍 `Failed`，PR-2「不静默」在该臂闭环）
    - 生产路径预热失败产出诊断信号：流正常返回且 sink 收到 `provider_warmup` 失败报告（状态经公共 `warmup_status()` 取， 非静默吞错）
    - 断点超限降级：降级到受限断点布局且不破坏前缀

### Rule: auth-file-missing-key — auth 文件缺失键报错

场景: auth 文件缺 api_key 报错 等 3 项见证
  标签: critical
  测试:
    过滤: test_auth_file_missing_key_errors
    过滤: test_auth_file_wrong_type_errors
    过滤: test_auth_file_absent_falls_back_env
    层级: 单元
  假设 auth 文件缺 api_key 报错：auth 文件存在且内容为 `foo = 1`；api_key 类型错误报错：auth 文件存在且内容为 `api_key = 123`；auth 文件不存在回退 env：auth 文件路径不存在且 env 变量已设置
  当 auth 文件缺 api_key 报错：调用 AuthFileStore::get；api_key 类型错误报错：调用 AuthFileStore::get；auth 文件不存在回退 env：调用 CredentialResolver::resolve
  那么 以下各条同时成立：
    - auth 文件缺 api_key 报错：返回 `AuthFileMissingKey` 错误且不返回 None
    - api_key 类型错误报错：返回 `AuthFile` 错误且不返回 None
    - auth 文件不存在回退 env：返回 env 中的 key

### Rule: sse-error-surfaced — SSE 异常帧可观测

场景: 帧解析失败产生错误 等 2 项见证
  标签: critical
  测试:
    过滤: test_openai_bad_frame_surfaces_error
    过滤: test_shared_parser_text_and_usage_deepseek
    层级: 单元
  假设 帧解析失败产生错误：流内注入非 JSON 的 data 帧；合法帧正常解析：data 帧为合法的 DeepSeek 聊天块
  当 帧解析失败产生错误：解析该帧；合法帧正常解析：解析该帧
  那么 以下各条同时成立：
    - 帧解析失败产生错误：返回 `BadFrame` 错误而非空结果
    - 合法帧正常解析：返回对应的文本或工具调用块

### Rule: streaming-never-aborted — 流式生成不被总超时切断

场景: 流动流超过 1 分钟不中止（critical）
  标签: critical
  测试:
    过滤: test_deepseek_flowing_stream_not_aborted_by_total_timeout
    层级: 集成
  假设 生成持续稳定输出超过 60 秒且每次 read 间隔 < 空闲阈值
  当 使用 `connect_timeout + read_timeout` 装配的 DeepSeek 客户端流式返回
  那么 流不被切断，整段输出完整返回

### Rule: max-tokens-forwarded — DeepSeek 转发输出上限

场景: DeepSeek 请求体含调用方 max_tokens（critical）
  标签: critical
  测试:
    过滤: test_deepseek_request_carries_max_tokens
    层级: 单元
  假设 ChatRequest.max_tokens = Some(512)
  当 构建 DeepSeek 请求体
  那么 请求体 JSON 含 `"max_tokens": 512`

### Rule: sse-parser-single-source — Chat-Completions SSE 解析单源且错误一致

场景: OpenAI 坏帧报 BadFrame 等 4 项见证
  标签: critical
  测试:
    过滤: test_non_stream_response_rejected
    过滤: test_sse_error_terminates_stream
    过滤: test_adapters_share_sse_parser
    过滤: test_tool_call_without_function_name_rejected
    过滤: test_anthropic_nameless_tool_block_is_bad_frame
    层级: 单元
  假设 OpenAI 坏帧报 BadFrame：流中出现非 JSON 数据帧；非流响应被拒绝：200 响应体无任何 `data:` 载荷；工具调用缺函数名被拒绝：一整条流的全部 tool_call 增量帧只带 `index` / `id` / `arguments`，从不带 `function.name`（OpenAI 形）或 `content_block_start` 的 `tool_use` 块从不带 `name`（Anthropic 形）
  当 OpenAI 坏帧报 BadFrame：parse 该帧；非流响应被拒绝：parse 该流；解析错误后流不再产出：解析器已产生一个错误；DeepSeek/OpenAI 共用同一解析实现：检查实现；工具调用缺函数名被拒绝：流结束冲刷累积的工具调用
  那么 以下各条同时成立：
    - OpenAI 坏帧报 BadFrame：返回 `BadFrame` 错误而非静默空结果
    - 非流响应被拒绝：返回明确错误（`BadFrame` 非流响应），不产生空成功
    - 解析错误后流不再产出：后续 poll 返回结束而非继续产出块
    - DeepSeek/OpenAI 共用同一解析实现：DeepSeek 与 OpenAI 解析路径来自同一函数（参数化 usage 映射），无重复副本 （[045 修订 2026-09-25 复审 F-14] 家族成员由内容派生：凡生产段含引号端点字面量 `"{}/chat/completions"` 的 `impl Provider for` 文件自动纳入并须有同级 sse.rs—— 第四适配器零登记受约束；引号字面量判定不含自由子串，文档注释提及不误扫非成员）
    - 工具调用缺函数名被拒绝：返回 `BadFrame` 而非产出一条 `tool_name` 为空的调用（2026-11-15 实测：opencode 网关的某上游后端在 126 次调用上从不发送 `function.name`，空名调用被工具层判 `unknown tool` 后原样写回下一轮请求，形成自我强化，直到会话结束；空名在协议上无法执行，必须作为坏帧上浮）

### Rule: circuit-breaker-resets — 熔断器 cooldown 重置

场景: 401 不触发容量熔断
  测试:
    过滤: test_auth_error_does_not_open_circuit
    层级: 单元
  当 连续发生 401 认证错误
  那么 熔断器不 open（或返回真实 Auth 错误而非 CircuitOpen）

### Rule: jitter-seed-variability — 重试抖动种子可变

场景: 不同种子实例抖动偏移不同
  测试:
    过滤: test_jitter_differs_across_instances
    层级: 单元
  假设 两个背压实例使用不同的注入种子
  当 以相同尝试计数计算 `jitter`
  那么 两实例的偏移值不同

### Rule: set-not-silent — 存储 set 不静默

场景: env/file 存储 set 返回明确错误
  测试:
    过滤: test_env_file_store_set_returns_explicit_error
    层级: 单元
  当 对 EnvCredential/AuthFileStore 调用 set
  那么 返回明确的不支持错误而非 `Ok(())`

### Rule: system-prompt-on-wire — 系统提示上到 wire

场景: 全部适配器序列化 system 字段（critical）
  标签: critical
  测试:
    过滤: test_all_adapters_serialize_system
    层级: 集成
  假设 ChatRequest 携带 system 提示且分别经 deepseek/openai/anthropic 适配器构建请求体
  当 各适配器序列化
  那么 三个请求体都包含系统提示（无任一适配器静默丢弃）

### Rule: anthropic-ping-noop — ping 不打断工具流

场景: 工具块中流时 ping 不 flush 累积器（critical）
  标签: critical
  测试:
    过滤: test_anthropic_ping_keeps_tool_accumulator
    层级: 单元
  假设 已收到 content_block_start(tool_use) 与部分 input_json_delta
  当 收到 `{"type":"ping"}` 事件
  那么 工具累积器保留，流继续，后续 delta 仍拼接到同一 tool_use

### Rule: anthropic-eof-flush — EOF 不丢工具调用

场景: EOF 中断 flush 遗留 tool_use（critical）
  标签: critical
  测试:
    过滤: test_anthropic_eof_flushes_pending_tool_use
    层级: 单元
  假设 content_block_delta 已收、content_block_stop 未收
  当 流 EOF（Ok(None)）
  那么 遗留 tool_use 被 emit 为工具调用（不静默丢失）

### Rule: anthropic-bad-frame — 非 JSON data 帧报错

场景: 非 JSON data 帧返回 BadFrame 等 2 项见证
  标签: critical
  测试:
    过滤: test_anthropic_bad_json_frame_errors
    过滤: test_parsers_bad_frame_behavior_consistent
    层级: 单元
  假设 一条截断非法的 `data:` 帧；共享 chat-completions 与 anthropic 两个解析器
  当 非 JSON data 帧返回 BadFrame：`data:` 帧内容为 `{"type":"content_block_delta",` （截断非法 JSON）；共享与 anthropic 解析器坏帧行为一致：共享 chat-completions 解析器与 anthropic 解析器各收到等价非 JSON `data:` 帧
  那么 以下各条同时成立：
    - 非 JSON data 帧返回 BadFrame：返回 `ProviderError::BadFrame`（不静默空成功）
    - 共享与 anthropic 解析器坏帧行为一致：两者都返回 `ProviderError::BadFrame`（无任一静默吞帧）

### Rule: usage-single-frame — Usage 单帧去重

场景: 双 usage 帧不双记 TurnUsage（critical）
  标签: critical
  测试:
    过滤: test_chat_completions_usage_dedup
    层级: 单元
  假设 流中收到两次带 usage 的帧（中流 cached_tokens + 最终 include_usage）
  当 parse_data 解析整流
  那么 至多 emit 一次 `Usage` chunk

### Rule: frame-cap-always — 帧缓冲上限始终生效

场景: 有终止符的超大事件被拒（critical）
  标签: critical
  测试:
    过滤: test_sse_terminated_huge_event_capped
    层级: 单元
  当 单次写入超 4 MiB 且含终止符的 data 负载
  那么 返回帧超限错误而非全缓冲

### Rule: missing-usage-surfaced — 缺 usage 帧上浮

场景: 能力声明需 usage 而流缺 usage → 报错（critical）
  标签: critical
  测试:
    过滤: test_missing_usage_error_surfaced
    过滤: test_missing_usage_is_a_transient_stream_error
    层级: 集成
  假设 能力声明需 usage 而流缺 usage → 报错：provider 能力声明需要 usage 且流结束未收到 usage 帧；缺 usage 属瞬态流错误：一次派发以 `ProviderError::MissingUsage` 终止
  当 能力声明需 usage 而流缺 usage → 报错：流解析结束；缺 usage 属瞬态流错误：`is_transient_stream_error` 判定该错误
  那么 以下各条同时成立：
    - 能力声明需 usage 而流缺 usage → 报错：返回 `ProviderError::MissingUsage`（非静默零诊断）
    - 缺 usage 属瞬态流错误：判定为瞬态，流级重试梯可重发同一请求（2026-11-15 实测：opencode 网关在 38 轮 / 60 次工具调用后以该错误终止一个 2270 秒的 finder 委派，重发本可成功；不判瞬态则整段工作丢失）。该归类**不**进入熔断计数——缺 usage 是网关的个别响应形状缺陷，不是上游不健康，计入熔断会让一次长委派打开整会话的熔断

### Rule: content-with-tool-calls — 同帧文本不丢

场景: 同 chunk 带 content 与 tool_calls 时文本保留（critical）
  标签: critical
  测试:
    过滤: test_delta_content_with_tool_calls_preserved
    层级: 单元
  当 单个 delta 同时含 `content` 与 `tool_calls`
  那么 文本被 emit 且工具调用也被 emit（两者都不丢）

### Rule: blank-credential-rejected — 空白凭据拒绝

场景: env 空白键回退下一来源 等 2 项见证
  标签: critical
  测试:
    过滤: test_env_whitespace_key_falls_through
    过滤: test_auth_file_blank_key_treated_absent
    层级: 单元
  假设 env 空白键回退下一来源：`DEEPSEEK_API_KEY="   "` 且 auth file 含有效 key；auth file 空 api_key 视为未配置：auth file 含 `api_key = ""`（或空白）
  当 env 空白键回退下一来源：`EnvCredential::get` 解析 env 值并回退 auth file；auth file 空 api_key 视为未配置：`AuthFileStore::get` 读取且无其他来源
  那么 以下各条同时成立：
    - env 空白键回退下一来源：env 空白被忽略，使用 auth file 的有效 key
    - auth file 空 api_key 视为未配置：返回未配置错误（非空 Bearer token 请求）

### Rule: permanent-4xx-no-breaker — 永久 4xx 不触发熔断

场景: 404 模型不存在不打开熔断 等 2 项见证
  标签: critical
  测试:
    过滤: test_404_does_not_trip_circuit_breaker
    过滤: test_5xx_still_trips_breaker
    层级: 集成
  假设 404 模型不存在不打开熔断：配置不存在的模型 id；5xx/429 仍计失败触发熔断：连续请求返回 500
  当 404 模型不存在不打开熔断：连续请求均返回 404；5xx/429 仍计失败触发熔断：达到阈值
  那么 以下各条同时成立：
    - 404 模型不存在不打开熔断：错误为 `Upstream{status:404}` 而非 `CircuitOpen`（真因不被掩盖）
    - 5xx/429 仍计失败触发熔断：熔断打开返回 `CircuitOpen`

### Rule: auth-file-error-surfaced — auth 文件错误上浮

场景: 坏 auth 文件显式报错（critical）
  标签: critical
  测试:
    过滤: test_from_auth_file_malformed_errors
    层级: 单元
  假设 auth 文件为坏 TOML 或 `api_key` 类型错误或缺失
  当 构建 provider（from_auth_file 路径）
  那么 返回配置错误（不静默降级为「无 API key 配置」）

### Rule: retries-count-semantics — 重试次数语义正确

场景: max_retries=1 执行一次重试 等 2 项见证
  标签: critical
  测试:
    过滤: test_max_retries_one_allows_one_retry
    过滤: test_default_max_retries_allows_three
    层级: 集成
  假设 max_retries=1 执行一次重试：`max_retries = 1`；默认 max_retries=3 允许 3 次重试：使用默认 max_retries
  当 max_retries=1 执行一次重试：首次请求 429 后重试；默认 max_retries=3 允许 3 次重试：请求持续 429
  那么 以下各条同时成立：
    - max_retries=1 执行一次重试：发生 1 次重试（总 attempts = 2）
    - 默认 max_retries=3 允许 3 次重试：在失败前发生 3 次重试

### Rule: base-url-normalized — 全部适配器 base_url 尾斜杠归一

场景: deepseek/openai/anthropic 三适配器尾斜杠均归一（critical）
  标签: critical
  测试:
    过滤: test_all_adapters_base_url_normalized
    层级: 单元
  假设 base_url 以 "/" 结尾的三份配置：`https://api.deepseek.com/v1/`、`https://api.openai.com/v1/`、`https://api.anthropic.com/v1/`
  当 分别构造 deepseek、openai、anthropic 适配器请求 URL
  那么 三个 URL 均无 `//`（分别为 `/v1/chat/completions`、`/v1/chat/completions`、`/v1/messages`）

### Rule: warm-up-wired — 预热能力真实接线

场景: 预热在生产路径被调用（critical）
  标签: critical
  测试:
    过滤: test_anthropic_warm_up_invoked_production
    层级: 集成
  假设 Anthropic 适配器 `warm_up_supported` 为 true
  当 首次会话请求前
  那么 `warm_up` 被调用（或能力位改为 false，二者择一，消除死路径）

### Rule: openai-reliability — 可靠性常数与 DeepSeek 对称

场景: 429 触发指数退避重试后成功 等 6 项见证
  标签: critical
  测试:
    过滤: test_openai_429_retries_with_backoff
    过滤: test_openai_circuit_breaker_opens_on_sustained_5xx
    过滤: test_openai_concurrent_transient_503_does_not_trip_breaker
    过滤: test_openai_auth_and_404_do_not_trip_circuit
    过滤: test_openai_effort_max_maps_to_high
    层级: 单元
  假设 429 触发指数退避重试后成功：mock 端点前两次回 429、第三次回 200 流；持续 5xx 打开熔断器：本地 stub HTTP 端点（进程内 TcpListener fixture）持续回 503；并发流的重试尝试不累计熔断：四路并发 stream_chat 共享同一适配器，端点前八次回 503、之后回 200 流；401 不重试不开闸、404 不开闸：mock 端点分别回 401 与 404
  当 429 触发指数退避重试后成功：`stream_chat` 执行；持续 5xx 打开熔断器：连续 `stream_chat` 超过熔断阈值；并发流的重试尝试不累计熔断：各路按退避重试；401 不重试不开闸、404 不开闸：`stream_chat` 执行；effort=max 映射表饱和到合法档位不再 400：`EffortLevel::Max.reasoning_effort()` 求值（映射表 `{Low→low, Medium→medium, High→high, Max→high}`）；DeepSeek 重试行为不回归：DeepSeek 既有重试套件运行（`src/backoff.rs` 单源提升后）
  那么 以下各条同时成立：
    - 429 触发指数退避重试后成功：重试后成功返回流（单发即败的缺陷消除）
    - 持续 5xx 打开熔断器：熔断器打开、后续调用快速失败（不再每 turn 全额打挂端点）
    - 并发流的重试尝试不累计熔断：四路均恢复成功、熔断器保持关闭（熔断只计最终失败的派发周期，不计被重试的尝试）
    - 401 不重试不开闸、404 不开闸：401 立即 Auth 错误（零重试）、404 不开闸（配置类错误不污染熔断状态）
    - effort=max 映射表饱和到合法档位不再 400：返回 `high`（wire 值恒为 OpenAI 合法档位，`FromStr` 仍接受 `max`）
    - DeepSeek 重试行为不回归：`test_429_exponential_backoff`、`test_max_retries_one_allows_one_retry`、 `test_404_does_not_trip_circuit_breaker`、`test_auth_error_does_not_open_circuit` 全通过；`ExponentialBackoff`/`CircuitBreaker` 自同一单源（无 per-adapter 拷贝）

### Rule: idle-timeout-family — 三适配器 idle timeout 家族完备

场景: 三适配器挂起流均在配置超时内断流 等 6 项见证
  标签: critical
  测试:
    过滤: test_idle_timeout_family
    过滤: test_openai_stream_idle_timeout_default
    过滤: test_idle_timeout_family_guard
    过滤: test_deepseek_idle_timeout_ends_stalled_stream
    层级: 单元
  假设 三适配器挂起流均在配置超时内断流：三适配器（deepseek/openai/anthropic）各自的本地 stub 端点（127.0.0.1 TcpListener）接受请求后挂起不发字节， 超时设 200ms: | 适配器    | 字段                     | | deepseek  | stream_idle_timeout      | | openai    | stream_idle_timeout      | | anthropic | stream_idle_timeout      |；OpenAI 配置字段默认值与 deepseek 同构：模型名参数取固定值 m（任意合法模型名，断言与模型无关）；deepseek 既有 idle 语义不回归：deepseek 端点接受请求后挂起不发字节（本地 127.0.0.1 测试服务器），超时设 200ms
  当 三适配器挂起流均在配置超时内断流：各自 `stream_chat` 后逐 chunk 消费；OpenAI 配置字段默认值与 deepseek 同构：`OpenAIProviderConfig::new` 以该参数构造；家族结构守卫封死裸 parse_sse：`test_idle_timeout_family_guard` 守卫扫描三适配器 mod.rs 的 `stream_chat` 尾部 （任一尾部移除 `with_idle_timeout` 包裹即触发）；deepseek 既有 idle 语义不回归：`test_deepseek_idle_timeout_ends_stalled_stream` 运行；结构守卫运行：守卫扫描三适配器源码 `stream_chat` 尾部；三适配器既有行为零回归：`test_openai_effort_max_maps_to_high` 与 provider crate 既有全部测试运行
  那么 以下各条同时成立：
    - 三适配器挂起流均在配置超时内断流：三面均在 2s 内以 `ProviderError::Upstream { status: 0 }` 家族错误结束流；错误消息含 `idle` 语义词（家族措辞单源）
    - OpenAI 配置字段默认值与 deepseek 同构：`stream_idle_timeout == STREAM_IDLE_TIMEOUT`（crate 级共享常数，三面同值）
    - 家族结构守卫封死裸 parse_sse：守卫测试失败（家族完备是结构事实，未来第四适配器同样受约束）；错误消息指出缺失包裹的适配器名（stdout 可观测的守卫输出）
    - deepseek 既有 idle 语义不回归：通过（超时语义与常数值不变；错误家族随共享单源 `with_idle_timeout` 保持 deepseek 既有 `Upstream` 映射，`stream idle` 措辞不变）
    - 结构守卫运行：三面均经 `with_idle_timeout` 包裹（守卫通过；移除任一包裹后守卫失败）
    - 三适配器既有行为零回归：全部通过（新字段默认值不改变既有构造与流行为；idle 判定权威只在 provider 层——core 与 tui 不得自行判定 idle，084 家族守卫零回归）

### Rule: ttl-wire-values — TTL 只发合法枚举值

场景: 静态 system 断点 TTL 序列化为 1h 等 3 项见证
  标签: critical
  测试:
    过滤: test_static_core_ttl_wire_value
    过滤: test_tools_breakpoint_on_last_tool
    过滤: test_cache_ttl_no_raw_seconds
    层级: 单元
  假设 静态 system 断点 TTL 序列化为 1h：一个带 system prompt 与工具表的 ChatRequest；默认断点不带 ttl 字段：同一请求
  当 静态 system 断点 TTL 序列化为 1h：`build_body` 构造请求体；默认断点不带 ttl 字段：`build_body` 构造请求体；TTL 类型禁止裸秒数序列化：守卫扫描 anthropic/mod.rs 非测试源码
  那么 以下各条同时成立：
    - 静态 system 断点 TTL 序列化为 1h：`body["system"]` cached core 块的 `cache_control` 为 `{"type":"ephemeral","ttl":"1h"}` 且不存在 `"3600s"` 字符串
    - 默认断点不带 ttl 字段：工具表末工具与消息级 marker 的 `cache_control` 仅含 `{"type":"ephemeral"}`（无 `ttl` 键；028 工具 marker 场景的夹具改用生产形状后，工具断点位置与形状断言原样通过）
    - TTL 类型禁止裸秒数序列化：不存在 `format!("{ttl_seconds}s")` 或等价的秒数拼接 TTL 模式（TTL 只经 `CacheTtl` 枚举序列化）

### Rule: request-body-top-level — 请求体顶层无 cache_control

场景: skip_cache_write 不产生顶层字段（critical）
  标签: critical
  测试:
    过滤: test_skip_cache_write_no_top_level_field
    层级: 单元
  假设 `CacheControlOptions { skip_cache_write: true }` 的完整请求
  当 `build_body` 构造请求体
  那么 顶层键集合为 Messages API 合法参数（model/max_tokens/stream/system/tools/messages 等）且不含 `cache_control` 键
  并且 messages 数组所有块均无消息级 `cache_control`[090 修订 2026-09-11 随 190：反污染由「彻底不放消息级 marker」实现，原「marker 移位到倒数第二条」语义废除——fork one-shot 前缀自 0 字节发散，移位标记从未读命中]

### Rule: all-leading-system-preserved — 多 system 消息全量保真

场景: compact 后三条前导 system 全部到达 wire 等 3 项见证
  标签: critical
  测试:
    过滤: test_all_leading_system_messages_reach_wire
    过滤: test_no_system_message_still_places_marker
    层级: 单元
  假设 compact 后三条前导 system 全部到达 wire：请求消息为 `[system "You are shadow.；单 system 现状零回归：单条 system 前导的请求；无 system 前导零回归：无 system 消息的请求
  当 compact 后三条前导 system 全部到达 wire：`build_body` 构造请求体；单 system 现状零回归：`build_body` 构造请求体；无 system 前导零回归：`build_body` 构造请求体
  那么 以下各条同时成立：
    - compact 后三条前导 system 全部到达 wire：`body["system"]` 含 4 个块（identity header + cached core + 摘要块 + file-state 块）且后两个块不带 cache_control；`body["messages"]` 恰含 1 条 user 消息（无任何 system 消息被静默丢弃）
    - 单 system 现状零回归：system blocks 形状与 028 基线一致（identity header 不缓存 + core 带 1h 断点）且 ttl 断言为 "1h"
    - 无 system 前导零回归：`body["system"]` 不存在且消息级 marker 照常落位

### Rule: warmup-prefix-shape — warm-up 前缀语义如实钉死

场景: warm-up 前缀语义 等 2 项见证
  测试:
    过滤: test_max_tokens_zero_warmup_body
    过滤: test_warmup_comment_matches_behavior
    层级: 单元
  假设 warm-up 前缀语义：system + 多轮对话且首条与末条 user 不重合的请求
  当 warm-up 前缀语义：`warm_up` 构造 max_tokens 为 0 的 body 并经 `warmup_message_prefix` 截断；warm_up 注释与行为一致性守卫：守卫扫描 anthropic/mod.rs 的 warm_up 文档注释
  那么 以下各条同时成立：
    - warm-up 前缀语义：`body["messages"]` 恰含截至最后一条 user 的前缀且 `body["max_tokens"]` 为 0；断言驱动生产截断函数（`warmup_message_prefix`）非测试侧手抄镜像 （[090 修订 2026-10-06 批4c1，第三方复审 provider PN-2] 原「恰含 1 条消息（首条 user）」 系退役的 truncate(1) 语义：现行为截断到 LAST user（保尾部 tool_use/tool_result 配对与 消息级 marker，无 user 消息则 InvalidRequest 降级）；原夹具首/末 user 重合令断言空转， 重锚后夹具首末 user 分离使截断位置可判别）
    - warm_up 注释与行为一致性守卫：注释不含「carries no user-turn messages」表述（或等价的与「截断至最后一条 user」 行为矛盾的陈述）
### Rule: anthropic-retry-symmetry — anthropic 有界重试与 openai/deepseek 对称

场景: anthropic 429 重试后成功 等 4 项见证
  标签: critical
  测试:
    过滤: test_anthropic_429_retries_with_backoff
    过滤: test_anthropic_retries_exhausted_errors
    过滤: test_anthropic_auth_error_no_retry
    过滤: test_anthropic_max_retries_zero_still_attempts
    层级: 单元
  假设 anthropic 429 重试后成功：端点对前 2 次请求回 429 与 RateLimited 语义响应、第 3 次回 SSE 200；anthropic 重试预算耗尽上抛：端点对全部请求回 429；anthropic 不可重试错误不重试：端点回 401；max_retries 为 0 仍做一次尝试：端点回网络错误且 `max_retries` 为 0
  当 anthropic 429 重试后成功：`stream_chat` 以 `max_retries` 为 3 的配置发起请求；anthropic 重试预算耗尽上抛：`stream_chat` 以 `max_retries` 为 1 的配置发起请求；anthropic 不可重试错误不重试：`stream_chat` 发起请求；max_retries 为 0 仍做一次尝试：`stream_chat` 发起请求
  那么 以下各条同时成立：
    - anthropic 429 重试后成功：请求成功返回流且端点收到 3 次请求（1 初始 + 2 重试）
    - anthropic 重试预算耗尽上抛：恰发 2 次请求（1 + 1 重试）后错误归入 `RateLimited` 族
    - anthropic 不可重试错误不重试：恰发 1 次请求且错误归入 `Auth` 族
    - max_retries 为 0 仍做一次尝试：恰发 1 次请求且错误原样上抛

### Rule: is-retryable-single-source — 可重试判定三适配器单源

场景: is_retryable 共享单源守卫 等 2 项见证
  测试:
    过滤: test_is_retryable_single_source
    层级: 守卫
  假设 openai/deepseek 重试行为零回归：080/084 修复后的 openai/deepseek 重试基线
  当 is_retryable 共享单源守卫：守卫扫描 shadow-provider 三适配器源码；openai/deepseek 重试行为零回归：`test_openai_429_retries_with_backoff` 与 deepseek 的 `test_max_retries_zero_still_attempts` / `test_max_retries_one_allows_one_retry` 执行
  那么 以下各条同时成立：
    - is_retryable 共享单源守卫：`is_retryable` 函数定义只存在一处（capability.rs 或 backoff.rs）且 deepseek/openai/anthropic 的重试判定均引用该单源（无私有副本）
    - openai/deepseek 重试行为零回归：全部原样通过（单源收敛不改行为）

### Rule: warmup-zero-token-wire-shape — 零输出预热请求满足官方互斥清单

场景: warm-up body 移除 stream 键 等 5 项见证
  标签: critical
  测试:
    过滤: test_warmup_body_omits_stream
    过滤: test_warmup_passes_strict_endpoint
    过滤: test_thinking_session_skips_warmup
    过滤: test_thinking_skip_keeps_latch
    层级: 单元
  假设 warm-up body 移除 stream 键：thinking 关闭的 AnthropicConfig 与含 system 前缀的请求；warm-up 通过语义校验端点：本地端点按官方 Limitations 校验每个预热请求的 body 形状；thinking 会话跳过预热：thinking = true 的 provider 与仅接受 1 个连接的 SSE 端点；thinking 跳过后 latch 一致性保留：thinking = true 的 provider 完成一次 stream_chat（Inapplicable 终态）；非 thinking 预热行为零回归：052 建立的非 thinking 预热接线基线（端点形状按本合约迁移为校验型）
  当 warm-up body 移除 stream 键：warm_up 构造预热 body（build_body 后零输出覆写）；warm-up 通过语义校验端点：首个 stream_chat 触发 warm-up 后发出真实请求；thinking 会话跳过预热：stream_chat 发起首个请求；thinking 跳过后 latch 一致性保留：以 thinking = false 的快照调用 latch_config；非 thinking 预热行为零回归：首个真实请求到达
  那么 以下各条同时成立：
    - warm-up body 移除 stream 键：body 对象无 `stream` 键且 `max_tokens` 为 0；system 断点布局保持 028 形状（identity 头无标记 + 核心块 1h TTL）
    - warm-up 通过语义校验端点：warm-up 连接收到 200（body 形状合法）且 provider 进入 Warmed 状态；真实请求（携带 stream: true 与正常 max_tokens）返回可消费的 SSE 流
    - thinking 会话跳过预热：端点恰好收到 1 个连接（零预热请求）；provider 的预热状态为 Inapplicable 且 is_warmed_up 为 false
    - thinking 跳过后 latch 一致性保留：返回 InvalidRequest 且错误信息含 flip 语义（028 配置一致性不受跳过影响）
    - 非 thinking 预热行为零回归：预热先于真实请求发生且状态机 Warmed 语义原样

### Rule: legal-top-level-params — 顶层键白名单以官方 Messages API 参数集为单源

场景: effort 配置不产出 reasoning_effort 键 等 4 项见证
  标签: critical
  测试:
    过滤: test_effort_never_serializes_reasoning_effort
    过滤: test_top_level_keys_match_official_reference
    过滤: test_no_reasoning_effort_in_anthropic_source
    过滤: test_effort_latch_flip_rejected
    层级: 单元
  假设 effort 配置不产出 reasoning_effort 键：AnthropicConfig { effort: Some("high") } 与含 system 的请求；effort 参与 latch 零回归：latch 已记录 effort = Some("high") 的快照且待校验快照为 effort = Some("low")
  当 effort 配置不产出 reasoning_effort 键：build_body 构造请求 body；四种 options 形状的顶层键都在官方清单内：对 default / skip_cache_write / thinking 开启 / effort=Some 四种配置各构造 body 并枚举顶层键；anthropic 生产源码无 reasoning_effort 回潮：守卫扫描 anthropic/mod.rs 非测试源码；effort 参与 latch 零回归：latch_config 校验待校验快照
  那么 以下各条同时成立：
    - effort 配置不产出 reasoning_effort 键：body 无 `reasoning_effort` 键 并且序列化全文不含字符串 reasoning_effort
    - 四种 options 形状的顶层键都在官方清单内：每个键都属于 OFFICIAL_TOP_LEVEL_PARAMS 单源常量（12 参数全集）；该常量内容与官方 Messages API Body Parameters 一致
    - anthropic 生产源码无 reasoning_effort 回潮：不含字符串 reasoning_effort；tests.rs 中该字符串只出现在断言「不存在」的守卫与白名单对照里
    - effort 参与 latch 零回归：返回 InvalidRequest（effort 一致性校验与序列化删除正交保留）

### Rule: marker-skip-shape — skipCacheWrite 请求无消息级标记（190 根治后语义）

场景: 单消息请求 skip 不落末条标记 等 3 项见证
  标签: critical
  测试:
    过滤: test_skip_marker_absent_on_single_message
    过滤: test_plan_breakpoints_merged_user_run_no_marker
    层级: 单元
  假设 单消息请求 skip 不落末条标记：system + 单条 user 消息的请求与 skip_cache_write = true；多消息 skip 同样零消息级标记：090 建立的多消息 skip 基线；合并用户 run 压阈值布局不声明：system + 两条相邻 plain user 消息（实况提示 + 尾部提醒，172 合并形态）的非 skip 请求
  当 单消息请求 skip 不落末条标记：build_body 构造请求；多消息 skip 同样零消息级标记：skip_cache_write = true 构造 body；合并用户 run 压阈值布局不声明：build_body 构造请求
  那么 以下各条同时成立：
    - 单消息请求 skip 不落末条标记：messages 数组唯一消息的内容块均无 cache_control；plan_breakpoints 声明的布局不含消息级断点
    - 多消息 skip 同样零消息级标记：messages 数组所有块均无 cache_control 且布局至多声明静态核心与工具两断点（190：不再移位，彻底不放）
    - 合并用户 run 压阈值布局不声明：合并后的单条 user 消息内容块均无 cache_control；以合并后计数声明的布局不含消息级断点（布局声明与 wire 放置同一总体，无幻影断点）

### Rule: idle-message-constant-single-source — idle 错误词汇跨 crate 单源

场景: 常量在生产侧消费 等 2 项见证
  标签: critical
  测试:
    过滤: test_with_idle_timeout_uses_shared_constant
    层级: 单元
  假设 常量在生产侧消费：一个超时窗口内不产 chunk 的流；idle 家族零回归：084 建立的三适配器 idle 家族基线
  当 常量在生产侧消费：with_idle_timeout 包装该流并等待窗口耗尽；idle 家族零回归：家族测试执行
  那么 以下各条同时成立：
    - 常量在生产侧消费：产出的错误为 Upstream { status: 0 } 且 message 与 STREAM_IDLE_MESSAGE 常量字节相等；shadow-provider 生产源码中该消息字面量仅出现在常量定义处（守卫扫描）
    - idle 家族零回归：三适配器 idle 错误族原样通过

### Rule: retry-loop-terminal-branch — 三适配器重试循环无伪造终分支

场景: anthropic 循环耗尽上抛末次真实错误 等 4 项见证
  标签: critical
  测试:
    过滤: test_no_fabricated_retries_exhausted
    层级: 集成
  假设 anthropic 循环耗尽上抛末次真实错误：全 429 端点与 max_retries = 1 的 anthropic provider 且循环耗尽时持有末次 429 错误；deepseek 循环终分支收敛零回归：deepseek 重试基线；openai 循环终分支收敛零回归：openai 重试基线；三适配器无 retries-exhausted 字面量回潮：伪造的重试耗尽合成错误字符串为已知字面量
  当 anthropic 循环耗尽上抛末次真实错误：stream_chat 发起请求；deepseek 循环终分支收敛零回归：max_retries = 1 全失败场景执行；openai 循环终分支收敛零回归：429 后 200 场景执行；三适配器无 retries-exhausted 字面量回潮：守卫扫描三适配器非测试源码
  那么 以下各条同时成立：
    - anthropic 循环耗尽上抛末次真实错误：恰发 2 次请求（1 + 1 重试）且上抛的末次错误归入 RateLimited 族而非伪造的 Upstream 族合成错误
    - deepseek 循环终分支收敛零回归：恰发 2 次且错误为末次真实错误族
    - openai 循环终分支收敛零回归：重试后成功且退避序列不变
    - 三适配器无 retries-exhausted 字面量回潮：不存在该字面量 （循环耗尽路径上抛末次真实错误，无伪造分支）

### Rule: tools-translation-single-source — 工具表翻译单源且产物合法

场景: 生产形状工具表翻译为 Anthropic wire 形状 等 3 项见证
  标签: critical
  测试:
    过滤: test_translate_tools_production_shape
    过滤: test_skip_cache_write_tools_translated_marker
    过滤: test_malformed_tool_entry_skipped
    层级: 单元
  假设 生产形状工具表翻译为 Anthropic wire 形状：core `ToolRegistry::schema()` 产出的 OpenAI 形状数组 每条含 type/function.name/function.description/function.parameters；skip_cache_write 变体工具 marker 落在翻译后形状：CacheControlOptions { skip_cache_write: true }；畸形工具条目跳过降级不 panic：工具表中某条缺 function 或 function.name 为空
  当 生产形状工具表翻译为 Anthropic wire 形状：translate_tools 处理该数组；skip_cache_write 变体工具 marker 落在翻译后形状：build_body 处理生产形状工具表；畸形工具条目跳过降级不 panic：translate_tools 处理
  那么 以下各条同时成立：
    - 生产形状工具表翻译为 Anthropic wire 形状：输出每条为 `{ name, description, input_schema }`；output_schema == 输入的 function.parameters；输出不含 "type":"function" 包装键
    - skip_cache_write 变体工具 marker 落在翻译后形状：body["tools"] 为翻译后形状且最后一个工具带 cache_control；该工具仍是 Anthropic 形状（含顶层 name 与 input_schema）
    - 畸形工具条目跳过降级不 panic：该条被跳过（不 panic、不透传）；其余合法条目正常翻译

### Rule: production-shape-fixture — 测试夹具用生产形状，掩盖面封闭

场景: request() 夹具改为 core 生产形状 等 2 项见证
  标签: critical
  测试:
    过滤: test_request_fixture_is_production_shape
    过滤: test_wire_tools_no_function_wrapper
    层级: 单元
  假设 断言 wire 无 function 包装键：生产形状工具表
  当 request() 夹具改为 core 生产形状：审查 anthropic tests.rs 的 request() 工具夹具；断言 wire 无 function 包装键：build_body 输出 body["tools"]
  那么 以下各条同时成立：
    - request() 夹具改为 core 生产形状：该夹具为 OpenAI 形状 `{ "type":"function", "function":{ ... } }` （与 ToolRegistry::schema 产物同形）；不存在手写 Anthropic 形状顶层 `input_schema` 的夹具
    - 断言 wire 无 function 包装键：body.to_string() 不含 `"type":"function"`；每条含顶层 "name" 与 "input_schema" 键
### Rule: warmup-prefix-preservation — warm-up 保留消息级 marker 且 wire 合法

场景: 多非系统消息的 warm-up 保留 marker 前缀 等 3 项见证
  标签: critical
  测试:
    过滤: test_warmup_preserves_message_marker_prefix
    过滤: test_warmup_tool_first_conversation_not_400
    过滤: test_warmup_no_legal_prefix_degrades
    层级: 单元
  假设 多非系统消息的 warm-up 保留 marker 前缀：一 3 条非系统消息会话（user1, assistant, user2 且 marker 在最后消息）；tool-优先会话 warm-up 不 400：resume 出 `[system, assistant(tool_use), tool]` 形状；无合法前缀时 warm-up 降级不 400：会话无任何可保留的合法文本前缀
  当 多非系统消息的 warm-up 保留 marker 前缀：warm_up 构建请求并截断 messages；tool-优先会话 warm-up 不 400：warm_up 构建请求；无合法前缀时 warm-up 降级不 400：warm_up
  那么 以下各条同时成立：
    - 多非系统消息的 warm-up 保留 marker 前缀：截断后的 messages 保留消息级 marker（或其覆盖前缀）；该请求 wire 形状合法（可通过 body 校验端点 200）
    - tool-优先会话 warm-up 不 400：不发送含孤立 tool_result 的非法请求（tool_result 前必配 tool_use）；warm-up 降级为系统+工具前缀预热（或合法消息级前缀），不进入 Failed （避免下轮仍全 miss）
    - 无合法前缀时 warm-up 降级不 400：不发送非法请求，warm-up 降级（回退不预热），不 panic

### Rule: circuit-breaker — anthropic 与另两适配器熔断器对称

场景: break 后快败 等 4 项见证
  标签: critical
  测试:
    过滤: test_anthropic_breaker_opens_and_fast_fails
    过滤: test_anthropic_auth_error_does_not_trip_breaker
    过滤: test_anthropic_breaker_recovers_on_success
    过滤: test_warmup_not_breaker_gated
    层级: 单元
  假设 一个 anthropic 适配器与可控的失败注入；已打开的 breaker
  当 break 后快败：连续失败达阈值使 breaker 打开；永久客户端错误不记 failure：Auth（invalid API key）错误发生；成功恢复 breaker：失败后一次成功；warm_up 不参与熔断器：warm_up 在 breaker 打开时被调用
  那么 以下各条同时成立：
    - break 后快败：后续 stream_chat 立即返回 CircuitOpen（不发起网络请求）
    - 永久客户端错误不记 failure：不调用 record_failure（与 openai/deepseek 同 discipline）；is_retryable(Auth) == false 不重试
    - 成功恢复 breaker：调用 record_success，breaker 状态向关闭收敛
    - warm_up 不参与熔断器：仍尽力发送（不被 CircuitOpen 快败拦截）

### Rule: concurrent-warmup-exclusion — 并发首请求仅一次预热

场景: 并发首请求只发一个 warm-up 等 3 项见证
  标签: critical
  测试:
    过滤: test_concurrent_first_requests_single_warmup
    过滤: test_warming_state_no_retrigger
    层级: 单元
  假设 Warming 中间态不重复触发：warm-up 进行中（Warming 中间态）
  当 并发首请求只发一个 warm-up：两线程同时首调 stream_chat；Warming 中间态不重复触发：另一首请求到达；091/094 warm-up 零回归：064 strict-endpoint 场景执行
  那么 以下各条同时成立：
    - 并发首请求只发一个 warm-up：至多一个除 thinking 外的 warm-up 请求发出；未拿到预热权的调用方跳过（不重复 max_tokens:0）
    - Warming 中间态不重复触发：不触发第二个 warm-up（视同未完成但已占用）
    - 091/094 warm-up 零回归：warm-up 通过 body 校验端点 200 且真实请求正常流式

### Rule: deepseek-effort-wire — DeepSeek 原样分档

场景: 显式 max 原样上线 等 2 项见证
  测试:
    过滤: test_deepseek_effort_wire_levels
    过滤: test_deepseek_effort_absent_by_default
    层级: 单元
  假设 显式 max 原样上线：DeepSeekConfig effort 为 Some(Max)；未配置不上线：DeepSeekConfig effort 为 None
  当 显式 max 原样上线：构建 /chat/completions 请求体；未配置不上线：构建请求体
  那么 以下各条同时成立：
    - 显式 max 原样上线：reasoning_effort 为 "max"（不钳制）
    - 未配置不上线：请求体不含 reasoning_effort 键

### Rule: anthropic-budget-ladder — budget 分档表驱动

场景: 四档加 None 全表断言 等 3 项见证
  测试:
    过滤: test_anthropic_thinking_budget_effort_ladder
    过滤: test_anthropic_effort_alone_does_not_enable_thinking
    层级: 单元
  假设 四档加 None 全表断言：AnthropicConfig.effort 分别为 None/Low/Medium/High/Max 且 thinking enabled；effort 不单独触发 thinking：AnthropicConfig thinking false 且 effort Some(High)；effort 翻转仍被 latch 拒绝：首请求已 latch 某 effort 配置
  当 四档加 None 全表断言：构建请求体（默认 max_tokens=20000）；effort 不单独触发 thinking：构建请求体；effort 翻转仍被 latch 拒绝：后续请求携带不同 effort
  那么 以下各条同时成立：
    - 四档加 None 全表断言：budget_tokens 分别为 10000/4096/10000/16384/19999（Max 按 138 钳到 max_tokens-1；默认 `max_tokens=20000` 预算下非 Max 档位的报文逐字节不变（135 默认预算回归锚））
    - effort 不单独触发 thinking：请求体不含 thinking 键
    - effort 翻转仍被 latch 拒绝：返回 InvalidRequest 拒绝
### Rule: sse-capture — 思维链 delta 捕获

场景: reasoning delta 发射 Reasoning chunk 等 4 项见证
  测试:
    过滤: test_reasoning_delta_emits_reasoning_chunk
    过滤: test_reasoning_fragments_concatenate_in_order
    过滤: test_delta_reasoning_mixed_with_content_and_tool_calls
    层级: 单元
  假设 reasoning delta 发射 Reasoning chunk：SseDelta 收到含 reasoning_content 的 delta 帧；分片按序拼接：连续多个 reasoning_content 分片帧；混合帧三要素保全：单个 delta 同时携带 content 与 tool_calls 与 reasoning_content；既有混合帧语义不回归：既有 content+tool_calls 混合帧测试
  当 reasoning delta 发射 Reasoning chunk：共享解析器消费该流；分片按序拼接：消费方按序累积；混合帧三要素保全：解析该帧；既有混合帧语义不回归：运行
  那么 以下各条同时成立：
    - reasoning delta 发射 Reasoning chunk：发射 Reasoning chunk 且文本逐帧对应
    - 分片按序拼接：得到按到达顺序拼接的完整思维链文本
    - 混合帧三要素保全：三类信息各自发射互不吞并
    - 既有混合帧语义不回归：断言原样通过

### Rule: replay-wire — 回传 wire 形状

场景: assistant 消息携带 reasoning 上线 等 3 项见证
  测试:
    过滤: test_chat_message_reasoning_content_wire_shape
    过滤: test_chat_message_without_reasoning_omits_key
    过滤: test_deepseek_replays_reasoning_on_assistant_message
    层级: 单元
  假设 assistant 消息携带 reasoning 上线：ChatMessage 为带 reasoning_content 的 assistant 消息；缺省省略键字节稳定：ChatMessage 的 reasoning_content 为 None；deepseek 请求体回传：请求历史含带 reasoning_content 的 assistant 工具调用消息
  当 assistant 消息携带 reasoning 上线：序列化；缺省省略键字节稳定：序列化；deepseek 请求体回传：构建 /chat/completions 请求体
  那么 以下各条同时成立：
    - assistant 消息携带 reasoning 上线：JSON 含该字段且值逐字对应
    - 缺省省略键字节稳定：JSON 不含该键且其余字段与现状一致
    - deepseek 请求体回传：该消息的 reasoning_content 原样上线

### Rule: capability-gated-attach — 能力位门控附加

场景: 能力位取值正确
  测试:
    过滤: test_capability_reasoning_replay_flags
    层级: 单元
  假设 ProviderCapability::deepseek() 与 openai()
  当 读 reasoning_replay
  那么 deepseek 为 true 且 openai 为 false

### Rule: budget-clamp — 钳制表驱动

场景: 阶梯乘预算全表断言 等 2 项见证
  测试:
    过滤: test_thinking_budget_clamped_below_max_tokens
    过滤: test_thinking_dropped_when_budget_cannot_fit
    层级: 单元
  假设 阶梯乘预算全表断言：thinking enabled 且 effort/max_tokens 组合为 (None,20000)/(Low,20000)/(Medium,20000)/(High,20000)/(Max,20000)/(Max,4096)/(Max,2000)；预算放不下时省略 thinking 块：thinking enabled 且 max_tokens 为 1024
  当 阶梯乘预算全表断言：构建请求体；预算放不下时省略 thinking 块：构建请求体
  那么 以下各条同时成立：
    - 阶梯乘预算全表断言：budget_tokens 分别为 10000/4096/10000/16384/19999/4095/1999（全部严格小于 max_tokens）
    - 预算放不下时省略 thinking 块：请求体不含 thinking 键且其余字段原样
### Rule: provider-capability — 能力表

场景: 三个适配器的默认上限 等 3 项见证
  标签: critical
  测试:
    过滤: test_anthropic_capability_default_limits
    过滤: test_deepseek_capability_default_limits
    过滤: test_openai_capability_default_limits
    过滤: test_capability_serde_camel_case_roundtrip
    过滤: test_deepseek_capability_defaults
    层级: 单元
  假设 三个适配器的默认上限：出厂能力表；serde 驼峰往返：一份能力表序列化；deepseek 家族默认：DeepSeek 家族能力项
  当 三个适配器的默认上限：读各家默认值；serde 驼峰往返：检查字段拼写并反序列化；deepseek 家族默认：读缓存控制方式与最小可缓存 token
  那么 以下各条同时成立：
    - 三个适配器的默认上限：anthropic 为 1M 上下文 / 128K 输出、deepseek 为 1M / 384K、openai 为 128K / 16K， 且 anthropic 的家族表与适配器同住一处
    - serde 驼峰往返：输出使用驼峰键（`controlMethod` / `minCacheableTokens`），往返后等值
    - deepseek 家族默认：为 Automatic 与 64——thinking 模式回放义务只有 DeepSeek 家族承担，OpenAI 兼容家族永不接收

### Rule: provider-credential — 凭据解析

场景: 环境变量来源 等 5 项见证
  标签: critical
  测试:
    过滤: test_env_source_reads_var
    过滤: test_auth_file_source
    过滤: test_resolution_env_wins_over_file
    过滤: test_resolution_file_when_env_absent
    过滤: test_not_found_error
    过滤: test_secret_redacts_debug
    层级: 单元
  假设 环境变量来源：环境里有该变量、auth 文件不存在；auth 文件来源：环境缺该变量、auth 文件存在；环境优先于文件：两个来源都在，以及只有文件的情形；全都缺席是具名错误：三个来源都没有；秘密的 Debug 脱敏：一个已解析的密钥
  当 环境变量来源：解析；auth 文件来源：解析；环境优先于文件：解析；全都缺席是具名错误：解析；秘密的 Debug 脱敏：用 `{:?}` 格式化
  那么 以下各条同时成立：
    - 环境变量来源：取到环境值（不存在的 auth 文件是「缺席」而不是错误）
    - auth 文件来源：取到文件里的值
    - 环境优先于文件：环境胜出；环境缺席时用文件
    - 全都缺席是具名错误：错误里点名缺失的变量（可点数上 OS keyring 腿已退役，链只剩环境与文件）
    - 秘密的 Debug 脱敏：不含明文；`expose()` 才返回值

### Rule: provider-backoff — 退避与熔断

场景: 退避增长与封顶 等 6 项见证
  标签: critical
  测试:
    过滤: test_backoff_grows_and_caps
    过滤: test_backoff_within_jitter_bounds
    过滤: test_backoff_is_permanent_client_error_verdicts_108
    过滤: test_breaker_predicate_single_source
    过滤: test_new_error_variants_in_permanent_predicate
    过滤: test_breaker_opens_at_threshold
    过滤: test_closed_breaker_counts_to_threshold
    过滤: test_breaker_resets_on_success
    过滤: test_half_open_probe_failure_reopens_immediately
    过滤: test_half_open_probe_success_closes_and_clears
    过滤: test_parse_retry_after_seconds_directive
    层级: 单元
  假设 退避增长与封顶：连续请求失败；抖动边界：基准 500 ms 与 [0.8, 1.2] 的抖动窗；永久错误判定单源：一张判定表（认证 / 非法请求 / 4xx 上游 / 两类 typed 超长）；熔断器阈值与恢复：连续失败（两个实例用不同抖动种子）；半开探针：熔断打开后进入半开；Retry-After 指令：服务器给出的秒数指令（含前后空白）、HTTP 日期、垃圾值、病态值
  当 退避增长与封顶：逐次计算间隔；抖动边界：取第一个间隔；永久错误判定单源：逐项求判定并扫描源码；熔断器阈值与恢复：计数推进；半开探针：探针失败 / 探针成功；Retry-After 指令：解析
  那么 以下各条同时成立：
    - 退避增长与封顶：后一次大于前一次且封顶 30 s
    - 抖动边界：落在 400–600 ms 之间
    - 永久错误判定单源：各项判定正确；该谓词只有 backoff.rs 一处实现，没有适配器私藏副本
    - 熔断器阈值与恢复：第五次失败打开熔断；一次成功把它重置为闭合
    - 半开探针：失败立即重新打开；成功则闭合并清零连败计数（下次失败要从完整阈值重新计）
    - Retry-After 指令：秒数被采用（含空白裁剪），其余回落到阶梯

### Rule: provider-reliability — 重试与熔断接线

场景: 熔断打开后不派发 等 6 项见证
  标签: critical
  测试:
    过滤: test_open_breaker_fast_fails_before_dispatch
    过滤: test_permanent_error_does_not_retry_or_count
    过滤: test_retries_exhausted_returns_last_real_error
    过滤: test_retry_after_replaces_the_ladder_once
    过滤: test_rejected_param_spends_no_retry_budget
    过滤: test_success_stream_is_drainable
    层级: 集成
  假设 熔断打开后不派发：一个已打开的熔断器；永久错误不重试不计数：一次认证失败；重试耗尽返回真实错误：持续 503；Retry-After 只替换一次阶梯：一次带 Retry-After 的失败随后又一次失败；已记录的参数不再派发：调用方已记录某参数被拒；成功流可正常排空：一条成功流
  当 熔断打开后不派发：发起请求；永久错误不重试不计数：处理；重试耗尽返回真实错误：耗尽重试；Retry-After 只替换一次阶梯：重试；已记录的参数不再派发：发起请求；成功流可正常排空：消费到结束
  那么 以下各条同时成立：
    - 熔断打开后不派发：适配器调用次数为 0 且返回 CircuitOpen（一个字节都没上网）
    - 永久错误不重试不计数：只派发一次、返回 Auth，且不消耗重试预算、不推进熔断
    - 重试耗尽返回真实错误：派发 3 次（1 次初始 + 2 次重试），返回**最后一次真实错误**而不是合成的兜底错误
    - Retry-After 只替换一次阶梯：指令只替换那一次，之后阶梯继续
    - 已记录的参数不再派发：完全不派发，也不消耗重试预算
    - 成功流可正常排空：包装层（空闲窗 + 熔断结果 + 上报）正常排空、无残留

### Rule: provider-debug-report — 诊断上报

场景: 请求追踪与脱敏 等 4 项见证
  测试:
    过滤: test_debug_provider_request_emitted
    过滤: test_debug_provider_request_redacted
    过滤: test_request_report_strips_and_counts
    过滤: test_report_never_runs_builder_without_sink
    过滤: test_report_never_runs_builder_at_silent
    过滤: test_report_reaches_an_armed_sink
    过滤: test_request_report_omits_image_bytes
    过滤: test_request_body_is_verbose_only
    过滤: test_response_report_shape
    过滤: test_warmup_report_shape
    过滤: test_debug_retry_backoff_trace
    层级: 单元
  假设 请求追踪与脱敏：挂上 sink 后的一次派发，其中工具 schema 里藏着凭据形状的字段；无 sink 不构建：没有挂 sink；惰性档位不构建：挂着 `silent` 档的 sink；图像字节不进追踪：一个带图像的请求；响应与重试追踪：一次响应、一次预热结果、一次退避决策；行进 sink：一次响应上报
  当 请求追踪与脱敏：产追踪；无 sink 不构建：走上报路径；惰性档位不构建：同上；图像字节不进追踪：产追踪；响应与重试追踪：产追踪；行进 sink：上报
  那么 以下各条同时成立：
    - 请求追踪与脱敏：追踪点名模型与消息数；凭据形状字段被整体剥除，值与键都不出现
    - 无 sink 不构建：构建闭包根本不执行（否则白白序列化整个请求）
    - 惰性档位不构建：`silent` 同样不构建——默认会话不付序列化成本
    - 图像字节不进追踪：追踪里不含图像 base64（旧形态会把整个 body 带进去）
    - 载荷只在 `verbose`：`trace` 的行只有计数（不带 `body=`），`verbose` 才带，且仍旧脱敏
    - 响应与重试追踪：三者各有固定通道与消息形状（响应带 hit/miss/completion、预热带状态、退避带尝试号与毫秒数）
    - 行进 sink：行落在 `shadow-debug` 的 sink 上，通道为 provider

### Rule: provider-sse-frame — SSE 帧解码

场景: 多行 data 按规范拼接 等 3 项见证
  测试:
    过滤: test_multi_line_data_reassembled
    过滤: test_invalid_utf8_surfaces_error
    过滤: test_unframed_stream_capped
    层级: 单元
  假设 多行 data 按规范拼接：一个事件的 data 跨两行；非法 UTF-8 报错：原始字节里有一个孤立的续字节；无终止符流被截断：一个从不发送空行终止的流
  当 多行 data 按规范拼接：解码；非法 UTF-8 报错：解码；无终止符流被截断：累积
  那么 以下各条同时成立：
    - 多行 data 按规范拼接：两行以换行拼接（不截断成第一行）
    - 非法 UTF-8 报错：返回错误，而不是静默替换成 U+FFFD
    - 无终止符流被截断：在缓冲上限处停止而不是无限增长

### Rule: provider-anthropic-stream — Anthropic 流解析

场景: 缺 usage 必须报损 等 6 项见证
  标签: critical
  测试:
    过滤: test_anthropic_missing_usage_guard
    过滤: test_anthropic_empty_stream_badframe_first
    过滤: test_anthropic_ping_keeps_tool_accumulator_93
    过滤: test_anthropic_signature_delta_silent
    过滤: test_anthropic_thinking_delta_text_passthrough
    过滤: test_delta_without_start_is_dropped
    过滤: test_interleaved_tool_blocks_accumulate_independently
    过滤: test_tool_use_blocks_emit_tool_call_chunks
    层级: 单元
  假设 缺 usage 必须报损：一条交付了内容但 message_start 里没有 usage 的流；以及零数据流；保活 ping 不清空工具累加器：一个落在工具块中间的 ping；签名增量静默、思考增量透传：一条只含签名的流；以及含思考块再含文本块的流；无起始的增量被丢弃：一个 index 没有前置 tool_use 起始的 input_json_delta；交错工具块各自累加：两个工具块的起始、增量、结束交替出现；工具块产出调用分片：一个 tool_use 起始 + 若干 input_json_delta + 结束
  当 缺 usage 必须报损：解析到结束；保活 ping 不清空工具累加器：解析；签名增量静默、思考增量透传：解析；无起始的增量被丢弃：解析；交错工具块各自累加：解析；工具块产出调用分片：解析
  那么 以下各条同时成立：
    - 缺 usage 必须报损：前者以 MissingUsage 结束（否则缓存诊断窗口会漏掉该回合）；后者保持非流式响应的 BadFrame 优先，MissingUsage 不触发
    - 保活 ping 不清空工具累加器：打开的累加器不被冲掉，调用带着完整参数完成（ping 与 message_stop 分开处理正是为此）
    - 签名增量静默、思考增量透传：签名不产生 Text 分片（签名不对用户可见）；思考增量按到达顺序走 Text 通道，其后的文本 增量照常流动
    - 无起始的增量被丢弃：不创建无名累加器
    - 交错工具块各自累加：各按自己的 index 累加，并以各自的参数结束
    - 工具块产出调用分片：在块结束时产出一条解析出参数的 ToolCall 分片

场景: 截断流在 message_stop 冲刷 等 5 项见证
  测试:
    过滤: test_truncated_stream_flushes_open_tool_blocks_at_message_stop
    过滤: test_truncated_tool_arguments_surface_as_error
    过滤: test_server_tool_message_delta_full_usage_not_duplicated
    过滤: test_error_frame_surfaces_upstream
    过滤: test_null_error_field_is_not_an_error
    过滤: test_unknown_event_dropped_without_error
    层级: 单元
  假设 截断流在 message_stop 冲刷：一条在 content_block_stop 之前被截断的流；截断参数是错误：参数 JSON 在中途被截断；服务端工具消息不重复 usage：一条服务端工具流在 message_delta 里重述完整 usage；错误帧与空错误字段：一个良构 error 载荷、一个只有 `type:"error"` 的畸形帧、以及一个 `error: null`；未知事件类型被丢弃：一个未来才有的（未知）事件类型
  当 截断流在 message_stop 冲刷：收到 message_stop；截断参数是错误：解析；服务端工具消息不重复 usage：解析；错误帧与空错误字段：解析；未知事件类型被丢弃：解析
  那么 以下各条同时成立：
    - 截断流在 message_stop 冲刷：已累加的工具调用被冲刷出来，而不是被静默丢弃
    - 截断参数是错误：报 bad-frame 错误（与 OpenAI 同策略），不派发畸形调用
    - 服务端工具消息不重复 usage：只产出 message_start 那一条 usage，工具调用在块结束时冲刷一次
    - 错误帧与空错误字段：前两者都经同一早退路径报 Upstream；`error: null` 是显式「无错误」（键在场即判）
    - 未知事件类型被丢弃：落到未知分支被丢弃并记一条 debug，不使整条流失败

### Rule: provider-chat-sse — chat-completions 流解析

场景: 破帧必须上浮 等 6 项见证
  标签: critical
  测试:
    过滤: test_openai_bad_frame_surfaces_error_45
    过滤: test_keepalive_frame_skipped_not_fatal
    过滤: test_upstream_error_surfaces
    过滤: test_delta_content_with_tool_calls_preserved_136
    过滤: test_tool_call_flushed_without_finish_reason
    过滤: test_deepseek_native_fields_take_precedence
    过滤: test_deepseek_usage_reads_gateway_cached_tokens
    过滤: test_deepseek_usage_falls_back_to_prompt_tokens
    过滤: test_usage_all_absent_stays_zero
    过滤: test_usage_mapping_parameterized
    过滤: test_shared_parser_usage_openai
    过滤: test_reasoning_content_precedes_gateway_spelling
    过滤: test_reasoning_gateway_spelling_emits_reasoning_chunk
    过滤: test_reasoning_details_fallback_when_strings_absent
    层级: 单元
  假设 破帧必须上浮：一个不含 error 对象的非 JSON 帧；一个保活帧；一个上游错误帧；一个 delta 同时带内容与工具调用：一个 delta 同时携带 content 与 tool_calls；工具调用无需 finish_reason 即冲刷：一条没有 finish_reason 的流；DeepSeek usage 三级回退：原生 DeepSeek 字段与 OpenAI 形状 cached_tokens 同时在场；只有网关形状；两者都缺；全都缺；usage 映射参数化：DeepSeek 与 OpenAI 两种 usage 形状；思考字段的三种拼写与优先级：同一帧里同时出现 `reasoning_content` 与网关拼写；只有网关拼写；只有 `reasoning_details` 镜像
  当 破帧必须上浮：解析；一个 delta 同时带内容与工具调用：解析；工具调用无需 finish_reason 即冲刷：解析结束；DeepSeek usage 三级回退：映射 usage；usage 映射参数化：经同一解析器与各自映射；思考字段的三种拼写与优先级：解析
  那么 以下各条同时成立：
    - 破帧必须上浮：破损帧报 BadFrame（不静默吞掉，与旧的按适配器跳过不同）、保活帧被跳过且不致命、 上游错误被上浮
    - 一个 delta 同时带内容与工具调用：文本被产出**且**工具调用被累加——两者都不能被 if/else 掉
    - 工具调用无需 finish_reason 即冲刷：工具调用仍被冲刷（每个 chat-completions 家族适配器都委托同一个解析函数，只参数化 usage 映射，不自带副本）
    - DeepSeek usage 三级回退：原生一对优先；网关 cached_tokens 次之；再退到 prompt_tokens；全缺时三项为零且不 panic
    - usage 映射参数化：两边读数各自正确（解析器共享，映射参数化）
    - 思考字段的三种拼写与优先级：优先级是 `reasoning_content` 先；只有网关拼写也产出思考分片；镜像只在两个字符串拼写都缺席 时读取——同一帧绝不把同一段思考发两次；usage 帧去重为一条

场景: null 序列字段不杀流 等 2 项见证
  测试:
    过滤: test_null_sequence_fields_are_not_fatal
    过滤: test_malformed_chunk_error_carries_frame_excerpt
    层级: 单元
  假设 null 序列字段不杀流：一个 `choices` 为 null 的帧、一个 `delta.tool_calls` 为 null 的内容帧、一个 `delta.reasoning_details` 为 null 的思考帧（网关池里部分后端把空序列写成 null 而非省略，一个这样的帧曾杀死整个回合）；畸形 chunk 带帧摘录：一个合法 JSON 但 delta 形状错误的帧
  当 null 序列字段不杀流：逐帧解析到流结束；畸形 chunk 带帧摘录：解析该帧
  那么 以下各条同时成立：
    - null 序列字段不杀流：三帧都按空序列解析（不产生错误、流活到 `[DONE]`），内容帧照常产出文本，思考帧照常产出思考分片
    - 畸形 chunk 带帧摘录：报 Upstream 错误且消息携带该帧的前 120 字符摘录（与 BadFrame 路径同形状，现场即可定位是哪个字段）

### Rule: provider-tool-args-truncation — 工具参数截断与畸形帧的判别

场景: 输出被截断报可重试的截断错误
  标签: critical
  测试:
    过滤: test_truncated_tool_arguments_is_retryable
    过滤: test_tool_arguments_truncated_by_length_finish_reason
    过滤: test_tool_arguments_truncated_without_finish_reason
    过滤: test_anthropic_truncated_tool_arguments_is_retryable
  层级: 单元
  假设 一条流在工具调用参数中途结束：`finish_reason` 为 `length`，以及流压根没有给出 `finish_reason`（服务器只发 `[DONE]` 或直接关流）
  当 解析到流末并冲刷累积的工具参数
  那么 返回 `ProviderError::TruncatedToolArguments`（不是 `BadFrame`），且该变体被判为可重试——同一请求重放即可修复

场景: 模型真吐坏 JSON 仍是不可重试的畸形帧
  标签: critical
  测试:
    过滤: test_malformed_tool_arguments_with_tool_calls_finish_is_bad_frame
    过滤: test_bad_frame_stays_non_retryable
  层级: 单元
  假设 流显式以 `finish_reason: tool_calls` 完成，但累积的参数不是合法 JSON（模型自身输出错误，非传输截断）
  当 冲刷累积的工具参数
  那么 仍返回 `ProviderError::BadFrame`，且可重试判定为假——重试只会重复同一个坏输出

场景: 截断判别在两个适配器上是同一份实现
  标签: critical
  测试:
    过滤: test_tool_args_flush_verdict_is_single_source
  层级: 单元
  假设 chat-completions 与 Anthropic 两个适配器各自的流解析
  当 检查工具参数冲刷的判定入口
  那么 两者共用同一判别函数（截断 vs 畸形的判据只有一处定义，不得各写一份）

### Rule: provider-request-body — 请求体构造

场景: system 首条不丢 等 6 项见证
  标签: critical
  测试:
    过滤: test_all_adapters_serialize_system_90
    过滤: test_consecutive_plain_user_messages_merge_into_single_user_message
    过滤: test_parallel_tool_results_merge_into_single_user_message
    过滤: test_user_run_order_preserved_around_tool_result
    过滤: test_tool_messages_map_to_anthropic_blocks
    过滤: test_tool_result_wire_shape
    过滤: test_assistant_tool_calls_wire_shape
    过滤: test_pass_through_existing_anthropic_tool
    层级: 单元
  假设 system 首条不丢：一条以 system 开头的消息序列；连续普通用户消息合并：live 提示后面跟着一串尾部追加的普通用户消息；并行工具结果合进一条 user 消息：一轮并行工具调用；user run 顺序在工具结果周围保持：`[user, tool]` 这种形态（052 剪枝公告后会留下这种形态）；工具消息映射为 anthropic 块：assistant 的 tool_calls 与 role:"tool" 结果；已具 anthropic 形状的工具透传：调用方已经给了 `{name, input_schema}` 形状的工具
  当 system 首条不丢：各家适配器序列化；连续普通用户消息合并：构造 anthropic 请求；并行工具结果合进一条 user 消息：构造请求；user run 顺序在工具结果周围保持：构造请求；工具消息映射为 anthropic 块：构造请求；已具 anthropic 形状的工具透传：翻译
  那么 以下各条同时成立：
    - system 首条不丢：没有任何一家静默丢掉 system 提示（deepseek/openai 作为 role:system 消息，anthropic 走 顶层 system）
    - 连续普通用户消息合并：它们合并成单条 user 消息（Messages API 要求角色交替，否则 400）
    - 并行工具结果合进一条 user 消息：全部 tool_result 块落在**同一条** user 消息里
    - user run 顺序在工具结果周围保持：合并后的消息保持原顺序：user、assistant(tool_use)、user(result)
    - 工具消息映射为 anthropic 块：assistant 的调用变成 tool_use 块、结果变成 tool_result 块；thinking 模式的推理文本逐字 序列化（136 的回放字段），tool_result 的 wire 形状带 `role` 与 `tool_call_id`
    - 已具 anthropic 形状的工具透传：原样透传，不二次包装

场景: parts 面的 user 消息加入合并段 等 6 项见证
  测试:
    过滤: test_anthropic_parts_user_joins_pending_run
    过滤: test_anthropic_image_tool_result_has_no_empty_text_block
    过滤: test_anthropic_plain_text_session_bytes_unchanged
    过滤: test_normal_request_marker_last_190
    过滤: test_normal_request_marker_last_90
    过滤: test_skip_cache_write_no_message_marker_190
    过滤: test_skip_cache_write_no_message_marker_94
    过滤: test_plan_breakpoints_few_messages_no_marker
    过滤: test_static_core_cache_control_90
    过滤: test_tools_breakpoint_on_last_tool_96
    过滤: test_thinking_block_never_marked
    过滤: test_anthropic_default_max_tokens_uses_capability
    过滤: test_explicit_max_tokens_passthrough
    过滤: test_max_tokens_default_semantic_split
    过滤: test_max_tokens_default_semantic_split_103
    过滤: test_max_tokens_serialized
    过滤: test_no_anthropic_independent_summary_cap
    过滤: test_effort_level_mapping_135
    过滤: test_openai_effort_max_maps_to_high_84
    过滤: test_openai_runtime_effort_override_reaches_wire
    过滤: test_anthropic_runtime_effort_resets_latch
    过滤: test_anthropic_body_matches_latched_effort_snapshot
    过滤: test_anthropic_thinking_budget_effort_ladder_138
    过滤: test_effort_latch_flip_rejected_135
    层级: 单元
  假设 parts 面的 user 消息加入合并段：一条 parts 面的 user 消息（上传的图像）后面跟着尾部注入的普通 user；图像工具结果不合成空文本块：一条 parts 面工具消息其纯文本内容为 None；纯文本会话字节不变：一个不含图像 parts 的会话；缓存断点：普通请求、skip_cache_write 请求、非 system 消息少于两条的请求、静态 core 段、工具表、 tool_result 消息；max_tokens 解析：未配置、显式配置、以及走 compaction 摘要的请求；effort 映射与运行期覆盖：默认档（不上线）、显式档、`max` 档、构造后运行期改档、锁定后再改档
  当 parts 面的 user 消息加入合并段：构造请求；图像工具结果不合成空文本块：构造请求；纯文本会话字节不变：构造请求；缓存断点：构造请求；effort 映射与运行期覆盖：构造请求
  那么 以下各条同时成立：
    - parts 面的 user 消息加入合并段：parts 消息加入待合并段，合并后首条为 user 且首块为 text
    - 图像工具结果不合成空文本块：只有 image 一个块，绝不合成 `text:""`（Messages API 拒绝空文本块）
    - 纯文本会话字节不变：与 181 之前逐字节相同（零扰动的回归）；零调用的工具公告映射成一条 assistant 消息
    - 缓存断点：普通请求的消息级断点恰一个、落在最后一条消息的最后内容块；skip_cache_write 一个消息级 断点都不放；消息不足两条不放；身份头不缓存而静态 core 带 1h TTL 的 cache_control；工具表 断点带 ephemeral 无 TTL；tool_result 消息从不被标记（只标记文本块）
    - max_tokens 解析：未配置时从能力表解析（anthropic 128K），显式值原样透传，摘要上限归 core 单源—— 适配器里不存在独立的 20k 常量
    - effort 映射与运行期覆盖：默认档省略参数（避免无该参数的端点拒收）；`max` 在 OpenAI wire 上饱和成 `high`； 运行期改档只影响下一请求；改档会重置锁定与预热状态；锁定后翻档被拒并报 flip； anthropic 的思考预算按档位阶梯表，None 与 Medium 保持旧值；请求体用的是锁定时的同一份 effort 快照而不是第二次读取

场景: 重试次数语义 等 5 项见证
  测试:
    过滤: test_max_retries_zero_still_attempts
    过滤: test_max_retries_one_allows_one_retry_95
    过滤: test_429_exponential_backoff_80
    过滤: test_openai_429_retries_with_backoff_91
    过滤: test_openai_429_retries_with_backoff_95
    过滤: test_anthropic_retries_exhausted_errors_95
    过滤: test_anthropic_breaker_opens_and_fast_fails_108
    过滤: test_anthropic_auth_error_does_not_trip_breaker_108
    过滤: test_auth_error_does_not_open_circuit_108
    过滤: test_body_failure_after_200_counts_toward_the_breaker
    过滤: test_clean_body_still_resets_the_breaker
    过滤: test_deepseek_request_body_image_free
    过滤: test_deepseek_request_strips_content_parts
    过滤: test_openai_user_parts_project_to_image_url
    过滤: test_openai_tool_image_splits_to_user_message
    过滤: test_openai_multi_image_tool_results_keep_tool_block_contiguous
    过滤: test_openai_projection_strips_internal_parts_field
    过滤: test_cache_key_clamped
    过滤: test_warmup_status_observable
    过滤: test_warmup_passes_strict_endpoint_100
    过滤: test_warmup_prefix_alignment_tool_tail
    过滤: test_warmup_request_prefix_is_legal
    过滤: test_warmup_degrades_without_legal_prefix_no_panic
    过滤: test_warmup_no_legal_prefix_degrades_116
    过滤: test_warmup_not_breaker_gated_111
    过滤: test_warmup_prefix_docs_note_cost
    过滤: test_failed_warmup_releases_latch_for_config_retry
    过滤: test_anthropic_warm_up_invoked_production_94
    过滤: test_is_warmed_up_removed
    层级: 集成
  假设 重试次数语义：`max_retries` 分别 0 / 1；连续 429；持续失败；认证失败；200 之后读体失败仍计入熔断：一次读体失败、一次读体干净结束；DeepSeek 请求体无图像词汇：任何会话形态（含在支持位关闭后恢复的图像会话）；OpenAI 图像投影：parts 面 user 消息、图像工具结果、一批含两张图像的两个工具结果、以及一个内部 parts 字段；预热与锁定：一个严格校验请求体的端点；工具优先的 resume 形状；一个没有 user 消息的会话； 一次失败预热；以及生产装配
  当 重试次数语义：派发；200 之后读体失败仍计入熔断：记录熔断结果；DeepSeek 请求体无图像词汇：构造 DeepSeek 请求；OpenAI 图像投影：构造 OpenAI 请求；预热与锁定：预热
  那么 以下各条同时成立：
    - 重试次数语义：0 仍派发一次并上浮真实错误（不合成「重试耗尽」）；1 派发两次；429 经共享退避重试后成功； 持续失败打开熔断并后续快速失败；认证失败不开熔断（永久客户端错误）
    - 200 之后读体失败仍计入熔断：前者计入失败；后者仍算成功（否则新记账会在健康请求上打开熔断）
    - DeepSeek 请求体无图像词汇：序列化结果里不出现 image 或 content-parts 词汇——两条能力位旁路都被堵住
    - OpenAI 图像投影：user parts 投影成 image_url data-URL；工具结果是文本时留在 tool 消息、带图像时拆成 紧随其后的 user 消息——**且多个图像工具结果时拆分落在整个 tool 块结束之后**（2026-10-31 事故：插在 tool 消息之间会切断 tool 块，上游 400 并毒化后续每个回合）；内部 `content_parts` 字段被剥除；缓存键在上限处截断
    - 预热与锁定：状态可从外部观测（NotWarmed → Warmed）；严格端点只因 body 满足官方互斥条件才回 200； 预热与真实请求在 system 块与工具表上逐字节相同；预热请求前缀合法（reload 面的预热请求同样）； 无合法非空前缀时不派发、不 panic、状态降级为 Failed；预热不受熔断器门控；失败预热释放锁定 以便用户改配置后重试；生产路径真的会调用预热；`is_warmed_up`/`latch_snapshot` 这些死面已删且 守卫阻止其回流

### Rule: provider-timeout — 空闲超时与读取背压

场景: 三家共享同一空闲超时包装（critical）
  标签: critical
  测试:
    过滤: test_idle_timeout_family_91
    过滤: test_idle_timeout_family_95
    过滤: test_idle_timeout_family_guard_216
    过滤: test_openai_stream_idle_timeout_default_216
    过滤: test_stream_read_timeout_backstop_exceeds_idle_window
    层级: 守卫
  假设 三个适配器的 stream_chat 尾部
  当 结构扫描并实测
  那么 三家的流都用共享的 `with_idle_timeout` 包装（裸读即红）；一条不再产数据的连接会以超时 结束流；配置默认值就是 crate 级共享常量（三家一个值）；读体背压上限推导为 `request_timeout + 空闲窗`

### Rule: provider-proxy — 代理接线

场景: 代理计划装配
  测试:
    过滤: test_apply_without_plan_builds
    过滤: test_apply_with_http_and_socks_plans_builds
    过滤: test_proxy_plan_is_direct_without_config_or_env
    过滤: test_provider_client_uses_proxy
    层级: 集成
  假设 无计划、http 计划与 socks 计划、空配置与空环境、以及一个真实代理
  当 构建客户端
  那么 无计划时正常构建；两种计划都能构建；空配置空环境产出直连（计划构建器绝不凭空发明代理）； 有代理时请求真的经代理出去

### Rule: provider-reduce — 超长归约

场景: PTL 形状解析出 used 与 limit 等 4 项见证
  标签: critical
  测试:
    过滤: test_anthropic_ptl_shape_parses_used_and_limit
    过滤: test_openai_ptl_shape_parses_used_and_limit
    过滤: test_non_400_never_classifies_ptl
    过滤: test_non_ptl_400_stays_upstream
    过滤: test_context_length_exceeded_code_classifies_without_numbers
    过滤: test_ptl_takes_precedence_over_oversize_anchors
    过滤: test_request_too_large_typed_reduction
    层级: 单元
  假设 PTL 形状解析出 used 与 limit：anthropic 的 `prompt is too long: N tokens > M maximum tokens` 与 OpenAI 的对应措辞；只有真 400 才算 PTL：一个 PTL 形状的 body 出现在 500；一个 400 但措辞是别的字段问题；以及一个带错误码但没有 数字的 400；PTL 优先于体积锚点：一个 PTL body 里恰好也提到了体积上限；体积超限归为 RequestTooLarge：400/413 body 带着超限措辞（各家厂商）
  当 PTL 形状解析出 used 与 limit：归约；只有真 400 才算 PTL：归约；PTL 优先于体积锚点：归约；体积超限归为 RequestTooLarge：归约
  那么 以下各条同时成立：
    - PTL 形状解析出 used 与 limit：两家的 used 与 limit 都被解析出来（归约层靠这对数字决定要压多少）
    - 只有真 400 才算 PTL：500 保持 Upstream；非 PTL 的 400 也保持 Upstream 并点名出错字段；只有确属 PTL 的 400 才 归为 PromptTooLong
    - PTL 优先于体积锚点：仍归为 typed PromptTooLong（token 缺口由压缩层负责，不是体积问题）
    - 体积超限归为 RequestTooLarge：归为 RequestTooLarge 且 status 逐字保留

### Rule: provider-anthropic-image — Anthropic 图像块

场景: 图像工具结果成块 等 2 项见证
  测试:
    过滤: test_anthropic_tool_result_image_block
    过滤: test_anthropic_usage_mapping_93
  假设 图像工具结果成块：一个带图像的工具结果；usage 映射：一条 Anthropic 流的 usage 三元组
  当 图像工具结果成块：构造请求；usage 映射：映射
  那么 以下各条同时成立：
    - 图像工具结果成块：该结果序列化成 tool_result 块，其内是 image 块（不塞进文本）
    - usage 映射：input / cache_read / output 三项按官方语义对应（缓存命中单独一列，不与 input 相加）

### Rule: client-identity-headers — 客户端身份头

场景: 配置身份后三家适配器都发送 UA 与会话头
  测试:
    过滤: test_openai_sends_configured_identity_headers
    过滤: test_deepseek_sends_configured_identity_headers
    过滤: test_anthropic_sends_configured_identity_headers
  层级: 集成
  假设 三家适配器各自配置 `user_agent = "shadow-test/1.0"` 与 `session_header = "x-opencode-session"`，请求携带 session id `s1`
  当 发起一次流式请求并抓取请求头
  那么 三家请求都携带 `User-Agent: shadow-test/1.0` 与 `x-opencode-session: ses_s1`

场景: 未配置身份时不发送身份头
  测试:
    过滤: test_openai_without_identity_config_sends_no_identity_headers
    过滤: test_deepseek_without_identity_config_sends_no_identity_headers
    过滤: test_anthropic_without_identity_config_sends_no_identity_headers
  层级: 集成
  假设 三家适配器分别未配置 `user_agent` 与 `session_header`（Anthropic 含 warm-up 请求）
  当 发起一次流式请求并抓取每个请求头
  那么 每个请求都不携带 `User-Agent`，也不携带 `x-opencode-session`（既有 wire 形状不变）

场景: 会话头按请求取值且重试稳定
  测试:
    过滤: test_openai_session_header_stable_across_retries
    过滤: test_openai_session_header_follows_each_request
    过滤: test_session_header_omitted_without_session_id
  层级: 集成
  假设 首次请求返回 429 后重试成功；两个连续请求携带不同 session id；配置了会话头但请求没有 session id
  当 抓取每次尝试的请求头
  那么 同一请求的重试使用同一头值；两个会话的值不同；没有 session id 时不发送会话头（不发明临时 id）

场景: 头注入点是单源
  测试:
    过滤: test_apply_user_agent_is_the_single_application_point
    过滤: test_apply_session_header_needs_both_halves
    过滤: test_session_header_value_uses_the_documented_shape
  层级: 单元
  假设 三家适配器的构造点；配置会话头但请求没有 session id / 配置 session id 但没有头名 / 两者都有
  当 检查头部注入入口并构造一次请求
  那么 三家都经同一个 `identity::apply_user_agent` 注入 UA 且各自不再保留自己的注入块；会话头只有两半都在时才出现，值形状是 `ses_<id>`

场景: 请求留痕带上会话身份
  测试:
    过滤: test_request_report_carries_the_conversation_identity
  层级: 单元
  假设 请求携带 session id；同一适配器上的请求不带 session id
  当 生成 provider 请求的 debug 留痕
  那么 留痕的 `session` 字段是当时的会话 id；缺席时该字段显式写 `none`（不省略，operator 才能看出内部请求丢了身份）
