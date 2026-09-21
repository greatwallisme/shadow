# 审核报告：shadow-hooks

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（逐行读码 + 全仓调用点/派发点核对 + spec 013/079/081/088/163/184 比对；未跑编译/测试） |
| crate 规模 | 2886 LOC（`tests.rs` 1100 + `runner.rs` 986 + `event.rs` 295 + `registry.rs` 255 + `tests/four_kinds.rs` 166 + `http.rs` 50 + `lib.rs` 34） |
| 依赖位置 | 依赖 `shadow-protocol`；被 `shadow-core`（派发/收割）、`shadow-config`（`reachable_events` 单源）、`shadow-execpolicy`、`shadow-cli` 消费 |
| 合约 | 013（9 场景）+ 079（决策矩阵单源/进程组）+ 081（HTTP 单源）+ 085（rewake 快照）+ 088（退出分类单源）+ 127（输出 cap）+ 163（label/env）+ 184（F2 可达集/F4 收割/F6 prompt 形态） |
| 需求追溯 | REQ-SHADOW-020 |
| 审核范围 | 全部源码与测试、crate `CLAUDE.md`、spec 013、生产派发面（`core/agent/hooks.rs:172-215` 的 `hook_face_for`、`core/agent/hooks.rs:714` 收割）、配置门（`config/lib.rs:2584-2644`）、用户面文档（`cli/lib.rs:845-871` 与 `shadow.toml.example:218-245` 字节镜像） |

## 结论

执行器本身的**工程细节非常扎实**：`env_clear()` + 白名单、超时走**进程组** kill（unix `process_group(0)` + 守卫，windows `taskkill /T`）、stdin 写与 stdout/stderr 并发 drain 防管道死锁、stderr 不污染 JSON 公告、信号死亡（无退出码）判为失败而非成功且 sync/async 两侧共用同一分类函数、决策矩阵单源（`allowed_decisions`）无事件名特判、双硬门在 registry 层强制、输出 cap 截断不把成功变失败——几乎每条都有对应测试，注释里带着合约编号与评审编号。

问题集中在两处**「实现活着、但生产到不了」**与一处**静默失效面**：

- `config_change` 的 veto 语义（spec 完成条件 + 决策矩阵杠杆 + CLAUDE.md 语义条目）在生产**不可达**——184 F2 把该事件判为不可达并在配置侧拒绝，且没有任何派发点；
- 决策公告的解析要求 stdout **纯 JSON**，一个前置的 `echo` 就让 `blocked` 静默失效，而用户面文档没有写这个前提。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| HK-1 | **P2** | `config_change` veto 在生产不可达（配置侧拒绝 + 无派发点），但 spec/矩阵/CLAUDE.md 仍当作现行语义 | `event.rs:141-152`，`config/lib.rs:2584-2600,2644`，`runner.rs:545-560` |
| HK-2 | **P2** | 公告解析要求 stdout 以 `{` 开头，前置任何输出即静默丢弃 `blocked`/`rewrite` 决策，文档未写该前提 | `runner.rs:526-534`，`cli/lib.rs:869-871` |
| HK-3 | P3 | `rewrite` 公告缺 `input` 时静默退化为「原输入改写」，与「未改写」不可区分 | `runner.rs:585-593` |
| HK-4 | P3 | `kill_process_tree` 的 `try_from(..).unwrap_or(-1)` fail-open：转换失败会 `kill(1)` | `runner.rs:791-800` |
| HK-5 | P3 | `CHILD_OUTPUT_CAP_BYTES` 与 core 靠文本扫描守卫保持相等，而同文件的截断标记已从 protocol 取——常量可下沉单源 | `runner.rs:706-717` |
| HK-6 | P3 | `SHADOW_*` 镜像把原始 command/prompt/input 交给钩子，审计面却对同一 command 脱敏；spec「不暴露 secrets」需写明语义边界 | `runner.rs:634-650` |
| HK-7 | P3 | `reap_in_flight` 对仍在运行的 hook 写 `cancelled` 但不真正取消；`retain(|_| {…; false})` 等价 drain 却更绕 | `runner.rs:424-440` |
| HK-8 | P3 | `Rewakes` 无上界且 `snapshot()` 全量 clone | `runner.rs:175-210` |

## 详细发现

### HK-1（P2）`config_change` veto 在生产不可达

四处都把它当现行语义：

1. spec 013 已定决策：「决策语义：…`config_change` 返回 `exit 2` 则 veto」；
2. spec 013 完成条件有场景「config_change veto」（过滤 `test_config_change_veto`，`tests.rs:75` 确实存在）；
3. `allowed_decisions(ConfigChange)` 给出 `exit_two_veto: true`（`event.rs:265-280`），`interpret` 据此实现 veto（`runner.rs:545-560`）；
4. `CLAUDE.md` 语义段：「`config_change` exit 2 否决变更」。

