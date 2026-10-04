# 审核报告：shadow-hooks（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码与测试 + 旧 finding 逐条复核 + 生产派发面核对；未跑 cargo） |
| crate 规模 | 3814 LOC（7 个 `.rs`：src 6 = event 381 / http 50 / lib 38 / registry 255 / runner 1203 / tests 1721，tests 1 = four_kinds 166；另 README 197） |
| 依赖位置 | 仅依赖 `shadow-protocol`；被 `shadow-core`（派发/收割）、`shadow-config`（可达集单源）、`shadow-cli`（退出漏斗/热加载）、`shadow-execpolicy`（词汇表单源校验）、`shadow-sdk`（`HookRegistry` 再导出）消费 |
| 参照合约 | 013（系统/词汇表/公告前提）、079（决策矩阵/进程组）、081（HTTP 单源）、085（rewake 快照）、088（退出分类单源）、127（输出 cap，runner 注释引用）、163（label/env/零开销）、184（F2 可达集/F4 收割/F6 prompt）、228（config_change 外生产）、229（八触发面/续跑/feedback）、230（cwd_changed）、232（dir_added） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁（cargo test/clippy/fmt 一律未执行）；未审 TUI 渲染细节、audit 投影实现、serve 常驻生命周期等 crate 边界外的实现，仅核对其与 hooks 的接口点 |

## 0. 结论摘要

执行器本体的工程纪律仍然扎实且较旧报告有系统性收敛：fail-open 版 `kill(-pgid)` 哨兵已改为 fail-closed（`runner.rs:1104-1120`）、`rewrite` 缺 `input` 不再伪造改写（`runner.rs:875-884`）、cap 常量已下沉 `shadow-protocol` 单源（`runner.rs:1017`）、公告纯 stdout 前提已写进用户文档并加诊断告警（`runner.rs:744-754`）、`config_change` veto 在 spec/矩阵/配置三面同步退役并改为外生产事件、`reap_in_flight` 更名 `reap_at_exit` 且文档钉死「仅退出路径」、rewake 记录加帽 `REWAKE_RECORD_CAP`（`runner.rs:176-189`）。旧报告 8 条 finding 全部收到明确处置。

本轮新发现集中在**生产装配面而非执行器内核**：退出收割把「成功完成」的 async 钩子也当成失败落盘（P1，写错数据且用户可见）；`in_flight` 注册表无上界（P2）；用户面配置样例的事件词汇表停留在 12+4，与 23/21+2 的生产现实矛盾（P2）；此外有一批注释/文档陈旧计数与一个「只声明不产出」的 `asyncRewake` 程序化通道（P3/P4）。

