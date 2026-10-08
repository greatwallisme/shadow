spec: task
name: "shadow-094-m3-anthropic-warmup-wire-compliance"
inherits: project
tags: [m3, review-fix, anthropic, provider, class-level, done]
depends: [shadow-090-m3-anthropic-wire-contract, shadow-091-m3-anthropic-reliability-symmetry]
estimate: 1d
---

## 意图

处置 M3 五轮评审 + 合约起草期官方文档核查确认的「anthropic 请求 body 必须满足官方
wire 约束」类级缺陷三族：(1) **warm-up 全灭**——官方 Prompt Caching 文档 Limitations
段明文 `max_tokens: 0` 请求在 `stream: true` 或 `thinking.type: "enabled"` 时被
`invalid_request_error` 拒绝，而 `warm_up` 复用 `build_body`（硬编码 `stream: true`）
只覆写 `max_tokens`，两类互斥均未处置 → 当前实现下**每一个** warm-up 请求必 400，
预热功能整体死亡（既有测试全绿是手写 TCP 服务器不解析 body 的空真）。(2) **非法顶层
字段 `reasoning_effort`**——官方 Messages API Body Parameters 全集（model / messages /
max_tokens / system / metadata / stop_sequences / stream / temperature / thinking /
tool_choice / tools / service_tier）不含 `reasoning_effort`，`config.effort = Some` 时
每个请求 400；090 修掉了同族的顶层 `cache_control` 但漏了此兄弟字段，且
`tests.rs` 的 legal-key 断言把该非法键钉进白名单（synthetic 测试钉死错误契约）。(3)
**skipCacheWrite 标记单消息退化**——`mapped.len() == 1` 时 `saturating_sub(2)` 归零，
penultimate 语义静默退化为末条放置。本合约把「官方 wire 清单是请求形状的唯一真源」
固化为类级不变量：互斥清单全表处置、顶层键白名单以官方参数集为单源、标记放置
前置形状校验。

## 已定决策

- **官方 wire 单源（本合约的事实基线，实现与测试一律以此为准）**：
  - Messages API 顶层参数全集 = `model`, `messages`, `max_tokens`, `system`,
    `metadata`, `stop_sequences`, `stream`, `temperature`, `thinking`, `tool_choice`,
    `tools`, `service_tier`（来源 platform.claude.com Messages API 参考 Body
    Parameters，拉取于 2026-08-18）。任何顶层键不在此集内即 400。
  - `max_tokens: 0`（pre-warm 语义：只写缓存不生成）与以下互斥，命中任一即
    `invalid_request_error`：`stream: true`、`thinking.type: "enabled"`、
    `output_config.format`（structured outputs）、`tool_choice` 为
    `{"type":"tool"}`/`{"type":"any"}`、Message Batches 内使用。shadow 只会触达
    前两条（不发 `output_config`、不发 `tool_choice`、不走 Batches），本合约
    全表核对后处置 shadow 可达的两条。
- **warm-up body 修复**：`warm_up` 构造 body 后**移除 `stream` 键**（官方默认
  `false`，移除与显式 false 等价；选移除以保持「不发送不需要的参数」的单源纪律），
  `max_tokens: 0` 覆写保持。warm-up 的 200 响应为非流式 JSON，现状 `attempt_once`
  只判状态不读 body，语义兼容不变。
- **thinking 会话跳过预热**：`thinking = true` 时官方零输出预算不可用（budget
  与 `max_tokens: 0` 结构冲突，且 thinking 参数变更影响 message-block 缓存），
  正确形态是**不发预热请求**：`WarmupState` 新增 `Inapplicable` 变体；
  `stream_chat` 的预热触发条件收紧为 `NotWarmed && !config.thinking`；
  `warm_up` 被显式调用且 `thinking = true` 时仍执行 `latch_config`（028 的
  thinking/effort 配置一致性校验保留）后标记 `Inapplicable` 并返回 `Ok(())`。
  `is_warmed_up()` 对 `Inapplicable` 返回 false。`Inapplicable` 为终态：后续
  请求不再尝试预热（与 `Failed` 同为不再触发，但语义是「配置不适用」而非
  「尝试失败」）。
- **`reasoning_effort` 从 wire 删除**：`build_body` 删除
  `body["reasoning_effort"] = json!(effort)` 写入分支（Messages API 无此参数）。
  `AnthropicConfig.effort` 字段与 `RequestConfigSnapshot.effort` **保留**——
  effort 仍参与 latch 一致性（028「预热请求与后续 thinking / effort 配置必须
  一致」语义不变），只是不再序列化到 wire。Anthropic 的推理投入由 `thinking`
  开关表达，effort 到 thinking 的映射是行为扩张，不在本合约。
