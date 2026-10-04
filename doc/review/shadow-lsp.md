# 审核报告：shadow-lsp（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前 `src/{lib,error,frame,protocol,connection,client,manager,diagnostics,tool}.rs` 与 `tests/{client,manager,tool,diagnostics}.rs`；逐条复核旧 finding；核对 `run.rs` 装配/挂钩/reap、`turn.rs` drain、`tools/mod.rs` 注入契约、`shadow-config::lsp_servers_from_config`；grep 全仓接线与安全键。**未跑 cargo，未起真实 LSP server**） |
| crate 规模 | 9541 LOC（src ~6009：`lib` 40 / `error` 124 / `frame` 353 / `protocol` 735 / `connection` 902 / `client` 774 / `manager` 973 / `diagnostics` 1233 / `tool` 875；tests ~3032 + `bin/mock_server` 500） |
| 依赖位置 | `serde`/`serde_json`/`thiserror`/`tokio`/`futures` + `shadow-protocol`（`uri::{file_url,file_path}` URI 单源）+ `shadow-sanitize`（`sanitize_trusted_content`）+ `shadow-core`（`tools::{LspEditHook,LspDiagnosticsSource}`、`Tool`/`ToolContext`）。被 `shadow-cli`（`run.rs:1252 wire_lsp_into_registry` / `:1273 attach_lsp_faces` / `:1296 reap_lsp`）与 `shadow-core`（`agent/turn.rs:2620` 诊断 drain；`subagent/mod.rs:578` 子代理继承 edit hook）消费 |
| 参照合约 | `specs/shadow-202-lsp-client-base.spec.md`、`shadow-203-lsp-manager-tool-config.spec.md`、`shadow-204-lsp-diagnostics-wiring.spec.md`；关联 033（受信清洗）、047（配置层归一化）、205（Minimal 门控） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未连真实 rust-analyzer/gopls；未审 `specs/shadow-205-minimal-startup-profile.spec.md` 全量场景；未审 `mock_server.rs` 脚本语义 |

## 0. 结论摘要

架构面依旧是五模块中工程质量最高的一档：帧层硬化、连接层背压与双判据死亡、坐标/URI 单源、诊断块受信清洗与预算不变式、git-ignore fail-open 纪律、管理器复位语义全部仍在生产接线里，且本轮新增核对（`subagent/mod.rs:578` 只继承 edit hook 不继承 diagnostics；安全键 `lsp.servers.*` 全子树 operator-trusted 于 `shadow-execpolicy/src/security.rs:130`；202/203/204 三份 spec 的测试选择器 100% 命中）无新违反。但 **2026-09-29 旧报告的核心缺陷 LS-1 在 HEAD 上原样存在**——`DiagnosticsBuffer::push` 仍用 `zip(fingerprints.iter())` 做跨轮去重，混合推送会非确定性地漏丢新诊断或重注入已投递诊断；旧报告之后 `crates/shadow-lsp/` 无任何提交（最后一次触及为 2026-09-26 `b334efb`），故三条旧 finding 均未修复。本轮另发现 8 条新问题，集中在连接层的有界性声明（帧队列按帧数而非字节有界、server 请求应答任务积压无上限）与若干单源/注释漂移，均不掀翻回合作业面。

