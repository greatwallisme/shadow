spec: capability
name: "shadow-hooks"
tags: [capability]
satisfies: [REQ-SHADOW-020, REQ-SHADOW-029, REQ-SHADOW-035, REQ-SHADOW-040-HOOKS, REQ-SHADOW-041-HOOKS, REQ-SHADOW-042-HOOKS, REQ-SHADOW-043-HOOKS]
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
### Rule: rewake-signal — asyncrewake 与 Async 可区分

场景: asyncrewake 完成产生 rewake 记录（critical）
  标签: critical
  测试:
    过滤: test_asyncrewake_records_rewake_signal
    层级: 单元
  假设 一个 asyncrewake 模式 hook 配置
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
  假设 hook 命令在后台派生一个携唯一探针 token 的孙进程，且 hook 超时设为 0.5s
  当 hook 执行超时
  那么 shell 与后台孙进程均被终止（进程组 kill；用例以有界轮询自证孙进程退出）
  <!--
    平台边界：场景由 `#[cfg(unix)]` 用例证明——前提里的 `sh -c` 与探针 `pgrep`
    都是 unix 面（Windows 走 `cmd /C` 与 job object）。探针 token 唯一化是
    M1.4 纪律：`pgrep -f` 是子串匹配，裸 `sleep 300` 会观测到并行实例与操作者
    自己的进程。
  -->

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

场景: asyncrewake dispatch 非阻塞（critical）
  标签: critical
  测试:
    过滤: test_asyncrewake_dispatch_nonblocking
    层级: 单元
  假设 asyncrewake 钩子睡眠 100ms（timeout 更长），宿主计时
  当 `run` 执行该钩子的 dispatch 流程
  那么 run 在 50ms 内返回（非阻塞断言；后台完成远慢于 run 返回）

场景: rewake 记录事后到达 summary（critical）
  标签: critical
  测试:
    过滤: test_asyncrewake_record_arrives_after_completion
    层级: 单元
  假设 asyncrewake 钩子睡眠 100ms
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
  假设 asyncrewake 钩子分别以非零退出与超时（sleep 超过 timeout）结束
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
  假设 asyncrewake 钩子进程被信号杀死（无退出码）
  当 后台任务完成、宿主读取 rewake 记录
  那么 outcome 归入 `failed:` 族（含 signal-death 语义措辞），绝不记 `ok`

场景: 非零退出记 failed
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 单元
  假设 asyncrewake 骨架码 `exit 3`
  当 后台任务完成、宿主读取 rewake 讅录
  那么 outcome 归入 `failed:` 族（含退出码语义措辞）

场景: 正常退出记 ok
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 单元
  假设 asyncrewake 骨架码 `exit 0`
  当 后台任务完成、宿主读取 rewake 记录
  那么 outcome 精确等于 `ok`

场景: 超时记 timeout 族
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 集成
  假设 asyncrewake 钩子睡眠超过 per-hook timeout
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

<!-- 来源: shadow-230-cd-primitive-cwd-changed-hook -->
### Rule: cd-command — /cd 命令面与校验

场景: /cd 换目录且工具随动（critical）
  标签: critical
  测试:
    过滤: test_set_working_dir_swaps_cwd_for_tool_execution
    层级: 单元
  假设 临时目录 A 下建子目录 B，装好 bash 工具的会话启动于 A
  当 对会话应用 `/cd B` 的换目录面
  那么 `tool_context` 的 cwd 为 B 的规范路径，且 bash 工具执行 `pwd` 输出落在 B

场景: 相对路径与符号链接规范解析
  测试:
    过滤: test_cd_route_resolves_relative_and_canonical
    层级: 单元
  假设 目录 A 下有子目录 B 与指向 B 的符号链接 L
  当 分别以相对路径 `B` 与符号链接 `L` 为参数解析 `/cd` 目标
  那么 两者解析为同一规范路径（canonicalize，pwd -P 对齐）

场景: 目标不存在报错且目录不变（critical）
  标签: critical
  测试:
    过滤: test_cd_route_rejects_missing_target
    层级: 单元
  假设 会话目录 A 下不存在名为 missing 的路径
  当 提交 `/cd missing`
  那么 输出显式错误行，cwd 保持 A，`cwd_changed` 零 fire

场景: 文件目标拒绝
  测试:
    过滤: test_cd_route_rejects_file_target
    层级: 单元
  假设 目录 A 下有普通文件 f
  当 提交 `/cd f`
  那么 错误行含 `Not a directory: ` 且 cwd 保持 A

场景: bare /cd 显示当前目录
  测试:
    过滤: test_cd_route_bare_shows_current_directory
    层级: 单元
  假设 会话目录为 A
  当 提交 `/cd`（空参）
  那么 输出行含 A，与 `/effort` `/rename` 的空参显示形态同款（show-current 惯例），
    cwd 不变且 `cwd_changed` 零 fire

场景: ~ 前缀展开为家目录
  测试:
    过滤: test_cd_route_expands_home_prefix
    层级: 单元
  假设 家目录可解析
  当 提交 `/cd ~`
  那么 解析目标为家目录的规范路径

场景: mid-turn 提交拒绝
  测试:
    过滤: test_cd_midturn_refused_with_notice
    层级: 单元
  假设 回合运行中
  当 提交 `/cd <dir>`
  那么 出 idle-only 提示 notice，cwd 不变，零 fire

场景: Minimal 保留 cd
  测试:
    过滤: test_cd_allowed_under_minimal_profile
    层级: 单元
  假设 Minimal profile 的 `dispatcher_for_profile`
  当 查命令表
  那么 `cd` 在表且 `MINIMAL_FILTERED_BUILTINS` 不含 `cd`

场景: 非交互 dispatcher 回退 usage
  测试:
    过滤: test_cd_builtin_reports_usage_contract
    层级: 单元
  假设 无会话的裸 dispatcher
  当 dispatch `cd` 带 `/tmp` 参数
  那么 输出 usage 契约文案（交互面提示），零目录变更

