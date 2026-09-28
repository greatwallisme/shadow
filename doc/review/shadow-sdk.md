# 审核报告：shadow-sdk

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-27 |
| 审核方式 | 静态审查（逐行读码 + 全仓 grep 调用点/依赖 + 与 `docs/protocol/protocol.md`、合约 022/032/034/189 对照；**未跑编译/测试**——工作树有其它 agent 在途改动，遵守只读约定） |
| crate 规模 | 1212 LOC（`src/lib.rs` 60 + `src/rpc.rs` 76 + `src/conformance.rs` 167 + `src/harness.rs` 623 + `src/bin/rpc_demo.rs` 51 + `tests/sdk.rs` 235） |
| 依赖位置 | 依赖 `shadow-config / core / execpolicy / protocol / provider`；被 **`shadow-cli`（`src/serve.rs` 经 `from_assembled`）** 与 **`shadow-server`（`src/driver.rs`）** 生产消费 |
| 合约 | `specs/shadow-022-sdk.spec.md`（6 场景）+ `docs/protocol/protocol.md`（022 交付物）；关联 `032/034/076/110/118/128/147/148/158/162/181/189` |
| 需求追溯 | `knowledge/requirements/req-shadow-017.md`（双轨 SDK / 协议文档 / Rust 官方客户端 / conformance 套件） |
| 审核范围 | `crates/shadow-sdk/**` 全部源码/测试/`conformance/cases.jsonl`/`CLAUDE.md` + `docs/protocol/protocol.md` + `crates/shadow-cli/src/rpc.rs`、`crates/shadow-server/src/driver.rs` 消费面 + `shadow-contract` 冻结面 |

## 结论

Track A（进程内 `AgentHarness`）是**生产关键路径**（`shadow-server` 的 serve driver 与 CLI `serve` 都靠它），代码本身干净：无 `unwrap`/`todo`/`unsafe`/占位，装配统一走 core 单点 `wire_runtime_capabilities(_tuned)`，prompt 基线走 `compose_system_prompt` 单源，与 110/118/144/147/148/158 的接线都对得上，未发现会掀翻回合的正确性缺陷。

问题**集中在 Track B（进程外协议面）及其合约声明**：SDK 自称「`shadow rpc` 说的同一协议」（`src/lib.rs:8`）与「Rust 官方客户端」（`protocol.md:3`），但它的 `handle_rpc` 只是冻结 v1 协议的一个**残编子集**，且与 CLI 的 `shadow rpc` 是**两份各自维护的实现、无单源**，已经实测漂移；而作为「SDK 类型表面守护」被点名的 conformance 套件（`shadow-contract/src/versioning.rs:19`）既**覆盖不到缺的那些方法**、也**从未对照真实的 `shadow rpc` 跑过**。此外有若干 doc/合约与实现不符（SandboxGate 声明、`Session/HookRegistry` 承诺、`Surface::Sdk` 冻结登记缺失）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| SD-1 | **P2** | Track B handler 只实现 5/9 方法与 0 通知、无批请求，自称「`shadow rpc` 同一协议」为假；两份 dispatch 实现无单源已漂移 | `src/rpc.rs:42-65` vs `shadow-cli/src/rpc.rs:519-771` |
| SD-2 | **P2** | 官方 conformance 套件既覆盖不到上述缺口、断言又弱（不验 `ok`/`jsonrpc`），且从未跑真实 `shadow rpc`——被点名的「SDK 守护」落空 | `src/conformance.rs:80-146`、`conformance/cases.jsonl`、`shadow-contract/src/versioning.rs:19` |
| SD-3 | P3 | 取消中断标记的 wire 形状两传输面不一致：SDK 是合法 `Event`，`shadow rpc` 是非 `Event` 的裸对象；`protocol.md` 承诺的同一 `Event` 契约被破坏 | `src/harness.rs:395-407` vs `shadow-cli/src/rpc.rs:812-818` |
| SD-4 | P3 | JSON-RPC 2.0 通知语义分歧：SDK 对无 `id` 请求回响应，`shadow rpc` 不回 | `src/rpc.rs:18-75` vs `shadow-cli/src/rpc.rs:531-534` |
| SD-5 | P3 | `inject` after cancel 的错误文本与 `protocol.md` 钉定的不一致（SDK 多出 `harness error: ` 前缀） | `src/harness.rs:15` + `src/rpc.rs:46-49` vs `protocol.md:115` |
| SD-6 | P3 | `handle_rpc` 结构上无法表达 `protocol.md` 的「即时取消/混合分发」（合约 189）：`agent.run` await 期间读不到 `agent.cancel` | `src/rpc.rs:18,51` |
| SD-7 | P4 | 「SDK 类型表面受 034 冻结、由 conformance 守护」不成立：`shipped_changelog` 无任何 `Surface::Sdk` 登记，套件只盖 wire 不盖 Rust API | `shadow-contract/src/versioning.rs:19`、`shipped_changelog()`、`CLAUDE.md` |
| SD-8 | P4 | 合约 022 决策承诺公开 `Session`/`HookRegistry`/`ToolRegistry`，SDK 实际只暴露 `AgentHarness` + `ToolContext` | `specs/shadow-022-sdk.spec.md` 已定决策 vs `src/lib.rs:18-24` |
| SD-9 | P4 | `CLAUDE.md` 称「SDK 入口同样过 SandboxGate」与实现不符：`gated_context` 只挂权限门，sandbox 恒 `None` | `crates/shadow-sdk/CLAUDE.md:18` vs `src/lib.rs:26-40` |
| SD-10 | P4 | `start()` doc 与实现不符；`interrupt_event()` 伪造 `seq: 1`；`new_with_limits` 的 `# Panics` 漏掉空注册表 panic | `src/harness.rs:376-380,395-407,125-186` |
| SD-11 | P4 | `"官方 Rust 客户端"` 名实：crate 内无任何「客户端」——只有服务端 dispatch 参考 + 套件，无连接/收发面 | `protocol.md:3`、`src/lib.rs:5-10` |

