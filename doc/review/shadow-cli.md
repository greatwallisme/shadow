# 审核报告：shadow-cli

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-23 |
| 审核方式 | 静态逐文件审查（`main.rs` / `lib.rs` / `serve.rs` / `mcp_cmd.rs` / `rpc.rs` / `completion.rs` / `editing.rs` / `history.rs` 全读；`interactive.rs` 与 `run.rs` 生产段精读）+ 对冻结合约（`docs/protocol/protocol.md`、`shadow-contract/src/cli.rs`、spec 009/192/205）逐字对照 + **编译二进制实证复现**（`target/debug/shadow`，`/tmp` 隔离 HOME/CWD 夹取）、全仓消费点 grep、`cargo test/clippy/fmt/agent-spec lifecycle` |
| crate 规模 | `src/` 35428 LOC（`interactive.rs` 17826 / `run.rs` 12107 / `rpc.rs` 1772 / `lib.rs` 1466 / `completion.rs` 827 / `editing.rs` 410 / `mcp_cmd.rs` 388 / `serve.rs` 310 / `history.rs` 306 / `main.rs` 16）；`tests/` 6063 LOC（6 个集成/PTY 测试文件） |
| 依赖位置 | 叶子（二进制入口 crate，几乎依赖全部表现层与领域层 crate）；被 `shadow-instructions`、`shadow-contract` 等无需反向依赖；`Cli`/`dispatch`/`ResumeSelection` 等被 `tests/cli_contract.rs` 直接消费 |
| 合约 | 009（CLI 三模式，本报告主合约）+ 192（resume/picker）/193（checkpoint）/194（会话事实缓存）/205·206·207（minimal 剖面）/186（mcp）/134（config --init）/165（audit）/191（--debug）/048·052·139（装配与分类启动失败纪律）/142·195·196（补全/行编辑/历史）/213（lag 重基线）/162（serve driver） |
| 需求追溯 | REQ-SHADOW-002（headless 逃生口与 SDK 铺垫）；HLD §2/§5 |
| 审核范围 | `crates/shadow-cli/**`（src + tests）、被其消费的冻结面（`shadow-contract/src/cli.rs`、`docs/protocol/protocol.md`）、spec 009/192/205 |

## 结论

shadow-cli 是**全系统接线终点**，架构纪律总体扎实：三种会话模式确实共享同一 agent core 与事件模型，装配单源（`precheck_hooks` / `gated_context` / `apply_memory_instructions_for_profile` / `apply_hooks_for_profile` / `compose_system_prompt`）没有被旁路，`--no-approve` → `PermissionModel::set_no_approve` 单一接线、`config --init` / `audit` 的 `symlink_metadata` 防跟随、stdout/stderr 分离、平台门控（`libc` 全部 unix 门控）都守住了。生产代码零 `unwrap`/`todo!`/`unimplemented!`、零 file 级 allow，clippy 零警告，655 个测试全绿。

但存在**一条 P1 崩溃路径与四条 P2 合约/接线漂移**，且它们全部能被本报告用编译产物实证复现：

- 一条 `[features]` 配置错误会让四个入口（run/rpc/serve/interactive）在 `gated_context` 里 `panic!`，`--json` 模式下 stdout 为空、退出码 101——直接违反合约 052/139 的「分类启动失败」与模块自述的「每个 pre-turn 失败都出 report」不变量（CLI-1）。
- 合约 192 明文要求 `--resume` 的**值**按 `/resume` 同词法解析「UUID|标题」，但只有 TUI 内的 `/resume` 走了 `resolve_resume_arg`；CLI 旗标值原样喂给 `store.resume`，`--resume <标题>` 恒失败（CLI-2）。
- `shadow run --json` 的**选择类**失败（`--continue` 无会话、run 模式裸 `--resume`）stdout 为空，与 `--resume <未知 id>`（会出 JSON）行为不一致（CLI-3）。
- `shadow rpc` 的 pre-cancel「中断标记」是手搓 JSON，**不是 `shadow_protocol::Event` 的序列化形状**，与冻结协议「events 复用类型化 Event」相违，且本 crate 的测试把这个错误形状钉死了（CLI-4）。