<!-- 来源: shadow-230-cd-primitive-cwd-changed-hook -->
### Rule: cwd-slot — cwd 传递形状

场景: 子代理 spawn 现读新目录
  测试:
    过滤: test_child_context_after_cd_uses_new_cwd
    层级: 单元
  假设 会话启动于 A，子代理 spec 可解析
  当 换目录到 B 后构建 `child_context_for`
  那么 子上下文 cwd 为 B（`child_context_for` 现读共享 slot）

场景: 冻结提示上下文重建
  测试:
    过滤: test_cd_rebuilds_frozen_prompt_context
    层级: 单元
  假设 会话启动于 A（非 git 目录），B 为一 git 仓库根
  当 换目录到 B
  那么 `frozen_prompt_context` 的 cwd 渲染为 B 且环境块 is_git_repository 翻转为真

场景: 前缀漂移归因 SystemPromptChanged
  测试:
    过滤: test_cd_rebuild_marks_system_prompt_changed
    层级: 单元
  假设 会话已构建系统提示
  当 换目录触发 prompt 重组装
  那么 前缀指纹的 system_prompt 分量变化且归因面为 `SystemPromptChanged`（非误报面）

场景: /reload 扫描根现读新树
  测试:
    过滤: test_reload_after_cd_scans_new_tree
    层级: 集成
  假设 新目录 B 下布置 `.shadow/skills/` 树，会话启动于 A
  当 `/cd B` 后执行 `/reload`
  那么 B 树的 skill 被发现、A 树的 skill 不再出现在激活面

场景: watcher 重挂根（critical）
  标签: critical
  测试:
    过滤: test_cd_reroots_extension_watcher
    层级: 集成
  假设 装好 extension watcher 的会话（根=A）
  当 `/cd B` 后在 B 树 touch 触发面文件，随后在 A 树 touch 同类文件
  那么 B 树事件送达 auto 信号、A 树事件在轮询窗内零信号（旧 watcher 已退役）

<!-- 来源: shadow-230-cd-primitive-cwd-changed-hook -->
### Rule: cwd-changed-face — cwd_changed hook 面

场景: 词汇表恰 22 个事件（critical）
  标签: critical
  测试:
    过滤: test_hook_event_vocabulary_is_twenty_three
    层级: 单元
  假设 `HookEvent` 枚举
  当 取 `all()` 全表并逐一 `as_str`
  那么 恰 22 个变体且含蛇形名 `cwd_changed`

场景: 三分区 20+2+0 零重叠（critical）
  标签: critical
  测试:
    过滤: test_partition_is_twenty_one_reachable_two_external_zero_unreachable
    层级: 单元
  假设 词汇表 22 事件
  当 取 `reachable_events` 与 `externally_produced_events` 两集
  那么 可达恰 20（含 `CwdChanged`）、外生产恰 [`ConfigChange`, `SessionEnd`]、
    不可达集为空且三集零重叠

场景: core 面分区与词汇表同源
  测试:
    过滤: test_hook_face_partitions_match_cwd_changed_addition
    层级: 单元
  假设 core 直 fire 名册与锚映射表
  当 对 22 事件做面映射分区断言
  那么 20 个可达事件各有 core 生产面（`CwdChanged` 入直 fire 名册且不落锚映射）、
    2 个外生产事件无 core 面、零事件漏配

场景: cwd_changed 决策杠杆为零
  测试:
    过滤: test_allowed_decisions_cwd_changed_has_no_levers
    层级: 单元
  假设 `allowed_decisions` 表驱动单源
  当 查询 `cwd_changed`
  那么 `can_block`/`can_rewrite`/`can_feedback` 全 false

场景: 全部 22 事件可配置（critical）
  标签: critical
  测试:
    过滤: test_hooks_config_accepts_all_twenty_three_events
    层级: 单元
  假设 shadow-config 装载器
  当 对 22 个事件逐一解析 `[hooks.<event>]` 段
  那么 零分类启动错误且 `hooks_unreachable_events` 派生为空集

场景: /cd awaited fire 恰一次携 old/new（critical）
  标签: critical
  测试:
    过滤: test_cd_fires_cwd_changed_once_with_old_new_payload
    层级: 单元
  假设 装 stdin 记录器脚本为 `cwd_changed` hook 的会话启动于 A
  当 换目录到 B
  那么 hook 恰执行一次，stdin JSON 含 `event=cwd_changed`（shadow 既有输入词汇，
    非 CC 的 `hook_event_name` 键）、`old_cwd=A`、`new_cwd=B`，且 hook 进程工作
    目录为 B

场景: 无杠杆 blocked 公告按 Ran 记录
  测试:
    过滤: test_cwd_changed_block_announcement_records_ran
    层级: 单元
  假设 `cwd_changed` hook 输出 `{"decision":"blocked"}`
  当 `cwd_changed` 事件派发该 hook
  那么 汇总决策为 Continue 且公告按 Ran 记录（079 无杠杆语义保持）

场景: hook 失败不阻塞换目录
  测试:
    过滤: test_cd_succeeds_when_cwd_changed_hook_fails
    层级: 单元
  假设 `cwd_changed` hook 以非零码退出
  当 换目录到 B
  那么 cwd 仍换到 B 且失败经返回值浮出（路由臂警告行来源），换目录不被阻塞

场景: 未装 hooks 零 fire
  测试:
    过滤: test_cd_without_hooks_skips_cwd_changed_fire
    层级: 单元
  假设 未装任何 hook 的会话
  当 换目录到 B
  那么 零派发（slot 空旁路），换目录照常完成

<!-- 来源: shadow-230-cd-primitive-cwd-changed-hook -->
### Rule: doc-truth — 文档归真

