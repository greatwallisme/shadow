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