另有两类**跨 crate 单源红线**问题（rpc JSON-RPC 信封与 `shadow-sdk` 各写一份、已漂移；`DreamStarted.trigger` 字面量与 `DreamTrigger::as_str` 单源）与一批 P3 细节。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| CLI-1 | **P1** | `[features] checkpointing` 误配在 `gated_context` 内 `panic!`（四个入口共用）→ exit 101、`--json` stdout 空；同族其它配置键都在入口预解析、唯独它没有 | `run.rs:1563-1565` |
| CLI-2 | **P2** | `--resume <标题>` 不解析标题（合约 192 要求「同 /resume 词法 UUID\|标题」）；只有 TUI `/resume` 走 `resolve_resume_arg`，旗标值原样进 `store.resume` | `lib.rs:371` / `run.rs:3133` / `interactive.rs:181-190` |
| CLI-3 | **P2** | `run --json` 的选择类失败（`--continue` 无会话、裸 `--resume`）stdout 0 字节，违反模块自述不变量且与未知 id 路径不一致 | `run.rs:3126-3129`、`lib.rs:371-374` |
| CLI-4 | **P2** | rpc pre-cancel 中断标记是手搓 JSON（`kind` 为字符串、缺 `seq`/`ts`、payload 嵌在 `error`），非类型化 `Event`；测试钉死错误形状 | `rpc.rs:770-776`（用点 `:541`、测试 `:1054`） |
| CLI-5 | **P2** | rpc 的 JSON-RPC 信封与 `shadow-sdk/src/rpc.rs::handle_rpc` 各写一份、已漂移（SDK 缺 batch/notification/compact/mcp.servers/agent.answer） | `rpc.rs:483-733` vs `shadow-sdk/src/rpc.rs:19-73` |
| CLI-6 | P3 | JSON-RPC 2.0 一致性：空批 `[]` 与非法批元素[1,2]无任何响应；合法 JSON 无 `method` 被映射为 `-32700`（应为 `-32600`） | `rpc.rs:446-476`、`rpc.rs:484-505` |
| CLI-7 | P3 | 网页搜索配置失败双前缀 `shadow: shadow:`；JSON 错误字符串又带 `shadow: ` 前缀（与其它错误不一致） | `run.rs:1072` + `run.rs:2326-2329` |
| CLI-8 | P3 | `unreachable!` 与自述注释矛盾（注释承诺「分类启动错误」、代码 panic） | `run.rs:2026-2029` |
| CLI-9 | P3 | `discover_skills` 二次 `load_config().ok()`（吞错 + 二次读 trust），正是同文件 `:741` 已废弃的形态 | `interactive.rs:6846` |
| CLI-10 | P3 | picker 过滤自造 `is_subsequence`，未复用 `shadow_tui::complete::fuzzy_score`（spec 192 明文要求「142 fuzzy 单源复用」） | `interactive.rs:1626` |
| CLI-11 | P3 | 裸 `eprintln!` 绕开 CLI 的 `err_out` 通道（src 内唯一一处） | `run.rs:2070` |
| CLI-12 | P3 | `DreamStarted.trigger` 硬编码 `"exit"`/`"manual"`，未走 `DreamTrigger::as_str` 单源（同文件 `:3650` 已用类型化枚举） | `run.rs:3721`、`interactive.rs:4232` |
| CLI-13 | P3 | `resolve_resume_arg` 文档与代码相违（超限/仅头文件 UUID 实际返回 `Exact` 而非 `NotFound`），绕过 194 降级拒绝 | `interactive.rs:1489-1504` |
| CLI-14 | P3 | 测试用错环境变量 `SHADOW_PROJECT_TRUST`（生产读 `SHADOW_TRUST_PROJECT`）→ 空操作；且未 `env_remove`（信任门测试卫生） | `tests/cli.rs:61,85` |
| CLI-15 | P3 | `rewind_mode` 重新解析一遍字面量与 `rewind_choice_options` 重复，失配时静默降级为 Conversation | `interactive.rs:1811-1817` |
| CLI-16 | P3 | 死分支（`:2597` `is_minimal()` 恒 false，函数已早返回）+ `accept_images_override` 重复解析（`:3206-3210`） | `run.rs:2584,2597,3206-3210` |
| CLI-17 | P3 | `LiveTurnFlusher::resync_from` 空尾时把 `next_seq` 锚到 `cursor`，后续 `push` 会 park——当前路径不可达，属防御性隐患 | `interactive.rs:2319-2322` |

