# 审核报告：shadow-core / compaction 面（2026-10-04 首次复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态首次复审（逐行读当前生产代码 + 跨面接口核对；未跑 cargo） |
| 规模 | 5 文件 / 4725 行（mod.rs 1293、tests.rs 2415、collapse.rs 394、llm.rs 318、restore.rs 305）+ 跨面 agent/compaction.rs 1295、agent/turn.rs 相关段 |
| 参照合约 | 027（主）、066/073/076/098/102/104/106/110/114/115/117/173/178/179/198/199/200/201；红线取自 `specs/project.spec.md` Forbidden |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性 + 性能 / 易用性 / 稳定性优化建议 |
| 说明 | 此次为覆盖缺口补审（此前 `doc/review/` 无 shadow-core-compaction 报告） |
| 未做 | 未跑 cargo 全量门禁；未做真机压缩冒烟；未审 TUI picker / SDK harness 细节 |

## 0. 结论摘要

压缩子系统的骨架（回合化压缩、user 位摘要、verbatim keep 区、双帽 + 基座断言、微压缩 head 保护、PTL 类型化重试、恢复臂与熔断、collapse 请求视图投影、partial pivot）与 173/198/199/200 的既定决策总体吻合，红线面（缓存前缀不可混、单源、禁 SQLite、无 unwrap/todo）保持干净。但 find 到一条**在生产可达、违反合约不变量且能把自动压缩推入熔断**的缺陷（keep 区对 parts 消息的边界截断），以及 restore 顺序与文件状态不可达等 4 条 P2、若干 P3/P4 级健壮性与性能问题。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| C-1 | P1 | parts 消息命中 keep 区边界截断时同时保留 `content` 与 `content_parts`，截断失效 → keep 帽/基座帽可被击穿 | `compaction/mod.rs:803-817` |
| C-2 | P2 | restore 假定 `FileState.read` 是「最近在后」，但生产来源 `file_state_from_events` 按字典序排序 → 恢复优先级与 179「最近使用序」不符 | `restore.rs:65-88` vs `mod.rs:1284` |
| C-3 | P2 | `FILE_STATE_MAX_PATHS` 只限条数不限字节，173 声称的「最坏态基座 ≤ 45k」不成立 | `mod.rs:37,48,707-716` |
| C-4 | P2 | collapse 收尾用新的整段 `turn_timeout` 包裹，未复用 drive_turn 的墙钟 → 单回合可超 2× limit，与注释「同一墙钟」矛盾 | `agent/turn.rs:468-497` |
| C-5 | P2 | live 会话期间 `file_state` 从不刷新 → 全量自动压缩的 `[file state]`/179 恢复在新会话恒空、长会话陈旧 | `agent/compaction.rs:187-207,1271`；`interactive.rs:771` |
| C-6 | P3 | `compact_partial` 不套 `keep_eligible` 过滤，与 full 路径不一致；工具/系统/旧 marker 会进入摘要请求 | `mod.rs:589-611` vs `mod.rs:661-666` |
| C-7 | P3 | 每个回合边界都 `keep_region(messages).len()` 全量克隆 + 全量分词，仅为取计数 | `collapse.rs:186` |
| C-8 | P3 | `compact()` 在 session-memory 分支前无条件克隆整份 eligible 会话；LLM 路径再克隆两次 | `mod.rs:661-664`；`llm.rs:214-243` |
| C-9 | P3 | 预截断按 `candidate.remove(0)` 丢头（O(n²) 搬移），且 budget 未计入指令 prompt | `llm.rs:159-176` |
| C-10 | P3 | `COMPACT_BASE_MAX_TOKENS=45k` 为绝对值、不由 budget 派生 → 小窗口（33k–80k）下基座可 ≥ 阈值甚至 ≥ 有效窗口 | `mod.rs:37`；`context/mod.rs:57-72` |
| C-11 | P3 | session-memory 最小保真门把「非空行数」当「消息数」，5 行小摘要即可通过 | `mod.rs:731-733` |
| C-12 | P3 | 生产无 `summary.md` 写方，session-memory 策略生产不可达；`CompactionError::SessionMemory` 为死变体 | `mod.rs:92,666` |
| C-13 | P3 | 当 `rebuild_head_len == len-2` 时微压缩恒等 no-op，仍发 Compaction 事件并标记 post-compact | `mod.rs:520-548`；`agent/compaction.rs:389-410` |
| C-14 | P3 | `projected_used_tokens` 在有 anchor 时不减新 stage 的 savings，stage 后首个触发点高估 | `agent/events.rs:345-357` |
| C-15 | P4 | `format_compact_summary` 用 `while replace` 收敛三连换行，O(n²) | `prompt/texts.rs:112-114` |
| C-16 | P4 | `compact()` 在被调方内部 `drop(guard)` 后继续 rebuild，与 `compact_partial` 的持锁 rebuild 不对称 | `mod.rs:684-697` |

