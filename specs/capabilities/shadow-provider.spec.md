spec: capability
name: "shadow-provider"
tags: [capability]
satisfies: [REQ-SHADOW-007, REQ-SHADOW-021, REQ-SHADOW-025]
---

## 意图

Provider 适配（DeepSeek/OpenAI/Anthropic）的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-004-provider-deepseek -->
### Rule: deepseek-stream — DeepSeek 流式

场景: 流式请求成功（critical）
  标签: critical
  测试:
    过滤: test_deepseek_streaming_request
    层级: 集成
  假设 DeepSeek API key 已配置且模型为 `deepseek-v4-flash`
  当 发起流式请求
  那么 返回流式文本块且 usage 含 `prompt_cache_hit_tokens` 与 `prompt_cache_miss_tokens`

场景: 能力模型驱动核心
  测试:
    过滤: test_capability_model_drives_loop
    层级: 单元
  假设 同一 core 挂载 DeepSeek 能力对象
  当 主循环处理请求
  那么 core 仅依据 `controlMethod` 等能力字段决策，无厂商分支

<!-- 来源: shadow-004-provider-deepseek -->
### Rule: provider-reliability — 可靠性

场景: 429 退避重试成功
  测试:
    过滤: test_429_exponential_backoff
    层级: 单元
  假设 provider 先返回 `429` 错误再返回 200
  当 发起请求
  那么 自动重试且最终成功，重试间隔含退避

场景: 401 认证失败
  测试:
    过滤: test_401_auth_failure
    层级: 单元
  假设 API key 无效
  当 发起请求
  那么 返回认证错误且不重试

场景: 凭据解析顺序
  测试:
    过滤: test_credential_resolution_order
    层级: 单元
  假设 环境变量与 auth 文件均配置了 API key
  当 解析凭据
  那么 环境变量优先于 auth 文件（[004 修订 2026-09-25 评审 PR-1] keyring 腿已退役）

场景: 凭据不落日志
  测试:
    过滤: test_credential_not_in_logs
    层级: 单元
  假设 已配置 API key
  当 检查会话事件流与日志
  那么 不存在 key 明文

场景: 非 Responses API
  测试:
    过滤: test_no_responses_api
    层级: 单元
  假设 shadow-provider 代码
  当 检索 `/v1/responses` 端点
  那么 不存在对应实现

场景: prompt-too-long 类型化归约（004 修订 2026-09-02）
  测试:
    过滤: test_prompt_too_long_typed_error
    层级: 单元
  假设 上游返回 prompt-too-long 类 400（三家适配器各形态）
  当 错误归约
  那么 产出 `PromptTooLong { used, limit }` 类型且非该类 400 仍归约 `Upstream`

场景: prompt-too-long 不计熔断（004 修订 2026-09-02 b5a00b6 评审）
  测试:
    过滤: test_backoff_is_permanent_client_error_verdicts
    层级: 单元
  假设 上游返回 prompt-too-long 类 400
  当 判定永久客户端错误
  那么 `PromptTooLong` 判为永久错误不计熔断（与其 400 祖先同判）

场景: 截断 PTL 正文归约不 panic（004 修订 2026-09-02 b5a00b6 评审）
  测试:
    过滤: test_truncated_body_ending_at_anchor_does_not_panic
    层级: 单元
  假设 错误正文恰终于识别锚串（截断或代理化）
  当 错误归约
  那么 产出无数字 `PromptTooLong`（走回退路径）且过程零 panic

<!-- [004 修订 2026-09-25 评审 PR-3] 「模型目录离线缓存」场景随 deepseek::model_catalog
     死面退役删除（155 行零生产入口，025 纪律不留零调用 API）；req-021 语料的目录条款
     偏差另行呈报需求层处置，不在本合约内私改。 -->

<!-- 来源: shadow-004-provider-deepseek（场景按 provider 分列） -->
### Rule: base-url-override — 端点地址可配置覆盖默认
<!-- lint-ack: verification-metadata-suggestion — 场景绑定的测试是纯配置字段断言（单元），无真实外部 I/O；「端点」字样触发启发式误报 -->
场景: 配置的 base_url 覆盖 DeepSeek 默认端点
  标签: critical
  测试:
    过滤: test_provider_base_url_config_overrides_default
    层级: 单元
  假设 shadow.toml 写有 provider.deepseek.base_url
  当 CLI 构建 DeepSeek 适配器配置
  那么 该值进入端点字段且未配置时保持 https://api.deepseek.com/v1
<!-- 来源: shadow-004-provider-deepseek -->

场景: 配置的 base_url 覆盖 OpenAI 兼容默认端点
  标签: critical
  测试:
    过滤: test_provider_base_url_config_overrides_default
    层级: 单元
  假设 shadow.toml 写有 provider.openai.base_url
  当 CLI 构建 OpenAI 兼容适配器配置
  那么 该值进入端点字段且未配置时保持 https://api.openai.com/v1
<!-- 来源: shadow-021-provider-openai -->

场景: 配置的 base_url 覆盖 Anthropic 默认端点
  标签: critical
  测试:
    过滤: test_provider_base_url_config_overrides_default
    层级: 单元
  假设 shadow.toml 写有 provider.anthropic.base_url
  当 CLI 构建 Anthropic 适配器配置
  那么 该值进入端点字段且未配置时保持 https://api.anthropic.com
<!-- 来源: shadow-028-provider-anthropic -->

<!-- 来源: shadow-021-provider-openai -->
### Rule: openai-chat — Chat Completions

场景: 流式请求成功（critical）
  标签: critical
  测试:
    过滤: test_openai_chat_completions_stream
    层级: 集成
  假设 OpenAI 兼容 API key 已配置
  当 经 `/chat/completions` 发起流式请求
  那么 返回流式文本块且退出码为 0

场景: 非 Responses API
  测试:
    过滤: test_openai_no_responses_api
    层级: 单元
  假设 shadow-provider 代码
  当 检索 `/v1/responses` 端点
  那么 不存在对应实现

场景: OpenAI 兼容 API-key 认证
  测试:
    过滤: test_openai_compat_api_key_auth
    层级: 集成
  假设 OpenAI 兼容 API key 已配置
  当 认证并发起请求
  那么 返回 200 且凭据解析顺序为环境变量优先于 auth 文件

<!-- 来源: shadow-021-provider-openai -->
### Rule: openai-cache — 缓存

场景: prompt_cache_key 路由
  测试:
    过滤: test_prompt_cache_key_routing
    层级: 单元
  假设 宽容端点（未拒绝过注入参数）
  当 发起请求
  那么 请求携带 `prompt_cache_key`（clamp 到 64 字符）与 `prompt_cache_retention: "24h"`，且前缀为精确全自动缓存（最小可缓存 `1024` tok）

场景: 严格端点参数拒绝自适应剥离
  测试:
    过滤: test_openai_rejected_param_strips_retries_and_sticks
    层级: 单元
  假设 端点以 400 拒绝且错误体点名注入的可选参数
  当 适配器识别点名
  那么 记录（端点，模型）能力并上抛类型化信号；重试请求不含被拒参数且保留其余参数

场景: 参数能力按端点与模型二元组隔离
  测试:
    过滤: test_openai_stripped_param_capability_is_model_scoped
    层级: 单元
  假设 模型 A 在某端点被点名拒绝
  当 同端点的模型 B 发起请求
  那么 模型 B 仍携带全部注入参数（能力不跨模型连坐）

场景: 双参数连续拒绝有界收敛
  测试:
    过滤: test_openai_double_rejection_converges_without_loop
    层级: 单元
  当 两个可选参数先后被点名拒绝
  那么 每次发现剥离一个参数，至多两次修正后请求为裸形且成功（循环受参数数约束）

场景: 非点名 400 不触发剥离
  测试:
    过滤: test_openai_unnamed_400_stays_upstream_error
    层级: 单元
  假设 400 错误体未点名任何注入参数
  当 适配器处理
  那么 按普通上游错误上浮，绝不盲剥参数重试

场景: usage 度量映射
  测试:
    过滤: test_usage_metric_mapping
    层级: 单元
  假设 provider 返回 usage
  当 解析
  那么 命中 token 取自 `usage.prompt_tokens_details.cached_tokens`

场景: 能力模型填充
  测试:
    过滤: test_openai_capability_model
    层级: 单元
  假设 OpenAI 能力对象挂载到 core
  当 主循环读取能力
  那么 `controlMethod`=automatic 且 `warmUpSupported`=false

<!-- 来源: shadow-021-provider-openai -->
### Rule: inference-control — 推理控制

场景: Effort 档位映射
  测试:
    过滤: test_effort_level_mapping
    层级: 单元
  假设 配置 Effort 为 `high`
  当 发起请求
  那么 provider 请求携带对应推理参数且 CLI 优先于配置

