spec: capability
name: "shadow-provider"
tags: [capability]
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
  假设 任一模型与端点（`prompt_cache_retention` 无条件发送，无能力位门控）
  当 发起请求
  那么 请求携带 `prompt_cache_key`（clamp 到 64 字符）与 `prompt_cache_retention: "24h"`，且前缀为精确全自动缓存（最小可缓存 `1024` tok）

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
