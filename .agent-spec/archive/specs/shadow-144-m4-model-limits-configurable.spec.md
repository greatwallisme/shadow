spec: task
name: "shadow-144-m4-model-limits-configurable"
inherits: project
tags: [m4, review-fix, provider, config, done]
depends: [shadow-002-core-loop, shadow-093-m3-constant-semantics-dead-surface]
estimate: 2d
---
## 意图

处置用户需求变更（2026-08-23）：模型上下文窗口与最大输出长度不得硬编码——可以有默认值，
但必须能设置。现状两处硬编码均已实证错误：`DEFAULT_CONTEXT_WINDOW = 128_000` 对
deepseek-v4-flash（官方 1M / 384K）差 8 倍；`build_request` 的 `max_tokens` 恒为 `None`
使输出上限完全失控于端点默认。参考实现基准：codex 以用户 config 键 `model_context_window`
覆盖模型目录默认并被目录上限钳制；pi 的 `maxTokens` 为请求级可设参数；claude-code 主对话
刻意不设 `maxOutputTokens`（避免钳制 thinking 预算）。shadow 采用「capability 编译期默认表 +
config 键覆盖」的解析链单源方案，与轻量原则一致（无模型目录文件、无网络元数据拉取）。

## 已定决策

- `ProviderCapability` 新增编译期默认表字段 `context_window: u64` 与
  `max_output_tokens: u64`，三构造器按官方公开规格填默认（2026-08-23 官方文档实证）：
  deepseek = 1_000_000 / 384_000（api-docs.deepseek.com pricing 页：CONTEXT LENGTH 1M、
  MAX OUTPUT MAXIMUM 384K，thinking 与非 thinking 同限）；anthropic = 1_000_000 / 128_000
  （platform.claude.com migration-guide：Claude Sonnet 5 默认 1M 上下文、最高 128K 输出）；
  openai = 128_000 / 16_384（developers.openai.com GPT-5 Chat 模型页：128,000 context /
  16,384 max output；兼容端点差异大，取官方保守值）
<!-- lint-ack: decision-coverage — 由 capability-defaults 规则三场景逐家覆盖 -->
- config 覆盖键（正整数，非安全键，六层合并语义内可配）：`[provider.<name>] context_window` 与
  `[provider.<name>] max_output_tokens`；非法值（0 / 负数 / 非整数）启动报错退出
<!-- lint-ack: decision-coverage — 由 config-override 规则与 invalid-values 场景覆盖 -->
- 解析链单源：resolved 窗口 = config 覆盖 ?? capability 默认；CLI/SDK 装配点经同一解析结果
  注入 `AgentLoop`（ContextManager/ContextBudget）与 `Compactor`；`context/mod.rs` 的
  `DEFAULT_CONTEXT_WINDOW` 常量删除，字面量仅存于 shadow-provider capability 表
  （[144 修订 2026-09-26 CTX-4] 预算消费精确化：`ContextBudget` 收 resolved 窗与 resolved
  输出上限两值，reservedForSummary = min(resolvedMaxOutput, 20k)（CC 真语义，005 决策行
  同步）——deepseek（384k）/anthropic（128k）触发 20k 帽行为不变；openai 兼容（16_384）
  128k 窗 threshold 95_000→98_616；用户自配小窗口不再被整窗预留吞掉）
<!-- lint-ack: decision-coverage — 由 single-source 规则两场景覆盖 -->
- max_tokens 下发策略（对齐 claude-code 先例：默认不钳输出帽）：deepseek/openai 仅当 config
  显式设置 `[provider.<name>] max_output_tokens` 时下发 `request.max_tokens = Some(v)`，
  未设置维持 `None`（端点默认）；anthropic 因 Messages API 必填该字段，改为 resolved 值 =
  config ?? capability.max_output_tokens（替换原 `DEFAULT_MAX_TOKENS = 20_000` 兜底，
  thinking budget ladder 以 resolved 值为上界自动联动）
<!-- lint-ack: decision-coverage — 由 config-override 规则三 wire 场景覆盖 -->
- 最低窗口硬下限（[144 修订 2026-09-26 CTX-4] 用户定夺）：resolved window ≤
  min(resolved max_output, 20k) + 13k 的配置启动报错退出，报错含实际配置值与所需下界——
  下限随模型输出能力浮动（output ≥ 20k 家族即 33k，CC 触发线为正的最小窗口），低于下限即
  autocompact 触发线落 0 的每轮压缩死配置，不支持；约束 config 覆盖与 capability 默认两
  来源的 resolved 结果（下限由 min-window-floor 规则「低于动态下限的窗口启动报错」场景覆盖；
  预算语义由 config-override 规则「预算预留随输出上限缩放」场景覆盖）
