# 审核报告：shadow-core / diagnostics 面（2026-10-04 首次复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态首次复审（逐行读当前生产代码 + 跨面接口核对；未跑 cargo） |
| 规模 | 全文件 1083 行（生产 + 文档 1–466；内联测试 467–1083） |
| 参照合约 | 020（主合约）+ 051/062/150/190；跨面另核 005/027/031/176/191/232 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性 + 性能 / 易用性 / 稳定性优化建议 |
| 说明 | 无旧报告（本轮补覆盖缺口） |
| 未做 | 未跑 cargo 全量门禁；未跑 CI 硬门禁实链；未审 `context`/`agent`/`compaction` 本体（仅核对其与 diagnostics 面的接口与数据来源） |

## 0. 结论摘要

诊断面主干纪律成立：滚动窗 `CACHE_WINDOW_MAX=1000` 有界（`mod.rs:146-166,304-345`）、`is_post_compact` 经 `record()` 返回 settled 记录与 wire 恒等（`turn.rs:1197-1240`）、`restore_cache_diagnostics` 精确重建且带未消费 pending 派生（`mod.rs:304-345`）、`run_ci_guard` 对空前缀/无稳态行都判失败而非放绿（`mod.rs:395-435`）、破缓存告警到达全部订阅面并持久化（`turn.rs:1246-1272`，`event.rs:1433-1446`）。**未发现 P1（崩溃/数据损坏/合约硬违反）**。本轮新增 11 条低危项（1×P2 + 3×P3 + 7×P4），最值得处理的是 **DIAG-1**：`conversation` 指纹在归因链中被排在 TTL/idle/服务端之前，而它哈希的是「本回合刚入栈的最新消息」，导致 `TtlExpired`/`IdleGap`/`ServerSide` 三个原因在生产连续回合间实际不可达，破缓存被系统性误报为 "conversation changed"。其次是 **DIAG-2**（CI 守卫在本仓库内找不到任何非测试调用者/转录 fixture，「CI 硬门禁」无法静态证实）与 **DIAG-3/DIAG-4**（热路径分配）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| DIAG-1 | **P2** | `conversation` 指纹覆盖「本回合新消息」，归因先于时间/服务端分支，使 `TtlExpired`/`IdleGap`/`ServerSide` 生产不可达、破缓存恒报 "conversation changed" | `turn.rs:3057,3065-3070`；`mod.rs:456-462`；`agent/mod.rs:4028-4033` |
| DIAG-2 | P3（待核实） | `run_ci_guard` 仓库内无任何非测试调用者与录制转录 fixture，「CI 硬门禁」未在本仓库接线 | `mod.rs:395-435`；`invariant_guards.rs:215` |
| DIAG-3 | P3 | `detect_cache_break` 每次 usage 记录（热路径）分配 `Vec<&TurnUsage>`（最长 1000），可用双遍历免分配 | `mod.rs:222-226`；`turn.rs:1252-1254` |
| DIAG-4 | P3 | `conversation_tail_hash` 每个 provider phase 对最后一条消息整段 `serde_json::to_vec` + FNV，最后消息可能是大工具结果/图片 | `turn.rs:3065-3070` |
| DIAG-5 | P4 | `notify_compaction`/`CacheDiagnosticsPrefix` 公有 API 生产零调用（仅测试），是 `mark_post_compact` 之外的第二入口 | `compaction/mod.rs:978-983` |
| DIAG-6 | P4 | `record()` 每回合克隆整条 `TurnUsage`（含 `String turn_id` + `model`） | `mod.rs:159` |
| DIAG-7 | P4 | token 累加用裸 `+`（`hit+miss`、`hit +=`），理论上 u64 溢出；同文件其余处已用 `saturating_sub` | `mod.rs:196-211,437-443,447` |
| DIAG-8 | P4 | `conversation_tail_hash` 用 `unwrap_or_default()` 吞掉序列化失败，静默降级为空字节哈希 | `turn.rs:3068` |
| DIAG-9 | P4（待核实） | 多 phase 回合只有首个 usage chunk 是 `is_first`，首回合后续 phase 会进稳态窗；是否失真取决于 provider 前缀热度，静态不可断 | `turn.rs:1197` |
| DIAG-10 | P4 | `HitRateSnapshot::get` 用 `unwrap_or(0)` 掩盖本不可能出现的 u64→u32 越界 | `agent/mod.rs:192` |
| DIAG-11 | P4 | `restore_cache_diagnostics` 依赖事件按 `seq`/追加序排列（`events[..index]` + seq 比较）却无 doc/assert | `mod.rs:315-333` |