| 编号 | 严重度 | 一句话 | 位置 | 归属 |
| --- | --- | --- | --- | --- |
| NF-1 | **P1** | 退出收割把成功完成的 async 钩子也入队为 `hook_failed`（reason="ok"），污染会话 JSONL / 审计 / TUI 告警 | `core/agent/hooks.rs:1035-1047`，`runner.rs:541-560` | 本轮新发现 |
| NF-2 | P2 | `in_flight` 注册表只 push 不清理，仅在退出时 drain；长会话（serve）按 async 派发次数无界增长 | `runner.rs:282,489-495,541` | 本轮新发现 |
| NF-3 | P2 | `shadow.toml.example`（及字节镜像 `SAMPLE_CONFIG`）仍写「12 个可触发 + 4 个无生产者会报错」，与 23/21+2/0 矛盾且漏 7 个事件 | `shadow.toml.example:218-223`，`shadow-cli/src/lib.rs:1037-1042` | 本轮新发现 |
| NF-4 | P3 | `asyncRewake`/`Rewakes`/`RewakeRecord` 生产面无人消费（配置不可表达、全仓无调用方），整套通道为测试专用 | `runner.rs:126-192,180-189`，`config/lib.rs:3004-3011` | 本轮新发现 |
| NF-5 | P3 | `blocked` 公告遇信号死亡（exit code None）不否决、退化为 Failed；注释「无视退出码」对该分支不成立 | `runner.rs:672-676` | 本轮新发现 |
| NF-6 | P3 | README「hook 能拿到什么」表缺 232 的 `added_dir`/`dirs` 与 `SHADOW_ADDED_DIR`/`SHADOW_DIRS` | `README.md:131-139`，`runner.rs:949-955` | 本轮新发现 |
| NF-7 | P4 | 多处陈旧计数注释（"16 v1 core"、"20 faces since 230"、"16 event names"、spec 013 意图"28/16"） | `lib.rs:4`、`event.rs:171`、`config/lib.rs:2620,2695`、`specs/shadow-013-*.spec.md:11` | 本轮新发现 |
| NF-8 | P4 | `hooks_reachable_event_names()` 只列 reachable(21)，不含 external(2)；现拒绝集为空使其错误不可达，但列表本身不完整 | `config/lib.rs:2742-2747,2781-2786` | 本轮新发现 |
| NF-9 | P4 | 目录名含路径分隔符时 `join_paths` 失败，`SHADOW_DIRS` 静默缺失，与 stdin JSON 的 `dirs` 出现分歧 | `runner.rs:952-955` | 本轮新发现 |
| NF-10 | P4 | 诊断路径最坏 3 次解析同一 stdout；`Rewakes` 每次 `len/snapshot` 加锁克隆 | `runner.rs:744-763,833-867` | 本轮新发现 |
| — | — | 旧 HK-1..HK-8 全部收到处置（0 条仍原样存在） | 见 §1 | 旧 finding |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| HK-1 | `config_change` veto 生产不可达，却仍写入 spec/矩阵/CLAUDE.md | **已修复/已变更** | veto 杠杆退役且 `config_change` 改为外生产事件：`event.rs:139-155`（不在 reachable）、`event.rs:160-181`（`externally_produced_events = [ConfigChange, SessionEnd]`）、`allowed_decisions(ConfigChange)` 落零杠杆默认臂 `event.rs:358-380`、`hook_failure_events` 只按退出码分类（`core/agent/hooks.rs:437-470`）；配置侧 `hooks_unreachable_events()` 现为空、`[hooks.config_change]` 可加载（`config/lib.rs:2729-2737,2781-2786`，测试 `config/lib.rs:3460-3488`） |
| HK-2 | 公告要求 stdout 纯 JSON，前置输出静默丢决策且文档未写 | **已修复（文档 + 诊断；解析仍严格）** | 用户面写明纯 stdout 前提：`README.md:95`（并见排错行 `README.md:182`）、`shadow.toml.example:243-247`；新增诊断谓词/告警 `runner.rs:744-754`；行为锚测试 `tests.rs:155,188,218`（杂音丢决策但出告警）；`CLAUDE.md:14` 记前提 |
| HK-3 | `rewrite` 缺 `input` 静默退化为原输入 | **已修复** | `parse_rewrite` 缺 `input` 即返回 `None`（`runner.rs:870-884`）；测试 `tests.rs:128-153` |
| HK-4 | `kill_process_tree` 的 `unwrap_or(-1)` fail-open（会 `kill(1)`） | **已修复** | 改 `let Ok(pgid) = i32::try_from(pgid) else { return }`（`runner.rs:1104-1120`）；结构守卫 `tests.rs:249-270` |
| HK-5 | cap 常量靠文本扫描守卫与 core 保持相等 | **已修复** | 直接 `pub use shadow_protocol::CHILD_OUTPUT_CAP_BYTES`（`runner.rs:1005-1020`），守卫/双常量退役 |
| HK-6 | `SHADOW_*` 明文载荷与审计脱敏不对称，边界未写清 | **已修复（边界已入 spec/源码）** | spec 013「禁止做」现显式界定「白名单只管继承环境；stdin/`SHADOW_*` 载荷含操作原文属既定语义边界」（`specs/shadow-013-*.spec.md:37`）；源码注释同述（`runner.rs:925-948`） |
| HK-7 | `reap_in_flight` 的 `cancelled` 宣告不真取消；写法绕 | **已修复/已变更（仍不真取消，已文档化）** | 更名 `reap_at_exit`，文档钉死「EXIT-PATH ONLY / 不 abort 运行中任务」（`runner.rs:531-560`）；全仓仅退出路径调用（`core/agent/hooks.rs:1039`，`run.rs:4020`，`interactive.rs:5566`，`rpc.rs:687`） |
| HK-8 | `Rewakes` 无上界、`snapshot()` 全量 clone | **已修复（cap 已有；见 NF-4/NF-10 的残留）** | `REWAKE_RECORD_CAP = 256` + `push_rewake_record` 丢最旧（`runner.rs:160-189`）；测试 `tests.rs:273-305`。注：store 实为**每次 `run` 新建**（`runner.rs:355`），"a long session cannot grow it" 的措辞偏保守 |

## 2. 本轮新发现

### P1

**NF-1｜退出收割把成功完成的 async 钩子记成 `hook_failed`**

