# 审核报告：shadow-ssh（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码与测试 + 旧 finding 逐条复核 + 生产调用链核对；未跑 cargo） |
| crate 规模 | 1549 LOC（`src/lib.rs` 698 + `tests/ssh.rs` 851；另 `CLAUDE.md` 17） |
| 依赖位置 | 依赖 `shadow-audit`（文本脱敏单源）+ `shadow-protocol`（Event/EventKind）+ `russh 0.62.6`；**唯一反向依赖是 `shadow-core`**（`tooling/mod.rs` 的 `SshTool` / `dial_session` / `LiveSshSession`），CLI 经 `ssh_endpoint_from_config` + `with_ssh` 装配 |
| 参照合约 | 030（本体）+ 120（安全/资源类）121（生产接线）124（工具门/边界类）125（配置端点解析）127（cap 排空同族语义）128（SDK 接线/测试形状）；126 为本地进程面，不在本 crate 边界内 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未连真实 SSH 主机；未审 126/122 的本地进程面与非 ssh 工具 |

## 0. 结论摘要

120 的四个 R5 缺陷、124 的前置校验/全动作门/沙箱拒绝/会话复用、125 的配置三分类与路径锚定，本轮逐行复核后均**仍然成立且实现干净**；但 2026-09-20 报告指出的 **SS-1（P1，host-key 告警生产静默丢弃）一字未改**——`dial_session` 仍传 `SshConnectOptions::default()`，`ssh_warning_event` 全仓生产消费者仍为 0。另确认 `ssh_error_event` / `redact_passwords` 依旧零生产调用。本轮**新发现集中在 ssh 与本地收集家族（127/128 R9）的语义分叉**：本地 `collect_child_output` 已加 `POST_CAP_GRACE`（不朽生产者 cap 后 2s 中止）并保留有界部分输出，而 ssh `exec` 仍「截断后一路排空到 `EXEC_TIMEOUT`（2 分钟）且超时丢弃全部已收输出」，正是 128 R9 明文禁止的半完成形态在 ssh 面的残留。其余为超时权威、detached 写任务、config 类型一致性、示例配置缺失等 P3/P4。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| SS-1 | **P1** | host-key 告警在生产仍被静默丢弃（旧 finding 仍存在） | `tooling/mod.rs:2762`；`lib.rs:259-274` |
| SS-N1 | **P2** | ssh `exec` 无 post-cap 宽限：远端不朽生产者（`yes`）挂满 2 分钟 `EXEC_TIMEOUT`，与 127/128 家族语义分叉 | `lib.rs:425-456`、`lib.rs:592-602` |
| SS-N2 | **P2** | ssh `exec` 超时返回 `Timeout` 时丢弃已收集的有界部分输出（本地面保留部分输出+marker） | `lib.rs:454-455` |
| SS-6 | P3 | `write_file` 最坏耗时不由内层 `EXEC_TIMEOUT` 界定；内层=外层默认 120s 同值竞态（旧 finding 仍存在） | `lib.rs:550`；`orchestrator.rs:532-556` |
| SS-N3 | P3 | `write_file` 的 `tokio::spawn` 写任务无 abort-on-drop，外层超时 drop 后可越界存活 | `lib.rs:518-521,550` |
| SS-N4 | P3 | ssh 内层超时固定 120s，不读 `ctx.timeout`/`[tools] exec_timeout_secs`，无 per-call timeout 参数 | `lib.rs:163`；`tooling/mod.rs:2501-2515` |
| SS-N5 | P3 | `read_file`/`exec` 截断不可判别：返回 `Ok` 仅含可被文件内容伪造的 marker，`RemoteOutcome` 无 truncated 标志 | `lib.rs:461-474`、`lib.rs:612-619` |
| SS-N8 | P3 | 客户端无 keepalive / `nodelay=false`：长空闲缓存会话可能被服务端静默断、小写延迟受 Nagle 影响 | `lib.rs:253` |
| SS-3 | P3 | `option_env!("HOME")` 还原运行期 env + HOME/USERPROFILE 未串行化（旧 finding 仍存在） | `tests/ssh.rs:760-785` |
| SS-4 | P3 | `SSH_TRUNCATED_MARKER`/`SSH_OUTPUT_CAP_BYTES` 与 protocol 单源孪生漂移，家族守卫不扫 ssh（旧 finding 仍存在） | `lib.rs:169-171`；`event.rs:15,23` |
| SS-5 | P3 | `CLAUDE.md` 脱敏单源指针仍写 `shadow-protocol`（实现是 `shadow-audit`）（旧 finding 仍存在） | `CLAUDE.md:9`；`lib.rs:677` |
| SS-2 | P3 | `ssh_error_event` / `redact_passwords` 零生产调用（旧 finding 仍存在） | `lib.rs:641,677` |
| SS-N6 | P4 | `ssh.agent` 键类型不校验：非 bool 值静默 `unwrap_or(false)`，与 125 对 host/user/key_path 的严格类型面不一致 | `run.rs:2306` |
| SS-N7 | P4 | `[ssh]` 段未进 `shadow.toml.example`，用户无从发现配置面 | `shadow.toml.example` |
| SS-N9 | P4 | `SshTool` 注册为 `is_concurrency_safe=false`，与 russh 句柄可并发开通道的事实不符，白白串行化 | `tooling/mod.rs:2514`；`lib.rs:174-177` |
| SS-N10 | P4 | 测试 `target_from_env` 端口解析失败静默回落 22 | `tests/ssh.rs:22` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据 |
| --- | --- | --- | --- |
| SS-1 (P1) | host-key 告警生产静默丢弃 | **仍存在** | `tooling/mod.rs:2762` 仍 `SshConnectOptions::default()`（`warnings: None`）；`lib.rs:259` `drain_warnings` 在 `lib.rs:267` `let Some(sink)=sink else { return }` 早退；全仓 grep `ssh_warning_event` 生产调用点 0、`tracing` 在 `lib.rs` 0 命中 |
| SS-2 (P3) | `ssh_error_event` 死 API | **仍存在** | `lib.rs:641` 定义，全仓非 ssh-tests 调用点 0；生产走 `map_session_error`（`tooling/mod.rs:2784`）。同族 `redact_passwords`（`lib.rs:677`）生产调用点亦 0 |
| SS-3 (P3) | `option_env!("HOME")` 还原运行期 env | **仍存在** | `tests/ssh.rs:782` 仍 `option_env!("HOME")`；`:763-764`/`:781-783` 无 `serial_test`/互斥串行化 |
| SS-4 (P3) | 64 KiB 两套标记字面量 | **仍存在（且加重）** | `lib.rs:171` `SSH_TRUNCATED_MARKER="[truncated]"`、`lib.rs:169` `SSH_OUTPUT_CAP_BYTES` 私有；protocol 单源 `event.rs:15` `TRUNCATION_MARKER`、`event.rs:23` `CHILD_OUTPUT_CAP_BYTES`；家族守卫 `sandbox.rs:933-937` 的 faces 只含 core/sandbox/hooks，不扫 ssh |
| SS-5 (P3) | CLAUDE.md 脱敏单源指针指错 | **仍存在** | `CLAUDE.md:9` 「单源 `shadow-protocol`」；实现 `lib.rs:677` → `shadow_audit::sanitize_text` |
| SS-6 (P3) | `write_file` 超时语义 + `exit_status as i32` | **仍存在** | `lib.rs:550` 仍 `tokio::join!(drain, write_task)`；`def("ssh",…)` 在 `tooling/mod.rs:2501-2515` 无 `outer_timeout_arg`，故外层 `per_call_timeout`=`ctx.timeout`=默认 120s，与 `lib.rs:163` `EXEC_TIMEOUT=2min` 同值；`lib.rs:432,540` 仍 `exit_status as i32` |
| 附注 | `read_file` 超 cap 返回 `Ok` 不可判别 | **仍存在** | `lib.rs:461-474`；`RemoteOutcome`（`lib.rs:54-60`）无 truncated 字段 |
| 附注 | mock 时序 `data→eof→exit-status→close` | **保持正确** | `tests/ssh.rs:219-226`（时序文档）、`:300`（cat 读应答）、`:370-372`（cat 写应答）一致 |