## 详细发现

### SD-1（P2）Track B handler 是 v1 协议残编，且与 `shadow rpc` 二分无单源

`docs/protocol/protocol.md` 列了 9 个方法（`ping` / `agent.inject` / `agent.run` / `agent.cancel` / `agent.reset` / `agent.compact` / `agent.answer` / `mcp.servers`）——其中只有 `agent.answer` 一行（`protocol.md:49`）注明「**仅 shadow rpc 传输面实现**」，`agent.compact`（`:48`）与 `mcp.servers`（`:50`）**没有任何 rpc-only 标注**，等于声明这两个方法属于通用契约、任何合规实现（含官方 Rust 客户端 `shadow-sdk`）都应提供。

实际 `src/rpc.rs:42-65` 只实现 5 个方法：`ping` / `agent.inject` / `agent.run` / `agent.cancel` / `agent.reset`。对照 `shadow-cli/src/rpc.rs:519-771` 的真实 `shadow rpc`，缺：

- `agent.compact`（CLI `rpc.rs:730` 有：手动压缩回合）；
- `mcp.servers`（CLI `rpc.rs:764` 有：MCP 接线报告）；
- **批请求**（顶层数组，`protocol.md:64`「批请求整体排队，批内元素串行」；CLI `handle_batch`（`rpc.rs:482`）有）——SDK 把合法批请求当解析错误；
- **全部通知面** `agent.question` / `agent.debug`。

漂移方向是结构性的：SDK 的 `handle_rpc` 与 CLI 的 `handle` 是同一份信封代码（`parsed → (id, method, params)`、`method.is_empty() → -32700`、`Ok→result / Err→-32000`）在两个 crate 里各抄一份，方法表没有单源（既不在 `shadow-protocol`，也无共享常量表）。项目红线要求「wire schema / 跨 crate HTTP 在 `shadow-protocol` 单源」，此处按 `src/rpc.rs:3` 自己声明的「与 `shadow rpc` 同一 wire contract」已经失守——两份实现各写各的，缺的三个方法就是漂移证据。

**建议**：二选一并落地——
1. 真单源：把 JSON-RPC 方法表与信封逻辑收进 `shadow-protocol`（或一个共享 `shadow-rpc` 模块），CLI 与 SDK 都调用它，`handle_rpc` 退化为薄封装；或
2. 诚实收窄：在 `protocol.md` 把 `agent.compact` / `mcp.servers` / 批请求也标为「仅 `shadow rpc` 传输面」，并在 `src/lib.rs`/`src/rpc.rs` 的 doc 明确「SDK handler 是 v1 的**子集**参考」，删掉「`shadow rpc` 说的同一协议」的等号措辞，同时补一条守卫（SDK 方法表 ⊆ protocol.md 方法表，缺项必须有 rpc-only 标注）。

