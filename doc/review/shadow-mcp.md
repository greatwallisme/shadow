# 审核报告：shadow-mcp

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-23 |
| 审核方式 | 静态审查（逐文件读码 + 逐符号全仓调用点计数 + spec 场景名逐条对照）+ 实跑验证（`cargo test -p shadow-mcp`、`cargo clippy -p shadow-mcp --all-targets`） |
| crate 规模 | 2764 LOC 生产码（`transport.rs` 1134 + `wiring.rs` 534 + `client.rs` 248 + `catalog.rs` 245 + `tool.rs` 229 + `protocol.rs` 105 + `error.rs` 67 + `lib.rs` 32 + `bin/mock_server.rs` 170）+ 测试 3492 LOC（`tests/transports.rs` 1712 + `tests/wiring.rs` 1282 + `src/tests.rs` 498） |
| 依赖位置 | 依赖 `shadow-core`（Tool/schema/审批门/types）、`shadow-protocol`（HTTP 单源、`EventKind`）、`shadow-execpolicy`（`Decision`）、`shadow-sanitize`（清洗单源）；被 `shadow-cli`（三入口接线 + `mcp` 子命令）、`shadow-tui`（面板快照）消费 |
| 合约 | `shadow-012`（6 场景）、`078`（11）、`083`（6）、`087`（10）、`089`（15）、`161`（13）、`183`（18）、`186`（35） |
| 需求追溯 | REQ-SHADOW-013（status: **proposed**）；PRD §6.2 / §6.7.1 / §12.7 |
| 审核范围 | 本 crate 全部源码与测试、crate `CLAUDE.md`、上述 8 份 spec、生产调用点（`cli/src/run.rs` 的 `resolve_mcp_servers`/`wire_mcp_into_registry`/`land_mcp_wiring`/`start_mcp_background_wiring`、`cli/src/serve.rs`/`rpc.rs`/`interactive.rs`/`mcp_cmd.rs`）、编排器咽喉点（`core/tools/orchestrator.rs:537,578`）、`shadow-config` 的 `[mcp.servers]` 解析面与家目录单源 |

## 结论

**核心面是真接线、真生效的**：三传输（stdio / streamable HTTP / SSE）在 `McpClient` 上完整；握手含强制的 `notifications/initialized`（078）；stdio 子进程 `kill_on_drop` + Drop 收尸；HTTP 帧解析走 `shadow-protocol::http` 单源且按 id + `method` 分类（087/089）；SSE 断流重连预算是单请求有界且 POST 不重投（083）；`register_mcp_tools` 经 077 单源守卫，与内建工具同 schema、同审批门；MCP 接线在 CLI 三入口的单一装配点，失败单机降级；目录缓存（186 修订）的 T0 保留位在 interactive 生产路径上真实调用。测试 75 条全绿，clippy 零警告。