场景: fast 模式门闩纪律
  测试:
    过滤: test_fast_mode_latch
    层级: 单元
  假设 会话内切换 `fast` mode
  当 检查请求字节
  那么 变更遵循门闩纪律且破缓存归因可诊断

场景: thinking 门闩纪律
  测试:
    过滤: test_thinking_latch
    层级: 单元
  假设 会话内切换 `thinking` 配置
  当 检查请求字节
  那么 变更遵循门闩纪律且破缓存归因可诊断

场景: 无效 Effort 档位拒绝
  测试:
    过滤: test_invalid_effort_rejected
    层级: 单元
  假设 配置一个未定义的 Effort 档位
  当 解析
  那么 返回无效配置错误

<!-- 来源: shadow-028-provider-anthropic -->
### Rule: breakpoint-layout — 断点布局

场景: 静态核心断点（critical）
  标签: critical
  测试:
    过滤: test_static_core_cache_control
    层级: 单元
  假设 Anthropic 适配器挂载
  当 构建请求
  那么 system 静态核心带 `cache_control` 且身份头不缓存（最小可缓存 `1024` tok）

场景: marker 落点正确
  测试:
    过滤: test_normal_request_marker_last
    层级: 单元
  假设 一轮请求
  当 放置消息级 marker
  那么 恰一个 marker 落最后一条消息末块且不落 thinking 块

场景: skipCacheWrite 不放消息级 marker
  测试:
    过滤: test_skip_cache_write_no_message_marker
    层级: 单元
  假设 启用 `skipCacheWrite`
  当 构造请求
  那么 messages 数组所有块均无 `cache_control` 且布局至多声明静态核心与工具两断点

<!-- 来源: shadow-028-provider-anthropic -->
### Rule: warmup — 预热

场景: max_tokens:0 预热
  测试:
    过滤: test_max_tokens_zero_warmup
    层级: 集成
  假设 需预热静态前缀
  当 发起预热请求
  那么 请求带 `max_tokens:0` 且断点打共享前缀末

场景: 预热配置一致
  测试:
    过滤: test_warmup_config_consistency
    层级: 单元
  假设 预热请求已发出
  当 后续正常请求
  那么 thinking / effort 配置与预热一致且 `latch` 未翻转

<!-- 来源: shadow-028-provider-anthropic -->
### Rule: reliability — 可靠性

场景: usage 度量映射
  测试:
    过滤: test_anthropic_usage_mapping
    层级: 单元
  假设 provider 返回 usage
  当 解析
  那么 命中 token 取自 `cache_read_input_tokens` 且创建取自 `cache_creation_input_tokens`

场景: 能力模型填充
  测试:
    过滤: test_anthropic_capability_model
    层级: 单元
  假设 Anthropic 能力对象挂载到 core
  当 主循环读取能力
  那么 `controlMethod`=explicit 且 `warmUpSupported`=true

场景: 预热失败回退
  测试:
    过滤: test_warmup_failure_fallback
    层级: 单元
  假设 预热请求失败
  当 处理
  那么 回退到无预热请求且失败经诊断面可见（[028 修订 2026-09-25 评审 PR-2] `provider_warmup`
    调试报告 + tracing 警告；原「错误进入事件流」在 Provider trait 单 `Result` 出口下不可能
    成立，文本归真），回合继续；无合法前缀的零派发降级（无 user 消息可收尾）同走该诊断面
    （[028 修订 2026-09-25 复审 F-1]：降级为携带原因的 `InvalidRequest` Err，状态仍
    `Failed`，PR-2「不静默」在该臂闭环）

场景: 生产路径预热失败产出诊断信号
  测试:
    过滤: test_warmup_failure_reports_diagnostic
    层级: 单元
  假设 生产 `stream_chat` 路径上预热请求被真实端点拒绝且已挂接 debug sink
  当 后续正常请求照常发出并完成
  那么 流正常返回且 sink 收到 `provider_warmup` 失败报告（状态经公共 `warmup_status()` 取，
    非静默吞错）

场景: 断点超限降级
  测试:
    过滤: test_breakpoint_over_limit
    层级: 单元
  假设 断点数量超过 4
  当 构建请求
  那么 降级到受限断点布局且不破坏前缀

<!-- 来源: shadow-036-m1r3-credential-resume -->
### Rule: auth-file-missing-key — auth 文件缺失键报错

场景: auth 文件缺 api_key 报错（critical）
  标签: critical
  测试:
    过滤: test_auth_file_missing_key_errors
    层级: 单元
  假设 auth 文件存在且内容为 `foo = 1`
  当 调用 AuthFileStore::get
  那么 返回 `AuthFileMissingKey` 错误且不返回 None

场景: api_key 类型错误报错
  测试:
    过滤: test_auth_file_wrong_type_errors
    层级: 单元
  假设 auth 文件存在且内容为 `api_key = 123`
  当 调用 AuthFileStore::get
  那么 返回 `AuthFile` 错误且不返回 None

场景: auth 文件不存在回退 env
  测试:
    过滤: test_auth_file_absent_falls_back_env
    层级: 单元
  假设 auth 文件路径不存在且 env 变量已设置
  当 调用 CredentialResolver::resolve
  那么 返回 env 中的 key

<!-- 来源: shadow-036-m1r3-credential-resume -->
### Rule: resume-full-history — resume 完整历史

场景: resume 恢复完整消息历史（critical）
  标签: critical
  测试:
    过滤: test_resume_restores_full_message_history
    层级: 集成
  假设 会话 JSONL 含 UserPrompt、assistant 文本、tool_call、tool_result 事件
  当 以该会话 id 调用 `seed_from_session`
  那么 恢复后的消息序列包含 assistant 与 tool 消息且顺序与 JSONL 一致

场景: 续轮 wire prefix 与原始会话一致
  测试:
    过滤: test_resume_preserves_wire_prefix
    层级: 集成
  假设 原始会话第 N 轮已完成且记录其请求前缀
  当 以 `--resume` 发起第 N+1 轮
  那么 第 N+1 轮请求的 wire prefix 与原始会话第 N 轮结尾前缀逐字节相同

场景: resume 不产生重复 UserPrompt
  测试:
    过滤: test_resume_no_duplicate_user_prompt
    层级: 集成
  假设 会话 JSONL 含一条 UserPrompt 事件
  当 以该会话 id 调用 `seed_from_session`
  那么 恢复后的消息序列中该提示只出现一次

<!-- 来源: shadow-036-m1r3-credential-resume -->
### Rule: credential-single-chain — 凭据链路单源

场景: CLI 委托 CredentialResolver
  测试:
    过滤: test_cli_credential_chain_delegates_resolver
    层级: 集成
  假设 env 与 auth 文件均有值
  当 调用 CLI 的凭据解析路径
  那么 返回 env 的 key 且解析顺序只由 CredentialResolver 定义

<!-- 来源: shadow-037-m1r3-provider-wiring -->
### Rule: provider-selection — provider 按配置分发

场景: default=openai 构造 OpenAI 适配器（critical）
  标签: critical
  测试:
    过滤: test_build_provider_openai
    层级: 集成
  假设 配置 `default = "openai"` 且存在 OpenAI 兼容的 key
  当 调用 `build_provider`
  那么 返回的 provider 模型名与 OpenAI 兼容端点一致且启动不报错

场景: default=anthropic 构造 Anthropic 适配器
  测试:
    过滤: test_build_provider_anthropic
    层级: 集成
  假设 配置 `default = "anthropic"` 且存在 Anthropic key
  当 调用 `build_provider`
  那么 返回的 provider 为 Anthropic 适配器且启动不报错

场景: 未配置时默认 deepseek
  测试:
    过滤: test_build_provider_default_deepseek
    层级: 集成
  假设 无 default 配置
  当 调用 `build_provider`
  那么 返回 DeepSeekProvider

场景: 未知 provider 报错
  测试:
    过滤: test_build_provider_unknown_errors
    层级: 集成
  假设 配置 `default = "groq"`
  当 调用 `build_provider`
  那么 返回明确的错误且不启动

<!-- 来源: shadow-037-m1r3-provider-wiring -->
### Rule: sse-error-surfaced — SSE 异常帧可观测

场景: 帧解析失败产生错误（critical）
  标签: critical
  测试:
    过滤: test_openai_bad_frame_surfaces_error
    层级: 单元
  假设 流内注入非 JSON 的 data 帧
  当 解析该帧
  那么 返回 `BadFrame` 错误而非空结果

场景: 合法帧正常解析
  测试:
    过滤: test_shared_parser_text_and_usage_deepseek
    层级: 单元
  假设 data 帧为合法的 DeepSeek 聊天块
  当 解析该帧
  那么 返回对应的文本或工具调用块