| 编号 | 严重度 | 一句话 | 位置 | 来源 |
| --- | --- | --- | --- | --- |
| LS-1 | **P1** | 诊断跨轮去重按位置错配：`diagnostics.iter().zip(fingerprints.iter())` 把每条诊断与集合中任意一个 fingerprint 配对，混合推送漏丢新项或重注入已投递项，结果随 HashSet 随机种子非确定 | `src/diagnostics.rs:139-146` | 旧 finding 仍存在（旧判 P2，本轮按 P1 判：违反 204 去重决策且生产可达） |
| NL-2 | P3 | 帧队列按「帧数」有界（256）而非字节，单帧上限 16MiB 时峰值可达 ~4GiB，模块文档「不会走向 OOM」的量化声明不成立 | `src/connection.rs:60` + `src/frame.rs:11` | 本轮新发现 |
| NL-3 | P3 | server→client 请求应答任务无积压上限：每帧立即 `spawn`，信号量只封并发 64 的执行而非任务数/参数内存 | `src/connection.rs:781` vs `:835` | 本轮新发现 |
| NL-8 | P3 | 空的 `publishDiagnostics`（server 撤回全部诊断）不清 delivered 集，之后原样重推的旧诊断被永久去重吞掉 | `src/diagnostics.rs:134-176` | 本轮新发现（待核实 CC parity） |
| NL-4 | P4 | 无头终止符洪泛下 `find_subsequence` 每次 `feed` 从游标重扫整段缓冲，退化 O(n²) 字节比较 | `src/frame.rs:103,164-168` | 本轮新发现 |
| NL-1 | P4 | `did_open` 在 send 前 `forgotten.take(uri)` 消费水位；发送失败即丢水位，与紧随注释「a failed send must not … drop the watermark」相反 | `src/client.rs:513` vs `:523-528` | 本轮新发现 |
| LS-2 | P4 | `open_locks`（`HashMap<uri, Arc<Mutex>>`）随会话内不同 URI 单调增长，无 LRU、`reset_session_state`/`/clear` 不清 | `src/manager.rs:244,308,580-582,862-888` | 旧 finding 仍存在 |
| LS-3 | P4 | `forgotten` 水位按 `MAX_FORGOTTEN_URIS` 逐出后，被逐出 URI 再打开从 version 1 重放（doc 已承认的边界） | `src/client.rs:124-133,464-471` | 旧 finding 仍存在（登记留档） |
| NL-5 | P4 | `LspManager::new` 对重名 server 无条件 `order.push`，`slots`/`configs` 却覆盖，`server_names()`/`any_client` 出现重复名 | `src/manager.rs:356,366` | 本轮新发现 |
| NL-6 | P4 | `LspServerConfig::new` 只 `to_ascii_lowercase` 不剥前导点，与配置层 `trim_start_matches('.')` 不一致，直连构造器传 `".RS"` 永不命中路由 | `src/manager.rs:87,941-943` vs `shadow-config/src/lib.rs:2277` | 本轮新发现 |
| NL-7 | P4 | `bounded_str` 截断后标注 `(total N bytes)` 但阈值与取头都按 `chars()` 计，单位与数值不一致 | `src/tool.rs:368-375` | 本轮新发现 |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| LS-1 | P2 诊断去重按位置错配（`zip` 哈希集） | **仍存在**（未修复，且无新回归测试） | `src/diagnostics.rs:139-146`（`let fingerprints: HashSet<String> = …collect();` 后 `.zip(fingerprints.iter())`），过滤只看第二个元素 `filter(\|(_, fingerprint)\| !delivered_for_uri.contains(*fingerprint))`；`drain_block` 另在 `:344` 重算 `canonical`。全 crate 仅 `tests/diagnostics.rs` 与内联测试，无「同 URI 一条已投递 + 一条新」用例（`grep -n 'Buffered(2)\|mixed'` 零命中） |
| LS-2 | P4 `open_locks` 无界增长 | **仍存在** | 类型 `:244 type OpenLocks = HashMap<String, Arc<tokio::sync::Mutex<()>>>`；字段 `:308`；初始化 `:375`；`open_mutex` `:580-582` 以 `entry(uri).or_default()` 只增不删；`reset_session_state` `:862-888` 只清 `diagnostics_buffer` + `documents`，不含 `open_locks` |
| LS-3 | P4 forgotten 水位逐出后版本重放（已知取舍） | **仍存在**（doc 如实登记，未改） | `src/client.rs:124-133`（`MAX_FORGOTTEN_URIS=4096` 及边界 doc）、`:464-471 forget_documents`、`ForgottenWatermarks::record` 逐出最旧 |

补充：旧报告「合约测试名全存在」结论本轮复核仍成立——202/203/204 三份 spec 的 `测试:` 选择器经脚本逐个 `grep -rn "fn <name>" crates/` 零缺失。

**LS-1 详析（旧 finding 仍存在，本轮判 P1）** —— 位置 `src/diagnostics.rs:134-176`（核心 `:139-146`）

