spec: task
name: "shadow-028-provider-anthropic"
inherits: project
tags: [m3, provider, anthropic, done]
depends: [shadow-005-cache-discipline, shadow-021-provider-openai]
estimate: 6d
satisfies: [REQ-SHADOW-007]
---
## 意图

实现 Anthropic 适配器（最后接入，最复杂）：显式断点布局（≤4 断点）+ 预热 + 门闩纪律。
核心循环仍只依赖能力模型，Anthropic 差异全部收敛在适配层。

## 已定决策

- 显式断点布局（≤4 断点）：断点 1 静态核心 system（身份头不缓存 + 核心指令，TTL 1h）；断点 2 工具表（system 断点覆盖 tools 或退化为最后一个工具 `cache_control`）；断点 3 会话尾消息级 marker（[028 修订 2026-09-11 随 190]`skipCacheWrite` 请求或非 system 消息少于两条时不声明此断点）
- 能力模型：`controlMethod`=explicit、`warmUpSupported`=true、usage 映射 `cache_read_input_tokens`
- 每轮至多一个消息级 marker 落最后一条消息末块；永不落 thinking 块；[028 修订 2026-09-11 随 190]`skipCacheWrite` 时彻底不放消息级 marker（根治：压缩 one-shot 经 `keep_eligible` 剔 system 且 `tools: None`，前缀渲染序 tools→system→messages 自 0 字节发散，原「移倒数第二条」从未读命中、纯付 1.25x 死写溢价，不放后 1x 全价严格更省）
- 最小可缓存 `1024` tok（claude-opus-4-8 / claude-sonnet-5）
- 端点可配置：`provider.anthropic.base_url` 覆盖内置官方默认 `https://api.anthropic.com`（自建网关/代理），CLI 单点接线（用户需求 2026-08-23）
- 预热：`max_tokens:0` 预热静态前缀（断点打共享前缀末）；预热请求与后续 thinking / effort 配置必须一致
- 门闩纪律（§7.1，`latch`）是缓存命中的必要条件
- 度量：`cache_read_input_tokens` / `cache_creation_input_tokens`
<!-- lint-ack: output-mode-coverage — 'file-output' 为模型名 claude-opus-4-8 中 '-o' 子串触发的误报，本适配器无文件输出行为 -->

## 边界

### 允许修改
<!-- run.rs 限 provider.anthropic.base_url 接线 -->
- crates/shadow-provider/src/anthropic/**
- crates/shadow-provider/src/capability.rs
- crates/shadow-provider/src/credential.rs
- crates/shadow-cli/src/run.rs
- specs/shadow-028-provider-anthropic.spec.md

### 禁止做
- 不把 marker 落在 thinking 块
- 不以配置不一致的预热请求破缓存
- 不把 Anthropic 断点细节写入 core

## 完成条件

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

### Rule: base-url-override — 端点地址可配置覆盖默认
<!-- lint-ack: verification-metadata-suggestion — 场景绑定的测试是纯配置字段断言（单元），无真实外部 I/O；「端点」字样触发启发式误报 -->
场景: 配置的 base_url 覆盖 Anthropic 默认端点
  标签: critical
  测试:
    过滤: test_provider_base_url_config_overrides_default
    层级: 单元
  假设 shadow.toml 写有 provider.anthropic.base_url
  当 CLI 构建 Anthropic 适配器配置
  那么 该值进入端点字段且未配置时保持 https://api.anthropic.com

## 排除范围

- DeepSeek / OpenAI 适配器（合约 004 / 021）
- 缓存命中率度量（合约 020）