- 位置：`crates/shadow-core/src/agent/hooks.rs:1035-1047`（入队），`crates/shadow-hooks/src/runner.rs:541-560`（来源），落盘点 `crates/shadow-cli/src/run.rs:4020-4035` / `interactive.rs:5566-5590` / `rpc.rs:687`。
- 分析：`dispatch_async` 对**所有**后台派发都压入 `in_flight`，成功完成时把 `done` 槽写为 `Some("ok")`（`runner.rs:459-505`）。`reap_at_exit` 返回**每一个** entry 及其分类原因——文档自陈「real for COMPLETED dispatches, a loud `cancelled` for ones still running」——所以一个正常成功的 async 钩子在退出时产出 `("label", event, "ok")`。但消费端 `reap_background_hook_failures` **不做任何过滤**，把每一条都 `queue_event(EventKind::HookFailed { …, reason })`。于是 `{"kind":"hook_failed", "reason":"ok"}` 被写进 append-only 会话 JSONL、审计投影（`shadow-audit/src/lib.rs:277-284`）与 TUI 告警（`shadow-tui/src/render/mod.rs:3228-3233` 渲染为 “hook X failed on …: ok”）。
- 对照：同一 crate 的**边界**路径 `hook_failure_events` 明确跳过 `Some(0)`（`core/agent/hooks.rs:451`），只有退出收割漏了这道过滤。spec 184 的场景也只设想「已失败完成 + 仍在飞行」两种（`specs/shadow-184-*.spec.md:278-284`），未覆盖「成功完成」——实现把它一并纳入却按失败命名。
- 生产可达：`[hooks.<event>] mode = "async"` 是配置面支持的拼写（`config/lib.rs:2601-2610,3004-3011`），任何配置了 async 钩子且在退出前成功的会话都会触发。
- 建议修法：在 `reap_at_exit` 或 `reap_background_hook_failures` 二选一处按 reason 过滤——`reason` 为 `"ok"` 时不入队（`cancelled` 与 `failed:`/`timeout after` 保留）。并在 `tests.rs`/`mod.rs` 增补「成功 async 钩子退出收割不产 `hook_failed`」的对照测试（现测试只覆盖 exit 7 的失败钩子，`core/agent/mod.rs:15381-15420`）。

### P2

**NF-2｜`in_flight` 注册表无上界，长会话无界增长**

- 位置：字段 `runner.rs:282`，压入 `runner.rs:489-495`，唯一清理点 `runner.rs:541-560`。
- 分析：每次 async/asyncRewake 派发都 `flights.push(InFlightHook { label, event, done })`，而**只有 `reap_at_exit` 会 `drain`**。完成任务只是给 `done` 槽赋值，entry 本身永久驻留。于是一个长驻 serve 会话里，`post_tool_use_failure`/`session_start` 等 async 钩子每触发一次就多一条 entry（含一个 `label: String` 与一个 `Arc<Mutex<Option<String>>>`）。这与本仓已多次收敛的「无界增长」形状同源——`rewakes` 已加帽 256（`runner.rs:176`）、诊断 trail 已加帽 128（`core/agent/hooks.rs:19`），唯独 `in_flight` 没有。
- 连带：这些 entry 在退出时全部经 NF-1 路径落盘。
- 建议修法：给 `in_flight` 设容量上界（丢最旧，与 rewake 同纪律），或在任务完成、`done` 已赋值后把对应 entry 摘除（需要 handle 或按 `Arc::ptr_eq` 定位）；serve 常驻场景尤其需要。

**NF-3｜用户面配置样例的事件词汇表严重陈旧**

- 位置：`shadow.toml.example:218-223`，字节镜像 `crates/shadow-cli/src/lib.rs:1037-1042`。
- 分析：样例仍写「当前可触发的事件名有 **12 个**」并逐一列出，然后写「其余 **4 个**词汇表名字（`session_end` / `user_prompt_expansion` / `pre_compact` / `config_change`）当前没有生产者，配置了会启动报错（合约 184）」。与生产现实全面矛盾：
  - `user_prompt_expansion`/`pre_compact` 已由 229 接入真实触发面（`core/agent/turn.rs:378`、`core/agent/compaction.rs:394,601,1066`）；
  - `config_change` 已由 228 经 reload apply face 生产（`shadow-cli/src/reload.rs:469`）；
  - `session_end` 已由 229 退出漏斗生产（`run.rs:2995`、`serve.rs:297`、`core/agent/mod.rs:14387-14404`）；
  - 且样例完全漏列 7 个现行事件：`post_tool_batch`/`notification`/`task_created`/`task_completed`/`file_changed`/`cwd_changed`/`dir_added`。
  - 配置侧反向证据：`test_hooks_config_accepts_all_twenty_three_events`（`config/lib.rs:3441-3458`）证明 23 个事件**全部可配置**，`hooks_unreachable_events()` 为空（`config/lib.rs:3460-3466`），与样例「4 个报错」直接冲突。