详细分析：`notification.diagnostics` 是确定序 `Vec`，`fingerprints` 是 `HashSet`（迭代序由 `std::collections::hash_map::RandomState` 随机种子决定，且与诊断顺序无关）。`zip` 把 `diagnostics[i]` 与集合里第 i 个出现的 fingerprint 配对，过滤器据此判「是否已投递」。当同一 URI 一次推送同时含「已投递」与「新」诊断（修好一条、还剩一条，或 server 在文件未编辑时追加一条），可能把新诊断错配到已投递 fingerprint 而静默丢弃，或把已投递诊断错配到未投递 fingerprint 而重复注入；结果随进程哈希种子变化。另当同一推送含 canonical 等价重复项时 `fingerprints.len() < diagnostics.len()`，`zip` 提前截断，尾部诊断根本不参与筛选。旧报告判 P2，本轮按 P1 定义判 P1（合约 204 去重决策被违反 + 生产可达）：只要 server 在文件未编辑时对同一 URI 推回「部分旧 + 部分新」诊断即触发，属常见 LSP 时序。

建议修法：改为逐条按自身指纹判定——`notification.diagnostics.iter().filter(|d| !delivered_for_uri.contains(&canonical(d)))`（顺带省掉 `HashSet` 分配）；并补回归测试「同 URI 跨轮：一条已投递 + 一条新」断言 `PushOutcome::Buffered(1)` 且 drain 块只含新项。

## 2. 本轮新发现

（LS-1 为旧 finding 仍存在，详析见 §1 末尾；本节仅列本轮新发现，共 8 条。）

### P3

**NL-2 帧队列按帧数而非字节有界** —— 位置 `src/connection.rs:60` + `src/frame.rs:11`

详细分析：`FRAME_QUEUE_CAPACITY = 256`，单帧 body 上限 `MAX_FRAME_BYTES = 16MiB`（`frame.rs:11`），故 read loop→dispatch 队列峰值约 `256 × 16MiB = 4GiB`，加解码缓冲可再 +16MiB。模块文档 `connection.rs:14-19` 自称「a runaway server meets backpressure instead of walking the process toward OOM」，但以帧数为界在最大帧下并不能阻止 OOM，量化声明不成立。生产可达性需 server 推 256 个 16MiB 帧（正常 server 不触发），属硬化缺口。

建议修法：给队列加字节预算（例如总 `MAX_QUEUED_FRAME_BYTES` 64MiB 或用 `tokio::sync::Semaphore` 按帧大小 acquire permit），或在文档中把「不会 OOM」改写为「按帧数封顶，最大帧下仍可能占用数 GiB」。

**NL-3 server 请求应答任务积压无上限** —— 位置 `src/connection.rs:781`（`tokio::spawn(answer_server_request(...))`）vs `:835`（`server_request_permits.acquire()`）

详细分析：`MAX_CONCURRENT_SERVER_REQUESTS = 64` 的注释（`:62-66`）自称「the frame queue itself stays the backlog bound」，但 dispatch 对每个带 id 的帧立即 `spawn`，permit 在 spawn 出的任务内部才 acquire，故积压的任务数不受 64 约束——只有**执行**并发受限。慢 handler 下任务无限累积，且每个任务在 park 期间持有 `method: String` 与 `params: Value`（可含大 params），构成无界内存面。

建议修法：在 dispatch 侧（spawn 前）以 `try_acquire` + 有界队列/信号量封任务数，或在 `answer_server_request` 内 park 时不持有 `params`（先只存必要字段），并把注释从「frame queue 是 backlog bound」改写为实际语义。

**NL-8 空推送不清 delivered 集（去重假阴性）** —— 位置 `src/diagnostics.rs:134-176`

详细分析：contract 204 去重只在 Edit/Write 落盘时 `clear_uri`（`manager.rs:853`，在 `sync_edited_file` 内）清 delivered。server 推 `diagnostics: []`（撤回全部）时 `push` 走 `fresh_count==0`→`Unchanged`，只清该 server 的 pending，**不动 delivered**。此后同一诊断在原文件上再次出现（例如外部工具/依赖变更导致的回归，无 shadow 编辑）会被去重集永久吞掉，模型永远看不到。属设计取舍还是缺陷需与 CC `resetAllState`/去重语义对齐后定夺（暂标待核实）。

建议修法：在 `push` 检测到「同一 URI 的推送为空调度」时同步 `clear_uri` 的 delivered 部分（retraction 是权威信号），或至少在 doc 写明该边界；若判定与 204 决策冲突，先改 spec 再改码。

### P4

**NL-4 洪泛下的二次扫描** —— 位置 `src/frame.rs:103,164-168`