生产事实：

- `reachable_events()`（`event.rs:141-152`）只有 12 个事件，**不含 `ConfigChange`**；
- `shadow-config::hooks_unreachable_events()`（`config/lib.rs:2593-2600`）从 `HookEvent::all()` 减去可达集得到不可达集，`resolve_hook_entry` 对不可达事件直接**分类启动错误**（`config/lib.rs:2644`）——所以 `[hooks.config_change]` 根本配不上；
- 全仓无 `runner.run(HookEvent::ConfigChange, …)` 派发点；`core/agent/hooks.rs:172-188` 的 `hook_face_for` 映射表里也没有 `ConfigChange`（唯一出现处 `core/agent/mod.rs:11605` 是 `HookEvent → EventKind` 的文本映射，不是派发）。

结论：这条 veto 语义只活在单元测试里（184 F2 的理由写得很清楚：「the section would parse, load and then NEVER fire, which is worse than a rejection」——作者**知道**它没有生产者，于是选择在配置侧拒绝，但没回头修订 013）。

**建议**：与 skills 的 SK-2、sanitize 的 SN-1/SN-2 是同一治理问题——要么给 `ConfigChange` 补派发面（热加载流程本来就是它的自然生产者，019 的 reload 路径是个候选），要么在 013 里把该场景标注退役（照 180 退役 `DreamPass` 的先例）并从决策矩阵里删掉 `exit_two_veto`，避免留下一根只由测试驱动的杠杆。

### HK-2（P2）公告解析对前置输出静默失效

`parse_announcement`（`runner.rs:526-534`）：

```rust
let trimmed = stdout.trim();
if !trimmed.starts_with('{') {
    return None;
}
serde_json::from_str::<HookAnnouncement>(trimmed).ok()
```

而 `interpret` 在公告为 `None` 时按退出码分类：exit 0 → `Ran`（继续）。所以一个守卫脚本只要在 JSON 之前打印任何东西（`echo "checking…"`、shell 的 `set -x` 输出、Python 的警告）：

- `{"decision":"blocked"}` 被**静默忽略**，工具照常执行——**安全方向失效且无诊断**；
- `{"decision":"rewrite",…}` 同样被忽略，改写不发生。

用户面文档（`cli/lib.rs:869-871`，与 `shadow.toml.example:242` 字节镜像）只说：

> 决策：pre_tool_use 钩子输出 `{"decision":"blocked"}` 否决该工具调用，输出 `{"decision":"rewrite","input":{...}}` 以改写后的参数执行该调用

没有写「stdout 必须**只有**这一段 JSON」。这与仓库别处的取向（typo 必须浮现、静默 no-op 必须变成诊断）不一致：解析失败既不报错也不进 `HookFailed`（那条事件面只覆盖运行期失败，184 F4）。

**建议**：三选一或组合——(a) 文档写死「stdout 必须是纯 JSON 公告，其他输出请走 stderr」（最小改动，且 stderr 已被设计为不污染公告的通道）；(b) 放宽解析（在 stdout 里找第一个 `{` 起的可解析对象，或取最后一个非空 JSON 行）；(c) 保留严格解析但对「exit 0 且 stdout 非空且不以 `{` 开头」产出诊断。推荐 (a)+(c)。

### HK-3（P3）`rewrite` 缺 `input` 静默退化为原文

`parse_rewrite`（`runner.rs:585-593`）：

```rust
announcement.input.or_else(|| context.tool_input.clone())
```

一个 `{"decision":"rewrite"}`（没带 `input`）会产出 `HookDecision::Rewrite(原输入)`——决策层记录了「发生改写」，但实际参数没变，调用方无法区分「钩子要求原样」与「钩子忘写 input」。建议缺 `input` 时不产生 Rewrite（或报错），并在文档里写明。

### HK-4（P3）kill 路径的 fail-open 哨兵

```rust
let pgid = i32::try_from(pgid).unwrap_or(-1);
let _ = unsafe { libc::kill(-pgid, libc::SIGKILL) };
```

`u32 → i32` 转换失败时取 `-1`，而 `-(-1) == 1` → `kill(1, SIGKILL)`：目标从「我们自己的子进程组」变成 **PID 1**。以 root 运行（本仓库的开发/容器场景常见）时这是灾难性目标。Linux 默认 `pid_max`（4194304）使该分支实际不可达，但这是「转换失败就取危险哨兵」的形状；安全写法是转换失败即 `return`（不 kill）。上面的 SAFETY 注释只覆盖了「pgid 只会指向我们的树」，没有覆盖这个哨兵值。