## 1. 现状与关键机制

- **跨轮 wire-prefix 字节稳定**：请求前缀（system prompt + tool schema）只在 `ContextManager` 冻结；`prefix_fingerprint` 与 wire 同源构造（`turn.rs:3047-3058`）。`run_ci_guard` 对全转录断 `prefix_bytes` 逐字节相等（`mod.rs:400-407`）。
- **稳态命中率**：`steady_state_hit_rate` 累计 `hit/(hit+miss)`，剔除 `is_first` 与 `is_post_compact`（`mod.rs:196-212`）。footer 读 `HitRateSnapshot`（十分之一个百分点，`agent/mod.rs:154-193`；`events.rs:333-339`；`interactive.rs:7109,9180`），`/status` 读 `status_text`（`mod.rs:264-284`；`interactive.rs:6188-6191`）。
- **break 检测/归因**：`detect_cache_break` 以「最近一个比当前高 >5 点的回合」为基线、回退到窗内峰值，要求跌幅 >5 点且绝对丢 ≥2000 hit token（`mod.rs:221-262`），`attribute` 按固定顺序归 8 因（`mod.rs:447-464`）。发射门控 `!is_first && !is_post_compact`（`turn.rs:1252-1256`），事件持久化且子代理 origin 收录（`event.rs:1433-1446`，`store.rs:1129`）。
- **resume 重建**：`restore_cache_diagnostics` 从 `TurnUsage` 事件重建窗口尾部 ≤1000 行，并从尾部 `Compaction` 派生未消费 pending（`mod.rs:304-345`）；CLI 按迁移前盘上版本 `raw_version >= SESSION_VERSION_TURN_USAGE_DIAGNOSTICS(=13)` 门控（`run.rs:516-523`；`lib.rs:262-278`），全部 resume 面经 `seed_from_store`。

## 2. 发现

### P2

**DIAG-1｜`conversation` 指纹遮蔽时间/服务端归因（生产可达的误归因）**
- 位置：`turn.rs:3057`（`prefix_fingerprint` 填 `conversation`）、`turn.rs:3065-3070`（`conversation_tail_hash` = `fnv1a(serde_json::to_vec(messages.last()))`）、`turn.rs:1197`（`TurnUsage` 于 usage chunk 处构造）、`mod.rs:456-462`（归因顺序）。
- 分析：`TurnUsage` 在 provider 的 Usage chunk 到达时构造。此时 `inject` 已把本回合用户消息压入 store（`events.rs:272`），而本回合 assistant 回复尚未压入（`turn.rs:1053` 在 provider phase 返回后）。因此 `messages.last()` 在 phase 0 是本回合用户消息、在工具 phase 是最新工具结果——**每回合/每 phase 都不同**。`attribute` 在 `system_prompt`/`tool_schema`/`model`/`latches` 都相等时，会命中 `conversation` 分支（`:456`）并返回 `ConversationChanged`，永远走不到其后的 `TtlExpired`（`:458`）/`IdleGap`（`:460`）/`ServerSide`（`:462`）。而 provider 缓存是前缀缓存：对话向后追加本不使前缀失效，真正掉命中通常是服务端驱逐/TTL/idle——即诊断把这三种原因系统性误报为 "conversation changed"。仓库内的 `test_cache_break_alert_emitted` 已把这个行为写进断言与注释（`agent/mod.rs:4028-4033`：「Between two loop turns only the conversation tail moves, so the attribution lands on ConversationChanged」）；单元测试 `test_cache_break_detection`/`test_diagnostics_window_rate_and_break_correct`（`mod.rs:569-581,860-884`）用常量 `conversation=0` 的 `steady_turn` 辅助，故看不出该遮蔽。
- 建议修法：三选一。(a) 让 `conversation` 节描述「本回合新增消息之前」的稳定尾（例如对 `messages[..len-1]` 或按回合边界取上一回合末条），使「追加式增长」不算漂移；(b) 把 `conversation` 分支移到 TTL/idle 之后（短间隔的 resume/steer 仍归 ConversationChanged，大间隔优先报 idle/TTL，更接近真因）；(c) 显式区分「纯追加」——若上一窗口尾是本回合存的前缀则不视为漂移。修后必须补一个 loop 级测试断言服务端驱逐形态归 `ServerSide`。