**复核说明**：120/121/124/125 的核心决策在本轮逐行核对后全部落地且无回退——`check_server_key` 三条降级路径均 `warn` 且 `connect_handle` 成功/失败双向 `drain_warnings`（`lib.rs:127-149,259`）；cap 预算点在 `collect_capped` 循环内（`lib.rs:592-602`）；`Eof` 落 `_ => {}` 不终止（`lib.rs:438-439`, `:545-546`）；空路径前置 `Err`（`lib.rs:463-466,502-505`）；`KnownHostsPolicy` 三态与空值过滤（`lib.rs:196-200`）；工具面「先校验→再门→后拨号」（`tooling/mod.rs:2526-2615`）、sandbox 显式拒绝（`tooling/mod.rs:2567-2573`）、会话缓存与失效驱逐（`tooling/mod.rs:2663-2723`）。SS-1 之所以是唯一 P1：crate 侧正确，断裂点在 `dial_session` 没给 sink，而 121 的场景表未拥有该义务（同旧报告判断）。

## 2. 本轮新发现

### P2

**SS-N1｜ssh `exec` 无 post-cap 宽限，不朽生产者挂满 2 分钟**
- 位置：`crates/shadow-ssh/src/lib.rs:425-456`（收流循环）、`lib.rs:592-602`（`collect_capped`）；对照 `crates/shadow-core/src/tooling/mod.rs:348-352`（`POST_CAP_GRACE`）、`:504-522`（宽限 select 臂）。
- 分析：`exec` 在 cap 锁存后仅置 `truncated=true` 并继续 `channel.wait()`，退出条件只有 `Close`/`None`。远端执行 `yes` 这类不朽生产者时，通道永不 `Close`，循环一直读到 `tokio::time::timeout(EXEC_TIMEOUT, …)` 在 **2 分钟**后触发。内存有界（64 KiB），但时间/网络/CPU 无界到 2 分钟/次。127 已把 ssh 声明为「截断但继续排空」的同族，128 R9 明文修订「不允许 cap 锁存后不朽生产者排空无界（必须被宽限或期限中止，不得挂满整个 tool 期限）」，本地 `collect_child_output` 因此加了 `POST_CAP_GRACE=min(2s, run_timeout)`；ssh 面未同步，成为家族里唯一残留的挂满形态。120 的边界「不允许收流循环在 Eof 退出」与本地不冲突，两者可同时满足（宽限以「Close/None 未到」为判据，不以 `Eof` 为判据）。
- 建议修法：在 `collect_capped` 锁存处记录 `post_cap_deadline = now + min(POST_CAP_GRACE, EXEC_TIMEOUT)`，`exec` 循环用 `tokio::select!` 加一条宽限臂；宽限内收到 `Close` 则保留真实 `ExitStatus`，否则以「截断超时」中止并返回已收集的部分输出。`POST_CAP_GRACE` 应自 `shadow-protocol`/core 单源引入，不再本 crate 自建常数。