场景: PRD 与清单与触达注记归真（critical）
  标签: critical
  测试:
    过滤: test_prd_and_inventory_notes_match_230_semantics
    层级: 单元
  假设 doc/prd.md §6.9.1、doc/prd-non-v1-inventory.md、specs/shadow-013、specs/shadow-228
  当 文本守卫扫描归真标记
  那么 PRD `cwd_changed` 行注记 230 兑现；清单 M2+ 批行标注 229 兑现 4 件与 230 兑现
    `cwd_changed`、roadmap 批 7 事件保持未实现；013 含事件集 22 修订注；228 含
    HookFace 20 面与 watcher 重挂根修订注

<!-- 来源: shadow-230-cd-primitive-cwd-changed-hook -->
### Rule: review-fix-230 — /cd 校验与重挂根清偿

场景: bare ~ 过目录门
  测试:
    过滤: test_cd_bare_tilde_requires_directory
    层级: 单元
  假设 HOME 指向一个普通文件
  当 /cd ~（bare 形式）
  那么 拒绝且报 Not a directory（与常规路径同门），会话 cwd 不动

场景: ~\ 反斜缀按平台展开
  测试:
    过滤: test_cd_tilde_backslash_expansion_helper
    层级: 单元
  假设 home 相对前缀判别助手收到 `~\x` 与 windows 旗标
  当 判别展开
  那么 windows 旗标下按家目录相对处理、unix 下保持字面路径

场景: 非 ENOENT 访问错误改分类
  测试:
    过滤: test_cd_access_error_classification
    层级: 单元
  假设 目标以普通文件为父路径（canonicalize 产 ENOTDIR，非 NotFound）
  当 /cd 该目标
  那么 错误行为 cannot access 分类（no such directory 前缀只属 NotFound）

场景: 同目标 /cd 零变化短路
  测试:
    过滤: test_cd_same_target_noop
    层级: 单元
  假设 目标 canonicalize 后与当前会话 cwd 相同
  当 /cd 该目标
  那么 出提示、零 cwd_changed fire、零提示重组装、零 warm-up 请求

场景: watcher 死亡后 /cd 重臂
  测试:
    过滤: test_cd_rearms_dead_watcher
    层级: 单元
  假设 非 Minimal 会话的 watcher 已死亡（信号通道关闭退役）
  当 /cd 到新目录
  那么 重臂成立（新 rx/stop 在位）而非被 is_some 门短路

场景: 重挂根 discovery-only 重基线
  测试:
    过滤: test_cd_reroot_rebaselines_discovery_only
    层级: 单元
  假设 A 树有 skill 的会话 /cd 到含不同 skill 的 B 树
  当 重挂根执行
  那么 基线随 B 树重发现（不应用、不 fire、零时间线 reload 行）；B 树首事件 diff 不再
    对 A 基线整树换装

场景: sandbox 出 mounts 出引导行
  测试:
    过滤: test_cd_sandbox_outside_mounts_warns
    层级: 单元
  假设 隔离沙箱 stance 的会话 /cd 到 mounts 之外目标
  当 换目录完成
  那么 出引导警告行（工具将 boundary 拒绝与去向提示），换目录本身不阻塞

场景: task 存储根会话锚定
  测试:
    过滤: test_task_store_session_root_anchored
    层级: 单元
  假设 会话构造于 A 后 set_working_dir 到 B
  当 任务工具解析存储路径、CLI sweep 取 cwd
  那么 两侧均读构造时冻结的 A 根（task store 不随 /cd 劈裂）

场景: Windows verbatim 前缀剥离
  测试:
    过滤: test_windows_verbatim_prefix_stripped
    层级: 单元
  假设 剥离助手收到 \\?\\C:\\proj 与 \\\\?\\UNC\\srv\\share 两种形态
  当 规整
  那么 分别得 C:\\proj 与 \\\\srv\\share（unix 输入原样返回）

场景: footer 根标签随 /cd 重算
  测试:
    过滤: test_footer_root_label_follows_cd
    层级: 单元
  假设 会话 /cd 到新目录（非 git 树取短目录名、git 树取分支名）
  当 footer 根标签重算
  那么 标签以新目录派生（非启动目录的冻结值）

场景: /reload 后 /cd 不回退提示清单
  测试:
    过滤: test_cd_after_reload_keeps_listing
    层级: 单元
  假设 /reload 已应用新 skills 清单（live layers 回写，见 shadow-228 修订注）
  当 /cd 到新目录触发重组装
  那么 重组装后的提示仍列 /reload 后的清单（gate 与提示面不分叉）

<!-- 来源: shadow-232-additional-working-dirs -->
### Rule: add-dir-command — /add-dir 命令面与校验

场景: /add-dir 加目录成功并登记（critical）
  标签: critical
  测试:
    过滤: test_add_dir_route_adds_directory_and_lists
    层级: 单元
  假设 会话启动于目录 A，另存在目录 B
  当 提交 `/add-dir B`
  那么 输出含 `Added ` 与 `as a working directory for this session.`，列表含 A（标
    `(cwd)`）与 B，附加目录槽恰含 B 的规范路径

场景: 会话切换以目标快照 REPLACE 非 union（critical）
  标签: critical
  测试:
    过滤: test_resume_replaces_set_never_unions_across_switch
    层级: 单元
  假设 槽持有前会话目录 X，目标会话快照为 {T}
  当 经 restore 面切换会话
  那么 槽恰为 {T}（X 不泄漏）；空快照目标同时清槽与指令层

场景: 切换后 prompt 重组装且恢复层可见（critical）
  标签: critical
  测试:
    过滤: test_resume_switch_replaces_set_and_rebuilds_prompt
    层级: 单元
  假设 目标会话快照根 T 内有 AGENTS.md 指令，槽持前会话残留
  当 经 `resume_into_session` 切换并携层快照
  那么 槽 REPLACE、指令层重组装含 T 的指令、系统 prompt 同样可见且残留层消失