## 1. 现状与关键机制

- **触发**：`AgentLoop::compact_for_turn`（`agent/compaction.rs:453`）先跑时间基微压缩（空闲 > 30min，`drop_stale_tails`），命中即短路；否则读 `projected_used_tokens`，过阈值且熔断未开才发 `pre_compact` 并跑一轮全量 `Compactor::compact`（`agent/compaction.rs:604-624`）。
- **执行**：`Compactor` 用 `tokio::sync::Mutex` 单轮互斥（`mod.rs:352`）；session-memory 优先后 full 回退（`mod.rs:666-703`）；摘要由 `LlmSummaryGenerator` 一次性发送，显式 `skip_cache_write: true` 不留缓存尾（`llm.rs:96-108,243`）；PTL 按 `PromptTooLong{used,limit}` 精确丢头，最多 3 次（`llm.rs:26,160-176`）。
- **重建**：`[system: [file state]]`（可选）+ `[user: 摘要]` + verbatim keep 区（新→旧装填、旧→新输出，`mod.rs:784-820`），随后 179 恢复消息由 agent 追加并在追加后记录 `rebuild_head_len`；`finish_store_replacement` 统一清 collapse store / usage anchor / request cache / read ledger（`agent/compaction.rs:1140-1180`）。
- **恢复/fork/pivot**：198 恢复臂复用 manual 同权压缩（`agent/compaction.rs:1013`）；199 partial 以 rollout seq 为枢轴、`from` 保前缀字节、`up_to` 剥旧 marker（`mod.rs:589-616`）；200 collapse 在请求视图投影 staged span，真实 PTL 时本地 drain 后重试（`agent/compaction.rs:881-905`）。
- **关键不变量**：摘要帽 20k、keep 帽 20k、基座帽 45k（`mod.rs:28-37`）；缓存前缀压缩前后不可混（重建即换 base + 重置命中基线，`mod.rs:953`）。

## 2. 发现

### P1

**C-1｜parts 消息边界截断产生双面消息并击穿 keep/基座帽**（`compaction/mod.rs:803-817`）
`keep_region` 对边界消息走 `ChatMessage { content: Some(fitted), ..message.clone() }`（`:812-815`）。若该消息是 `content=None + content_parts=Some(..)` 的 parts 消息（`ChatMessage` 文档明确 content 与 content_parts 互斥，`provider.rs:98-107`；生产入口 `agent/events.rs:544` 的图片提交即产生 `user_parts`），`..message.clone()` 会把 `content_parts` 原样留下：既违反「两face 互斥」不变量，又使截断对真正上线的 parts face 完全失效——两家适配器都以 parts 覆盖 `content`（`anthropic/mod.rs:1239-1262` 忽略 content；`openai/mod.rs:559-590` 用 parts 覆盖 `content`），图片与全文照发。代价是 keep 区可超 `COMPACT_KEEP_TOKENS`；`assert_base_within_budget`（`:707-716`）只对 45k 兜底，因此「摘要 20k + keep 20k+溢出 + file state」可触发 `BaseOverBudget` → 自动压缩连续失败 → 熔断（正好是 173 review fix 要防的终局）。
**建议**：截断分支依 face 分派——parts 消息剔除/重建 `content_parts`（或清空 `content_parts` 后仅留截断文本），保证任一时刻只有一个 face 非 None；并把该分支纳入 `test_keep_boundary_message_truncated` 的 parts 变体。

