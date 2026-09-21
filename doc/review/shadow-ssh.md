# 审核报告：shadow-ssh

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（逐行读 `lib.rs` + `tests/ssh.rs` 全部 16 个测试 + mock 服务器帧时序核对 + 全仓生产调用点计数 + spec 030/120/121 与实现三方比对；未改动代码） |
| crate 规模 | 1541 LOC（`src/lib.rs` 690 + `tests/ssh.rs` 851） |
| 依赖位置 | 依赖 `shadow-audit`（脱敏单源）+ `shadow-protocol` + `russh 0.62.6`；**唯一反向依赖是 `shadow-core`**（`tooling/mod.rs` 的 `ssh` 工具 + `dial_session`） |
| 合约 | 030（本体）+ 120（安全与资源类级）+ 121（生产接线）+ 124/125（权限评估文本 / 配置错误分类）+ 128（SDK 接线） |
| 需求追溯 | REQ-SHADOW-016 |
| 审核范围 | `crates/shadow-ssh/**`、`shadow-core/src/tooling/mod.rs:1560-1960`（`RemoteExecSession` / `ssh` 工具 / `dial_session` / `LiveSshSession`）、`shadow-core/src/tools/orchestrator.rs:333-360`（外层工具超时）、spec 030/120/121 |

## 结论

**120 的四个 R5 缺陷修得干净、而且我逐条核对了它们的"反例形状"**：EOF 不再是收流终止信号（`exec` 与 `write_file` 两个排空循环都只在 `ChannelMsg::Close` / `wait()=None` 退出，`Eof` 落 `_ => {}`）；截断标记走 `is_char_boundary` 回退（CJK 不 panic）；`HOME → USERPROFILE` 跨平台回退在代码里真实存在；空路径在构造 `cat -- ` 之前就 `Err`，且 `shell_quote("")` 返回 `''` 作第二道防御。cap 的**预算点在收集循环内**（`collect_capped`），不是收集完再截——这正是 120「资源面推演」要求的形态。mock 夹具也按合约硬性要求的**真实 sshd 时序** `data → eof → exit-status → close` 构造，并另有一个 `CloseNoStatus` 行为专门覆盖"连接中断被报告为 exit 0"的假成功洞。

**但这个 crate 的安全承诺在生产链路上是断的。** 120 的「禁止做」写着「不允许静默接受任意 host key（known_hosts 缺失时必须至少发出可见告警事件）」，实现方式是：告警以**消息字符串**经 `SshConnectOptions { warnings }` 返回，由**调用方**用流自有 seq/turn_id 经 `ssh_warning_event` 构造成事件。而生产的唯一接线点 `shadow-core/src/tooling/mod.rs:1901` 传的是 `shadow_ssh::SshConnectOptions::default()` —— `warnings: None`，`drain_warnings` 随即早退，**握手期收集的告警全部被丢弃，且没有任何 `tracing` 兜底**。`ssh_warning_event` 全仓唯一消费者是 crate 自己的测试（`tests/ssh.rs:553`），测试里那句 "verified here end to end" 的 end 就是测试自己。责任链断点很精确：120 把义务推给「调用方」，而唯一的接线合约 121 的场景表里没有这一项，所以没有合约拥有它。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| SS-1 | **P1** | host-key 告警在生产被静默丢弃：生产传 `SshConnectOptions::default()`（`warnings: None`），`ssh_warning_event` 零生产调用 → 违反 120「禁止静默接受任意 host key」 | `shadow-core/src/tooling/mod.rs:1901`；`lib.rs:209-262,643-654` |
| SS-2 | P3 | `ssh_error_event` 零生产调用：生产走 `map_session_error`（字符串 → 工具错误），030 的「错误进入会话事件流」实际经工具失败路径而非本构造函数 | `lib.rs:633-641`；`tooling/mod.rs:1914-1920` |
| SS-3 | P3 | 测试用 `option_env!("HOME")` 还原运行期被删的 `HOME`——编译期宏取的是**构建机** HOME；构建环境无 HOME 时该变量被永久移除，同文件 94 行用的是正确的 `std::env::var`；且 HOME/USERPROFILE 是进程全局变量、测试未串行化 | `tests/ssh.rs:760-785` |
| SS-4 | P3 | 同一「64 KiB 收集上限」有两套标记字面量：`shadow-protocol::TRUNCATION_MARKER = "[output truncated at 64 KiB]"`（122/141，TUI 状态行认它）vs `SSH_TRUNCATED_MARKER = "[truncated]"`（120） | `lib.rs:167-171`；`shadow-protocol/src/event.rs:12` |
| SS-5 | P3 | `CLAUDE.md` 写「日志过敏感键 redaction（单源 `shadow-protocol`）」，实现是 `shadow_audit::sanitize_text`（AU-1 已确认的文本级真单源）——文档指针指错了 crate | `CLAUDE.md`；`lib.rs:664-670` |
| SS-6 | P3 | `write_file` 的 `EXEC_TIMEOUT` 不是它自身的截止（`join!` 仍等 write task，最坏耗时由外层工具预算 drop 兜底）；两者同为 2 分钟时竞态下外层先触发，代码刻意构造的 stdin 状态诊断会丢失。另 `exit_status as i32` 对 > `i32::MAX` 的远端码翻负（实践不可达，仅记） | `lib.rs:414-500`；`orchestrator.rs:333-360` |

