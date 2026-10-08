spec: task
name: "shadow-216-stream-idle-retry-and-window-raise"
inherits: project
tags: [fix, provider, core, protocol, tui, contract, reliability, done]
depends: [shadow-095-m3-idle-message-single-source-and-retry-loop-hygiene]
estimate: 1d
---

## 意图

处置 2026-09-20 方舟网关瞬态停摆连环杀死回合的事故（会话 01a0bf2a：5 次 `stream idle
timeout`，全在流中段，死前已有 1–150 个流块；用户手动重发 4 次全部可愈）。两个 shadow 侧
缺陷：(1) DeepSeek/OpenAI 默认 30s 空闲窗对 reasoning 模型合法长停顿过紧，与 anthropic
的 60s 家族不对称；(2) 流中段 idle 死亡零重试——dispatch 级适配器重试环（429/503/网络）
在流返回后即退场，流相位没有孪生机制。参考实现均已内建该层：codex
`responses_retry.rs` 流重试预算 5 + 指数退避 + `Reconnecting... n/max` UI 面；CC
`withRetry` 预算 10 + 500ms 指数退避 + 系统消息重试提示。本合约把「60s 家族同值窗 +
core 流相位有界重试 + 类型化重试事件面」固化为类级不变量。

## 已定决策

- **空闲窗 60s 家族同值**：`STREAM_IDLE_TIMEOUT` 30s→60s（deepseek/openai；
  anthropic 60s 原值，过时注释同步），三适配器同值（216 修订 084/091/095 的冻结条款）。
- **读超时后备恒严大于空闲窗**：三适配器 reqwest 客户端
  `.read_timeout(config.request_timeout + config.stream_idle_timeout)`——传输后备永远晚于
  `with_idle_timeout` 触发，provider 层 idle 唯一权威（091）在任何配置下不被架空。
- **流相位重试环落 core**：`drive_turn` phase 错误环新增一臂，仅对瞬态类
  （`Upstream { status: 0, message == STREAM_IDLE_MESSAGE }` idle 杀流、`Network`
  流中传输错误、`Upstream { status: 500..=599 }` 流中 5xx——codex
  `is_retryable` 同族的传输+服务器族）且预算 >0 时触发；同请求自消息存储
  重建（字节相同，缓存前缀热，输入侧近零代价）；hook 面无（回合终局 Stop/StopFailure
  已覆盖）。
- **预算 3**：`STREAM_RETRY_BUDGET = 3`。对 codex 5 / CC 10 的刻意偏差：每次中段重发
  整段重生成输出 token，且耗尽路径须可对真实退避梯（0.5s+1s+2s）单测。
- **退避复用单源**：`ExponentialBackoff`（500ms × 2ⁿ ±20% 抖动，cap 30s），
  每回合一个实例跨重试走梯（codex `ResponsesStreamRetryState` 同构），不新写退避。
- **Retry-After 尊重（dispatch 层）**：三适配器 429/503 臂解析
  `parse_retry_after`（秒数形式；HTTP-date 回落梯子；120s 封顶），该次重试以服务器
  指令替代退避间隔（CC `getRetryAfter` / codex `retry_delay` 语义）；解析行为由
  Retry-After 秒数指令单源解析 场景钉死。
  <!-- lint-ack: decision-coverage — 指向 Retry-After 秒数指令单源解析 场景（matcher 对跨行决策词切分不稳，场景锚词 `parse_retry_after` 在场景步逐字出现） -->
- **预算 3 场景钉死说明**：预算 3 由 预算耗尽保持 timeout 分类 场景（恰 4 次派发 + 恰 3 条面）与 idle 杀流后同请求重发成功 场景（恰 2 次派发）共同验证。
- **先事件后睡**：先发 `StreamRetried` 面再 sleep（codex 顺序——用户先看见
  重连提示，再等待）；退避 sleep 与 cancel flag 竞速（197 形态），中断不再等满退避。
  <!-- lint-ack: precedence-fallback-coverage — 时序由「idle 杀流后同请求重发成功」场景的「`StreamRetried` 面先于重发派发的任何事件」步与测试时序断言（retried_pos < fresh_pos）验证，非 fallback 链形态 -->
- **词汇表 v21**：`StreamRetried` 事件变体（serde 内标签 `stream_retried`，
  attempt 与 `max_retries` 计数 u32——codex n/max 形态）；`CURRENT_SESSION_VERSION`
  20→21，EVENT-line-only 加法变更、header 恒等；`shadow-contract` 迁移步 + shipped
  changelog 双登记；TUI 折叠为 warn notice（attempt N/M 形态）并隔断半截文本与重生流
  （Notice 块之后 Assistant 块自动另开）。