- 根因：字节镜像测试只断言 `shadow.toml.example == SAMPLE_CONFIG`（`shadow-cli/src/lib.rs:1344-1350`），两份文本一起陈旧，没有任何测试把样例词汇表钉到 `reachable_events`/`externally_produced_events` 单源。
- 建议修法：把样例该段改为从 23 事件中区分「in-loop 21」与「宿主外 2」（或直接指向 README 的 23 行词汇表），并加一条「样例列名集合 == `HookEvent::all()`」的结构守卫；同步改 `SAMPLE_CONFIG` 保持字节镜像。

### P3

**NF-4｜`asyncRewake` 通道生产面无人消费**

- 位置：`HookMode::AsyncRewake`（`event.rs:264-276`）与 `Rewakes`/`RewakeRecord`/`push_rewake_record`/`REWAKE_RECORD_CAP`（`runner.rs:126-192,180-189,541-560`）。
- 分析：配置面刻意不支持 `asyncRewake`（`config/lib.rs:3004-3011`，spec 013 明述「保持 085 程序化面、刻意不进配置面」）。全仓检索确认：除 `shadow-hooks` 自身与其测试外，没有任何调用方构造 `HookMode::AsyncRewake`，也没有任何调用方读取 `HookRunSummary.rewakes`（`shadow-sdk` 仅再导出 `HookRegistry`）。`AgentLoop` 的派发/收割全程未触及 `rewakes`。即整套 rewake 信号链是**只由单元测试驱动**的公共 API——与已退役的 `config_change` veto（184 F2 的原始理由：「would parse, load and then NEVER fire」）形状相同。
- 建议修法：二选一并写明——(a) 给 `rewakes` 一个真实消费方（例如 host 在回合边界读快照并对 `ok` 记录触发一次流程重入）并补派发点；或 (b) 在 spec 013/085 标注 `asyncRewake` 为「保留的程序化 API，当前无内建消费方」，避免读者误以为它已在生产生效。

**NF-5｜`blocked` + 信号死亡不否决，注释与行为不一致**

- 位置：`runner.rs:666-700`，判定门槛在 `runner.rs:672-676`。
- 分析：`interpret` 的注释写「A `blocked` announcement decides REGARDLESS of the exit code」，但该分支的前置条件含 `&& exit_code.is_some()`。因此对 `exit_code == None`（unix 信号死亡、windows 退出码丢失）的情形，整段公告分支被跳过：`{"decision":"blocked"}` 不再否决，落到 `Failed { … }`。默认 `FailurePolicy::FailedContinue` 下 `apply_decision` 不 Block，于是**守卫钩子在打印 blocked 后崩溃（OOM/SIGKILL）会让它本要拦的工具照常执行**。信号死亡本身会经 `hook_failed` 记录（非完全静默），但否决意图丢失。
- 说明 `continue` 侧的「不洗白信号死亡」是刻意且正确的（`tests.rs:1466-1490`）；问题只在 `blocked` 侧与注释宣称相反。可缓解项：操作者为安全守卫配 `failure_policy = "block"`（`config/lib.rs:2982-2998`）。
- 建议修法：在 `can_block` 面上让可解析的 `blocked` 即使 `exit_code == None` 也判 `Blocked`（fail-closed），或至少修正注释并在文档点明「信号死亡时否决不生效，需配 failure_policy=block」。

**NF-6｜README 载荷表缺 232 的 dir_added 字段**

- 位置：`README.md:131-139`，实现 `runner.rs:949-955,963-974`。
- 分析：`dir_added` 事件把 `added_dir`/`dirs` 写入 stdin JSON，并镜像 `SHADOW_ADDED_DIR`/`SHADOW_DIRS`；README 的「hook 能拿到什么」表只列到 `old_cwd`/`new_cwd`，未列这两个键，读者无法从文档得知 232 的 payload 形状（README 事件表第 56 行已列 `dir_added`，但载荷说明缺失）。
- 建议修法：在表尾补 `added_dir` / `dirs` 与 `SHADOW_ADDED_DIR` / `SHADOW_DIRS` 两行（注明仅 `dir_added`）。顺带把「白名单只管继承环境，stdin/`SHADOW_*` 与审计原文同源且为明文」一句在 README 侧也补上（现仅在源码注释与 spec 中，`runner.rs:925-948`）。

