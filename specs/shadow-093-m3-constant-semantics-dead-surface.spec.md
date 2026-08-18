spec: task
name: "shadow-093-m3-constant-semantics-dead-surface"
inherits: project
tags: [m3, review-fix, cleanup, class-level]
estimate: 1d
---

## 意图

处置 M3 四轮评审确认的 M3 面常量语义挪用与死面四项（CONFIRMED）与两项 PLAUSIBLE 的定案：
（1）`build_body` 的 `request.max_tokens.unwrap_or(SUMMARY_TOKEN_CAP)` 把 027 的压缩摘要上限
（注释明示「Cap for the summary the adapter requests during compaction (contract 027)」）挪用为
所有无 max_tokens 请求（core `build_request` 恒传 None）的会话输出上限——两个语义不同的常量
共用一个值，未来调小摘要预算会连带砍掉全部会话输出；
（2）`Compactor::default_truncating` 与 `AgentLoop::new` 各自硬编码 `128_000`，靠注释约定一致，
无机制绑定——任一侧调整即静默漂移；
（3）`subagent::collect_final_text` 公共 API 零生产调用方（仅测试引用），且绕过
`ResultBudget` cap 语义——未来被采用会重新打开 M3 R2 修掉的「事件绕过 cap」缺口；
（4）anthropic SSE 解析器无 `MissingUsage` 保护——共享 chat-completions 解析器在
`require_usage` 流未收到 usage 帧时报 `ProviderError::MissingUsage`（契约 052「must not
silently lose the cache-diagnostics turn」），anthropic 侧 message_start 缺 usage 的畸形流
静默结束，020 稳态命中率窗口缺一轮无诊断，适配器间不对称；
（5）[PLAUSIBLE 定案] `estimate_tokens` 的 4 chars/token 近似对 CJK 文本系统性低估约 4 倍
（CJK 约 1 char/token），纯中文会话的 should_compact 迟滞至真实用量约 4 倍才触发——处置为
**CJK 加权**：混排文本按脚本加权估算（CJK 码位 1 char/token、其余 4 chars/token），
纯拉丁行为零变化；
（6）[PLAUSIBLE 定案] anthropic SSE 无 `thinking_delta`/`signature_delta` 映射，thinking 流
的思考内容块产出零 chunk——处置为**透传映射**：`thinking_delta` 累积并作为 Text chunk 产出
（core 无 thinking 一等概念，文本透传是 002 语义下的最小正确面），`signature_delta` 静默
累积不产出（签名非用户可见内容）。
本合约把常量语义单一化、死面清除、近似模型覆盖范围固化为类级不变量。

## 已定决策

- **max_tokens 语义分离**：anthropic 模块新增独立常量 `DEFAULT_MAX_TOKENS: u64`（值 20_000，
  作为无显式 max_tokens 请求的输出上限），`build_body` 改用
  `request.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS)`（由
  `test_max_tokens_default_semantic_split` 钉死）；`SUMMARY_TOKEN_CAP` 保留原语义（027
  压缩摘要上限，compaction 侧消费面不变）。两个常量各自带注释声明语义边界。
- **128K 默认窗口单源**：`ContextBudget` 侧（crates/shadow-core/src/context/mod.rs）新增
  `pub const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;`；`AgentLoop::new` 与
  `Compactor::default_truncating` 均改为引用该常量（import 路径
  `crate::context::DEFAULT_CONTEXT_WINDOW` / `crate::agent` 侧等价）。删除
  `default_truncating` 注释中「The window matches AgentLoop::new's default manager (128K)」
  的约定式表述（机制取代约定）。
- **collect_final_text 删除**：`subagent::collect_final_text` 函数整体删除；其测试引用
  （subagent/tests.rs 内以该函数驱动的用例）改为直接驱动 `SubagentRuntime::run` 或删除
  （若用例只测函数本身）。不保留 `#[cfg(test)]` 化（死公共 API 不留测试后门；删除由
  `test_collect_final_text_removed` 守卫钉死）。
- **anthropic MissingUsage 对称保护**：anthropic SSE 解析器增加终态守卫——流结束（EOF 或
  message_stop 后流自然终止）时若 `usage_emitted == false` 且流**产生过内容**（`saw_stream_data`
  为真），产出 `ProviderError::MissingUsage` 错误帧（与共享解析器 `require_usage` 的
  chat-completions 路径同族）。空流（零 data 帧）保持现行 `BadFrame("stream ended without
  any SSE data payload")` 优先（非流响应判定先行，不变）。