无论哪条，`src/lib.rs:8`（"the JSON-RPC 2.0 protocol over stdio that `shadow rpc` speaks"）这句必须归真——它不是同一份实现。

### SD-2（P2）conformance 套件发现不了 SD-1 的漂移，且被点名的守护落空

`shadow-contract/src/versioning.rs:19` 把 `Surface::Sdk` 的守护明确指向「the SDK conformance suite (contract 022, shadow-sdk)」，`shadow-cli` 的 `doctor` 也打印「sdk guarded by the sdk conformance suite」（`crates/shadow-cli/src/lib.rs:1145`）。但：

1. **覆盖缺口**：`conformance/cases.jsonl` 9 条用例只涉及 `ping` / `agent.inject` / `agent.run` / `agent.cancel` / `agent.reset`。`agent.compact` / `agent.answer` / `mcp.servers` / 通知 / 批请求 0 覆盖——SDK 上那些方法的缺失不会让套件变红，正是「守护盲区」。
2. **断言强度弱**：`ExpectedOutcome::Result`（`src/conformance.rs:126-146`）只检查响应里有 `result`、且可选的 `result_field` 存在；**不验 `result.ok` 的值、不验 `jsonrpc == "2.0"`**。一个把每个请求都回成 `{"result":{}}` 的实现能通过全部 `expect:"result"` 用例（现有的 `test_protocol_drift_rejected` 只造了「全成功」漂移，所以恰能测出，但测不出更细的字段漂移）。
3. **从不跑真实传输**：全仓 `default_suite` 只在 `crates/shadow-sdk/tests/sdk.rs:167,180` 出现，跑的是 `shadow-sdk-rpc-demo` 这个 scripted 子进程，**从未对 `shadow rpc` 二进制跑过**。也就是说「官方一致性套件」无法发现真实传输面（`shadow-cli/src/rpc.rs`）与规范漂移；CLI 自己的 `test_rpc_over_stdio` 只发一个 `ping`。SD-3/SD-4 恰好是这类真实传输漂移，而套件与 CLI 测试都放过了。
4. 另外，fixture 与 `protocol.md` 方法表之间**没有任何同步守卫**：往文档加一个方法（或删一个）不会让任何测试变红。

**建议**：
- 给 `cases.jsonl` 补齐 `agent.compact`（可断言 result 含 `events`）、`mcp.servers`（断言 `result_field: "servers"`）、以及 **cancel→run 的中断标记 case**、批请求 case、无 `id` 通知 case；
- 强化 `ExpectedOutcome`（新增 `ok: bool` 断言与 `jsonrpc` 校验，或至少校验 `result.ok`）；
- 关键：**让 CLI 的一个集成测试用同一个 `cases.jsonl` 去驱动真实 `shadow rpc` 子进程**（或在 `shadow-cli/tests` 里对这些方法跑同一对照），否则 §术语「语言无关一致性套件」只证明了 demo 自洽。

### SD-3（P3）取消中断标记的 wire 形状两传输面不一致

`protocol.md:100`：「`agent.run` 的 `events` 数组复用 `shadow-protocol` 的 [`Event`] 类型化契约」；`:63`：cancel 语义「与 SDK 传输面一致」。

- SDK 侧：`src/harness.rs:395-407` 的 `interrupt_event()` 返回**真正的 `Event`**（`seq`/`ts`/`turn_id`/`kind: Error{kind:"interrupted"}`/`origin`），经 `json!` 序列化为 `{"seq":1,"ts":...,"turn_id":"interrupt","type":"error","kind":"interrupted","message":"turn cancelled by user"}`。
- CLI 侧：`shadow-cli/src/rpc.rs:812-818` 的 `rpc` 版 `interrupt_event()` 返回**手搓的裸对象** `{"turn_id":"interrupt","kind":"error","error":{"kind":"interrupted","message":"turn cancelled by user"}}` —— 无 `seq`、无 `ts`、无 `type` 判别字段，它不是 `Event`。

`shadow-cli/src/rpc.rs:1140`（`test_rpc_post_cancel_semantics_match_protocol`）甚至把这个**错误形状钉死在测试里**（`value["result"]["events"][0]["error"]["kind"]`），所以它是被刻意维持的，而非偶发。后果：一个把 `events` 反序列化为 `shadow_protocol::Event` 的语言无关客户端，在 `shadow rpc` 上 pre-cancelled run 会解析失败；而同一用例在 SDK handler 上能通过。`protocol.md` 的「两传输面一致」为假，且没有任何 conformance case 覆盖 cancel→run（见 SD-2）。

