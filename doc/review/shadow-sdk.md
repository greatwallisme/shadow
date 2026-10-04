# 审核报告：shadow-sdk（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码/测试/契约 + 旧 finding 逐条复核 + 消费面核对；未跑 cargo） |
| crate 规模 | 3298 LOC / 8 个 `.rs`（`harness.rs` 660 + `client.rs` 407 + `conformance.rs` 276 + `rpc.rs` 234 + `lib.rs` 80 + `bin/rpc_demo.rs` 52 + `tests/sdk.rs` 1334 + `tests/sdk_surface.rs` 255；另 `conformance/cases.jsonl` 19 例、`CLAUDE.md`、`Cargo.toml`） |
| 依赖位置 | 依赖 `shadow-config / core / execpolicy / hooks / protocol / provider`（+ `serde/serde_json/thiserror/tokio/chrono`）；被 `shadow-cli`（`src/serve.rs:591,697` 经 `from_assembled`；`tests/cli.rs:1649` conformance 真机驱动 + `RpcClient`）与 `shadow-server`（`src/driver.rs:260,324,465-469`）生产消费；dev-dep `shadow-contract`（`tests/sdk_surface.rs` 读 034 台账） |
| 参照合约 | 022（SDK 本体/协议文档）、034（冻结台账）、189（混合分发）、027（compact）、076（单提示提交入口）、110/118（装配与执行上下文）、128（ssh 注入）、147/148（session limits）、158（提示基线）、162（serve driver）、181（图片提交）、232（附加目录） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未审 `shadow-webui`/`shadow-tui` 对 SDK 的任何间接消费（grep 显示为零）；未逐条核对 spec 022 lifecycle skip 详情 |

## 0. 结论摘要

旧报告（2026-09-27）的 **11 条 finding 在 2026-09-28 那轮「wire 单源 + serve + client + 034 落地」修复中基本全数清偿**：Track B 不再是残编——`shadow_protocol::rpc` 成为信封/词表/错误码/钉定文本/应答策略的唯一真源，SDK 的 `handle_rpc`、`serve` 与 CLI 的 `shadow rpc` 都退化为薄消费；conformance 从「9 例 scripted demo 自洽」升级为「19 例 + `jsonrpc`/`ok`/`silent` 断言 + 真机 `shadow rpc` 驱动 + 两轴适用面」；中断标记、通知语义、inject 文本、`Option<String>` 签名、`serve` 混合分发、`Surface::Sdk` v1-v3 台账、`RpcClient` 客户端实体均落地。**本轮未发现 P1/P2**：无契约违反、无崩溃、无数据错误，wire 单源与冻结面红线均守住。