### P2

**C-2｜restore 的「最近使用序」被排序破坏**（`restore.rs:65-88`；`mod.rs:1284-1285`）
`restore_messages` 文档与实现都假定 `FileState.read` 记录顺序是 oldest→newest，于是 `.iter().rev()` 得到 most-recent-first（`restore.rs:80-87`）。但生产唯一来源 `file_state_from_events` 先 `read.sort()` 再 `truncate`（`mod.rs:1284-1285`，测试 `tests.rs:1075-1104` 固化该排序）。因此实际恢复顺序是「字典序倒序」，与 179 的「按最近使用序取最多 5 个」不符：目录前缀靠后的文件（如 `/tmp/z…`）永远优先于真正刚读的 `/tmp/a…`。
**建议**：`FileState` 另存一份按事件序的去重列表（或保存 (seq,path)），公告文本用排序副本保证 118 确定性，restore 用事件序副本；或让 `file_state_from_events` 保留最后出现序（去重时后写覆盖）。

**C-3｜file state 只限条数不限字节，基座帽不成立**（`mod.rs:37,48,707-716`）
173 论证要求 `FILE_STATE_MAX_PATHS=512` 使「最坏态基座恒在断言余量内」，但 512 条只是条数：路径字节未限，`rebuild` 拼出的 `[file state]` 文本（`mod.rs:832-843`）长度随路径深度线性增长。512 条 100 字符路径 ≈ 12.8k token，叠加饱和的摘要帽 20k + keep 帽 20k 即 >45k，`assert_base_within_budget` 失败 → 自动压缩熔断。现有测试 `test_file_state_stays_system_role`/`test_compact_base_within_budget_cap` 均用空或小 file_state，未覆盖该组合。
**建议**：对 `[file state]` 文本整体设 token 帽（如与常量绑定的 `FILE_STATE_MAX_TOKENS`），超帽时按确定性顺序截断路径；或把基座断言改为「摘要帽 + keep 帽 + file state 帽」的显式可证上界。

**C-4｜collapse 收尾给了第二段整墙钟**（`agent/turn.rs:468-497`）
回合主体被 `timeout(limit, drive_turn)` 包裹（`:468-471`），成功后收尾又对 `collapse_stage_at_boundary` 单独 `timeout(limit, ..)`（`:491-493`）。两段各自用满 `limit`，单回合实际可到 ~2×limit，与注释「sits INSIDE the same whole-turn wall clock … never extends the turn past the configured limit」（`:486-489`）直接矛盾；`with_turn_timeout` 文档将 limit 定义为整回合墙钟（`agent/mod.rs:833`）。
**建议**：记录回合起始 `Instant`，收尾用 `limit - elapsed` 作为剩余预算；或把 staging 纳入同一外层 future。

**C-5｜live 期间 file_state 从不刷新**（`agent/compaction.rs:187-207,1271`；`interactive.rs:771`）
`file_state` 仅由装配时的 `with_compactor`/`set_compaction_inputs` 与压缩 outcome 合并赋值（grep 全库无第二处赋值），而 outcome 携带的正是传入值（`rebuild` clone）。CLI 只在 resume 时装配（`interactive.rs:771`），run 模式仅在 resume 有事件时（`run.rs:2408-2414`）。结果：新会话的自动压缩 file_state 恒空 → 179 恢复与 `[file state]` 公告在生产主路径完全不可达；长会话在装配后新产生的 spill 路径也永不进入。110 spec 把来源定义为「装配时重建」，故非直接违约，但能力事实失效。
**建议**：回合收尾（或 spill 发生时）从本回合 `ToolResult{Spilled}` 增量更新 `self.file_state`；或在 `compact_for_turn` 触发前用当前事件流重建。