## 详细发现

### CLI-1（P1）`[features] checkpointing` 误配触发 `panic!`，`--json` 下 stdout 为空

`gated_context` 是 run / rpc / serve / interactive 共用的装配工厂。同族配置键 `resolve_tool_limits` / `resolve_accepts_images` 都遵循「入口先解析、工厂内只再武装」的 139 纪律（`interactive.rs:437-439`、`serve.rs:152-156`、`run.rs:3204-3210`、`rpc.rs:238-243`），唯独 `checkpointing_from_config` 只在工厂内调用且用 `panic!` 兜底：

```rust
// run.rs:1563-1565
let checkpointing = shadow_config::checkpointing_from_config(config).unwrap_or_else(|error| {
    panic!("checkpointing config resolves before gated_context: {error}")
});
```

`grep checkpointing_from_config` 显示：`shadow-cli` 生产侧**唯一**调用点就是此处，没有任何入口预解析它。该 resolver 对「非布尔值 / 未知键」返回 `Err`（`shadow-config/src/lib.rs:2416-2449`），于是形成一条完全可达的 panic 路径。

**实证复现**（编译产物，全局层是唯一能写该安全键的层）：

```
$ printf '[features]\ncheckpointing = 3\n' > $HOME/.shadow/shadow.toml
$ shadow run go --json --fixture f.json
thread 'main' panicked at crates/shadow-cli/src/run.rs:1564:9:
checkpointing config resolves before gated_context: features.checkpointing: the value must be a boolean (true or false)
exit=101   # stdout 0 字节
```

对照：`memory.*`、`[flags]`、rules、resume 等误配都走 `fail(json, ...)` 出 `{"ok":false,...}` 并 exit 2（`tests/cli.rs:302` 的 `test_run_json_all_pre_turn_failures_emit_report` 正是钉这条不变量）。此处是唯一例外，且 `rpc`/`serve`/`interactive` 共用该工厂，一并中招。修复方向：在四个入口各加一行 `checkpointing_from_config(config)?` 预解析（与 `resolve_tool_limits` 同形），工厂内再保留兜底。

### CLI-2（P2）`--resume <标题>` 未实现（合约 192 明文要求）

spec 192「CLI 面」定案：`--resume` 有值应「按 `/resume` 同词法解析 UUID|标题」。实现里标题词法只存在于 TUI 宿主：

- `resolve_resume_arg`（`interactive.rs:1495`，UUID 精确 / 标题唯一命中 / 多命中开 picker）**唯一**调用点是 TUI 内 `/resume` 臂（`interactive.rs:4421`）。
- 启动面 `run`/`interactive` 直接取 `selection.session_id()` 原样注入：`run.rs:3133` `other => other.session_id().map(str::to_owned)`，`interactive.rs:181-190` 同形；随后 `seed_from_store` → `store.resume(id)` → `session_path` 的 `validate_session_id`（仅 `[A-Za-z0-9_-]`，`shadow-rollout/src/store.rs:2195`）。

**实证复现**（同一 store 内一个 UUID 会话被追加 `SessionTitleSet{title:"my pretty title",source:"user"}`）：

```
$ shadow run next --json --fixture f.json --resume 01a0cc28-…-…        # 按 UUID：exit 0，回放历史
$ shadow run next --json --fixture f.json --resume "my pretty title"    # 按标题：
{"error":"resume failed: session id my pretty title is not valid (allowed: [A-Za-z0-9_-])","ok":false}
```

即便标题只含 `[A-Za-z0-9_-]`（能被 `validate_session_id` 接受），也只会当成「文件名=标题」查找 → `not found`，永不命中标题。测试只覆盖 UUID 恢复（`tests/cli.rs`）。修复：启动面的 `ResumeSelection::Id(v)` 应过同一个 `resolve_resume_arg`（多命中 → interactive 预填 picker、run 明确报错），词法单源复用。

### CLI-3（P2）`run --json` 选择类失败 stdout 为空

模块自述与测试（`tests/cli.rs:302-303`）断言「`shadow run --json` 的每个 pre-turn 失败都在 stdout 出 `{"ok":false,...}`」。但两条**在选择阶段**的失败没有走 `fail()`：