新问题集中在「**声明与实现的最后一里**」与「**除零散边角**」：`serve` 参考面与 `shadow rpc` 在空行处理上漂移（而协议文档称二者同语义）；`AgentHarness` 的 `submit_prompt` 系绕过 `inject` 的取消守卫；`RpcClient` 的 teardown/超时无兜底；034 结构守卫对「签名冻结」的覆盖小于其自述；另有未用依赖、入站版本不校验、pending 槽泄漏等卫生项。均为 P3/P4。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| N-1（新） | P3 | `serve` 不跳过空行/纯空白行，答 `-32700`；`shadow rpc` 与 `rpc_demo` 静默跳过——协议文档称两传输面同语义 | `src/rpc.rs:184-192` vs `shadow-cli/src/rpc.rs:575` |
| N-2（新） | P3 | `submit_prompt`/`submit_prompt_with_images` 绕过 `inject` 的 post-cancel 守卫，SDK 单提示入口取消语义自相矛盾 | `src/harness.rs:294,308` vs `358-368` |
| N-3（新） | P3 | `RpcClient::close` 无界 `child.wait()`，无 kill/超时兜底；子进程卡在退出汇演则永久悬挂且 reader 未收停 | `src/client.rs:283-297` |
| N-4（新） | P3 | 034 结构守卫自述「签名改即红」，实际只对少数 pub 面做了签名钉；`ConformanceSuite::run`（spec 明列 v2 变更）等零签名钉 | `tests/sdk_surface.rs:31-104` vs `170-206` |
| N-5（新） | P4 | `shadow-sdk` 声明依赖 `chrono`，全 crate 无任何 `chrono::` 引用（死依赖） | `Cargo.toml:24` |
| N-6（新） | P4 | 入站请求从不校验 `jsonrpc == "2.0"`；缺 `jsonrpc`/`1.0` 的请求照样被接受并执行 | `shadow-protocol/src/rpc.rs:195-207,241-249` |
| N-7（新） | P4 | `RpcClient` 请求被超时/取消（future drop）时 pending 关联槽泄漏，直到回复到达或 `close()` | `src/client.rs:138-176` |
| N-8（新） | P4 | `protocol.md` ↔ `RPC_METHODS` ↔ `cases.jsonl` 无任何同步守卫（SD-2 残留第 4 点） | 全仓无 `protocol.md` 守卫测试 |
| N-9（新） | P4 | `serve` 参考面无任何生产消费者，也无真机/跨进程一致性覆盖（仅 in-process scripted provider） | `src/rpc.rs:152`；全仓 `shadow_sdk::serve` 仅测试 |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据 |
| --- | --- | --- | --- |
| SD-1 | Track B handler 残编、两份 dispatch 无单源已漂移 | **已修复** | 词表单源 `shadow-protocol/src/rpc.rs:83-120`（8 方法，Shared/RpcOnly 标注）；SDK `src/rpc.rs:82-121` 的 `dispatch_method` 只实现 Shared 面；`mcp.servers`/`agent.answer` 在文档标「仅 shadow rpc」`docs/protocol/protocol.md:58-59`；CLI 同消费 `shadow-cli/src/rpc.rs:31,122,171` |
| SD-2 | conformance 覆盖不到缺口、断言弱、从未跑真实 `shadow rpc` | **部分修复** | 覆盖/断言/真机三面已修：`conformance/cases.jsonl` 19 例；`src/conformance.rs:243-276` 断言 `jsonrpc=="2.0"`/`ok`/`silent`；真机驱动 `shadow-cli/tests/cli.rs:1649`。**残留**：文档/词表/用例三份无同步守卫（见 N-8） |
| SD-3 | 取消中断标记 wire 形状两传输面不一致 | **已修复** | 单源构造器 `shadow-protocol/src/event.rs:1993`；SDK `src/harness.rs:441` 与 CLI `shadow-cli/src/rpc.rs:867-872` 同调；CLI 测试改为真 `Event` 形状断言 `shadow-cli/src/rpc.rs:1182,1219-1227` |
| SD-4 | 通知语义分歧（SDK 回、`shadow rpc` 不回） | **已修复** | `handle_rpc -> Option<String>` `src/rpc.rs:54`；通知臂只 dispatch 不应答 `shadow-protocol/src/rpc.rs:338-375`；文档归真 `docs/protocol/protocol.md:14` |
| SD-5 | `inject` after cancel 文本多 `harness error: ` 前缀 | **已修复** | 钉定常量 `shadow-protocol/src/rpc.rs:30`；SDK `src/harness.rs:358-368` 用它、`src/rpc.rs:30-37` 剥库面前缀；CLI 同常量 `shadow-cli/src/rpc.rs:633` |
| SD-6 | `handle_rpc` 结构上无法表达即时取消/混合分发 | **已修复** | 新增 `serve` 混合分发面 `src/rpc.rs:152`；`handle_rpc` 定位为串行子集并文档化 `docs/protocol/protocol.md:9-11`；即时臂类别随词表行 `shadow-protocol/src/rpc.rs:146` |
| SD-7 | `Surface::Sdk` 冻结/守护声明不成立 | **已修复**（守卫覆盖有新的缺口，见 N-4） | v1/v2/v3 入台账 `shadow-contract/src/versioning.rs:230,244,260`；结构守卫 `tests/sdk_surface.rs:210-227`；doctor 文案 `shadow-cli/src/lib.rs:1276-1283` |
| SD-8 | 合约承诺 `Session`/`ToolRegistry`/`HookRegistry` 未暴露 | **已修复** | `ToolRegistry` 门面再导出 `src/lib.rs:76`、`HookRegistry` `src/lib.rs:80`；`Session` 不存在已记档 `specs/shadow-022-sdk.spec.md:15` |
| SD-9 | `CLAUDE.md` 称「同样过 SandboxGate」与实现不符 | **已修复** | 归真为「同过**权限管道**，沙箱经 `with_sandbox`」`crates/shadow-sdk/CLAUDE.md:48` |
| SD-10 | `start()` doc、`interrupt_event()` seq、`new_with_limits` Panics 三则 | **已修复** | `start()` 两取消面文档 `src/harness.rs:404-412`；合成 seq 语义随构造器 doc `event.rs:1985-1991`；`new_with_limits` `# Panics` 含空注册表与退化窗 `src/harness.rs:119-135` |
| SD-11 | 「官方 Rust 客户端」名实不符（无客户端实体） | **已修复** | 新增 `client.rs`：`spawn`/`over`/`request`/`request_batch`/`notifications`/`close` `src/client.rs:77,96,138,178,262,283`；协议文档措辞归真 `docs/protocol/protocol.md:3` |