**C-6｜partial 摘要请求不过滤 ineligible 消息**（`mod.rs:589-611` vs `661-666`）
full 路径先 `keep_eligible` 过滤（`mod.rs:661-666`，173 review fix 的单一归属），`llm::generate_inner` 因此把过滤当调用前提（`llm.rs:130-137`）。但 `compact_partial` 的 `From` 传整个 `messages`、`UpTo` 传 `..=pivot`（`mod.rs:598-611`），把 tool 消息、system 记录、旧 `[compacted session summary]` 一并交给摘要请求：既让工具 payload 消耗摘要预算（173 明令排除），也可能在片段首条为 assistant/system 时踩 Anthropic「首条须 user」的 400。`filter_summarizable`（`llm.rs:246`）仅在 `#[cfg(test)]` 下存在，生产 partial 无从调用。
**建议**：partial 请求前也走同一 `keep_eligible` 过滤（方向域过滤后再过滤消息资格），把该规则提为生产可用单源。

### P3

**C-7｜每回合边界克隆整个 keep 区仅为计数**（`collapse.rs:178-188`）
`collapse_span_candidates` 用 `messages.len().saturating_sub(keep_region(messages).len())` 求 `keep_start`（`:186`）。`keep_region` 会按帽装填并 clone 最多 ~20k token 的消息体，且对每条 eligible 消息全量分词。该函数在**每个成功回合收尾**被调用（`agent/turn.rs:490`），无候选时也照跑 → 长会话每回合一次 O(context) 分配 + 分词。
**建议**：加只计数不 clone 的 `keep_region_len(messages) -> usize`（同一次遍历只累加 token），候选扫描用计数版；或缓存上回合结果并只在 store 变更时重算。

**C-8｜`compact()` 无条件克隆整份 eligible 会话**（`mod.rs:661-664`）
`summarizable` 在 session-memory 判断（`mod.rs:666`）之前构建，命中 session-memory 时这份深拷贝纯浪费；full 路径下 `LlmSummaryGenerator::generate_with_instructions` 再 `messages.to_vec()`（`llm.rs:214-243`），`generate_inner` 又 `candidate = messages.to_vec()`（`llm.rs:140`），最多三次全量深拷贝。大 tool 会话内存与延迟明显。
**建议**：把 `summarizable` 下沉到 full 分支内构建；`generate_inner` 直接消费入参所有权（trait 已收 `Vec`/可改 `&[ChatMessage]` 时用 Cow），避免重复 clone。

**C-9｜预截断 O(n²) 且漏算指令 prompt**（`llm.rs:159-176`）
`while tokens > budget { candidate.remove(0) }` 每次 `remove(0)` 触发整段 memmove，最坏 O(n²)；且 `tokens` 只估会话消息，未计入 `summarize_instruction_with_head` 追加的 `COMPACT_SUMMARY_PROMPT`（`mod.rs`/`texts.rs` 的多 KB 资产）与前端 system 前缀，故预截断通过后仍可能超窗，只能靠 PTL 重试兜底。
**建议**：用 `VecDeque`/`drain(..drop_count)` 批量丢头（同 `drop_ptl_gap` 的做法），并把指令 prompt 的 token 计入 `input_budget` 侧。`drop_ptl_gap`（`llm.rs:269-296`）已用 `drain` + 增量累计，可复用为单源。

**C-10｜基座帽是绝对值、不与预算耦合**（`mod.rs:37`）
`COMPACT_BASE_MAX_TOKENS` 恒 45k，而 `autocompact_threshold = effective_window - 13k`（`context/mod.rs:57-72`）。当 `effective_window < 58k`（支持下限 33k，`context/mod.rs:78-83`）时阈值已低于 45k：压缩后基座可 ≥ 阈值 → 每回合立即重新触发压缩；更小窗口下基座甚至可 > 有效窗口 → 立即 PTL。173 的「两头帽叠加不得逼近阈值窗口」在该区间失效。
**建议**：把基座上限派生为 `min(45k, autocompact_threshold - margin)`（需让 Compactor 持有 budget，已持有），并在窗口过小时给出可观测诊断。