### P3

**DIAG-2｜CI 守卫在仓库内未接线（待核实）**
- 位置：`mod.rs:395-435`（`run_ci_guard`）、`invariant_guards.rs:215`（allowlist 文案称「invoked by the cache-diagnostics CI job」）。
- 分析：全仓 grep `run_ci_guard`/`CiFixture`/`CiTurn` 只命中 `diagnostics/mod.rs` 内联测试与 allowlist 文案；无录制转录 fixture 文件，无 `.github/workflows` 或构建脚本调用它（仓库仅 `.agent-spec/config.yaml`）。背景所述「CI 硬门禁」在静态层面无法在仓库内证实。若确有外部 CI 脚本调用，则本条作废；否则该守卫仅为带单元测试的库函数，门禁未真实生效。
- 建议：在 CI 配置或一个集成测试里用一节录制转录（`CiFixture`）实际调用 `run_ci_guard(fixture, STEADY_STATE_THRESHOLD)`，把硬门禁落到可复现入口；或收敛 allowlist 文案为「库函数，待 CI 接线」。

**DIAG-3｜热路径每次 usage 分配窗口 Vec**
- 位置：`mod.rs:222-226`（`detect_cache_break` 内 `.collect::<Vec<_>>()`）、调用点 `turn.rs:1252-1254`（每个稳态回合调用一次）。
- 分析：窗口上限 1000，每回合分配一次最长 1000 元素的指针 Vec，并两次遍历。`steady_state_hit_rate`（`mod.rs:196-212`）已证明可单遍历免分配；检测只需「当前回合 = 最后一个稳态回合」，基线回扫亦可直接对 `self.records` 逆向迭代，无需物化。
- 建议：去掉 collect，改为 `records.iter().filter(...).rev()` 的迭代器单遍实现；或缓存「稳态记录索引区间」。

**DIAG-4｜会话尾哈希每 phase 整段序列化最后消息**
- 位置：`turn.rs:3065-3070`。
- 分析：`conversation_tail_hash` 对 `messages.last()` 做 `serde_json::to_vec` 再 FNV。工具 phase 的最后一条常是大工具结果（含大文件/图片占位），每 phase 一次 O(size) 分配+哈希。文档（`turn.rs:3061-3064`）称「O(last message) 而非重哈希整会话」，但 last message 本身可能远大于典型用户消息。
- 建议：对最后消息哈希一个上界前缀（如首个 N 字节）并混入长度，或复用一个可增量更新的尾哈希；若需保真检测「丢消息」类漂移，可哈希条数与末条长度+内容摘要。

### P4

**DIAG-5｜`notify_compaction` 第二入口零生产调用**
- 位置：`compaction/mod.rs:978-983`。生产路径实际走 `AgentLoop::end_session_compact -> mark_post_compact`（`agent/compaction.rs:218-224,1290-1294`）；`notify_compaction` 仅被 `compaction/tests.rs:11,321,374` 调用。建议：删除或明确标注为测试/兼容入口，避免与 `CacheDiagnostics::mark_post_compact` 形成双入口漂移面。

**DIAG-6｜`record()` 克隆整条 `TurnUsage`**
- 位置：`mod.rs:159`。为把 settled 记录返回给发射锚而 `usage.clone()`（含两个 `String`）。可在 push 后借用 `records.last()` 组织返回值，或让发射锚读 `records.last()`；如保留克隆，建议文档注明成本。

