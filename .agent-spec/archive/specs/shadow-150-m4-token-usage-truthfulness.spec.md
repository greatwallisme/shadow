spec: task
name: "shadow-150-m4-token-usage-truthfulness"
inherits: project
tags: [m4, review-fix, provider, core-loop, tui, cli, done]
depends:
  - shadow-149-m4-tui-live-event-bus
estimate: 1d
---

## 意图

处置用户实测 findings（2026-08-24 验证属实）：footer 状态栏输入 token 恒为 0、
输出 token 回合结束后才跳变且为本地估算值。三处根因：`deepseek_usage` 只读
DeepSeek 专有字段 `prompt_cache_hit_tokens`/`prompt_cache_miss_tokens` 且缺席即
`unwrap_or(0)`，经自定义网关（OpenAI 兼容形状）访问时输入侧永远解析为零；
`ProviderChunk::Usage` 不携带 `completion_tokens`，provider 真实输出计量在
适配器层被丢弃；interactive 的 tokens_out 用 `estimate_tokens` 对文本增量本地
估算、且只在回合完成臂累加。本合约把 token 统计改为「provider 真值、全链
单源、流式期间实时可见」。

2026-08-30 二轮 findings 原地修订：上轮 fallback 只修了输入侧恒 0
（miss=`prompt_tokens`），hit 侧在网关形态下被钉死为 0——真实网关（火山方舟
ark.cn-beijing.volces.com，OpenAI 兼容形状）以 `prompt_tokens_details.cached_tokens`
报告缓存命中（同前缀探针实证：4771 token 前缀第 2/3 次请求 cached=4096/4608，
DeepSeek 专有双字段缺席），而 deepseek 映射器不读该字段 → session 日志
`prompt_cache_hit_tokens` 恒 0、footer `hit N%` 永不出现、稳态命中率失真
（三个实测 session 全部 hit=0、miss 随上下文全额增长）。修订：网关形态
回退升为三级优先级，补读 `cached_tokens`。

## 已定决策

- 事件面：`EventKind::TurnUsage` 新增（字段 prompt_cache_hit_tokens /
  prompt_cache_miss_tokens / completion_tokens，均 u64），Usage chunk 记录处
  同点发射——149 已建立的「Vec 压入与广播同点」纪律自然携带该事件；新增
  事件种类随会话 schema 版本 bump（起草时 3→4；live 版本此后顺延至 6——
  169 占 v5、155 占 v6，本合约的 turn_usage 断言按 live 常量走（core
  test_versioning_registers_turn_usage_event 断言 CURRENT_SESSION_VERSION=6），137
  reasoning 先例同构）：新写入端落 v4 头，旧读取端遇 v4 文件以
  VersionTooNew 明确拒绝（版本机制的保护语义，非静默跳过），新读取端读
  v3 旧文件零迁移直过；versioning 首登记钉新字面量（134-136 教训：勿随
  CURRENT 常量走）
<!-- lint-ack: observable-decision-coverage — 由 provider-usage-chain 规则场景覆盖 -->
- provider 面：`ProviderChunk::Usage` 增 `completion_tokens: u64` 字段；
  deepseek_usage / openai_usage / anthropic usage_chunk 三适配器全部填充；
  deepseek_usage 增 fallback——二轮修订升为三级优先级：
  ①专有双字段（`prompt_cache_hit_tokens`/`prompt_cache_miss_tokens`）同时
  在场时直接采用（原生形状；任一缺席即进入下一级）；②读 OpenAI 形态
  `prompt_tokens_details.cached_tokens` 作 hit、`prompt_tokens -
  cached_tokens` 作 miss（网关形状，saturating 减防负）；③该字段也缺席
  维持 hit=0、miss=`prompt_tokens` 总量（最小兼容形状），三级都缺席维持
  全 0 并由测试钉死该边界
<!-- lint-ack: decision-coverage — 由 gateway-fallback 规则场景覆盖 -->
- 消费面：TUI Model 增 usage 累计态（经 TurnUsage 事件更新 tokens_in 为
  hit+miss 累计、tokens_out 为 completion_tokens 累计），`refresh_stats` 的
  网关轮询估算路径删除——footer 数值唯一真源是事件累计
<!-- lint-ack: decision-coverage — 由 footer-live-truth 规则场景覆盖 -->
- 单位语义钉死：`fmt_tokens` 现行规则保持——原始值 <1000 显示绝对数，>=1000
  显示一位小数 k（如 ↑12.0k）；footer 永不同时显示两种制式
