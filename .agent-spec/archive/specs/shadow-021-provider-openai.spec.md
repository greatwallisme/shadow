spec: task
name: "shadow-021-provider-openai"
inherits: project
tags: [m2, provider, openai, done]
depends: [shadow-004-provider-deepseek]
estimate: 5d
satisfies: [REQ-SHADOW-007, REQ-SHADOW-021, REQ-SHADOW-025]
---
## 意图

实现 OpenAI / OpenAI 兼容适配器（Chat Completions）与推理控制（Effort / Fast Mode / Thinking）。
传输层明确排除 Responses API；缓存经 `prompt_cache_key` / `prompt_cache_retention` 显式控制。

## 已定决策

- 传输：OpenAI Chat Completions（`/chat/completions`），不支持 Responses API（`/v1/responses`）
- 能力模型：`controlMethod`=automatic、`warmUpSupported`=false、usage 映射 `cached_tokens`
- 认证：API key，凭据来源为环境变量 → auth 文件（与合约 004 同一解析链；
  [021 修订 2026-09-25 评审 PR-1] OS 钥匙串来源随 keyring 槽位退役而移除，配置 keyring
  来源在装配层显式报错）
- 端点可配置：`provider.openai.base_url` 覆盖内置官方默认 `https://api.openai.com/v1`（自建/第三方兼容服务），CLI 单点接线（用户需求 2026-08-23）
- 缓存参数 `prompt_cache_key` / `prompt_cache_retention` 经 `chat.completions.create` 传入
- 全自动缓存精确前缀；最小可缓存 `1024` tok；静态内容在前、可变内容在后
- TTL：显式 `prompt_cache_retention: "24h"` 一律随请求发送（[021 修订 2026-09-25 评审 PR-7]
  原文「对支持 24h retention 的模型」无能力位实现，收口为无条件发送——不引入模型族硬编码）；
  idle 续命（>5min 前置 warm 请求）退役（无实现、无测试、无能力位，死决策随实现撤销）
- `prompt_cache_key` clamp 到 64 字符
- 度量：`usage.prompt_tokens_details.cached_tokens`
- 推理控制：Effort 四档 `low` / `medium` / `high` / `max`、`fast` mode、`thinking`，映射到 provider 推理参数，遵循门闩纪律（§7.1）

## 边界

### 允许修改
<!-- run.rs 限 provider.openai.base_url 接线 -->
- crates/shadow-provider/src/openai/**
- crates/shadow-provider/src/capability.rs
- crates/shadow-provider/src/credential.rs
- crates/shadow-cli/src/run.rs
- specs/shadow-021-provider-openai.spec.md

### 禁止做
- 不实现 Responses API `/v1/responses` 传输
- 不把易变内容塞入缓存前缀凑数
- 不静默翻转 thinking / effort 配置破缓存

## 完成条件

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

### Rule: base-url-override — 端点地址可配置覆盖默认
<!-- lint-ack: verification-metadata-suggestion — 场景绑定的测试是纯配置字段断言（单元），无真实外部 I/O；「端点」字样触发启发式误报 -->
场景: 配置的 base_url 覆盖 OpenAI 兼容默认端点
  标签: critical
  测试:
    过滤: test_provider_base_url_config_overrides_default
    层级: 单元
  假设 shadow.toml 写有 provider.openai.base_url
  当 CLI 构建 OpenAI 兼容适配器配置
  那么 该值进入端点字段且未配置时保持 https://api.openai.com/v1

## 排除范围

- DeepSeek 适配器（合约 004）
- Anthropic 适配器（合约 028）
