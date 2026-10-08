spec: task
name: "shadow-004-provider-deepseek"
inherits: project
tags: [m1, provider, deepseek, done]
depends: [shadow-001-workspace, shadow-002-core-loop]
estimate: 5d
satisfies: [REQ-SHADOW-007, REQ-SHADOW-021]
---
## 意图

建立 provider 能力抽象，并实现 DeepSeek 适配器（v1 首要）。核心循环只依赖能力模型，不感知厂商差异；
DeepSeek 走全自动缓存，shadow 侧职责是维持字节稳定前缀。

## 已定决策

- 能力模型字段：`controlMethod`（explicit/automatic）/ `minCacheableTokens` / `ttlPolicies` / `warmUpSupported` / `usageFieldMapping` / `invalidationCauses`
- DeepSeek 能力：`controlMethod`=automatic、`minCacheableTokens`=64、`warmUpSupported`=false、usage 字段 `prompt_cache_hit_tokens` / `prompt_cache_miss_tokens`
- 默认模型：`deepseek-v4-flash`（可配 `deepseek-v4-pro`）
- 传输：Chat Completions 兼容流式；不支持 Responses API
- 认证：API key，凭据来源为环境变量 → auth 文件（按解析顺序；[004 修订 2026-09-25 评审 PR-1]
  OS 钥匙串来源随 keyring 槽位退役而移除，配置 keyring 来源在装配层显式报错）
- 端点可配置：`provider.deepseek.base_url` 覆盖内置官方默认 `https://api.deepseek.com/v1`（自建网关/兼容代理），CLI 单点接线（用户需求 2026-08-23）
- 错误处理：`429`/503 指数退避 + 抖动重试；网络错误对幂等请求自动重试
- [004 修订 2026-09-02] 错误分类增列 `ProviderError::PromptTooLong { used, limit }`：
  上游 prompt-too-long 类 400 在适配器归约层类型化（三家厂商错误文案形态
  不同、无法字符串统一，故在各自适配器的状态码+文案归约点产出类型），
  `used` / `limit` 自错误正文解析（解析不出时字段置 `None`）；
  非该类 400 维持 `Upstream { status }` 不变。压缩层（027）据此消费类型
  精确计算丢量，不再做错误字符串猜测
- [004 修订 2026-09-02 b5a00b6 评审] `PromptTooLong` 计入
  `is_permanent_client_error` 永久客户端错误族（b5a00b6 评审 C1）：
  类型化归约后该形态不再落入 `Upstream { 400..500 }` 匹配臂，若不入族则
  三适配器逐次 `record_failure` → 5 次全断 `CircuitOpen` 掩盖真实过窗
  条件——与其 `Upstream { 400 }` 祖先同判，重试与熔断均无法修复过窗请求
- [004 修订 2026-09-02 b5a00b6 评审] PTL 数字解析无 panic（b5a00b6 评审
  C3）：错误正文可能截断/代理化至恰终于锚串（如 `...prompt is too long: `），
  归约层对空后缀/无数字后缀返回 `None`（走 027 的 20% 回退丢弃），
  禁止在 `stream_chat` 错误臂内 panic

## 边界

### 允许修改
<!-- run.rs 限 provider crate 错误分类与 base_url 接线 -->
- crates/shadow-provider/src/deepseek/**
- crates/shadow-provider/src/error.rs（[004 修订 2026-09-02] 仅增列
  `PromptTooLong` 变体与适配器归约点）
- crates/shadow-provider/src/capability.rs
- crates/shadow-provider/src/credential.rs
- crates/shadow-cli/src/run.rs
- specs/shadow-004-provider-deepseek.spec.md

### 禁止做
- 不把 DeepSeek 特定逻辑写入 core
- 不实现 Responses API /v1/responses 传输
- 不把 API key 写入日志或事件流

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

场景: 能力模型驱动核心
  测试:
    过滤: test_capability_model_drives_loop
    层级: 单元
  假设 同一 core 挂载 DeepSeek 能力对象
  当 主循环处理请求
  那么 core 仅依据 `controlMethod` 等能力字段决策，无厂商分支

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

## 排除范围

- OpenAI / Anthropic 适配器（合约 021 / 028）
- provider 生态：OAuth 订阅 / 自定义 provider（Lua）/ 网络代理（roadmap）
