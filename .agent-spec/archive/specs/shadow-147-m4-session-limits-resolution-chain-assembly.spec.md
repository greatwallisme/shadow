spec: task
name: "shadow-147-m4-session-limits-resolution-chain-assembly"
inherits: project
tags: [m4, review-fix, config, sdk, done]
depends: [shadow-144-m4-model-limits-configurable]
estimate: 1d
---
## 意图

处置 debda5f（143–145）max 评审 findings：144 的解析链在最核心装配点破裂——
`wire_runtime_capabilities`（CLI run/interactive/rpc 与 SDK harness 四入口共用）以字面量
`truncating_with_window(128_000)` 安装 auto-compactor，而 `apply_session_limits` 的
`with_context_window` 只重建 context_manager，resolved 窗口从未到达 `compact_for_turn`
的阈值判定（恒 95K），deepseek 1M 会话仍提前约 10 倍自动压缩，恰是 144 声称修掉的
「差 8 倍」缺陷原样存留；SDK 装配点对 turn_timeout/context_window/max_output_tokens
三键零接线且解析辅助 pub(crate) 于 cli crate 不可达；窗口字面量结构守卫扫描面漏
subagent 模块放行该字面量、share-window 守卫测试以裸 AgentLoop::new 构造绕过生产装配
函数；session_limits 以裸 get_str("provider.default") 重复 Config::default_provider()
逻辑。本合约类级修复「装配点单源贯通 × SDK 同权 × 守卫取证完备」三个缺陷家族。
<!-- lint-ack: vague-verb — 「处置」为本仓库评审轮惯例开头用语，意图指向明确的装配点缺陷族，非含糊动词 -->

## 已定决策

- 装配点单源族：resolved 窗口在装配点一次解析后同时注入 manager 与 auto-compactor；
  `wire_runtime_capabilities` 生产段不再持有任何窗口字面量（改为接收 resolved 值，
  或由调用方经 builder 补装同参 compactor）
<!-- lint-ack: decision-coverage — 由 assembly-window-plumbing 规则两场景与结构守卫覆盖 -->
- 解析辅助下沉共享层：键名/校验/0 语义/默认回退的 limits 解析从 shadow-cli 下沉至
  shadow-config（以纯数值参接收 capability 默认，config crate 不反向依赖 provider），
  CLI 与 SDK 两装配点引用同一函数；SDK 暴露与 CLI 等权的三键注入面
<!-- lint-ack: precedence-fallback-coverage — 默认回退链（config 覆盖 ?? capability 默认）的行为语义由合约 144 既有场景承载，本合约钉的是解析函数的单源位置与双装配点复用 -->
<!-- lint-ack: decision-coverage — 由 sdk-limits-parity 规则两场景覆盖 -->
- default_provider 单方法：活动厂商名一律经 `Config::default_provider()` 解析，
  生产段删除裸 get_str("provider.default") 直调形态
<!-- lint-ack: decision-coverage — 由同名结构守卫场景覆盖 -->
- 守卫取证完备：窗口字面量结构守卫扫描面扩至 shadow-core 全部生产段（含 subagent
  模块）；share-window 守卫测试必须经由 wire_runtime_capabilities 生产装配函数取证
<!-- lint-ack: decision-coverage — 由 guard-production-path 规则场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-core/src/subagent/**
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/compaction/**
- crates/shadow-cli/src/**
- crates/shadow-sdk/src/**
- crates/shadow-config/src/**

### 禁止做
- 不引入模型目录文件或网络模型元数据拉取（144 禁令延续）
- 不把 context_window / max_output_tokens 设为安全键
- 不改 capability 三家默认值数值
- 不破坏缓存前缀稳定纪律（max_tokens 属请求尾字段，不影响前缀字节序）
- 不改 SUMMARY_CAP_TOKENS 与会话输出上限的语义分离（103 纪律不动）

## 完成条件

### Rule: assembly-window-plumbing — resolved 窗口贯通压缩驱动

场景: 装配后 manager 与 auto-compactor 同窗（critical）
  标签: critical
  测试:
    过滤: test_wire_runtime_shares_resolved_window
    层级: 单元
  假设 以 resolved 窗口 500000 走 wire_runtime_capabilities 生产装配
  当 检查返回 loop 的 manager 预算与其内置 auto-compactor 预算
  那么 两者 context_window 均为 500000 且 autocompact_threshold 按 500000 推导

场景: config 覆盖经生产链到达自动压缩阈值
  测试:
    过滤: test_config_override_reaches_auto_compact_threshold
    层级: 单元
  假设 配置 `[provider.deepseek] context_window = 500000` 并走完整 CLI 装配链
  当 构造完成后检查 auto-compactor 预算
  那么 阈值为 467000（500000 - 20000 - 13000）而非 128000 基线的 95000

场景: core 生产段零窗口字面量（守卫扩面）
  测试:
    过滤: test_no_window_literal_in_core_production
    层级: 单元
  当 扫描 shadow-core 全 crate 非测试源码
  那么 不存在 DEFAULT_CONTEXT_WINDOW 名与 128_000/128000 窗口字面量

### Rule: sdk-limits-parity — SDK 注入面与 CLI 同权

场景: SDK harness 应用三键 limits（critical）
  标签: critical
  测试:
    过滤: test_sdk_harness_applies_session_limits
    层级: 单元
  假设 以含 turn_timeout=1s、context_window=500000、max_output_tokens=4096 的
    limits 构造 harness
  当 检查内部 loop 的 turn_timeout/context_window 与外发请求 max_tokens
  那么 三值与 limits 一致

场景: 解析辅助单源下沉共享层
  测试:
    过滤: test_session_limits_resolver_lives_in_shared_layer
    层级: 单元
  当 对 cli 与 sdk 的装配调用链做结构检查
  那么 两装配点引用同一解析函数（cli 内不再持有私有解析副本）

场景: provider.default 经单方法解析（结构守卫）
  测试:
    过滤: test_provider_default_resolution_single_method
    层级: 单元
  假设 配置含键 "provider.default" 且值为 "deepseek"
  当 对 cli 生产代码段做结构检查
  那么 不存在 get_str("provider.default") 直调形态且经 Config::default_provider() 解析

### Rule: guard-production-path — 守卫取证必经生产装配

场景: share-window 守卫改走生产装配函数
  测试:
    过滤: test_share_window_guard_uses_production_assembly
    层级: 单元
  当 对 share-window 守卫测试源做结构检查
  那么 其构造路径包含 wire_runtime_capabilities 调用而非裸 AgentLoop::new 绕行

## 排除范围

- per-model 目录机制（维持 144 排除范围；小输出上限模型的 max_tokens 400 风险另行定夺）
- 缓存命中率指标与 warm-up 语义（合约 051/103 面）
- 工具迭代轮次语义（143 承载）