**SS-N2｜ssh `exec` 超时丢弃已收集的有界部分输出**
- 位置：`lib.rs:454-455`（`Err(_) => Err(SshError::Timeout)`）。
- 分析：`exec` 超时直接返回 `SshError::Timeout`，`output`/`exit_code` 全部丢弃；而本地 `collect_child_output` 超时返回「有界部分输出 + `TRUNCATION_MARKER` + `success=false`」（127/128 明确要求的优雅超时路径）。后果：远端 `cargo build` 之类长但有限的命令在 2 分钟截断时，模型拿到的是零信息 `ssh timeout`，用户既看不到已产生的输出，也无法区分「超时」与「无输出」。与 SS-N1 同源，但缺陷面不同（丢数据 vs 耗时）。
- 建议修法：超时分支返回携带部分输出的错误（例如新增 `SshError::Exec` 变体或 `RemoteOutcome { output: finish_capped_output(...), exit_code }` 的错误包装），让已收内容以 marker 标注后进入工具错误面；与 SS-N1 的宽限实现一并落地。

### P3

**SS-N3｜`write_file` 的 detached 写任务缺 abort-on-drop**
- 位置：`lib.rs:518-521`（`tokio::spawn`）、`lib.rs:550`（`join!`）。
- 分析：写任务经 `tokio::spawn` 后未保存 `JoinHandle` 的 abort 句柄，也没有 `abort_on_drop`。`write_file` 自身因 `join!` 会等待写任务，故正常路径任务被 join；但 orchestrator 外层 `timeout`（`orchestrator.rs:555`）触发时会 drop 整个 `write_file` future，而已 spawn 的任务**不会被取消**——它继续持有 `ChannelTx`（`russh` `make_writer_ext` 返回 `'static` 写者，持有 sender 与 window 句柄的克隆，见 `russh-0.62.6/src/channels/mod.rs:433-440`）。因此 `lib.rs:552-553` 注释「no writer outlives this call」在「外层 drop」路径上**不成立**：任务可越界存活，直到 `write_all` 因窗口/通道关闭而完成或报错（具体阻塞时长取决于对端读取行为，**待核实**）。
- 建议修法：`let handle = tokio::spawn(...);` 并在 `write_file` 的 `Drop`/`select` 中 `handle.abort()`；或改为不 spawn 的 `futures::join!`（写与 drain 在同一 future 内并发，drop 时两者同时取消）。

