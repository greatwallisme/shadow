# 审核报告：shadow-mcp（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码与测试 + 旧 finding 逐条复核 + 生产调用点核对；未跑 cargo） |
| crate 规模 | 生产码 ~4862 行（`transport.rs` 1669 + `wiring.rs` 916 + `client.rs` 465 + `bin/mock_server.rs` 445 + `resource_tool.rs` 421 + `catalog.rs` 296 + `tool.rs` 292 + `protocol.rs` 201 + `error.rs` 115 + `lib.rs` 42）；测试 ~5199 行（`src/tests.rs` 697 + `tests/transports.rs` 2397 + `tests/wiring.rs` 1861 + `tests/resource_tools.rs` 244）。共 10061 行 / 14 个 `.rs` |
| 依赖位置 | 依赖 `shadow-core`（Tool/schema/审批门/`ToolRegistry` 内建可变性）、`shadow-protocol`（HTTP 单源、`platform::home_dir`、`EventKind`）、`shadow-execpolicy`（`Decision`）、`shadow-sanitize`（清洗单源）、`shadow-rollout`（原子写）；被 `shadow-cli`（三入口接线 + `mcp` 子命令）、`shadow-tui`（面板快照）消费；三方库 `tokio`/`tokio-rustls`/`rustls`/`futures`/`sha2`/`base64` |
| 参照合约 | 012 / 078 / 081 / 083 / 087 / 089 / 161 / 183 / 186 / 226（另涉 005/033/077/164 的被约束面） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未连真实 MCP server；未审 `shadow-cli` 的 prompt 命令执行面（`prompts/get` 展开）与 `shadow-commands` 斜杠命令实现；未逐条跑 `agent-spec lifecycle` |

## 0. 结论摘要

186/226 两轮返工是**真接线、真生效**的：三传输读面重构为后台读循环 + `FrameHub`（pending 表 + `ReverseDispatcher`），server→client 反向请求在独立任务分发应答且不迟滞在途响应（226），stdio 应答写臂有预算、读循环死亡闭锁 hub；`resources` 双工具与 `prompts` 斜杠命令面按 CC 命名落地；`initialize` 广告 `roots`；目录缓存指纹改 SHA-256（MC-9）、落地做握手后核对+定义字节对比（MC-2）、孤儿回收（MC-10）；握手排队与握手共用单一 deadline（MC-3）；`McpErrorKind` 三表收敛 `faces()`（MC-4）。**旧报告 15 条 finding 逐条复核后全部闭合或按措辞归真**（清单见 §1）。

