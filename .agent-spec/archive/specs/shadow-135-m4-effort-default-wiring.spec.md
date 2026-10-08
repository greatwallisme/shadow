spec: task
name: "shadow-135-m4-effort-default-wiring"
inherits: project
tags: [m4, fix, provider, cli, effort, wiring, done]
estimate: 0.5d
---

## 意图

HLD §3 定案 `[effort] default`（low|medium|high|max），`Config::effort_default()` 读取器已存在，
但全仓零生产消费者——用户写 `[effort] default = "high"` 不产生任何效果（死键）。本合约把 effort
接进三适配器家族（类级）：DeepSeek 与 OpenAI 兼容走 `reasoning_effort`，Anthropic 分档映射
`thinking.budget_tokens`。DeepSeek 官方文档实证（2026-08 核实 api-docs.deepseek.com
thinking_mode）：思考强度控制参数为 `{"reasoning_effort": "high/max"}`，low/medium 服务端映射
high，max 直接生效（服务端不映射）；思考开关默认 enabled。

## 已定决策

- 单源解析点 `resolve_effort`（crates/shadow-cli/src/run.rs 新纯函数，签名
  `Result<Option<EffortLevel>, String>`）——内置 default 层恒带
  `[effort] default = "medium"`，而 Medium 与未配置在三适配器上 wire 效果等价
  （OpenAI 默认档不上 wire；Anthropic 两者同映射 10_000；DeepSeek medium 服务端映射
  high = 未配置默认），故默认档统一解析为 None、其余档位解析为 Some；非法字符串 →
  Err（启动失败，不静默降级）；`build_provider` 三分支统一调用
- DeepSeek：`DeepSeekConfig` 新增 `effort: Option<EffortLevel>`；build_body 对 Some(level) 发
  `reasoning_effort` 原样 wire（low/medium/high/max 全发，max 不钳制——官方原生支持）；None 不发
  （服务端思考模式默认 effort=high，行为不变）
- OpenAI 兼容：现有 EffortLevel wire 纪律不变（max 钳 high、Medium 默认不上 wire），仅接上
  resolve_effort 结果（cfg.effort(level)）
- Anthropic：`AnthropicConfig.effort` 由 Option<String> 改为 Option<EffortLevel>（类型化单源）；
  `AnthropicConfig` 的 build_body 在 thinking enabled 时 `budget_tokens` 按 effort 表驱动分档：
  None=10_000（现值，wire 字节不变）、Low=4_096、Medium=10_000、High=16_384、Max=32_768；
  effort 不单独触发 thinking 块（094 定案保持：Messages API 无独立 effort 顶层键）
- latch 语义不变：Anthropic 首请求后翻转 effort 仍被 `latch_config` 拒绝（缓存前缀纪律）

## 边界

### 允许修改
- crates/shadow-provider/src/deepseek/**（effort 字段 + build_body wire + 测试）
- crates/shadow-provider/src/openai/mod.rs（仅接线所需最小改动 + 测试）
- crates/shadow-provider/src/anthropic/**（effort 类型化 + budget 分档 + 测试）
- crates/shadow-cli/src/run.rs（resolve_effort 纯函数 + 三分支接线 + 测试）
- specs/shadow-135-*.spec.md（本合约自身）

### 禁止做
- 不允许改 OpenAI 适配器 max→high 钳制（兼容端点对 max 返 400，080 定案）
- 不允许向 Anthropic wire 发 reasoning_effort 或 output_config（094 定案：400）
- 不允许改 Anthropic latch 拒绝语义与 OpenAI cache-break 归因机制
- 不允许动 shadow-core latch/上下文纪律（本合约只在 CLI 装配点与适配器层）
- 不允许让非法 effort 值静默忽略（必须启动报错）
- 不允许用 unwrap()/todo!()

## 完成条件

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

### Rule: openai-clamp-regression — OpenAI 既有钳制纪律不回归
场景: max 仍钳为 high
  测试:
    过滤: test_effort_level_mapping
    层级: 单元
  假设 OpenAIProviderConfig effort 分别为 High 与 Max
  当 构建请求体
  那么 High wire 为 "high" 且 Max 亦钳为 "high"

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