场景: 附加根会话中途被删执行自愈（critical）
  标签: critical
  测试:
    过滤: test_exec_skips_additional_root_deleted_mid_session
    层级: 单元
  假设 隔离沙箱会话已加目录 D，随后 D 自磁盘删除
  当 任意 bash 执行
  那么 执行成功（缺失 `--bind` 源被存在性过滤跳过，工具域不被毒杀）

场景: 附加目录内文件工具可达（隔离沙箱）
  测试:
    过滤: test_add_dir_extends_tools_reach_in_sandbox
    层级: 单元
  假设 隔离沙箱 stance 会话装好 read 工具，B 内有文件 f
  当 `/add-dir B` 后 read f 的绝对路径
  那么 边界检查通过且文件内容返回

场景: 相对路径与符号链接规范解析
  测试:
    过滤: test_add_dir_route_resolves_relative_and_canonical
    层级: 单元
  假设 目录 A 下有子目录 B 与指向 B 的符号链接 L
  当 分别以相对路径 `B` 与符号链接 `L` 为参数解析 `/add-dir` 目标
  那么 两者解析为同一规范路径且槽内恰一条（canonicalize 去重）

场景: ~ 前缀展开为家目录
  测试:
    过滤: test_add_dir_route_expands_home_prefix
    层级: 单元
  假设 家目录可解析
  当 提交 `/add-dir ~`
  那么 登记目标为家目录的规范路径

场景: 目标不存在拒绝且零变更（critical）
  标签: critical
  测试:
    过滤: test_add_dir_route_rejects_missing_target
    层级: 单元
  假设 会话目录下不存在名为 missing 的路径
  当 提交 `/add-dir missing`
  那么 输出显式错误行，附加目录槽为空，`dir_added` 零 fire，零 wire 事件

场景: 非 UTF-8 目标门拒（critical）
  标签: critical
  测试:
    过滤: test_add_dir_rejects_non_utf8_target
    层级: 单元
  假设 目录 A 下有非 UTF-8 名目录与指向它的符号链接 L
  当 以 `L` 为参数解析 `/add-dir` 目标
  那么 分类拒绝 `not a valid UTF-8 path: ` 且零登记（快照 ride JSONL 文本，有损记录
    会在下次 restore 静默蒸发）

场景: 文件目标拒绝
  测试:
    过滤: test_add_dir_route_rejects_file_target
    层级: 单元
  假设 目录 A 下有普通文件 f
  当 提交 `/add-dir f`
  那么 错误行含 `Not a directory: ` 且槽不变

场景: cwd 内幂等拒绝
  测试:
    过滤: test_add_dir_route_rejects_inside_current_cwd
    层级: 单元
  假设 会话 cwd 为 A，其子目录 B
  当 提交 `/add-dir B`（B 在 A 内）
  那么 错误行含 `Already within a working directory: ` 且槽为空

场景: 重复加幂等拒绝
  测试:
    过滤: test_add_dir_route_rejects_duplicate
    层级: 单元
  假设 B 已在附加目录槽
  当 再次提交 `/add-dir B`
  那么 错误行含 `Already within a working directory: ` 且槽恰一条，零重复 fire

场景: bare /add-dir 显示列表零变更
  测试:
    过滤: test_add_dir_bare_shows_listing_without_change
    层级: 单元
  假设 会话 cwd 为 A 且槽含 B
  当 提交 `/add-dir`（空参）
  那么 输出列表含 A（标 `(cwd)`）与 B，槽不变，零 fire 零 wire 事件

场景: mid-turn 提交拒绝
  测试:
    过滤: test_add_dir_midturn_refused_with_notice
    层级: 单元
  假设 回合运行中
  当 提交 `/add-dir <dir>`
  那么 出 idle-only 提示 notice，槽不变，零 fire

场景: Minimal 保留 add-dir
  测试:
    过滤: test_add_dir_allowed_under_minimal_profile
    层级: 单元
  假设 Minimal profile 的 `dispatcher_for_profile`
  当 查命令表
  那么 `add-dir` 在表且 `MINIMAL_FILTERED_BUILTINS` 不含 `add-dir`

场景: 非交互 dispatcher 回退 usage
  测试:
    过滤: test_add_dir_builtin_reports_usage_contract
    层级: 单元
  假设 无会话的裸 dispatcher
  当 dispatch `add-dir` 带目录参数
  那么 输出 usage 契约文案（交互面提示），零目录变更

<!-- 来源: shadow-232-additional-working-dirs -->
### Rule: workspace-slot — 附加目录传递形状

场景: /cd 不清除附加目录（critical）
  标签: critical
  测试:
    过滤: test_cd_keeps_additional_dirs
    层级: 单元
  假设 会话槽含 B，另有目录 C
  当 `/cd C` 完成后再查槽
  那么 槽仍恰含 B（附加目录集独立于 cwd）

场景: 子代理上下文现读附加根
  测试:
    过滤: test_child_context_sees_additional_dirs
    层级: 单元
  假设 会话启动于 A，子代理 spec 可解析
  当 `/add-dir B` 后构建 `child_context_for`
  那么 子上下文 `ToolContext` 附加目录槽含 B（共享槽现读）
    （2026-10-05 批2修订：断言对象改为**经 `child_context_for` 构建的子上下文**——
    旧测试只断言 `context.clone()` 共享，未打在声称的 API 上，第三方复审 SB-7）

场景: 沙箱边界判附加根内通过
  测试:
    过滤: test_sandbox_check_path_admits_additional_root
    层级: 单元
  假设 隔离模式沙箱 writable 挂载为 A，附加根槽含 B
  当 `check_path` 判 B 内路径
  那么 通过（判定集=配置挂载+附加根）

场景: 沙箱执行声明附加根挂载
  测试:
    过滤: test_sandbox_exec_declares_additional_root_mounts
    层级: 单元
  假设 隔离模式沙箱附加根槽含 B
  当 一次 bash 执行走 `exec_with_mounts`
  那么 挂载声明含 B（writable 语义）且调用方自声明挂载不丢（032 转发纪律）