**SS-N4｜ssh 内层超时不听配置**
- 位置：`lib.rs:163`（`EXEC_TIMEOUT=from_mins(2)`）、`tooling/mod.rs:2501-2515`（`def("ssh", …, false, true)` 未设 `outer_timeout_arg`）。
- 分析：本地 bash 面 `outer_timeout_arg` 存在且 `BashTool` 用 `ctx.timeout`；ssh 工具两者皆无——内层固定 120s，外层 `per_call_timeout` = `ctx.timeout`（默认 120s）。操作员在 `[tools] exec_timeout_secs` 配置的期限对 ssh 内层零杠杆，只在外层 drop 生效（且因同值先 drop、丢掉诊断，见 SS-6）。
- 建议修法：为 ssh 工具声明 `outer_timeout_arg` 或在 `run` 内把 `ctx.timeout` 透传进 `SshSession::exec`（`exec`/`read_file`/`write_file` 增可选 deadline 参数），使内外两层同源。

**SS-N5｜截断不可判别且 marker 可伪造**
- 位置：`lib.rs:461-474`（`read_file` 返回 `Ok(String)`）、`lib.rs:612-619`（`finish_capped_output` 追加 marker）、`lib.rs:54-60`（`RemoteOutcome` 无 truncated 字段）。
- 分析：文件内容恰以 `[truncated]` 结尾与被截断无法区分；调用方（`RemoteExecSession`）也没有布尔位可转达给模型。旧报告曾以「附注」记之，本轮升为编号项：127/128 的本地面已用独立 `truncated` 标志表达截断事实，ssh 面应同构。
- 建议修法：`RemoteOutcome` 增 `truncated: bool`；`RemoteExecSession::exec`/`read_file` 的返回携带该位；工具层据此在输出前缀（而非可伪造的尾部）标注。

**SS-N8｜无 keepalive、未关 Nagle**
- 位置：`lib.rs:253` `Arc::new(client::Config::default())`；russh 默认 `inactivity_timeout=None`、`keepalive_interval=None`、`nodelay=false`（`russh-0.62.6/src/client/mod.rs:2134-2159`）。
- 分析：缓存会话长时间空闲后可能被服务端按 `ClientAlive` 策略静默断开，下一次调用先吃一次连接错误再重拨（有 `evict_cached_session` 兜底，但多一次失败往返）；`nodelay=false` 令交互式小命令受 Nagle + 延迟 ACK 影响。
- 建议修法：`Config { keepalive_interval: Some(...), nodelay: true, ..default }`，并让 keepalive 参数与 `EXEC_TIMEOUT` 量级协调。

**SS-3｜测试环境变量处理（旧 finding 仍在）**
- 位置：`tests/ssh.rs:760-785`（`HOME`/`USERPROFILE`）、`:94-108`（`SSH_AUTH_SOCK`）。
- 分析：`:782` `option_env!("HOME")` 取的是**构建机** HOME；`:760-783` 无串行化，`test_ssh_connect_failure` 等并行测试经 `default_known_hosts_path()` 读 `HOME`，SAFETY 注释「no other thread reads or writes」在并行测试下不成立——AGENTS.md 点名的「机器相关假失败」形态。
- 建议修法：`std::env::var("HOME").ok()` 保存/还原；给改动进程 env 的测试加 `serial_test` 或进程内互斥。