### P4

**NF-7｜陈旧计数注释/文档**

- `crates/shadow-hooks/src/lib.rs:4`：「attached to one of the **16** v1 core `HookEvent`s」——实为 23。
- `crates/shadow-hooks/src/event.rs:171`：「`reachable_events` is the in-loop core dispatch table (**20 faces** since contract 230)」——实为 21（232 加入 `DirAdded`）。
- `crates/shadow-config/src/lib.rs:2620`：「one of the **16** event names」；`:2695`：「the event name must be in the **16-event** vocabulary」——实为 23，且拒收集已空。
- `specs/shadow-013-*.spec.md:11` 意图行：「**28 事件分类（v1 核心 16 类）**」——已定决策 bullets 有修订轨迹，但意图摘要行未同步（供参考；`crates/shadow-hooks/CLAUDE.md:7` 已正确写 23/21+2）。
- 建议：统一改为「23（21 in-loop + 2 host-produced）」，或去掉硬编码计数改引用单源函数。

**NF-8｜`hooks_reachable_event_names()` 不含 external 事件名**

- 位置：`config/lib.rs:2742-2747`。
- 分析：拒绝错误消息只列 `reachable_events`（21），未列 `externally_produced_events`（`config_change`/`session_end`）。当前 `hooks_unreachable_events()` 为空，该错误不可达（`config/lib.rs:2781-2786`），所以无即时影响；但一旦新增一个无生产者事件使拒绝集非空，操作者会得到一份**漏掉两个本可配置事件**的清单。
- 建议：`hooks_reachable_event_names()` 拼接 reachable + external 两集。

**NF-9｜`SHADOW_DIRS` 在 `join_paths` 失败时静默缺失**

- 位置：`runner.rs:952-955`。
- 分析：`if !context.dirs.is_empty() && let Ok(joined) = std::env::join_paths(...)`。unix 下若任一目录名含 `:`（合法文件名）或 windows 下含 `;`，`join_paths` 返回 `InvalidInput`，`SHADOW_DIRS` 被静默省略——而同一上下文仍写进 stdin JSON 的 `dirs` 数组（`runner.rs:963-974`），两条通道内容不一致且无诊断。
- 建议：失败时出 `tracing::warn!`（与公告杂音告警同纪律），或用自定义分隔符拼接后直接 `env`，避免 `join_paths` 的校验。

**NF-10｜诊断路径重复解析同一 stdout**

- 位置：`runner.rs:744-763`（`announcement_diagnosis_needed` → `parse_announcement`）、`runner.rs:833-851`（`announcement_decided_value` → `parse_announcement`）、`runner.rs:853-867`（`announcement_decision_unknown` → `parse_announcement`）。
- 分析：`interpret` 在公告分支未命中且 stdout 非空时，最多对同一字符串解析 3 次 JSON（一次主解析 + 未知值诊断 + 杂音诊断）。钩子输出通常很小，量级可忽略，但属白白的重复工作。
- 建议：`interpret` 解析一次后把 `Option<HookAnnouncement>`/解析失败标记向下传，诊断函数改收已解析结果。

## 3. 性能优化建议（子进程 spawn、超时、异步、每事件开销）

- **P-1 每次派发 O(n) 过滤**：`hooks_for` 先 `hooks()` 全量收集再逐条 filter（`registry.rs:205-234`），每个事件派发都分配一个 `Vec<&Hook>` 并线性扫描。当前 registry 规模小，收益有限；若未来支持大量钩子，可按 `HookEvent` 建索引（`HashMap<HookEvent, Vec<usize>>`）把 per-event 开销降到 O(match)。
- **P-2 HTTP 钩子的 `spawn_blocking` 不可取消**：`http.rs:38-50` 把请求丢到阻塞池、超时在阻塞调用内部生效；`run_sync` 的外层 `tokio::time::timeout`（`runner.rs:416-440`）超时后只 drop future，阻塞线程会继续运行到内部超时才回收。单次无害，但高并发下会短期占用阻塞池线程。建议避免内外双超时，或确认 `shadow_protocol::http` 严格在 `timeout` 内返回。
- **P-3 async 派发整包 clone**：`dispatch_async` 为每个钩子 clone `tool_input`/`message`/`dirs` 等（`runner.rs:459-485`）。可把 `HookContext` 包 `Arc` 后 clone 句柄，去掉逐钩子深拷贝。
- **P-4 NF-10 的重复解析**（见上）与 **`Rewakes::len`/`snapshot` 每次加锁克隆**（`runner.rs:196-208`）：调用方测试里轮询 `len()` 会反复加锁+长度读取，可选无锁计数或 `len` 走原子。
- **P-5 子进程开销已属合理**：`env_clear`+白名单、独立 stdin task 与并发 drain、进程组 kill 都是必要成本，未见冗余 spawn。