- **CJK 加权估算**：`estimate_tokens` 改为按字符脚本加权——字符的 Unicode block 属 CJK
  集合（CJK Unified Ideographs / 扩展 A-F / 兼容表意 / 假名 / 谚文）计 1 token/char，其余
  计 4 chars/token；实现为单次 `chars()` 遍历累加（无正则、无新依赖，`char::is_*` 或码位
  范围判断）。纯 ASCII/拉丁文本的估算结果与现状**逐值相等**（表驱动断言钉死）。
  `CHARS_PER_TOKEN` 常量保留（拉丁权重与 subagent ResultBudget 共用语义不变）。
- **thinking_delta 透传**：`AnthropicDelta` 增加 `thinking_delta` 的 `Option<String>` 字段
  （serde `#[serde(default)]`，wire 键 `thinking_delta`）；`parse_data` 的 ContentBlockDelta
  分支对非空 thinking_delta 产出 `ProviderChunk::Text { text }`（与 text delta 同通道，顺序
  按事件到达序）；`signature_delta` 不产出 chunk（忽略）。测试用官方 thinking 流转录形状
  钉死（content_block_start type=thinking + thinking_delta 序列 + content_block_stop）。
- 零回归纪律：025/026/027/028 既有场景除下述断言修正外原样通过——028 usage 基线
  `test_anthropic_usage_mapping`、026 预算面 `test_result_budget_covers_events_and_text`、
  025/027 lifecycle 基线；`test_static_core_cache_control` 等 090 范畴的断言修正不在本合约
  （依赖顺序：093 与 090 可并行，091 亦然）。

## 边界

### 允许修改
- crates/shadow-provider/src/anthropic/mod.rs（`DEFAULT_MAX_TOKENS` 常量与 `build_body` 引用）
- crates/shadow-provider/src/anthropic/sse.rs（MissingUsage 守卫 + thinking_delta 映射 + 测试）
- crates/shadow-provider/src/anthropic/tests.rs（max_tokens 断言 + thinking 流场景）
- crates/shadow-core/src/context/mod.rs（`DEFAULT_CONTEXT_WINDOW` 常量）
- crates/shadow-core/src/agent/mod.rs（`AgentLoop::new` 引用单源常量）
- crates/shadow-core/src/compaction/mod.rs（`default_truncating` 引用单源常量；
  `estimate_tokens` CJK 加权 + 注释更新）
- crates/shadow-core/src/subagent/mod.rs（删除 `collect_final_text`）
- crates/shadow-core/src/subagent/tests.rs（引用迁移或删除）
- crates/shadow-core/src/compaction/tests.rs（CJK 表驱动场景）
- crates/shadow-provider/src/error.rs（仅当 `MissingUsage` 变体不在现有错误枚举时的落点确认，
  预期已存在——共享解析器在用）

### 禁止做
- 不改 `SUMMARY_TOKEN_CAP` 的值与 compaction 侧消费语义
- 不改 `ResultBudget` / `truncate_chars` / `CHARS_PER_TOKEN` 的 subagent 侧语义
- 不为 thinking 建立事件模型或 TUI 渲染分支（透传 Text 是最小面）
- 不改 `estimate_tokens` 对外签名（`&str -> u64`）
- 不引入 unicode-segmentation 等新依赖（码位范围判断内联）
- 不改共享 chat-completions 解析器的 MissingUsage 语义（对齐方向是 anthropic 向共享语义收敛）
- 不改 090 范畴的 TTL/顶层 cache_control/多 system/warm-up 面（见 shadow-090）
- 不改 091 范畴的 idle/重试面（见 shadow-091）

## 完成条件

<!-- lint-ack: decision-coverage — 「max_tokens 语义分离」与「collect_final_text 删除」两个决策的覆盖场景实际存在（max-tokens-semantic-split 规则的 test_max_tokens_default_semantic_split 场景与 dead-surface-removed 规则的 test_collect_final_text_removed 场景），matcher 对技术中文关键词无法连接，人工确认覆盖成立 -->

### Rule: max-tokens-semantic-split — 输出上限与摘要上限解耦

场景: 无 max_tokens 请求用独立默认值（critical）
  标签: critical
  测试: test_max_tokens_default_semantic_split
  层级: 单元
  假设 一个 `max_tokens` 为 None 的 ChatRequest
  当 `build_body` 构造请求体
  那么 `body["max_tokens"]` 等于 `DEFAULT_MAX_TOKENS`（20_000）且 `SUMMARY_TOKEN_CAP` 与 `DEFAULT_MAX_TOKENS` 为两个独立常量（`test_max_tokens_default_semantic_split` 守卫不存在 unwrap_or(SUMMARY_TOKEN_CAP) 引用）