**SS-4｜marker / cap 常量孪生（旧 finding 仍在，加重）**
- 位置：`lib.rs:169-171`；`shadow-protocol/src/event.rs:15,23`；家族守卫 `crates/shadow-sandbox/tests/sandbox.rs:933-937`。
- 分析：127 R8 已将 `CHILD_OUTPUT_CAP_BYTES`/`TRUNCATION_MARKER` 下沉 protocol 单源，core/hooks/lua 三面消费同一常量；ssh 仍私有 `SSH_OUTPUT_CAP_BYTES`（同值 `64*1024`）与不同文本的 `SSH_TRUNCATED_MARKER`，且守卫 faces 不含 ssh。TUI 状态行（`crates/shadow-tui/src/render/mod.rs:774`）只认 protocol marker，ssh 截断结果进入同一渲染面时形态不一致。
- 建议修法：ssh 复用 `shadow_protocol::CHILD_OUTPUT_CAP_BYTES`/`TRUNCATION_MARKER`（或由 protocol 显式定义 ssh 专用常量并说明分工）；把 ssh 纳入 family guard 扫描面。

**SS-5｜文档指针（旧 finding 仍在）**
- 位置：`crates/shadow-ssh/CLAUDE.md:9`；实现 `lib.rs:677`。
- 建议：改为「单源 `shadow-audit`（`sanitize_text`）」。

### P4

**SS-N6｜`ssh.agent` 类型不校验**
- 位置：`crates/shadow-cli/src/run.rs:2306` `config.get_bool("ssh.agent").unwrap_or(false)`。
- 分析：`get_bool` 对非 bool/非可解析字符串返回 `None`（`shadow-config/src/lib.rs:246-252`），随即静默当 false。与 125 对 `host`/`user`/`key_path` 的「类型错必须 Invalid 点名」纪律不一致；`agent = 123` 或拼写错误会静默落入 key_path 分支（无 key_path 时仍回落 agent，安全面影响有限）。
- 建议：用 `ssh_string`-同款类型门，非 bool 报 `Invalid { key: "agent", … }`。

**SS-N7｜示例配置缺 `[ssh]`**
- 位置：`shadow.toml.example`（grep `ssh` 0 命中）。
- 分析：121 建立了配置面，但示例文件未登记，用户无从发现 `host/user/port/key_path/agent`；且 AGENTS.md 要求示例与本地配置字节镜像。
- 建议：补 `[ssh]` 段样例（含 agent/key_path 二选一注释）。

**SS-N9｜ssh 工具被串行化**
- 位置：`tooling/mod.rs:2514`（`def(..., false, true)` 第 4 参 `concurrency_safe=false`）；`lib.rs:174-177` 自称 `Handle` 可并发开通道。
- 分析：会话句柄经 `Arc` 缓存且每通道独立，`SshTool` 标 `concurrency_safe=false` 令编排器把 ssh 调用串行化，牺牲可并发性。
- 建议：确认无共享可变状态后置 `concurrency_safe=true`；顺带消除 `ssh_session_for` 的「并发双拨（last store wins）」（`tooling/mod.rs:2719-2723`）——可用 `OnceCell`/缓存锁内重查。

**SS-N10｜测试端口静默回落**
- 位置：`tests/ssh.rs:22` `p.parse().unwrap_or(22)`。
- 分析：`SSHD_TEST_TARGET` 端口拼写错误时静默拨 22，属于测试面的「静默回落」形态。
- 建议：解析失败即 `panic!`/忽略该环境变量，避免误连。

## 3. 性能优化建议（连接复用、缓冲、输出帽、并发）