```rust
// run.rs:3126-3129（--continue 无会话）
let Some(latest) = crate::interactive::continue_target(&summaries) else {
    err_out("shadow: --continue found no resumable session in this project");
    return ExitCode::from(2);
};
```

`lib.rs:371-374`（run 模式裸 `--resume`，返回 usage 错误）同形。**实证复现**：

```
$ shadow run hi --json --fixture f.json --continue   # exit 2, stdout 0 字节, 仅 stderr 提示
$ shadow run hi --json --fixture f.json --resume     # exit 2, stdout 0 字节
$ shadow run hi --json --fixture f.json --resume 01980b1a-…-…   # exit 1, stdout 有 {"ok":false,...} ✅
```

即「未知 id」会出 JSON，「无会话可选 / 缺值」不出——同为选择类失败却两套形态。现有测试只覆盖 provider/rules/sandbox/resume/empty 五条路径，恰好漏掉这两条。修复：选择类失败统一走 `fail(json, msg, 2)`。

### CLI-4（P2）rpc 中断标记不是类型化 `Event`

冻结协议 `docs/protocol/protocol.md`（事件流节）：「`agent.run` 的 `events` 数组**复用 `shadow-protocol` 的 `Event` 类型化契约**」，取消后 `agent.run` 返回 `{"ok":true,"events":[error/interrupted 标记]}`。`Event` 的序列化形状是 `{seq, ts, turn_id, kind:{"type":"error","kind":…,"message":…}}`（`shadow-protocol/src/event.rs:22-39` + `#[serde(tag="type")]`）。SDK 传输面构造的正是这个类型化标记（`shadow-sdk/src/harness.rs:352-362`）。而 CLI 面手搓：

```rust
// rpc.rs:770-776
fn interrupt_event() -> Value {
    json!({
        "turn_id": "interrupt",
        "kind": "error",                       // ← 字符串，不是嵌套 tagged 对象
        "error": { "kind": "interrupted", "message": "turn cancelled by user" },
    })                                         // ← 缺 seq / ts，payload 位置错误
}
```

**实证复现**（`printf '…cancel…\n…run…\n' | shadow rpc`）：

```
{"id":2,"jsonrpc":"2.0","result":{"events":[{"error":{"kind":"interrupted","message":"turn cancelled by user"},"kind":"error","turn_id":"interrupt"}],"ok":true}}
```

该元素无法被 `serde_json::from_str::<Event>` 反序列化（缺 `seq`/`ts`；`kind` 期望对象）。这既是**冻结 wire 契约漂移**（两个「共享」传输面形状不一致），又是**单源红线**（手搓 schema 复制 shadow-protocol）。本 crate 的单元测试还把错误形状钉死为断言：

```rust
// rpc.rs:1054
assert_eq!(value["result"]["events"][0]["error"]["kind"], "interrupted");
```

一致性套件 `shadow-sdk/conformance/cases.jsonl` 只覆盖 `cancel-accepted` 与 `inject-after-cancel-rejected`，未覆盖 pre-cancelled run 的 events 形状，故漂移查不出。修复：用类型化构造（`shadow_protocol::Event { … EventKind::Error { kind:"interrupted", … } }`）并同步改测试与一致性用例。

### CLI-5（P2）JSON-RPC 信封跨 crate 重复真源

`rpc.rs` 手写整套「请求解析 → id 回显 → `-32700`/`-32000` 映射 → 方法派发 → 响应组装」（`rpc.rs:483-733`），与 `shadow-sdk/src/rpc.rs:19-73` 的 `handle_rpc`（`shadow-sdk` 的公开 API，且 shadow-cli 已依赖 shadow-sdk）是同一份协议的**两份独立实现**。二者已漂移：SDK 侧无 batch / notification / `agent.compact` / `mcp.servers` / `agent.answer`，CLI 侧形状自改。协议文档称「官方仅维护 Rust 客户端（shadow-sdk）」，但服务端信封本该单源（`shadow-protocol` 或共享 helper）。属 AGENTS.md「wire schema 单源」红线族。

### CLI-6（P3）JSON-RPC 2.0 一致性缺口

**实证复现**：

```
$ printf '[]\n'          | shadow rpc   # 无任何输出（应回单个 -32600 Invalid Request）
$ printf '[1,2]\n'       | shadow rpc   # 无任何输出（应为每个非法元素回 -32600）
$ printf '{"jsonrpc":"2.0","id":1}\n' | shadow rpc
{"error":{"code":-32700,"message":"parse error"},"id":1,"jsonrpc":"2.0"}   # 合法 JSON 被当解析错误
```