- [144 修订 2026-09-26 复审随车] 下限门单点漏斗与装配序顺序无关化：`ensure_supported_window`
  收敛至 `apply_session_limits` 单点（run/interactive/serve/rpc 四 CLI 模式共同漏斗，返回
  `Result` 携 `UnsupportedWindowError` 启动报错退出——此前 serve/rpc 两面无门、degenerate
  配置直启每轮压缩死会话而 `run` 拒绝；run/interactive 的独立门位随之删除）；SDK
  `new_with_limits` 门保留并改消费 `SessionLimits::resolved_max_output_tokens` 单源
  （`limits.max_output_tokens ?? capability` 解析式 3 处生产复制退役，未来第三回退来源
  一处改）；`with_context_window`/`with_max_output_tokens` 经 `rebuild_budget` 单一重建点
  同步重建 manager 与已装 compactor，两 builder 顺序无关（仅设 output 不设 window 时
  manager 预算不再滞留 capability 半边；子装配构造收编 `SubagentRuntime::build_child_loop`
  单函数——dream/extraction/recall selector 三面共用，148/160 随车修订）
  （由 min-window-floor 规则「共同漏斗单点接门」「窗口/输出 builder 顺序无关」两场景覆盖）
<!-- lint-ack: observable-decision-coverage — 漏斗单点由 min-window-floor 规则「共同漏斗单点接门」与「窗口/输出 builder 顺序无关」两场景覆盖，子装配收编由 148 child-boundary-inheritance 既有四场景覆盖 -->
- 样例同步：`shadow.toml.example` 增两键使用者视角注释，134 字节镜像守卫随再生成保持绿

## 边界

