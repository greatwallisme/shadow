# 审核报告：shadow-server

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-29 |
| 审核方式 | 静态审查（逐行读 `src/{lib,driver}.rs` + `src/auth/mod.rs`；通读 `shadow-cli/src/serve.rs` 装配面；抽查 `tests/serve.rs` 的 45 个测试名与结构性守卫；全仓 grep 依赖/接线；与合约 029/031/162 及 123/128/150/153/165/174/181/183/189/205 对照；**未跑编译/测试**） |
| crate 规模 | 3937 LOC（src 1457：`lib` 676 + `driver` 583 + `auth` 198；`tests/serve.rs` 2480） |
| 依赖位置 | `base64`/`serde`/`serde_json`/`thiserror`/`tokio`/`tracing`/`uuid`/`axum`(ws)/`chrono` + `shadow-sdk`（`AgentHarness` 执行面）+ `shadow-rollout`（会话落盘）+ `shadow-core`（`ParkQuestionGate`/`filehistory`/`ToolContext`）+ `shadow-protocol`（`Event`/`StartupProfile`）+ `shadow-webui`（资产）+ `shadow-audit`（审计投影）+ **`shadow-memory`（未使用）**。被 `shadow-cli/src/serve.rs` 装配消费 |
| 合约 | 主：`specs/shadow-029-remote-server.spec.md`、`shadow-031-auth-audit.spec.md`、`shadow-162-m4-serve-real-execution-chain.spec.md`；关联 123/128/150/153/165/174/181/183/189/205 |
| 审核范围 | `crates/shadow-server/**`、`shadow-cli/src/serve.rs`（装配/关闭/保留清理）、`shadow-webui` 消费面（资产/帧形状） |

## 结论

`shadow-server` 实现干净：**传输只做一件事——忙或驱动**（`TurnGuard` 原子 CAS 单飞 + owned RAII lease 随回合任务移交，槽位在回合+落盘全程持有）；真实执行经 `ServeDriver` trait 后的 `ServeHarness` 包装 CLI 装配好的 `shadow_sdk::AgentHarness`（162 真回合、逐事件流式、权威批次先落盘后关流）；`seq` 是会话级单源（`ServeState::next_seq`，reconnect 续号、错误帧/idle 帧同源）；token 认证常量时间比较、空 token 拒启、中间件前置于 WS upgrade；图像上传四重防线（类型白名单 / 预检长度拒 / 解码上限 / 帧面剥字节）；契约测试名 100% 存在且有结构性守卫（禁 fake-echo 复活、harness 必须有 server 消费者、装配必须应用 prompt 层、审计必须有生产消费者）。

问题 3 处，均为低severity 的「死面/文档与现实不符」，未见功能性缺陷：

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| SV-1 | P3 | `shadow-memory` 是 shadow-server 的**未使用依赖**；Cargo.toml 注释称其为「a real, called dependency」共享 `sanitize_root`，而该符号全仓不存在、crate 内零 `shadow_memory::` 引用 | `crates/shadow-server/Cargo.toml:37-40` |
| SV-2 | P4 | `TokenAuth` 派生 `Debug` 会把 token 打进 `{:?}`；与仓库对凭据类型手写 redacting `Debug` 的纪律（如 `Config`）不一致，属潜在凭据泄漏面 | `src/auth/mod.rs:10,37-40` |
| SV-3 | P4 | serve 的 `wire_mcp_into_registry` 三返回被全部丢弃，注释却称其为「serve-side `mcp.servers` increment source」——serve 无该面，注释失真 | `crates/shadow-cli/src/serve.rs:302-309` |

## 详细发现

### SV-1（P3）`shadow-memory` 死依赖 + 假注释

`crates/shadow-server/Cargo.toml:37-40`：

```toml
# Contract 165: the audit path sanitizes the project root with the SAME
# `sanitize_root` the memory store uses — one coordinate system (a real,
# called dependency; the base directory itself is resolved by the CLI
# assembly and passed in, review fix: the dead shadow-instructions edge is
# gone).
shadow-memory = { path = "../shadow-memory" }
```

实测：

- `rg 'shadow_memory' crates/shadow-server/` → **0 命中**（src 内从不引用该 crate）；
- `rg 'sanitize_root' crates` → 全仓**只有这条注释**，无任何函数定义/调用——`sanitize_root` 是**幽灵符号**（`shadow-memory` 内也无 `fn sanitize*`）。

即：该依赖是**声明但未使用**的死边，且注释把它描述成「真实、被调用」的共享单源。工作区 lints 未启用 `unused_crate_dependencies`（`Cargo.toml:116` 起的 `[workspace.lints.rust]` 无该项），故编译器不会报。注释自身写「review fix: the dead shadow-instructions edge is gone」——上一轮移除了 `shadow-instructions` 死边，却把 `shadow-memory` 这条同类死边连同失真的理由一起留下。

**建议**：若 v1 审计路径确实不需要 memory 的坐标函数，删除该依赖并改注释；若确需共享某个 root-sanitize 单源，则落地该函数（并在 `shadow-memory` 或更底层 `shadow-protocol` 真实导出）后再声称「called」。

### SV-2（P4）`TokenAuth` 的派生 `Debug` 泄漏 token

`src/auth/mod.rs:37` 起：

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenAuth {
    token: String,
    source: TokenSource,
}
```

派生 `Debug` 会把 `token` 明文打进任何 `{:?}`；`ServeState` 同样 `#[derive(Debug)]`（`lib.rs:31`）且含 `auth: TokenAuth`。当前生产路径未对 `state`/`auth` 做 `{:?}` 打印（`rg` 确认 `display_token` 只在启动一次性提示处调用、无 `?state`/`?auth` 日志），所以**当下不泄漏**；但仓库对同类凭据类型（`shadow-config::Config`/`ConfigLoader`）是用**手写 redacting `Debug`** 兜住的，此处的派生 Debug 属同一纪律的缺口——一个未来 `tracing::debug!(?state, …)` 就会把 WS token 落盘。