`handle_batch`（`rpc.rs:446-476`）对空数组/非法元素直接 `None`；`handle`（`rpc.rs:484-505`）把「能解析但无 `method`」也归到 `-32700`。JSON-RPC 2.0 规范要求空批回一个 `-32600`、非法元素各回 `-32600`、`-32700` 仅用于 JSON 解析失败。**注意**：项目冻结文档只定义 `-32700`（非法 JSON）与 `-32000`（未知方法/操作失败）、且未定义批语义，故此条是「实现 vs JSON-RPC 2.0 规范」的对齐问题，而非项目合约漂移；`-32000` 代 `-32601/-32602` 是**文档明确授权**的，不算问题。

### CLI-7（P3）网页搜索配置失败的双前缀与不一致 JSON 前缀

```rust
// run.rs:1072
Err(error) => Err(format!("shadow: web search config error — {error}")),
```

该错误经 `fail(json, &e, 2)`（`run.rs:3198`），而 `fail` 在非 json 分支又加一次前缀：

```rust
// run.rs:2326-2329
err_out(format!("shadow: {message}"));
```

**实证复现**：

```
$ shadow run hi --fixture f.json
shadow: shadow: web search config error — `web.search.tavily.api_key_env` names environment variable `UNSET_XYZ` but it is unset
```

且 json 分支的 `"error"` 字符串带 `shadow: ` 前缀，而 `precheck_hooks` 路径刻意 `strip_prefix("shadow: ")`（`run.rs:3094`）——两条错误面口径不一致。

### CLI-8（P3）`unreachable!` 与注释自相矛盾

```rust
// run.rs:2026-2029
// a divergence (version skew) is a classified startup error here, never a silent re-label.
let Ok(event) = shadow_hooks::HookEvent::from_str(&entry.event) else {
    unreachable!("hooks_from_config validated the event name");
};
```

今日确实不可达（`shadow-config::resolve_hook_entry` 用同一 `from_str` 校验），但注释承诺「分类启动错误」，代码是 panic 族构造（生产段）。要么改成分类错误，要么改注释。

### CLI-9（P3）`discover_skills` 二次 `load_config()` 吞错

```rust
// interactive.rs:6846
let config = crate::run::load_config().ok();
let trusted = config.as_ref().is_some_and(shadow_config::Config::project_trusted);
```

同一文件在 effort 路径显式退役了完全相同的形态（`interactive.rs:741-744`：「a second `load_config()` here was both duplicate I/O and a TOCTOU window, and its `.ok()` would have masked contract-139's startup failure」）。此处重新引入：二次 I/O、二次读 `SHADOW_TRUST_PROJECT`，且在配置启动失败时静默降级为**不受信**（项目 skills/agents 被跳过，只剩 loader 通用提示，无配置诊断）。影响有限（`build_agent` 的 `precheck_hooks` 已解析过），但纪律不一致。

### CLI-10（P3）picker 过滤自造匹配器，违 spec 192 单源

```rust
// interactive.rs:1626
fn is_subsequence(needle: &str, haystack: &str) -> bool { … }
```

spec 192 定案句：「打字即子序列模糊过滤（**142 补全 fuzzy 单源复用**）」。单源是 `shadow_tui::complete::fuzzy_score`，且 `completion.rs:16` 已 import 它。当前语义等价（needle 已 `to_lowercase`，title 也 lower，见 `interactive.rs:1610-1619`），故纯属单源纪律违背，非行为 bug。

### CLI-11 / CLI-12（P3）诊断通道与事件字面量

- `run.rs:2070` 裸 `eprintln!` 是 `src/` 内唯一一处绕开 `err_out` 的诊断（虽仍在 stderr，不进 JSON stdout）。
- `run.rs:3721` / `interactive.rs:4232` 硬编码 `DreamStarted{trigger: "exit"/"manual"}`；单源是 `shadow_core::memory::DreamTrigger::as_str`（`shadow-core/src/memory/mod.rs:417-421`），且同文件 `run.rs:3650` 已用类型化 `DreamTrigger::Exit`——同文件内两种写法漂移。

### CLI-13（P3）`resolve_resume_arg` 文档与代码相违

