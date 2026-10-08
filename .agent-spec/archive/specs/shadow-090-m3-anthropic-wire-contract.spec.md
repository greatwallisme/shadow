spec: task
name: "shadow-090-m3-anthropic-wire-contract"
inherits: project
tags: [m3, review-fix, anthropic, provider, class-level, done]
estimate: 1d
---

## 意图

处置 M3 四轮评审确认的 Anthropic Messages API wire 契约四个类级缺陷（028 实现与 M1 R5/M3 R1
修复引入的回归）：
（1）`apply_cache_control` 把 TTL 序列化为 `format!("{ttl_seconds}s")` 即 `"3600s"`——官方与全生态
文档一致规定 `cache_control.ephemeral.ttl` 合法值仅为 `"5m"` / `"1h"`，格式不符的服务端/网关直接
400，静态 system 断点在每个带 system prompt 的生产请求上发送，Anthropic 适配器完全不可用；
（2）`build_body` 在 `skip_cache_write` 时发送顶层 `body["cache_control"]` 字段——Messages API
请求体不存在该顶层参数，fork 反污染通道一旦接线即 400；
（3）`build_body` 只把 `request.messages.first()`（一条 system）映射进 `body["system"]`，而
`map_messages` 用 `skip(system_message_count())` 跳过**全部**前导 system 消息——`/compact` 后
`MessageStore` 为 `[system 摘要, system file-state]` + 新 user，第 2、3 条 system 既不进 system
blocks 也不进 messages，压缩成果静默丢失（DeepSeek/OpenAI 路径不受影响）；
（4）`warm_up` 的 `messages.truncate(1)` 保留的是 map_messages 输出的第一条消息（system 已剥离，
即第一条真实 user 消息），与注释「The warm-up carries no user-turn messages: only the shared
prefix」直接矛盾——注释与行为相反类缺陷（M3 R1 `drop_stale_tails` 同型）。
本合约把「请求体符合 Messages API wire 契约」固化为类级不变量：TTL 枚举、反污染通道落点、
多 system 消息保真、warm-up 前缀语义四者由场景表钉死。

## 已定决策

- **TTL 枚举序列化**：`apply_cache_control` 的 TTL 参数从 `u64` 秒改为枚举 `CacheTtl`（`FiveMinutes`
  与 `OneHour` 两变体；或等价的既定枚举形状），wire 序列化为 `"5m"` / `"1h"` 字符串。静态 system
  core 断点（现 3600 秒）序列化为 `"1h"`；工具表断点与消息级 marker 保持无 `ttl` 字段（默认 5m）。
  `BreakpointSection.ttl_seconds: u64` 字段改为携带 `CacheTtl`（或并列字段），`plan_breakpoints`
  声明面与 `build_body` 放置面同步换型——单一决策，两个面一致。测试断言从 `"3600s"` 改为 `"1h"`
  （tests.rs:51、tests.rs:274 两处钉死错误契约的断言必须同步修正）。
- **反污染通道正确落点**：删除顶层 `body["cache_control"] = {"skip_cache_write": true}` 字段。
  `skipCacheWrite` 语义在 shadow 内部由 `CacheControlOptions.skip_cache_write` 表达并已经通过
  marker 移位（penultimate）实现实际的反污染效果[090 修订 2026-09-11 随 190：移位机制经取证从未读命中（fork one-shot 前缀自 0 字节发散），已根治为**彻底不放消息级 marker**，见 028/094 同轮修订条]；请求体上**不发送**任何顶层 cache_control。
  该字段无生产调用方（fork 未接线），删除不构成行为回归。tests.rs:118 的断言同步删除。
- **多 system 消息保真映射**：`build_body` 把**全部**前导 system 消息映射进 `body["system"]`
  blocks：第一条 system 按 `split_identity` 切分为 identity header + cached core（现状不变）；
  第 2..N 条前导 system 消息各追加为一个**不带 cache_control** 的 text block（追加在 cached
  core 之后，保持顺序）。`map_messages` 的 `skip(system_message_count())` 语义不变。效果：
  `/compact` 后的 `[frozen system prompt, system 摘要, system file-state]` 三条全部到达 wire
  （第一条切分带断点，后两条纯透传）。DeepSeek/OpenAI 适配器不动（它们原样携带全部 system 消息）。