场景: 错误事件进入事件流
  测试:
    过滤: test_sse_error_emits_event
    层级: 集成
  假设 provider 流中途出现坏帧
  当 AgentLoop 消费该流
  那么 事件流出现 `EventKind::Error` 且 turn 以错误结束而非空成功

<!-- 来源: shadow-037-m1r3-provider-wiring -->
### Rule: scripted-capability-configurable — ScriptedProvider 能力可注入

场景: 注入 OpenAI 能力
  测试:
    过滤: test_scripted_provider_configurable_capability
    层级: 单元
  假设 构造 ScriptedProvider 时注入 OpenAI 的 `ProviderCapability`
  当 读取 `capability()`
  那么 返回注入的能力而非 deepseek 默认值

场景: 默认能力仍为 deepseek
  测试:
    过滤: test_scripted_provider_default_capability
    层级: 单元
  假设 以默认方式构造 ScriptedProvider
  当 读取 `capability()`
  那么 返回 deepseek 能力

<!-- 来源: shadow-045-m1r4-provider-reliability -->
### Rule: streaming-never-aborted — 流式生成不被总超时切断

场景: 流动流超过 1 分钟不中止（critical）
  标签: critical
  测试:
    过滤: test_deepseek_flowing_stream_not_aborted_by_total_timeout
    层级: 集成
  假设 生成持续稳定输出超过 60 秒且每次 read 间隔 < 空闲阈值
  当 使用 `connect_timeout + read_timeout` 装配的 DeepSeek 客户端流式返回
  那么 流不被切断，整段输出完整返回

<!-- 来源: shadow-045-m1r4-provider-reliability -->
### Rule: max-tokens-forwarded — DeepSeek 转发输出上限

场景: DeepSeek 请求体含调用方 max_tokens（critical）
  标签: critical
  测试:
    过滤: test_deepseek_request_carries_max_tokens
    层级: 单元
  假设 ChatRequest.max_tokens = Some(512)
  当 构建 DeepSeek 请求体
  那么 请求体 JSON 含 `"max_tokens": 512`

<!-- 来源: shadow-045-m1r4-provider-reliability -->
### Rule: sse-parser-single-source — Chat-Completions SSE 解析单源且错误一致

场景: OpenAI 坏帧报 BadFrame（critical）
  标签: critical
  测试:
    过滤: test_openai_bad_frame_surfaces_error
    层级: 单元
  假设 流中出现非 JSON 数据帧
  当 parse 该帧
  那么 返回 `BadFrame` 错误而非静默空结果

场景: 非流响应被拒绝
  测试:
    过滤: test_non_stream_response_rejected
    层级: 单元
  假设 200 响应体无任何 `data:` 载荷
  当 parse 该流
  那么 返回明确错误（`BadFrame` 非流响应），不产生空成功

场景: 解析错误后流不再产出
  测试:
    过滤: test_sse_error_terminates_stream
    层级: 单元
  当 解析器已产生一个错误
  那么 后续 poll 返回结束而非继续产出块

场景: DeepSeek/OpenAI 共用同一解析实现
  测试:
    过滤: test_adapters_share_sse_parser
    层级: 单元
  当 检查实现
  那么 DeepSeek 与 OpenAI 解析路径来自同一函数（参数化 usage 映射），无重复副本
    （[045 修订 2026-09-25 复审 F-14] 家族成员由内容派生：凡生产段含引号端点字面量
    `"{}/chat/completions"` 的 `impl Provider for` 文件自动纳入并须有同级 sse.rs——
    第四适配器零登记受约束；引号字面量判定不含自由子串，文档注释提及不误扫非成员）

<!-- 来源: shadow-045-m1r4-provider-reliability -->
### Rule: circuit-breaker-resets — 熔断器 cooldown 重置

场景: cooldown 后单次失败不再立即重开（critical）
  标签: critical
  测试:
    过滤: test_breaker_resets_after_cooldown
    层级: 单元
  假设 熔断器已 open 且 cooldown 已过
  当 发生一次失败
  那么 不因残留计数立即重开

场景: 401 不触发容量熔断
  测试:
    过滤: test_auth_error_does_not_open_circuit
    层级: 单元
  当 连续发生 401 认证错误
  那么 熔断器不 open（或返回真实 Auth 错误而非 CircuitOpen）

<!-- 来源: shadow-045-m1r4-provider-reliability -->
### Rule: jitter-seed-variability — 重试抖动种子可变

场景: 不同种子实例抖动偏移不同
  测试:
    过滤: test_jitter_differs_across_instances
    层级: 单元
  假设 两个背压实例使用不同的注入种子
  当 以相同尝试计数计算 `jitter`
  那么 两实例的偏移值不同

<!-- 来源: shadow-045-m1r4-provider-reliability -->
### Rule: set-not-silent — 存储 set 不静默

场景: env/file 存储 set 返回明确错误
  测试:
    过滤: test_env_file_store_set_returns_explicit_error
    层级: 单元
  当 对 EnvCredential/AuthFileStore 调用 set
  那么 返回明确的不支持错误而非 `Ok(())`

<!-- 来源: shadow-054-m1r5-core-loop -->
### Rule: timeout-state-recoverable — 超时残态可恢复

场景: 工具执行段超时后下轮不再发孤立 tool calls（critical）
  标签: critical
  测试:
    过滤: test_timeout_clears_orphaned_tool_calls
    层级: 集成
  假设 整轮超时在工具执行段触发
  当 后续 run_turn 构建请求
  那么 请求不含无 tool_result 匹配的 tool_calls，且 provider 不因 400 拒绝

场景: 超时后 store 可通过 try_mutate 恢复内容
  测试:
    过滤: test_timeout_store_recoverable_via_mutate
    层级: 单元
  假设 超时残留 assistant_tool_calls 消息
  当 调用 try_mutate 修改其内容
  那么 成功且该消息可再次参与请求（不因 tool_calls 残留而不可恢复）

<!-- 来源: shadow-054-m1r5-core-loop -->
### Rule: empty-stream-errors — 空流不静默成功

场景: 空 provider 流返回错误（critical）
  标签: critical
  测试:
    过滤: test_empty_stream_returns_error
    层级: 集成
  假设 provider 返回空流（0 text + 0 tool_calls）
  当 run_turn 执行
  那么 返回 `LoopError::EmptyResponse` 且 push `Error` 事件，不 Ok(()) 不静默成功

场景: 空流 CLI --json 非零退出
  测试:
    过滤: test_empty_stream_cli_json_fails
    层级: 集成
  假设 provider 返回空流
  当 `shadow run --json` 执行
  那么 stdout 输出 `{"ok":false,...}` 且退出码非零

<!-- 来源: shadow-054-m1r5-core-loop -->
### Rule: is-first-semantics — 首轮语义按 usage 判定

场景: 首轮失败后次轮计入稳态统计正确（critical）
  标签: critical
  测试:
    过滤: test_failed_first_turn_not_misclassify_second
    层级: 单元
  假设 首轮 provider 错误（无 Usage 记录），次轮为真实首次请求且缓存冷
  当 记录次轮 TurnUsage
  那么 `is_first` 为 true（不计入稳态窗口）

<!-- 来源: shadow-054-m1r5-core-loop -->
### Rule: latch-fingerprint-live — latch 归因可达

场景: latch 翻转改变指纹使 LatchFlipped 可达（critical）
  标签: critical
  测试:
    过滤: test_latch_flip_attributed_latch_flipped
    层级: 单元
  假设 轮 A 未 latch、轮 B latch 后 wire 前缀改变
  当 attribute 归因两轮指纹
  那么 原因为 `LatchFlipped`（非落入 ServerSide/IdleGap）

<!-- 来源: shadow-054-m1r5-core-loop -->
### Rule: system-prompt-on-wire — 系统提示上到 wire

场景: project instructions 出现在 provider 请求（critical）
  标签: critical
  测试:
    过滤: test_project_instructions_in_request
    层级: 集成
  假设 配置了 project instructions 且通过 apply_project_instructions 设置
  当 build_request 构建请求
  那么 请求包含系统提示（messages 首条或 system 字段），且与指纹哈希字节一致

场景: 全部适配器序列化 system 字段（critical）
  标签: critical
  测试:
    过滤: test_all_adapters_serialize_system
    层级: 集成
  假设 ChatRequest 携带 system 提示且分别经 deepseek/openai/anthropic 适配器构建请求体
  当 各适配器序列化
  那么 三个请求体都包含系统提示（无任一适配器静默丢弃）

场景: 未设置系统提示时请求结构不变
  测试:
    过滤: test_no_system_prompt_request_shape
    层级: 单元
  假设 未设置系统提示
  当 build_request 构建请求
  那么 请求不含 system 消息/字段且不 panic

