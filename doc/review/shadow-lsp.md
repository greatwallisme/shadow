# 审核报告：shadow-lsp

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-29 |
| 审核方式 | 静态审查（逐行读 `src/{lib,error,frame,protocol,connection,client,manager,diagnostics,tool}.rs` 生产段 + 抽查 `tests/{client,manager,tool,diagnostics}.rs` 与 `src/bin/mock_server.rs`；全仓 grep 接线/消费；与合约 202/203/204 及 033/047/205 对照；**未跑编译/测试**——遵守只读约定） |
| crate 规模 | 9541 LOC（src ~5600：`lib` 40/`error` 124/`frame` 353/`protocol` 735/`connection` 902/`client` 774/`manager` 973/`diagnostics` 1233/`tool` 875；tests ~3400 + `bin/mock_server` 500） |
| 依赖位置 | `serde`/`serde_json`/`thiserror`/`tokio`/`futures` + `shadow-protocol`（`uri::file_url`/`file_path` 单源）+ `shadow-sanitize`（`sanitize_trusted_content`）+ `shadow-core`（`tools::{LspEditHook,LspDiagnosticsSource}`、`Tool`/`ToolContext`）。被 `shadow-cli`（`run.rs::wire_lsp_into_registry`/`attach_lsp_faces`/`reap_lsp`）与 `shadow-core`（`agent/turn.rs:2236` 诊断 drain）消费 |
| 合约 | 主：`specs/shadow-202-lsp-client-base.spec.md`、`shadow-203-lsp-manager-tool-config.spec.md`、`shadow-204-lsp-diagnostics-wiring.spec.md`；关联 033/047/205 |
| 审核范围 | `crates/shadow-lsp/**`、`shadow-cli/src/run.rs:1180-1290,3383-3391,3630`（装配/挂钩/reap）、`shadow-core/src/{agent/turn.rs,tools/mod.rs}`（诊断注入面）、`shadow-config::lsp_servers_from_config`（配置面） |

## 结论

`shadow-lsp` 是**本次五个模块里工程质量最高的一个**：帧层（16MiB 上限、无 `Content-Length` 洪泛上限、批量解码游标压缩）、连接层（按 id 路由、写超时、有界帧队列 + server-request 信号量背压、崩溃回调恰一次、天然退出/崩溃双判据、cancel 槽位 RAII 回收）、客户端（握手单源、-32801 指数退避、文档版本单调 + forgotten 水位）、管理器（懒启动、崩溃重启预算与手动计数分离、LRU 驱逐补偿 didClose、重启后 purge）、诊断（逐文件/逐轮/块字符预算 + 可复活截断 + 单源 sanitize）、工具（1-based 入参校验、git-ignore 过滤 fail-open 纪律）都在生产接线里（`run.rs` 装配 LspTool + EditHook + DiagnosticsSource，`turn.rs` drain）。坐标 1-based↔0-based 单源、`file://` 编解码走 `shadow-protocol`、错误四分类映射会话事件——未见会掀翻回合的架构缺陷。

问题两处：

- **诊断去重逻辑有真实缺陷**：`DiagnosticsBuffer::push` 把 `diagnostics` 向量与 `fingerprints` 哈希集 **`zip`** 配对（`diagnostics.rs:139-146`），集合迭代序无关，导致「同一条推送里既有已投递项又有新项」时，fingerprint↔diagnostic 错配——既可能把已投递项当新项重复注入，也可能把新项当已投递项丢弃，且结果随 HashSet 哈希种子跨进程而变。现有测试全用「单条推送」，覆盖不到该路径。
- 其余为低severity 的一致性问题（`open_locks` 无界）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| LS-1 | **P2** | 诊断跨轮去重按位置错配：`diagnostics.iter().zip(fingerprints.iter())` 把每条诊断与**任意**一个 fingerprint 配对，混合（部分已投递/部分新）推送会非确定性地重复注入已投递项或漏丢新项，破坏 204 去重保证；测试只用单条推送故未暴露 | `src/diagnostics.rs:134-160` |
| LS-2 | P4 | `open_locks`（`HashMap<uri, Arc<Mutex>>`）随会话内不同 URI 单调增长，无 LRU/无清理、`reset_session_state`/`/clear` 也不清；与本 crate 其它有界表（delivered 500 / forgotten 4096 / document LRU）纪律不一致 | `src/manager.rs:308,375,580-582,862-886` |
| LS-3 | P4 | `forget_documents` 的水位表按 `MAX_FORGOTTEN_URIS` 逐出后，被逐出 URI 的再打开会从 version 1 重放（doc 已承认的边界）；属已知取舍，登记留档 | `src/client.rs:451-472,164-185` |