1. **会话复用已落地**（`tooling/mod.rs:2663-2723`），但并发首个调用仍双拨；改单初始化可省一次握手。见 SS-N9。
2. **关闭 Nagle**（`nodelay: true`）以降低交互式远端命令的往返延迟；见 SS-N8。
3. **`write_file` 三段往返**（写 → 读回校验 → 其本身又是新通道）在 ≤cap 时固定 3 次 RTT；可把 round-trip 校验设为可选（由配置/参数控制），或复用同一通道读回。
4. **cap 锁存后仍逐帧处理**（`lib.rs:592-602` 每帧调用一次），虽早退但仍有消息循环开销；配合 SS-N1 宽限可显著缩短不朽生产者的占用。
5. **`exec` 合并 stdout/stderr 无分隔**：`RemoteOutcome.output`（`lib.rs:56-58`）按到达顺序拼接，调用方无法区分流；若未来需要，可在通道层面分离（但会改变 030 的输出契约，非本轮建议）。

## 4. 易用性优化建议（配置、错误信息、端点解析）

1. **`[ssh]` 示例缺失**（SS-N7）：补 `shadow.toml.example`，并核对与本地 `shadow.toml` 字节镜像纪律。
2. **`ssh.agent` 类型报错**（SS-N6）：与 125 的分类错误对齐，点名键与值。
3. **超时错误信息**（SS-6/N4）：内层 `EXEC_TIMEOUT` 与外层 `ctx.timeout` 同值时，用户看到的是外层通用「tool timed out」，丢掉 `write_file` 精心构造的 `stdin write state` 诊断；建议内层期限取 `ctx.timeout - reserve` 并保留部分输出（SS-N2）。
4. **截断可见性**（SS-N5）：给模型/用户一个显式的 truncated 信号，而非依赖可伪造的尾部 marker。
5. **host-key 告警可见性**（SS-1）：这是易用性与安全的交集——生产下用户对「无 known_hosts / 未知主机」零感知。

## 5. 稳定性优化建议（超时、进程/会话生命周期、资源上限、平台差异）

1. **post-cap 宽限**（SS-N1）与**部分输出保留**（SS-N2）：对齐 127/128 家族语义，消除 2 分钟挂满与超时丢数据。
2. **detached 写任务 abort-on-drop**（SS-N3）：消除外层 drop 后的越界任务。
3. **keepalive**（SS-N8）：降低长空闲缓存会话被服务端静默断开的概率。
4. **超时权威**（SS-N4）：内层期限必须先于外层 drop 触发；否则优雅路径生产不可达（127 R8 的「期限权威错位」）。
5. **会话缓存与端点一致性**：缓存槽随上下文固定端点，当前无端点变更路径；若未来支持热点重配，需显式失效（当前无缺陷，记档）。
6. **平台差异**：agent 客户端 `#[cfg(unix)]`/`#[cfg(windows)]` 双实现、home 回退链、空值过滤均已同源（`lib.rs:196-200,681-697`），本轮未发现新的平台门控缺口。

## 6. 通过的检查项

- **红线（安全类）**：known_hosts 不匹配拒绝（`lib.rs:140-144`）、缺失/未知仅告警不静默接受（生产静默是接线断裂 SS-1，非 crate 逻辑错误）；MITM 对照组「密钥匹配零告警」在 `tests/ssh.rs:518-524`；空路径前置拒绝 `lib.rs:463-466,502-505`。
- **进程组 killpg**：ssh 面为远端执行，无本地进程组语义；本地 killpg 面在 `tooling/mod.rs`（非本 crate 边界），本轮只确认 ssh 未旁路。
- **平台门控**：`#[cfg(unix)]`/`#[cfg(windows)]` 各一处（`lib.rs:682,692`），home 解析 `HOME`→`USERPROFILE` 回退 + 空值过滤（`lib.rs:196-200`）。
- **unwrap/todo!/unimplemented!/unsafe**：`lib.rs` 零命中；唯一 item 级 `#[expect(clippy::missing_fields_in_debug, reason=…)]`（`lib.rs:183`）；`Mutex` 中毒走 `unwrap_or_default()`/`into_inner()`（`lib.rs:269-273`、`tooling/mod.rs:2703-2708`）。
- **lint 放宽**：无 file 级 `#![allow]`/`#![expect]`。
- **测试形状**：mock 按真实 sshd 时序 `data→eof→exit-status→close`（`tests/ssh.rs:219-226`、`:300`、`:370-372`），并含 `CloseNoStatus` 反例（`:342-346`）；`test_ssh_dial_seam_guard`（`tooling/mod.rs:8743-8760`）钉住测试缝仅存在于 `dial_session`。
- **配置端点解析**：三分类错误 + port 严格校验 + key_path 锚定/`~` 展开/无主文件报错（`run.rs:2280-2385`），unit tests 覆盖（`run.rs:7715-7980`）。