**DIAG-7｜token 累加裸 `+`**
- 位置：`mod.rs:197-205`（`hit += record.hit_tokens; miss += record.miss_tokens;`）、`mod.rs:406-411`（CI guard 同形）、`mod.rs:437-443`（`turn_rate` 的 `hit + miss`）。建议改 `saturating_add`，与同文件 `saturating_sub`（`:245`）一致；虽现实 token 量远达不到 u64 上限，但 debug 构建下溢出会 panic。

**DIAG-8｜尾哈希吞序列化错误**
- 位置：`turn.rs:3068` `serde_json::to_vec(last).unwrap_or_default()`。序列化失败会静默退化为「空字节哈希」，可能把两个不同尾判为相同（覆盖漂移）。`ChatMessage` 正常可序列化，建议改 `expect("chat message serializes")`（响亮失败）并注释。

**DIAG-9｜首回合多 phase 的 `is_first` 语义（待核实）**
- 位置：`turn.rs:1197` `is_first: self.cache_diagnostics.is_empty()`。首回合若含工具调用，phase 0 记录后窗口非空，phase 1+ 被判为非 first 并进入稳态窗。若 provider 对 phase 1 上报的是「部分预热」命中，会污染门禁反而；若上报的是「已预热」高命中则无碍。静态无法判定 provider 行为，列为待核实，建议加一个多 phase 首回合的显式测试钉语义。

**DIAG-10｜快照访问器 `unwrap_or(0)`**
- 位置：`agent/mod.rs:192`。`publish` 只写 u32 值，越界不可能；`unwrap_or(0)` 会把理论损坏静默显示成 0%（可能触发误导性告警）。建议 `expect` 或直接 `as u32`。

**DIAG-11｜重建假设事件有序但无断言**
- 位置：`mod.rs:315-333`。`last_usage_seq` 取最后一条 usage 的 `seq`，`events[index].seq > seq` 与 `events[..index]` 均假设「索引序 = seq 序」。会话追加路径满足该前提，但函数文档未声明，若上游重排事件会静默派生错误 pending。建议补 doc 前提或用一个 `debug_assert` 校验 seq 单调。

## 3. 性能优化建议

- **免分配检测**（DIAG-3）：`detect_cache_break` 去 `collect`，直接对 `self.records` 逆序单遍；这是每回合都跑的热路径，收益随窗口长度线性。
- **尾哈希降本**（DIAG-4）：对最后消息哈希有界前缀+长度，或缓存上一回合尾哈希做增量比较；工具 phase 的大结果是主要成本。
- **`record` 去克隆**（DIAG-6）：发射锚改读 `records.last()`/返回索引，省每回合两个 String 分配。
- **`restore` 取尾**：当前先 `collect` 全部 usage 再 `drain(..overflow)`（`mod.rs:305-323`）；长会话可先 `rev().take(CACHE_WINDOW_MAX)` 再反转，省一次全量收集与前置 drain。
- **`status_text`/footer 复用**：`status_text` 同时调 `steady_state_hit_rate` 与 `detect_cache_break`（`mod.rs:264-284`），各遍历一次；面板为低频调用，优先级低，可选合批。

## 4. 易用性优化建议

- **/status 补充窗样本信息**：`status_text` 只给命中率与最近告警（`mod.rs:264-284`）。建议追加「window N turns (excluded first/post-compact M)」，让用户知道 n/a 与比率来自多少样本；这是目前最难自查的诊断盲点。
- **footer 累计口径的显性提示**：footer 显示窗口累计比率（`render/mod.rs:6726-6734`），在 1000 回合长窗里单个破缓存回合几乎不移动读数，用户可能只看到告警行而 footer 仍「健康」。背景称累计口径为刻意，但建议在破缓存告警存在时给 `hit` 段加一个警示色/标记（消费方已有 `CacheBreakAlert` 事件），减少「footer 与告警矛盾」的困惑。
- **归因标签可读性**：`ConversationChanged` 的 label "conversation changed" 在 DIAG-1 修好前会掩盖真因；修好后建议保留 "idle gap"/"ttl expired"/"server-side eviction" 与秒级间隔数值（`CacheBreakAlert` 现无 gap 字段，可选增 `gap_secs`，但会动 wire schema，需版本步进，谨慎）。
- **非 interactive 面 /status**：dispatcher 仍返回 "shadow status: ready (N commands)"（`commands.rs:289-292`），与 interactive 面板不一致。190 已把 rpc/serve 的 /status 列为 Out of Scope，此处仅记录，不建议本轮动。