## 详细发现

### SS-1（P1）host-key 告警在生产被静默丢弃

crate 侧的实现是**正确且完整**的：`check_server_key` 在三条降级路径上都 `self.warn(...)`（无 known_hosts 文件 / 主机不在 known_hosts / `Disabled` 策略），`connect_handle` 在**成功与失败两条路径**都调 `drain_warnings`（`lib.rs:250-262`，这正是 120 要求的"失败路径同样排空"，并有 `test_ssh_warnings_drained_on_connect_failure` 钉住）。问题全在 `warnings` 这个 sink 有没有人给：

```rust
// crates/shadow-core/src/tooling/mod.rs:1901  —— 生产唯一接线点
let options = shadow_ssh::SshConnectOptions::default();
let session = if let Some(key_path) = &endpoint.key_path {
    shadow_ssh::SshSession::connect_with_key(host, key_path, &options).await...
} else {
    shadow_ssh::SshSession::connect_with_agent(host, &options).await...
}
```

`SshConnectOptions::default()` 的 `warnings` 是 `None`，而 `drain_warnings` 的第一行是 `let Some(sink) = sink else { return };` —— 收集到的消息原地消失。全仓 grep 结果（`--include=*.rs`，排除 `target/`）：

| 符号 | 生产调用点 | 测试调用点 |
| --- | --- | --- |
| `ssh_warning_event` | **0** | `tests/ssh.rs:553`（测试自己造事件） |
| `ssh_error_event` | **0** | `tests/ssh.rs:61,189` |
| `redact_passwords` | **0** | `tests/ssh.rs:174,183` |
| `SshConnectOptions { warnings: Some(..) }` | **0** | `tests/ssh.rs` 的 `connect_mock` |

后果按严重度排：unknown host key / 无 known_hosts 文件这两种情形在生产下**完全无声**（既无事件、也无日志）。120 的意图段把这条定级为 MITM 可见性问题（"(a) `check_server_key` 恒 `Ok(true)`……连接可被 MITM 完全控制"），它的修复正是"至少可见"。现在等于把 (a) 的告警面退回到修复前。

**spec 侧为什么查不出**：120 的场景 `known_hosts 缺失时告警事件可见` 由 `test_ssh_host_key_warning_without_known_hosts` 覆盖，该测试**直接调 crate API 并自带 sink**，还自己调 `ssh_warning_event` 断言 kind —— 场景绿、`lifecycle --code crates/shadow-ssh specs/shadow-120-*.spec.md` 10/10 通过，而生产静默。这与第一轮 SN-2（`suspicious_content_event` 零消费者、由测试自证）是同一形态。

**修法（两选一，都需补一条跨 crate 场景）**：
1. 在 `dial_session` 传入 `warnings: Some(sink)`，把排空后的消息经 `ssh_warning_event` 注入会话事件流（需要 `dial_session` 拿到流的 seq/turn_id——这正是 120 说"本 crate 不伪造事件坐标"的那部分，应在 core 侧实现）；
2. 若决定 v1 不做事件注入，则至少 `tracing::warn!` 并同步修订 120 的「禁止做」与 121 的场景表，不能维持"合约禁止 + 生产静默 + 测试自证"的三方不一致。

### SS-2（P3）`ssh_error_event` 是死 API

030 的已定决策写「错误（连接失败 / 认证失败 / 超时）进入会话事件流」。生产实现是 `map_session_error(&e) -> String` → 工具 `Err(ToolError::Execution)` → 由工具管道产出 `ToolResult{ok:false}` / `Error` 事件。**效果成立**（错误确实可见），但 `ssh_error_event` 这个 pub 构造函数没有任何生产调用者。仓库有「不留零调用公开 API」纪律（第一轮 AU-4 / FL-2 同族）。建议：要么在 SS-1 的修复里一并把它用上，要么删除并把 030 的表述改为"错误经工具错误面进入事件流"。

### SS-3（P3）`option_env!("HOME")` 还原运行期环境变量