## 详细发现

### LS-1（P2）诊断去重按位置错配（`zip` 哈希集）

`DiagnosticsBuffer::push`（`src/diagnostics.rs:134-160`）：

```rust
let fingerprints: HashSet<String> =
    notification.diagnostics.iter().map(canonical).collect();
let delivered_for_uri = self.delivered_entry(&notification.uri);
let fresh: Vec<PendingEntry> = notification
    .diagnostics
    .iter()
    .zip(fingerprints.iter())                       // ← 两条不同迭代器
    .filter(|(_, fingerprint)| !delivered_for_uri.contains(*fingerprint))
    .map(|(diagnostic, _)| PendingEntry { … diagnostic.clone() })
    .collect();
```

`notification.diagnostics` 是 `Vec`（确定序），`fingerprints` 是 `HashSet`（迭代序由随机哈希种子决定，且与诊断顺序**无关**）。`zip` 于是把 `diagnostics[i]` 与集合里**第 i 个出现的** fingerprint 配对——两者并非同一诊断。过滤器据此判定「是否已投递」，配对错误即判定错误：

- **混合推送**（同一 URI 上部分诊断已投递、部分为新，即「修好一条、还剩一条」的常见 LSP 场景）：
  - 若某新诊断被错配到一个**已投递** fingerprint → 被 `filter` 丢弃 → **新诊断静默漏丢**；
  - 若某已投递诊断被错配到一个**未投递** fingerprint → 被保留 → **重复注入**。
- **结果非确定**：`HashSet` 迭代序随进程哈希种子变化，同一逻辑输入在不同进程/运行下可能得到不同 `PushOutcome` 与不同注入集——既是正确性缺陷也是潜在测试 flake 源。
- **附带截断**：当同一推送含 canonical 等价的重复诊断时 `fingerprints.len() < diagnostics.len()`，`zip` 还会提前截断，尾部诊断根本不参与筛选。

现有测试**覆盖不到**：`test_lsp_diagnostics_deduplicated_across_rounds`（`diagnostics.rs:1141`）、`test_lsp_delivered_lru_refreshes_on_repush`、`test_lsp_edit_clears_delivered_for_reinjection` 全部是**单条**诊断推送（单元素集合 `zip` 恒自配，恰好正确）；多诊断的 `test_lsp_diagnostics_capped_per_file` 等又在「delivered 为空」时推送（全未投递 → 全部保留，也不触发错配）。于是该缺陷在生产与测试里都静默。

**建议**：改为逐条按自身指纹判定——`notification.diagnostics.iter().filter(|d| !delivered_for_uri.contains(&canonical(d)))`，并补一条「同 URI 跨轮：一条已投递 + 一条新」的回归测试（断言只注入新项、`PushOutcome::Buffered(1)`）。这直接对应合约 204 的「跨轮去重」断言。

### LS-2（P4）`open_locks` 无界增长

`open_mutex(&uri)`（`manager.rs:580-582`）以 `entry(uri).or_default()` 向 `open_locks: HashMap<String, Arc<Mutex<()>>>`（`:308`）插入，**从不移除**；`reset_session_state`（`:862-886`，`/clear` 路径）只清 `documents`/`diagnostics_buffer`，不清 `open_locks`。其 doc 自认「bounded by the workspace's distinct routed-file count … persist for the manager's lifetime」。这是**事实上无界**（长会话/大 monorepo 跨大量不同文件时每 URI 一条，累积不释放），与本 crate 对其余三张表的显式有界纪律（`MAX_DELIVERED_URIS=500`、`MAX_FORGOTTEN_URIS=4096`、`DocumentLru` 上限）形成对照——尤其 `forgotten` 表正是为「同一无界增长」被评审（#23）加帽的。

**建议**：给 `open_locks` 加与 `DocumentLru` 同源的上限/清理（例如文档从 LRU 驱逐或 `reset_session_state` 时移除对应项，或在 `open_mutex` 内做有界回收）。

### LS-3（P4）forgotten 水位逐出后的版本重放（已知取舍）