注释（`interactive.rs:1489-1493`）称「id the summaries skipped — header-only, oversized — is NotFound」，但 UUID 分支 `match store.session_title(arg) { Ok(_) => Exact, Err(_) => NotFound }`。`SessionStore::session_title` 对超限文件返回 `Ok(None)`（`store.rs:1349-1358`）、对无标题/仅头文件也返回 `Ok(None)`，二者都落 `Exact`。即超限会话经 UUID 仍可 `Exact` 恢复，绕过了 194 的降级 picker 拒绝，最终以 `store.resume` 的原始错误呈现。无崩溃，但文档承诺错误。

### CLI-14（P3）信任门测试卫生

`tests/cli.rs:61,85` `.env("SHADOW_PROJECT_TRUST", "1")`：全仓 grep 该变量名**只出现在这两处**，生产读取的是 `SHADOW_TRUST_PROJECT`（`lib.rs:556`）——两次设置均为空操作。这两条测试因配置放在全局层（`$HOME/.shadow/shadow.toml`，不需信任）仍通过，但 `SHADOW_TRUST_PROJECT` 未被 `env_remove`，违反 AGENTS.md 的信任测试卫生（子进程继承会带来机器相关抖动；同文件 `reload_in` 在 `:778` 做对了）。

### CLI-15 / CLI-16 / CLI-17（P3）小项

- **CLI-15**：`rewind_choice_options` 产出的标签字面量（`interactive.rs:1785-1793`）与 `rewind_mode` 的匹配分支（`interactive.rs:1811-1817`）重复，`_ => Conversation` 兜底——标签文案一改，文件回退会被静默丢弃，无 round-trip 测试钉住。
- **CLI-16**：`run.rs:2597` 的 `if startup_profile.is_minimal()` 在函数早返回（`:2584`）之后，恒 false（死分支）；`run.rs:3206-3210` 先 `resolve_accepts_images(...)` 再用 `accept_images_override(...).err().unwrap_or_default()` 二次解析以「捞回」错误串，脆弱（当前唯一错误源是 `accept_images_override`，故尚可）。
- **CLI-17**：`LiveTurnFlusher::resync_from`（`interactive.rs:2319-2322`）`map_or(self.cursor, |e| e.seq + 1)`——空 pending 时把 `next_seq` 锚到 `cursor`，其后 `push(seq=cursor+1)` 会因 `seq != next_seq` 落 `skipped` 冻结中途持久化。两个 `Lagged` 调用点的快照是 producer mirror（lag 蕴含 `max > cursor`），故当前不可达；属防御性隐患，建议 `map_or(self.cursor + 1, …)` 或空态显式处理。

## 通过的检查项