<!-- 来源: shadow-055-m1r5-provider-sse -->
### Rule: anthropic-ping-noop — ping 不打断工具流

场景: 工具块中流时 ping 不 flush 累积器（critical）
  标签: critical
  测试:
    过滤: test_anthropic_ping_keeps_tool_accumulator
    层级: 单元
  假设 已收到 content_block_start(tool_use) 与部分 input_json_delta
  当 收到 `{"type":"ping"}` 事件
  那么 工具累积器保留，流继续，后续 delta 仍拼接到同一 tool_use

<!-- 来源: shadow-055-m1r5-provider-sse -->
### Rule: anthropic-eof-flush — EOF 不丢工具调用

场景: EOF 中断 flush 遗留 tool_use（critical）
  标签: critical
  测试:
    过滤: test_anthropic_eof_flushes_pending_tool_use
    层级: 单元
  假设 content_block_delta 已收、content_block_stop 未收
  当 流 EOF（Ok(None)）
  那么 遗留 tool_use 被 emit 为工具调用（不静默丢失）

<!-- 来源: shadow-055-m1r5-provider-sse -->
### Rule: anthropic-bad-frame — 非 JSON data 帧报错

场景: 非 JSON data 帧返回 BadFrame（critical）
  标签: critical
  测试:
    过滤: test_anthropic_bad_json_frame_errors
    层级: 单元
  当 `data:` 帧内容为 `{"type":"content_block_delta",` （截断非法 JSON）
  那么 返回 `ProviderError::BadFrame`（不静默空成功）

场景: 共享与 anthropic 解析器坏帧行为一致（critical）
  标签: critical
  测试:
    过滤: test_parsers_bad_frame_behavior_consistent
    层级: 单元
  当 共享 chat-completions 解析器与 anthropic 解析器各收到等价非 JSON `data:` 帧
  那么 两者都返回 `ProviderError::BadFrame`（无任一静默吞帧）

<!-- 来源: shadow-055-m1r5-provider-sse -->
### Rule: usage-single-frame — Usage 单帧去重

场景: 双 usage 帧不双记 TurnUsage（critical）
  标签: critical
  测试:
    过滤: test_chat_completions_usage_dedup
    层级: 单元
  假设 流中收到两次带 usage 的帧（中流 cached_tokens + 最终 include_usage）
  当 parse_data 解析整流
  那么 至多 emit 一次 `Usage` chunk

<!-- 来源: shadow-055-m1r5-provider-sse -->
### Rule: frame-cap-always — 帧缓冲上限始终生效

场景: 有终止符的超大事件被拒（critical）
  标签: critical
  测试:
    过滤: test_sse_terminated_huge_event_capped
    层级: 单元
  当 单次写入超 4 MiB 且含终止符的 data 负载
  那么 返回帧超限错误而非全缓冲

<!-- 来源: shadow-055-m1r5-provider-sse -->
### Rule: missing-usage-surfaced — 缺 usage 帧上浮

场景: 能力声明需 usage 而流缺 usage → 报错（critical）
  标签: critical
  测试:
    过滤: test_missing_usage_error_surfaced
    层级: 集成
  假设 provider 能力声明需要 usage 且流结束未收到 usage 帧
  当 流解析结束
  那么 返回 `ProviderError::MissingUsage`（非静默零诊断）

<!-- 来源: shadow-055-m1r5-provider-sse -->
### Rule: content-with-tool-calls — 同帧文本不丢

场景: 同 chunk 带 content 与 tool_calls 时文本保留（critical）
  标签: critical
  测试:
    过滤: test_delta_content_with_tool_calls_preserved
    层级: 单元
  当 单个 delta 同时含 `content` 与 `tool_calls`
  那么 文本被 emit 且工具调用也被 emit（两者都不丢）

<!-- 来源: shadow-056-m1r5-provider-credential -->
### Rule: blank-credential-rejected — 空白凭据拒绝

场景: env 空白键回退下一来源（critical）
  标签: critical
  测试:
    过滤: test_env_whitespace_key_falls_through
    层级: 单元
  假设 `DEEPSEEK_API_KEY="   "` 且 auth file 含有效 key
  当 `EnvCredential::get` 解析 env 值并回退 auth file
  那么 env 空白被忽略，使用 auth file 的有效 key

场景: auth file 空 api_key 视为未配置（critical）
  标签: critical
  测试:
    过滤: test_auth_file_blank_key_treated_absent
    层级: 单元
  假设 auth file 含 `api_key = ""`（或空白）
  当 `AuthFileStore::get` 读取且无其他来源
  那么 返回未配置错误（非空 Bearer token 请求）

<!-- 来源: shadow-056-m1r5-provider-credential -->
### Rule: permanent-4xx-no-breaker — 永久 4xx 不触发熔断

场景: 404 模型不存在不打开熔断（critical）
  标签: critical
  测试:
    过滤: test_404_does_not_trip_circuit_breaker
    层级: 集成
  假设 配置不存在的模型 id
  当 连续请求均返回 404
  那么 错误为 `Upstream{status:404}` 而非 `CircuitOpen`（真因不被掩盖）

场景: 5xx/429 仍计失败触发熔断
  测试:
    过滤: test_5xx_still_trips_breaker
    层级: 集成
  假设 连续请求返回 500
  当 达到阈值
  那么 熔断打开返回 `CircuitOpen`

<!-- 来源: shadow-056-m1r5-provider-credential -->
### Rule: auth-file-error-surfaced — auth 文件错误上浮

场景: 坏 auth 文件显式报错（critical）
  标签: critical
  测试:
    过滤: test_from_auth_file_malformed_errors
    层级: 单元
  假设 auth 文件为坏 TOML 或 `api_key` 类型错误或缺失
  当 构建 provider（from_auth_file 路径）
  那么 返回配置错误（不静默降级为「无 API key 配置」）

<!-- 来源: shadow-056-m1r5-provider-credential -->
### Rule: retries-count-semantics — 重试次数语义正确

场景: max_retries=1 执行一次重试（critical）
  标签: critical
  测试:
    过滤: test_max_retries_one_allows_one_retry
    层级: 集成
  假设 `max_retries = 1`
  当 首次请求 429 后重试
  那么 发生 1 次重试（总 attempts = 2）

场景: 默认 max_retries=3 允许 3 次重试
  测试:
    过滤: test_default_max_retries_allows_three
    层级: 集成
  假设 使用默认 max_retries
  当 请求持续 429
  那么 在失败前发生 3 次重试

<!-- 来源: shadow-056-m1r5-provider-credential -->
### Rule: base-url-normalized — 全部适配器 base_url 尾斜杠归一

场景: deepseek/openai/anthropic 三适配器尾斜杠均归一（critical）
  标签: critical
  测试:
    过滤: test_all_adapters_base_url_normalized
    层级: 单元
  假设 base_url 以 "/" 结尾的三份配置：`https://api.deepseek.com/v1/`、`https://api.openai.com/v1/`、`https://api.anthropic.com/v1/`
  当 分别构造 deepseek、openai、anthropic 适配器请求 URL
  那么 三个 URL 均无 `//`（分别为 `/v1/chat/completions`、`/v1/chat/completions`、`/v1/messages`）

<!-- 来源: shadow-056-m1r5-provider-credential -->
### Rule: warm-up-wired — 预热能力真实接线

场景: 预热在生产路径被调用（critical）
  标签: critical
  测试:
    过滤: test_anthropic_warm_up_invoked_production
    层级: 集成
  假设 Anthropic 适配器 `warm_up_supported` 为 true
  当 首次会话请求前
  那么 `warm_up` 被调用（或能力位改为 false，二者择一，消除死路径）

<!-- 来源: shadow-080-m2-config-provider-reliability -->
### Rule: debug-redaction — 任何格式化路径不泄漏明文密钥

场景: Config Debug 输出不含明文 api_key（critical）
  标签: critical
  测试:
    过滤: test_config_debug_redacts_api_key
    层级: 单元
  假设 合并后的 Config 含 `provider.deepseek.api_key = "sk-secret-value"`
  当 `format!("{config:?}")`
  那么 输出不含 `sk-secret-value`（安全键以 redaction 标记呈现）

场景: ConfigLoader Debug 输出不含明文 api_key（负例）
  测试:
    过滤: test_config_loader_debug_redacts_api_key
    层级: 单元
  假设 global/project 层含 api_key
  当 `format!("{loader:?}")`
  那么 输出不含明文密钥（层内原始表同样脱敏）

场景: 既有脱敏输出不回归（负例）
  测试:
    过滤: test_redaction_output_consistent
    层级: 单元
  当 既有脱敏一致性用例运行
  那么 通过（Display/redacted_json 形状零变化）

<!-- 来源: shadow-080-m2-config-provider-reliability -->
### Rule: openai-reliability — 可靠性常数与 DeepSeek 对称