但仍有若干**契约声明与实现不符**的实质问题，集中在三处：SSE/HTTP 帧分类的一处死分支使 spec 089 明确要保留的错误族失效（MC-1）；目录缓存「同声明的服务器自身升级」这一 stale 情形没有任何握手后核对，会话内工具表整会话停留在陈旧清单（MC-2）；以及 `handshake_all` 的「排队共用连接预算」不是单一 deadline，最坏 2× 预算（MC-3）。另有两条「机制存在但生产无消费者」的接线缺口（MC-4 的会话 error 事件、MC-5 的 trusted 分级在模型边界上被编排器无条件覆盖）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| MC-1 | **P2** | 单 JSON 响应体的 `malformed response` 分支不可达（死代码 + 潜在 panic），spec 089 「单 JSON 体保留该错误族」落空 | `transport.rs:296-322` |
| MC-2 | **P2** | 目录命中时本次 `tools/list` 结果被丢弃，服务器自身升级（同声明不同工具）无核对，会话内工具表与报告恒陈旧 | `wiring.rs:386-410`，`catalog.rs:56-66` |
| MC-3 | **P2** | 「排队与握手共用 `connect_timeout` 总预算」未实现为单一 deadline，两段独立 timeout → 尾部 server 最坏 2× 预算 | `wiring.rs:282-300,347` |
| MC-4 | **P2** | `McpError::event_kind()` 零生产消费者，「传输错误进入会话事件流」只在单测里成立 | `error.rs:57-66`，`src/tests.rs:46` |
| MC-5 | **P2** | `trusted=true` 并不「直通」：`McpTool` 恒 `external_output: true`，编排器无条件包裹 → 分级在模型边界失效 | `tool.rs:93,172-174`；`orchestrator.rs:537,578` |
| MC-6 | P3 | SSE 绝对 endpoint 可把 https 会话的 POST 降级到 `http://`（「永不降级」纪律只覆盖配置重写与相对解析） | `transport.rs:563-583` |
| MC-7 | P3 | `McpTool::connect_reserved` 全库零调用（死公开 API），其文档描述的 landing 机制与实际路径不符 | `tool.rs:71,110-115` |
| MC-8 | P3 | `~/.shadow` 家目录解析第三份实现，与 config 已有单源并存（应下沉 shadow-protocol） | `catalog.rs:43-53` |
| MC-9 | P3 | 指纹用 `DefaultHasher`（算法不保证跨 Rust 版本稳定），且不覆盖服务器自身升级——MC-2 的前提 | `catalog.rs:27,63-72` |
| MC-10 | P3 | 声明变更后旧指纹条目永不回收（孤儿累积）；`load_by_name` 同名多条目时按文件名字典序取首条 | `catalog.rs:102-118,155-170` |
| MC-11 | P3 | `post_json` 硬编码 30s 超时独立于配置；`spawn_blocking` 不可取消，外层超时后线程仍跑满 30s | `transport.rs:1039-1054` |
| MC-12 | P3 | `webpki-roots` 依赖未使用；`sanitize_for_context` / `load_by_name` / `DATA_BOUNDARY` 的 crate 外生产消费者为 0（仅测试） | `Cargo.toml:26`，`lib.rs:23-24`，`tool.rs:20` |
| MC-13 | P3 | `initialize` 把 notify 错误经 `to_string()` 重包为 `Transport`（089 禁止的模式）；该不变量只在 SSE 面有守卫 | `client.rs:152-166` |
| MC-14 | P3 | SSE 方言判定（`sse://` / `sse+tls://`）在报告标签与 dial 各写一份，无单源常量 | `wiring.rs:87-96,200-202` |
| MC-15 | P3 | `CLAUDE.md` 验证命令只跑 `--test transports`（75 条里的 36 条），漏掉 wiring 与全部结构守卫；lifecycle 只点名 012 | `crates/shadow-mcp/CLAUDE.md` |

## 详细发现

### MC-1（P2）单 JSON 响应体的 `malformed response` 分支不可达

`HttpTransport::request_once` 的形态判定（`transport.rs:296-322`）：

```rust
let trimmed = text.trim();
let frames: Vec<String> = response_frames(trimmed);
let single_json_frame = frames.len() == 1
    && frames[0] == trimmed
    && serde_json::from_str::<RpcResponse>(trimmed).is_ok();
for frame in frames {
    if frame.is_empty() { continue; }
    let Ok(response) = serde_json::from_str::<RpcResponse>(&frame) else {
        if single_json_frame {
            return Err(McpError::Transport {
                message: format!("malformed response: {}",
                    serde_json::from_str::<RpcResponse>(trimmed)
                        .expect_err("re-checked above to not parse")),
            });
        }
        continue;
    };
```

`response_frames`（`transport.rs:809-830`）在非 SSE 分支返回 `vec![body.to_owned()]`，而传入的 `body` 就是 `trimmed`，故非 SSE 时 `frames[0] == trimmed` **恒成立**。于是 `single_json_frame == true` ⟺「非 SSE 且 `trimmed` 能解析为 `RpcResponse`」。而这正是进入 `else` 分支的前置条件被否定的情形——`frames[0] == frame == trimmed` 且已被断言可解析，`from_str::<RpcResponse>(&frame)` 不可能失败。**该 `if single_json_frame { return Err(malformed response) }` 臂永不执行**，内层 `expect_err("re-checked above to not parse")` 一旦被执行就是 panic（当前不可达，但构成重排后即爆的隐雷）。

**可观测后果**：一个 200 状态 + 非 JSON body（HTML 错误页、或 `jsonrpc` 字段缺失/类型不符的对象）现在落入 `no matching response for id {id}`（`transport.rs:350`），而不是 089 决策明文保留的 `malformed response` 族。二者同属 `McpError::Transport` 变体，故 `kind()` 不变——正是这一点让现有断言漏过：`tests/transports.rs:1146-1282` 只断言 SSE 体**不**出现 `malformed response`，没有任何用例断言单 JSON 体**仍**出现它。

**与合约的冲突**：089 的已定决策「**单 JSON 体分支保留 `malformed response` 错误族**（单帧体的解析失败无处可跳，087 前语义）」，以及 Rule `sse-body-mode` 场景「单 JSON 体路径零回归 … 既有单帧解析行为原样保持（错误分类不变）」。该场景的过滤名 `test_call_tool_is_error_surfaces` 走的是**合法** JSON 信封（`isError:true`），测不到解析失败路径，属场景覆盖错位。