**C-11｜最小保真门把行数当消息数**（`mod.rs:731-733`）
`preserved_messages = summary.lines().filter(|l| !l.is_empty()).count()`，与 027「保留 ≥5 条消息」的语义不符：一份 5 行标题的极小 `summary.md` 即可通过门，随后被采纳为压缩结果，可能比不压缩丢失更多上下文（且 truncate 后不再复检，`mod.rs:748-756`）。
**建议**：门改成 token 阈值唯一（或 token≥X **且** 行数≥5），并把「消息数」按真实消息边界（如空行分段）统计。

**C-12｜session-memory 策略生产不可达 + 死错误变体**（`mod.rs:92,666`）
全库无任何写入 `{session_id}.summary.md` 的生产代码（grep 仅测试写、CLI 读路径），`session_summary_path` 生产恒为 `None`（`run.rs:2420` 仅在文件已存在时 Some）。因此 027 的「session-memory 优先」在生产从不执行；`CompactionError::SessionMemory` 也从未被构造（`compact()` 读到坏文件只回退，`mod.rs:666-676`）。
**建议**：要么落地一个 summary.md 写方（按 173 同形态生成的落盘），要么在 dev-plan 明确该策略为「外部/未来写入方」并标注不可达；删除或启用在产变体，避免审查误判为已覆盖。

**C-13｜微压缩恒等 no-op**（`mod.rs:520-548`；`agent/compaction.rs:389-410`）
`head_end` 的 PRIMARY 源是 `rebuild_head_len`，`tail_start` 最低取 `len-2`；当 `rebuild_head_len == len-2`（重建后只追加 2 条消息）时 `tail_start == head_end`，`kept` 等于整店，但 `micro_compact` 仍返回 `Some`，`compact_for_turn` 照发 `Compaction(Micro)` 事件、`end_session_compact` 并重置 idle 锚。173 review fix 只修了词法游走的退化，未覆盖 `rebuild_head_len` 这一主源。
**建议**：`drop_stale_tails` 在 `head_end >= tail_start`（无中段可丢）时返回与原等价的标记，调用方据此跳过事件与 post-compact 标记。

**C-14｜有 anchor 时新 stage 的 savings 不参与触发估算**（`agent/events.rs:345-357`）
`projected_used_tokens` 仅在无 anchor 时减 `collapse_savings()`；stage 发生在回合收尾（请求/用量报告之后），故 stage 后下一回合的 anchor 仍按未投影前缀计价，触发点被高估，可能提前自动压缩。仅持续到下一次 usage 报告。
**建议**：anchor 记录其覆盖前缀内已投影的 savings（或在 stage/drain 时失效 anchor），使显示与触发对称。

### P4

**C-15｜`format_compact_summary` 收敛三连换行 O(n²)**（`prompt/texts.rs:112-114`）
`while formatted.contains("\n\n\n") { formatted = formatted.replace("\n\n\n", "\n\n") }` 在大量空行的病态摘要上反复整串分配。
**建议**：单次遍历或 `split`/`join` 收敛。

**C-16｜full 路径提前 `drop(guard)`**（`mod.rs:684-697`）
`compact()` 在摘要 await 后立即 `drop(guard)` 再做 truncate/rebuild，`compact_partial` 则持锁到 rebuild 完成，二者不对称；虽 rebuild 只用入参、无共享可变状态，语义上仍无理由提前放锁。
**建议**：与 partial 对齐，持锁至 rebuild 完成（或注释说明放锁理由）。

## 3. 性能优化建议（LLM 调用、前缀重建、clone、分配、IO）

1. **消除重复全量 clone**：C-8（`summarizable` 下沉 + 生成器所有权传递）。
2. **每回合 O(n) → 增量**：C-7（keep 区计数版）、collapse 候选扫描按 store revision 缓存。
3. **丢头批量化**：C-9（`drain`/`VecDeque` 替代 `remove(0)`）。
4. **分词缓存**：`estimate_tokens` 逐字符遍历被 `projected_used_tokens`、`keep_region`、`collapse_span_candidates` 反复调用；可对消息内容做一次 token 估计并缓存（store revision 失效），避免同回合多次全量扫描。
5. **同步读盘**：`compact()` 在 async 且持锁路径上 `std::fs::read_to_string`（`mod.rs:668`）；单文件小，但可移入 `spawn_blocking` 或读盘前完成。
6. **`format_compact_summary`**：C-15。