`tests/ssh.rs:760-785`（`test_ssh_known_hosts_windows_home_fallback`）：

```rust
unsafe {
    std::env::remove_var("HOME");
    std::env::set_var("USERPROFILE", dir.path());
};
...
unsafe {
    std::env::remove_var("USERPROFILE");
    if let Some(home) = option_env!("HOME").map(str::to_owned) {
        std::env::set_var("HOME", home);
    }
};
```

`option_env!` 是**编译期**宏（文档：*Inspects an environment variable at compile time*），它取的是**构建进程**的 `HOME`，不是运行进程的。所以：

- 构建时 `HOME` 存在而运行时不存在的场景（CI 容器里 `cargo test` 由 root 构建、以另一用户运行；或 hermetic 构建缓存复用）→ 还原成构建机的 HOME，**运行期的原值丢失**；
- 构建时 `HOME` 不存在 → `option_env!` 为 `None` → `HOME` **被永久移除**，本测试进程后续所有走 `KnownHostsPolicy::Default` 的连接（`test_ssh_connect_failure` 等用 `default_options()` 的测试）静默降级到"无 known_hosts"告警路径 —— 正是 AGENTS.md 里那条"机器相关假失败"的形态。

同文件 94 行（`SSH_AUTH_SOCK`）用的是正确的 `std::env::var("SSH_AUTH_SOCK").ok()`，两处风格不一致说明这是笔误而非设计。另：`HOME` / `USERPROFILE` 是进程全局，测试未做串行化（`serial_test` 或进程内互斥），SAFETY 注释断言"no other thread reads or writes HOME"在严格意义上不成立（同二进制的其它测试会经 `default_known_hosts_path()` 读 `HOME`）。

### SS-4（P3）同一个 64 KiB 上限，两套标记字面量

```rust
// shadow-protocol/src/event.rs:12（contract 122 收集面 / 141 状态行）
pub const TRUNCATION_MARKER: &str = "[output truncated at 64 KiB]";

// shadow-ssh/src/lib.rs:167（contract 120）
pub const SSH_TRUNCATED_MARKER: &str = "[truncated]";
```

两者语义相同（同一 64 KiB 收集上限被触发）、都是 `pub`、都被各自的测试断言。122 的 `TRUNCATION_MARKER` 注释明确说它要覆盖"collector / reconstruct / TUI 状态行（141）"三个面且"cannot drift"，而 ssh 的截断输出最终也会进入同一个 TUI 渲染面——同一类事实两个字面量，是单源纪律的漂移点。建议 ssh 复用 `shadow_protocol::TRUNCATION_MARKER`（或反过来在 protocol 里放两个常量并说明分工），并把 120 的措辞对齐。

### SS-5（P3）`CLAUDE.md` 的脱敏单源指针指错 crate

`crates/shadow-ssh/CLAUDE.md`：「日志过敏感键 redaction（单源 `shadow-protocol`）」。实现是 `redact_passwords` → `shadow_audit::sanitize_text`（`lib.rs:669`），而第一轮 AU-1 已经确认**文本级脱敏的真单源是 `shadow-audit`**（`shadow-protocol` 的 `redact.rs` 只做键名级）。实现正确、文档指错，属会误导后续维护者的文档缺陷。

### SS-6（P3）`write_file` 的超时语义与两处小观察

`write_file` 把 stdin 写入 `tokio::spawn` 成独立任务，drain 循环单独套 `EXEC_TIMEOUT`，然后：

```rust
let (drain_result, write_result) = tokio::join!(drain, write_task);
```

`tokio::join!` 等**两个**都完成，所以当 drain 超时（`drain_result.is_err()`）而 write task 仍阻塞在 `write_all`（对端既不读也不关，通道窗口耗尽）时，函数不会在 `EXEC_TIMEOUT` 返回——**`write_file` 自身的最坏耗时不由 `EXEC_TIMEOUT` 界定**。代码注释也承认这一点（"Drain timed out but the write side is joined"）。当前它被 `shadow-core/src/tools/orchestrator.rs:350` 的外层 `tokio::time::timeout(per_call_timeout, tool.run(...))` 兜住（drop 掉整个 future），所以**不是无界挂起**，我不把它判为缺陷；但两点值得记：

1. 外层默认预算（`DEFAULT_EXEC_TIMEOUT`，bash 面 120000 ms = 2 分钟）与内层 `EXEC_TIMEOUT`（2 分钟）**同值**。同值竞态下外层先触发时，`write_file` 精心构造的诊断文本（`", stdin fully written"` / `", stdin write state: ..."`，用于区分"部分写入"与"干净取消"）**不会被用户看到**——那段代码的存在意义被同值预算削掉。
2. `exit_code: exit_status as i32`（`lib.rs:352`）：`exit_status` 是 `u32`，远端返回 > `i32::MAX` 时翻负。真实 shell 退出码 0-255，实践不可达，仅作记录。