- **范围收窄**：非瞬态类零变化（in-band 200 错误体、4xx、auth 等仍终态——重发只会
  重复拒绝）；`REQUEST_TIMEOUT` 常量与请求级超时语义不动；dispatch 级
  `is_retryable` 判定集合不变（Retry-After 只替换等待间隔，不扩可重试类）。
- **显式偏差（对标 CC/codex）**：预算 3（codex 5/CC 10）；无跨模型/跨传输 fallback
  （shadow 单活跃 provider、无 WS 传输，属架构级特性非重试层）；无 CC 持续
  unattended 重试模式（v1 非目标）；keep-alive 失效连接清理由 reqwest 连接池在错误
  时逐出承担（CC `disableKeepAlive` 场景的等价物）。
  <!-- lint-ack: decision-coverage — 偏差声明声明的是「不做什么」，无可验证的用户可见行为；预算 3 的可验证面由耗尽与成功两场景承载 -->
  <!-- lint-ack: observable-decision-coverage — 同上：fallback/unattended 是明确排除的架构特性，排除面无观测输出可断言，PRD/HLD 另有记载 -->
- **重试边界投影（2026-09-21 评审修订）**：一条 `StreamRetried` 废弃其同 `turn_id`
  紧邻前导的流片段游程（回溯至首个非流片段事件——已完成相位的段被工具消息锚定为保留）。
  判定单源=protocol 的 `abandoned_stream_indices`（delta 与整块形式同判），折叠投影单源=
  `retained_streamed_text`；全部 `streamed_text` / `streamed_reasoning` 折叠消费面走单源
  ——resume/检查点重建（`reconstruct_messages`，run/rpc/serve/TUI resume 四入口同源）、
  `shadow run` stdout 与 --json 文本面、子代理注入报告、memory dream 摘要与 recall
  选择器——废弃片段不进任何重建前缀（与活会话消息存储字节一致，缓存前缀第一法则），
  报告/预算也不为幻影字节计费。
- **跨 turn 防护（2026-09-22 评审修订）**：`StreamRetried` 的抛弃分支比对其自身
  `turn_id`——仅废弃同 turn 的开放游程；live 交错（187 附录 A #1）下异 turn 开放
  游程按相位边界锚定保留（旧行为丢弃异 turn 活文本、保留本 turn 已废弃半截，
  与声明的「of its own turn_id」恰好相反）。不匹配不回溯：游程被异 turn 片段
  打断后不再「紧邻前导」，保守保留是窗口语义的诚实读法
- **干净 EOF 显式排除（2026-09-21 裁定）**：零 chunk 干净关流（`EmptyResponse`）不入
  瞬态族——空流可能是语义性拒答，重发只会重复；家族与 codex `is_retryable` 严格对齐。
  <!-- lint-ack: decision-coverage — 排除面无用户可见行为可断言；禁止做条款与 in-band 拒绝场景承载相邻语义 -->
- **usage 记录面不动（2026-09-21 评审澄清）**：重试的再次派发按 020 每调用模型照常
  `record`——多轮工具回合本就同 `turn_id` 多行，重试行与同前缀行同构，非双记录缺陷。
  <!-- lint-ack: decision-coverage — 澄清「不做什么」，020 场景承载可观测面 -->

## 边界

### 允许修改
- crates/shadow-provider/src/lib.rs
- crates/shadow-provider/src/deepseek/mod.rs
- crates/shadow-provider/src/openai/mod.rs
- crates/shadow-provider/src/anthropic/mod.rs
- crates/shadow-core/src/agent/turn.rs
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/agent/hooks.rs
- crates/shadow-protocol/src/event.rs
- crates/shadow-protocol/src/lib.rs
- crates/shadow-contract/src/migration.rs
- crates/shadow-contract/src/versioning.rs
- crates/shadow-contract/tests/contract.rs
- crates/shadow-tui/src/render/mod.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-core/src/subagent/mod.rs
- crates/shadow-core/src/subagent/tests.rs
- doc/hld.md
- specs/shadow-084-m2-provider-idle-timeout-symmetry.spec.md
- specs/shadow-091-m3-anthropic-reliability-symmetry.spec.md
- specs/shadow-095-m3-idle-message-single-source-and-retry-loop-hygiene.spec.md
- specs/shadow-155-m4-session-log-delta-consolidation.spec.md
- specs/shadow-209-subagent-review-fixes.spec.md
- specs/shadow-215-subagent-record-full-injection-bounded.spec.md

### 禁止做
- 不改 `STREAM_IDLE_MESSAGE` 词汇与 core 分类匹配方式（095 单源纪律：匹配经符号引用，
  非测试源码无字面量）