**建议**：`single_json_frame` 的判据不应包含 `is_ok()`——改为「非 SSE 形态」（即 `frames.len()==1 && frames[0]==trimmed`，与可解析性正交），使解析失败的单帧体真正进入 `malformed response` 臂；并把 `expect_err` 换成携带 `serde_json` 错误的直接构造（去掉「重解析一次」的脆性）。

### MC-2（P2）目录命中时本次 `tools/list` 被丢弃，无握手后核对

`register_wired`（`wiring.rs:365-410`）：

```rust
let (client, tools) = match outcome.result { Ok(pair) => pair, Err(warning) => {...} };
crate::catalog::store(server, &tools);       // 只有磁盘目录被本次结果刷新
if let Some((_, reserved_handles)) = reserved.iter().find(|(name, _)| *name == server.name) {
    reports.push(McpServerReport { ..., tools: reserved_handles.iter().map(|h| (&h.info).into()).collect() });
    continue;                                 // 本次 tools 从未进注册表
}
```

目录命中（reserved）时，`register_wired` **不注册**本次 `tools/list` 的结果，`ReservedHandle::connect`（`wiring.rs:478-492`）用**目录里的** `McpToolInfo`（`self.info`）构造连接态 `McpTool`。因此当目录陈旧——声明不变、服务器自身升级换了工具集（改名 / 新增 / 删除工具）——时：

- 会话工具表（wire schema + 系统提示词）与 `/mcp` 面板整会话停留在**陈旧**的名字与描述；
- 服务器真正新增的工具整会话不可见（模型看不到、无法调用）；
- 服务器已删除的工具仍在表里，调用时才由服务器报错。

而 `catalog.rs:56-61` 的文档声称「the server's own upgrade (same declaration, different tools) is **detected by the post-handshake verification**」——全仓不存在任何这样的核对：`register_wired` 里 `tools` 只在 `catalog::store` 出现一次，reserved 分支直接 `continue`，交互式的 wiring 臂（`interactive.rs:3256-3281`）只在「有非 reserved 新注册」时重建提示词，全命中时**刻意**跳过重建。即：陈旧恰好是「全命中」形态，永远走不到任何校正路径。

现有测试全部绕开该情形：`test_catalog_hit_full_table_at_t0_and_silent_landing`（`interactive.rs:8547`）用**同一份** mock 播种与落地，工具集必然一致；`test_handshake_failure_keeps_catalog_tools_in_table`、`test_catalog_all_hit_landing_skips_rebuild`（`interactive.rs:8660/8730`）都用死端点，握手失败。spec 186 亦无对应场景（只有「指纹失配降级为迟到注册」与「空工具表收敛」两端）。

**说明**：`catalog::store` 确实刷新了磁盘条目，所以「下一次会话」会读回新工具集——问题限于**当前会话**的工具表一直错。合约把目录定义为「派生缓存，陈旧降级为 revision 前行为」，但此处的行为既不等于 revision 前（那时工具会在握手后迟到注册进来），也不等于正确。

**建议**：reserved 落地时对比本次 `tools` 与 reserved 清单（名字集合即可），不一致则按迟到注册路径重注册并用 `toolset_changed_rebuild` 重建（此时前缀**应当**变化——用户可见地纠正，而非静默保留错表）；或最小改动是让 `register_wired` 在收到 reserved 且 `tools` 与 handles 不一致时**放弃** reserved 分支、回归迟到注册。两者都需一条新场景（「目录命中但服务器工具集已变」）。

### MC-3（P2）`handshake_all` 的排队预算不是单一 deadline

`wiring.rs:280-330` 的文档说「The queue wait **shares** the server's `connect_timeout` budget (contract 186 revision) … its total time-to-verdict is bounded」，186 决策更具体：「Semaphore 许可等待**与握手共用 `connect_timeout` 总预算（从排队开始计时）**——… 尾部 server 最坏**在 `connect_timeout` 内**得到确定结果」。实现是两段独立 timeout：

```rust
let wait = tokio::time::timeout(server.connect_timeout, permit.acquire_owned()).await;   // 预算 1
...
handshake_one(server).await                                                              // 内部：
    tokio::time::timeout(server.connect_timeout, handshake(&config)).await               // 预算 2
```

