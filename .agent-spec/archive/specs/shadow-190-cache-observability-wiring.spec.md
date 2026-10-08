spec: task
name: "shadow-190-cache-observability-wiring"
inherits: project
tags: [cache, observability, compaction, resume, review-fix, done]
depends: [shadow-020-cache-diagnostics, shadow-027-compaction, shadow-028-provider-anthropic, shadow-005-cache-discipline]
estimate: 3d
---
## 意图

<!-- lint-ack: output-mode-coverage — 本合约输出面为事件流与会话 JSONL：文件面已由场景「破缓存告警进事件流」（持久化断言）与「wire 版本步进」覆盖，无独立 file-output 旗标 -->
<!-- lint-ack: error-path — 否定与容错路径已含四条（正常波动不告警/无稳态占位/少消息无 marker/旧版本文件容忍）；网络与无效输入类失败属本合约不改动的既有面 -->

关闭外部评审定夺必修的四项缓存纪律缺口：其一，破缓存告警（`detect_cache_break`/`status_text`）生产零消费，告警经新事件到达 TUI/rpc/serve/audit 全部订阅面，`/status` 从 dispatcher 就绪回执升级为真实诊断面板；其二，压缩 one-shot 请求因缺 system/tools 前缀自 0 字节与主缓存条目发散，`skipCacheWrite` 的 penultimate marker 从未读命中、纯付 1.25x 死写，根治为彻底不放 marker；其三，core 门闩无生产写入点，`/effort` 翻转经 `latch_override` 接入指纹使破缓存归因 LatchFlipped；其四，resume 后 `CacheDiagnostics` 窗口从零累计，经 TurnUsage 事件 additive 扩字段精确重建。命中率分母口径与 OpenAI/DeepSeek 缓存命名空间两项经用户定夺不修（评审 claim 1/2），本合约不触碰。

## 已定决策