**建议**：给 `TokenAuth` 手写 `Debug`（只打印 `source`，或在 `token` 处输出 `<redacted>`），与 `Config` 的凭据纪律对齐。

### SV-3（P4）serve 丢弃 MCP 报告但注释声称其为 mcp.servers 来源

`crates/shadow-cli/src/serve.rs:302-309`：

```rust
// Contract 183: reports are the serve-side `mcp.servers` increment
// source; the failed list rides for parity with interactive/rpc.
if !startup_profile.is_minimal() {
    let (_mcp_reports, _mcp_failed, _wiring_warnings) =
        crate::run::wire_mcp_into_registry(&registry, config.as_ref()).await;
}
```

三个返回全部绑定到 `_`（丢弃）。serve 的 `ClientMessage` 只有 `user_input`/`question_answer`/`user_input_image`，`ServerFrame` 也只有会话事件——**没有 `mcp.servers` 面**（该面在 rpc 传输层）。因此「reports are the serve-side `mcp.servers` increment source」是失真注释（rpc 侧确有消费者，serve 侧没有），`_mcp_reports`/`_mcp_failed` 是死绑定。

**建议**：把注释改为如实（serve 无 `mcp.servers` 面，仅需 registry 接线副作用），或将报告的丢弃改为 `let _ = …;` 并注明。

## 无问题面（审读确认）

- **边界纪律（029）**：server 只做传输；`CLAUDE.md` 声称「执行决策全在装配侧」属实——`shadow-cli/src/serve.rs::assemble_driver` 复用 `crate::run` 的单源 helper（provider/registry/gated_context（权限门+沙箱）/web 工具/MCP/LSP/session-limits/agent-settings/prompt 层含 AGENTS.md 链+`[project]` instructions+memory+skills/recaller/审计开关），server 内无装配决策。
- **单飞与流式（162）**：`TurnGuard` 原子 CAS + owned `TurnGuardLease` 随回合任务移交；`renumber` 把事件 `seq` 重编到会话计数器；权威批次（checkpoint + prompt + events）先 `append_batch` 再 `drop(tx)`，故流 `None` 即「会话文件已完整」；失败回合走流内分类 `error` + `turn_completed` 边界（`SubmitError` 只有 `Busy`/`Invalid` 两类，无 `turn_failed` 塌缩）。
- **认证（031）**：`ws_auth_middleware` 前置于 upgrade extractor（未认证 401）；`constant_time_eq` 长度差折进同一累加器、无早退；空/空白 token 在 `from_config` 拒启（不让空 token 认证空 `?token=`）；`percent_decode` 与 `token_from_query` 只认 `token=` 前缀对。
- **seq 单源（123）**：`ServeState::next_seq` 会话级共享计数器；错误帧/idle 帧/正常帧同源；reconnect 续号（`test_ws_reconnect_seq_continues`）。
- **图像上限（181）**：媒体类型白名单四型、预检 base64 长度先拒（避免超大帧分配解码缓冲）、解码后字节上限、连接帧面 `renumber` 把 `ToolResultRef::Image` 塌成摘要、`UserPrompt` 帧清空 images（原始字节只留会话 JSONL 单盘面）。
- **安全关闭（162 D-2=a）**：server future 与关闭信号 select，信号胜出后先丢 server（关 listener 与所有 WS）、再 `shutdown_drain`（等单飞槽按 `extract_drain_timeout_secs` 预算、`exit_drain_memory`），保证会话文件收尾（`test_serve_graceful_shutdown_drains_memory` 验证无悬挂 `DreamStarted`）。
- **结构性守卫**：`test_transport_echo_removed_structural`（禁 fake-echo 形状回 src）、`test_harness_has_server_consumer_structural`、`test_serve_assembly_applies_prompt_layers_structural`、`test_audit_log_has_production_consumer_structural`、`test_two_entries_share_single_projection_structural`——把「已修缺陷不得复发」做成断言。
- **生产零 panic 面**：`rg` 全 crate 仅 1 处 `expect`（`driver.rs:442` 的「runner 必传 live lease」不变量，构造上成立），无 `unwrap`/`todo!`/`unimplemented!`。
- **合约测试名全存在**：029/031/162 三份 spec 的选择器在 `crates/` 内 100% 命中（逐名 `rg "fn <name>"` 校验）。
- **进程级保留清理（174 F-8）**：serve 起 hour-tick janitor（`spawn_blocking` 扫 `TaskStore` 保留期，跳过自身会话），出口 `sweep_session_tasks`；root 与装配解析的 cwd 同源（不重读进程 cwd）。

## 未验证事项（诚实声明）

- 本次**只读静态审查**：未执行 `cargo build/test/clippy`，未起 `shadow serve` 做实机 WS 往返。SV-1 的「死依赖」由全仓 `rg 'shadow_memory'`/`rg 'sanitize_root'` 交叉确认（后者仅注释一处），非编译期断言；因未启用 `unused_crate_dependencies`，编译器不会佐证。
- SV-2 的「当下不泄漏」基于对 `{:?}` 打印点的 grep；若存在经 `tracing` 字段宏间接打印 `ServeState` 的面需在干净工作树复核。
- 工作树 `doc/review/status.md` 有他人改动、`doc/review/{shadow-rollout,spec}.md` 未跟踪——未触碰。