- 不改 dispatch 级 `is_retryable` 判定集合与适配器重试环（`max_retries` 语义原样）
- 不改 `REQUEST_TIMEOUT` 常量与请求级超时语义
- 不为非 idle 错误类开启流相位预算（Auth/InvalidRequest/BadFrame/4xx 永不重发）
- 不为干净 EOF 零 chunk（`EmptyResponse`）开启重试（2026-09-21 裁定：空流可能是语义性
  拒答，重发只会重复；家族与 codex `is_retryable` 严格对齐）
- 不新增依赖

## 完成条件

### Rule: idle-window-family-aligned — 三适配器空闲窗 60s 同值且后备不架空

场景: 默认空闲窗为 60s 常量（critical）
  标签: critical
  测试:
    过滤: test_openai_stream_idle_timeout_default
    层级: 单元
  假设 三适配器 config 默认链
  当 `OpenAIProviderConfig::new` 与 deepseek config 构造
  那么 `stream_idle_timeout` 与 `STREAM_IDLE_TIMEOUT` 常量字节相等（60s 家族同值）

场景: 读超时后备恒严大于空闲窗（critical）
  标签: critical
  测试:
    过滤: test_stream_read_timeout_backstop_exceeds_idle_window
    层级: 单元
  当 守卫扫描三适配器非测试源码的 reqwest 构造
  那么 `read_timeout` 派生式为 request_timeout 加 `stream_idle_timeout`（任一适配器
    回退裸 request_timeout 即失败）

场景: 084 家族守卫零回归
  测试:
    过滤: test_idle_timeout_family_guard
    层级: 单元
  假设 084 建立的 `with_idle_timeout` 家族结构守卫
  当 守卫扫描三适配器 stream_chat 尾部
  那么 包裹原样在位（窗值变更不改包裹结构）

### Rule: stream-retry-loop — 流中段 idle 有界重试

场景: idle 杀流后同请求重发成功（critical）
  标签: critical
  测试:
    过滤: test_stream_idle_retry_then_succeeds
    层级: 单元
  假设 第一次派发的流产出部分文本后以 `STREAM_IDLE_MESSAGE` idle 错误终止
  当 `drive_turn` phase 错误环消费到该错误且预算在
  那么 经 `ExponentialBackoff` 退避后恰发 2 次请求且事件面恰一条
    `StreamRetried` attempt 1
  并且 `StreamRetried` 面先于重发派发的任何事件（先事件后睡）
  并且 无终态 Error 事件且持久化的助手回复为重生文本

场景: 预算耗尽保持 timeout 分类（critical）
  标签: critical
  测试:
    过滤: test_stream_idle_retry_budget_exhaustion_fails_as_timeout
    层级: 单元
  假设 `STREAM_RETRY_BUDGET` 预算 3 加末次共 4 次派发均以
    `STREAM_IDLE_MESSAGE` idle 错误终止
  当 重试梯走完
  那么 恰发 4 次请求且 `StreamRetried` 面恰 3 条（attempt 1..3）
  并且 终态 Error 事件 kind 为 timeout 且 `TurnCompleted` failure 同类

场景: 流中传输错误重发成功（critical）
  标签: critical
  测试:
    过滤: test_network_stream_error_retries_then_succeeds
    层级: 单元
  假设 第一次派发的流以流中传输错误（连接重置族）终止
  当 `drive_turn` phase 错误环判定该错误属瞬态传输族且预算在
  那么 恰发 2 次请求且事件面恰一条 `StreamRetried` attempt 1
  并且 重发后回合成功

场景: in-band 拒绝非瞬态不重发
  测试:
    过滤: test_in_band_upstream_error_skips_stream_retry
    层级: 单元
  假设 派发流以 in-band 200 错误体（上游拒绝请求）终止
  当 回合驱动消费到该错误
  那么 恰发 1 次请求且零 `StreamRetried` 面（重发只会重复拒绝）

场景: Retry-After 秒数指令单源解析
  测试:
    过滤: test_parse_retry_after_seconds_directive
    层级: 单元
  假设 服务器 `Retry-After` 指令的秒数形式、HTTP-date 形式与病态值
  当 `parse_retry_after` 解析
  那么 秒数形式产出等待时长、病态值 120s 封顶、date 与缺失形式回落退避梯

场景: 既有 idle 分类零回归
  测试:
    过滤: test_stream_idle_timeout_kind_is_timeout
    层级: 单元
  假设 永不产出的挂起流（contract 044 基线）
  当 流相位预算耗尽后回合失败
  那么 终态错误事件 kind 仍为 timeout

### Rule: stream-retried-wire-face — stream_retried 词汇 wire v21 登记

场景: v21 双登记与未来版本拒绝（critical）
  标签: critical
  测试:
    过滤: test_session_version6_registration_and_roundtrip
    层级: 集成
  假设 迁移注册表与 shipped changelog 双登记面且 `CURRENT_SESSION_VERSION` 为 21
  当 v21 步存在性检查与 `StreamRetried`（`stream_retried`）serde roundtrip 执行
  那么 两登记表均含 v21 步且词汇 roundtrip 保真且 v22 头被 UnknownVersion 拒绝