场景: 429 触发指数退避重试后成功（critical）
  标签: critical
  测试:
    过滤: test_openai_429_retries_with_backoff
    层级: 单元
  假设 mock 端点前两次回 429、第三次回 200 流
  当 `stream_chat` 执行
  那么 重试后成功返回流（单发即败的缺陷消除）

场景: 持续 5xx 打开熔断器（负例）
  测试:
    过滤: test_openai_circuit_breaker_opens_on_sustained_5xx
    层级: 单元
  假设 本地 stub HTTP 端点（进程内 TcpListener fixture）持续回 503
  当 连续 `stream_chat` 超过熔断阈值
  那么 熔断器打开、后续调用快速失败（不再每 turn 全额打挂端点）

场景: 并发流的重试尝试不累计熔断（2026-10-22 现场修订：10 秒 503 抖动同时杀死三个子代理）
  测试:
    过滤: test_openai_concurrent_transient_503_does_not_trip_breaker
    层级: 单元
  假设 四路并发 stream_chat 共享同一适配器，端点前八次回 503、之后回 200 流
  当 各路按退避重试
  那么 四路均恢复成功、熔断器保持关闭（熔断只计最终失败的派发周期，不计被重试的尝试）

场景: 401 不重试不开闸、404 不开闸（负例，对齐 DeepSeek 纪律）
  测试:
    过滤: test_openai_auth_and_404_do_not_trip_circuit
    层级: 单元
  假设 mock 端点分别回 401 与 404
  当 `stream_chat` 执行
  那么 401 立即 Auth 错误（零重试）、404 不开闸（配置类错误不污染熔断状态）

场景: effort=max 映射表饱和到合法档位不再 400（负例）
  测试:
    过滤: test_openai_effort_max_maps_to_high
    层级: 单元
  当 `EffortLevel::Max.reasoning_effort()` 求值（映射表
  `{Low→low, Medium→medium, High→high, Max→high}`）
  那么 返回 `high`（wire 值恒为 OpenAI 合法档位，`FromStr` 仍接受 `max`）

场景: DeepSeek 重试行为不回归（负例）
  测试:
    过滤: test_429_exponential_backoff
    层级: 单元
  当 DeepSeek 既有重试套件运行（`src/backoff.rs` 单源提升后）
  那么 `test_429_exponential_backoff`、`test_max_retries_one_allows_one_retry`、
  `test_404_does_not_trip_circuit_breaker`、`test_auth_error_does_not_open_circuit` 全通过
  并且 `ExponentialBackoff`/`CircuitBreaker` 自同一单源（无 per-adapter 拷贝）

<!-- 来源: shadow-080-m2-config-provider-reliability -->
### Rule: reload-baseline — 变更报告对照持久化基线

场景: 修技能后 reload 报告真实 diff（critical）
  标签: critical
  测试:
    过滤: test_reload_command_rebuilds_skill_and_agent_layers
    层级: 集成
  假设 首次 `reload` 建立基线后，修改一个 SKILL.md 并新增一个技能目录
  当 再次执行 `reload_cmd`
  那么 报告含 1 modified + 1 added，且 `prefix_rebuild` 预警按变更性质触发

场景: 首跑无基线记全部 added（负例）
  测试:
    过滤: test_reload_config_baseline_advances_on_apply
    层级: 集成
  假设 状态文件不存在且磁盘已有 2 个技能
  当 首次 `reload_cmd`
  那么 报告 2 added（空基线语义，不是 0/0/0 空转）

<!-- 来源: shadow-080-m2-config-provider-reliability -->
### Rule: skills-trust-gate — 信任门在调用点真实消费

场景: 未受信项目不发现项目 tier 技能（critical）
  标签: critical
  测试:
    过滤: test_none_global_dir_untrusted_collects_nothing
    层级: 单元
  假设 项目目录含 `.shadow/skills/x/SKILL.md` 且 `projectTrust` 为 false
  当 CLI 侧技能发现执行
  那么 项目 tier 技能不被发现（信任门生效；全局 tier 语义不变）

场景: 受信项目项目 tier 技能正常（负例）
  测试:
    过滤: test_project_skill_discovery
    层级: 单元
  假设 同目录但 `projectTrust` 为 true
  当 技能发现执行
  那么 项目 tier 技能正常进入清单（既有受信语义不回归）

<!-- 来源: shadow-084-m2-provider-idle-timeout-symmetry -->
### Rule: idle-timeout-family — 三适配器 idle timeout 家族完备

<!-- lint-ack: external-io-error-strength — 场景使用本地 127.0.0.1 TcpListener stub（项目既有 provider 测试纪律），无外部网络依赖 -->
场景: 三适配器挂起流均在配置超时内断流（critical）
  标签: critical
  测试:
    过滤: test_idle_timeout_family
    层级: 单元
  假设 三适配器（deepseek/openai/anthropic）各自的本地 stub 端点（127.0.0.1 TcpListener）接受请求后挂起不发字节，
    超时设 200ms:
    | 适配器    | 字段                     |
    | deepseek  | stream_idle_timeout      |
    | openai    | stream_idle_timeout      |
    | anthropic | stream_idle_timeout      |
  当 各自 `stream_chat` 后逐 chunk 消费
  那么 三面均在 2s 内以 `ProviderError::Upstream { status: 0 }` 家族错误结束流
  并且 错误消息含 `idle` 语义词（家族措辞单源）

场景: OpenAI 配置字段默认值与 deepseek 同构（critical）
  标签: critical
  测试:
    过滤: test_openai_stream_idle_timeout_default
    层级: 单元
  假设 模型名参数取固定值 m（任意合法模型名，断言与模型无关）
  当 `OpenAIProviderConfig::new` 以该参数构造
  那么 `stream_idle_timeout == STREAM_IDLE_TIMEOUT`（crate 级共享常数，三面同值）

场景: 家族结构守卫封死裸 parse_sse（critical）
  标签: critical
  测试:
    过滤: test_idle_timeout_family_guard
    层级: 单元
  当 `test_idle_timeout_family_guard` 守卫扫描三适配器 mod.rs 的 `stream_chat` 尾部
    （任一尾部移除 `with_idle_timeout` 包裹即触发）
  那么 守卫测试失败（家族完备是结构事实，未来第四适配器同样受约束）
  并且 错误消息指出缺失包裹的适配器名（stdout 可观测的守卫输出）

<!-- lint-ack: external-io-error-strength — 场景复用 deepseek 既有本地 stub 测试，无外部网络依赖 -->
场景: deepseek 既有 idle 语义不回归（负例）
  测试:
    过滤: test_deepseek_idle_timeout_ends_stalled_stream
    层级: 单元
  假设 deepseek 端点接受请求后挂起不发字节（本地 127.0.0.1 测试服务器），超时设 200ms
  当 `test_deepseek_idle_timeout_ends_stalled_stream` 运行
  那么 通过（超时语义与常数值不变；错误家族随共享单源 `with_idle_timeout` 保持 deepseek 既有 `Upstream` 映射，`stream idle` 措辞不变）

场景: 结构守卫运行（负例）
  测试:
    过滤: test_idle_timeout_family_guard
    层级: 单元
  当 守卫扫描三适配器源码 `stream_chat` 尾部
  那么 三面均经 `with_idle_timeout` 包裹（守卫通过；移除任一包裹后守卫失败）

场景: 三适配器既有行为零回归（负例）
  测试:
    过滤: test_openai_effort_max_maps_to_high
    层级: 单元
  当 `test_openai_effort_max_maps_to_high` 与 provider crate 既有全部测试运行
  那么 全部通过（新字段默认值不改变既有构造与流行为）

<!-- 来源: shadow-090-m3-anthropic-wire-contract -->
### Rule: ttl-wire-values — TTL 只发合法枚举值

场景: 静态 system 断点 TTL 序列化为 1h（critical）
  标签: critical
  测试:
    过滤: test_static_core_ttl_wire_value
    层级: 单元
  假设 一个带 system prompt 与工具表的 ChatRequest
  当 `build_body` 构造请求体
  那么 `body["system"]` cached core 块的 `cache_control` 为 `{"type":"ephemeral","ttl":"1h"}` 且不存在 `"3600s"` 字符串

场景: 默认断点不带 ttl 字段
  测试:
    过滤: test_tools_breakpoint_on_last_tool
    层级: 单元
  假设 同一请求
  当 `build_body` 构造请求体
  那么 工具表末工具与消息级 marker 的 `cache_control` 仅含 `{"type":"ephemeral"}`（无 `ttl` 键）

场景: TTL 类型禁止裸秒数序列化
  测试:
    过滤: test_cache_ttl_no_raw_seconds
    层级: 单元
  当 守卫扫描 anthropic/mod.rs 非测试源码
  那么 不存在 `format!("{ttl_seconds}s")` 或等价的秒数拼接 TTL 模式（TTL 只经 `CacheTtl` 枚举序列化）