## 5. 稳定性优化建议

- **归因可达性守卫**：DIAG-1 建议修后加一个「loop 级服务端驱逐 → `ServerSide`」与「长间隔 → `IdleGap`」的测试，防止 `conversation` 再次遮蔽；当前这两个原因只有常量指纹的单元测试覆盖。
- **溢出与静默降级**：DIAG-7/DIAG-8/DIAG-10 三处把「裸 `+`/`unwrap_or_*`」改为 saturating/响亮失败，消除 debug panic 与静默错值。
- **重建前提断言**：DIAG-11 为 `restore_cache_diagnostics` 的有序前提加 `debug_assert`，避免上游事件重排时静默派生错 pending。
- **migration/straddle 残余**：跨版本头（v12 头 + v13 二进制尾行）永不重建窗口，已在 `lib.rs:262-278` 明确记录为接受残余——本轮确认代码与文档一致，无需改动（§6）。
- **并发/窗口**：窗口为 `&mut` 独占、跨线程仅经原子快照，无数据竞争面；`HitRateSnapshot` 的 Relaxed 读写对「最终可见」足够（`agent/mod.rs:154-193`）。

## 6. 通过的检查项

- **红线·缓存前缀稳定**：`prefix_fingerprint` 与 wire 请求同源，无旁路自建；`run_ci_guard` 断全转录 `prefix_bytes` 相等（`mod.rs:400-407`）。
- **红线·单源**：`PrefixFingerprint` 经 `pub use shadow_protocol::TurnPrefixFingerprint` 单源别名（`mod.rs:24-29`）；`cause` 只载 `CacheBreakCause::label()` 文本、protocol 不镜像枚举（`event.rs:777-782`，`turn.rs:1262-1270`）；稳态率单源在 `CacheDiagnostics`，快照只是发布通道（`events.rs:325-339`）。
- **unwrap/todo 禁令**：生产段（`mod.rs:1-466`）无 `unwrap()/expect()/todo!()/unimplemented!()/panic!`；全部 `expect` 位于 `#[cfg(test)]`（`mod.rs:467` 起）。
- **文件级 allow/expect**：`diagnostics/mod.rs` 无 `#![allow]/#![expect]`；无 item 级 allow。
- **审计/持久化纪律**：`CacheBreakAlert` 非审计事件（`store.rs:1129`），子代理 origin 收录持久化（`event.rs:1441`），min_session_version=13（`event.rs:1107`）。
- **resume 门控**：CLI 以迁移前盘上版本门控（`run.rs:516-523`），常量在 schema 权威侧（`lib.rs:262-278`），straddle 残余已记录。
- **告警不泄漏进请求**：`/status` 由 host 拦截渲染面板（`interactive.rs:8754-8767,6188-6191`），不进 provider 请求。

## 7. 建议优先级