本轮新发现集中在两处：(1) **与 shadow-sanitize 复审 NEW-1 同源的确定性缺陷**——不可信 MCP 输出含可疑字符时，MCP 面在 canonical findings 前缀之上再叠一行 MCP 归因前缀，两行连续前缀使编排器包裹守卫失配 → 二次包裹成 4 行 `<external-data>`（P1，生产可达，`tool.rs:165-178` + `orchestrator.rs:668`）；(2) 226 新代码的若干结构性/竞态/单源瑕疵（`from_label` 仍是非穷尽表、prompts 列举压在落地关键路径、`FrameHub::insert` 与 `close` 的 check-then-act 竞态、`"prompts"` 为第三类临时 kind 等）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| MF-1（本轮新发现） | **P1** | 不可信 MCP 输出含 findings 时冠两行前缀 → 编排器包裹守卫失配 → 二次包裹（4 marker），复现 2026-09-12 已根治的双层缺陷 | `tool.rs:165-178`、`shadow-sanitize/src/lib.rs:84-86`、`orchestrator.rs:668-669` |
| MF-2（本轮新发现） | P3 | `McpErrorKind::from_label` 仍是手列变体数组，新增变体可编译但静默不反查，与 `faces()` doc「三面同一表、无静默腐烂」的声明相悖 | `error.rs:24-33` vs `error.rs:58-61` |
| MF-3（本轮新发现） | P3 | prompts 列举在 186 共享 deadline 之外，却仍压在 `handshake_all` 落地关键路径：广告 prompts 但 `prompts/list` 挂起的 server 可让全部工具注册延迟至多 1×`connect_timeout`（默认 10s） | `wiring.rs:358-400,462-490` |
| MF-4（本轮新发现） | P3 | `FrameHub::insert` 的「查 closed → 插 pending」非原子，与 `close` 竞态可把 sender 落在已清空的表里 → 请求退化为等满超时（闭锁「立即失败」承诺有窗口） | `transport.rs:226-246` vs `253-272` |
| MF-5（本轮新发现） | P4 | 提示列举失败的 warning `kind = "prompts"` 是 `McpErrorKind` 三标签与 `registration` 之外的第三类临时串，`event_kind()` 恒 `None` → 该类失败永不进会话事件流（是否有意未文档化） | `wiring.rs:476`、`run.rs:1146` |
| MF-6（本轮新发现） | P4 | `McpError::event_kind` 生产消费者为 0（仅 `src/tests.rs:50`），生产映射已改道 `McpWiringWarning::event_kind`——公开 API 名实脱节 | `error.rs:103-115` |
| MF-7（本轮新发现） | P4 | `reconnect_and_await` 用 `message.replace(&server_prefix, "")` 做文本手术剥离 server 前缀，依赖错误文本恰好含该串（变体虽保留，仍脆） | `transport.rs:1177-1186` |
| MF-8（本轮新发现） | P4 | 生产码出现 `expect`（`catalog.rs:67` 的固定长度切片转换，实际不可失败），与旧报告「生产无 expect」的通过项口径需对齐 | `catalog.rs:67` |
| MF-9（本轮新发现） | P4 | SSE endpoint 事件若给**绝对未知 scheme**（如 `ftp://`），`is_https_url` 返 `Err` 落入相对解析 → 拼出 `/{endpoint}` 畸形 URL，无测试覆盖 | `transport.rs:1079-1098` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| MC-1 | 单 JSON 体的 `malformed response` 分支不可达 | **已修复** | `transport.rs:748-770`：`single_frame` 判据已与可解析性正交，解析错误一次捕获后返回 `malformed response: {message}`（不再 `expect_err`）；新增 `test_http_non_json_single_frame_reports_malformed`（`tests/transports.rs:1716-1762`）钉住「HTML 体仍入 malformed 族、不落 no-matching」 |
| MC-2 | 目录命中丢弃本次 `tools/list`，无握手后核对 | **已修复** | `wiring.rs:496-540` `reserved_landing_holds`（对比基准=落地集合+定义字节，恒不可落地名不参与）；`wiring.rs:600-621` 不一致时 `unregister_extension` 卸载 stale 槽并重建、`toolset_changed=true`；`catalog.rs:1-27` 模块 doc 同步；测试 `test_catalog_hit_with_changed_toolset_rebuilds`（`tests/wiring.rs:1105`）、`..._unlandable_name_stays_put`（`:1189`）、`..._drifted_definition_rebuilds`（`:1268`） |
| MC-3 | 排队与握手两段独立 timeout，最坏 2× 预算 | **已修复** | `wiring.rs:380` 单个 `tokio::time::timeout(server.connect_timeout, verdict)` 包住 `permit.acquire_owned()` + `handshake_one`；守卫 `test_handshake_queue_wait_bounded_by_connect_budget`（`tests/wiring.rs:1534-1604`）上界收紧到 `elapsed < 1.5×` |
| MC-4 | `event_kind()` 零生产消费者 | **已修复（改道）** | 生产落点改为 `McpWiringWarning::event_kind`（`wiring.rs:144-150`），经 `run.rs:1140-1170` `wiring_error_events`/`append_wiring_error_events` 在 run（`run.rs:3906`）与 interactive（`interactive.rs:4302`）各发一批；`McpErrorKind::faces()` 三表收敛（`error.rs:24-50`）；注册诊断走 `REGISTRATION_WARNING_LABEL` → `None`（`wiring.rs:98-101`）；测试 `test_mcp_wiring_failure_emits_session_error_event`（`run.rs:6402`）、`test_registration_diagnostics_produce_no_session_events`（`run.rs:6454`）。（残余见 MF-6） |
| MC-5 | `trusted=true` 并不直通，分级在模型边界失效 | **已修复（措辞归真）** | 文档层已统一：`lib.rs:7-11`、`wiring.rs:53-62`、`tool.rs` 与 `CLAUDE.md:13-15` 均声明 trusted 只跳过 MCP 本地清洗与归因前缀，仍过 033 咽喉点；行为断言 `test_trusted_mcp_output_still_boundary_wrapped`（`tests/transports.rs:1797-1855`）经真 orchestrator 钉住「含 boundary、无归因前缀」 |
| MC-6 | SSE 绝对 endpoint 可把 https 降级到明文 | **已修复** | `transport.rs:1079-1086`：https 会话遇绝对 `http://` 端点返 `Transport` 错误（"never downgraded"）；`test_sse_absolute_http_endpoint_downgrade_rejected`（`src/tests.rs:611-670`）并用第二 listener 证明明文端点零连接 |
| MC-7 | `McpTool::connect_reserved` 死公开 API | **已修复** | 无 `connect_reserved`；改为 `McpTool::reserved`（`tool.rs:71-78`）+ `ReservedHandle::connect`（`wiring.rs`）；`ClientSlot` 仅 `Connected`/`Reserved` |
| MC-8 | `~/.shadow` 家目录第三份实现 | **已修复** | `catalog.rs:46-48` 消费 `shadow_protocol::platform::home_dir()`（`platform.rs:14-25`，空值视为未设置）；结构守卫 `test_home_dir_resolution_single_source`（`src/tests.rs`） |
| MC-9 | `DefaultHasher` 指纹不稳且不覆盖服务器升级 | **已修复** | `catalog.rs:61-67` SHA-256 截断 16 hex；golden 守卫 `test_catalog_fingerprint_golden_stable`（`tests/wiring.rs:1039-1059`）钉 `8c0fa75ff35d72f4`；服务器升级由 MC-2 核对覆盖 |
| MC-10 | 孤儿条目累积 + 同名多条目取首条 | **已修复** | `catalog.rs:192-205` `collect_orphans`，`store` 写后回收同名异指纹（`:148-190`，含 identical-bytes 快速面）；`remove` 复用同一循环（`:210-217`）；测试 `test_catalog_store_collects_orphan_fingerprints`（`tests/wiring.rs:1060`） |
| MC-11 | `post_json` 硬编码 30s 且阻塞线程不可取消 | **已修复** | `post_json` 现收 `timeout` 参数（`transport.rs:1532-1536`），由 `HttpTransport.timeout`/SSE `timeout`（= 配置 `connect_timeout`）传入；测试 `test_post_json_timeout_follows_connect_timeout`（`tests/transports.rs:1763`） |
| MC-12 | `webpki-roots` 未用 + 仅测试公开面 | **已修复** | `Cargo.toml` 无 `webpki-roots`；`lib.rs` 不再导出 `DATA_BOUNDARY`/`sanitize_for_context`；`catalog` 无 `load_by_name`；生产路径直用 `shadow_sanitize::sanitize_for_model_context`（`tool.rs:165`） |
| MC-13 | `initialize` notify 错误经 `to_string()` 重包 | **已修复** | `client.rs:198` `.map_err(|error| fill_server(error, &self.server))?`；守卫 `test_initialize_notify_error_passthrough_guard`（`src/tests.rs`）扫描 `initialize` 臂禁 `.to_string()` |
| MC-14 | SSE 方言判定无单源 | **已修复** | `wiring.rs:109-111` `is_sse_dialect`，被 `transport_label`（`:120-127`）与 `to_server_config`（`:200-215`）共用 |
| MC-15 | `CLAUDE.md` 验证命令只跑 `--test transports` | **已修复** | `CLAUDE.md:33-37` 改为 `cargo test -p shadow-mcp` 并列出 012/078/081/083/087/089/161/183/186 全部 spec |