<!-- 来源: shadow-090-m3-anthropic-wire-contract -->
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

<!-- 来源: shadow-090-m3-anthropic-wire-contract -->
### Rule: all-leading-system-preserved — 多 system 消息全量保真

场景: compact 后三条前导 system 全部到达 wire（critical）
  标签: critical
  测试:
    过滤: test_all_leading_system_messages_reach_wire
    层级: 单元
  假设 请求消息为 `[system "You are shadow.

Core", system "[compacted session summary]

...", system "[file state] read: a.rs", user "继续"]`
  当 `build_body` 构造请求体
  那么 `body["system"]` 含 4 个块（identity header + cached core + 摘要块 + file-state 块）且后两个块不带 cache_control
  并且 `body["messages"]` 恰含 1 条 user 消息（无任何 system 消息被静默丢弃）

场景: 单 system 现状零回归
  测试:
    过滤: test_static_core_cache_control
    层级: 单元
  假设 单条 system 前导的请求
  当 `build_body` 构造请求体
  那么 system blocks 形状与 028 基线一致（identity header 不缓存 + core 带 1h 断点）且 ttl 断言为 "1h"

场景: 无 system 前导零回归
  测试:
    过滤: test_no_system_message_still_places_marker
    层级: 单元
  假设 无 system 消息的请求
  当 `build_body` 构造请求体
  那么 `body["system"]` 不存在且消息级 marker 照常落位

<!-- 来源: shadow-090-m3-anthropic-wire-contract -->
### Rule: warmup-prefix-shape — warm-up 前缀语义如实钉死

场景: warm-up 前缀语义（截断至最后一条 user）
  测试:
    过滤: test_max_tokens_zero_warmup_body
    层级: 单元
  假设 system + 多轮对话且首条与末条 user 不重合的请求
  当 `warm_up` 构造 max_tokens 为 0 的 body 并经 `warmup_message_prefix` 截断
  那么 `body["messages"]` 恰含截至最后一条 user 的前缀且 `body["max_tokens"]` 为 0
  并且 断言驱动生产截断函数（`warmup_message_prefix`）非测试侧手抄镜像
  （[090 修订 2026-10-06 批4c1，第三方复审 provider PN-2] 原「恰含 1 条消息（首条 user）」
  系退役的 truncate(1) 语义：现行为截断到 LAST user（保尾部 tool_use/tool_result 配对与
  消息级 marker，无 user 消息则 InvalidRequest 降级）；原夹具首/末 user 重合令断言空转，
  重锚后夹具首末 user 分离使截断位置可判别）

场景: warm_up 注释与行为一致性守卫
  测试:
    过滤: test_warmup_comment_matches_behavior
    层级: 单元
  当 守卫扫描 anthropic/mod.rs 的 warm_up 文档注释
  那么 注释不含「carries no user-turn messages」表述（或等价的与「截断至最后一条 user」
  行为矛盾的陈述）

<!-- 来源: shadow-090-m3-anthropic-wire-contract -->
### Rule: wire-regression — 既有 wire 语义零回归

场景: 028 布局与映射基线零回归（critical）
  标签: critical
  测试:
    过滤: test_normal_request_marker_last
    层级: 单元
  假设 028 修复后的基线
  当 `test_normal_request_marker_last` / `test_skip_cache_write_no_message_marker` / `test_tool_messages_map_to_anthropic_blocks` / `test_parallel_tool_results_merge_into_single_user_message` / `test_thinking_block_never_marked` / `test_breakpoint_over_limit` / `test_warmup_config_consistency` / `test_warmup_failure_fallback` / `test_anthropic_usage_mapping` 全部执行
  那么 全部原样通过（断点布局/预热/usage 映射/tool_use 双向映射/skip 零消息级标记不回归）[090 修订 2026-09-11 随 190：两个旧测试名更名（`test_message_marker_placement`→`test_normal_request_marker_last`、`test_skip_cache_write_marker_move`→`test_skip_cache_write_no_message_marker`），`test_plan_reflects_skip_cache_write_marker_shift` 折入后者删除]

场景: 生产链路请求体合法性
  测试:
    过滤: test_all_adapters_serialize_system
    层级: 单元
  假设 三适配器共享的 system 序列化守卫基线
  当 守卫执行
  那么 anthropic 分支原样通过且新增的多 system 断言（4 块形状）一并成立

<!-- 来源: shadow-091-m3-anthropic-reliability-symmetry -->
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

<!-- 来源: shadow-091-m3-anthropic-reliability-symmetry -->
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

<!-- 来源: shadow-091-m3-anthropic-reliability-symmetry -->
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

<!-- 来源: shadow-094-m3-anthropic-warmup-wire-compliance -->
### Rule: warmup-zero-token-wire-shape — 零输出预热请求满足官方互斥清单

场景: warm-up body 移除 stream 键（critical）
  标签: critical
  测试:
    过滤: test_warmup_body_omits_stream
    层级: 单元
  假设 thinking 关闭的 AnthropicConfig 与含 system 前缀的请求
  当 warm_up 构造预热 body（build_body 后零输出覆写）
  那么 body 对象无 `stream` 键且 `max_tokens` 为 0
  并且 system 断点布局保持 028 形状（identity 头无标记 + 核心块 1h TTL）

场景: warm-up 通过语义校验端点（critical）
  标签: critical
  测试:
    过滤: test_warmup_passes_strict_endpoint
    层级: 集成
    替身: 解析请求 body 的本地 TCP 端点（stream 存在或 max_tokens 非 0 回 400）
  假设 本地端点按官方 Limitations 校验每个预热请求的 body 形状
  当 首个 stream_chat 触发 warm-up 后发出真实请求
  那么 warm-up 连接收到 200（body 形状合法）且 provider 进入 Warmed 状态
  并且 真实请求（携带 stream: true 与正常 max_tokens）返回可消费的 SSE 流

场景: thinking 会话跳过预热（critical）
  标签: critical
  测试:
    过滤: test_thinking_session_skips_warmup
    层级: 集成
    替身: 只服务单连接的本地 TCP 端点
  假设 thinking = true 的 provider 与仅接受 1 个连接的 SSE 端点
  当 stream_chat 发起首个请求
  那么 端点恰好收到 1 个连接（零预热请求）
  并且 provider 的预热状态为 Inapplicable 且 is_warmed_up 为 false

场景: thinking 跳过后 latch 一致性保留
  测试:
    过滤: test_thinking_skip_keeps_latch
    层级: 单元
  假设 thinking = true 的 provider 完成一次 stream_chat（Inapplicable 终态）
  当 以 thinking = false 的快照调用 latch_config
  那么 返回 InvalidRequest 且错误信息含 flip 语义（028 配置一致性不受跳过影响）

场景: 非 thinking 预热行为零回归
  测试:
    过滤: test_anthropic_warm_up_invoked_production
    层级: 集成
  假设 052 建立的非 thinking 预热接线基线（端点形状按本合约迁移为校验型）
  当 首个真实请求到达
  那么 预热先于真实请求发生且状态机 Warmed 语义原样

<!-- 来源: shadow-094-m3-anthropic-warmup-wire-compliance -->
### Rule: legal-top-level-params — 顶层键白名单以官方 Messages API 参数集为单源

场景: effort 配置不产出 reasoning_effort 键（critical）
  标签: critical
  测试:
    过滤: test_effort_never_serializes_reasoning_effort
    层级: 单元
  假设 AnthropicConfig { effort: Some("high") } 与含 system 的请求
  当 build_body 构造请求 body
  那么 body 无 `reasoning_effort` 键
  并且序列化全文不含字符串 reasoning_effort

场景: 四种 options 形状的顶层键都在官方清单内（critical）
  标签: critical
  测试:
    过滤: test_top_level_keys_match_official_reference
    层级: 单元
  当 对 default / skip_cache_write / thinking 开启 / effort=Some 四种配置各构造 body 并枚举顶层键
  那么 每个键都属于 OFFICIAL_TOP_LEVEL_PARAMS 单源常量（12 参数全集）
  并且 该常量内容与官方 Messages API Body Parameters 一致

场景: anthropic 生产源码无 reasoning_effort 回潮（critical）
  标签: critical
  测试:
    过滤: test_no_reasoning_effort_in_anthropic_source
    层级: 单元
  当 守卫扫描 anthropic/mod.rs 非测试源码
  那么 不含字符串 reasoning_effort
  并且 tests.rs 中该字符串只出现在断言「不存在」的守卫与白名单对照里