## 7. 建议优先级

1. **SS-1（P1）**：本 crate 唯一 P1。修法需跨 crate 决策——要么在 `dial_session` 用 `ssh_warning_event` 注入事件流（补一条 121/124 的场景），要么降级为 `tracing::warn!` 并同步修订 120「禁止做」与 121 场景表；维持「合约禁止 + 生产静默 + 测试自证」三方不一致不可接受。顺带用掉/删除 `ssh_error_event`、`redact_passwords`（SS-2）。
2. **SS-N1 / SS-N2（P2）**：ssh 面同步 127/128 家族语义（post-cap 宽限 + 部分输出保留），一次修改同时收敛时间无界与超时丢数据；这也是与合约 120 措辞的冲突点，需同步 120/127 边界文字。
3. **SS-3（P3）**：一行 `option_env!`→`std::env::var` + 环境变量测试串行化，先修先省事。
4. **SS-N3 / SS-N4（P3）**：abort-on-drop 与超时权威，属稳定性硬缺口。
5. **SS-N5 / SS-N8 / SS-4 / SS-5（P3）**：截断标志、keepalive/nodelay、常量单源、文档指针，改动小、收益明确。
6. **SS-N6 / SS-N7 / SS-N9 / SS-N10（P4）**：类型一致性、示例配置、并发标注、测试回落，随批清理。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：030/120/121/124/125 的核心落地（known_hosts 三态校验、64KiB cap、EOF 不终止、无 ExitStatus 报错、空路径拒绝、全动作过权限门、sandbox 激活拒绝、会话复用与失效驱逐、端点三分类解析）逐条核对均实现；主差距是 120 要求的「known_hosts 缺失/未知主机的**可见告警事件**」在生产接线（121）被静默丢弃（`dial_session` 传 `SshConnectOptions::default()`，`ssh_warning_event` 全仓零生产消费者）；资源语义上 ssh `exec` 未同步 127/128 R9 家族（无 post-cap 宽限、超时丢弃已收部分输出）；`prd §10.3` 反向穿透为公司/内网 roadmap（非差距）。