- 告警载体为新增 `EventKind::CacheBreakAlert { from_hit_rate: f64, to_hit_rate: f64, drop_tokens: u64, cause: String }`：`cause` 只载 `CacheBreakCause::label()` 的字符串单源（core 枚举渲染、protocol 仅载 wire 文本，不镜像枚举防双源）；发射点在 turn.rs 既有 usage 记录锚（`cache_diagnostics.record` + `publish_hit_rate_snapshot` 之后），`detect_cache_break()` 有则发射，持续破缓存逐回合再发（`test_sustained_cache_break_keeps_alerting` 已钉的持续告警语义随迁）；**仅当刚落窗记录参与检测（非 `is_first` 且非 `is_post_compact`）才发射**——排除行不进稳态窗，`detect_cache_break` 的 curr 停留在上一稳态回合，无门控则同一告警 payload 以新 turn_id 原样重发（评审修复轮根治，由 `test_post_compact_turn_no_stale_alert` 验证）；会话词表收录：`min_session_version` 置 13，父事件经 `persists_mid_turn` 默认持久化，**子代理 origin 的告警加入 `persists_mid_turn` 的子代理 matches 列表**（与 SubagentUsage/SubagentCacheGuard 同列——子代理回合共用 turn 机制同样发射告警，不收录则子代理告警 live-only 丢失）；不进 `is_audit_event` 031 审计投影（缓存性能诊断非审计事实，与 TurnUsage 同类别）；resume 历史重放照常展示（由 `test_cache_break_alert_emitted` 验证发射与归因 label）
- `/status` 为 host-driven 底部模态面板：interactive.rs:3914 的 `SubmitRoute` 增 `Status` 路由臂，`/status` 解析优先于 dispatcher 派发（`/effort`、`/mcp` 同型先例），渲染镜像 `McpPanel` 形态——`StatusPanel` 结构、独立键位 handler（Esc 关闭）、overlay 绘制、`Model` 专属字段；面板内容 = `AgentLoop::cache_diagnostics().status_text()` 逐行（稳态命中率 + 最近告警归因），无稳态数据显示 n/a 行；dispatcher 的 `Builtin::Status` 就绪回执保留为非 interactive 面 fallback（由 `test_status_pane_shows_hit_rate` 验证）
- `skip_cache_write` 请求彻底不放 message 级 marker：`plan_breakpoints` 对 skip 请求至多声明 StaticCoreSystem + Tools 两断点，`MessageMarkerPenultimate` 变体与 `marker_section` 的 skip 分支整体删除（布局与放置共享 `marker_section` 单源同步收窄，094 的 <2 消息无 marker 语义自然包含）；根因注释与 spec 027/028 修订钉入：fork one-shot 经 `keep_eligible` 剔除 system 且 `tools: None`，Anthropic 前缀渲染序 tools→system→messages 使其自 0 字节发散，penultimate marker 从未读命中；无 marker 后该请求 1x 全价不缓存，较 1.25x 死写严格更省（由 `test_skip_cache_write_no_message_marker` 验证全 body 无 message 级 `cache_control`）
- `ChatRequest::skip_cache_write` 文档注释同步修订为「不放 message marker」语义；OpenAI/DeepSeek 适配器零改动（automatic 缓存无 per-request opt-out，claim 2 定夺不修）
- 门闩追踪型写入：`ContextManager` 新增 `latch_override(key, value)` 覆盖写（与 first-write-wins 的 `latch` 共存同一 values 表与 `values_hash`——锁定型旗标与追踪型旗标同一指纹节），`AgentLoop::set_effort` 转发 provider 的同时写 `effort` 槽；`EffortLevel` 增 `as_str` 单源供槽值与展示共用；效果为 `/effort` 与 shift+tab 的每次翻转改变 fingerprint `latches` 节，破缓存归因 LatchFlipped 而非误报 ServerSide（由 `test_effort_flip_attributes_latch` 验证）；`/clear` 清 effort 门闩（fork-at-zero 子会话 + `reset_latches`，门闩表回空集哈希），`/compact` **保留**——provider 档位跨压缩续存（`end_session_compact(false)` 不清门闩），指纹 latches 节须随请求保真：清则哈希翻回空集、此后每次破缓存对压缩前基线误归因 LatchFlipped
- spec 005 门闩范围措辞原地修订：TTL 资格由 provider 能力模型 `TtlPolicy` 声明（1h TTL 官方已 GA、无 beta 头需求），beta 头无实现载体，门闩生产实例 = effort 追踪旗标 + embedder 锁定旗标；`invariant_guards.rs` 的 `set_latch`「awaiting integration」登记撤下，改记 `latch_override`/`set_effort` 消费链
- resume 诊断精确重建：`EventKind::TurnUsage` 增 additive 字段（全部 `#[serde(default)]`）`is_first: bool`、`is_post_compact: bool`、`prefix: TurnPrefixFingerprint`（新共享结构：`system_prompt`/`tool_schema`/`latches`/`conversation` u64 + `model` String，shadow-protocol 定义供事件与 core 诊断共用——core 经 `pub use shadow_protocol::TurnPrefixFingerprint as PrefixFingerprint` 单源别名，无双份定义）；发射点 turn.rs 同锚填充（`record()` 返回 settled 记录，事件读返回值——`is_post_compact` 经 record 消费 pending 排除后回填，wire 恒等于内存窗）；core 增 `restore_cache_diagnostics` 单源装配，CLI resume 装配点取重放事件尾部 `CACHE_WINDOW_MAX` 条 TurnUsage 重建窗口——**按会话原始（迁移前）盘上 HEADER 版本门控：仅 v13+ 会话消费其 TurnUsage 行重建**（v12 及更早的行缺字段，default 出的假稳态标志与零指纹会污染窗口与归因，按空窗口重建与现状一致；`SessionStore::resume` 把 header 就地迁移后装入返回值，内存 header 恒读为 CURRENT 版本、不可作门控面——须取迁移前版本：盘上原始 header 或 `loaded.migrated` 步骤表）；v13 会话重建后排除标志与指纹完整，比率与归因均与关机前一致（由 `test_resume_restores_hit_rate` 验证）；**未消费的后压缩 pending 随窗口一并重建**：尾部 Compaction 事件 seq 新于尾部 TurnUsage 行即派生 `post_compact_pending`，model 取边界前最近 usage 行的 `prefix.model`（wire 唯一可恢复节——`record` 消费 pending 仅按 model 相等判定，哈希节零值不可达），关机前「压缩后未跑回合即退出」形态下首个新回合仍置 `is_post_compact`、稳态窗与告警均不被重warm 污染（由 `test_restore_cache_diagnostics_reinstates_post_compact_pending` 验证）；`/model` 夹在末回合与压缩之间的边缘使派生 model 失真、pending 不被消费（仅归因面偏差，钉为接受残余）；`/clear` 经 fork-at-zero 子会话零事件继承，pre-clear 行天然不进重建面，无需边界处理
- wire `CURRENT_SESSION_VERSION` 12 步进 13——一次步进同时覆盖两形：新落盘 kind `CacheBreakAlert`（`min_session_version`=13）与 `TurnUsage` 的 additive 字段（v12 行缺键走 `#[serde(default)]` 反序列化，读旧不报错）；shadow-contract migration 增 v12→v13 步进与会话快照回归同步；`TurnCompleted` 的 `TurnUsageReport` 镜像不扩——终端自含载荷无诊断重建职责，避免第二指纹源（由 `test_session_version_v13` 验证版本与迁移）
- 诊断口径零变化：`steady_state_hit_rate`、`detect_cache_break`、`status_text` 的算法与阈值不动；本合约只接线不改判（claim 1 分母定夺不修的边界由此钉住）
- [190 修订 2026-09-11 Phase 2 边界扩] marker 根治的机械牵连超出原边界六处，先行收录：penultimate 语义的引入方合约 090/094/096 持有将删除变体与旧测试名的选择器/断言/prose（`test_skip_cache_write_marker_move` 更名 `test_skip_cache_write_no_message_marker`、`test_message_marker_placement` 更名 `test_normal_request_marker_last`、`test_plan_reflects_skip_cache_write_marker_shift` 折入前者删除、`test_skip_marker_absent_on_single_message` 保名改写体），三合约同步修订；compaction/llm.rs 与 compaction/tests.rs 各一处注释描述旧移位机制（行为零改动，仅注释同步）；doc/prd.md §152/§579 两句设计描述同步。`test_skip_marker_absent_on_single_message` 保名是因为 094/100 的选择器绑定仍描述真行为（skip 恒无 message marker 后单消息情形自然包含）
- [190 修订 2026-09-11 Phase 2 评审修复轮] 评审 3 findings 全 CONFIRMED 全处置：(1) plan/wire 计数源漂移——`message_marker_placed` 原被喂两个总体（`plan_breakpoints` 取输入非 system 计数、`map_messages` 取合并后计数），相邻 plain user 合并压阈值（输入 2 → mapped 1）形态下布局声明了 wire 永不放置的消息级断点（评审探针实证）；根治为 `build_body` 先映射后以 `mapped.len()` 喂布局（`plan_breakpoints` 参数更名 `mapped_messages` 自文档化），并增「声明 ⟺ 放置」debug_assert 一致守卫把同总体从文档承诺升级为构造保证，新增 `test_plan_breakpoints_merged_user_run_no_marker`（094 marker-skip-shape 增场景绑定）；守卫首轮即抓到 181 回归夹具的合成退化形态（`assistant_tool_calls` 空调用 → 空 content 的 wire 非法 body，生产面无此形态——turn.rs/context 重建恒带真实调用），夹具随本轮加固为真实 tool_use，守卫对 wire 合法形状严格成立；(2) `plan_breakpoints` 文档注释为 Phase 2 漏改（仍描述 penultimate 移位），整段改写为根治后语义；(3) 三处 pub 项 doc-link 指向私有谓词触发 `rustdoc::private_intra_doc_links`，去方括号改普通代码体（谓词保持私有）。边界补登记 `crates/shadow-provider/src/anthropic/tests.rs`（Phase 2 已实际改动，原清单漏列）
- [190 修订 2026-09-11 Phase 3 边界扩] `EffortLevel` 的定义处是 `crates/shadow-provider/src/openai/mod.rs`（:40），原边界清单只列 provider.rs/anthropic 两处——`as_str` 单源必须落在定义处（`AgentLoop::set_effort` 写 `effort` 门闩槽值/日志/展示共用一拼写，覆盖写语义随 `test_effort_reflip_changes_fingerprint` 验证），边界补登记该文件；同文件 `reasoning_effort_verbatim` 的档位拼写表与 `as_str` 逐字相同，改为委托 `as_str` 返回以消双 match 表（行为逐字不变，wire 值不受本合约改动）
- [190 修订 2026-09-12 Phase 3 评审修复轮] 评审 3 findings 全 CONFIRMED 全处置：(1) resume 重建丢失未消费的后压缩 pending——rustdoc「bit-identical」承诺在「/compact 后未跑回合即退出」形态下破产：重建窗 pending 恒 None，首个新回合的冷重warm 行以 `is_post_compact=false` 落窗，稳态率被拖偏最长 1000 回合且对设计豁免的重warm 发伪告警；根治为 `restore_cache_diagnostics` 尾部派生（决策见上，wire 无 pending 载体，model 为唯一可恢复节）；(2) 告警发射锚对排除行无守卫——post-compact 回合不进稳态窗，`detect_cache_break` 重返回上一稳态回合的同 payload 告警并以新 turn_id 重发（破缓存回合紧接 /compact 即复现），根治为发射门控 `!settled.is_first && !settled.is_post_compact`（`is_first` 形态下 detect 恒 None，门控精确只改排除行语义）；(3) `set_effort` rustdoc 误称「/clear and /compact reset the latch」——/compact 实走 `end_session_compact(false)` 不清门闩且保留才是正确语义（清则指纹对压缩前基线误归因 LatchFlipped），注释与决策句同步修正防维护者按注释把正确代码改错
- [190 修订 2026-09-12 Phase 4 定稿] 表现层三处定稿：(1) 迁移前门控面取态——`read_session` 本已计算 raw_version（VersionTooNew 门控）后丢弃，现随 `LoadedSession` 增 `raw_version` 字段透出（additive 字段；保 resume 单读纪律，CLI 不二次读文件；`loaded.migrated` 步骤表载 target 版本、反推原版本脆弱，弃用该备选）。生产 fork 全为 /clear 的 fork-at-zero（fork_point=0 继承零事件），非零 fork 仅存于 store 测试，故叶会话 raw_version 门控对全部生产形态正确。(2) /status 面板键位词表 = Esc/Ctrl-C 关闭单键（无导航态——纯文本快照无选择目标，McpPanel 的 Up/Down/Toggle 无对应物）；空 lines 防御渲染 n/a 占位行（正常路径 `status_text` 恒发 n/a 行）。(3) 守卫牵连：`status_text` 与 `restore_cache_diagnostics` 两条 allowlist 登记的理由（"pending the status command wiring" / "CLI resume wiring consumes it (190 Phase 4)"）本轮兑现撤下，尺寸钉 40→38；新增 `AgentLoop::restore_cache_diagnostics` 的生产调用在 run.rs `seed_from_store`（resume 装配点），无需登记。既有 `test_enter_applies_slash_and_dispatches` 的 /status→Command 断言随路由变化原地修订（dispatcher 断言保留——非 interactive 面的 dispatcher 回执路径仍活）
<!-- lint-ack: precedence-fallback-coverage — 修订条目所述 dispatcher 去重优先为合约 142 既有机制（test_completion_sources_include_host_slash_commands 钉住），本轮只改写描述文案、不动优先级机制本身 -->
- [190 修订 2026-09-12 Phase 4 评审修复轮] 评审 5 findings 全处置（4 修复 + 1 钉残余）：(1) `AgentLoop::restore_cache_diagnostics` 替换诊断窗口后未重发 `hit_rate_snapshot`——`clear_session` 建立的「替换窗口必重发」不变量被新 wrapper 破坏，resume 后 /status 面板显示恢复率而底栏原子快照停留 None 直至首个新回合落账；根治为赋值后随 `publish_hit_rate_snapshot()`，新增 `test_restore_cache_diagnostics_publishes_hit_rate_snapshot` 钉发布语义（resume-window-restore 增场景绑定）；(2) 补全菜单 `/status` 描述滞留 dispatcher 旧文案 "One-line readiness summary"——interactive 面已升级为缓存诊断面板，`completion_slash_entries` 的 dispatcher 优先使 host 表无法覆盖该名；根治为 `Builtin::Status` 菜单描述改写为面板语义（变体文档随 `/effort` 先例补双面记档：host 拦截于 route_submit 渲染面板，builtin 仅服务非 interactive 就绪回执），interactive.rs 补全夹具同步新文案；(3) straddle 会话（v12 创建的头 + v13 二进制续写的尾行）永不恢复窗口——header 仅 create/fork 写入、append 不改版本，文件级 vintage 门控把带全字段的尾行一并排除；保守方向正确（v12 旧行缺字段会 default 出假标志/零指纹污染归因，逐行猜测哪些行属 v13 是启发式脆弱面），钉为接受残余并随常量文档记档；(4) `draw_status_panel_overlay` 与 mcp/approval 的底 pane 框架尾段（height/y/pane/block/Clear/render，含「rows+1=单顶边框」幻影底边框教训）三处手写复制；根治为抽取 `Renderer::draw_bottom_pane` 单源（教训注释集中化），approval/mcp/status 三面板共用，渲染行为逐字节不变；(5) `DIAGNOSTICS_MIN_SESSION_VERSION = 13` 把 wire vintage 知识硬编码在 CLI 层；根治为常量上移 `shadow_protocol::SESSION_VERSION_TURN_USAGE_DIAGNOSTICS`（schema 唯一真源侧、`CURRENT_SESSION_VERSION` 旁，(3) 的接受残余随其文档记档），run.rs 删本地字面量改引用，protocol 版本测试同钉新常量。边界补登记 `crates/shadow-commands/src/commands.rs`（(2) 的实际落点）
- [190 修订 2026-09-26 context 面复审随车 CTX-2] 门闩重置范围文档漂移清偿：`context/mod.rs`
  模块头与 `Latch::reset` rustdoc 仍写「/clear or /compact」旧措辞（与本约 :21 决策及
  2026-09-12 Phase 3 修复轮 (3) 同源的残留），改「/clear 重置；/compact 保留（合约 190）」；
  `doc/prd.md:153` 同源残留收口（旧句「/clear 与 /compact 才重置」删除、重置范围并入括号
  更正句）；`invariant_guards.rs` 新增文本守卫扫描 context 模块全文——`/compact` 与 latch
  重置同句出现即红（防维护者按旧注释把正确代码改错，Phase 3 教训的机械化；由
  `test_latch_reset_docs_match_contract` 验证，门闩规则增场景绑定）