1. **DIAG-1**（P2）：修正 `conversation` 遮蔽，恢复 TTL/idle/服务端归因可达 + loop 级回归测试。
2. **DIAG-2**（P3）：确认/落地 CI 守卫真实调用链与转录 fixture，否则收敛 allowlist 文案。
3. **DIAG-3 / DIAG-4**（P3）：热路径去分配与尾哈希降本，长会话收益明显。
4. **DIAG-7 / DIAG-8 / DIAG-10**（P4）：溢出与静默降级三点一次清。
5. **DIAG-6 / DIAG-11**（P4）：`record` 去克隆、重建有序前提断言。
6. **DIAG-5 / DIAG-9**（P4）：清理第二入口、钉首回合多 phase 语义。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：020 的诊断主干（滚动窗、稳态命中率、破缓存告警与归因、resume 精确重建）已落地并接线到 `/status`/footer/事件面，但设计明确承诺的两条「CI 硬门禁」路径——`run_ci_guard` 的 CI/集成调用与「录制转录 + mock provider」实链——在仓库内不存在（无 CI 配置、无集成调用者、无转录 fixture），且 `conversation` 指纹使 TTL/idle/服务端三因生产不可达，属设计语义偏离。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| 020 已定决策 | 稳态命中率 ≥99%（spec 标 critical/集成，mock provider + fixture 转录） | 仅单元级 `CiFixture` 实现，无 mock provider 实链、无转录 fixture；`test_steady_state_hit_rate` 落在 `diagnostics/mod.rs` 内联测试 | 部分实现 | `specs/shadow-020-cache-diagnostics.spec.md:19,33-40,70-85`；`crates/shadow-core/src/diagnostics/mod.rs:546,622,677` |
| 020 已定决策 | CI 守卫：跨轮 wire 前缀字节一致 + 命中率阈值，退出码非 0 | `run_ci_guard` 为库函数，无任何 CI 配置/集成调用者；`.github` 不存在 | 未实现 | `crates/shadow-core/src/diagnostics/mod.rs:395-435`；全库仅内联测试调用（`:649,659,689,700`）；无 `.github` |
| 020 已定决策 | 「CI 硬门禁」（hld §6 稳态命中率 CI 守卫断言） | 守卫未接线，静态层面门禁不生效 | 未实现 | `doc/hld.md` §6；`crates/shadow-core/src/diagnostics/mod.rs:395-435` |
| 020 归因 | 破缓存归因到 系统提示/工具/模型/门闩/TTL/idle/服务端 | `attribute` 8 因齐备，但 `conversation` 分支前置使 `TtlExpired`/`IdleGap`/`ServerSide` 生产不可达 | 偏离 | `crates/shadow-core/src/diagnostics/mod.rs:456-462`；`crates/shadow-core/src/agent/turn.rs:3057,3065-3070`；`crates/shadow-core/src/agent/mod.rs:4028-4033` |
| 020 已定决策 | `/status` 显示命中率；snapshot/footer | 实现且接线 | 一致 | `crates/shadow-core/src/diagnostics/mod.rs:264-284`；`crates/shadow-core/src/agent/mod.rs:154-193` |
| 020 已定决策 | 破缓存告警到全部订阅面并持久化进 JSONL | 实现 | 一致 | `crates/shadow-core/src/agent/turn.rs:1246-1272`；`crates/shadow-protocol/src/event.rs:1433-1446` |
| 020 已定决策 | resume 经 TurnUsage additive 精确重建（v13 门控） | 实现 | 一致 | `crates/shadow-core/src/diagnostics/mod.rs:304-345`；`crates/shadow-cli/src/run.rs:516-523` |
| 020 单入口纪律 | 压缩后清理唯一入口 `mark_post_compact` | `notify_compaction`/`CacheDiagnosticsPrefix` 生产零调用，第二入口死面 | 死面 | `crates/shadow-core/src/compaction/mod.rs:978-983`（仅测试调用） |
| 守卫 allowlist 文案 | 声称 `run_ci_guard` 由 CI job 调用 | 与实际（无 CI job）不符 | 文档未回改 | `crates/shadow-cli/tests/invariant_guards.rs:215-216` |

**明确 deferred / excluded（非差距）**

| 项 | 出处 | 性质 |
| --- | --- | --- |
| 前缀稳定纪律本身 | 020 排除范围（005 承接） | 明示排除 |
| 压缩实现 | 020 排除范围（027 承接） | 明示排除 |
| opt-in 遥测 | 020 已定决策（PRD §12.6 独立面） | 明示延后 |
| `--debug` 诊断面 | 020 已定决策（移注 shadow-191） | 明示转移 |
| rpc/serve 的 `/status` | 190 Out of Scope 记录 | 明示排除 |