场景: LocalDirect 直通语义不变
  测试:
    过滤: test_local_direct_boundary_unchanged_by_additional_dirs
    层级: 单元
  假设 LocalDirect 模式沙箱
  当 `check_path` 判附加根外路径
  那么 直通通过（权限域扩张定夺：不因未加目录而拒绝，加目录也不设新墙）

场景: file-history 附加目录 verbatim 备份
  测试:
    过滤: test_additional_dir_edit_backs_up_verbatim
    层级: 单元
  假设 附加目录 B 内有文件 f 且 checkpointing 开启
  当 编辑工具写 f
  那么 blob 落项目池且存储路径为 f 的 verbatim 绝对路径（193 路径纪律，cwd 外不相对化）

<!-- 来源: shadow-232-additional-working-dirs -->
### Rule: instructions-linkage — 项目指令追加层

场景: /reload 以当前根树重组装附加层（critical）
  标签: critical
  测试:
    过滤: test_reload_recomposes_additional_instruction_layer
    层级: 单元
  假设 附加根 R 的 AGENTS.md 已编辑为 v2 且 `/add-dir` 时层文本为 v1
  当 `/reload`（含 watcher 触发的 auto-apply）执行
  那么 层文本重组装为 v2 且 prompt_changed 成立（层变化加入重建条件；空根集同时清层）

场景: 启动 flag 指令链并入
  测试:
    过滤: test_add_dir_flag_loads_additional_instructions
    层级: 集成
  假设 B 树布置 `.shadow/AGENTS.md`，以 `--add-dir B` 启动 run 模式
  当 系统提示组装完成
  那么 提示含 B 树指令文档内容

场景: 运行时追加层重组装生效（critical）
  标签: critical
  测试:
    过滤: test_add_dir_appends_instruction_layer_on_rebuild
    层级: 单元
  假设 B 树布置 `.shadow/AGENTS.md`，会话已构建系统提示
  当 `/add-dir B` 触发 `toolset_changed_rebuild` 重组装
  那么 重组装后的提示含 B 树指令内容且前缀漂移归因 `SystemPromptChanged`

场景: 附加根 AGENTS.md 编辑唤醒 auto-apply（2026-10-05 批2修订）
  测试:
    过滤: test_additional_root_agents_edit_triggers_auto_reload
    层级: 集成
  假设 会话已 `/add-dir B`（watcher 已挂）
  当 编辑 B/AGENTS.md 经真实 watcher 信号链到达 idle wake
  那么 auto-apply 触发且追加层重组装含新文本（谓词 `watcher_relevant_path`
    对附加根层指令文档放行）

场景: 追加层不重收祖先链（2026-10-05 批2修订）
  测试:
    过滤: test_additional_layer_no_ancestor_recollect
    层级: 集成
  假设 cwd=`/repo/crates/a` 且 `/repo/AGENTS.md` 存在，`/add-dir /repo/crates/b`
  当 组装主链与追加层
  那么 `/repo/AGENTS.md` 恰出现一次（追加层收集不越过附加根域）；无 git 根的
    附加根不向上收集到文件系统根

场景: 子代理前缀含追加层
  测试:
    过滤: test_child_prefix_carries_additional_layer
    层级: 单元
  假设 附加目录追加层已置
  当 `compose_child_prefix` 渲染子前缀
  那么 项目上下文层含追加层内容（主链快照不变）

场景: 主链冻结纪律保持
  测试:
    过滤: test_main_instruction_chain_stays_first_set_wins
    层级: 单元
  假设 主链快照已冻结
  当 `/add-dir` 只追加附加层
  那么 主链快照字节不变（159/171 first-set-wins 不被运行时改写）

<!-- 来源: shadow-232-additional-working-dirs -->
### Rule: discovery-linkage — skills 与 watcher 随附加根

场景: 附加根 skills 进发现集
  测试:
    过滤: test_add_dir_discovers_additional_root_skills
    层级: 单元
  假设 B 树布置 `.shadow/skills/extra/SKILL.md`
  当 `/add-dir B` 后执行发现应用面
  那么 该 skill 经 228 应用面进激活门发现集且提示清单列它，agents 发现面同走 `.shadow/agents` 根集

场景: watcher 盯附加根（critical）
  标签: critical
  测试:
    过滤: test_add_dir_watches_additional_root
    层级: 集成
  假设 装好 watcher 的会话 `/add-dir B`，B 树与文件先于 spawn 布置
  当 B 树 touch 触发面文件、未加目录 C 树 touch 同类文件
  那么 B 树事件送达热加载信号、C 树事件轮询窗内零信号，句柄集含该根（spawn/retire 机制）

场景: /reload 扫描附加根
  测试:
    过滤: test_reload_scans_additional_roots
    层级: 集成
  假设 会话槽含 B，B 树布置 `.shadow/skills/late/SKILL.md`
  当 执行 `/reload`
  那么 late skill 进应用集（扫描根集=cwd+附加根）

<!-- 来源: shadow-232-additional-working-dirs -->
### Rule: dir-added-face — dir_added hook 面

场景: 词汇表恰 23 个事件（critical）
  标签: critical
  测试:
    过滤: test_hook_event_vocabulary_is_twenty_three
    层级: 单元
  假设 `HookEvent` 枚举
  当 取 `all()` 全表并逐一 `as_str`
  那么 恰 23 个变体且含蛇形名 `dir_added`

场景: 三分区 21+2+0 零重叠（critical）
  标签: critical
  测试:
    过滤: test_partition_is_twenty_one_reachable_two_external_zero_unreachable
    层级: 单元
  假设 词汇表 23 事件
  当 取 `reachable_events` 与 `externally_produced_events` 两集
  那么 可达恰 21（含 `DirAdded`）、外生产恰 [`ConfigChange`, `SessionEnd`]、
    不可达集为空且三集零重叠