另记一处（不单列编号）：`read_file` 对超 cap 的文件返回 `Ok`（内容含 `[truncated]` 标记）而非错误/标志位——这是 120 的既定决策（"超限截断并追加标记"），但调用方无法区分"文件真的以此标记结尾"与"被截断"，标记本身可被文件内容伪造。

## 通过的检查项

- **120 的四个 R5 修复逐条复核通过**：
  - `Eof` 不终止收流——`exec`（`lib.rs:344-357`）与 `write_file`（`lib.rs:466-478`）两个循环都只在 `ChannelMsg::Close | None` 退出，`Eof` 落 `_ => {}`，并有 `test_ssh_exec_status_after_eof_accepted` / `test_ssh_write_file_status_after_eof` 用真实 sshd 时序钉住；
  - 截断点 CJK 安全——`finish_capped_output` 先 `is_char_boundary` 回退再 `truncate` + 拼标记，`test_ssh_exec_cjk_cap_no_panic` 用 3 字节对齐的 `中` 强制切点落在字符中间；
  - Windows home 回退——`default_known_hosts_path` 走 `HOME → USERPROFILE`，`test_ssh_known_hosts_windows_home_fallback` 实证错指纹被拒；
  - 空路径立即报错——`read_file`/`write_file` 在构造 `cat` 前 `Err`，`shell_quote("")` 返回 `''` 作第二道防御。
- **cap 的预算点在收集循环内**：`collect_capped` 在 `output.len() >= CAP` 时直接置 `truncated` 并丢弃，不做"先全量收集再截断"；返回输出（含标记）≤ cap 由 `test_ssh_exec_output_capped` 断言。
- **假成功洞已堵**：通道关闭而无 `ExitStatus` → `SshError::Exec("channel closed without an exit status")`，`test_ssh_exec_close_without_status_errors` 用 `CloseNoStatus` 夹具覆盖。
- **MITM 拒绝**：known_hosts 指纹不匹配 → `SshError::Auth("host key changed …")`（`test_ssh_known_hosts_mismatch_rejects`），且**对照组**断言"密钥匹配时零告警"——这是把 `check_server_key` 从恒 `Ok(true)` 拉回来的关键断言。
- **agent 路径质量**：按顺序尝试每个 identity（OpenSSH 语义），区分 `PublicKey` 与 `Certificate` 两条认证 API（证书走证书路径而非裸公钥），私钥材料从不离开 agent，无密码路径。
- **脱敏单源**：`redact_passwords` 委托 `shadow_audit::sanitize_text`，未自建第三份清单（与第一轮 AU-1 的结论一致）。
- **代码纪律**：`src/lib.rs` 零 `unwrap()` / `todo!()` / `unimplemented!()` / `unsafe`；唯一 item 级 `#[expect]`（`missing_fields_in_debug`）带 reason；`Mutex` 中毒路径用 `unwrap_or_default()` 而非 `unwrap`；测试里的 `unsafe`（env 变更，Rust 2024 要求）均带 SAFETY 注释。
- **三平台同源**：agent 客户端 `#[cfg(unix)]` / `#[cfg(windows)]` 双实现（UDS vs named-pipe），home 解析跨平台，无平台特例泄漏到共享逻辑。
- **验证**：`cargo test -p shadow-ssh` **16 passed**；`cargo clippy -p shadow-ssh --all-targets` **零警告**；`agent-spec lifecycle --code crates/shadow-ssh specs/shadow-030-*.spec.md` **5/5 pass**、`specs/shadow-120-*.spec.md` **10/10 pass**。

## 建议优先级

1. **SS-1**：本 crate 唯一的 P1，也是全仓"合约禁止 + 生产静默"的又一实例。修法取决于一个跨 crate 决策（core 侧注入事件 vs 降级为日志 + 修订合约），建议与 121 的接线场景表一起改——把"host-key 告警进入会话事件流"作为 121 的一条场景，否则下次接线漂移仍然无人负责。
2. **SS-3**：一行修复（`option_env!` → `std::env::var`），但影响面是"机器相关假失败"，属于先修先省事的类型；顺手给这两个改进程环境变量的测试加串行化。
3. **SS-4 / SS-5**：字面量与文档指针，改动极小；SS-4 需决定标记字面量的唯一归属。
4. **SS-2 / SS-6**：与 SS-1 的修复合并处理（SS-2 若一并接线就自然消解），SS-6 建议把内层 `EXEC_TIMEOUT` 调到明显小于外层预算，让诊断文本有出现的机会。