- **warm-up 前缀语义定案： 截断至最后一条 user （历史为 truncate(1)）**：warm-up 携带
  system blocks + 截至最后一条 user 的消息前缀——`messages` 数组非空是 Messages API 的硬性
  要求，且该前缀与后续真实请求共享；截断至 user 结束保尾部 tool_use/tool_result 配对与
  消息级 marker（截断函数单源 `warmup_message_prefix`），无 user 消息则无合法前缀，
  warm-up 以 `InvalidRequest` 降级（零派发、状态 Failed、Err 携带原因）。测试钉死该形状
  （夹具首/末 user 分离使截断位置可判别；无 message-level marker 泄漏）。
  [090 修订 2026-10-06 批4c1，第三方复审 provider PN-2：本决策原「保留 truncate(1)
  现行行为（首条 user）」——该行为其后被截断至最后一条 user 取代（原 truncate(1) 会丢弃
  消息级 marker 并在 tool-first resume 形状下产出悬空 tool_use=必 400），决策面随实现
  归真；场景「warm-up body 恰含至最后一条 user 的前缀」为本决策现行为钉]
- 零回归纪律：028 全部既有场景原样通过——断点布局 `test_breakpoint_over_limit`、预热
  `test_warmup_config_consistency` 与 `test_warmup_failure_fallback`、usage 映射
  `test_anthropic_usage_mapping`、tool_use 双向映射 `test_tool_messages_map_to_anthropic_blocks`、
  skip 零消息级标记 `test_skip_cache_write_no_message_marker`[090 修订 2026-09-11 随 190：
  原「marker 移位单源 `test_plan_reflects_skip_cache_write_marker_shift`」随 penultimate
  变体删除折入该测试]；除「三处错误契约断言
  修正」（ttl "1h" / 顶层字段删除 / 多 system 块数）外零改动。

## 边界

### 允许修改
- crates/shadow-provider/src/anthropic/mod.rs（`apply_cache_control` / `build_body` /
  `plan_breakpoints` / `warm_up` 注释 / `CacheTtl` 类型定义）
- crates/shadow-provider/src/anthropic/tests.rs（三处错误契约断言修正 + 新场景）
- crates/shadow-core/src/agent/mod.rs（仅当 `/compact` 后多 system 形状的集成测试需要；
  生产代码预期零改动）

### 禁止做
- 不改 `Provider` trait 形状与 `stream_chat` 签名
- 不改 marker 移位单源机制（`marker_section` 与 `SectionKind::MessageMarkerPenultimate`
  语义不变；`CacheControlOptions.skip_cache_write` 布尔字段本身保留）[090 修订 2026-09-11 随 190：本条边界由 190 定点解除——`marker_section`/`MessageMarkerPenultimate` 已删除，单源收窄为 `message_marker_placed` 谓词，反污染改为彻底不放消息级 marker]
- 不改 DeepSeek/OpenAI 适配器的消息映射
- 不引入顶层 cache_control / skipCacheWrite 的任何替代 wire 字段（反污染只靠 marker 移位）[090 修订 2026-09-11 随 190：括号内机制描述同上解除；「不引入替代 wire 字段」本身仍然有效]
- 不改 SSE 响应侧解析（sse.rs 归 091/093 范畴）
- 不新增依赖

## 完成条件

### Rule: ttl-wire-values — TTL 只发合法枚举值

场景: 静态 system 断点 TTL 序列化为 1h（critical）
  标签: critical
  测试:
    过滤: test_static_core_ttl_wire_value
    层级: 单元
  假设 一个带 system prompt 与工具表的 ChatRequest
  当 `build_body` 构造请求体
  那么 `body["system"]` cached core 块的 `cache_control` 为 `{"type":"ephemeral","ttl":"1h"}` 且不存在 `"3600s"` 字符串

场景: 默认断点不带 ttl 字段
  测试:
    过滤: test_tools_breakpoint_on_last_tool
    层级: 单元
  假设 同一请求
  当 `build_body` 构造请求体
  那么 工具表末工具与消息级 marker 的 `cache_control` 仅含 `{"type":"ephemeral"}`（无 `ttl` 键）

场景: TTL 类型禁止裸秒数序列化
  测试:
    过滤: test_cache_ttl_no_raw_seconds
    层级: 单元
  当 守卫扫描 anthropic/mod.rs 非测试源码
  那么 不存在 `format!("{ttl_seconds}s")` 或等价的秒数拼接 TTL 模式（TTL 只经 `CacheTtl` 枚举序列化）

### Rule: request-body-top-level — 请求体顶层无 cache_control