## 4. 易用性优化建议（配置、错误信息、文档）

- **U-1（NF-3）**：更新 `shadow.toml.example` 与 `SAMPLE_CONFIG` 的事件词汇表，并加单源守卫；这是当前最容易误导操作者的一处。
- **U-2（NF-6）**：README 载荷表补齐 232 键，并补一句「`SHADOW_*`/stdin 为明文原文，白名单只约束继承环境」。
- **U-3**：配置面刻意不支持 `once`/`allowedEnvVars`/`asyncRewake`（`README.md:86-91` 已说明为程序化能力）。若长期如此，建议在样例与 README 统一标注「配置 hook 的继承环境固定为 PATH（+Windows SYSTEMROOT/SYSTEMDRIVE）」——README 已有，样例未提。
- **U-4（NF-8）**：事件名错误信息应给出完整可配置集合（reachable+external）。
- **U-5**：文档可点明「`blocked` 在非零退出码下仍否决、但在信号死亡（无退出码）下不否决」这一决策/退出码交互（当前仅在代码注释里，且与实现有出入，见 NF-5）。
- **U-6**：`[hooks.<event>]` 段「多形态取一（command > prompt > http > agent）」的优先级行为——样例有写、README 未写，建议对齐，避免用户以为多形态会报错。

## 5. 稳定性优化建议（超时、进程生命周期、失败策略、重入）

- **S-1（NF-1 根因同类）**：退出收割的失败/成功分类应与边界路径共用同一过滤真源（`hook_failure_events` 已跳过 `Some(0)`），避免两条路径再次分叉。
- **S-2（NF-2）**：`in_flight` 需要上界或在完成时摘除；serve 常驻场景下它是唯一会随会话时长单调增长的 hooks 结构。
- **S-3 锁中毒即静默丢弃**：`dispatch_async` 的 `if let Ok(mut flights) = self.in_flight.lock()`（`runner.rs:489`）、`reap_at_exit`（`runner.rs:543`）、`push_rewake_record`（`runner.rs:181`）、`snapshot`（`runner.rs:198-203`）在锁中毒时静默跳过——一次 panic 会永久停掉注册/收割/记录，且无告警。对照 `shadow-core` 的 `slot_read` 明确用 `into_inner` 恢复（`core/agent/hooks.rs:39-51`），建议 runner 侧同纪律（poison 恢复或至少 `tracing::warn!`）。
- **S-4（NF-5）**：安全守卫钩子的「信号死亡 = 放行」是 fail-open；建议在 `can_block` 面把可解析 `blocked` 做成 fail-closed，或在文档强制守卫钩子配 `failure_policy = block`。
- **S-5 `once` + async 的并发竞态**：`mark_run` 在派发时（而非完成时）计数（`runner.rs:422,466`），两个并发 `run` 可能在彼此 `mark_run` 前都通过 `!exhausted()` 过滤（`registry.rs:221-234`）→ `once` 钩子跑两次。单事件循环下不易触发，但值得用原子 `swap`/比较交换收紧。
- **S-6 进程组 kill 的 pid 复用窗口**：`process_group(0)` 后 `pgid == child pid`，超时路径 drop future 时 `kill(-pgid)`（`runner.rs:541-560,1044-1060`）。若极端情况下子进程已退出且 pid 被复用，理论上有误杀风险；属常规做法，建议保留注释说明该窗口不可达（pid 复用需跨越整个超时窗口）。

## 6. 通过的检查项