`next_frame` 每调用一次即从 `self.consumed` 重跑 `find_subsequence` 找 `\r\n\r\n`；无终止符洪泛时游标不前进，每次 `feed` 都全量重扫缓冲，8KiB 读块下 16MiB 上限内约 2000 次全扫，退化 O(n²)。建议：把「已扫描到的 header 搜索起点」缓存进解码器（记住上一次无终止符时的扫描进度），或按增量状态机解析。属洪泛工况的性能硬化。

**NL-1 did_open 水位消费先于发送** —— 位置 `src/client.rs:513` 与 `:523-528`

`lock(&self.forgotten).take(uri)` 在 `self.notify(...).await?` 之前执行，发送失败（`?` 提前返回）时水位已丢失；紧随注释「a failed send must not … drop the watermark」与实现相反。今日可达后果有限（notify 失败必因连接已死，管理器随后重启会换新 client），但属注释/实现漂移且是未来引入非致命 notify 错误时的正确性陷阱。建议把 `take` 移到 `notify` 成功之后（如先 `peek` 后 `take`），或如实改写注释。

**NL-5 重名 server 的 order 重复** —— 位置 `src/manager.rs:356,366`

`order.push(server.name.clone())` 无条件执行，而 `slots.insert`/`configs.insert` 同名覆盖。直连构造器传入同名 server 时 `server_names()` 返回重复名，`any_client`/`shutdown_all` 会重复遍历（幂等，无功能错误，但展示面与遍历语义漂移）。建议构造期按名去重并对重名记一条 conflict 警告。

**NL-6 构造器不剥前导点** —— 位置 `src/manager.rs:87,941-943` vs `shadow-config/src/lib.rs:2277`

`LspServerConfig::new` 只经 `normalize_extension`（`to_ascii_lowercase`）归一化键，不 `trim_start_matches('.')`；配置层 `resolve_lsp_extension_map` 剥点但不小写。直连构造器传 `".RS"` → 路由表键 `".rs"`，而查询侧 `extension_of` 产出 `"rs"`，永不命中。建议 `normalize_extension` 同时剥前导点，把两入口收敛到真正同形。

**NL-7 `bounded_str` 单位措辞** —— 位置 `src/tool.rs:368-375`

阈值 `MAX_INLINE_CHARS` 与 `chars().take` 按字符计，标注却输出 `(total {} bytes)`（`text.len()` 是字节数）。当截断发生在多字节字符时数值与措辞矛盾。建议改标「chars」或统一按字节。纯卫生。

## 3. 性能优化建议

- **P-a（对应 LS-1）**：去重改为逐条 `canonical(d)` 判定，删除 `HashSet` 构造与 `zip`；同时在 `PendingEntry` 里缓存指纹，免去 `drain_block:344` 对同一条诊断的第二次 `canonical` 计算（当前 push 算一次、drain 再算一次）。
- **P-b（对应 NL-2/NL-3）**：为帧队列引入字节预算；为 server 应答任务引入 spawn 前封顶。两项都让「有界」从帧数/并发数升级为真正的内存有界。
- **P-c（对应 NL-4）**：解码器缓存 header 搜索进度，消除洪泛下的二次扫描。
- **P-d**：`shutdown_all`（`manager.rs:645-661`）对每个 Ready server **串行** `client.stop().await`，每台最坏 `shutdown_timeout(默认 10s) + SHUTDOWN_GRACE(500ms)`；会话退出时 N 台串行可达数十秒。可改 `join_all` 并行回收（各自超时互不阻塞），显著缩短退出尾延迟。
- **P-e**：`sync_edited_file`/`open_document` 的 `DocumentLru::touch` 与 `delivered_entry` 用 `VecDeque::retain`/`position` 做 O(n) 重排；n 分别 ≤max_open_documents(50) 与 500，量级小，但 `delivered_entry` 注释自称「pushes land at second cadence」——若未来推送更密可换 `LinkedHashMap` 式结构。
- **P-f**：`filter_git_ignored` 对每个结果项做一次 `canonicalize`（文件系统 syscall）+ 一次 URI 解码；引用列表大时受 `GIT_IGNORE_TIMEOUT(5s)` 兜底，建议对 `file://` URI 先做轻量去重（同一文件多条引用）再 canonical，减少 syscall。

## 4. 易用性优化建议