<!-- lint-ack: decision-coverage — 由 footer 单位场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-protocol/src/event.rs
- crates/shadow-provider/src/**
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/diagnostics/**
- crates/shadow-tui/src/render/mod.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-rollout/src/versioning.rs
- specs/shadow-020-m1-diagnostics-ci-guard.spec.md
- specs/shadow-052-m1-loop-recovery-contracts.spec.md

### 禁止做
- 不改变 `TurnUsage`（diagnostics 记录结构）既有字段语义——只增消费，不动
  记录面（020 CI 守卫语义不动）
- 不改动 cache 诊断的稳态命中率口径与 steady window 排除规则（first/post-compact）
- 不以环境变量/配置键覆盖 token 统计来源（真值唯一，无开关）
- 不改 fmt_tokens 的 k 制阈值（1000）与小数位（一位）
- 不引入 provider 侧任何 token 估算替代（如 tokenizer 依赖）——统计源头只
  能是 provider usage 帧
- 不动 WebUI/server/SDK 对 usage 的既有呈现面

## 完成条件

### Rule: provider-usage-chain — 真值全链接线

场景: Usage chunk 携带输出 token（critical）
  标签: critical
  测试:
    过滤: test_usage_chunk_carries_completion_tokens
    层级: 单元
  假设 deepseek/openai/anthropic 三适配器的 usage 帧样例
  当 解析为 ProviderChunk::Usage
  那么 三家的 completion_tokens 均为帧内真实输出计量而非 0

场景: TurnUsage 事件发射与诊断记录同点
  测试:
    过滤: test_turn_usage_event_emitted_with_diagnostics_record
    层级: 单元
  当 驱动一回合收到 Usage chunk
  那么 事件流含 TurnUsage 事件（三字段与 Usage chunk 相等）且 diagnostics
  记录同回合各一次、数值一致

场景: 事件 schema 版本登记
  测试:
    过滤: test_versioning_registers_turn_usage_event
    层级: 单元
  当 读取会话 schema 版本常量与 TurnUsage serde 序列化形态
  那么 TurnUsage 以 snake_case 事件种类 roundtrip 且 core 侧版本断言与
  live 常量一致（起草时 v4；此后 169 占 v5、155 占 v6，现断言
  CURRENT_SESSION_VERSION=6——v6 头由新写入端产生，旧读取端以
  VersionTooNew 拒绝）

### Rule: gateway-fallback — 输入侧零值根因修复

场景: OpenAI 兼容网关形状 fallback（critical）
  标签: critical
  测试:
    过滤: test_deepseek_usage_falls_back_to_prompt_tokens
    层级: 单元
  假设 usage 帧仅含 prompt_tokens=2000 与 completion_tokens=500（无 DeepSeek
  专有双字段）
  当 deepseek_usage 解析该帧
  那么 hit=0、miss=2000、completion=500——tokens_in 不再恒 0

场景: 网关 cached_tokens 命中真值（critical）
  标签: critical
  测试:
    过滤: test_deepseek_usage_reads_gateway_cached_tokens
    层级: 单元
  假设 usage 帧含 prompt_tokens=4771 与
    prompt_tokens_details.cached_tokens=4096（火山方舟网关真实形状，无 DeepSeek
    专有双字段）
  当 deepseek_usage 解析该帧
  那么 hit=4096、miss=675、completion 为帧内真实输出计量——session 日志
    prompt_cache_hit_tokens 与 footer hit N% 不再恒 0/缺席

场景: DeepSeek 原生形状优先
  测试:
    过滤: test_deepseek_native_fields_take_precedence
    层级: 单元
  假设 usage 帧同时含专有双字段（7/3）与 prompt_tokens（及 OpenAI 形态
    cached_tokens=999 干扰项）
  当 deepseek_usage 解析该帧
  那么 hit=7、miss=3（专有字段优先，prompt_tokens 与 cached_tokens 均不参与）

场景: 双缺席边界维持零
  测试:
    过滤: test_usage_all_absent_stays_zero
    层级: 单元
  假设 usage 帧既无专有双字段也无 prompt_tokens
  当 deepseek_usage 解析该帧
  那么 三值均为 0 且不 panic

### Rule: footer-live-truth — footer 真值实时

场景: footer 数值来自事件累计（critical）
  标签: critical
  测试:
    过滤: test_footer_tokens_from_turn_usage_events
    层级: 单元
  假设 Model 依序应用两个回合的 TurnUsage 事件（in 12k/out 3.4k 与 in 2k/out 1k）
  当 渲染 footer
  那么 显示 ↑14.0k ↓4.4k（累计真值，k 制一位小数）

场景: 流式期间实时更新
  测试:
    过滤: test_tokens_update_during_turn_stream
    层级: 集成
  当 149 事件总线上 TurnUsage 事件于回合中到达
  那么 footer 的 tokens 数值随事件立即变化，不等待回合结束

场景: 估算路径删除结构守卫
  测试:
    过滤: test_no_token_estimation_in_stats_path_structural
    层级: 守卫
  假设 interactive.rs 与 render/mod.rs 生产段源码
  当 扫描 tokens 统计路径
  那么 不存在 estimate_tokens 调用于统计装配处（估算仅容留压缩驱动）

场景: footer 单位制式
  测试:
    过滤: test_fmt_tokens_threshold_format
    层级: 单元
  当 fmt_tokens 分别格式化 999 与 1000 与 12345 与 3400
  那么 输出 999 / 1.0k / 12.3k / 3.4k

## 排除范围

- 计费/成本换算（无价格表，不做金额呈现）
- WebUI/server 侧 usage 展示改造
- 稳态命中率口径与缓存诊断规则（020 面不动）
- subagent 用量的分别归集（child usage 归并父会话即可，不单列）