**旧 finding 仍存在：0 条；部分修复：1 条（SD-2，残留已并入 N-8）。**

## 2. 本轮新发现

### N-1（P3）`serve` 与 `shadow rpc` 在空行处理上漂移

- 位置：`crates/shadow-sdk/src/rpc.rs:184-192` vs `crates/shadow-cli/src/rpc.rs:575`。
- 详细分析：`serve` 的读者循环 `read_line` 后**不做任何空白裁剪**即 `rpc::classify(&line)`；空行/纯空白行落入 `InboundLine::Malformed`，由 `respond` 答 `-32700`（`shadow-protocol/src/rpc.rs:338-341`）。而 CLI 的 rpc 生产面在 `shadow-cli/src/rpc.rs:575` 显式 `if line.trim().is_empty() { continue; }`，SDK 自带的 demo `src/bin/rpc_demo.rs:47-49` 也跳过空行。`docs/protocol/protocol.md:8-9` 明确写「`shadow-sdk` 参考传输面：`serve`（混合分发，**与 `shadow rpc` 同语义**）」——空行即反例。同源 `classify` 无法替调用方决定是否忽略空行，这是两个调用面的策略分叉。
- 建议修法：在 `serve` 读者循环 `read_line` 之后加 `if line.trim().is_empty() { continue; }`（与 `rpc_demo`/CLI 同形），或在协议文档把空行行为钉成一节并写清两端一致。优先取前者（改动一行，收敛到已选语义）。

### N-2（P3）`submit_prompt` 系绕过 `inject` 的取消守卫

- 位置：`crates/shadow-sdk/src/harness.rs:294-323`（`submit_prompt`/`submit_prompt_with_images`）vs `358-368`（`inject`）。
- 详细分析：`inject` 先 `if self.is_cancelled()` 返回 `ERR_INJECT_AFTER_CANCEL`；`submit_prompt` 直接调 `self.agent.submit_prompt(text)`（core `agent/events.rs:474`，内部走 loop 的裸 `inject`，**无取消检查**），`submit_prompt_with_images` 空列表退化到 `submit_prompt` 亦然。于是「会话取消未 reset」时：走 `inject`/`steer`（`steer` 调 `inject`，`harness.rs:432-435`）会被拒；走 `submit_prompt` 却成功把用户消息压入历史，随后 `start()` 返回中断标记、该消息永不被回答并留在上下文中。生产消费方已知此坑：`shadow-server/src/driver.rs:461` 每回合先 `guard.reset()` 再 `submit_prompt_with_images`（`469`）。但 SDK 自述 `submit_prompt` 是「the single prompt-submission entry (contract 076)」，两个入口取消语义不一致，嵌入方易踩。
- 建议修法：让 `submit_prompt`/`submit_prompt_with_images` 复用 `inject` 的取消守卫（先做同样的 `is_cancelled` 检查并返回钉定文本），或至少在 `submit_prompt` 的 doc 显式声明「不做 post-cancel 守卫，调用方须先 `reset`」并在 core 侧补测试钉死该约定。

### N-3（P3）`RpcClient::close` 的无界等待