### 允许修改
- crates/shadow-provider/src/**（capability 表 + 三适配器 wire + 相关测试）
- crates/shadow-core/src/context/**（常量删除与 ContextBudget 构造面）
- crates/shadow-core/src/compaction/**（Compactor 显式收窗 + 守卫改写）
- crates/shadow-core/src/agent/**（解析链注入点 + build_request max_tokens 面）
- crates/shadow-cli/src/**（装配点单源传参 + SAMPLE_CONFIG 样例）
- crates/shadow-config/src/**（键读取辅助如需；2026-09-26 复审随车：
  `SessionLimits::resolved_max_output_tokens` 单源）
- crates/shadow-sdk/src/harness.rs（2026-09-26 复审随车：new_with_limits 下限门 +
  builder 装配序注释收敛）
- specs/shadow-093-m3-constant-semantics-dead-surface.spec.md
- specs/shadow-103-m3-memory-hardening-and-dead-surface.spec.md
- shadow.toml.example

### 禁止做
- 不引入模型目录文件或网络模型元数据拉取（默认表编译期固定，轻量原则）
- 不把 context_window / max_output_tokens 设为安全键（非安全行为，项目层可配）
- 不破坏缓存前缀稳定纪律（max_tokens 属请求尾字段，不得影响 prompt 前缀字节序）
- 不在本合约内处理工具迭代轮次语义（shadow-143 承载）
- 不改变 SUMMARY_CAP_TOKENS 与 session 输出上限的语义分离（103 保留的分离纪律不变）

## 完成条件

### Rule: capability-defaults — 三家编译期默认表

场景: deepseek 默认窗口与输出
  测试:
    过滤: test_deepseek_capability_default_limits
    层级: 单元
  当 构造 `ProviderCapability::deepseek()`
  那么 `context_window` 为 1_000_000 且 `max_output_tokens` 为 384_000

场景: anthropic 默认窗口与输出
  测试:
    过滤: test_anthropic_capability_default_limits
    层级: 单元
  当 构造 `ProviderCapability::anthropic()`
  那么 `context_window` 为 1_000_000 且 `max_output_tokens` 为 128_000

场景: openai 默认窗口与输出
  测试:
    过滤: test_openai_capability_default_limits
    层级: 单元
  当 构造 `ProviderCapability::openai()`
  那么 `context_window` 为 128_000 且 `max_output_tokens` 为 16_384

### Rule: config-override — config 覆盖生效

场景: config 覆盖窗口进入压缩预算（critical）
  标签: critical
  测试:
    过滤: test_config_context_window_overrides_compaction_budget
    层级: 单元
  假设 配置 `[provider.deepseek] context_window = 500_000`
  当 CLI 装配点构建 AgentLoop 并检查 ContextBudget
  那么 effective_window 与 autocompact_threshold 按 500_000 解析值计算而非 capability 默认

场景: config 设置后 deepseek 下发 max_tokens
  测试:
    过滤: test_config_max_output_tokens_reaches_deepseek_wire
    层级: 单元
  假设 配置 `[provider.deepseek] max_output_tokens = 65536`
  当 构建 DeepSeek 请求体
  那么 请求体 JSON 含 `"max_tokens": 65536`

场景: 未设置时 deepseek/openai 不下发 max_tokens
  测试:
    过滤: test_default_omits_max_tokens_wire
    层级: 单元
  假设 无 `[provider.*] max_output_tokens` 配置
  当 分别构建 DeepSeek 与 OpenAI 请求体
  那么 两请求体均不含 `max_tokens` 键

场景: anthropic 默认用 capability 值
  测试:
    过滤: test_anthropic_default_max_tokens_uses_capability
    层级: 单元
  假设 无 config 覆盖
  当 构建 Anthropic 请求体
  那么 `body["max_tokens"]` 为 128_000（capability 默认），config 覆盖时为覆盖值

场景: 窗口/输出非法值启动报错
  测试:
    过滤: test_invalid_model_limit_values_rejected
    层级: 单元
  假设 配置 `context_window = 0` 或 `max_output_tokens = -5` 或非整数值
  当 启动加载配置
  那么 报错退出且消息含对应键名，不静默忽略

场景: 预算预留随输出上限缩放
  测试:
    过滤: test_budget_reserve_follows_max_output
    层级: 单元
  假设 分别以 deepseek（384k 输出）与 openai（16_384 输出）的 resolved 值构建
    ContextBudget
  当 检查 reservedForSummary 与 autocompact_threshold
  那么 deepseek 触发 20k 帽（1M 窗 threshold 967_000 不变），openai 128k 窗 threshold
    为 98_616（reserved = 16_384）

### Rule: min-window-floor — 最低窗口硬下限

场景: 低于动态下限的窗口启动报错（critical）
  标签: critical
  测试:
    过滤: test_below_minimum_context_window_rejected
    层级: 单元
  假设 配置 `[provider.deepseek] context_window = 10_000`（deepseek 输出 384k，
    下限 min(20k, 384k) + 13k = 33_000）
  当 启动加载配置
  那么 报错退出且消息含实际配置值 10000 与所需下界 33000（floor 算术本体由 core
    test_minimum_window_floor_rejects_degenerate_budget 钉定）

场景: 共同漏斗单点接门
  测试:
    过滤: test_apply_session_limits_enforces_window_floor
    层级: 单元
  假设 四 CLI 模式共用的 `apply_session_limits` 漏斗收到 degenerate resolved 对
    （window 10_000，输出取 capability 默认 384k，下限 33_000）
  当 应用会话 limits
  那么 返回 `UnsupportedWindowError` 且 floor 为 33_000；healthy 对（128_000）正常
    应用并落窗

场景: 窗口/输出 builder 顺序无关
  测试:
    过滤: test_budget_builders_commute_on_resolved_pair
    层级: 单元
  假设 同一 loop 分别以 output-first 与 window-first 两种顺序应用覆盖
  当 检查 manager 预算与已装 compactor
  那么 两序终态同为 resolved 对（reserve 随输出覆盖缩、window 一致）；仅设 output
    不设 window 时 manager 预算仍随覆盖缩（capability 半边残留禁绝）

### Rule: single-source — 解析链单源

场景: AgentLoop 与 Compactor 同源同窗
  测试:
    过滤: test_loop_and_compactor_share_resolved_window
    层级: 单元
  假设 同一 resolved 窗口值分别构建 AgentLoop 与 Compactor
  当 检查两者内部 budget
  那么 effective_window 一致且等于 resolved 值

场景: 结构守卫禁窗口常量直引
  测试:
    过滤: test_resolved_window_single_source_guard
    层级: 单元
  当 对 context/compaction/agent 生产代码段做结构检查
  那么 不存在 `DEFAULT_CONTEXT_WINDOW` 常量与独立窗口字面量（字面量仅存于
    shadow-provider capability 表）

### Rule: sample-doc — 样例同步

场景: 样例字节镜像守卫保持绿
  测试:
    过滤: test_shadow_toml_example_is_byte_mirror_of_sample
    层级: 单元
  当 修改 SAMPLE_CONFIG 后再生成 shadow.toml.example
  那么 include_str! 字节镜像断言通过且样例含两新键的使用者视角注释

## 排除范围

- 工具迭代轮次语义（shadow-143 承载）
- per-model 细粒度目录（同一 provider 多模型各自窗口——v1 以 config 覆盖表达，不建目录机制）
- 缓存命中率指标与 warm-up 语义（合约 051/103 不动）