- **U-a**：`lsp` 工具 description 未提示 `[lsp.servers]` 配置样例与 `diagnostics=false` 语义，模型/操作者不知道如何启用；建议在 `shadow.toml.example` 的 `[lsp]` 段补一句指向 `docs`，或错误文案在「no lsp server is configured」时附一行配置键路径。
- **U-b**：NL-7 的 `bytes`/`chars` 措辞（见上）。
- **U-c**：`MAX_FILE_BYTES = 10_000_000`（`manager.rs:33`）为硬编码，超大文件被拒后用户无法调整；可考虑入 `[lsp]` 配置键（与 `max_open_documents` 同族）。
- **U-d**：`bounded_str` 的 120 字符内联回显与块内 500 字符钳制是两套阈值，文档已解释其「不同预算」理由；建议在工具 description 或 CLAUDE.md 里给出「诊断块字符/条数上限」一览，便于操作者预期。
- **U-e**：`server_status` 可查询 `stale_drops`，但没有 `/lsp` 斜杠命令或 notice 面暴露（203 排除范围明确不做 `/lsp`）；若不新增命令，建议至少把冲突/启动失败警告经既有 notice 机制可见（当前仅 `err_out` 到 stderr，交互式 alternate screen 下可能被遮盖）。

## 5. 稳定性优化建议

- **S-a（NL-1）**：修正 `did_open` 水位消费时机（发送失败不得丢水位）。
- **S-b（NL-2/NL-3）**：字节级队列预算 + 应答任务封顶（见 P-b）。
- **S-c（LS-2）**：`open_locks` 加入与 `DocumentLru` 同源的有界回收（文档驱逐/`reset_session_state` 时移除对应 URI），消除长会话单调增长。
- **S-d**：`init` 期 `routed_server` 对「无扩展名」与「扩展名无路由」返回同一 `usage_error`（`manager.rs:430-446`），错误文本已区分；建议补 `LspServerState` 的「进程存活但握手未完成」中间态可观测性（当前 `Ready` 才带 `client_active`），便于诊断慢启动。
- **S-e（平台）**：Windows 仅 `CREATE_NO_WINDOW`（`connection.rs:270-273`）+ `kill_on_drop`；`start_kill`/`child.wait` 在 Windows 语义下可用，未见平台特例缺口。macOS/Linux 无差异。`child_exited` 与 `exit_status` 供测试断言，生产只做死亡判据，未发现孤儿风险。
- **S-f**：`shutdown_all` 期间若某 server 正处于 `restart_server` 的 stop→start 窗口，`shutdown_all` 的 `Arc::ptr_eq` 守卫（`manager.rs:654-657`）已避免误标 `Stopped`；建议补一条并发 restart×shutdown 的时序测试（当前未见）。

## 6. 通过的检查项

- **单源 URI/file_url**：`manager.rs:962-975 uri_for_path/path_for_uri` 全部委托 `shadow_protocol::uri::{file_url,file_path}`；`default_root_uri`（`client.rs:743`）同源。crate 内无第二处百分号编解码/盘符处理。
- **坐标单源**：`protocol.rs` 的 `Position::to_wire/from_wire` 是唯一 1-based↔0-based 转换点；`grep "line - 1\|character - 1"` 在 `protocol.rs` 外零命中。
- **平台门控**：`connection.rs:270-273` 的 `#[cfg(windows)] CREATE_NO_WINDOW`；无 `unsafe`（全 crate `grep unsafe` 零命中）。
- **unwrap/todo!**：生产段无 `unwrap()`/`todo!()`/`unimplemented!()`；`tool.rs:264,272,292,301` 的 `expect("position validated")` 由 `parse_args` 的前置分支保证（`needs_position` 为真时必为 `Some`），非死锁式 panic。
- **lint 放宽**：无 `#[allow]`/文件级 `#![allow]`/`#![expect]`；仅 `diagnostics.rs:211` 一处 item 级 `#[expect(clippy::too_many_lines, reason=...)]`，带理由，合规。
- **诊断注入安全**：`diagnostics.rs:322` 条目行过 `shadow_sanitize::sanitize_trusted_content`；`<new-diagnostics>` 包络保持原样（033 通道自有框架）。预算不变式：`budget` 已扣 `BLOCK_HEADER/FOOTER/TRUNCATED_MARKER/OVERFLOW_MARKER_SLACK`（`diagnostics.rs:251-255`），`overflow_marker` 最长（`\n...[` + ≤20 位 + 尾）≤ 48，故 `MAX_BLOCK_CHARS` 不变式成立。
- **配置安全**：`shadow-execpolicy/src/security.rs:130` `lsp.servers.` 全子树归 `SecurityKey::LspServer`，项目层声明被剥除并记 violation（`shadow-config/src/lib.rs:3321` 测试钉）。
- **诊断子代理门**：`subagent/mod.rs:574-578` 只 `clone_from` `lsp_edit`，`lsp_diagnostics` 结构性缺席；`turn.rs:2620` 读 `None` 即零注入。
- **装配完整性**：`run.rs:3739-3747` Minimal 门控（`is_minimal` 时既不 `wire_lsp_into_registry` 也不 `attach_lsp_faces`）；`run.rs:3400 fail_turn` 与 `:4022` 成功路径均 `reap_lsp`；`attach_lsp_faces`/`reap_lsp` 为单点实现（`run.rs:1273-1299`）。
- **合约测试选择器**：202/203/204 三份 spec 的 `测试:` 名 100% 在 `crates/` 命中。