场景: 旧版头 ride 到当前版
  测试:
    过滤: test_session_version_three_registered_and_v2_loads
    层级: 集成
  假设 v2 头经恒等步链迁移
  当 `migrate_header` 执行
  那么 applied 恰为 3..21 且 header version 落 21 且内容保留

场景: v13 链零回归
  测试:
    过滤: test_session_version_v13
    层级: 集成
  假设 v12 头迁移基线
  当 迁移执行
  那么 applied 恰为 13..21（v21 恒等步入链）

场景: v7 文件事件逐字保留
  测试:
    过滤: test_v7_session_migrates_to_v8_untouched
    层级: 集成
  假设 v7 会话文件基线
  当 整文件迁移
  那么 header ride 到 21 且事件行逐字节保留

场景: 重试面不触发 hook
  测试:
    过滤: test_hook_face_tool_covers_five_faces_structural
    层级: 单元
  假设 163 派发表穷尽覆盖全部 `EventKind` 变体
  当 `StreamRetried` 变体加入词汇
  那么 映射为 None（无 hook 面）且映射单测原样通过

### Rule: tui-retry-notice-face — 重连提示隔断半截流

场景: 重连提示隔断半截文本与重生流（critical）
  标签: critical
  测试:
    过滤: test_stream_retried_notice_separates_regenerated_stream
    层级: 单元
  假设 时间线已有部分文本
  当 `stream_retried` 事件折叠、随后新文本 delta 到达
  那么 提示行渲染于部分文本与重生文本之间（重生文本开新块不并入旧块）

### Rule: retry-boundary-projection — 重试边界废弃片段不进任何投影面

场景: 协议边界扫描废弃同回合片段（critical）
  标签: critical
  测试:
    过滤: test_abandoned_stream_indices_retry_supersedes_same_turn_run
    层级: 单元
  假设 事件切片含更早回合的完整文本与同回合部分文本加 `StreamRetried` 加重生文本
  当 `abandoned_stream_indices` 扫描
  那么 仅同回合 `StreamRetried` 前导片段废弃且更早回合文本与重生片段保留

场景: 相位边界锚定保留（critical）
  标签: critical
  测试:
    过滤: test_abandoned_stream_indices_phase_boundary_anchors_retention
    层级: 单元
  假设 同回合已完成相位的文本后随工具消息再加失败相位片段加 `StreamRetried`
  当 `abandoned_stream_indices` 扫描
  那么 仅失败相位片段废弃（已完成相位文本被工具消息锚定为保留）

场景: 跨 turn 重试不废弃异 turn 开放游程（critical）
  标签: critical
  测试:
    过滤: test_abandoned_stream_indices_cross_turn_retry_keeps_foreign_run
    层级: 单元
  假设 父回合片段游程后随子代理回合片段再加父回合 `StreamRetried`（live 交错）
  当 `abandoned_stream_indices` 扫描
  那么 零废弃且两段文本均保留（异 turn 游程锚定保留，不丢活文本不留废弃半截）

场景: 整块形式同判与连续重试链
  测试:
    过滤: test_abandoned_stream_indices_whole_block_forms_and_chain
    层级: 单元
  假设 整块 `AssistantText` 与 `ReasoningDelta` 混合切片带连续 `StreamRetried`
  当 `abandoned_stream_indices` 扫描
  那么 整块与 delta 同判且无开放游程的重试零废弃且连续重试逐段废弃

场景: 保留投影排除废弃片段
  测试:
    过滤: test_retained_streamed_text_joins_without_abandoned_fragments
    层级: 单元
  假设 重试切片与无重试切片各一
  当 `retained_streamed_text` 折叠
  那么 重试切片仅产重生文本且无重试切片全量折叠（216 前语义不变）

场景: 重建面跳过废弃片段（critical）
  标签: critical
  测试:
    过滤: test_reconstruct_retry_boundary_drops_abandoned_partials
    层级: 单元
  假设 会话事件含已完成相位文本与重试废弃片段加重生文本
  当 `reconstruct_messages` 重建且 `assistant_text` 折叠
  那么 重建助手消息恰为已完成相位文本加重生文本且 run 输出面同判（废弃片段不进前缀）

场景: 子代理报告排除废弃片段（critical）
  标签: critical
  测试:
    过滤: test_report_excludes_retry_abandoned_partial
    层级: 单元
  假设 子代理首派发流产出部分文本后 idle 死亡
  当 回合层重发治愈且收割投影执行
  那么 父可见报告恰为重生文本（废弃片段不入报告且报告预算不为幻影字节计费）