## 4. 易用性优化建议（压缩可见性/交互、错误信息）

1. **熔断提示可操作化**：`compaction_breaker_open` 文案已说明「manual /compact 或 reset」（`agent/compaction.rs:700-716`），可再附本次失败原因（BaseOverBudget vs SummaryFailed vs PTL）以便用户判断。
2. **恢复不可见**：179 恢复的文件只在消息尾部出现，TUI 无「已恢复 N 个文件」的提示；建议在 Compaction 事件/诊断里带恢复路径与条数（不改 wire variant，走既有 Error/notice 或渲染层）。
3. **session-memory 状态不可解释**：由于 C-12，用户/运维无法从界面得知「为何总是全量」；建议在启动诊断（doctor）标注 summary.md 缺失即 session-memory 不可用。
4. **partial 方向后果提示**：199 已在二级浮层提示缓存后果（spec），实现侧可复核 `up_to` 的「前缀缓存失效」文案是否对所有 provider 一致。

## 5. 稳定性优化建议（触发幂等、恢复、损坏、并发）

1. **幂等**：C-13（微压缩 no-op 抑制）；collapse.stage 的去重（`agent/compaction.rs:860-874`）已做重叠跳过，可保留。
2. **恢复/触发对称**：C-14（anchor 与 savings 对称），避免压缩触发点抖动。
3. **损坏摘要**：`compact()` 对不可读 summary 已回退 full（`mod.rs:666-676`，测试 `tests.rs:1544`），可补一条「可读但 UTF-8 边界截断」的日志；C-11 的门建议一并收紧。
4. **并发**：C-16（放锁对称）；另注意 `manual_compaction_round` 每次新建 `production_compactor()`（`agent/compaction.rs:404-410`）→ 新 mutex，与 auto 驱动实例的锁不共享；同 loop 串行下无碍，但若未来多任务驱动需统一复用 `self.compactor`。
5. **小窗口护栏**：C-10 的派生上界 + `ensure_supported_window`（`context/mod.rs:85-98`）应联动，避免压缩后立刻再触发。

## 6. 通过的检查项

- **红线：缓存前缀不可混** — 重建即换 base + `request_cache=None` + 命中基线重置（`mod.rs:953`，`agent/compaction.rs:1140-1160`）；partial `from` 保 `..=pivot` 原样、`up_to` 剥旧 marker（`mod.rs:598-616`）；LLM 摘要 `skip_cache_write: true`（`llm.rs:243`）与请求字段（`llm.rs:100`）一致，未污染主命名空间。**通过**（C-1 是 keep 帽而非前缀混用；C-14 仅估算偏高）。
- **单源**：摘要消息构造单源 `summary_message`（`mod.rs:824-830`），CLI resume 重建经同一函数（`run.rs:642,656,936`）；marker 谓词单源 `is_compacted_marker`（`mod.rs:1041`）；keep 资格单源 `keep_eligible`（full 路径消费，partial 例外见 C-6）；截断/分词单源 `truncate_tokens`/`estimate_tokens`。**通过**（C-6 为 partial 旁路）。
- **unwrap/todo!/mock**：生产代码（`mod.rs`/`collapse.rs`/`llm.rs`/`restore.rs`）无 `unwrap()/todo!()/unimplemented!()/panic!`；唯一 `expect` 在 `#[cfg(test)]` 的 `lock_for_test`（`mod.rs:438`）。**通过**。
- **lint 放宽**：无 file 级 `#![allow]/#![expect]`；仅 `mod.rs:457` 一处 item 级 `#[expect(clippy::unused_async, reason=..)]`。**通过**。
- **禁 SQLite / 向量**：本面仅文件与内存状态（`summary.md` 只读、`CollapseStore` 内存态、append-only 事件），无嵌入式库/embedding。**通过**。
- **占位/mock**：无占位实现；`TruncatingGenerator` 为测试双/无 provider 回退，生产构造点均走 `with_provider`（`agent/compaction.rs:404`）。**通过**。

