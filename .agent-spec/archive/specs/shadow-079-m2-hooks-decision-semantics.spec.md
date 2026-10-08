spec: task
name: "shadow-079-m2-hooks-decision-semantics"
inherits: project
tags: [m2, review-fix, hooks, decision, process, class-level, done]
depends: [shadow-013-hooks-system]
estimate: 2d
---

## 意图

处置 M2 max 评审在 shadow-hooks 发现的**五处缺陷**，根因同属一类——「决策语义属于
runner 单源、四类命令（command/prompt/http/agent）与全部 16 事件对其对称生效」这一
合约声明没有等价的实现不变量：

1. **http hook 决策不可达（MEDIUM，代码直证）**：`runner.rs:344 run_command_kind` 把
   http 响应拼成 `stdout = format!("{} {}", response.status, response.body)`（如
   `HTTP/1.1 200 OK {"decision":"blocked"}`），而 `parse_announcement`
   （runner.rs:410-416）要求 stdout 以 `{` 开头——状态行前缀使 http hook 的
   blocked/rewrite/continue 公告**永远解析不出**，interpret 恒落 `Ran`；非 2xx 又被映为
   `Failed`（默认 FailedContinue 亦放行）。http hook 事实上只能旁观，而 command hook
   输出同一 JSON 即可阻断——同类命令决策不对称。
2. **stop 事件可被否决（MEDIUM，代码直证）**：合约 013 已定决策语义 "`stop` 总是
   continue"，但 `apply_decision`（runner.rs:419-442）无 Stop/StopFailure 豁免——stop
   hook 公告 `{"decision":"blocked"}` 即 `HookDecision::Block`，不可否决的事件被否决。
   runner 只特判了 ConfigChange（exit 2）与 PreToolUse（rewrite）。
3. **asyncRewake 被折叠为 Async（MEDIUM，代码直证）**：`runner.rs:206-208`
   `HookMode::Async | HookMode::AsyncRewake =>` 同一分支、同记 `SpawnedAsync`，无任何
   rewake 信号产生或上浮；合约 013 定义 asyncRewake 为「后台执行完成后**重新唤起流程**」，
   实现上静默降级为纯 async。
4. **env_clear 抹掉 PATH（MEDIUM，代码直证）**：`run_process`（runner.rs:474）
   `.env_clear()` 后只注入 `SHADOW_*` 与白名单变量，不种子 `PATH`——裸名解释器
   （`python3` 位于 /opt/homebrew/bin、~/.local/bin 等 execvp 默认路径之外）spawn 即
   "No such file or directory"；Windows 上缺 `SYSTEMROOT` 同类失败。crate 自身测试都
   需白名单 PATH 才找得到 coreutils，锋面自证。
5. **超时 kill 不达孙进程（MEDIUM，代码直证）**：超时路径只 kill 直接子进程
   （kill_on_drop 只杀 shell），`sh -c "sleep 300 &"` 的后台孙进程存活泄漏——与
   workspace OOM 复盘定案的孤儿 sleep 同类，shadow-lua process 模块已用
   `process_group(0)` + 组 kill 修复（stdlib/process.rs:158-201），hooks 未对齐。

## 已定决策

- **决策语义表驱动单源（`allowed_decisions` 表）**：新增事件×决策矩阵的
  单源判定函数 `allowed_decisions(event) -> &DecisionSet`（哪些事件可 block /
  可 rewrite / 恒 continue）：`stop`/`stop_failure` 恒 continue（公告 blocked 也按
  Ran 记录、决策不变）；`pre_tool_use` 可 block/rewrite。[2026-09-23 审核修订]
  `config_change` exit 2 veto 杠杆退役（该事件 v1 无派发面、配置侧拒绝，杠杆系
  测试专用——见 013 与 184 F2），`DecisionSet` 不再携带该字段。[2026-10-02 合约 229
  修订，用户定夺 CC 对齐]：`stop`/`subagent_stop` 获 `can_block=true`（continuation
  语义+连续帽，见 229——「恒 continue」语义随之退役，`stop_failure` 保持不可阻断）；
  `post_tool_use` 获第四杠杆 `can_feedback=true`（`DecisionSet` 增字段，block 公告
  解析为 `HookDecision::Feedback`）。`interpret`/
  `apply_decision` 消费 `allowed_decisions` 表，禁止事件名散落的 if 特判。