## 2. 本轮新发现

### MF-1（P1）不可信 MCP 的 findings 形态绕开包裹守卫，咽喉点二次包裹

- 位置：`crates/shadow-mcp/src/tool.rs:165-178`、`crates/shadow-sanitize/src/lib.rs:79-129`、`crates/shadow-core/src/tools/orchestrator.rs:668-669`。
- 详细分析（独立核实 shadow-sanitize 复审 NEW-1）：`tool.rs:165` 先产出一段**已带 canonical 前缀**的包裹 `sanitize_for_model_context(&text)`；当 `strip_invisible(&text).finding_labels()` 非空时，`tool.rs:175-178` 又在其上拼归因行：
  ```rust
  format!("{}from mcp:{}]\n{sanitized}", shadow_sanitize::SUSPICIOUS_CONTENT_PREFIX, self.server_name)
  ```
  结果 head 是**两行连续前缀**（`[suspicious content from mcp:X]` / `[suspicious content stripped: …]`）。编排器 Ok 臂（`orchestrator.rs:668-669`）对 `external_output` 工具结果再跑 `sanitize_for_model_context`；其守卫 `is_data_block_wrapped`（`shadow-sanitize/src/lib.rs:84-86`）只接受「首行前缀 + 第二行即 marker」的单前缀形态，此处 `lines[1]` 是第二个前缀行 → 判定未包裹 → `lib.rs:122-129` 再包一对 marker。最终 inline 文本含 **4 行 `<external-data>`**（内层对包住正文，外层对再包），逐字复现 2026-09-12 修订根治的同一族缺陷。不构成注入直通（内容仍在边界内），但破坏 033「恰一对边界」不变量与归因形状，审计/TUI/结构断言按 marker 计数会误判。
