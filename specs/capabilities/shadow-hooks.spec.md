spec: capability
name: "shadow-hooks"
tags: [capability]
---

## 意图

Hook 生命周期钩子的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-013-hooks-system -->
### Rule: hook-event — 事件触发

场景: 关键事件触发四类命令（critical）
  标签: critical
  测试:
    过滤: test_four_command_kinds_trigger
    层级: 集成
  假设 配置了 `command` / `prompt` / `http` / `agent` 四类 hook 各一
  当 会话触发 `user_prompt_submit`
  那么 四类 hook 均按配置执行

场景: pre_tool_use 阻断
  测试:
    过滤: test_pre_tool_use_blocked
    层级: 单元
  假设 一个返回 `blocked` 的 `pre_tool_use` hook 匹配某工具
  当 agent 调用该工具
  那么 工具被阻断且不执行

<!-- 来源: shadow-013-hooks-system -->
### Rule: hook-decision — 决策语义

场景: rewrite 携带 input 改写输入
  测试:
    过滤: test_rewrite_announcement_with_input_rewrites
    层级: 单元
  假设 一个 `pre_tool_use` hook 输出携带 `input` 的 `rewrite` 公告
  当 agent 调用工具
  那么 工具输入被替换为公告 `input`

场景: rewrite 缺 input 不算改写
  测试:
    过滤: test_rewrite_without_input_is_not_a_rewrite
    层级: 单元
  假设 一个 `pre_tool_use` hook 输出不含 `input` 的 `rewrite` 公告
  当 agent 调用工具
  那么 不产生改写记录，按原输入继续

场景: config_change exit 2 是普通失败（veto 退役）
  测试:
    过滤: test_config_change_exit_two_is_plain_failure
    层级: 单元
  假设 `config_change` hook 返回 `exit 2`
  当 钩子被派发
  那么 记普通失败且汇总决策不变（veto 杠杆已退役，事件无派发面）

场景: stdout 杂音丢弃公告并诊断
  测试:
    过滤: test_pre_tool_use_stdout_noise_stays_ran_and_diagnosed
    层级: 单元
  假设 一个 `pre_tool_use` hook 在 JSON 公告之前输出了其他内容
  当 钩子以退出码 0 结束
  那么 按退出码记普通运行且公告被丢弃（stdout 须为纯公告，此类杂音触发诊断谓词）

场景: 失败运行的杂音 stdout 同样诊断
  测试:
    过滤: test_pre_tool_use_stdout_noise_on_failure_stays_plain_failure
    层级: 单元
  假设 一个 `pre_tool_use` hook 在杂音 stdout 中埋有 `blocked` 公告并以非零码退出
  当 钩子执行结束
  那么 记普通失败且公告被丢弃（可解析的 `blocked` 本应无视退出码否决——失败分类只报退出码，丢失的否决企图由诊断谓词揭示）

场景: stderr 流量不污染 stdout 公告
  测试:
    过滤: test_stderr_does_not_corrupt_announcement
    层级: 单元
  假设 一个 `pre_tool_use` hook 向 stderr 写警告行、向 stdout 写 `blocked` 公告
  当 钩子执行
  那么 stderr 不混入 stdout，公告照常解析并阻断（非决策输出走 stderr 通道）

场景: continueOnBlock soft-fail
  测试:
    过滤: test_continue_on_block_soft_fail
    层级: 单元
  假设 `prompt` 型 hook 设置 `continueOnBlock` 且被阻断
  当 校验器执行
  那么 操作允许继续

场景: FailedAbort 中止
  测试:
    过滤: test_failed_abort_stops
    层级: 单元
  假设 hook 失败语义为 `FailedAbort`
  当 事件触发
  那么 操作中止且后续 hook 不执行

场景: FailedContinue 继续
  测试:
    过滤: test_failed_continue_proceeds
    层级: 单元
  假设 hook 失败语义为 `FailedContinue`
  当 事件触发
  那么 操作继续且其他 hook 照常执行

场景: async 后台执行
  测试:
    过滤: test_async_hook_non_blocking
    层级: 单元
  假设 hook 标记为 `async`
  当 事件触发
  那么 不阻塞主流程且后台完成

场景: config mode 键表达后台面
  测试:
    过滤: test_hook_config_mode_async_resolves
    层级: 单元
  假设 `[hooks.stop]` 段声明 `mode = "async"`（或显式 `sync`）
  当 配置解析
  那么 HookEntry.mode 如实落位；未知拼写报分类错误并列出 `sync`/`async` 两拼写

场景: block 别名与 blocked 同判
  测试:
    过滤: test_block_alias_accepted_as_blocked
    层级: 单元
  假设 一个 stop 面 hook 输出 `{"decision":"block","reason":"run tests"}`（CC 拼法）
  当 interpret 分类该 stdout
  那么 与 `blocked` 同判（阻断决策携 reason）；对照 `post_tool_use` 面同输出产出
    Feedback 附加

<!-- 来源: shadow-013-hooks-system -->
### Rule: hook-safety — 安全

场景: allowedEnvVars 白名单
  测试:
    过滤: test_allowed_env_vars_whitelist
    层级: 单元
  假设 hook 配置了 `allowedEnvVars`
  当 执行 hook
  那么 环境仅包含白名单变量且不含 secrets