排队等待与握手各拿一份完整预算，**没有从排队入队时刻起算的共享 deadline**。可达的 2× 情形：许可在 ~0.9× 预算时到达，握手再耗 ~0.9× 预算（许可超时只在等待本身耗尽预算时触发，故等待期内的任意小于预算的等待都合法）→ 尾部 server 结论出现在 ~1.8×预算处，而非决策声称的「在 `connect_timeout` 内」。守卫测试 `test_handshake_queue_wait_bounded_by_connect_budget`（`tests/wiring.rs:1226`）用预算 500ms 却断言 `elapsed < 4s`，2× 与 1× 都在界内，**无法察觉该偏差**——它钉住的是「有界」，不是「共用同一预算」。

**建议**：把 `permit.acquire_owned()` 与 `handshake_one` 一起放进**一个** `tokio::time::timeout(server.connect_timeout, ..)`（或用 `tokio::time::Instant` 算出剩余预算传给内层），并让测试断言上界贴近 1×（如 `elapsed < connect_timeout * 3 / 2`）。

### MC-4（P2）MCP 传输错误未进入会话事件流

`McpError::event_kind()`（`error.rs:57-66`）的文档写「Maps the error to a session `error` event kind (contract 012 事件流)」，并构造 `EventKind::Error { kind: "mcp_transport" | "mcp_protocol" | "mcp_handshake", .. }`。全仓调用点只有一个：`src/tests.rs:46`（`test_mcp_connect_failure` 自造事件再断言事件类型——自证闭环）。生产没有任何生产者发这种事件：

- 接线期失败 → `McpWiringWarning { kind: &'static str }`（`wiring.rs:110-116`），经 `land_mcp_wiring` 打到 stderr 或 timeline notice（`run.rs:1335-1345`），**不**走 `event_kind()`；
- 工具调用期失败 → `ToolError::Execution`（`tool.rs:166-171`），与 MCP 错误分类脱钩。

对照姊妹面 `shadow-lsp`：`error_kind` 有真实生产映射消费（`shadow-lsp/src/error.rs:107-110`）。故 012 的两处声明——已定决策「传输层错误（断连/`timeout`）进入会话事件流」、场景「server 连接失败 … 错误进入会话事件流」——在库内成立、在生产不成立，与 shadow-sanitize 审核 SN-2 同型（协议/TUI/测试都有，就是没人发）。

**建议**：二选一——(1) 让 wiring 失败与工具调用失败各发一条 `EventKind::Error`（`event_kind()` 现成，server/kind 都有），warning 的 `kind` 字符串改由 `McpErrorKind` 单源派生；(2) 承认实际机制（stderr / timeline notice）并在 spec 012、`error.rs` 文档里改述，删掉或明确标注 `event_kind()` 的定位。倾向 (1)，因为「会话内可审计」是 MCP 这类外部扩展最需要的观测面。

### MC-5（P2）`trusted` 分级在模型边界上不生效

`McpTool::with_slot` 恒设 `external_output: true`（`tool.rs:93`），而编排器对**所有** `external_output` 工具**无条件**过清洗咽喉点（`orchestrator.rs:537` 的 Ok 臂、`:578` 的 Err 臂），与 MCP 的 `trusted` 无关。于是：

| `trusted` | `McpTool::run`（`tool.rs:172-196`） | 编排器咽喉点 | 模型实际看到 |
| --- | --- | --- | --- |
| `false` | 清洗 + `[suspicious content from mcp:NAME]` 前缀 | 幂等守卫原样返回 | 归因前缀 + `<external-data>` 包裹 |
| `true` | 原样返回 | `sanitize_for_model_context` 包裹 | `<external-data>` 包裹（无归因前缀） |

即 `trusted=true` **并不**让输出「直通」模型上下文，只省掉了 MCP 本地的一次清洗与归因前缀；模型侧仍收到 `<external-data>` 边界包裹（因而仍被指示按数据处理）。这与三处声明冲突：

- spec 161 已定决策：「`trusted=true` 时工具输出直通；`false`（默认）时输出经 shadow-sanitize 边界清洗」；
- `McpServerReport.trusted` 的文档（`wiring.rs:53`）：「Whether tool output passes through unsanitized」；
- `/mcp` 面板向用户渲染 `trusted` / `untrusted`（spec 183），暗示一档安全差异。

实际差异只有一个归因前缀（外加 untrusted 路径多一次 `strip_invisible` 统计），与用户/文档理解的一档不符。这与 shadow-sanitize 审核 SN-1/SN-3 是同一条链上的问题（`McpTrust` 是 shadow-sanitize 的死枚举，信任分级的真实语义只剩 `McpTool.trusted` 这一个 bool，而它也只影响前缀）。