**建议**：以 SDK 的合法 `Event` 形状为准，把 CLI 的 `interrupt_event()` 换成构造真 `Event`（内部复用共享构造函数），更新 CLI 测试断言为 `Event` 形状；补一条 conformance case（cancel 后 run，断言 events[0] 是 `type:error` 且含 `interrupted`）。这样 SD-3 才会被守护。

### SD-4（P3）JSON-RPC 2.0 通知语义：SDK 回、`shadow rpc` 不回

`src/rpc.rs:18-75` 对任何行都产出响应字符串。对无 `id` 的通知（如 `{"jsonrpc":"2.0","method":"ping"}`），`id` 取到 `None`，最终回 `{"jsonrpc":"2.0","id":null,"result":{...}}`。JSON-RPC 2.0 规定通知**不得被应答**；`shadow rpc` 正是这么做的（`shadow-cli/src/rpc.rs:470-477` `process_single` 检测无 `id` 后返回 `None`，不写响应）。

SDK 自称「JSON-RPC 2.0 protocol handler」（`src/rpc.rs:1`），却违反其通知语义，且与 `shadow rpc` 分歧。`protocol.md` 没写通知语义（只写 `agent.question`/`agent.debug` 是无 `id` 的出站通知），所以这属于「文档缺口 + 实现分歧」双重问题。SDK 的公开签名 `handle_rpc(...) -> String`（非 `Option<String>`）本身就无法表达「不应答」——要修得先把签名改成 `Option<String>`（这是 **`Surface::Sdk` 冻结面**上的破坏性变更，按 034 需登记，见 SD-7）。

### SD-5（P3）`inject` after cancel 错误文本与文档钉定义不一致

`protocol.md:115` 明确钉定：`agent.inject` 返回 `-32000` 错误，文本为 ``cannot inject after cancel; call reset first``。`shadow rpc` 逐字返回该文本（`shadow-cli/src/rpc.rs:553`）。

SDK 侧：`harness.inject` 在 cancelled 时返回 `SdkError::Operation("cannot inject after cancel; call reset first")`（`src/harness.rs:347-352`），而 `SdkError::Operation` 的 `Display` 是 `"harness error: {0}"`（`src/harness.rs:15`）；`handle_rpc` 的 `agent.inject` 走 `.map_err(|e| e.to_string())`（`src/rpc.rs:46-49`），于是线上文本变成 `harness error: cannot inject after cancel; call reset first`。依赖错误文本匹配的客户端（协议把文本钉进文档就是这个用途）会在两个传输面之间看到不同结果。conformance 只查 `code:-32000`，所以套件照绿。

**建议**：`handle_rpc` 的错误面按 `SdkError` 变体映射到协议文本，或让 Operation 的 Display 在 RPC 出口剥掉 `harness error: ` 前缀（根因是「库错误语义」与「协议错误文本」被同一条 Display 承担）。

### SD-6（P3）`handle_rpc` 无法表达 `protocol.md` 的即时取消/混合分发

`protocol.md:56-65`（合约 189）规定：状态方法串行排队，`agent.cancel` / `agent.answer` 是**即时臂**——读入即处理，不排队、不取 agent 互斥，使回合 park/运行中也能即时取消；SDL/`shadow rpc` 用「读者任务 + 有序队列 + 独立 `CancelHandle`」实现。

SDK 的 `handle_rpc(&mut AgentHarness, line)`（`src/rpc.rs:18`）在 `agent.run` 分支 `harness.start().await`（`src/rpc.rs:51`）期间**独占持有 `&mut harness`**，Rust 借用保证调用方无法在同一 harness 上并发调用 `cancel()`，因此**没有办法把 `agent.cancel` 请求送进来**——SDK 的 handler 结构上只支持「run 打完再读下一行」。这也顺带说明 `src/rpc.rs:53` 的 `Err(SdkError::Interrupted)` 分支为什么在协议路径上基本不可达：只有嵌入方**事先**取到 `agent_ref().cancel_handle()` 之类带外句柄才可能触发。

`protocol.md:63` 却写「与 SDK 传输面一致」。要么 SDK handler 被定位为「教学级子集、不支持混合分发」并写明，要么实现要重构为「run 在 spawned task、cancel/answer 在读者侧」的混合分发（与 CLI 同构）。当前 doc 的等号是错的。

### SD-7（P4）`Surface::Sdk` 的冻结与守护声明不成立