- **legal-key 白名单测试修正**：`tests.rs` 的 legal 数组改为官方 12 参数全集，
  以 `const OFFICIAL_TOP_LEVEL_PARAMS: &[&str]` 常量单源存在于测试文件，供
  default / skip_cache_write / thinking / effort=Some 四种 options 形状的 body
  枚举断言共用——禁止任何自造清单（含 `reasoning_effort` 的旧清单即自造）。
- **skipCacheWrite 标记前置形状校验**：[094 修订 2026-09-11 随 190] 共享谓词
  `message_marker_placed(messages, options)` = `!skip_cache_write && messages >= 2`
  为布局声明（`plan_breakpoints`）与 wire 放置（`map_messages`）的唯一单源：
  skip 请求**彻底不放** message-level marker（190 根治：fork one-shot 前缀自
  0 字节发散，原 penultimate 移位从未读命中、纯付 1.25x 死写）；非 skip 且
  非 system 消息少于两条时同样不放（唯一消息即易变尾部，放置等于把整个尾部
  写进缓存——反污染语义的反面）。[094 修订 2026-09-11 随 190 评审修复轮]
  谓词两侧须喂**同一总体**：`build_body` 先 `map_messages` 后以合并后计数
  （`mapped.len()`）喂 `plan_breakpoints`——原输入计数喂入在相邻 plain user
  合并压阈值（输入 2 → mapped 1）形态下声明了 wire 永不放置的幻影断点；
  「声明 ⟺ 放置」另配 debug_assert 一致守卫。
- 零回归纪律：090/091/028/052 既有场景原样通过——
  `test_static_core_cache_control`、`test_skip_cache_write_no_message_marker`、
  `test_warmup_config_consistency`、`test_warmup_failure_fallback`、
  `test_failed_warmup_releases_latch_for_config_retry`、
  `test_anthropic_warm_up_invoked_production`、`test_max_tokens_zero_warmup_body`
  （该测试按新决策迁移：warm-up body 断言从「保留 stream」迁移为「移除 stream」，
  测试意图「零输出预热请求的 wire 形状」不变）。
- **语义校验端点纪律（封死空真）**：新增的 warm-up 集成场景必须使用**解析并
  校验请求 body 的本地 TCP 端点**（stream 键存在或 `max_tokens != 0` 时回
  `400 Bad Request`，合法形状回 200 JSON）——不校验 body 的端点对该缺陷族
  空真，禁止使用。

## 边界

<!-- lint-ack: decision-coverage — 官方 wire 单源与互斥清单两条决策由 warmup-zero-token-wire-shape 全部 5 个场景覆盖（移除 stream / 校验端点 / thinking 跳过 / latch / 零回归），决策关键词为技术中文表述未被 matcher 识别；零回归纪律决策由各 Rule 的零回归场景覆盖 -->
<!-- lint-ack: observable-decision-coverage — 互斥清单的可观测行为（warm-up 请求被端点拒绝或通过）由 test_warmup_passes_strict_endpoint 场景直接验证（校验型端点对 stream 存在或 max_tokens 非 0 回 400），cache/warmup 语义已在该场景覆盖 -->

### 允许修改
- crates/shadow-provider/src/anthropic/mod.rs（warm_up 移除 stream、
  WarmupState::Inapplicable、reasoning_effort 写入删除、map_messages 形状校验、
  plan_breakpoints 同步）
- crates/shadow-provider/src/anthropic/tests.rs（白名单单源常量、新场景、
  test_max_tokens_zero_warmup_body 迁移）

### 禁止做
- 不允许只移除 `stream` 而不处置 thinking 互斥（官方 Limitations 清单中 shadow
  可达的两条必须全表处置——只修一条即半完成形态）
- 不允许保留 `reasoning_effort` 的任何 wire 写入路径（含测试 helper 里的
  序列化捷径）；白名单测试必须消费官方参数集单源常量，禁止自造清单
- 不允许让 `Inapplicable` 状态参与「未预热即重试」逻辑（它是终态，不是
  NotWarmed 的别名）
- 不允许用「校验 body 的端点太难写」为由退回不解析 body 的空真端点
- 不改 `with_idle_timeout`、重试循环（091/095 范围）、`CacheTtl` 枚举（090 已定）
- 不做 effort → thinking 映射（行为扩张，范围外）
- 不新增依赖

## 完成条件

### Rule: warmup-zero-token-wire-shape — 零输出预热请求满足官方互斥清单

场景: warm-up body 移除 stream 键（critical）
  标签: critical
  测试:
    过滤: test_warmup_body_omits_stream
    层级: 单元
  假设 thinking 关闭的 AnthropicConfig 与含 system 前缀的请求
  当 warm_up 构造预热 body（build_body 后零输出覆写）
  那么 body 对象无 `stream` 键且 `max_tokens` 为 0
  并且 system 断点布局保持 028 形状（identity 头无标记 + 核心块 1h TTL）