- [190 修订 2026-10-05 批3b]（第三方复审 DIAG-1，用户定夺=稳定尾）：
  fingerprint 的 `conversation` 节改为哈希「上一回合末」的稳定尾（回合边界
  锚点），本回合纯追加（user 消息、工具结果）不再计入 conversation 漂移
  ——前缀缓存语义下追加不改前缀，TtlExpired / IdleGap / ServerSide 三真因
  恢复可达，破缓存不再被系统性误报为 conversation changed；真漂移
  （compact/rewind/clear 等历史改写）仍归 ConversationChanged。随迁：
  `test_cache_break_alert_emitted` 原「只动 conversation 尾故归因
  ConversationChanged」断言按新语义改写；配 loop 级 ServerSide 归因判别与
  纯追加稳定测试。

## 边界

### Allowed Changes
- crates/shadow-protocol/src/event.rs
- crates/shadow-protocol/src/lib.rs
- crates/shadow-core/src/diagnostics/**
- crates/shadow-core/src/context/**
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/subagent/mod.rs
- crates/shadow-provider/src/anthropic/mod.rs
- crates/shadow-provider/src/anthropic/tests.rs
- crates/shadow-provider/src/provider.rs
- crates/shadow-provider/src/openai/mod.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/tests/invariant_guards.rs
- crates/shadow-commands/src/commands.rs
- crates/shadow-tui/src/render/**
- crates/shadow-contract/src/**
- crates/shadow-contract/tests/contract.rs
- crates/shadow-rollout/src/store.rs
- specs/assets/shadow-155-session-record-sample.jsonl
- specs/shadow-020-cache-diagnostics.spec.md
- specs/shadow-027-compaction.spec.md
- specs/shadow-028-provider-anthropic.spec.md
- specs/shadow-005-cache-discipline.spec.md
- specs/shadow-090-m3-anthropic-wire-contract.spec.md
- specs/shadow-094-m3-anthropic-warmup-wire-compliance.spec.md
- specs/shadow-096-m3-anthropic-tools-wire-translation.spec.md
- crates/shadow-core/src/compaction/llm.rs
- crates/shadow-core/src/compaction/tests.rs
- doc/prd.md

### Forbidden
- 禁止修改 Provider trait 公共形状（marker 根治收敛在 anthropic 适配器内部）
- 禁止改动 OpenAI/DeepSeek 适配器的缓存行为与 `cache_key` 命名空间
- 禁止修改命中率分母、告警阈值、窗口排除口径
- 禁止实现 `--debug` 或任何 DebugTrace 事件（shadow-191 范畴）
- 禁止引入 prompt_cache_key 会话/用途维度分键（claim 2 定夺不修）
- 禁止把 fork 前缀复用（复用父 system/tools + 边界 marker）方案混入本轮（claim 3 定夺选 A）

## Out of Scope
- `--debug` 全表面（PRD §880：请求/响应、缓存诊断冗余面、热加载、重试轨迹）→ shadow-191
- rpc/serve 模式的 `/status` 命令面（告警事件已经到达两面的全部订阅者）
- opt-in 遥测（PRD §12.6 独立面）
- 底栏 steady 口径标签明示或累计口径补充显示（154/176 语义修订，既有开放项）

## 完成条件

### Rule: alert-reaches-user — 破缓存告警到达用户
场景: 破缓存告警进事件流
  测试:
    过滤: test_cache_break_alert_emitted
    层级: 单元
  假设 诊断窗口已有稳态回合且命中率高于阈值
  当 一回合命中跌幅超过 5 个百分点且绝对跌超过 2000 token
  那么 事件流出现 CacheBreakAlert 且 cause 为归因 label 字符串
  并且 该事件作为父事件持久化进会话 JSONL

场景: 持续破缓存逐回合再告警
  测试:
    过滤: test_sustained_break_emits_per_turn
    层级: 单元
  假设 连续多个回合命中持续低于基线
  当 每回合 usage 记录完成
  那么 每回合各发射一条 CacheBreakAlert 而非只发一次

场景: 正常波动不告警
  测试:
    过滤: test_no_alert_on_small_drop
    层级: 单元
  假设 两回合命中跌幅小于 5 个百分点或绝对跌小于 2000 token
  当 第二回合 usage 记录完成
  那么 事件流不出现 CacheBreakAlert

场景: 后压缩排除回合不重发陈旧告警
  测试:
    过滤: test_post_compact_turn_no_stale_alert
    层级: 单元
  假设 上一回合已发射破缓存告警且本会话已标记 post-compact
  当 后压缩重warm 回合 usage 记录完成
  那么 该回合不发射 CacheBreakAlert
  并且 落窗记录仍置 is_post_compact

场景: TUI 渲染告警行
  测试:
    过滤: test_tui_renders_cache_break_alert
    层级: 单元
  假设 事件流含一条 CacheBreakAlert
  当 TUI 消费该事件
  那么 时间线出现含归因文案的告警行

### Rule: status-diagnostic-pane — /status 真实诊断面板
场景: /status 打开诊断面板（2026-09-29 修订：运行状态行上方，不再称「底部」）
  测试:
    过滤: test_status_pane_shows_hit_rate
    层级: 单元
  假设 会话已有稳态缓存数据
  当 用户提交 /status
  那么 模态面板（运行状态行上方闭合盒，010 纪律）显示 status_text 的命中率与告警归因行
  并且 该行不进入任何提供者请求

场景: 无稳态数据显示占位
  测试:
    过滤: test_status_pane_empty_shows_na
    层级: 单元
  假设 会话尚无稳态回合
  当 用户提交 /status
  那么 面板显示 n/a 占位行而非空白

场景: Esc 关闭面板
  测试:
    过滤: test_status_pane_esc_dismiss
    层级: 单元
  <!-- lint-ack: bdd-implementation-detail-step — TUI 合约中键位即行为（169/189 键位场景同型），Esc 关闭是可观测行为断言 -->
  假设 /status 面板已打开
  当 用户按 Esc
  那么 面板关闭且输入编辑器恢复

场景: 面板闭合盒锚定运行状态行上方（2026-09-29 修订）
  测试:
    过滤: test_status_panel_closed_box_above_activity_row
    层级: 单元
    替身: TestBackend 渲染缓冲
  假设 /status 面板打开
  当 TestBackend 渲染
  那么 面板为四边闭合圆角盒、底边框行恰为运行状态行的上一行、
    footer 状态栏完整可见（挂起的编辑器带仅剩上下分隔线为预期形态）

场景: 矮终端键位提示尾锚可见（2026-09-29b 评审修订）
  测试:
    过滤: test_status_pane_small_terminal_keeps_close_hint
    层级: 单元
    替身: TestBackend 渲染缓冲
  假设 内容行数超过卡片内高的 /status 面板（矮终端）
  当 TestBackend 渲染
  那么 尾锚滚动窗口保住 `esc close` 键位行与最新状态行、
    被裁的只有头部内容行（关闭线索绝不静默消失）

场景: /status 不泄漏为提示词
  测试:
    过滤: test_status_routed_not_prompted
    层级: 单元
  当 用户提交 /status
  那么 路由为 host 拦截，提供者不收到任何用户消息

### Rule: no-marker-on-skip — 压缩 one-shot 零缓存写
场景: skip 请求无 message 级 marker
  测试:
    过滤: test_skip_cache_write_no_message_marker
    层级: 单元
  当 构造 skip_cache_write=true 的请求经 anthropic 适配器出 body
  那么 messages 数组所有块均不携带 cache_control
  并且 布局至多声明 StaticCoreSystem 与 Tools 两断点

场景: 正常请求 marker 保持末位
  测试:
    过滤: test_normal_request_marker_last
    层级: 单元
  当 构造 skip_cache_write=false 的多消息请求
  那么 message 级 marker 仍在最后一条消息的最后一个内容块

场景: 少于两条消息无 marker 语义保留
  测试:
    过滤: test_plan_breakpoints_few_messages_no_marker
    层级: 单元
  当 非 skip 请求非 system 消息少于两条
  那么 布局不声明 message 级断点

### Rule: effort-latch-attribution — 门闩生产接线
场景: effort 翻转归因 LatchFlipped
  测试:
    过滤: test_effort_flip_attributes_latch
    层级: 单元
  假设 会话已记录稳态回合且门闩节为空
  当 set_effort 切换档位后下一回合 usage 记录
  那么 指纹 latches 节变化且破缓存归因为 latch flipped

场景: 再次翻转指纹再变
  测试:
    过滤: test_effort_reflip_changes_fingerprint
    层级: 单元
  假设 effort 门闩已写入一值
  当 set_effort 切换到第三档位
  那么 指纹 latches 节再次变化（覆盖写而非首次锁定）

场景: /clear 清空 effort 门闩
  测试:
    过滤: test_clear_resets_effort_latch
    层级: 单元
  假设 effort 门闩已写入
  当 /clear 触发 reset_latches
  那么 门闩表为空且指纹回到空集哈希

场景: 门闩重置范围文档守卫
  测试:
    过滤: test_latch_reset_docs_match_contract
    层级: 单元
  当 扫描 `crates/shadow-core/src/context/mod.rs` 全文
  那么 不存在 `/compact` 与 latch 重置同句的注释或文档（重置范围措辞与 190 决策一致：
    仅 /clear 重置、/compact 保留）

### Rule: resume-window-restore — resume 诊断精确重建
场景: resume 后命中率一致
  测试:
    过滤: test_resume_restores_hit_rate
    层级: 单元
  假设 会话落盘含带新字段的 TurnUsage 事件
  当 resume 装配重放事件
  那么 重建窗口的 steady_state_hit_rate 与关机前逐位一致

场景: resume 重建后底栏快照同步发布
  测试:
    过滤: test_restore_cache_diagnostics_publishes_hit_rate_snapshot
    层级: 单元
  假设 重放事件含带诊断字段的 TurnUsage 行
  当 resume 装配重建诊断窗口
  那么 hit_rate_snapshot 原子快照立即载稳态命中率（底栏与 /status 面板同源，不等首个新回合）

场景: 尾部未消费压缩重建 pending 排除
  测试:
    过滤: test_restore_cache_diagnostics_reinstates_post_compact_pending
    层级: 单元
  假设 落盘事件尾部为 Compaction 事件且其后无 TurnUsage 行
  当 resume 装配重建诊断窗口
  那么 首个新回合落窗置 is_post_compact
  并且 稳态命中率与关机前一致且无伪告警发射

场景: 换模型不消费重建的 pending
  测试:
    过滤: test_restore_cache_diagnostics_pending_respects_model_switch
    层级: 单元
  假设 重建的 pending 以压缩前最近 usage 行的 model 派生
  当 下一回合以另一 model 落窗
  那么 该回合不置 is_post_compact 且 pending 保留至原 model 回合消费

场景: resume 后归因可用
  测试:
    过滤: test_resume_preserves_attribution
    层级: 单元
  假设 落盘事件的 prefix 指纹五节完整
  当 resume 重建后发生 model 变更型破缓存
  那么 归因为 model changed 而非 server-side

场景: 旧版本会话文件容忍
  测试:
    过滤: test_resume_pre_v13_session_tolerated
    层级: 单元
  假设 v12 会话文件的 TurnUsage 行缺新字段
  当 resume 重放
  那么 反序列化走 default 不报错且诊断窗口按空重建

场景: wire 版本步进
  测试:
    过滤: test_session_version_v13
    层级: 集成
  当 新会话落盘
  那么 HEADER 版本为 13 且 migration 链含 v12 到 v13 步进

### Rule: live-verification — 实机行为
场景: [2026-09-29 修订] pty 实机 /status 面板开合与键盘归还
  审核: human
  测试:
    过滤: test_pty_status_pane_opens_and_dismisses
    层级: 集成
  假设 真机 pty 运行 shadow 交互会话（修订注：旧选择器
    test_tmux_status_pane_and_alert 零匹配恒 skip 退役；告警行渲染由
    单元场景 test_tui_renders_cache_break_alert 承载）
  当 提交 /status 观察面板、Esc 后提交 /exit
  那么 面板实机可见（status 行与 "esc close" 键位提示）、
    Esc 归还键盘且 /exit 真实退出

场景: 服务端驱逐形态归因 ServerSide（2026-10-05 批3b修订新增）
  测试:
    过滤: test_cache_break_server_side_attribution_reachable
    层级: 单元
  当 连续回合纯追加消息且命中率大幅跌落（system/tool/latch/model 均不变）
  那么 归因为 ServerSide（不再被 conversation 节遮蔽）

场景: 回合内追加不改 conversation 指纹（2026-10-05 批3b修订新增）
  测试:
    过滤: test_conversation_fingerprint_stable_under_append
    层级: 单元
  当 同一回合内 user 消息与工具结果相继入栈、逐 phase 记录指纹
  那么 各 phase 的 conversation 节相等且等于上一回合末的稳定尾