场景: effort 参与 latch 零回归
  测试:
    过滤: test_effort_latch_flip_rejected
    层级: 单元
  假设 latch 已记录 effort = Some("high") 的快照且待校验快照为 effort = Some("low")
  当 latch_config 校验待校验快照
  那么 返回 InvalidRequest（effort 一致性校验与序列化删除正交保留）

<!-- 来源: shadow-094-m3-anthropic-warmup-wire-compliance -->
### Rule: marker-skip-shape — skipCacheWrite 请求无消息级标记（190 根治后语义）

场景: 单消息请求 skip 不落末条标记
  标签: critical
  测试:
    过滤: test_skip_marker_absent_on_single_message
    层级: 单元
  假设 system + 单条 user 消息的请求与 skip_cache_write = true
  当 build_body 构造请求
  那么 messages 数组唯一消息的内容块均无 cache_control
  并且 plan_breakpoints 声明的布局不含消息级断点

场景: 多消息 skip 同样零消息级标记
  测试:
    过滤: test_skip_cache_write_no_message_marker
    层级: 单元
  假设 090 建立的多消息 skip 基线
  当 skip_cache_write = true 构造 body
  那么 messages 数组所有块均无 cache_control 且布局至多声明静态核心与工具两断点（190：不再移位，彻底不放）

场景: 合并用户 run 压阈值布局不声明（190 评审修复轮）
  测试:
    过滤: test_plan_breakpoints_merged_user_run_no_marker
    层级: 单元
  假设 system + 两条相邻 plain user 消息（实况提示 + 尾部提醒，172 合并形态）的非 skip 请求
  当 build_body 构造请求
  那么 合并后的单条 user 消息内容块均无 cache_control
  并且 以合并后计数声明的布局不含消息级断点（布局声明与 wire 放置同一总体，无幻影断点）

<!-- 来源: shadow-095-m3-idle-message-single-source-and-retry-loop-hygiene -->
### Rule: idle-message-constant-single-source — idle 错误词汇跨 crate 单源

场景: 常量在生产侧消费（critical）
  标签: critical
  测试:
    过滤: test_with_idle_timeout_uses_shared_constant
    层级: 单元
  假设 一个超时窗口内不产 chunk 的流
  当 with_idle_timeout 包装该流并等待窗口耗尽
  那么 产出的错误为 Upstream { status: 0 } 且 message 与
  STREAM_IDLE_MESSAGE 常量字节相等
  并且 shadow-provider 生产源码中该消息字面量仅出现在常量定义处（守卫扫描）

场景: core 分类消费同一常量（critical）
  标签: critical
  测试:
    过滤: test_stream_idle_timeout_kind_is_timeout
    层级: 集成
  假设 044/091 建立的 idle 错误分类基线（HangingProvider 短 idle 窗口）
  当 provider 层 idle 错误流入 drive_turn 错误处理
  那么 终态错误事件的 kind 为 timeout
  并且 agent/mod.rs 非测试源码中不存在 "stream idle timeout" 字面量
  （匹配经 STREAM_IDLE_MESSAGE 符号引用，守卫扫描钉死）

场景: idle 家族零回归
  测试:
    过滤: test_idle_timeout_family
    层级: 单元
  假设 084 建立的三适配器 idle 家族基线
  当 家族测试执行
  那么 三适配器 idle 错误族原样通过

<!-- 来源: shadow-095-m3-idle-message-single-source-and-retry-loop-hygiene -->
### Rule: retry-loop-terminal-branch — 三适配器重试循环无伪造终分支

场景: anthropic 循环耗尽上抛末次真实错误
  测试:
    过滤: test_anthropic_retries_exhausted_errors
    层级: 集成
    替身: 本地 TCP 全 429 端点
  假设 全 429 端点与 max_retries = 1 的 anthropic provider 且循环耗尽时持有末次 429 错误
  当 stream_chat 发起请求
  那么 恰发 2 次请求（1 + 1 重试）且上抛的末次错误归入 RateLimited 族而非伪造的
  Upstream 族合成错误

场景: deepseek 循环终分支收敛零回归
  测试:
    过滤: test_max_retries_one_allows_one_retry
    层级: 单元
  假设 deepseek 重试基线
  当 max_retries = 1 全失败场景执行
  那么 恰发 2 次且错误为末次真实错误族

场景: openai 循环终分支收敛零回归
  测试:
    过滤: test_openai_429_retries_with_backoff
    层级: 单元
  假设 openai 重试基线
  当 429 后 200 场景执行
  那么 重试后成功且退避序列不变

场景: 三适配器无 retries-exhausted 字面量回潮
  标签: critical
  测试:
    过滤: test_no_fabricated_retries_exhausted
    层级: 单元
  假设 伪造的重试耗尽合成错误字符串为已知字面量
  当 守卫扫描三适配器非测试源码
  那么 不存在该字面量
  （循环耗尽路径上抛末次真实错误，无伪造分支）

<!-- 来源: shadow-095-m3-idle-message-single-source-and-retry-loop-hygiene -->
### Rule: core-error-classification-hygiene — core 错误分类与注释如实

场景: drive_turn 无不可达 TimedOut arm（critical）
  标签: critical
  测试:
    过滤: test_drive_turn_match_arms_reachable
    层级: 单元
  当 守卫解析 agent/mod.rs 的 drive_turn 错误分类 match
  那么 不含 LoopError::TimedOut 模式臂
  并且 含 STREAM_IDLE_MESSAGE 引用臂与兜底 provider 臂

场景: drive_turn 文档注释与结构守卫一致（critical）
  标签: critical
  测试:
    过滤: test_drive_turn_doc_matches_091
    层级: 单元
  当 守卫扫描 agent/mod.rs 非测试源码的 drive_turn doc 注释
  那么 不含 stream-idle fallback 表述
  并且 含 idle 权威在 provider 层的表述（与 test_core_no_outer_stream_timeout
  同向）

场景: phase 超时路径零回归
  测试:
    过滤: test_phase_timeout_still_applies
    层级: 单元
  假设 091 迁移后的 provider 层 idle 窗口基线
  当 挂起流超过 idle 窗口
  那么 错误为 provider 层 Upstream idle 族（kind = timeout）

<!-- 来源: shadow-096-m3-anthropic-tools-wire-translation -->
### Rule: tools-translation-single-source — 工具表翻译单源且产物合法

场景: 生产形状工具表翻译为 Anthropic wire 形状（critical）
  标签: critical
  测试:
    过滤: test_translate_tools_production_shape
    层级: 单元
  假设 core `ToolRegistry::schema()` 产出的 OpenAI 形状数组
    每条含 type/function.name/function.description/function.parameters
  当 translate_tools 处理该数组
  那么 输出每条为 `{ name, description, input_schema }`
  并且 output_schema == 输入的 function.parameters
  并且 输出不含 "type":"function" 包装键

场景: skip_cache_write 变体工具 marker 落在翻译后形状（critical）
  测试:
    过滤: test_skip_cache_write_tools_translated_marker
    层级: 单元
  假设 CacheControlOptions { skip_cache_write: true }
  当 build_body 处理生产形状工具表
  那么 body["tools"] 为翻译后形状且最后一个工具带 cache_control
  并且 该工具仍是 Anthropic 形状（含顶层 name 与 input_schema）

场景: 畸形工具条目跳过降级不 panic
  测试:
    过滤: test_malformed_tool_entry_skipped
    层级: 单元
  假设 工具表中某条缺 function 或 function.name 为空
  当 translate_tools 处理
  那么 该条被跳过（不 panic、不透传）
  并且 其余合法条目正常翻译

<!-- 来源: shadow-096-m3-anthropic-tools-wire-translation -->
### Rule: production-shape-fixture — 测试夹具用生产形状，掩盖面封闭

场景: request() 夹具改为 core 生产形状（critical）
  标签: critical
  测试:
    过滤: test_request_fixture_is_production_shape
    层级: 单元
  当 审查 anthropic tests.rs 的 request() 工具夹具
  那么 该夹具为 OpenAI 形状 `{ "type":"function", "function":{ ... } }`
  （与 ToolRegistry::schema 产物同形）
  并且 不存在手写 Anthropic 形状顶层 `input_schema` 的夹具

场景: 断言 wire 无 function 包装键（critical）
  标签: critical
  测试:
    过滤: test_wire_tools_no_function_wrapper
    层级: 单元
  假设 生产形状工具表
  当 build_body 输出 body["tools"]
  那么 body.to_string() 不含 `"type":"function"`
  并且 每条含顶层 "name" 与 "input_schema" 键

<!-- 来源: shadow-096-m3-anthropic-tools-wire-translation -->
### Rule: end-to-end-wire-shape — 工具 wire 端到端守卫