**建议**：要么让 `trusted` 名实相符——`trusted` 工具在边界上真正豁免（需把「是否为可豁免的 trusted MCP 工具」做成编排器可见的明确契约，而不是靠 `external_output` 一刀切）；要么把文档与面板措辞改到真实语义（「trusted：跳过 MCP 归因前缀」），并统一到 `McpError`/`McpToolInfo` 的单源描述。无论哪条，都应与 shadow-sanitize 侧同步决策。

### MC-6（P3）SSE 绝对 endpoint 可把 https 会话的 POST 降级到明文

`connect_unbounded`（`transport.rs:563-583`）解析 endpoint 事件：

```rust
let absolute = shadow_protocol::http::is_https_url(&endpoint_path).is_ok();
let message_url = if absolute { endpoint_path } else { format!("{scheme}://{authority}{endpoint}") };
```

相对 endpoint 跟随 base scheme（https 会话 → https，注释也这么说），但**绝对** endpoint 原样采用自身的 scheme。于是一个 https SSE 会话的服务器（或控制了该服务器输出的攻击者）可以回 `data: http://evil/message`，客户端就把该请求**明文** POST 出去——包括 `initialize` 与 `tools/call` 的完整参数。同 crate 的 `sse+tls://` 配置重写与 081 第五轮修订都强调「never downgraded」，但那条纪律只覆盖配置重写与相对解析；绝对 endpoint 这条路径无测试（`test_sse_message_url_keeps_ipv6_brackets` 只覆盖相对路径）。

**建议**：https 会话遇到绝对 `http://` endpoint 应拒绝（`McpError::Transport` 报明文降级），或至少降级为 warning 并保持 https；补一条负例场景。

### MC-7（P3）`McpTool::connect_reserved` 是死公开 API

`tool.rs:71` 的 `reserved` 文档说「the handshake swaps the slot through [`McpTool::connect_reserved`]」，`tool.rs:110-115` 也确实定义了 `pub fn connect_reserved(&mut self, ..)`（内含 `debug_assert!`）。但 `connect_reserved` 需要 `&mut McpTool`，而注册表里工具是 `Arc<dyn Tool>`（不可变），实际 landing 走的是另一条路：`ReservedHandle::connect`（`wiring.rs:478-492`）**新建**一个 `McpTool::new(..)` 并 `registry.register(..)` 覆盖同名条目。全仓 `connect_reserved` 只有定义与文档各一处，**零调用**。`ClientSlot` 因而只用到 `Connected`/`Reserved` 两个构造态，`connect_reserved` 与 `debug_assert!` 是纯负担，且其文档把读者引向一个不存在的机制。

**建议**：删除 `connect_reserved`（及需要时的 `debug_assert!`），把 `reserved` 的文档改述为实际机制（`ReservedHandle::connect` 以同名字节覆盖）。

### MC-8（P3）`~/.shadow` 家目录解析第三份实现

`catalog.rs:33-53` 自实现 `catalog_dir()` + `home_dir()`（unix `HOME` / windows `USERPROFILE`，含空值过滤）。`shadow-config` 已有同语义的公开单源：`platform_global_config_path()`（`shadow-config/src/lib.rs:1116-1145`）与 `file_history_dir()`（`:1157-1180`），且文档化了同一「空 HOME 视为未设置，否则仓库内 `.shadow/` 会被当成可信全局层」纪律。因 161 明令 config←mcp 反向依赖禁止，`shadow-mcp` 不能消费 config 的函数——但这恰说明该解析应**下沉**到最底层共享真源 `shadow-protocol`（其 `http` 模块已是 081/086 的单源先例），而不是在 crate 内再造第三份。当前三份实现行为一致（空值过滤都做了），漂移风险大于当下危害。

**建议**：在 `shadow-protocol` 增 `shadow_home()`/`mcp_catalog_dir()` 之类的单源，config 与 mcp 共同消费；至少加一条「不得本地重定义家目录解析」的结构守卫（对齐 086/087 守卫写法）。

### MC-9（P3）指纹用 `DefaultHasher`，且不覆盖服务器自身升级

`catalog.rs:63-72` 用 `std::collections::hash_map::DefaultHasher` 做声明指纹。两处问题：

1. `DefaultHasher` 的算法 std 文档明示「not specified, and … should not be relied upon over releases」——工具链升级会让全部指纹失配，目录整体失效降级（降级本身无害，但注释只提「A config edit invalidates the entry automatically」）。
2. 指纹只覆盖声明字段（name/argv/env/url/trusted），**不含**服务器二进制/版本，故服务器自身升级不改指纹——这既是 MC-2 的前提，也让 `load` 的指纹校验无法发现最需要发现的陈旧。`catalog.rs:60-61` 声称有「post-handshake verification」兜底，而它不存在（见 MC-2）。