### 2) 设计要求 vs 现状

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `specs/shadow-120-m4-ssh-security-resource-class.spec.md:39-45,81` | known_hosts 缺失/未知主机时接受但每次连接产生**可见 warning 事件**（经 `ssh_warning_event`，成功与失败双向排空） | `dial_session` 传 `SshConnectOptions::default()`（`warnings: None`）→ `drain_warnings` 见 sink 为 None 即早退；`ssh_warning_event` 全仓零生产消费者；crate 无 `tracing` | 未实现（生产接线断裂） | `specs/shadow-120-...spec.md:39-45,81`；`crates/shadow-core/src/tooling/mod.rs:2762`；`crates/shadow-ssh/src/lib.rs:259-274,651` |
| `specs/shadow-120-...spec.md:39-44` | known_hosts 存在时严格校验（指纹不匹配→`SshError::Auth`）；缺失仅告警不静默接受 | 已落地（`KeyChanged`→Auth 拒绝；缺失→warning + Ok） | 一致 | `specs/shadow-120-...spec.md:39-44`；`crates/shadow-ssh/src/lib.rs:127-149` |
| `specs/shadow-120-...spec.md:47-56` | 输出字节 cap（64 KiB）+ 截断 marker；UTF-8 边界回退 | 已落地 | 一致 | `crates/shadow-ssh/src/lib.rs:169-171,592-602` |
| `specs/shadow-120-...spec.md:57-61` | EOF 不终止收流；无 `ExitStatus` 而通道关闭→`SshError::Exec`（非 exit 0） | 已落地 | 一致 | `crates/shadow-ssh/src/lib.rs:425-456` |
| `specs/shadow-120-...spec.md:62-64` | 空路径 `read_file`/`write_file` 立即报错 | 已落地 | 一致 | `crates/shadow-ssh/src/lib.rs:461-466,502-505` |
| `specs/shadow-127-m4-child-output-cap-drain-semantics.spec.md:15-16,41`（本地/远端收集面「统一为同一语义」） | 远端 collection 与本地同族；cap 锁存后继续排空、保留真实 ExitStatus | cap 与排空已落地；但超时丢弃部分输出、无宽限（见下两行） | 部分实现 | `specs/shadow-127-...spec.md:15-16,41`；`crates/shadow-ssh/src/lib.rs:592-602` |
| `specs/shadow-128-m4-ssh-sdk-wiring-test-shape.spec.md:63-67,124` | cap 锁存后不朽生产者不得挂满整个 tool 期限（post-cap 宽限 / 期限中止） | ssh `exec` 收流循环退出条件只有 `Close`/`None`；无宽限，`yes` 类不朽生产者挂满 `EXEC_TIMEOUT`=2min | 未实现/偏离 | `specs/shadow-128-...spec.md:63-67,124`；`crates/shadow-ssh/src/lib.rs:425-456`；`crates/shadow-ssh/src/lib.rs:163`（`EXEC_TIMEOUT`=2min） |
| `specs/shadow-127-...spec.md`（超时返回有界部分输出 + marker） | 超时保留已收集的有界部分输出并标注 | ssh 超时 `Err(SshError::Timeout)`，丢弃 `output`/`exit_code` 全部 | 偏离 | `crates/shadow-ssh/src/lib.rs:454-455` |
| `specs/shadow-121-...spec.md`（ssh 工具可达 + 走权限/清洗管道） | 工具表注册 `ssh`，exec/read/write 过权限门与 033 清洗 | 已落地 | 一致 | `crates/shadow-core/src/tooling/mod.rs:2501-2615` |
| `specs/shadow-124-...spec.md`（前置校验/全动作门/sandbox 拒绝/会话复用/评估文本 `ssh exec <cmd>`） | 拨号前校验、三动作全过同一 gate、sandbox 激活显式拒绝、上下文级复用、评估文本带前缀并单行化 | 已落地（含连接中断驱逐缓存） | 一致 | `crates/shadow-core/src/tooling/mod.rs:2526-2615,2663-2723` |
| `specs/shadow-125-...spec.md`（typed-config-errors / strict-port / key-path-base） | 三分类 `Unconfigured/Incomplete/Invalid`、port 严格 1-65535、key_path 按主配置目录锚定/`~` 展开/裸 `~` | 已落地 | 一致 | `crates/shadow-cli/src/run.rs:2290-2345,2360-2390` |
| `specs/shadow-125-...spec.md`（键类型语义校验） | host/user/key_path 键存在但类型错→`Invalid` 点名 | `ssh.agent` 未纳入：`config.get_bool("ssh.agent").unwrap_or(false)`，非 bool 静默当 false | 部分实现（设计未点名 agent） | `specs/shadow-125-...spec.md`（R7 键类型决策）；`crates/shadow-cli/src/run.rs:2306` |

### 3) 明确 deferred / excluded（非差距）

| 项 | 设计出处 | 性质 |
| --- | --- | --- |
| 反向穿透轻量 agent（内网/NAT 穿透，企业场景） | `doc/prd-non-v1-inventory.md:19`（PRD §10.3:766） | PRD roadmap（零实现）；v1 覆盖=内建 SSH 远端零安装（030），非差距 |
| SSO / RBAC / 集中策略 / 审计 dashboard | `doc/prd-non-v1-inventory.md:21` | PRD roadmap |
| 本地进程面（killpg / named-pipe agent） | `specs/shadow-126-...spec.md`（本地进程树），ssh 面为远端执行 | 不在本 crate 边界 |
| `ssh.agent` 键类型校验 | `specs/shadow-125-...spec.md` 未显式点名该键 | 设计未覆盖（一致性缺口而非既定排除），已在第 2 表标注 |