## 7. 建议优先级

1. **LS-1（P1）**：先改码修复 `zip` 错配 + 补「一条已投递 + 一条新」回归测试（动 204 断言面，需重跑 `agent-spec lifecycle --code crates/shadow-lsp specs/shadow-204-*.spec.md`）。
2. **NL-3（P3）**：server 应答任务积压封顶（内存面，改动小、风险低）。
3. **NL-2（P3）**：帧队列字节预算或文档归真（择一，前者更稳）。
4. **NL-8（P3）**：先与 204/CC 语义对齐定夺，再决定是否改码或只补 doc。
5. **LS-2（P4→P3 视负载）**：`open_locks` 有界回收（与既有 LRU 同源）。
6. **P-d**：`shutdown_all` 并行回收（退出延迟，独立小改）。
7. **NL-4 / NL-1 / NL-5 / NL-6 / NL-7**（P4）：性能/漂移/卫生，随下轮批量清理。
8. **LS-3**：维持登记留档，不建议改。

## 8. 设计与实现差距（2026-10-04 补审）

本节回答「与设计相比还差什么没有实现」，只做设计与实现的对照核实，不重复 §1/§2 的缺陷复核。设计源：`doc/lsp-configuration.md`、`doc/reference/lsp-mechanisms-comparison.md`、specs 202/203/204、`crates/shadow-lsp/CLAUDE.md`。**`doc/hld.md` 与 `doc/prd.md` 全文均无 LSP 设计段落**（`grep -i lsp doc/hld.md` 零命中；`doc/prd.md` 无 LSP 段），故本节设计出处以配置指南与三合约为准。

### 8.0 一句话结论

九操作、诊断三上限（10/30/4000，单条钳制 500）、didChange 全量 + didSave、git-ignored 过滤、扩展名路由、惰性启动、LRU 50、启动失败隔离、崩溃重启预算、11 个配置键**全部已实现且生产可达，与设计一致**；真正的差距是**文档未回改**（配置指南对样例路径/`restart` 的陈述失真、机制对照文写了两个未实现顶层键、HLD/PRD 未回填 LSP）与**两个契约面只到 API 层**（serve 会话不回收、无操作者可达的 server 重启），无新增功能缺口。