**建议**：改用稳定哈希（如 `sha2`/显式 `SipHasher13` 固定键，或直接对规范化声明字符串做 SHA-256 前 16 位），并在注释里承认「跨工具链稳定」；同时（配合 MC-2）把「工具集一致性」交给握手后核对，而不是指望指纹。

### MC-10（P3）目录孤儿条目与同名多条目取首条

- `store`（`catalog.rs:120-153`）只写/删**当前**指纹的条目；声明一旦变更（新指纹），旧指纹条目文件永不回收，`~/.shadow/mcp-catalog/` 单调增长。`remove`（`:155-170`）能按名收齐，但没有任何自动路径调用它。
- `load_by_name`（`:102-118`）与 `list`（`:173-186`）按 server 名扫描目录；`load_by_name` 用 `find` 取**字典序首个**同名条目，`list` 用 `dedup_by` 保留排序后的首条。同名新旧条目并存（HUMAN 编辑过声明、也 `mcp add` 过同名）时，返回哪条取决于文件名（哈希）的字典序，不确定。

**建议**：`store` 成功后顺带清理同一 server 名下的异指纹条目（或在校验阶段检测并提示）；`load_by_name` 若有生产用途应改为确定性选择（如按文件 mtime）。顺带：`load_by_name` 目前只有测试消费者（见 MC-12）。

### MC-11（P3）`post_json` 的 30s 超时独立于配置，且阻塞线程不可取消

`post_json`（`transport.rs:1039-1054`）把 `shadow_protocol::http::request` 塞进 `spawn_blocking`，并硬编码 `Duration::from_secs(30)`。上层 `McpClient::request`（`client.rs:215-228`）又用 `config.timeout`（装配面取 `connect_timeout_secs`，默认 10s）包一层 `tokio::time::timeout`。后果：配置里 `connect_timeout_secs` 设 >30 时 HTTP 请求仍被 30s 打断（配置键无法真正延长上限）；反之配置更短时，外层超时返回后 `spawn_blocking` 里的阻塞线程**不被取消**，继续占用到 30s，重复超时会累积阻塞线程。SSE 的 POST 走同一函数，同样受限。

**建议**：把超时作为参数（取 `connect_timeout`），或在文档里明确「HTTP 单请求上限固定 30s，配置只影响外层等待」。

### MC-12（P3）未使用依赖与「仅测试」公开面

- `Cargo.toml:26` 声明 `webpki-roots`，全 crate 无引用（TLS 信任面已下沉 `shadow_protocol::http::tls_client_config`，081 第五轮修订）。
- `lib.rs:23` 再导出 `shadow_sanitize::EXTERNAL_DATA_BOUNDARY as DATA_BOUNDARY`、`lib.rs:24` 再导出 `sanitize_for_context`（`tool.rs:20` 的包装）、`catalog.rs:102` 的 `load_by_name`：crate 外出现次数均为 0（仅 crate 内测试用；`McpTool::run` 直接调 `shadow_sanitize::sanitize_for_model_context`，绕过 `sanitize_for_context`）。spec 161 把 `sanitize_for_context` 写作「库内单源」，但真正的生产路径并未经过它——命名与实际消费者脱节。

**建议**：删 `webpki-roots`；对只供测试的再导出，或删（测试直接引 `shadow_sanitize`），或让生产路径真正消费（`McpTool::run` 改调 `sanitize_for_context`），避免出现「有名字没消费者」的第二套入口。

### MC-13（P3）`initialize` 的 notify 错误重包，且该守卫不覆盖 client.rs

`client.rs:152-166`：

```rust
self.transport.notify(&self.server, &notification).await
    .map_err(|error| McpError::Transport {
        server: self.server.clone(),
        message: format!("sending `{NOTIFICATION_INITIALIZED}` failed: {}",
            error.to_string().replace(&format!("`{}`: ", self.server), "")),
    })?;
```

这正是 089 明令封死的模式（「`error.to_string()` 塞回 `McpError::Transport` 的重包模式」），随后还有一次基于字符串的 server 前缀剥离。今日无害——notify 在三个传输上都只可能产出 `Transport` 类错误（stdio 写失败 / `post_json` 失败）——所以分类未被实际丢失；但 089 的结构守卫 `test_sse_error_pipe_no_rewrap`（`src/tests.rs:371-395`）只切 `impl SseTransport` 区段扫描，管不到 client.rs，于是「结构化错误保留分类」这条不变量只在 SSE 面有守卫。`error.to_string().replace(..)` 的文本手术也脆弱（依赖错误文本恰好含 `` `name`: ``）。