- 位置：`crates/shadow-sdk/src/client.rs:283-297`。
- 详细分析：`close(mut self)` 依次 `shutdown`+`drop(stdin)`、`child.wait().await?`、`reader.await`。`child.wait()` 无任何超时或 `kill` 兜底；若子进程卡在退出汇演（`shadow rpc` 的 EOF 出口会跑 memory drain/dream consolidation，`shadow-cli/src/rpc.rs:600-615`），`close()` 永久悬挂。此时 `self` 已被 move、函数未返回，`Drop for RpcClient`（`client.rs:300-310`）不会执行，读者任务与其持有的连接半体也不会被收停——「有序 teardown」反而比裸 drop 更脆弱。
- 建议修法：给 `child.wait()` 包一层有界 `tokio::time::timeout`，超时则 `child.kill().await` 再报错；或暴露 `close_with_timeout(Duration)`。至少把「close 无界」写进 doc 的 `# Errors`/注释并提示调用方自行包超时。

### N-4（P3）034 结构守卫的「签名冻结」覆盖小于其自述

- 位置：`crates/shadow-sdk/tests/sdk_surface.rs:31-104`（签名钉）vs `170-206`（仅按名钉的 pub 面）。
- 详细分析：`signature_pins` 只对 `handle_rpc`/`serve`/`start`/`compact`/`request`/`request_batch`/`close`/`new`/`from_assembled`/`inject`/`cancel`/`reset`/`is_cancelled`/`interrupt_event`/`spawn`/`default_suite`/`evaluate_response` 做了签名级钉（fn 指针或 future `Output` 包装）。其余 pub 面——含 `AgentHarness::new_with_limits/context/system_prompt/model/last_events/subscribe/agent_ref/override_system_prompt/submit_prompt/submit_prompt_with_images/steer`、`ConformanceSuite::{from_jsonl,cases,run,run_with}`、`RpcClient::{over,notifications}`——只在 `170-206` 以 `let _ = Type::name;` 按**名字**钉，改签名不会红。而模块 doc 断言「a rename, removal, module move or **SIGNATURE** change breaks this guard」，`CLAUDE.md:53-54` 复述「pub 项改名/移除/签名改即红」。尤其 `ConformanceSuite::run` 是 `specs/shadow-022-sdk.spec.md:20` 明列登记 v2 的破坏性签名变更，却**零签名钉**（连按名钉都没有）。
- 建议修法：给 `ConformanceSuite::run/run_with/from_jsonl/cases`、`RpcClient::over/notifications` 及 `AgentHarness` 的其余 pub 方法补签名钉，或把 doc/CLAUDE.md 的自述收窄为「重命名/移除/模块迁移 + 已列签名项」避免过度承诺。

### N-5（P4）未使用的 `chrono` 直接依赖

- 位置：`crates/shadow-sdk/Cargo.toml:24`。
- 详细分析：`chrono = { workspace = true }` 声明后，`src/`、`tests/`、`src/bin/` 全无 `chrono::` 引用（grep 零命中）。clippy 的 `cargo` 组不含未用依赖检测，故不会红，但属卫生债。
- 建议修法：删除该依赖行；若为将来预留则不应保留（禁占位）。

### N-6（P4）入站请求从不校验 `jsonrpc` 版本

- 位置：`crates/shadow-protocol/src/rpc.rs:195-207`（`classify`）与 `241-249`（`element_request`）。
- 详细分析：`element_request` 只取 `id`/`method`/`params`，完全不读 `jsonrpc`；`respond` 的策略只覆盖「空 `method`/通知/批」，没有版本门。于是 `{"jsonrpc":"1.0","id":1,"method":"ping"}`、甚至完全缺 `jsonrpc` 的 `{"method":"agent.cancel"}` 都会被接受并执行。`docs/protocol/protocol.md:21-23` 的请求形状要求 `"jsonrpc":"2.0"`；conformance 只在**响应**侧断言版本（`src/conformance.rs:243-247`），入站侧无守卫。JSON-RPC 2.0 对错误版本的推荐行为是拒绝（`-32600`）。
- 建议修法：在 `classify`/`element_request` 增加 `jsonrpc == "2.0"` 校验（严格拒绝或至少文档化「不校验、容忍错版本」），并补一条 conformance case 钉定选定的行为。

### N-7（P4）超时/取消的请求泄漏 pending 关联槽

- 位置：`crates/shadow-sdk/src/client.rs:138-176`（`request`）与 `178-235`（`request_batch`）。
- 详细分析：`request` 先 `pending.insert(id, tx)` 再等待 `rx`；若调用方用 `tokio::time::timeout` 包裹致 future 被 drop，`rx` drop 但 `pending` 中的槽与 `tx` 仍留到「服务端回复到达」或 `close()` 的 drain 才清除。长时间不回复的服务端会使关联表单调增长。`request_batch` 的逐元素等待同理。功能上无害（id 单调，不会误配），但属资源缓慢泄漏。
- 建议修法：提供 RAII 守卫（drop 时清理自身槽位），或暴露带 timeout 的 `request_with_timeout` 在超时臂主动 `pending.remove(&id)`。