场景: warm-up 通过语义校验端点（critical）
  标签: critical
  测试:
    过滤: test_warmup_passes_strict_endpoint
    层级: 集成
    替身: 解析请求 body 的本地 TCP 端点（stream 存在或 max_tokens 非 0 回 400）
  假设 本地端点按官方 Limitations 校验每个预热请求的 body 形状
  当 首个 stream_chat 触发 warm-up 后发出真实请求
  那么 warm-up 连接收到 200（body 形状合法）且 provider 进入 Warmed 状态
  并且 真实请求（携带 stream: true 与正常 max_tokens）返回可消费的 SSE 流

场景: thinking 会话跳过预热（critical）
  标签: critical
  测试:
    过滤: test_thinking_session_skips_warmup
    层级: 集成
    替身: 只服务单连接的本地 TCP 端点
  假设 thinking = true 的 provider 与仅接受 1 个连接的 SSE 端点
  当 stream_chat 发起首个请求
  那么 端点恰好收到 1 个连接（零预热请求）
  并且 provider 的预热状态为 Inapplicable 且 is_warmed_up 为 false

场景: thinking 跳过后 latch 一致性保留
  测试:
    过滤: test_thinking_skip_keeps_latch
    层级: 单元
  假设 thinking = true 的 provider 完成一次 stream_chat（Inapplicable 终态）
  当 以 thinking = false 的快照调用 latch_config
  那么 返回 InvalidRequest 且错误信息含 flip 语义（028 配置一致性不受跳过影响）

场景: 非 thinking 预热行为零回归
  测试:
    过滤: test_anthropic_warm_up_invoked_production
    层级: 集成
  假设 052 建立的非 thinking 预热接线基线（端点形状按本合约迁移为校验型）
  当 首个真实请求到达
  那么 预热先于真实请求发生且状态机 Warmed 语义原样

### Rule: legal-top-level-params — 顶层键白名单以官方 Messages API 参数集为单源

场景: effort 配置不产出 reasoning_effort 键（critical）
  标签: critical
  测试:
    过滤: test_effort_never_serializes_reasoning_effort
    层级: 单元
  假设 AnthropicConfig { effort: Some("high") } 与含 system 的请求
  当 build_body 构造请求 body
  那么 body 无 `reasoning_effort` 键
  并且序列化全文不含字符串 reasoning_effort

场景: 四种 options 形状的顶层键都在官方清单内（critical）
  标签: critical
  测试:
    过滤: test_top_level_keys_match_official_reference
    层级: 单元
  当 对 default / skip_cache_write / thinking 开启 / effort=Some 四种配置各构造 body 并枚举顶层键
  那么 每个键都属于 OFFICIAL_TOP_LEVEL_PARAMS 单源常量（12 参数全集）
  并且 该常量内容与官方 Messages API Body Parameters 一致

场景: anthropic 生产源码无 reasoning_effort 回潮（critical）
  标签: critical
  测试:
    过滤: test_no_reasoning_effort_in_anthropic_source
    层级: 单元
  当 守卫扫描 anthropic/mod.rs 非测试源码
  那么 不含字符串 reasoning_effort
  并且 tests.rs 中该字符串只出现在断言「不存在」的守卫与白名单对照里

场景: effort 参与 latch 零回归
  测试:
    过滤: test_effort_latch_flip_rejected
    层级: 单元
  假设 latch 已记录 effort = Some("high") 的快照且待校验快照为 effort = Some("low")
  当 latch_config 校验待校验快照
  那么 返回 InvalidRequest（effort 一致性校验与序列化删除正交保留）

### Rule: marker-skip-shape — skipCacheWrite 请求无消息级标记（190 根治后语义）

场景: 单消息请求 skip 不落末条标记
  标签: critical
  测试:
    过滤: test_skip_marker_absent_on_single_message
    层级: 单元
  假设 system + 单条 user 消息的请求与 skip_cache_write = true
  当 build_body 构造请求
  那么 messages 数组唯一消息的内容块均无 cache_control
  并且 plan_breakpoints 声明的布局不含消息级断点

场景: 多消息 skip 同样零消息级标记
  测试:
    过滤: test_skip_cache_write_no_message_marker
    层级: 单元
  假设 090 建立的多消息 skip 基线
  当 skip_cache_write = true 构造 body
  那么 messages 数组所有块均无 cache_control 且布局至多声明静态核心与工具两断点（190：不再移位，彻底不放）

场景: 合并用户 run 压阈值布局不声明（190 评审修复轮）
  测试:
    过滤: test_plan_breakpoints_merged_user_run_no_marker
    层级: 单元
  假设 system + 两条相邻 plain user 消息（实况提示 + 尾部提醒，172 合并形态）的非 skip 请求
  当 build_body 构造请求
  那么 合并后的单条 user 消息内容块均无 cache_control
  并且 以合并后计数声明的布局不含消息级断点（布局声明与 wire 放置同一总体，无幻影断点）