**建议**：这里直接透传 `error`（或派生 `Clone` 后改 server 字段，与 `fill_server` 同法），不要经 `to_string()`；若保留文本手术，至少把守卫扩到 `client.rs` 的 `initialize`。

### MC-14（P3）SSE 方言判定无单源

`wiring.rs:87-96` 的 `McpServerReport::transport_label` 与 `wiring.rs:200-202` 的 `to_server_config` 各写一份 `url.starts_with("sse://") || url.starts_with("sse+tls://")`。前者决定 `/mcp` 面板与 rpc 报告里的 transport 标签，后者决定真实 dial 的传输种类；`transport_label` 的文档称「the same … split the dial itself uses, so the label can never disagree with the wire」——但**没有**共享常量或函数，两处漂移即标签与真实连接不一致（新增第 4 种方言时最容易漏改一处）。

**建议**：抽 `fn is_sse_dialect(url: &str) -> bool` 单源，两处共用。

### MC-15（P3）`CLAUDE.md` 验证命令覆盖不全

```bash
cargo test -p shadow-mcp --test transports      # 只跑 36/75
cargo clippy -p shadow-mcp --all-targets
agent-spec lifecycle --code crates/shadow-mcp specs/shadow-012-mcp-client.spec.md
```

`--test transports` 漏掉 `tests/wiring.rs`（25 条，覆盖 161/183/186 全部接线与目录缓存场景）与 `src/tests.rs` 内联单测（14 条，含全部结构守卫 `test_frame_classification_single_source` / `test_sse_error_pipe_no_rewrap` / `test_transport_url_parsing_single_source` / `test_sse_reconnect_budget_single_source` / `test_http_consts_single_source` 与 `test_response_frames_body_mode_family`）。即照文档跑，spec 089 的帧分类守卫一条都不会执行。另外 lifecycle 只点名 012，crate 实际承担 078/083/087/089/161/183/186。CLAUDE.md 的信任描述「`trusted` 输出仍过边界隔离（`McpTrust`）」里的 `McpTrust` 是 shadow-sanitize 的死枚举（见 shadow-sanitize 审核 SN-1），且与 MC-5 的真实语义不符。

**建议**：改为 `cargo test -p shadow-mcp`（75 条全跑），lifecycle 列出本 crate 的全部 spec。

## 通过的检查项