### N-8（P4）文档/词表/用例三份无同步守卫（SD-2 残留）

- 位置：`docs/protocol/protocol.md`、`crates/shadow-protocol/src/rpc.rs:83-120`（`RPC_METHODS`）、`crates/shadow-sdk/conformance/cases.jsonl`。
- 详细分析：旧 SD-2 的第 4 点（「fixture 与 `protocol.md` 方法表之间没有任何同步守卫」）仍未解决：全仓无任何测试读取 `protocol.md`，`cases.jsonl` 与 `RPC_METHODS` 之间也无「每个 Shared 方法至少一条用例」的断言（`tests/sdk.rs:293` 只对照词表自查实现集，不看文档也不看用例）。往 `RPC_METHODS` 增删方法时，文档与套件可静默失同步。
- 建议修法：加一条守卫测试——解析 `docs/protocol/protocol.md` 方法表提取方法名集合，断言与 `RPC_METHODS` 名字集合相等；并断言每个 `Shared` 方法在 `cases.jsonl` 至少有 1 例。

### N-9（P4）`serve` 无生产消费者、无真机覆盖

- 位置：`crates/shadow-sdk/src/rpc.rs:152`；全仓 `shadow_sdk::serve` 仅出现在 `crates/shadow-sdk/tests/sdk.rs`（`serve_setup` 等）。
- 详细分析：协议文档把 `serve` 定位为「供嵌入方与套件驱动」的混合分发参考面，但当前无任何生产嵌入方调用它；conformance 真机驱动只跑 `shadow rpc` 二进制（`shadow-cli/tests/cli.rs:1649`），`serve` 仅以 in-process scripted provider 覆盖。结果是 `serve` 与 CLI 仍是**两条并行的手写 mixed-dispatch 实现**（共享词表降低漂移面，但循环/EOF/错误处置各写一份），N-1 正是这类分叉的实证。
- 建议修法：或补一个 `serve` 的 stdio 二进制/driver 用同一 `cases.jsonl` 驱动（比照 `test_conformance_suite_drives_real_shadow_rpc`），或明确 `serve` 为「教学参考，不进生产」并在 CLAUDE.md/协议文档消解「嵌入方」承诺。

## 3. 性能优化建议

1. **`serve` 每行取 agent 锁**：`src/rpc.rs:176-182` 的 worker 对每个入站行先 `harness.lock().await`，`ping`/未知方法等无状态请求也参与锁竞争。可在 dispatch 前先按 `method` 短路只读方法（`ping`）与 `RpcOnly` 拒绝，避免无谓排队/持锁。收益有限，标注为可选。
2. **`serve`/`handle_rpc` 的 `respond` 逐元素 `serde_json` 重解析**：当前 `classify` 已只解析一次（旧双解析已退役），保持即可，勿再引入二次解析。
3. **通知通道无背压**（`client.rs:104-110`，unbounded，设计取舍成文）：长会话/`--debug` 下会累积。建议提供 `drain_notifications()`/`try_recv` 批量助手，或在 doc 顶部给出「每回合 drain 一次」的推荐模式，降低嵌入方 OOM 风险。
4. **`conformance` 用例全集每次 `include_str!` 后重新 `from_jsonl`**：`default_suite()` 每次调用重建 `Vec<ConformanceCase>`（`src/conformance.rs:200-205`）。测试/驱动里多次调用时可用 `OnceLock` 缓存；生产不涉及，属次要。

## 4. 易用性优化建议（API 人体工学、错误信息、文档、一致性）