场景: ToolRegistry → build_request → build_body 全链合法（critical）
  标签: critical
  测试:
    过滤: test_end_to_end_anthropic_wire_tools
    层级: 集成
  假设 一个含 read/edit/bash 的内置 ToolRegistry（生产注册）
  当 以该 registry 构建 request（其 tools 为 core 生产形状）并经 anthropic build_body
  那么 body["tools"] 每条为 Anthropic 形状且不含 function 包装
  并且 所有工具名可被 Messages API 工具校验通过（name 非空、input_schema 为对象）

场景: 028 工具场景零回归
  测试:
    过滤: test_tools_breakpoint_on_last_tool
    层级: 单元
  当 028 既有工具 marker 场景执行
  那么 工具 marker 位置与形状断言原样通过（夹具改生产形状后语义不变）

<!-- 来源: shadow-100-m3-anthropic-resilience -->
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

<!-- 来源: shadow-100-m3-anthropic-resilience -->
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

<!-- 来源: shadow-100-m3-anthropic-resilience -->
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

<!-- 来源: shadow-135-m4-effort-default-wiring -->
### Rule: deepseek-effort-wire — DeepSeek 原样分档
场景: 显式 max 原样上线
  测试:
    过滤: test_deepseek_effort_wire_levels
    层级: 单元
  假设 DeepSeekConfig effort 为 Some(Max)
  当 构建 /chat/completions 请求体
  那么 reasoning_effort 为 "max"（不钳制）

场景: 未配置不上线
  测试:
    过滤: test_deepseek_effort_absent_by_default
    层级: 单元
  假设 DeepSeekConfig effort 为 None
  当 构建请求体
  那么 请求体不含 reasoning_effort 键

<!-- 来源: shadow-135-m4-effort-default-wiring -->
### Rule: anthropic-budget-ladder — budget 分档表驱动
场景: 四档加 None 全表断言
  测试:
    过滤: test_anthropic_thinking_budget_effort_ladder
    层级: 单元
  假设 AnthropicConfig.effort 分别为 None/Low/Medium/High/Max 且 thinking enabled
  当 构建请求体（默认 max_tokens=20000）
  那么 budget_tokens 分别为 10000/4096/10000/16384/19999（Max 按 138 钳到 max_tokens-1）

场景: effort 不单独触发 thinking
  测试:
    过滤: test_anthropic_effort_alone_does_not_enable_thinking
    层级: 单元
  假设 AnthropicConfig thinking false 且 effort Some(High)
  当 构建请求体
  那么 请求体不含 thinking 键

场景: effort 翻转仍被 latch 拒绝
  测试:
    过滤: test_effort_latch_flip_rejected
    层级: 单元
  假设 首请求已 latch 某 effort 配置
  当 后续请求携带不同 effort
  那么 返回 InvalidRequest 拒绝

<!-- 来源: shadow-135-m4-effort-default-wiring -->
### Rule: openai-clamp-regression — OpenAI 既有钳制纪律不回归
场景: max 仍钳为 high
  测试:
    过滤: test_effort_level_mapping
    层级: 单元
  假设 OpenAIProviderConfig effort 分别为 High 与 Max
  当 构建请求体
  那么 High wire 为 "high" 且 Max 亦钳为 "high"

<!-- 来源: shadow-135-m4-effort-default-wiring -->
### Rule: resolve-single-source — 解析单源与硬失败
场景: 合法档位解析
  测试:
    过滤: test_resolve_effort_levels
    层级: 单元
  假设 effort.default 分别为 low/high/max
  当 resolve_effort 解析
  那么 分别得 Some(Low)/Some(High)/Some(Max)
  并且 显式 medium 亦解析为 None（与未配置等价）

场景: 未配置得 None
  测试:
    过滤: test_resolve_effort_unset_is_none
    层级: 单元
  假设 配置不含 effort.default
  当 resolve_effort 解析
  那么 得 None

场景: 非法值启动失败
  测试:
    过滤: test_build_provider_rejects_invalid_effort
    层级: 单元
  假设 effort.default 为 "ultra"
  当 build_provider 构建 deepseek
  那么 返回 Err 且信息含 "effort"

<!-- 来源: shadow-136-m4-deepseek-reasoning-replay -->
### Rule: sse-capture — 思维链 delta 捕获
场景: reasoning delta 发射 Reasoning chunk
  测试:
    过滤: test_reasoning_delta_emits_reasoning_chunk
    层级: 单元
  假设 SseDelta 收到含 reasoning_content 的 delta 帧
  当 共享解析器消费该流
  那么 发射 Reasoning chunk 且文本逐帧对应

场景: 分片按序拼接
  测试:
    过滤: test_reasoning_fragments_concatenate_in_order
    层级: 单元
  假设 连续多个 reasoning_content 分片帧
  当 消费方按序累积
  那么 得到按到达顺序拼接的完整思维链文本

场景: 混合帧三要素保全
  测试:
    过滤: test_delta_reasoning_mixed_with_content_and_tool_calls
    层级: 单元
  假设 单个 delta 同时携带 content 与 tool_calls 与 reasoning_content
  当 解析该帧
  那么 三类信息各自发射互不吞并

场景: 既有混合帧语义不回归
  测试:
    过滤: test_delta_content_with_tool_calls_preserved
    层级: 单元
  假设 既有 content+tool_calls 混合帧测试
  当 运行
  那么 断言原样通过

<!-- 来源: shadow-136-m4-deepseek-reasoning-replay -->
### Rule: replay-wire — 回传 wire 形状
场景: assistant 消息携带 reasoning 上线
  测试:
    过滤: test_chat_message_reasoning_content_wire_shape
    层级: 单元
  假设 ChatMessage 为带 reasoning_content 的 assistant 消息
  当 序列化
  那么 JSON 含该字段且值逐字对应

场景: 缺省省略键字节稳定
  测试:
    过滤: test_chat_message_without_reasoning_omits_key
    层级: 单元
  假设 ChatMessage 的 reasoning_content 为 None
  当 序列化
  那么 JSON 不含该键且其余字段与现状一致

场景: deepseek 请求体回传
  测试:
    过滤: test_deepseek_replays_reasoning_on_assistant_message
    层级: 单元
  假设 请求历史含带 reasoning_content 的 assistant 工具调用消息
  当 构建 /chat/completions 请求体
  那么 该消息的 reasoning_content 原样上线

<!-- 来源: shadow-136-m4-deepseek-reasoning-replay -->
### Rule: capability-gated-attach — 能力位门控附加
场景: 能力位取值正确
  测试:
    过滤: test_capability_reasoning_replay_flags
    层级: 单元
  假设 ProviderCapability::deepseek() 与 openai()
  当 读 reasoning_replay
  那么 deepseek 为 true 且 openai 为 false

场景: 工具轮附加累积 reasoning
  测试:
    过滤: test_core_tool_loop_attaches_reasoning_on_tool_rounds
    层级: 单元
  假设 reasoning_replay 为 true 的 provider 且本轮产生思维链与工具调用
  当 core push assistant_tool_calls 消息
  那么 该消息附带完整累积 reasoning_content

场景: 纯文本轮不附加
  测试:
    过滤: test_core_plain_round_omits_reasoning
    层级: 单元
  假设 本轮为纯文本回复无工具调用
  当 core push assistant 消息
  那么 消息不带 reasoning_content 键

场景: 能力位为假不附加
  测试:
    过滤: test_core_never_attaches_when_capability_denies
    层级: 单元
  假设 reasoning_replay 为 false 的 provider 且本轮有思维链与工具调用
  当 core push assistant_tool_calls 消息
  那么 消息不带 reasoning_content 键

<!-- 来源: shadow-138-m4-anthropic-budget-clamp -->
### Rule: budget-clamp — 钳制表驱动
场景: 阶梯乘预算全表断言
  测试:
    过滤: test_thinking_budget_clamped_below_max_tokens
    层级: 单元
  假设 thinking enabled 且 effort/max_tokens 组合为 (None,20000)/(Low,20000)/(Medium,20000)/(High,20000)/(Max,20000)/(Max,4096)/(Max,2000)
  当 构建请求体
  那么 budget_tokens 分别为 10000/4096/10000/16384/19999/4095/1999（全部严格小于 max_tokens）

场景: 预算放不下时省略 thinking 块
  测试:
    过滤: test_thinking_dropped_when_budget_cannot_fit
    层级: 单元
  假设 thinking enabled 且 max_tokens 为 1024
  当 构建请求体
  那么 请求体不含 thinking 键且其余字段原样

<!-- 来源: shadow-138-m4-anthropic-budget-clamp -->
### Rule: default-budget-regression — 默认预算回归锚
场景: 默认预算下非 Max 档位字节不变
  测试:
    过滤: test_anthropic_thinking_budget_effort_ladder
    层级: 单元
  假设 135 既有阶梯测试 `test_anthropic_thinking_budget_effort_ladder`（Max 期望值修订为 19999）
  当 运行
  那么 全表断言原样通过