`crates/shadow-sdk/CLAUDE.md` 写「SDK 类型表面受 shadow-034 契约冻结，破坏性变更须版本化登记」；`shadow-contract/src/versioning.rs:19` 写 `Surface::Sdk` 的守护是「SDK conformance suite」；`doctor` 也如此打印。

事实：
- `shipped_changelog()`（`shadow-contract/src/versioning.rs`）里 `Session` / `Cli` / `Config` 各有 v1 基线，**没有任何 `Surface::Sdk` 条目**——尽管同文件模块文档说「every surface's ledger starts there [v1]」。`Surface::Sdk` 全仓只在 `versioning.rs` 定义处出现，无消费者、无断言。
- conformance 套件守的是 **wire 行为**（JSON-RPC 响应），与 **Rust 类型表面**（`AgentHarness` 的 pub 方法/签名）毫无关系。所以 SD-4 里提到的「`handle_rpc` 改签名是破坏性变更」在现有守护下**不会触发任何失败**。

**建议**：二选一——(a) 新增 SDK 类型表面的结构守卫（例如对关键 pub 项签名做快照/计数断言），并在 `shipped_changelog` 注册 `Surface::Sdk` v1 基线；(b) 若认定 SDK 类型表面不予冻结，则删掉 `CLAUDE.md`/`versioning.rs`/`doctor` 三处的「冻结/守护」声明，改为如实描述（conformance 只守 wire）。

### SD-8（P4）合约 022 承诺的公开类型与实现不符

`specs/shadow-022-sdk.spec.md` 已定决策：「(A) 进程内 Rust 库，公开 `AgentHarness` / `Session` / `ToolRegistry` / `HookRegistry` 与类型化事件流 API」。

`src/lib.rs:18-24` 实际只 re-export：`ConformanceCase/Suite/ExpectedOutcome/SuiteReport/default_suite`、`AgentHarness/SdkError`、`handle_rpc`，外加 `shadow_core::tools::ToolContext`。**没有** `Session`、`HookRegistry`、`ToolRegistry`（`Session` 类型在 shadow-core 里也不存在；`HookRegistry` 在 `shadow-hooks`，SDK 未依赖该 crate 也未 re-export）。使用方要拿 `ToolRegistry`/`HookRegistry` 必须直接依赖 `shadow-core`/`shadow-hooks`。

**建议**：要么 SDK re-export 这些类型（`pub use shadow_core::tools::ToolRegistry;` 等，作为「官方库门面」），要么把 spec 决策行改成与实现一致的措辞（例如「公开 `AgentHarness` 与类型化事件流；工具/钩子注册表经 `shadow-core`/`shadow-hooks` 使用」）。不要让 MUST 级决策停在纸面。

### SD-9（P4）`SandboxGate` 声明与实现不符

`crates/shadow-sdk/CLAUDE.md:18`：「SDK 入口同样过 SandboxGate / 权限管道（032 全入口接线不变量）」。

`src/lib.rs:26-40` 的 `gated_context_with_model` / `gated_context` 只 `with_permission(PolicyGate)`，**不挂 SandboxGate**；`ToolContext.sandbox` 保持 `None`，要靠嵌入方自行 `with_sandbox`（`src/lib.rs:35` doc 也承认这点）。对照 CLI 的单一装配工厂 `crate::run::gated_context`（`shadow-cli/src/run.rs:1457`，`:1471` 显式 `context.sandbox = sandbox`）。032 的默认决策是「默认本地子进程直连」，所以默认行为等价，但 CLAUDE.md 的「同样过 SandboxGate」把「权限管道」与「沙箱门」混为一谈，措辞过头。

**建议**：把该行改为「SDK 入口与 CLI 同样过**权限管道**；沙箱路由由嵌入方经 `with_sandbox` 附加（默认 `local_direct` 等价于不挂）」。

### SD-10（P4）文档/常量细节三则

1. `src/harness.rs:372-380` `start()` 的 `# Errors` 写「Returns `SdkError::Interrupted` when the turn was cancelled」；但 `self.cancelled` 分支实际返回 `Ok(vec![interrupt_event()])`，只有带外取消才走 `Err(Interrupted)`。措辞应区分「pre-cancelled → Ok(marker)」与「in-flight cancel → Err(Interrupted)」。
2. `src/harness.rs:395-407` `interrupt_event()` 硬编码 `seq: 1`。`protocol.md` 定义 `seq` 为「会话文件内的单调追加序」。该方法 `#[must_use]` 且公开，嵌入方（如 serve 的持久化路径）若把该事件追加进已有序号的会话，会产生 **seq 重复/非单调行**。至少应把 `seq`/`turn_id` 的「合成事件」语义写进 doc（或改为不对外暴露的构造）。
3. `src/harness.rs:125-186` `new_with_limits` 的 `# Panics` 只写了「窗口下限」panic；但同函数末尾 `assemble_default_prompt`（`:188-222`）在空注册表时也会 panic（`:221`）。应在 `# Panics` 补齐。