场景: core 面分区与词汇表同源
  测试:
    过滤: test_hook_face_partitions_match_dir_added_addition
    层级: 单元
  假设 core 直 fire 名册与锚映射表
  当 对 23 事件做面映射分区断言
  那么 21 个可达事件各有 core 生产面（`DirAdded` 入直 fire 名册且不落锚映射）、
    2 个外生产事件无 core 面、零事件漏配

场景: dir_added 决策杠杆为零
  测试:
    过滤: test_allowed_decisions_dir_added_has_no_levers
    层级: 单元
  假设 `allowed_decisions` 表驱动单源
  当 查询 `dir_added`
  那么 `can_block`/`can_rewrite`/`can_feedback` 全 false

场景: 全部 23 事件可配置（critical）
  标签: critical
  测试:
    过滤: test_hooks_config_accepts_all_twenty_three_events
    层级: 单元
  假设 shadow-config 装载器
  当 对 23 个事件逐一解析 `[hooks.<event>]` 段
  那么 零分类启动错误且 `hooks_unreachable_events` 派生为空集

场景: /add-dir awaited fire 恰一次携 payload（critical）
  标签: critical
  测试:
    过滤: test_add_dir_fires_dir_added_once_with_payload
    层级: 单元
  假设 装 stdin 记录器脚本为 `dir_added` hook 的会话
  当 `/add-dir B`（此前槽已含 C）
  那么 hook 恰执行一次，stdin JSON 含 `event=dir_added`、`path=B`、`dirs` 含 B 与 C，
    且 hook 进程工作目录为会话 cwd

场景: hook 失败不阻塞加目录
  测试:
    过滤: test_add_dir_succeeds_when_dir_added_hook_fails
    层级: 单元
  假设 `dir_added` hook 以非零码退出
  当 `/add-dir B`
  那么 槽仍收入 B 且失败经返回值浮出（路由臂警告行来源），加目录不被阻塞

场景: 未装 hooks 零 fire
  测试:
    过滤: test_add_dir_without_hooks_skips_dir_added_fire
    层级: 单元
  假设 未装任何 hook 的会话
  当 `/add-dir B`
  那么 零派发（slot 空旁路），加目录照常完成

<!-- 来源: shadow-232-additional-working-dirs -->
### Rule: persistence — 快照式持久化

场景: 事件落 JSONL 且 resume 恢复（critical）
  标签: critical
  测试:
    过滤: test_workspace_dirs_event_persists_and_resume_restores
    层级: 集成
  假设 以 `--add-dir B` 启动的会话又 `/add-dir C`
  当 会话文件落两条 `workspace_dirs_changed` 快照且 resume
  那么 恢复集恰为 {B, C}（最后一条快照为单一真源）

场景: fork 继承父链集合
  测试:
    过滤: test_fork_inherits_workspace_dirs
    层级: 单元
  假设 父会话快照含 B
  当 fork 子会话并重放父前缀
  那么 子会话恢复集含 B

场景: pre-v28 会话恢复空集
  测试:
    过滤: test_resume_pre_v28_session_restores_empty_dirs
    层级: 单元
  假设 旧版本会话文件（无 `workspace_dirs_changed` 行）
  当 resume
  那么 恢复集为空且零错误（纯新增 kind：旧文件不含该行，解析零失败）

场景: pre-v28 头拒绝快照并告警（critical）
  标签: critical
  测试:
    过滤: test_persist_refuses_pre_v28_header_with_reason
    层级: 单元
  假设 会话文件头版本为 27（append 投影会按文件版本静默 OMIT v28 行，header 永不
    升级）
  当 `/add-dir` 成功臂尝试落快照
  那么 持久化面拒绝且告警行含 `wire v27`（绝不断言一个下次 resume 不兑现的成功）

场景: 不变集合不重写快照
  测试:
    过滤: test_persist_idempotent_on_unchanged_set
    层级: 单元
  假设 会话已落快照 {B}
  当 以同一集合再次持久化
  那么 会话文件快照行数仍为 1（基线比对在单 helper 内，写入点无法漏带）

场景: 恢复丢弃不可解析根逐条告警（critical）
  标签: critical
  测试:
    过滤: test_restore_warns_on_unresolvable_root
    层级: 单元
  假设 快照记录 {gone, live}，其中 gone 已不在磁盘
  当 restore
  那么 恢复集为 {live} 且告警行恰一条、含 `no longer resolves`

场景: v28 迁移链登记与旧读者拒绝
  测试:
    过滤: test_v28_registered_in_migration_chain
    层级: 单元
  假设 shadow-contract ledger 与迁移链
  当 注册 v28 步并以旧版本读者读 v28 文件
  那么 拒绝为 version-too-new 分类错误（非 mid-stream 反序列化失败）

<!-- 来源: shadow-232-additional-working-dirs -->
### Rule: cli-surface — flag、配置键与 contract 随迁

场景: flag 预置种子集（critical）
  标签: critical
  测试:
    过滤: test_add_dir_flag_seeds_startup_dirs
    层级: 集成
  假设 以 `--add-dir B --add-dir C` 启动
  当 装配完成
  那么 附加目录槽恰含 B 与 C 的规范路径，且种子非空时快照事件落会话文件

场景: 坏目录 flag 出警告不阻塞
  测试:
    过滤: test_add_dir_flag_bad_dir_warns_not_blocks
    层级: 单元
  假设 `--add-dir` 携不存在路径
  当 装配完成
  那么 出警告行且启动继续，槽不含坏路径

场景: 装配面守卫
  测试:
    过滤: test_flag_wired_at_assembly_faces
    层级: 单元
  假设 run/interactive/serve 三装配面
  当 逐面检查 flag 消费接线
  那么 三面同型接线（rpc 零接线），守卫钉住装配点