- **红线核对**：无 SQLite/嵌入式库、无向量/embedding、无 Responses API/Ollama；`src` 内无 `unwrap()`/`todo!()`/`unimplemented!()`（唯二 `expect("stdout live")` 在 `select!` 的 `if … is_some()` 前置条件内，`runner.rs:1045,1051`）；唯一 `unsafe` 是 `libc::kill` 且带 SAFETY（`runner.rs:1104-1120`，现已 fail-closed）；无文件级 `#![allow]`/`#![expect]`；未放宽 lint（`Cargo.toml` 走 workspace lints）。
- **事件词汇表单源**：`HookEvent::all()` 23（`event.rs:99-125`）、`reachable_events()` 21（`event.rs:139-158`）、`externally_produced_events()` 2（`event.rs:176-181`）；`shadow-config` 的拒收集由此派生且为空（`config/lib.rs:2729-2737`）；`shadow-core` 的结构守卫把 `hook_face_for` 实际映射 + `DIRECT_FIRED` 名册与两集对钉（`core/agent/mod.rs:15760-15890`），`test_partition_is_twenty_one_reachable_two_external_zero_unreachable`（`tests.rs:861-880`）与 `test_hooks_config_accepts_all_twenty_three_events`（`config/lib.rs:3441-3458`）锁定。
- **决策矩阵单源（079/229）**：`allowed_decisions`（`event.rs:358-380`）是唯一事件×决策真源；`interpret` 与 `apply_decision` 都消费它、无事件名特判；`pre_tool_use`=block/rewrite、`stop`/`subagent_stop`=block（续跑）、`post_tool_use`=feedback、其余零杠杆；`stop_failure` 明确不可否决；测试齐备（`tests.rs:797`、`tests.rs:861`、`tests.rs:902`、`tests.rs:975` 等）。
- **退出分类单源（088）**：`exit_failure_message`（`runner.rs:634-661`）为「进程怎么结束」的唯一真源，sync `interpret` 与 `AsyncTask::run` 共用；信号死亡=失败；结构守卫 `test_async_classification_single_source`（`tests.rs:1329-1400`）。
- **超时与进程组 kill（079）**：unix `process_group(0)` + `TreeKillGuard` drop 时 `kill(-pgid, SIGKILL)`，正常完成 `tree_guard.take()` 解除；windows `taskkill /F /T`；`test_hook_timeout_kills_process_group` 覆盖孙进程。
- **环境白名单（013 禁止做）**：`env_clear()` 后仅回填 `PATH`/`SYSTEMROOT`/`SYSTEMDRIVE`（`OPERATIONAL_ENV_SEEDS`）+ `SHADOW_*` + `allowed_env_vars`；`test_allowed_env_vars_whitelist`（`tests.rs:423-460`）证明 secret 不泄漏。
- **管道死锁与输出 cap（127）**：stdin 写独立 task 与 stdout/stderr 并发 drain；双流各自独立 cap（取自 `shadow-protocol` 单源），到界截断打标但 drain 到 EOF、真实退出码存活；`test_hook_run_output_capped`、`test_stderr_does_not_corrupt_announcement` 覆盖。
- **双硬门（163）**：`disable_all`/`managed_only` 在 `registry.hooks()` 层强制（`registry.rs:205-210`），`is_empty()` 含禁用态；`test_disable_all_hooks_gate`/`test_managed_only_gate` 覆盖。
- **HTTP 单源（081）**：`http.rs` 仅做 `shadow_protocol::http` 的 async 包装；非 2xx 判失败、响应体不含状态行，公告走同一解析函数；测试 `test_http_hook_decision_can_block`/`test_http_hook_non_2xx_failed_with_status`。
- **字节镜像（形式成立）**：`shadow.toml.example == SAMPLE_CONFIG` 由 `test_shadow_toml_example_is_byte_mirror_of_sample`（`shadow-cli/src/lib.rs:1344-1350`）钉住——但**两份文本内容本身陈旧**（NF-3）。
- **公告纯 stdout 契约**：文档与诊断已落（`runner.rs:744-754`、`README.md:95`、`shadow.toml.example:243-247`），行为有锚测试。

## 7. 建议优先级

1. **NF-1（P1）**：退出收割成功/失败分类合并单源并加过滤——唯一会写错数据的生产缺陷，一行过滤 + 一条对照测试即可闭合。
2. **NF-2（P2）**：`in_flight` 上界/完成即摘除，serve 常驻场景必需；与 NF-1 同批改最省事。
3. **NF-3（P2）**：更新 `shadow.toml.example`+`SAMPLE_CONFIG` 词汇表并加单源守卫——当前对操作者误导面最大。
4. **NF-5（P3）**：守卫钩子的信号死亡 fail-open；建议 fail-closed 或文档强制 `failure_policy=block`。
5. **NF-4（P3）**：`asyncRewake` 通道要么接真实消费方、要么在 spec 标注「保留无消费方」。
6. **NF-6 / NF-8 / NF-9（P3/P4）**：文档补键、错误清单补 external、`SHADOW_DIRS` 失败告警。
7. **NF-7 / NF-10（P4）**：陈旧计数注释统一、诊断解析去重——卫生项，随手清理。