### HK-5（P3）cap 常量可以真正单源

`CHILD_OUTPUT_CAP_BYTES`（`runner.rs:706-717`）的注释自陈：

> Textually identical to `shadow-core`'s combined-face `CHILD_OUTPUT_CAP_BYTES`; the family guard (`test_child_output_collection_guard`) asserts the declarations stay equal, **because hooks cannot depend on core**.

依赖方向确实不允许 hooks 依赖 core——但**同文件紧邻的一行**已经给出正解：

```rust
pub const CHILD_OUTPUT_TRUNCATION_MARKER: &str = shadow_protocol::TRUNCATION_MARKER;
```

截断标记就是从最底层 `shadow-protocol` 取的。cap 常量完全可以照做（下沉到 protocol，core 与 hooks 都引用），从而删掉「两个常量 + 一个文本扫描守卫」这套脆弱结构（文本扫描守卫对格式变化敏感，且只在有人跑那条测试时才生效）。

### HK-6（P3）`SHADOW_*` 镜像与审计脱敏的不对称

`run_process` 把上下文同时以 stdin JSON 与 `SHADOW_*` 环境变量交给钩子（`runner.rs:634-650`）：`SHADOW_INPUT`（工具输入原文）、`SHADOW_PROMPT`（用户提示原文）、`SHADOW_COMMAND`（被审计的命令原文）。

对照审计面：`shadow-audit::project` 对 `BashExec.command` 与 `UserPrompt.text` 都会过 `sanitize_text`（见 audit 报告），也就是**同一份数据在审计产物里脱敏、在钩子环境里明文**。

spec 013 的禁止做写的是「不暴露 secrets 给 hook 命令」。严格说这条针对的是**继承的进程环境**（`env_clear` + 白名单确实做到了，有测试 `test_allowed_env_vars_whitelist`），而 `SHADOW_*` 是钩子自身的载荷（与 stdin 同源）。但对权限钩子而言看到真实命令是必要的，所以这不是缺陷而是**语义边界没写清**：建议在 spec/文档里把「白名单约束的是继承环境；钩子载荷（stdin / `SHADOW_*`）与被审计内容同源，含操作原文」写明，免得读者按字面理解为「钩子里不会出现秘密」。

### HK-7（P3）收割器的 cancelled 语义与写法

`reap_in_flight`（`runner.rs:424-440`）用 `flights.retain(|flight| { …; false })` 清空并逐个 push 记录——等价于 drain，但读起来绕。更实质的是：对**仍在运行**的 hook 它把槽位写成 `"cancelled"`，注释说明「the task itself dies with the runtime」——也就是它并不取消任务，只是宣告。唯一生产调用点是退出收割（`core/agent/hooks.rs:714`），此时宣告成立；若将来在非退出路径调用（比如中途「清理后台钩子」），reason 会**谎报** cancelled 而任务仍在跑。建议在文档里写死「仅在退出路径调用」并改名（如 `reap_at_exit`），或真的取消任务（`JoinHandle::abort` 需要保存 handle）。

### HK-8（P3）`Rewakes` 无上界

`Rewakes.records: Arc<Mutex<Vec<RewakeRecord>>>` 只增不减，`snapshot()`/`len()` 每次全量 clone；长会话里 `asyncRewake` 钩子每触发一次就追加一条。量级不大（每次 hook 完成一条），但属于本仓库已出现多次的「无界增长」形状（见 flags FL-7、memory MEM-5）。建议给个容量上界（保留最近 N 条）或在文档里写明预期量级。

## 通过的检查项