- 为何未测到：`test_mcp_untrusted_output_sanitized_boundary`（`tests/wiring.rs:440-470`）直接调 `tool.run`，不经 orchestrator；`test_data_block_wrap_idempotent` 的 MCP 形态用**无 findings** 的包裹（`shadow-sanitize/src/lib.rs` 测试），`lines[1]` 恰为 marker；`test_resource_content_sanitized`（`tests/resource_tools.rs:158`）走真 orchestrator，但资源工具**不做**本地清洗，故只出现单层包裹，暴露不到本形态。
- 建议修法（任选，须补回归）：(1) MCP 面只产一段前缀——基于 `strip_invisible` 的 `report.clean` 自行组装单行归因 + 单层包裹，不叠加 canonical 前缀；(2) `is_data_block_wrapped` 容忍连续前缀行（跳过全部以 `SUSPICIOUS_CONTENT_PREFIX` 开头的行后再要求 marker）。补一条经真 `ToolOrchestrator` 的用例：`trusted=false` 返回含 U+202E，断言 inline 文本 `matches(EXTERNAL_DATA_BOUNDARY).count() == 2`。

### MF-2（P3）`from_label` 仍是手列变体表，`faces()` 的「不可静默腐烂」声明未真正成立

- 位置：`error.rs:24-33`（`faces()` 的 doc 声明）、`error.rs:58-61`。
- 详细分析：`faces()` 的 doc 写「a new variant extends all three faces in one arm, so none of them can drift or silently rot（新变体不再静默腐烂）」，但 `from_label` 用的是独立硬编码数组：
  ```rust
  [Self::Transport, Self::Protocol, Self::Handshake]
      .into_iter()
      .find(|kind| kind.faces().0 == label)
  ```
  （`error.rs:59-61`）。新增第 4 个变体时 `faces()` 的 match 因穷尽性编译报错，但 `from_label` 的数组不会报错——新类别的 warning 标签反查为 `None`，静默不进会话事件流。`test_registration_diagnostics_map_to_no_session_event` 也显式列了这三项，同样不会发现新变体。这正是 MC-4 声称已封死的那一类缺陷。
- 建议：改为运行时穷尽来源，如 `const ALL: [Self; N]` 或用一个必须与 `faces()` 同 match 的辅助（如 `faces` 返回 `(&[Self])`），并补一条「每个变体 label 都 round-trip」的穷尽测试；至少把数组抽成 `fn variants() -> impl Iterator` 并在 `faces()` 的 match 里引用以形成编译耦合。

### MF-3（P3）prompts 列举压在落地关键路径，客户端预算可让全部工具注册延迟 1×`connect_timeout`

- 位置：`wiring.rs:358-400`（`handshake_all`）、`wiring.rs:462-490`（`enumerate_prompts`）。
- 详细分析：`handshake_all` 对每台 server 的 future 在 `Ok(Ok(wired))` 臂内 **await** `enumerate_prompts`（`wiring.rs:387-392`），`join_all` 要等全部 future（含 prompts 列举）才返回；而落地注册（run/rpc/serve 经 `land_mcp_wiring`、interactive 经 wiring 臂）都在 `handshake_all` **返回之后**。`enumerate_prompts` 的预算取自 `McpClient` 的 per-request timeout（= 配置 `connect_timeout`，默认 10s，`shadow-config/src/lib.rs:2039-2052`）。因此一台广告 `prompts` 能力但 `prompts/list` 挂起的 server，会让**所有** server 的工具注册晚到最多 1×`connect_timeout`；聚合入口（run/rpc/serve）称首请求前工具表完整，故其整体启动可到 ~2×`connect_timeout`。合约把 prompts 顺取「移出 186 共享 deadline」表述为停在工具接线之外，但未把它移出**落地关键路径**。
- 证据/现状：`test_prompts_listing_failure_warns_and_keeps_tools`（`tests/wiring.rs:1709-1746`）用 `connect_timeout = 5s` + `--hang-prompts`，测试需等满该预算才拿到 landing——即实证了该延迟。
- 建议：(1) 让 `enumerate_prompts` 与工具注册解耦（提示面单独 channel/任务，工具先落地）；或 (2) 给提示列举一个独立、更短且可配置的预算并在文档/合约中承认「工具接线最坏可被提示列举拖 1×预算」。二者都应在 186/226 决策段留痕。

### MF-4（P3）`FrameHub::insert` 与 `close` 存在 check-then-act 竞态