## 8. 设计与实现差距（2026-10-04 补审）

一句话结论：v1 事件词汇表（21 in-loop + 2 宿主外生产 = 23）与决策/命令/执行面均已按设计兑现；roadmap 批 7 事件按设计保持未实现（非 v1 差距），实质差距是 spec 013 / PRD 的陈旧计数未回改，以及 `asyncRewake` 执行模式的「已声明、无消费方」状态待定夺。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `doc/prd.md:436,452`（§6.9.1 28 事件模型） | 对齐 claude-code 28 事件；v1 表列 22 + roadmap 7 | 实现 23（21 in-loop + 2 宿主外，含 shadow 超集 `dir_added`） | 部分实现（roadmap 未实现，见下） | `crates/shadow-hooks/src/event.rs:99-125,139-158,176-181`；`doc/prd.md:452` |
| `doc/prd.md:452`（roadmap 批 7） | `worktree_create`/`worktree_remove`/`setup`/`teammate_idle`/`elicitation`/`elicitation_result`/`instructions_loaded` | 全仓零实现 | 未实现（设计标 roadmap，非 v1） | `doc/prd.md:452`；`specs/shadow-230-cd-primitive-cwd-changed-hook.spec.md:423-424`；`doc/prd-non-v1-inventory.md` §二.11 |
| `specs/shadow-229/230/232` | v1 词汇表 16→21→22→23，三分区 21+2+0 | 已实现且单源 | 一致 | `crates/shadow-hooks/src/event.rs:99,139,176`；`crates/shadow-hooks/CLAUDE.md:7` |
| `specs/shadow-079/229` | 决策矩阵 `allowed_decisions` 单源；`pre_tool_use` block/rewrite、`stop` continuation、`post_tool_use` feedback | 已实现 | 一致 | `crates/shadow-hooks/src/event.rs:358-380` |
| `specs/shadow-013-hooks-system.spec.md:23` | 四类命令 `command`/`prompt`/`http`/`agent` | 已实现 | 一致 | `crates/shadow-hooks/CLAUDE.md:11`；`runner.rs`/`http.rs` |
| `specs/shadow-013-hooks-system.spec.md:27`；`doc/prd.md:461`（§6.9.3） | 执行方式含 `asyncRewake`（后台 + 退出码 2 唤醒模型） | 枚举/记录/帽在位，但配置面刻意排除且全仓无生产消费方（本轮 NF-4） | 待定夺（程序化面「只声明不产出」，与 085 保留决策并存） | `crates/shadow-hooks/src/runner.rs:126-192,180-189`；`crates/shadow-config/src/lib.rs:3004-3011` |
| `doc/prd.md:463`（§6.9.5） | `once` / `async` / `asyncRewake` 三种执行方式 | `sync`/`async` 生产可用；`asyncRewake` 无装配 | 部分实现 | 同上 |
| `specs/shadow-013-hooks-system.spec.md:11` | 意图行「28 事件分类（v1 核心 16 类）」 | 实为 23（22 v1 表事件 + shadow 超集 `dir_added`） | 文档未回改 | `specs/shadow-013-hooks-system.spec.md:11`；`doc/prd.md:1420`；`crates/shadow-hooks/CLAUDE.md:7` |
| `crates/shadow-hooks/CLAUDE.md:7` 三分区 | 「21 可达 + 2 宿主外 + 0 不可达」 | 与实现一致 | 一致 | `crates/shadow-hooks/CLAUDE.md:7`；`crates/shadow-hooks/src/event.rs:139,176` |

明确 deferred / excluded（非差距）：

| 设计项 | 出处 | 状态 |
| --- | --- | --- |
| roadmap 批 7 事件（7 个） | `doc/prd.md:452`；`doc/prd-non-v1-inventory.md` §二.11；`specs/shadow-230*.spec.md:423-424` | 设计即标 roadmap，非 v1 缺陷 |
| `config_change` exit 2 veto | `specs/shadow-013*.spec.md:29`；`specs/shadow-184*.spec.md` F2 | 已退役（228 建立外生产者） |
| env-hook 体系 / 持久 shell 副作用检测 | `specs/shadow-230*.spec.md`「禁止做」 | 明确不建（roadmap） |
| `asyncRewake` 进配置面 | `crates/shadow-config/src/lib.rs:3004-3011` | 刻意保持 085 程序化面 |