场景: skip_cache_write 不产生顶层字段（critical）
  标签: critical
  测试:
    过滤: test_skip_cache_write_no_top_level_field
    层级: 单元
  假设 `CacheControlOptions { skip_cache_write: true }` 的完整请求
  当 `build_body` 构造请求体
  那么 顶层键集合为 Messages API 合法参数（model/max_tokens/stream/system/tools/messages 等）且不含 `cache_control` 键
  并且 messages 数组所有块均无消息级 `cache_control`[090 修订 2026-09-11 随 190：反污染由「彻底不放消息级 marker」实现，原「marker 移位到倒数第二条」语义废除——fork one-shot 前缀自 0 字节发散，移位标记从未读命中]

### Rule: all-leading-system-preserved — 多 system 消息全量保真

场景: compact 后三条前导 system 全部到达 wire（critical）
  标签: critical
  测试:
    过滤: test_all_leading_system_messages_reach_wire
    层级: 单元
  假设 请求消息为 `[system "You are shadow.

Core", system "[compacted session summary]

...", system "[file state] read: a.rs", user "继续"]`
  当 `build_body` 构造请求体
  那么 `body["system"]` 含 4 个块（identity header + cached core + 摘要块 + file-state 块）且后两个块不带 cache_control
  并且 `body["messages"]` 恰含 1 条 user 消息（无任何 system 消息被静默丢弃）

场景: 单 system 现状零回归
  测试:
    过滤: test_static_core_cache_control
    层级: 单元
  假设 单条 system 前导的请求
  当 `build_body` 构造请求体
  那么 system blocks 形状与 028 基线一致（identity header 不缓存 + core 带 1h 断点）且 ttl 断言为 "1h"

场景: 无 system 前导零回归
  测试:
    过滤: test_no_system_message_still_places_marker
    层级: 单元
  假设 无 system 消息的请求
  当 `build_body` 构造请求体
  那么 `body["system"]` 不存在且消息级 marker 照常落位

### Rule: warmup-prefix-shape — warm-up 前缀语义如实钉死

场景: warm-up 前缀语义（截断至最后一条 user）
  测试:
    过滤: test_max_tokens_zero_warmup_body
    层级: 单元
  假设 system + 多轮对话且首条与末条 user 不重合的请求
  当 `warm_up` 构造 max_tokens 为 0 的 body 并经 `warmup_message_prefix` 截断
  那么 `body["messages"]` 恰含截至最后一条 user 的前缀且 `body["max_tokens"]` 为 0
  并且 断言驱动生产截断函数（`warmup_message_prefix`）非测试侧手抄镜像
  （[090 修订 2026-10-06 批4c1，第三方复审 provider PN-2] 原「恰含 1 条消息（首条 user）」
  系退役的 truncate(1) 语义：现行为截断到 LAST user（保尾部 tool_use/tool_result 配对与
  消息级 marker，无 user 消息则 InvalidRequest 降级）；原夹具首/末 user 重合令断言空转，
  重锚后夹具首末 user 分离使截断位置可判别）

场景: warm_up 注释与行为一致性守卫
  测试:
    过滤: test_warmup_comment_matches_behavior
    层级: 单元
  当 守卫扫描 anthropic/mod.rs 的 warm_up 文档注释
  那么 注释不含「carries no user-turn messages」表述（或等价的与「截断至最后一条 user」
  行为矛盾的陈述）

### Rule: wire-regression — 既有 wire 语义零回归

场景: 028 布局与映射基线零回归（critical）
  标签: critical
  测试:
    过滤: test_normal_request_marker_last
    层级: 单元
  假设 028 修复后的基线
  当 `test_normal_request_marker_last` / `test_skip_cache_write_no_message_marker` / `test_tool_messages_map_to_anthropic_blocks` / `test_parallel_tool_results_merge_into_single_user_message` / `test_thinking_block_never_marked` / `test_breakpoint_over_limit` / `test_warmup_config_consistency` / `test_warmup_failure_fallback` / `test_anthropic_usage_mapping` 全部执行
  那么 全部原样通过（断点布局/预热/usage 映射/tool_use 双向映射/skip 零消息级标记不回归）[090 修订 2026-09-11 随 190：两个旧测试名更名（`test_message_marker_placement`→`test_normal_request_marker_last`、`test_skip_cache_write_marker_move`→`test_skip_cache_write_no_message_marker`），`test_plan_reflects_skip_cache_write_marker_shift` 折入后者删除]

场景: 生产链路请求体合法性
  测试:
    过滤: test_all_adapters_serialize_system
    层级: 单元
  假设 三适配器共享的 system 序列化守卫基线
  当 守卫执行
  那么 anthropic 分支原样通过且新增的多 system 断言（4 块形状）一并成立