- 位置：`transport.rs:226-246`（insert）对 `transport.rs:253-272`（close）。
- 详细分析：`insert` 先 `if let Ok(closed) = self.closed.lock() && let Some(...) = ... { send err; return; }`，随后**另取** `pending.lock()` 插入；`close` 则先持 `closed` 写锁置 `Some`，再在同锁作用域内 `pending.drain()`。两锁不同时持有，于是存在窗口：insert 读完 `closed`（None）、close 全量执行（置位并清空 pending）、insert 再插 sender → 该 slot 永不被 fire，`receiver.await` 退化为等满外层 timeout，而非闭锁承诺的「立即失败」。stdin 读循环遇 EOF/超长行即 close（`transport.rs` stdio 路径），故窗口可达（HTTP/SSE 的 hub 不 close，不受影响）。
- 建议：把 closed 检查与 pending 插入放在同一临界区（持 `closed` 读锁期间完成 insert，或插入后再复查 `closed` 并回收该 id），对齐 `register_extension_replacing`/`unregister_extension` 已经采用的「单一对锁原子」纪律（`shadow-core/src/tools/mod.rs:1404-1460`）。

### MF-5（P4）提示列举失败的 warning kind 是第三类临时串，永不进会话事件流

- 位置：`wiring.rs:471-480`（`kind: "prompts"`）、`run.rs:1144-1147`。
- 详细分析：`McpErrorKind` 只定义 `transport`/`protocol`/`handshake` 三标签（`error.rs:24-33`），`REGISTRATION_WARNING_LABEL = "registration"` 是刻意的第四类（`wiring.rs:94-107`）。`enumerate_prompts` 的失败告警却用裸串 `"prompts"`，既不在三标签也不在 registration 类 → `McpErrorKind::from_label` 返 `None` → `McpWiringWarning::event_kind()` 返 `None` → 该类失败只在 stderr / timeline 上可见，永不进会话事件流。若这是有意（列举失败非传输错误），应在 doc/合约中像 registration 一样显式归类；否则应新增第四类错误 kind 单源。
- 建议：为该类定义显式常量 + 决策说明，或将其并入 registration 诊断类；避免「有 kind 字符串但没有来源表」的漂移。

### MF-6（P4）`McpError::event_kind` 生产消费者为 0

- 位置：`error.rs:103-115`；唯一调用点 `src/tests.rs:50`。
- 详细分析：MC-4 的生产落点已改道 `McpWiringWarning::event_kind`（`wiring.rs:144`，被 `run.rs:1146` 消费）。`McpError::event_kind` 现在只在单测 `test_mcp_connect_failure` 自造事件再断言——即旧 MC-4 的「零生产消费者」形态在该 API 上仍然成立（虽然契约层面事件流已由 warning 面满足）。属死公开 API（与已退役的 MC-7 `connect_reserved` 同型）。
- 建议：或在生产实际消费（例如工具调用失败的非重复事件面无此需求，见 012 决策），或收窄可见性/删除，避免第二套仅测试入口。

### MF-7（P4）`reconnect_and_await` 的 server 前缀文本手术

- 位置：`transport.rs:1177-1186`。
- 详细分析：重连失败时按变体取出 `message`，再 `message.replace(&server_prefix, "")`（`server_prefix = "`{server}`: "`）剥前缀，然后构 `"event stream dropped and reconnect failed: {detail}"`。变体被保留（非旧 MC-13 的 `to_string()` 重分类），但依赖错误文本恰好含该前缀，属脆性文本手术；与 089 的「结构化错误保留分类、只改 server 字段」纪律同一动机。
- 建议：像 `fill_server` 那样按变体重设 `server` 字段并把既有 message 作为 `detail`，避免字符串 replace；或在 `McpError` 上提供 `with_detail` 风格的单源构造。

### MF-8（P4）生产码出现 `expect`

- 位置：`catalog.rs:67` `let prefix: [u8; 8] = digest[..8].try_into().expect("sha256 digest is 32 bytes");`。
- 详细分析：该转换对固定长度 SHA-256 输出不可失败，属安全用法，但旧报告「生产码无 expect」的通过项口径不再成立（其余 `expect` 均在 `src/tests.rs` 与 `#[cfg(test)] tls_config` 内）。行热点且在每次指纹计算路径上。
- 建议：用 `let Ok(prefix) = ... else { ... }` 或直接 `digest[..8].try_into().unwrap_or([0;8])`，使口径归真；若保留，应在通过项里写明「唯一且不可失败」。

### MF-9（P4）SSE endpoint 事件未知绝对 scheme 落入相对解析

- 位置：`transport.rs:1079-1098`。
- 详细分析：`match is_https_url(&endpoint_path)` 的 `Err(_)` 臂把「非 http(s) 绝对 URL」当相对路径处理：若 `endpoint_path` 不以 `/` 开头（如 `ftp://h/x`），会拼成 `format!("/{endpoint_path}")` → `http(s)://authority/ftp://h/x` 畸形 URL。当前无测试覆盖该分支。
- 建议：对携带 `://` 但 scheme 不被单源支持的 endpoint 直接具名拒绝（与 MC-6 的降级拒绝同族），避免静默拼出畸形 URL。