### 8.1 差距表

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `doc/lsp-configuration.md:12` | 9 个操作全部可用 | 枚举 9 臂 + `dispatch` 9 臂 + client 9 个协议方法 + 装配期注册，逐条可达 | 一致 | `crates/shadow-lsp/src/tool.rs:41-68`（枚举）、`:237-329`（dispatch 9 臂）、`crates/shadow-lsp/src/client.rs:592-698`（9 方法）、`crates/shadow-cli/src/run.rs:1311-1317`（注册） |
| `doc/lsp-configuration.md:15-16` | 每文件 10 条 / 每轮 30 条 / 4000 字符上限；单条 message 显示钳制 500 字符 | 常量齐备，`drain_block` 按行预算裁剪并落实每文件/每轮上限，`clamp_message` 落实 500 字符 | 一致 | `crates/shadow-lsp/src/diagnostics.rs:22`（10）、`:24`（30）、`:26`（4000）、`:46`（500）、`:215`（drain）、`:496-510`（clamp_message/format_diagnostic） |
| `doc/lsp-configuration.md:18` | Edit/Write 落盘 didChange 全量文本 → didSave；git-ignored 结果过滤 | `did_change` 单元素全量、`did_save` 存在；`sync_edited_file` 顺序正确；definition/references/implementation/workspaceSymbol 走 git 过滤 | 一致 | `crates/shadow-lsp/src/client.rs:541-573`（did_change/did_save）、`crates/shadow-lsp/src/manager.rs:814-857`（sync_edited_file）、`crates/shadow-lsp/src/tool.rs:254,287,656`（filter_git_ignored 应用与实现） |
| `doc/lsp-configuration.md:19` | 按扩展名路由 + 惰性启动 | 路由表首注册者胜出；`ensure_started` 首文件访问才 spawn | 一致（构造器扩展名归一化另有 §2 NL-6 的 P4 漂移） | `crates/shadow-lsp/src/manager.rs:332-388`（建表不 spawn）、`:667-720`（ensure_started）、`:941-943`（normalize_extension 不剥点） |
| `specs/shadow-203-lsp-manager-tool-config.spec.md:26` | 文档 LRU 上限 50（`max_open_documents` 可调）；驱逐补发 didClose | 默认 50 由配置键可调；`insert` 超限驱逐并补发 didClose | 一致 | `crates/shadow-config/src/lib.rs:2059`（默认 50）、`crates/shadow-lsp/src/manager.rs:264-275`（insert 驱逐）、`:559-576`（did_close） |
| `specs/shadow-203-lsp-manager-tool-config.spec.md:27-28` | 崩溃重启预算（默认 3）+ 手动/崩溃独立计数 | `crash_restarts`/`manual_restarts` 两个原子计数器分离；超限置 Failed | 一致 | `crates/shadow-lsp/src/manager.rs:667-716`（ensure_started 判预算）、`:626-639`（restart_server 走 manual）、`:310-317`（计数定义） |
| `doc/lsp-configuration.md:63`（同 203 合约启动失败隔离） | 单 server 启动失败只该 server 永久错误态，其余照常 | `start_locked` 失败置 `Failed`，后续访问 fast-fail；他 server 不受影响 | 一致 | `crates/shadow-lsp/src/manager.rs:722-775`（start_locked 失败臂）、`:667-716`（Failed 分支） |
| `doc/lsp-configuration.md:45-60`、`specs/shadow-203-lsp-manager-tool-config.spec.md:56` | 11 个配置键（command/args/env/extension_to_language/diagnostics/startup_timeout_secs/restart_on_crash/max_restarts/shutdown_timeout_secs/initialization_options/settings）+ 顶层 `max_open_documents`，类型与默认值 | 逐键解析，类型/默认值（true/30/true/3/10/50 等）与文档逐一吻合 | 一致 | `crates/shadow-config/src/lib.rs:2157-2203`（11 键解析）、`:2059-2065`（默认值常量）、`:2265-2268`（扩展名剥点） |
| `doc/lsp-configuration.md:43` | server 名字用于状态面与错误提示 | `server_status` 可查 face 齐备；错误携带 server 名；冲突与误声明走 stderr | 一致 | `crates/shadow-lsp/src/manager.rs:403-427`（server_status）、`crates/shadow-cli/src/run.rs:1258`（误声明 stderr）、`:1312`（冲突警告 stderr） |
| `doc/lsp-configuration.md:34` | 指南称 `shadow.toml.example` 注释写 `~/.config/shadow/shadow.toml`，并断言其「已过时」 | 样例实际写的是 `~/.shadow/shadow.toml`（即正确路径）；指南所指的「过时」对象在样例中不存在，指南自身陈述失真 | 文档未回改 | `doc/lsp-configuration.md:34` vs `shadow.toml.example:7`（`~/.shadow/shadow.toml`） |
| `doc/lsp-configuration.md:205` | 故障处置称修复 command/环境后可用 `restart` | 无任何操作者可达的重启入口：`/lsp` 斜杠命令属 203 排除范围、9 操作不含 restart、`restart_server` 仅被测试调用（生产无调用点） | 部分实现 / 文档未回改 | `doc/lsp-configuration.md:205`；`crates/shadow-lsp/src/manager.rs:626`（定义）；`crates/shadow-commands/src`（`grep -i lsp` 零命中）；`crates/shadow-cli`（`grep restart_server` 仅 tests） |
| `doc/reference/lsp-mechanisms-comparison.md:265-267` | `[lsp]` 顶层可配 `max_open_documents` / `max_diagnostics_per_file` / `max_total_diagnostics` | 仅实现 `max_open_documents` 一个顶层键；诊断上限 10/30 硬编码不可配 | 文档未回改（203 合约已定仅 `max_open_documents`） | `doc/reference/lsp-mechanisms-comparison.md:265-267`；`crates/shadow-config/src/lib.rs:2059,2130`（唯一顶层键）；`crates/shadow-lsp/src/diagnostics.rs:22-24`（硬编码） |
| `doc/hld.md`、`doc/prd.md` | LSP 的架构与需求落点 | 两份设计文档均无 LSP 内容；LSP 亦无 `knowledge/requirements/req-*.md` 需求来源 | 文档未回改 / 待定夺 | `doc/hld.md`、`doc/prd.md`（grep 零实质命中）；旁证 `doc/review/spec.md:127`、`:280`（M4/M5 的 LSP 无需求来源，待补 REQ） |
| `specs/shadow-204-lsp-diagnostics-wiring.spec.md:86-87`、`doc/lsp-configuration.md:192` | 会话退出回收全部 server（不留孤儿进程） | interactive/run/rpc 经 `reap_lsp` 回收；serve 模式 manager 为**进程生命周期**，会话退出不回收，仅靠 `kill_on_drop` 兜底（代码注明 204 review D3） | 偏离（已代码注明）/ 待定夺 | `doc/lsp-configuration.md:192`；`crates/shadow-cli/src/serve.rs:481-495`；`crates/shadow-cli/src/run.rs:1350-1353`、`:3454`、`:4076` |
| `shadow.toml.example:16` | 环境变量为第 6 层配置（优先级最高） | `ENV_SCOPE` 不含 `lsp`，`SHADOW_LSP__*` 被静默丢弃；LSP 配置无法经 env 层覆写 | 待核实 / 待定夺（`doc/lsp-configuration.md:22-41` 只列三层、未承诺 env，故是否为缺口需定夺） | `crates/shadow-config/src/lib.rs:725-732`（ENV_SCOPE 六项无 lsp）、`:779`（门控丢弃）；`shadow.toml.example:16` |