- **生产代码纪律**：`src/` 生产段零 `unwrap()` / `todo!()` / `unimplemented!()`；零 file 级 `#![allow]`/`#![expect]`；item 级 `allow`/`expect` 均带 `reason`（如 `lib.rs:30-33,213-216`、`serve.rs:118-121`、`mcp_cmd.rs:48-51`、`rpc.rs:479-482`）。生产段唯二 panic 族构造即 CLI-1（可达 panic）与 CLI-8（unreachable）。
- **红线**：无 SQLite/嵌入式 DB、无向量/embedding/语义检索、无 Ollama/llama.cpp、无 Responses API；`Cargo.toml` 无违规依赖（`tests/workspace.rs::test_no_banned_deps` 钉死）。
- **单源（正面）**：系统提示拼装经 `compose_system_prompt`（`run.rs:2756`）单源；外部内容清洗走 core 单源；事件词表来自 `shadow-protocol`（`bash_exec_event`/`transient_error_event` 构造协议类型而非私有字符串）；provider 能力模型不直连厂商差异。
- **stdout/stderr 纪律**：成功路径、`--debug`、已测的每条 pre-turn 配置失败都恰好一行 JSON（0/1 个 `\n`）；非 json 模式 stdout 只出 assistant 文本，`turn completed` 等在 stderr（实证）。
- **装配单源与分类失败**：`config`/`doctor`/`reload`/`audit`/`mcp`/`run`/`rpc`/`serve` 均经 `precheck_hooks`/`load_config` 收口；provider/limits/rules/sandbox/resume/memory/compaction/flags 误配均出分类错误并 exit 2（CLI-1 的 `checkpointing` 是唯一漏网）。
- **`--minimal`（205）**：`config/doctor/reload/audit/mcp` 显式拒绝并 exit 2；`serve` 接受；**`rpc` 接受但当前无穿层消费者**——这是 spec 205「实现期修订二/三」**明文授权**的骨架行为（`fold_startup_profile` 折叠到达 rpc 调用、无会话文件故无头面），`test_minimal_rpc_folds_with_zero_persistence` 的注释亦说明。**勿当缺陷修**。
- **安全与信任**：`--no-approve` 单一接线 `PermissionModel::set_no_approve`（`lib.rs:455-467`）；serve 固定 `no_approve=false`（远端非操作者终端）；项目信任默认不信任、`SHADOW_TRUST_PROJECT` 为唯一开关；`config --init` / `audit` 用 `symlink_metadata` 防悬空符号链接跟随且不覆盖既有文件。
- **平台门控**：`libc` 全部 `#[cfg(unix)]`；`pty_e2e.rs` 整文件 unix 门控；`completion::global_skills_dir` 分 windows/unix 且无 HOME 时返回 `None`（绝不 CWD 相对回退）。
- **TUI 只渲染**：picker/rewind/fork/title/装载决策全在 shadow-cli，`shadow-tui` 只被投影为 `Model` 与 `Renderer::draw`。
- **入口接线完整性**：三种会话模式 + serve/audit/mcp/config/doctor/reload 均在 `dispatch` 可见；无「crate 零反向依赖未接线」断层。
- **验证**：`cargo test -p shadow-cli` **655 passed / 0 failed**（lib 536、cli 37、cli_contract 1、config_init 4、invariant_guards 40、pty_e2e 29、workspace 8）；`cargo clippy -p shadow-cli --all-targets` 零警告；`cargo fmt -p shadow-cli -- --check` 干净；`agent-spec lifecycle --code crates/shadow-cli specs/shadow-009-cli-modes.spec.md` **6/6 pass**。

> 说明：一次与 `cargo clippy` 并发的 `cargo test -p shadow-cli` 出现 lib 套件 535 通过 / 1 失败；随后 13 次串行重跑全绿，未能定位到具体用例（疑为并发资源竞争下既有的 sleep/Instant 计时敏感用例抖动，如 `interactive.rs` 内多处 `tokio::time::sleep` 断言）。列为**未决观察**，建议后续单独排查是否需放宽计时常量。

## 建议优先级

1. **CLI-1（P1）**：四个入口各加 `checkpointing_from_config(config)?` 预解析（与 `resolve_tool_limits` 同形），工厂内 `expect` 只作再武装；补一条 `--json` 出 report 的回归测试（覆盖 `[features]` 误配）。
2. **CLI-2（P2）**：把启动面 `ResumeSelection::Id(v)` 接入 `resolve_resume_arg`（词法单源），补 `--resume <标题>` 的 run/interactive 集成测试（含多命中、未知标题）。
3. **CLI-3（P2）**：选择类失败统一走 `fail(json, …)`，扩展 `test_run_json_all_pre_turn_failures_emit_report` 覆盖 `--continue` 空 store 与裸 `--resume`。
4. **CLI-4（P2）**：`interrupt_event` 改类型化 `Event` 构造，同步 `rpc.rs:1054` 断言与 `conformance/cases.jsonl` 增一条 pre-cancelled run 用例。
5. **CLI-5（P2）**：评估把 JSON-RPC 信封抽到单源（`shadow-protocol` 或共享 helper），CLI 与 SDK 共用一个派发内核；至少消除已漂移字段。
6. **CLI-6/7/8 收尾**：批处理补 `-32600`、`method` 缺失改 `-32600`；去掉双 `shadow:` 前缀并统一 JSON 错误前缀；`unreachable!` 改分类错误或订正注释。
7. **CLI-9..17**：单源复用（fuzzy_score / DreamTrigger::as_str / rewind 标签 / 去掉二次 `load_config`）、诊断通道统一（去裸 `eprintln!`）、测试卫生（`SHADOW_TRUST_PROJECT` + `env_remove`）、死分支与重复解析清理、`resync_from` 空态加固。
8. **存疑项**：并发下的单次 lib 失败与 CLI-17 不可达路径，建议各留一条针对性测试后再判定。