## 3. 性能优化建议

1. **prompts 列举移出落地关键路径**（MF-3）：它是当前唯一让「工具已就绪却被提示面拖住」的点；`mcp add/refresh` 也调 `handshake_all` 却只需 `.tools`/`.client`，对它们做**无谓的 prompts 枚举**（`mcp_cmd.rs:104,312`）。
2. **反向应答 POST 的响应体读**：`WriteFace::Post::send_value` → `post_json` 会读响应体到 Content-Length/close（`transport.rs:1532+`）。若 streamable 服务器对反向应答 POST 保持流式连接不关，该任务会阻塞到预算耗尽；`send_value` 已 `.ok()` 忽略结果，但占用一个阻塞线程。可对反向应答 POST 用一个更短预算或不读体（depth 场景以外）。
3. **`handshake_all` 的 outer/inner 双 timeout**：`handshake_one` 内部仍有一层 `timeout(connect_timeout, handshake())`（`wiring.rs:439`）用于更精确报错，外层共享 deadline 已保证上界；二者叠加无正确性问题，但内层可只在「排队已快速返回」时保留。
4. **`list_all` 分页**：每页 `self.request` 走完整 timeout 包裹，页数帽 100；对超大列举可考虑页间复用/更短预算，避免单请求 timeout 被每页重算（`client.rs:210-240`）。
5. **blob 落盘预检已到位**：`persist_blob` 的 encoded-length 预检（`resource_tool.rs:322-330`）避免了超帽 payload 的解码分配，保持。
6. **目录 store 的 identical-bytes 快速面**（`catalog.rs:170-176`）已消除全命中路径的 fsync+扫盘，保持。

## 4. 易用性优化建议

1. **归因/清洗语义可解释性**（MF-1 的附带收益）：修 MF-1 时统一 MCP 面产出「单行归因 + 单层包裹」，并在 `tool.rs` doc 里给出一张「trusted / untrusted × 有无 findings」的最终文本形状表，降低判断成本。
2. **warning kind 词汇表**（MF-5）：`CLAUDE.md`/spec 宜列出全部 warning kind 字符串（transport/protocol/handshake/registration/prompts）及其是否入会话事件流，避免读者把 `"prompts"` 误当 `McpErrorKind` 标签。
3. **`McpResourceTool` 的审批口径**：spec 226 定为「与 read/grep 同类审批」（只读、不过 approval gate），实现一致（`resource_tool.rs:238-269` 未评估 `ctx.permission`），但 `ListMcpResourcesTool` 会跨全部已连 server 暴露资源 URI，建议在描述或文档里明确「只读、不触发审批」以免操作者误以为有门。
4. **错误信息**：`reconnect_and_await` 的文本手术（MF-7）与 `unknown_server_error` 的「Available servers: …」已是好形状；建议把 `no matching response for id {id}` 补上 method 名，便于定位。
5. **`CLAUDE.md`**：验证命令与 spec 清单已补齐（MC-15），可再补一句「`src/bin/mock_server.rs` 各 `--` 开关对应的场景」，降低新增测试的搜索成本。

## 5. 稳定性优化建议

1. **MF-4 的 insert/close 原子化**：闭锁 hub 的「立即失败」承诺应在并发下无窗口成立，建议与 `shadow-lsp` 的 PendingSlotGuard 形态对齐（该处已有单窗口纪律）。
2. **MF-3 的预算分账**：prompts 预算与握手预算分开命名（例如 `prompt_listing_timeout`），避免「同一 `connect_timeout` 既限握手又限列举又限落地整体」的隐性耦合。
3. **MF-6/MF-9 的清尾**：删/收窄死 API、拒绝未知 scheme endpoint，均为低成本防御加深。
4. **SSE 重连**：`RESPONSE_REDELIVERY_WINDOW = 2s`（`transport.rs`）与外层 `self.timeout` 无关联，若 `connect_timeout` 设 < 2s，外层会先超时；建议要么让窗口取 `min(2s, timeout)`，要么在文档说明「重连窗口固定 2s」。
5. **平台差异**：`file_uri` 对 Windows 盘符、POSIX 绝对路径均正确（`transport.rs` 单元测试覆盖），TLS 面单源、child `kill_on_drop` 均跨平台；未发现平台分支遗漏。
6. **资源 hub 锁**：`McpResourcesHub` 用 `std::sync::RwLock`，`is_empty`/`server_names` 在中毒时静默返空（`resource_tool.rs:66-83`）；与 `ToolRegistry` 的 `expect("lock")` 口径不一致，建议统一（要么都显式处理，要么都给 reason），避免中毒后静默「无资源」。