### 8.2 明确 deferred / excluded（非差距）

| 设计出处 | 明确不做 / 排除项 | 判读 |
| --- | --- | --- |
| `crates/shadow-lsp/CLAUDE.md:11-12`、`specs/shadow-202-lsp-client-base.spec.md:53` | 不发 completion、codeAction、rename、formatting、`$/cancelRequest` | 非差距（与 CC 未实现面同判；`crates/shadow-lsp/src` 内相关方法字符串零命中，仅注释/测试名出现） |
| `specs/shadow-202-lsp-client-base.spec.md`（已定决策） | socket / HTTP 传输不实现 | 非差距（CC `transport:"socket"` 死配置教训，v1 只做 stdio） |
| `specs/shadow-203-lsp-manager-tool-config.spec.md:80-92` | 不提供 `transport` / `workspaceFolder` 字段；远程（ssh/serve）LSP 支持；`/lsp` 类斜杠命令；SDK 侧 LSP 装配 | 非差距（203 排除范围原文） |
| `specs/shadow-203-lsp-manager-tool-config.spec.md:65` | 零 `[lsp]` 配置时 lsp 工具不注册 | 非差距（已实现，`crates/shadow-cli/src/run.rs:6722` 起场景钉） |
| `doc/reference/lsp-mechanisms-comparison.md:107` | CC 的 deferred 工具（`shouldDefer`，schema 不进请求） | 非差距（shadow 设计选常驻工具清单；见 203 合约 §5.3 工具面） |
| `doc/reference/lsp-mechanisms-comparison.md:114-115` | CC 通道 B 四重闸门之「工具清单须含 Bash/PowerShell」 | 非差距（shadow 204 仅采纳「仅主循环」与「per-server diagnostics=false」两闸，合约未纳入该 CC 闸门） |

<!-- 清偿批注 2026-10-05（第三方复审修复战役批1）：LS-1 已修复：DiagnosticsBuffer::push 去重改为每条诊断按自身 canonical 指纹判成员（zip-HashSet 形状删除），判别测试 test_lsp_mixed_push_judges_each_diagnostic_by_own_fingerprint（10 已投递+1 新=恰 Buffered(1)，红验实弹）；本文件行号与「仍存在」状态自此失效。 -->