- **红线核对**：无 SQLite/向量/Responses API；无 `unwrap()`/`todo!()`/`unimplemented!()`（`expect("stdout live")` 在 `select!` 的 `if stdout.is_some()` 前置条件内，不可达且注释说明）；唯一 `unsafe` 是 `libc::kill` 且带 SAFETY 注释（`undocumented_unsafe_blocks` 纪律满足，除 HK-4 的哨兵值外）；无 `#![allow]`；未放宽 lint。
- **环境白名单（spec 禁止做的核心）**：`env_clear()` 之后只回填 `PATH`/`SYSTEMROOT`/`SYSTEMDRIVE`（非秘密，注释解释「bare program name 必须能解析、Windows loader 需要 SYSTEMROOT」）+ `SHADOW_*` 上下文 + `allowed_env_vars`；`EnvSource` 可注入以便 hermetic 测试；`test_allowed_env_vars_whitelist` 覆盖。
- **超时与进程组 kill（079）**：unix `process_group(0)` 让子进程自成进程组，`TreeKillGuard` 在 drop 时 `kill(-pgid, SIGKILL)` 覆盖「后台化的孙进程」（`sh -c "sleep 300 &"`）——这正是 `kill_on_drop` 够不到的面；正常完成时 `tree_guard.take()` 解除，保留钩子有意遗留的分离工作；windows 走 `taskkill /F /T`，平台分支明确。`test_hook_timeout_kills_process_group` 覆盖。
- **管道死锁防护**：stdin 写入放在独立 task，与 stdout/stderr 的 drain 并发（注释解释「child 不读 stdin 又猛写 stdout 会双向阻塞」）；stdout/stderr **分开**收集，所以 JSON 公告不会被 stderr 流量污染（`test_stderr_does_not_corrupt_announcement`）。
- **退出分类单源（088）**：`exit_failure_message` 是「进程怎么结束」的唯一分类真源，sync `interpret` 与 async outcome 两侧共用；**无退出码（信号死亡）= 失败**而不是成功，`Some("continue")` 公告也不能给信号死亡洗白（`test_signal_killed_hook_is_failure_not_success`、`test_signal_death_with_continue_announcement_is_failure`、结构守卫 `test_async_classification_single_source`）。这是本 crate 最要紧的一条正确性纪律，处理得干净。
- **决策矩阵单源（079）**：`allowed_decisions(event)` 是唯一的事件×决策真源，`interpret`（block/veto）与 `apply_decision`（rewrite/soft-fail）都读它，注释明确「the runner must not special-case event names」；`stop`/`stop_failure` 永不可否决（`test_stop_hook_blocked_announcement_still_continues`）；`continue_on_block` 的软化方向正确（只软化 blocked，不放行别的）。
- **双硬门在 registry 层强制**：`disable_all_hooks` / `allow_managed_hooks_only` 在 `hooks()` 里过滤，`hooks_for` 经它取集，所以调用方无法绕过；`is_empty()` 把「禁用」也算空以便零开销旁路（163）。`test_disable_all_hooks_gate` / `test_managed_only_gate` 覆盖。
- **matcher 的收窄语义**：调用方没给候选（非工具事件）时，带 matcher 的钩子**不会**退化成 match-everything；`matches_wildcard` 只支持尾随 `*`，与文档 `matcher = "bash*"` 一致。`test_hook_matcher_narrows_even_without_caller_candidate` 覆盖。
- **输出 cap（127）**：每流独立 64 KiB（stdout 是公告通道，不能被 stderr 挤掉），到界即截断并打标记但**继续 drain 到 EOF**，所以钩子的真实退出码存活——「截断绝不把成功变失败」；`push_capped` 的边界切片处理正确。
- **HTTP 单源（081）**：`http.rs` 只是 `shadow_protocol::http` 的 async 包装（阻塞池执行，不 stall runtime，超时传入）；非 2xx 判为失败（`test_http_hook_non_2xx_failed_with_status`）；响应体**不含状态行前缀**，所以 http 钩子的 JSON 公告与 command 钩子走同一解析函数（079 的修复，`test_http_hook_decision_can_block`）。
- **rewake 快照语义（085）**：`run` 不等待后台完成，`Rewakes` 是共享 store 的读时快照，`PartialEq`/`Display` 都按快照实现；`test_asyncrewake_dispatch_nonblocking` / `test_asyncrewake_record_arrives_after_completion` 覆盖「派发不阻塞」与「记录稍后可见」两件事。
- **零开销旁路与归因**：`is_empty()`（含禁用）、`HookExecution.label`（163 的 operator-facing 名，来自配置路径）在拒绝/改写原因里带钩子名。
- **spec 过滤名**：013 的 9 个场景过滤名全部可解析（`test_four_command_kinds_trigger` 在 `tests/four_kinds.rs`，其余在 `src/tests.rs`）；HK-1 指出其中一条指向的是不可达路径。

## 建议优先级

1. **HK-1**：与 skills/sanitize 同源的治理问题——先把「实现存在但生产不可达」这条清干净（补派发或标注退役），否则 spec 的完成条件会持续高估覆盖。
2. **HK-2**：唯一有安全含义的一条（守卫钩子的否决可能静默失效），且修法便宜：文档写死纯 JSON + 对非 JSON 输出出诊断。
3. **HK-4**：kill 路径的 fail-open 哨兵，一行改成 `let Ok(..) else { return }`。
4. **HK-5**：把 cap 常量下沉 protocol，删掉文本扫描守卫。
5. HK-3 / HK-6 / HK-7 / HK-8：文档与收尾。