1. **`RpcClient` 缺超时/取消 API**：`request`/`request_batch` 本身无 timeout，`RpcClientError` 亦无 `Timeout` 变体（`client.rs:24-45`），调用方必须外裹 `tokio::time::timeout`（测试皆如此）。建议内置 `request_with_timeout` 并加 `Timeout` 变体，与 N-7 的槽位清理一并对齐。
2. **协议错误以字符串直传**：`RpcMethodDispatch::dispatch -> Result<Value, String>`（`shadow-protocol/src/rpc.rs:335-345`）使「未知方法 / 不支持传输面 / 操作失败」在类型上不可区分，客户端只能靠文本或 code 猜。可引入 `enum DispatchError { UnknownMethod, UnsupportedFace, Message(String) }` 并映射到 code。
3. **不可失败构造器 vs 空注册表 panic**：`AgentHarness::new`/`new_with_limits` 在空注册表时 panic（`harness.rs:226`），签名受 034 冻结无法加 `Result`。建议新增 `try_new`/`try_new_with_limits`（不改冻结面），把 panic 面留给误用者。
4. **`interrupt_event()` 公开且硬编码合成 seq**：语义已写进 doc（`event.rs:1985-1991`），但公开 API 仍易被嵌入方误用（追加进真会话会破坏单调序）。可考虑 `#[doc(hidden)]` 或提供 `interrupt_event_with_seq(seq)`。
5. **`serve` 的 sink 契约文档化**：`serve` 的 `sink: Arc<dyn Fn(&str)+Send+Sync>`（`rpc.rs:152-156`）要求调用方自行串行化（响应与即时臂可能并发写）。doc 已提「caller owns the serialization lane」，但未点明「sink 可能在多个任务上并发调用」，建议补一句与 CLI `LineSink` 锁的对照。
6. **文档一致性**：`docs/protocol/protocol.md` 的「与 shadow rpc 同语义」与 N-1 的空行分叉需二选一收口。

## 5. 稳定性优化建议（协议一致性、并发、超时、恢复）

1. **N-3 `close()` 有界化**（见上）；这是本轮最实际的稳定性风险点。
2. **N-8 的 silent 用例判别确定化**：真机驱动对 `notification-not-answered` 用 250ms 定时探测判静默（`shadow-cli/tests/cli.rs:1690-1705`）。负载下该探测是概率性判别；可改为「发通知后紧跟一条带 `id` 的 `ping`，断言读到的第一条响应的 `id` 属于该 `ping`」——零定时、确定性证明通知未被应答。
3. **N-6 入站版本门**：至少把「接受错版本」的语义写明并加用例，避免不同语言客户端对「版本不符」行为无预期。
4. **N-9 `serve` 真机/跨进程覆盖**：与 N-1 同源——两条 mixed-dispatch 实现的并发/EOF/错误处置仍是各自手写，建议用同一 `cases.jsonl` 驱动 `serve` 以锁死一致性。
5. **EOF 后仍写响应**：`serve` 的 worker 在 EOF 后可能为被取消的 `agent.run` 再写一行 `{"ok":false,"interrupted":true}`（`rpc.rs:220-224`）。协议允许（响应可晚于请求），但建议在 doc 明示「EOF 后仍可能有最后一帧」，供客户端 teardown 时决定是否丢弃。

## 6. 通过的检查项

- **wire 一致性/单源**：`RPC_METHODS`（`shadow-protocol/src/rpc.rs:83-120`）与 `respond`/`respond_line`（同文件 `338-379`）是唯一信封与应答策略源；SDK `src/rpc.rs` 与 CLI `shadow-cli/src/rpc.rs` 均薄封装；未发现第二份 JSON-RPC 信封/方法词表/钉定文本（全仓 grep `method_face`/`ERR_INJECT_AFTER_CANCEL` 命中唯一源）。
- **conformance**：19 例覆盖全部 Shared 方法 + 批（含无非对象/无 method/空批）+ silent + rpc-only 两轴；断言 `jsonrpc`/`ok`/`silent`（`conformance.rs:243-276`）；真机 `shadow rpc` 驱动（`shadow-cli/tests/cli.rs:1649`，含 skip 报告与 250ms 静默探测的失败闭合）。
- **取消/中断单源**：`shadow_protocol::interrupt_marker`（`event.rs:1993`）被 SDK 与 CLI 同调，wire 形状为真 `Event`。
- **工具纪律**：`shadow-sdk` 全 crate 无 `unwrap()`/`todo!`/`unimplemented!`/`unsafe`（grep 零命中）；无 file 级 `#![allow]`/`#![expect]`；`#[expect(...)]` 仅 `client.rs:393` 与 `tests/sdk_surface.rs:31` 且带 `reason`。`expect` 仅用于不可失败/契约前提（`conformance.rs:204`、`harness.rs:144,226`、`client.rs:234,246`）。
- **装配单源**：`AgentHarness::new`/`new_with_limits` 走 core `wire_runtime_capabilities(_tuned)`；基线提示走 `compose_system_prompt`（`harness.rs:188-227`）；`gated_context_with_model` 同时接权限门与读前写新鲜度台账（`lib.rs:44-62`）。
- **034 冻结**：`Surface::Sdk` v1/v2/v3 入 `shipped_changelog`（`versioning.rs:230,244,260`），结构守卫读台账并断言 `latest_version == 3`（`tests/sdk_surface.rs:210-227`）；doctor 文案同步（`shadow-cli/src/lib.rs:1276-1283`）。
- **依赖方向**：`shadow-sdk` 位于 `shadow-protocol` 之上、消费 core/cli/server，未反向被底层依赖；`mlua` 等无关。