## 7. 建议优先级

1. **C-1**（P1）：修 keep 区 parts 面截断，补 parts 边界测试。
2. **C-4**（P2）：collapse 收尾复用整回合剩余墙钟。
3. **C-2**（P2）：restore 用事件序而非字典序。
4. **C-3**（P2）：`[file state]` 字节上界或基座帽可证化。
5. **C-5**（P2）：live 增量刷新 file_state。
6. **C-6**（P3）：partial 摘要请求过 `keep_eligible`。
7. **C-10**（P3）+ C-13/C-14：小窗口护栏、微压缩 no-op 抑制、anchor/savings 对称。
8. **C-7/C-8/C-9**（P3 性能）：keep 计数版、clone 下沉、丢头批量。
9. **C-11/C-12**（P3）：session-memory 门与写方/死变体定夺。
10. **C-15/C-16**（P4）：文案/实现卫生。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：198/199/200 三合约的功能主体与场景测试全部落地（恢复臂、partial 选择器、wire v16 与迁移、塌缩 store/投影/drain、三条 v1 边界），201 的报告文件与 `AUDITED_SHARED_SURFACES`/`MAIN_COMPACT_RESET_SURFACES` 双常量也在库且被守卫读盘核对；本节差距收敛为「200 的两 config 键只在 run/interactive 装配面生效」「201 审计报告证据行陈旧且 filehistory 节对象错位」「样例配置未回写」三类接线/文档缺口，无「功能主体未实现」项。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| 198 已定决策 | 主请求 PTL/媒体超限 → 恢复臂（剥图 → 整会话压缩）+ 熔断联动 | 全部实现，15 场景测试各 1 处命中 | 一致 | `crates/shadow-core/src/agent/compaction.rs:958-1035`；`crates/shadow-core/src/agent/mod.rs:16278-16562` |
| 198 兄弟路径纪律 | `RequestTooLarge` 新变体枚举进 `is_permanent_client_error` 等谓词 | 已入判定表并有专测 | 一致 | `crates/shadow-provider/src/backoff.rs:36,542-543`；`crates/shadow-provider/src/reduce.rs:30-45` |
| 198 作用域 | 恢复臂仅主线程主请求，subagent 不安装 | 子 loop 装配点不调 `with_reactive_recovery` | 一致 | `crates/shadow-core/src/subagent/mod.rs:1232-1252` vs `:2391` |
| 199 已定决策 | `/compact select` 精确词入口 + 方向浮层 + picker | 实现（路由/渲染/round 三处） | 一致 | `crates/shadow-cli/src/interactive.rs:8410,8679,1568-1670` |
| 199 wire v16 | `Compaction{mode?,pivot_seq?}` + 迁移步骤 | 字段、迁移、版本登记齐备 | 一致 | `crates/shadow-protocol/src/event.rs:406-417`；`crates/shadow-protocol/src/lib.rs:143`；`crates/shadow-contract/src/migration.rs:207-217`；`crates/shadow-contract/src/versioning.rs:464-477` |
| 199 边界消费者盘点 | resume/TUI/066 fork/194 facts/audit 五面 mode 感知 + 守卫钉枚举 | 五面均在，守卫测试在 | 一致 | `crates/shadow-cli/src/interactive.rs:21745-21871`；`crates/shadow-cli/src/run.rs:893` |
| 199 方向 prompt 资产 | 两专用资产 include_str! 单源 | 两资产常量在 | 一致 | `crates/shadow-core/src/prompt/texts.rs:79-83` |
| 200 v1 边界① | collapse store 内存态不落盘 | 兑现（per-loop 私有，无持久化面） | 一致 | `crates/shadow-core/src/compaction/collapse.rs:52-70` |
| 200 v1 边界② | subagent 不启用塌缩 | 兑现（仅主装配调 `with_collapse_enabled`） | 一致 | `crates/shadow-core/src/agent/mod.rs:796-798`；`crates/shadow-core/src/subagent/mod.rs:1232-1252` vs `:2392` |
| 200 v1 边界③ | TUI 零改动（仅模型可见面） | 兑现（TUI 无 context-collapse 引用；有专测） | 一致 | `crates/shadow-tui/src/render/mod.rs`（无 collapse 投影引用）；`test_tui_timeline_unchanged_with_staged_collapse` |
| 200 已定决策 | `collapse_model`/`collapse_stage_tokens` 经 008 六层合并与白名单注册 | `COMPACTION_KEYS` 已注册为接受集，但 `set_collapse_config` 仅 run/interactive 调用；rpc/serve/SDK 主 loop 以默认值启用 | 部分实现 | `crates/shadow-config/src/lib.rs:2452-2506`；`crates/shadow-cli/src/run.rs:3880-3884`；`crates/shadow-cli/src/interactive.rs:729-730`；`crates/shadow-cli/src/rpc.rs:379`（无 `set_collapse_config`）；`crates/shadow-sdk/src/harness.rs:74,145` |
| 200 配置文档 | 键随 008 单源进样例 | `shadow.toml.example` 有 `[memory]` 无 `[compaction]` | 文档未回改 | `shadow.toml.example:151-167` |
| 201 已定决策 | `AUDITED_SHARED_SURFACES` 十面单源 | 常量 10 项，报告十节一一对应 | 一致 | `crates/shadow-core/src/agent/compaction.rs:28-39`；`doc/reference/post-compact-isolation-audit.md` |
| 201 已定决策 | `MAIN_COMPACT_RESET_SURFACES` 主线程重置面 | 常量 9 项 + 守卫断言 | 一致 | `crates/shadow-core/src/agent/compaction.rs:45-58`；`crates/shadow-core/src/agent/mod.rs:17815-17816` |
| 201 交付物 | `doc/reference/post-compact-isolation-audit.md` 存在 | 存在且守卫测试从盘读文件核对 | 一致 | `crates/shadow-core/src/agent/mod.rs:17591-17606` |
| 201 逐面 file:line 证据 | 每面至少一条 file:line | 报告多处引用已漂移（`subagent/mod.rs:946-949` vs 现 `build_child_loop` 1215/1232、`agent/mod.rs:282` 实为访问器、`compaction.rs:50-74` 实为常量区） | 文档未回改 | `doc/reference/post-compact-isolation-audit.md:6,22,40,74,112,116` vs `crates/shadow-core/src/subagent/mod.rs:1215,1232`；`crates/shadow-core/src/agent/mod.rs:282`；`crates/shadow-core/src/agent/compaction.rs:50-59,184,201` |
| 201 filehistory(193) 面 | 审计对象=193 `FileHistory`（`Arc` 共享于 `ToolContext`） | 该节证据主体讲的是 179 `FileState`，标题与证据对象错位 | 文档未回改 | `doc/reference/post-compact-isolation-audit.md:69-80` |
| 201 shared-risk 处置 | shared-risk 当轮修复 | 报告零 shared-risk；处置解析臂仅有合成测试 | 一致（无风险面） | `crates/shadow-core/src/agent/compaction.rs:114-140`；`crates/shadow-core/src/agent/mod.rs:17751-17775` |

**明确 deferred / excluded（非差距）**

| 项 | 出处 | 性质 |
| --- | --- | --- |
| collapse store 跨重启持久化 | 200 排除范围：「后续合约」 | 明示延后 |
| TUI 塌缩指示器 / 折叠段落呈现 | 200 排除范围 | 明示排除 |
| 塌缩与 partial compact 相互感知 | 200 排除范围 | 明示排除 |
| drain/投影与 193 rewind、194 facts 的交互感知 | 200 排除范围 | 明示排除 |
| 预计算压缩 / 后台压缩任务 | 198 排除范围（用户排除项） | 明示排除 |
| 恢复过程的进度流式呈现 | 198 排除范围 | 明示排除 |
| 区间多选 / 多枢轴压缩、用户附言入口 | 199 排除范围 | 明示排除 |
| CC `postCompactCleanup` 逐项对齐 | 201 排除范围 | 明示排除（报告以对照表说明） |