### SD-11（P4）「官方 Rust 客户端」名实

`protocol.md:3`：「语言无关……官方仅维护 Rust 客户端（`shadow-sdk`）」。但 `shadow-sdk` 内部**没有任何「客户端」实体**：`AgentHarness` 是进程内嵌库，`handle_rpc` 是**服务端 dispatch**（吃一行请求、吐一行响应），`ConformanceSuite` 是校验驱动。真正「说这个协议」的产品实现是 `shadow-cli/src/rpc.rs`（服务端）。即：REQ-017 的「进程外协议客户端」交付面名义存在、实体缺位——没有连接管理、没有 stdio/WS 收发、没有请求-响应关联的客户端库。

**建议**：要么补一个最小的 Rust 协议客户端（spawn `shadow rpc` + 读写 JSONL + id 关联），要么把 `protocol.md`/`CLAUDE.md` 的「官方客户端」措辞改为如实（「官方 Rust 参考实现：进程内库 + 服务端 dispatch 参考 + 一致性套件」），并把「进程外协议客户端」的交付落点指向 `shadow rpc`。

## 观察项（非缺陷，留档）

- `src/rpc.rs:53` 的 `Err(SdkError::Interrupted) => { "ok": false, "interrupted": true }`：与 `shadow rpc`（`shadow-cli/src/rpc.rs:669`）形状一致，但两者都**省略 `events` 字段**，而 `protocol.md:114` 括注「事件流含 error/interrupted 标记」。因两实现一致且该臂在 SDK 协议路径近乎不可达，不单列；若将来补齐取消面 conformance case，需一并定夺 `ok:false` 时的 events 语义。
- `src/conformance.rs:132-134` `default_suite()` 用 `.expect("embedded fixtures are valid")`：`include_str` 是编译期常量，panic 面可接受；但 `from_jsonl` 有 `Result`，`default_suite` 却吞掉错误——仅风格提示。
- `conformance/cases.jsonl` 的用例是**有状态串联**（`cancel-accepted` 之后的 `inject-after-cancel-rejected` 依赖前序状态）。对语言无关客户端而言，应明确「套件必须在同一会话上下文、按行序运行」，否则客户端可能按单例重置而误判——doc 未写。
- `src/bin/rpc_demo.rs`：scripted provider 只有 1 个回合，跑第二次 `agent.run` 会落到 provider 耗尽路径；作为 demo 可接受，但它同时是 SD-1/SD-2 里「唯一被套件驱动的服务端」，demo 与真实传输的能力差正好掩盖了漂移。

## 建议处置顺序

1. **SD-1/SD-2（P2）**：先定夺 Track B 的定位——「真单源」还是「诚实子集」。这是其余 Track B 项的总开关（选子集则 SD-3~SD-6 变成「把 CLI 拉回契约」的独立修复；选单源则一并收口）。
2. **SD-3（P3）**：修 CLI 的中断标记为合法 `Event` + 补 conformance case（跨 crate，但 `protocol.md` 是 022 交付物，属本合约修订范围）。
3. **SD-7/SD-8/SD-9（P4）**：合约/doc 归真批（`versioning.rs`、`CLAUDE.md`、`specs/shadow-022` 决策行、`doctor` 文案）。
4. **SD-4/SD-5/SD-6/SD-10/SD-11（P4）**：按定位定夺后的收尾（签名变更须与 SD-7 的冻结登记配对）。

## 验证边界（诚实声明）

本次为**只读静态审查**：未执行 `cargo build/test/clippy/fmt`，未运行 `shadow rpc` 或 `shadow-sdk-rpc-demo` 做实测；SD-3/SD-4/SD-5 的形状差异均由逐行读码 + 现有测试断言（`shadow-cli/src/rpc.rs:1146`）交叉确认。工作树存在其它 agent 在途改动（`specs/shadow-012/033/081/089/161/183/186.spec.md` 与未跟踪 `doc/review/spec.md`），未触碰。