场景: 配置键装载
  测试:
    过滤: test_workspace_additional_directories_config_loads
    层级: 单元
  假设 trusted 层 shadow.toml 写 `[workspace] additional_directories = [...]`
  当 配置装载
  那么 键值进合并配置且不进安全键拒绝账

场景: project 层剥除（critical）
  标签: critical
  测试:
    过滤: test_workspace_additional_directories_stripped_from_project_layer
    层级: 单元
  假设 project 层 shadow.toml 写 `[workspace] additional_directories`
  当 6 层合并
  那么 该键被剥除进拒绝账（项目仓库不得自行扩权），序列化展示走 `redact_security` 单源

场景: cli contract 快照随迁
  测试:
    过滤: test_cli_contract_snapshot_places_session_flags
    层级: 单元
  假设 shadow-contract CLI 快照
  当 快照版本 bump 且冻结面比对
  那么 `--add-dir` 入冻结面（2026-10-09 起随 session 旗标挂在 run 放置而非 global 集）、
  版本一致、三处既有消费测试随迁通过
  <!-- 2026-10-09 修订注：原选择器 test_cli_contract_snapshot_covers_add_dir_flag
  随放置归真改名 test_cli_contract_snapshot_places_session_flags（钉 v10 快照+
  global 集清空+run 载六旗标+gc 只剩 --dry-run），场景体同步归真 -->

<!-- 来源: shadow-232-additional-working-dirs -->
### Rule: doc-truth-232 — 文档归真

场景: 文档归真（critical）
  标签: critical
  测试:
    过滤: test_docs_record_add_dir_semantics
    层级: 单元
  假设 docs/protocol/protocol.md、specs/shadow-013、specs/shadow-228
  当 文本守卫扫描归真标记
  那么 protocol.md 记 `workspace_dirs_changed`（v28）；013 含事件集 23 修订注；228 含
    发现/扫描根集扩附加根修订注

<!-- 来源: REQ-SHADOW-040-HOOKS -->
### Rule: vault-hook-reference — hooks env/header 的 vault 引用

场景: 命令钩子 env 引用派发前解析
  测试:
    过滤: test_hook_env_vault_reference_resolved
    层级: 单元
    包: shadow-hooks
  假设 命令钩子 env 值为 vault 引用且解析器含该条目
  当 派发钩子
  Then 子进程环境变量持解析值（输出：探针钩子回显注入变量名存在）

场景: HttpHook header 引用解析
  测试:
    过滤: test_http_hook_header_vault_reference_resolved
    层级: 单元
    包: shadow-hooks
  假设 HttpHook 某 header 值为 vault 引用且解析器含该条目
  当 构造出站请求
  Then header 持解析值且请求观测面仅见头名（输出：头值不出现在任何日志面）

场景: 未知名引用按 failure_policy 上浮
  测试:
    过滤: test_hook_unknown_vault_reference_follows_failure_policy
    层级: 单元
    包: shadow-hooks
  假设 钩子 env 引用未知名且 failure_policy 分别为 continue 与 block
  当 派发钩子
  Then continue 臂失败行进观测面、block 臂阻塞操作，两臂值零出现（输出：失败行含引用名）

场景: 非引用值逐字节不变
  测试:
    过滤: test_hook_non_reference_value_unchanged
    层级: 单元
    包: shadow-hooks
  假设 钩子 env 值为普通字符串
  当 派发钩子
  Then 注入值与配置逐字节相等（输出：回归面零扰动）

<!-- 来源: REQ-SHADOW-041-HOOKS（asyncrewake v2 通告面） -->
### Rule: rewake-notice — blocking 判定与通告队列

场景: 退出码 2 判 blocking（critical）
  标签: critical
  测试:
    过滤: test_rewake_notice_blocking_exit_two
    层级: 单元
  假设 一个 asyncrewake 钩子以退出码 2 结束
  当 后台任务完成收割
  Then 通告 blocking 为真且 outcome 含失败事实

场景: 公告 decision=blocked 判 blocking
  测试:
    过滤: test_rewake_notice_blocking_blocked_announcement
    层级: 单元
  假设 一个 asyncrewake 钩子以退出码 0 结束但 stdout 输出 `decision=blocked` 公告
  当 后台任务完成收割
  Then 通告 blocking 为真

场景: 正常完成仍通告但不判 blocking
  测试:
    过滤: test_rewake_notice_nonblocking_enqueued
    层级: 单元
  假设 一个 asyncrewake 钩子以退出码 0 且无 blocking 公告结束
  当 后台任务完成收割
  Then 通告入队且 blocking 为假

场景: 通告队列有界丢最旧且排水取走即清
  测试:
    过滤: test_rewake_notices_bounded_drop_oldest
    层级: 单元
  假设 连续完成超过帽值的 asyncrewake 钩子
  当 排水 API 取走
  Then 队列保序丢最旧且排水后队列为空

场景: output_tail 过 redaction 且受字节帽
  测试:
    过滤: test_rewake_notice_output_tail_capped_redacted
    层级: 单元
  假设 钩子 stdout 含敏感键与超过字节帽的输出
  当 后台任务完成收割
  Then 通告 output_tail 已脱敏且不超过字节帽

<!-- 来源: REQ-SHADOW-042-HOOKS -->
### Rule: session-identity-env — 会话身份 env 导出

场景: 会话 id 恒导出（critical）
  标签: critical
  测试:
    过滤: test_hook_env_session_id_exported
    层级: 单元
  假设 runner 会话上下文有 session id
  当 任一 hook 子进程 spawn
  那么 env 含 SHADOW_SESSION_ID 且值即会话 id

场景: effort 有值导出无值缺键
  测试:
    过滤: test_hook_env_effort_conditional
    层级: 单元
  假设 两个会话上下文分别有/无 effort
  当 各 spawn 一个 hook
  那么 有值面 env 含 SHADOW_EFFORT，无值面 env 无该键