场景: 显式 max_tokens 透传不变
  测试: test_explicit_max_tokens_passthrough
  假设 一个 `max_tokens` 为 Some(1000) 的请求
  当 `build_body` 构造请求体
  那么 `body["max_tokens"]` 为 1000

### Rule: context-window-single-source — 默认窗口单源

场景: AgentLoop 与 Compactor 共享同一窗口常量
  测试: test_default_context_window_single_source
  当 守卫扫描 shadow-core 非测试源码
  那么 `128_000` 字面量仅出现在 `DEFAULT_CONTEXT_WINDOW` 定义处且 `AgentLoop::new` 与 `Compactor::default_truncating` 均引用该常量

场景: 默认预算行为零回归
  测试:
    过滤: test_budget_default_unchanged
    层级: 单元
  层级: 单元
  假设 005/066 修复后的预算基线
  当 `ContextBudget::new(DEFAULT_CONTEXT_WINDOW)` 构造
  那么 effective_window 与 autocompact_threshold 数值与改造前完全一致（128_000 - 20_000 - 13_000 路径）

### Rule: dead-surface-removed — 死公共面清除

场景: collect_final_text 不复存在
  测试: test_collect_final_text_removed
  层级: 单元
  当 守卫扫描 shadow-core 源码
  那么 `collect_final_text` 符号不存在（生产与测试均无定义/引用）

场景: subagent 结果面仍经 ResultBudget
  测试:
    过滤: test_events_and_final_text_share_one_budget
    层级: 单元
  假设 026 修复后的预算守卫基线
  当 既有 ResultBudget 场景执行
  那么 事件与 final_text 共享预算的原样通过（删除死 API 不影响预算面）

### Rule: anthropic-missing-usage — usage 缺失不静默

场景: message_start 缺 usage 的内容流报 MissingUsage（critical）
  标签: critical
  测试: test_anthropic_missing_usage_guard
  假设 SSE 流含 message_start（无 usage 字段）+ text delta + message_stop
  当 流被消费完毕
  那么 终态产出 `ProviderError::MissingUsage`（020 诊断不缺轮）

场景: 空流保持非流响应错误优先
  测试: test_anthropic_empty_stream_badframe_first
  假设 SSE 流零 data 帧
  当 流被消费
  那么 错误为 BadFrame（"stream ended without any SSE data payload"）且不是 MissingUsage

场景: 正常流 usage 存在零回归
  测试: test_anthropic_usage_mapping
  假设 M3 R2 修复后的标准流基线（message_start 携带 usage）
  当 既有 usage 场景执行
  那么 单 Usage 帧断言原样通过（守卫不误伤正常流）

### Rule: cjk-weighted-estimate — CJK 加权估算

场景: 纯拉丁估算逐值零回归（critical）
  标签: critical
  测试: test_estimate_tokens_ascii_unchanged
  假设 输入集合 {"hello world", "" + 长拉丁文本, "a"}
  当 `estimate_tokens` 执行
  那么 每项结果等于 chars/4 向上取整（与改造前逐值相等）

场景: 纯 CJK 估算 1 char/token
  测试: test_estimate_tokens_cjk_weighted
  假设 输入为 100 个 CJK 表意字符
  当 `estimate_tokens` 执行
  那么 结果为 100（不是 25）

场景: 混排文本分段加权
  测试: test_estimate_tokens_mixed_script
  假设 输入为 50 个拉丁字符 + 30 个 CJK 字符
  当 `estimate_tokens` 执行
  那么 结果为 ceil(50/4) + 30

### Rule: thinking-delta-passthrough — 思考内容透传

场景: thinking_delta 作为 Text 产出（critical）
  标签: critical
  测试: test_anthropic_thinking_delta_text_passthrough
  假设 SSE 流含 content_block_start(type=thinking) + 两个 thinking_delta + content_block_stop + 后续 text_delta
  当 流被消费
  那么 thinking 増量按到达序产出 Text chunk 且后续 text delta 照常产出

场景: signature_delta 不产出 chunk
  测试: test_anthropic_signature_delta_silent
  假设 SSE 流含 signature_delta 帧
  当 流被消费
  那么 不产生对应 chunk 且流正常结束

场景: 标准流零回归
  测试:
    过滤: test_anthropic_ping_keeps_tool_accumulator
    层级: 单元
  假设 052/089 修复后的解析器基线
  当 既有解析器场景全量执行
  那么 ping 保留累积器 / EOF flush / BadFrame 家族原样通过（新增字段不破坏既有解析路径）