## 6. 通过的检查项

- **红线核对**：无 SQLite/嵌入式库、无向量/embedding/语义检索、无 Responses API、无 Ollama/llama.cpp；生产码无 `unwrap()`/`todo!`/`unimplemented!`（`expect` 仅 `catalog.rs:67` 一处不可失败转换，见 MF-8）；`unsafe` 仅 `tests/wiring.rs:1018,1029` 的 HOME 交换（有静态锁串行化 + SAFETY 注释）；`#[allow]` 仅 `wiring.rs:547`、`mock_server.rs:229` 两条 item 级且带 reason，无 file 级放宽；未放宽 lint。
- **三传输**：stdio / streamable HTTP / SSE 均在 `McpClient` 上完整，握手含强制 `notifications/initialized`（`client.rs:182-200`）；stdio `kill_on_drop` + Drop 收尸（`transport.rs`）；HTTP 解析/常量/URL 全消费 `shadow-protocol` 单源并有 086/087 结构守卫（`src/tests.rs`）。
- **033 咽喉点**：`orchestrator.rs:668-669`（Ok 臂）与 `:711-712`（Err 臂）对 `external_output` 工具无条件清洗；`McpTool`/`McpResourceTool` 均声明 `external_output: true`（`tool.rs:88`、`resource_tool.rs:111,144`）。
- **单源 HTTP**：SSE TLS 信任面走 `shadow_protocol::http::tls_client_config()`（`#[cfg(not(test))]`，`transport.rs`），无第二份 `ClientConfig`。
- **077/164 咽喉点**：`register_mcp_tools`/`register_from_catalog`/`register_mcp_resource_tools` 全走 `register_extension_replacing`；内建拒名、低层接管具名上报（`test_collision_does_not_overwrite_builtin`、`test_resource_tool_name_collision_warns`）。
- **审批管线**：`McpTool::run` 在任何 server 请求前评估 `PermissionGate`（`tool.rs:117-135`），Deny/Ask 均阻断；测试 `test_mcp_tool_uses_permission_pipeline`/`test_mcp_tool_call_permission_gated`。资源双工具按 226 决策为只读面（同 read/grep），不过门。
- **226 反向分发**：`FrameHub::route_frame` 单点路由（带 `method` 帧分发、响应帧按 id），结构守卫 `test_frame_classification_single_source` 钉三读点；`test_stdio/http/sse_roots_list_answered`、`test_unknown_server_request_method_not_found`、`test_stdio_roots_list_string_id_answered`、`test_http_answer_post_stall_does_not_delay_response`、`test_http_answer_body_frames_routed` 全部覆盖。
- **目录与 186**：并发上限常量 4、注册序=声明序、单一 deadline、T0 保留位、指纹 golden、孤儿回收、握手后核对（含不可落地名/定义漂移两收严面）均有测试见证。
- **失败降级**：单 server 连不上/超时/握手失败只产一条 warning 并跳过（`test_mcp_single_server_failure_degrades`、`test_concurrent_wiring_degrades_failed_server_only`）；未配置零开销（`declared_mcp_servers` 返 `None`）。
- **测试质量**：`src/tests.rs` 结构守卫切分 needle 真实、断言具体；集成测试用真 `TcpListener` 回放真实字节（含 chunked、IPv6、自签 TLS 往返），非 mock-only。

## 7. 建议优先级