场景: 子代理标记面
  测试:
    过滤: test_hook_env_subagent_marker
    层级: 单元
  假设 子代理面 spawn 的 hook 与主会话 spawn 的 hook 各一
  当 比对 env
  那么 前者 SHADOW_SUBAGENT=1，后者无该键

场景: 收割链文件 opt-in 导出
  测试:
    过滤: test_hook_env_file_exported_when_session_env_enabled
    层级: 单元
  假设 session_env 开启且 SessionStart 事件
  当 hook spawn
  那么 env 含 SHADOW_ENV_FILE 且指向会话 env 目录下事件命名文件

场景: 收割链默认关零导出
  测试:
    过滤: test_hook_env_file_absent_by_default
    层级: 单元
  假设 session_env 未配置（默认 false）
  当 hook spawn
  那么 env 无 SHADOW_ENV_FILE 键

场景: 既有载荷镜像零扰动
  测试:
    过滤: test_hook_env_payload_mirrors_untouched
    层级: 单元
  假设 CwdChanged 事件携带 old/new cwd
  当 hook spawn
  那么 SHADOW_EVENT/SHADOW_OLD_CWD/SHADOW_NEW_CWD 镜像值与既有契约逐字一致

<!-- 来源: REQ-SHADOW-043-HOOKS（Lua hook 第五命令变体与执行臂） -->
### Rule: lua-hook-variant — Lua 第五命令变体

场景: Lua 变体执行与决策解析同构（critical）
  标签: critical
  测试:
    过滤: test_lua_hook_command_runs_callable_with_decision_parity
    层级: 单元
  假设 一个 `Lua` 变体 hook 的 callable 产出退出码 2 与 block JSON
  当 runner 派发
  Then 决策为 Block 且理由与 `command` 形态同规则（输出：决策与理由）

场景: 执行记录 kind 标签为 lua
  测试:
    过滤: test_lua_hook_execution_kind_label
    层级: 单元
  假设 一个 `Lua` 变体 hook 执行完成
  当 读执行记录
  Then kind 标签为小写 `lua`（输出：kind 字符串）

场景: 非同步模式响亮失败
  测试:
    过滤: test_lua_hook_non_sync_mode_fails_loudly
    层级: 单元
  假设 一个 `Lua` 变体 hook 配置为后台模式
  当 runner 派发
  Then 产出失败记录且消息点名仅同步模式、callable 未被调用（输出：失败消息）

场景: callable 失败投影失败记录
  测试:
    过滤: test_lua_hook_callable_failure_record
    层级: 单元
  假设 callable 返回失败
  当 runner 派发
  Then 执行记录为失败且沿用失败策略语义（输出：记录状态）

<!-- 来源: B9-B10 结构优化（opt-hooks §2-5） -->
### Rule: payload-single-home — 事件负载单源，两条镜像通道同读

`HookContext` 的 8 个可空负载字段（`tool_name` / `tool_input` / `message` /
`command` / `old_cwd` / `new_cwd` / `added_dir` / `dirs`）收进一个
`EventPayload` 枚举；stdin JSON 与 `SHADOW_*` 环境变量两条镜像通道都经它的访问器
投影，异步信封整体持有 `HookContext` 而不再逐字段复制。**负载形状按生产真实格点
划分，不按事件名**：`pre_tool_use` 同时带 name/input/command（命令守卫读
`tool_input.command`、改写守卫读 `tool_name`），审批点的 `notification` 同一段
文本同时投影到 message 与 command 两面。

场景: tool 面三项同载不互斥（critical）
  标签: critical
  测试:
    过滤: test_structured_payload_tool_face_carries_all_three
    层级: 单元
  假设 `pre_tool_use` hook 的上下文负载为 name=`bash`、input 含 `rm -rf /`、command=`rm -rf /`
  当 派发该 hook
  那么 `SHADOW_TOOL_NAME` / `SHADOW_INPUT` / `SHADOW_COMMAND` 三键同时在场且取到各自实值
    （把三项表达成互斥变体会静默丢掉其中两项）

场景: 审批通知文本达两面
  测试:
    过滤: test_structured_payload_notification_reaches_both_faces
    层级: 单元
  假设 `notification` 面负载为单段审批文本
  当 派发该 hook
  那么 `SHADOW_PROMPT` 与 `SHADOW_COMMAND` 取到同一段文本
    （权限类 hook 与通知类 hook 读同一份操作文本）

场景: 负载单源且两投影同读
  测试:
    过滤: test_payload_has_one_home_and_both_projections_read_it
    层级: 守卫
  当 守卫扫描 `event.rs` 的 `HookContext` 定义与 `runner.rs` 的非测试源码
  那么 `HookContext` 不含任何平行负载字段；每个 `SHADOW_*` 导出点的取值都来自对应
    访问器；stdin 文档逐键经访问器投影；`AsyncTask` 持有 `context: HookContext` 且
    不重新展开任何负载字段

场景: async 信封整体携载负载
  测试:
    过滤: test_async_cwd_changed_carries_payload
    层级: 单元
  假设 cwd_changed hook 配 async 模式
  当 后台派发
  那么 stdin JSON 含 old_cwd/new_cwd 实值且 `SHADOW_OLD_CWD`/`SHADOW_NEW_CWD` 在位
    （异步信封持有整个 HookContext，后台不再重建）

场景: 身份面与 harvest 面零回归
  测试:
    过滤: test_hook_env_payload_mirrors_untouched
    层级: 单元
  假设 `cwd_changed` 上下文同时带 old/new 与 session_id
  当 派发该 hook
  那么 `SHADOW_EVENT|SHADOW_OLD_CWD|SHADOW_NEW_CWD` 逐字节等于 `cwd_changed|/from|/to`
    （`SHADOW_SESSION_ID` / `SHADOW_EFFORT` / `SHADOW_SUBAGENT` / `SHADOW_ENV_FILE`
    的存在即标记语义不变）