场景: 超时按配置放行或阻断
  测试:
    过滤: test_hook_timeout_policy
    层级: 单元
  假设 hook 超过 per-hook `timeout`
  当 触发
  那么 按配置放行或阻断，且错误进入事件流

<!-- 来源: shadow-079-m2-hooks-decision-semantics -->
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

<!-- 来源: shadow-079-m2-hooks-decision-semantics -->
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

<!-- 来源: shadow-079-m2-hooks-decision-semantics -->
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

<!-- 来源: shadow-079-m2-hooks-decision-semantics -->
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

<!-- 来源: shadow-085-m2-hooks-async-rewake-nonblocking -->
### Rule: async-rewake-nonblocking — rewake 上浮不阻塞宿主 run

场景: asyncRewake dispatch 非阻塞（critical）
  标签: critical
  测试:
    过滤: test_asyncrewake_dispatch_nonblocking
    层级: 单元
  假设 asyncRewake 钩子睡眠 100ms（timeout 更长），宿主计时
  当 `run` 执行该钩子的 dispatch 流程
  那么 run 在 50ms 内返回（非阻塞断言；后台完成远慢于 run 返回）

场景: rewake 记录事后到达 summary（critical）
  标签: critical
  测试:
    过滤: test_asyncrewake_record_arrives_after_completion
    层级: 单元
  假设 asyncRewake 钩子睡眠 100ms
  当 run 返回后宿主等待 200ms 再读 summary.rewakes
  那么 含该记录（event/matcher/outcome 字段齐全，事后上浮语义）
  并且 plain Async 对照组无记录（可区分性不回归）

场景: 既有 rewake 可观测语义不回归（负例）
  测试:
    过滤: test_plain_async_no_rewake
    层级: 单元
  当 既有 `test_plain_async_no_rewake` 与适配后的
    `test_asyncrewake_records_rewake_signal` 运行
  那么 均通过（rewake 与 plain Async 可区分；记录含 event/matcher/outcome）

场景: 后台失败与超时 outcome 措辞不回归（负例）
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 单元
  假设 asyncRewake 钩子分别以非零退出与超时（sleep 超过 timeout）结束
  当 宿主等待后台完成后读 summary.rewakes
  那么 失败例 outcome 含 `failed:` 家族、超时例含 `timeout after` 家族
  并且 决策仍为 Continue（async 不上浮决策，013 语义不回归）

场景: dispatch_async 注释与代码一致（负例）
  测试:
    过滤: test_asyncrewake_dispatch_nonblocking
    层级: 单元
  当 守卫读 runner.rs 的 dispatch_async 文档注释
  那么 不含「never blocks the flow」类与代码矛盾的绝对化表述（注释描述读时快照语义）

场景: rewake 记录存储有帽
  测试:
    过滤: test_rewake_store_caps_at_limit
    层级: 单元
  假设 共享存储已有 `REWAKE_RECORD_CAP` 条记录
  当 再追加新记录
  那么 存储长度保持 `REWAKE_RECORD_CAP` 且最旧记录先被丢弃（有界纪律，长会话不无界增长）

<!-- 来源: shadow-088-m2-hooks-rewake-signal-death -->
### Rule: async-classification-alignment — async outcome 与 sync interpret 分类对齐

场景: 信号死亡记 failed（critical）
  标签: critical
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 单元
  假设 asyncRewake 钩子进程被信号杀死（无退出码）
  当 后台任务完成、宿主读取 rewake 记录
  那么 outcome 归入 `failed:` 族（含 signal-death 语义措辞），绝不记 `ok`

场景: 非零退出记 failed
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 单元
  假设 asyncRewake 骨架码 `exit 3`
  当 后台任务完成、宿主读取 rewake 讅录
  那么 outcome 归入 `failed:` 族（含退出码语义措辞）

场景: 正常退出记 ok
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 单元
  假设 asyncRewake 骨架码 `exit 0`
  当 后台任务完成、宿主读取 rewake 记录
  那么 outcome 精确等于 `ok`

场景: 超时记 timeout 族
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 集成
  假设 asyncRewake 钩子睡眠超过 per-hook timeout
  当 后台任务超时
  那么 outcome 归入 `timeout after` 族

<!-- 来源: shadow-088-m2-hooks-rewake-signal-death -->
### Rule: classification-single-source — 分类逻辑单源守卫

场景: Some(0)|None 回归模式被封死
  测试:
    过滤: test_async_classification_single_source
    层级: 守卫
  当 守卫扫描 runner.rs 非测试源码
  那么 `AsyncTask` run 路径不存在 `Some(0) | None` 模式（sync `interpret` 的 None=Failed 语义不被 async 路径重实现为 Ok）

场景: 既有语义零回归
  测试:
    过滤: test_asyncrewake_records_rewake_signal
    层级: 单元
  假设 085 修复后的 hooks 测试基线
  当 全量 hooks 测试执行
  那么 `test_asyncrewake_records_rewake_signal` / `test_plain_async_no_rewake` / `test_asyncrewake_dispatch_nonblocking` / `test_asyncrewake_record_arrives_after_completion` / `test_async_hook_non_blocking` 全部原样通过