1. **MF-1**：先修（P1，生产可达、违反 033「恰一对边界」），与 shadow-sanitize 复审 NEW-1 合并决策；补真 orchestrator 回归。
2. **MF-3 + MF-4**：226 新代码的两处实质稳健性问题——落地关键路径延迟与闭锁竞态；MF-4 修法小而确定，MF-3 需契约留痕。
3. **MF-2**：`from_label` 穷尽化，闭合 MC-4 声称已封死但实际未封死的静默腐烂面。
4. **MF-5 + MF-6 + MF-7**：warning kind 单源/文档、死 API 收窄、去文本手术，一次做完。
5. **MF-8 + MF-9**：生产 `expect` 口径归真、未知 scheme endpoint 具名拒绝。
6. 第 3/4/5 节其余优化（按收益）：prompts 预算分账、反向应答 POST 读体、`McpResourcesHub` 锁口径统一。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：012/226 的三传输、resources/prompts/roots、反向请求分发设计面已全部落地，sampling/elicitation 由设计显式另立（不属差距）；真正的设计-实现差距只有两处——MF-1 破坏 033「恰一对数据边界」不变量，MF-3 使 226「prompts 顺取不停摆工具接线」在落地关键路径上仍未兑现。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| HLD §1.2 crate 表（`shadow-mcp`：MCP 客户端（3 传输））+ PRD §6.2:289 | stdio / streamable HTTP / SSE 三传输 | 三传输已实现（`transport.rs` 单文件），SSE 方言单源判定 | 一致 | `crates/shadow-mcp/CLAUDE.md:1`；`crates/shadow-mcp/src/wiring.rs:109` |
| PRD §6.2:289；226 意图与已定决策 | resources 模型面双工具 `ListMcpResourcesTool` / `ReadMcpResourceTool`（CC 逐字命名、只读、server 能力门、blob 落盘帽） | 已实现 | 一致 | `crates/shadow-mcp/src/resource_tool.rs:187,218`；`crates/shadow-mcp/src/lib.rs:38` |
| PRD §6.2:289；226 已定决策 | prompts 注册为 `mcp__<server>__<prompt>` 斜杠命令（能力门、分页、参数位次） | 已实现 | 一致 | `crates/shadow-mcp/src/wiring.rs:339,467`；`crates/shadow-mcp/src/client.rs:317-361` |
| PRD §6.2:289；226 roots 已定决策 | `initialize` 广告 `roots`（`listChanged=false`）；`roots/list` 应答进程 cwd 的 `file://` URI | 已实现 | 一致 | `crates/shadow-mcp/src/transport.rs:1596`；`crates/shadow-mcp/src/transport.rs:86-101` |
| 226 已定决策（三传输读架构重构） | server→client 反向请求分发，未知方法答 JSON-RPC `-32601` | 已实现（`FrameHub` + 独立任务分发应答，闭锁立即失败） | 一致 | `crates/shadow-mcp/src/transport.rs:86-101`；`crates/shadow-mcp/CLAUDE.md:8-14` |
| PRD §6.2:289；226 意图/边界 | sampling 与 elicitation 明确排除、另立后续合约 | 未实现，且 client `initialize` 不广告 sampling/elicitation；mock 以 `sampling/createMessage` 探 `-32601` | 设计已排除（另立） | `specs/shadow-226-mcp-client-capabilities.spec.md:86,94`；`doc/prd.md:289`；`crates/shadow-mcp/src/transport.rs:1596`；`crates/shadow-mcp/src/bin/mock_server.rs:221,328` |
| 226 已定决策（2026-10-01 修订） | prompts 顺取**移出** 186 共享 deadline、独立预算，「绝不停摆该 server 的工具接线」 | `enumerate_prompts` 仍在 `handshake_all` 的 `Ok(Ok(wired))` 臂内被 await，`join_all` 要等全部 future（含 prompts 列举）返回；广告 prompts 但 `prompts/list` 挂起的 server 可让**全部** server 的工具注册延迟至多 1×`connect_timeout` | 偏离/部分实现 | `crates/shadow-mcp/src/wiring.rs:385-387,462`；落地在其后：`crates/shadow-cli/src/run.rs:1363,1376` |
| 226「清洗纪律」+ 033「恰一对数据边界」 | MCP 输出经 033 清洗后，编排器数据边界咽喉点幂等包裹、不豁免 | 不可信 MCP 输出含 findings 时 `tool.rs:176` 在 canonical 前缀之上再叠一行归因前缀 → `is_data_block_wrapped` 只认单前缀形态 → `orchestrator.rs:668` 二次包裹成 4 行 `<external-data>` | 偏离 | `crates/shadow-mcp/src/tool.rs:176`；`crates/shadow-sanitize/src/lib.rs:79-86`；`crates/shadow-core/src/tools/orchestrator.rs:668` |

### 明确 deferred / excluded（非差距）

| 设计出处 | 设计面 | 性质 |
| --- | --- | --- |
| 226 已定决策（2026-09-30 实证修订）：56 | GET 事件流面推迟，反向请求经 POST 响应体帧到达 | 明确 deferred（真流式 HTTP 客户端原语到位再落） |
| 226 排除范围:95 | `notifications/roots/list_changed` 发送与 resources 变更订阅（`notifications/resources/updated`） | 明确 excluded |
| 226 排除范围:96 | server prompts 会话内热刷新（list_changed 后重取） | 明确 excluded（与 012/186 会话内固定同形） |
| 226 排除范围:97 | MCP resources LRU 缓存（CC fetchResourcesForClient 形态） | 明确 excluded（v1 每次调用现取） |
| 226 边界 | 不新增 wire 事件词汇（会话 JSONL schema 不 bump） | 约束，非差距 |