- **http 公告与传输元数据分离**：http hook 的 `HttpResponse.status` 不再拼进 stdout；
  stdout 恒为响应 body 本身（2xx 时 body 可为 JSON 公告，`parse_announcement` 可达）；
  非 2xx 映射 `Failed`（消息携带状态码）。命令四类对公告的解析**同一函数**。
- **asyncRewake 上浮信号**：`dispatch_async` 对 `AsyncRewake` 模式在完成时发出可观察
  的 rewake 记录（`HookRunSummary` 增 rewake 事件/字段，事件流可订阅），与纯 Async
  （发后不管）区分；不引入重新入队执行流（v1 语义 = 记录并上浮，供宿主决定唤起）。
- **PATH/SYSTEMROOT 种子**：`env_clear` 后默认种子 `PATH` 与 `SYSTEMROOT`（存在则
  传递，不存在跳过；Windows 传递 `SYSTEMROOT`/`SYSTEMDRIVE`），再叠加白名单——
  PATH 不是秘密，与「白名单防泄漏」目的不冲突；白名单语义（不含 PATH 时不再额外
  暴露其他变量）不变。
- **进程组 kill 对齐**：`run_process` 的平台分支对齐 shadow-lua process 模式——
  unix `process_group(0)` + 超时时 `kill(-pgid, SIGKILL)` 组杀；windows
  `taskkill /F /T /PID`。kill_on_drop 保留兜底。
- 既有行为零变化：`test_pre_tool_use_blocked`、
  `test_continue_on_block_soft_fail`、`test_four_command_kinds_trigger`、
  `test_hook_timeout_policy`、`test_allowed_env_vars_whitelist`（除 PATH 种子新增外
  断言不削弱）均不回归。[2026-09-23 审核修订] `test_config_change_veto` 随 veto
  退役删除，由 `test_config_change_exit_two_is_plain_failure` 接替钉新语义。
- **多 hook 决策聚合与臂序（2026-10-02 评审清偿修订）**：`HookRunSummary.decision`
  对多个 hook 的聚合改为**Feedback 累积合并**（同面多 hook 各公告 reason 时全部附加、
  不再末者覆盖静默丢失）且 **Block 粘滞**（已产出 Block 不被后续软决策覆盖）；
  `apply_decision` 的 feedback 臂排到 `continueOnBlock` 软化臂**之前**——
  `can_feedback` 面（post_tool_use）的 blocked+reason 附加不受软失败配置吞没，
  软失败语义本身（veto 面配置 continueOnBlock 时操作继续）零变化。

## 边界

### 允许修改
- crates/shadow-hooks/src/runner.rs（interpret/apply_decision/run_command_kind/
  dispatch_async/run_process + 测试）
- crates/shadow-hooks/src/http.rs（status 与 body 分离返回 + 测试）
- crates/shadow-hooks/src/event.rs（DecisionSet/allowed_decisions 按需落位）
- crates/shadow-hooks/src/lib.rs、registry.rs（HookRunSummary rewake 字段按需配合）
- crates/shadow-hooks/src/tests.rs、crates/shadow-hooks/tests/four_kinds.rs（测试）

### 禁止做
- 不改 16 事件集与 4 命令类的枚举面（013 冻结）
- 不改 `continue_on_block` 软失败语义（[2026-09-23 审核修订] `config_change`
  exit 2 veto 已随 013 退役——该事件无派发面，原条款不再适用）
- 不改 allowed_env_vars 白名单的防泄漏目的（不整表复制环境；只种子 PATH/SYSTEMROOT）
- 不在 runner 内引入后台任务重排队执行（rewake v1 = 记录上浮，不做调度）
- 不动 `HookStatus` 既有变体的公开形状（新增字段可以，改名/删变体不可以）

## 完成条件

### Rule: decision-matrix — 决策语义事件对称

场景: stop hook 公告 blocked 产出阻断（229 修订后语义，critical）
  标签: critical
  测试:
    过滤: test_stop_blocked_announcement_yields_block_decision
    层级: 单元
  假设 一个 sync stop hook 输出 `{"decision":"blocked"}`
  当 stop 事件触发该 hook
  那么 `allowed_decisions` 判定 stop 可阻断（2026-10-02 合约 229 CC 对齐修订），
    汇总决策为 Block
  并且 公告记录在执行结果里（表驱动单源，无事件名 if 特判）

场景: http hook 公告 blocked 可阻断（critical）
  标签: critical
  测试:
    过滤: test_http_hook_decision_can_block
    层级: 集成
  假设 一个 http hook 的 2xx 响应 body 为 `{"decision":"blocked"}`
  当 pre_tool_use 事件触发该 hook
  那么 决策为 Block（http 公告可达，与 command hook 同一解析函数）