`ForgottenWatermarks` 按 `MAX_FORGOTTEN_URIS` 逐出后，一个被逐出 URI 的再打开会从 version 1 重放 didOpen（`client.rs:451-472` doc 已如实写明该边界）。属刻意取舍（正常会话不触及 4096 上限），此处仅登记留档，不建议改。

## 无问题面（审读确认）

- **帧层硬化**：`MAX_FRAME_BYTES` 16MiB 在**按声明长度分配前**拒绝（`frame.rs:101-118`）；无 `Content-Length` 的字节洪泛在缓冲越限时报 `Oversized`（`test_lsp_frame_terminatorless_flood_is_capped`）；半帧 EOF 显式报错。
- **连接层**：写路径 `WRITE_TIMEOUT` 超时即判死（半写帧不可恢复）；读循环 → 有界帧队列（`FRAME_QUEUE_CAPACITY=256`）+ server-request 信号量（`MAX_CONCURRENT_SERVER_REQUESTS=64`）双向背压；`Terminal` 经队列排队保证「先路由完再判死」；id 路由支持字符串/数字回显归一；`PendingSlotGuard` 在请求 future 被取消时释放槽位（`test_lsp_cancelled_request_releases_pending_slot`）；崩溃回调 `expected` 门控恰一次、Drop/stop 不计崩溃。
- **坐标单源**：`Position`/`Range` 是唯一 1-based↔0-based 转换点（`protocol.rs:55-125`），`rg 'line - 1'` 无第二处。
- **URI 单源**：`uri_for_path`/`path_for_uri` 委托 `shadow_protocol::uri::{file_url,file_path}`，百分号编解码与 Windows 盘符形式不在本 crate 重造。
- **诊断注入安全**：条目行经 `shadow_sanitize::sanitize_trusted_content` 剥离不可见字符、中和尖括号后才进块/预览（合约 033）；块字符预算把 `truncated`/溢出标记算入不变式；未达预算的条目**不记为已投递**（可被服务器同内容重推复活），与 cap 丢弃语义一致。
- **git-ignore 过滤 fail-open 纪律**：`check-ignore` 仅 exit 0/1 视为权威，fatal（含 out-of-repo/符号链接）回退 rev-parse 分区；canonical 具名回填按索引奇偶还原调用方原串；`git` 不可用→保留全部（不误删结果）。
- **管理器生命周期**：懒启动（`new` 不 spawn）；崩溃重启预算与手动重启计数分离（`test_lsp_manual_restart_independent_counter`）；`Stopped`（优雅停）不被隐式复活；LRU 驱逐发补偿 `didClose`；重启后 `purge_server` 使下次访问重开（恢复 `open_document` 不变式）。
- **工具面**：`parse_args` 在任何 LSP 请求前拦全部非法入参（含 1-based 校验、workspaceSymbol 需 query）；错误与输出分支共用 100k 输出预算、错误回显走 `bounded_str`（外部内容不无界进上下文）；`main_agent_only=true`（204 subagent 面缺席）。
- **接线完整**：`run.rs::wire_lsp_into_registry`（注册 `LspTool`）→ `attach_lsp_faces`（EditHook + DiagnosticsSource）→ `reap_lsp`（`shutdown_all`）；Minimal profile 短路（`run.rs:3383`）；`turn.rs:2236` drain 注入。
- **合约测试名全存在**：202/203/204 三份 spec 的 `测试:` 选择器在 `crates/` 内 100% 命中（本报告用 `rg "fn <name>"` 逐名校验）。

## 未验证事项（诚实声明）

- 本次**只读静态审查**：未执行 `cargo build/test/clippy`，未起真实 rust-analyzer/gopls。LS-1 为逐行读码 + 迭代器语义推断（`Vec::iter().zip(HashSet::iter())` 的错配是确定的语言行为），未在本机构造复现用例；结论需在干净工作树跑一个「同 URI、一条已投递 + 一条新」的 `push` 单元复验（预期现实现会 `Buffered(2)` 或错误集合，修正后应为 `Buffered(1)`）。
- LS-2 的「无界」是相对「会话内不同 URI 单调增长」而言；未量化真实工作负载下的量级。
- 工作树 `doc/review/status.md` 有他人改动、`doc/review/{shadow-rollout,spec}.md` 未跟踪——未触碰。