## 7. 建议优先级

1. **N-1**（serve 空行）——一行修复，直接消除协议文档「同语义」的实证反例；连带 N-9 的覆盖补齐。
2. **N-3**（`close()` 有界化）——唯一具「永久悬挂」面的稳定性项。
3. **N-2**（`submit_prompt` 取消守卫）——in-process API 语义一致性，避免嵌入方静默注入。
4. **N-4**（补签名钉）——恢复 034 冻结守卫的宣称能力，或收窄文档。
5. **N-7**（pending 槽 RAII）——配合易用性建议 1 的超时 API 一起做。
6. **N-6**（入站版本门）与 **N-8**（文档/词表/用例同步守卫）——协议健壮性与防漂移。
7. **N-5**（删未用依赖）与第 3/4/5 节的其余建议——卫生与长期收益。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：022 的双轨、wire 单源、conformance（19 例 + 真机驱动）、`Surface::Sdk` v1-v3 台账、`client` 实体均已落地，是「已按设计兑现」的模块；差距集中在「最后一里」——PRD §11.2 / spec 022 列出的控制面 `start`/`steer` 未进入进程外 RPC/WS 方法表（仅 in-process SDK 有 `steer`），`serve` 参考面零生产消费者且无真机覆盖，034「签名改即红」的结构守卫覆盖小于自述（`ConformanceSuite::run` 零签名钉），以及文档/词表/用例三份无同步守卫；roadmap 的 IDE 集成 app-server JSON-RPC、Python/TS SDK 均按设计 deferred/excluded，非差距。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| 022 已定决策（specs/shadow-022-sdk.spec.md:17） | 双轨 (A) 进程内 Rust 库，公开 `AgentHarness`/`Session`/`ToolRegistry`/`HookRegistry` + 类型化事件流 | `AgentHarness` + `ToolRegistry`/`HookRegistry` 门面再导出；`Session` 类型不存在（spec:18 已记档作废）；事件流 `Vec<Event>` | 一致（`Session` 为已记档作废） | `crates/shadow-sdk/src/lib.rs:76, 80`；`specs/shadow-022-sdk.spec.md:18` |
| 022 已定决策（:17,22）/PRD §11.2（prd.md:790） | 控制面 `start / inject / cancel / steer` 由 WS/JSON-RPC 覆盖 | `RPC_METHODS` 8 项：`ping/agent.inject/agent.run/agent.cancel/agent.reset/agent.compact/agent.answer/mcp.servers`——**无 `agent.start` / `agent.steer`**；in-process SDK 有 `start()`/`steer()`，进程外无对应方法（steer 在 serve 面经运行中 `user_input` 实现） | 部分实现 / 偏离（控制面词汇未 1:1 落到 wire） | `crates/shadow-protocol/src/rpc.rs:83-124`；`crates/shadow-sdk/src/harness.rs:428`；`docs/protocol/protocol.md:50-59` |
| 022 已定决策（:17 (B)） | 进程外协议客户端 `shadow rpc`（JSON-RPC over stdio）+ `shadow serve`（WS）驱动同一 harness | `shadow rpc` 与 SDK `serve` 均实现，混合分发同构 | 一致 | `crates/shadow-sdk/src/rpc.rs:152`；`crates/shadow-cli/src/rpc.rs` |
| 022 已定决策（:19）/PRD §11.3（prd.md:794-796） | 交付物：协议规范文档 + Rust 官方客户端 + 语言无关 conformance 套件 | `docs/protocol/protocol.md` + `client.rs`（spawn/over/request/request_batch/notifications/close）+ `conformance/cases.jsonl`（19 例） | 一致 | `docs/protocol/protocol.md`；`crates/shadow-sdk/src/client.rs:77-297`；`crates/shadow-sdk/conformance/cases.jsonl` |
| PRD §11.3（prd.md:794） | 协议规范文档 = 「WS / JSON-RPC 的事件与控制契约（§10.1 协议的超集）」 | `protocol.md` 只记 `shadow rpc` 方法表与事件；**WS 五客户端帧（`user_input`/`question_answer`/`user_input_image`/`cancel`/`approval`）与控制帧 `session_state` 无文档** | 部分实现（文档未回改） | `docs/protocol/protocol.md`（无 WS 段）；`crates/shadow-server/src/lib.rs:222-273, 394-412` |
| 022 已定决策（:23） | wire 单源：信封/批帧/词表/错误码/钉定文本/应答策略全在 shadow-protocol `rpc` | 单源成立，SDK/CLI 均薄封装 | 一致 | `crates/shadow-protocol/src/rpc.rs:83-124, 338-379` |
| 022 已定决策（:30） | conformance 免 provider 用例全集经 shadow-cli 集成测试驱动真实 `shadow rpc` 二进制 | `test_conformance_suite_drives_real_shadow_rpc` 落地 | 一致 | `crates/shadow-cli/tests/cli.rs:1649` |
| 022 已定决策（:31）/034（:45-50） | SDK pub 面结构守卫「pub 项改名/移除/签名改即红」 | v1/v2/v3 入台账；结构守卫存在，但**签名钉只覆盖少数 pub 面**，`ConformanceSuite::run`（spec:20 明列 v2 破坏性签名）零签名钉，`AgentHarness` 多个 pub 方法仅按名钉 | 部分实现（守卫覆盖面 < 自述） | `crates/shadow-sdk/tests/sdk_surface.rs:39-104`（签名钉）vs `:149, 170-206`（按名钉）；`specs/shadow-022-sdk.spec.md:20` |
| 022 已定决策（:27） | `serve` 混合分发传输面「供嵌入方与套件驱动」 | `serve` 实现；但**无任何生产嵌入方调用**，conformance 真机驱动只跑 `shadow rpc`，`serve` 仅 in-process scripted 覆盖 | 部分实现（无生产消费者 / 无真机覆盖） | `crates/shadow-sdk/src/rpc.rs:152`；全仓 `shadow_sdk::serve` 仅 `crates/shadow-sdk/tests/sdk.rs` |
| 022 已定决策（:30）/SD-2 | conformance 用例与协议文档/词表同步 | `cases.jsonl` ↔ `RPC_METHODS` ↔ `protocol.md` 三份**无同步守卫**（无测试读 `protocol.md`） | 部分实现（防漂移守卫缺失） | `crates/shadow-sdk/conformance/cases.jsonl`；`crates/shadow-protocol/src/rpc.rs:83-124`；全仓无 `protocol.md` 守卫测试 |
| PRD §11.3（prd.md:797） | SDK 示例与文档 | `src/bin/rpc_demo.rs`（52 行 demo）+ 协议文档 | 一致 | `crates/shadow-sdk/src/bin/rpc_demo.rs` |

**明确 deferred / excluded（非差距）**

| 项 | 设计出处 | 定性 |
| --- | --- | --- |
| Python / TypeScript 官方实现 | 022 排除范围（specs/shadow-022-sdk.spec.md:249）、PRD §11.4（prd.md:801-802） | 排除项（社区主导）；官方提供协议规范 + conformance，已兑现，非差距 |
| 远程 serve / WS 服务端 | 022 排除范围（:248） | 归合约 029，非 022 差距 |
| `agent.answer` 的 SDK gate 注入面 | 022 排除范围（:250） | 记档后续合约，当前 serve 面无 gate，非差距 |
| `Session` 类型 | spec 022:18 修订注 | 纸面承诺作废记档（core 无此类型，会话面=类型化事件流），非差距 |
| IDE 集成 app-server JSON-RPC | PRD §10.2（prd.md:762）、prd-non-v1-inventory 第 1 项 | roadmap 零实现；非 022 差距 |