场景: http 非 2xx 记 Failed 且携带状态码（负例）
  测试:
    过滤: test_http_hook_non_2xx_failed_with_status
    层级: 集成
  假设 http hook 响应 500
  当 hook 执行
  那么 状态为 Failed 且消息含 `500`（不是 Ran，也不是静默放行的公告）

场景: pre_tool_use 阻断语义不回归（负例）
  测试:
    过滤: test_pre_tool_use_blocked
    层级: 单元
  当 既有 command hook 阻断用例运行
  那么 通过（013 冻结行为零变化）

场景: 多 post_tool_use hook 的 feedback 累积
  测试:
    过滤: test_multiple_feedback_hooks_accumulate
    层级: 单元
  假设 两个 post_tool_use hook 各公告不同 reason（blocked+reason）
  当 面派发收尾聚合决策
  那么 汇总决策携带两条 reason（累积合并，无静默丢失）

场景: continueOnBlock 不吞 feedback 附加
  测试:
    过滤: test_continue_on_block_keeps_feedback
    层级: 单元
  假设 post_tool_use hook 配置 `continueOnBlock=true` 且公告 blocked+reason
  当 feedback 臂与软化臂排序生效
  那么 Feedback 附加照常产出（软化臂只作用于 veto 面的 Block）

场景: Block 粘滞不被后续覆盖
  测试:
    过滤: test_block_decision_sticky_across_hooks
    层级: 单元
  假设 veto 面第一个 hook 公告 blocked、第二个 hook 无公告
  当 聚合决策
  那么 汇总决策保持 Block（后续软决策不覆盖）

### Rule: rewake-signal — asyncRewake 与 Async 可区分

场景: asyncRewake 完成产生 rewake 记录（critical）
  标签: critical
  测试:
    过滤: test_asyncrewake_records_rewake_signal
    层级: 单元
  假设 一个 asyncRewake 模式 hook 配置
  当 该 hook 后台执行完成
  那么 `HookRunSummary` 携带 rewake 信号（可观察、与纯 Async 的 SpawnedAsync 区分）

场景: 纯 Async 不产生 rewake（负例）
  测试:
    过滤: test_plain_async_no_rewake
    层级: 单元
  假设 一个 Async 模式 hook 配置
  当 该 hook 后台执行完成
  那么 无 rewake 记录（发后不管语义不变）

### Rule: env-seeding — 裸名命令可解析

场景: PATH 被种子、裸名解释器可 spawn（critical）
  标签: critical
  测试:
    过滤: test_hook_bare_name_resolves_via_seeded_path
    层级: 单元
  假设 一个非默认路径目录内放置可执行 `dummy-hook` 并加入进程 PATH、白名单不含 PATH
  当 该 hook 以裸名命令执行
  那么 spawn 成功（env_clear 后 PATH 仍被种子，不报 No such file or directory）

场景: 白名单防泄漏不削弱（负例）
  测试:
    过滤: test_allowed_env_vars_whitelist
    层级: 单元
  当 既有白名单用例运行
  那么 通过（除新增 PATH/SYSTEMROOT 种子外，任意非白名单变量仍不可见）

### Rule: group-kill — 超时 kill 覆盖进程树

场景: 超时 kill 达到后台孙进程（critical）
  标签: critical
  测试:
    过滤: test_hook_timeout_kills_process_group
    层级: 单元
  假设 hook 命令 `sh -c "sleep 300 &"` 且 hook 超时设为 0.5s
  当 hook 执行超时
  那么 shell 与后台 sleep 均被终止（进程组 kill；用例自证孙进程在宽限期内退出）

场景: 信号杀死判失败语义不回归（负例）
  测试:
    过滤: test_signal_killed_hook_is_failure_not_success
    层级: 单元
  当 既有信号语义用例运行
  那么 通过（killed ≠ success 不变）

场景: 四类命令触发与既有决策语义套件不回归（负例，stdout 面冻结）
  测试:
    过滤: test_four_command_kinds_trigger
    层级: 集成
  当 既有四类命令触发用例运行
  那么 `test_four_command_kinds_trigger` 与 `test_pre_tool_use_blocked`、
  `test_continue_on_block_soft_fail`、`test_hook_timeout_policy` 均通过
  （stdout 公告语义与既有决策行为零变化；veto 退役见 013 修订）