- **红线**：无 SQLite / 向量检索 / Responses API / 本地模型；生产码无 `unwrap()` / `todo!()` / `unimplemented!()` / `expect()`（`expect`/`unwrap` 仅在 `src/tests.rs` 与 `tests/`）；`#[allow]`/`#[expect]` 零；`unsafe` 仅出现在 `tests/wiring.rs:1004,1015` 的 `HOME` 交换（有静态锁串行化 + SAFETY 注释，与 sanitize/ssh 测试同款纪律）。TLS 信任面单源走 `shadow_protocol::http::tls_client_config`，`#[cfg(not(test))]` 与测试注入分离干净（`transport.rs:1109-1130`）。
- **实跑**：`cargo test -p shadow-mcp` = 14（lib 内联）+ 36（transports）+ 25（wiring）= **75 passed / 0 failed**；`cargo clippy -p shadow-mcp --all-targets` 零警告零错误。
- **spec 场景名**：8 份 spec 的全部 `过滤:`/`测试:` 名（含跨 crate 的 `test_rpc_mcp_servers_increment`、`test_pty_mcp_panel_opens_navigates_and_closes`、`test_mcp_env_credentials_redacted_in_display` 等）在工作区**逐条命中**，无悬空。
- **078 生命周期五缺陷**：`notifications/initialized` 握手（`client.rs:146-166`）、`kill_on_drop(true)` + `Drop` 收尸（`transport.rs:103,244-251`）、chunked/状态码/上限的 `post_json`（经 `shadow_protocol::http` 单源）、两条无界读路径封顶（`read_line_limited` / head 上限）、SSE 断流重连——全部在位且有对应测试。
- **083/087/089 修复链**：单请求重连预算 1（签名携带 `budget`，有 `test_sse_reconnect_budget_single_source` 结构守卫）、POST 已发出不重投（`test_sse_no_duplicate_post_after_reconnect` 计数断言 POST=3）、重连全程单窗口有界（`test_sse_reconnect_hang_bounded`）、id + `method` 双条件跳过（三传输统一）、SSE 错误码保真（`fill_server` 只改 server 名，`test_sse_error_pipe_no_rewrap` 守卫）、authority verbatim（Host 头与 `message_url` 的 IPv6/端口用例）。
- **单源纪律**：HTTP 解析/常量（`MAX_HEAD_BYTES`/`MAX_BODY_BYTES`）与 URL 解析（`parse_url`）全部消费 `shadow-protocol`，并有 086/087 两条「不得本地重定义」守卫；清洗走 `shadow_sanitize::sanitize_for_model_context`（`tool.rs:20` 的包装)；归因前缀复用 `SUSPICIOUS_CONTENT_PREFIX` 词干常量，与 shadow-sanitize 的包裹识别守卫拼写同源。
- **077 注册守卫**：`register_mcp_tools` 只走 `register_extension`，冲突返回跳过的名字（`test_collision_does_not_overwrite_builtin` 断言内建 `read` 不被替换、guard 报回 `read`）；`register_from_catalog` 的 `is_none()` 判定与 `register_extension` 的 `Option<String>` 语义一致（读过 `shadow-core/src/tools/mod.rs:872-889` 核对）。
- **审批管线**：`McpTool::run` 在任何服务器请求之前评估 `PermissionGate`，`Deny`/`Ask` 都以 `ToolError::PermissionRequired` 阻断（`tool.rs:133-146`），有 `test_mcp_tool_uses_permission_pipeline`（AskGate）与 `test_mcp_tool_call_permission_gated`（Deny）覆盖——不绕过审批这条 012 硬边界成立。
- **失败降级**：单 server 连不上/超时/握手失败只产一条 `McpWiringWarning` 并跳过，其余照常（`test_mcp_single_server_failure_degrades`、`test_mcp_connect_timeout_classified`、`test_concurrent_wiring_degrades_failed_server_only`）；未配置零开销（`declared_mcp_servers` 返回 `None`）。
- **186 并发面**：`Semaphore(MCP_CONNECT_CONCURRENCY=4)` + `join_all`，注册严格按声明序（`test_wire_mcp_servers_concurrent_declaration_order` 用 `--startup-delay` 让 s2 最后完成仍保序）、并发上限实测（`test_mcp_connect_semaphore_caps_concurrency` 断言 `PEAK <= 4` 且 `> 1`）、结构守卫（`test_guard_mcp_wiring_concurrency_limited`）——并发化本身干净。
- **T0 目录保留位**：`start_mcp_background_wiring`（`run.rs:1428-1435`）在生产路径上真实读目录并 `register_from_catalog`；保留位工具的 `run` 在未落地时报「server X is not reachable yet (handshake pending or failed)」而非 panic（`test_reserved_tool_reports_unreachable_before_landing`）。
- **测试质量**：`src/tests.rs` 的结构守卫（086 常量单源、087 URL 单源、089 首行嗅探封死 + method skip + 错误不重包、083 预算签名）切分 needle 真实、断言具体；SSE/HTTP/TLS 集成测试用真 `TcpListener` 回放真实字节（含 chunked 非 UTF-8 边界切分、`[::1]` IPv6、自签证书 TLS 往返），非 mock-only。

## 建议优先级

1. **MC-1**：先修——它是唯一「注释与决策都说保留了、实际分支不可达」的确定性缺陷，改法小（去掉判据里的 `is_ok()`），并要求一条「非 JSON 单帧体 → `malformed response`」的断言补齐 089 场景覆盖。
2. **MC-2 + MC-9**：一起决定。目录缓存的陈旧面是当前最实质的正确性风险（整会话错工具表），需要么补握手后核对，要么在文档里把「detected by post-handshake verification」删掉并接受陈旧语义。指纹稳定性（MC-9）是同一决策的一半。
3. **MC-3**：合并成一个 deadline；顺带把守卫测试的上界收紧到能区分 1× 与 2×。
4. **MC-4 + MC-5**：两条都是「机制在、语义不在」的接线缺口，且**需要与 shadow-sanitize 的信任分级决策一起做**（MC-5 的修法取决于 `McpTrust` 的去向）。MC-4 若选「补生产者」，正好给 MCP 一个可审计的失败面。
5. **MC-6**：安全向的防御加深，成本低（拒绝 https 会话下的绝对明文 endpoint）。
6. MC-7 / MC-8 / MC-10 / MC-11 / MC-12 / MC-13 / MC-14 / MC-15：清尾，一次做完（死 API、家目录单源下沉、目录回收、超时可配置化、依赖与仅测试导出、错误透传、方言单源、CLAUDE.md 与 spec 清单）。
