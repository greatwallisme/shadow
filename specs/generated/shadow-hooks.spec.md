spec: capability
name: "shadow-hooks"
tags: [capability]
satisfies: [REQ-SHADOW-020, REQ-SHADOW-029, REQ-SHADOW-035, REQ-SHADOW-040-HOOKS, REQ-SHADOW-041-HOOKS, REQ-SHADOW-042-HOOKS, REQ-SHADOW-043-HOOKS]
---
## 意图

生命周期钩子（合约 013/079/085/088/184/229/230/232）。按三层读它：

- `event.rs` — 23 个 `HookEvent`，三分区 21 可达 + 2 宿主外生产 + 0 不可达；决策矩阵单源
  `allowed_decisions`（`pre_tool_use` 可 block/rewrite；`stop`/`subagent_stop` 只可 block——
  它们是 continuation 面；`post_tool_use` 只可 feedback；其余零杠杆）；事件载荷单源
  `EventPayload`，stdin 文档与 `SHADOW_*` 环境镜像**都**从它取值（曾各自持一份平行字段，载荷加
  在一个通道就漏在另一个）。
- `registry.rs` — 匹配器、`once` 配额、mode / failure / on_timeout / continueOnBlock 策略、
  `allowed_env_vars` 白名单（秘密不泄漏给钩子命令）、managed 标记、两个运行期总闸。
- `runner.rs` / `http.rs` — 四种 `HookCommand`（command / prompt / http / agent）外加进程内 lua
  可调用体的执行与公告解析。HTTP 走 `shadow-protocol` 的单源客户端（081），2xx 的 body 与命令钩子
  的 stdout 是同一个解析器（状态行不前缀它）。

三条不能软化的语义。**公告必须占据 stdout 全部内容**（其他输出走 stderr）：严格解析意味着噪音
之后的招标失效，失效不上浮就是静默丢 veto，所以解析失败要产诊断；未知 decision 值与噪音是两类
诊断，不能混。**决策只能硬化不能软化**：`blocked` 即使进程随后死于信号也仍然 veto（安全杠杆），
`continue` 只能软化零退出、不能把信号死亡说成成功。**后台态不能承载 veto**：`async` /
`asyncrewake` 在可 veto 事件上必须响亮失败并点名事件与修法，而不是把「配成性能选项」当成
放弃否决权的授权。

资源面：超时按进程组杀（组 id 转换失败即放弃，绝不回落到 `-1` 哨兵——那会命中 PID 1）；
rewake 记录、rewake 通知、in-flight 注册表三者都有界、超界丢最旧；`reap_at_exit` 只允许在退出
路径调用。`vault://` 引用在 hook env 与 http header 值上派发前解析，解析失败只带引用名。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-hooks/**：src/{event,registry,runner,http,lib}.rs 与 tests/four_kinds.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁在 stdout 出现非公告内容后仍把公告当作有效决策（严格解析，噪音即失效并诊断）
- 禁在信号死亡（无退出码）时按成功分类；禁同步与后台两路各自实现一套分类
- 禁 `blocked` 公告被非零退出码或信号死亡抹成普通失败（安全杠杆只能硬化）
- 禁 `continue` 公告把信号死亡说成成功
- 禁 `rewrite` 无 `input` 时回落成原输入（会记录一次什么都没改的改写）
- 禁后台态钩子静默丢弃 veto 能力（必须 Failed 并点名事件与修法）
- 禁进程组 id 转换失败时回落到任何哨兵值（`-1` 会命中 PID 1，必须什么都不杀）
- 禁无界增长：rewake 记录、rewake 通知、in-flight 注册表都必须在超界时丢最旧
- 禁 hook 可见白名单之外的进程环境（密钥不泄漏给钩子命令）
- 禁 vault 解析失败时泄漏解析值（错误只带引用名）
- 禁把事件载荷散落成 `HookContext` 的平行字段（stdin 文档与 `SHADOW_*` 镜像必须读同一份载荷）

## 完成条件

### Rule: hook-vocabulary — 事件词汇与决策矩阵

场景: 事件词汇表为二十三个 等 4 项见证
  标签: critical
  测试:
    过滤: test_hook_event_vocabulary_is_twenty_three
    过滤: test_hook_event_vocabulary_is_twenty_three_230
    过滤: test_hook_event_vocabulary_is_twenty_three_232
    过滤: test_partition_is_twenty_one_reachable_two_external_zero_unreachable
    过滤: test_partition_is_twenty_one_reachable_two_external_zero_unreachable_230
    过滤: test_partition_is_twenty_one_reachable_two_external_zero_unreachable_232
    过滤: test_allowed_decisions_dir_added_has_no_levers
    过滤: test_allowed_decisions_cwd_changed_has_no_levers
    过滤: test_allowed_decisions_stop_and_subagent_stop_can_block
    过滤: test_allowed_decisions_post_tool_use_can_feedback
    过滤: test_payload_has_one_home_and_both_projections_read_it
    层级: 单元
  假设 事件词汇表为二十三个：出厂事件词汇；三分区 21+2+0：出厂词汇与两个分区函数；各面决策杠杆：目录新增、目录变更、两个 continuation 面、工具后置面与其余全部事件；事件载荷只有一个家：event.rs 与 runner.rs 源码
  当 事件词汇表为二十三个：取全部事件；三分区 21+2+0：对每个事件求分区归属；各面决策杠杆：查询各自杠杆；事件载荷只有一个家：检查 `HookContext` 结构体与两个投影面
  那么 以下各条同时成立：
    - 事件词汇表为二十三个：恰 23 个，且含批量工具、通知、任务创建、任务完成、文件变更、工作目录变更、目录新增七个扩容事件
    - 三分区 21+2+0：可达 21、宿主外生产恰为配置变更与会话结束、不可达为空，且每个事件恰属一个分区（互斥且穷尽）
    - 各面决策杠杆：前两者零杠杆；`stop`/`subagent_stop` 只有 block；`post_tool_use` 只有 feedback 且其余事件 都不带 feedback
    - 事件载荷只有一个家：`HookContext` 不含任何事件专属字段（工具名/输入/消息/命令/旧新目录/新增目录/目录列表）， 两个投影都经 `EventPayload` 访问器取值，且每个 `SHADOW_*` 导出名与访问器的固定映射被钉定

### Rule: hook-registry — 注册表与匹配

场景: 匹配器收窄即使调用方未给候选 等 6 项见证
  测试:
    过滤: test_hook_matcher_narrows_even_without_caller_candidate
    过滤: test_disable_all_hooks_gate
    过滤: test_managed_only_gate
    过滤: test_once_hook_removed
    过滤: test_allowed_env_vars_whitelist
    过滤: test_allowed_env_vars_whitelist_79
    过滤: test_hook_home_seeded_after_clear
    过滤: test_hook_home_seeded_after_clear_79
    过滤: test_hook_bare_name_resolves_via_seeded_path
    过滤: test_hook_bare_name_resolves_via_seeded_path_79
    过滤: test_hook_env_session_id_exported
    过滤: test_hook_env_effort_conditional
    过滤: test_hook_env_subagent_marker
    过滤: test_hook_env_payload_mirrors_untouched
    过滤: test_structured_payload_tool_face_carries_all_three
    过滤: test_structured_payload_notification_reaches_both_faces
    层级: 单元
  假设 匹配器收窄即使调用方未给候选：一个 `matching("read")` 的钩子与一个无作用域钩子；总闸与 managed-only：一个普通钩子与一个 managed 钩子；once 配额耗尽：一个 `once` 钩子；环境变量白名单：进程环境含白名单变量与一个 provider 密钥变量；操作环境种子：钩子环境被清空、白名单不含 HOME 与 PATH（宿主无 HOME 时该用例自行跳过）；身份与载荷镜像环境变量：上下文分别带会话 id、有/无 effort、子代理标记、目录变更载荷、工具载荷、通知载荷
  当 匹配器收窄即使调用方未给候选：分别以无候选与候选 `read` 取候选钩子；总闸与 managed-only：打开 `disable_all` 再关闭、以及打开 `allow_managed_only`；once 配额耗尽：同一事件触发两次；环境变量白名单：钩子读取两者；操作环境种子：钩子分别打印 HOME 与执行一个裸程序名；身份与载荷镜像环境变量：钩子打印对应变量
  那么 以下各条同时成立：
    - 匹配器收窄即使调用方未给候选：有作用域钩子在无候选时不运行（不静默扩大成通配），有候选时运行；无作用域钩子始终运行
    - 总闸与 managed-only：`disable_all` 下没有任何执行；managed-only 下只有 managed 钩子执行并以 `Ran{exit 0}` 记录
    - once 配额耗尽：第一次执行一次，第二次不再执行
    - 环境变量白名单：白名单变量可见，密钥变量读成 unset 且明文绝不出现在钩子输出里
    - 操作环境种子：子进程 HOME 等于宿主 HOME、裸程序名经种子的 PATH 解析成功
    - 身份与载荷镜像环境变量：会话 id 原样导出、effort 仅在存在时导出、子代理标记按存在与否导出、 目录变更镜像为 `event|old|new` 逐字节一致、工具面三个变量（名/输入/命令）同时在场、 通知文本同时进入 prompt 与 command 两个镜像

场景: 会话环境文件槽位 等 2 项见证
  测试:
    过滤: test_hook_env_file_exported_when_session_env_enabled
    过滤: test_hook_env_file_absent_by_default
    过滤: test_hook_context_on_stdin
    层级: 单元
  假设 会话环境文件槽位：上下文给了会话环境目录 / 没给；上下文经 stdin 传递：一个把 stdin 原样回显的钩子
  当 会话环境文件槽位：钩子打印环境文件变量（两个钩子各取一次）；上下文经 stdin 传递：派发
  那么 以下各条同时成立：
    - 会话环境文件槽位：给了目录时每个钩子拿到自己的槽位（按事件与序号命名），没给时变量为空
    - 上下文经 stdin 传递：stdout 是上下文 JSON，含事件名与 cwd

### Rule: hook-decision — 公告解析与决策

场景: 前置面拦截 等 6 项见证
  标签: critical
  测试:
    过滤: test_pre_tool_use_blocked
    过滤: test_pre_tool_use_blocked_79
    过滤: test_block_alias_accepted_as_blocked
    过滤: test_rewrite_announcement_with_input_rewrites
    过滤: test_rewrite_without_input_is_not_a_rewrite
    过滤: test_post_tool_use_block_reason_becomes_feedback_decision
    过滤: test_multiple_feedback_hooks_accumulate
    过滤: test_continue_on_block_keeps_feedback
    过滤: test_continue_on_block_soft_fail
    过滤: test_block_decision_sticky_across_hooks
    过滤: test_stop_blocked_announcement_yields_block_decision
    过滤: test_stop_blocked_announcement_yields_block_decision_229
    层级: 单元
  假设 前置面拦截：`pre_tool_use` 上一条输出 `blocked` 且匹配 `read` 的钩子；CC 拼写别名：`stop` 与 `post_tool_use` 上分别输出 `block`（CC 拼写）的钩子；rewrite 需要 input：前置面钩子分别输出带 `input` 与不带 `input` 的 rewrite 公告；后置面附件与 continueOnBlock 顺序：后置钩子输出带 reason 的 blocked 公告；两个后置钩子各给一条；一个配了 `continueOnBlock` 的后置钩子；以及前置面上配了 `continueOnBlock` 却试图否决的钩子；Block 粘滞：`stop` 上先一条 block 钩子、再一条只打印普通文本的钩子；stop 与 subagent_stop 可 block：`stop` 上输出 `blocked` 带 reason 的钩子
  当 前置面拦截：以 `read` 候选派发；CC 拼写别名：派发；rewrite 需要 input：派发；后置面附件与 continueOnBlock 顺序：逐一派发；Block 粘滞：派发；stop 与 subagent_stop 可 block：派发
  那么 以下各条同时成立：
    - 前置面拦截：决策为 Block，执行记录为 Blocked，恰一条执行
    - CC 拼写别名：`stop` 上判 Block 且记录 Blocked；`post_tool_use` 上判 Feedback 并带该 reason
    - rewrite 需要 input：带 input 时决策为 Rewrite（携带新输入）；不带时决策为 Continue 且状态为 Ran
    - 后置面附件与 continueOnBlock 顺序：单条 reason 判 Feedback；两条 reason 都出现在聚合决策里；附件不被 soft-fail 吞掉； 前置面的否决被 soft-fail 成 Continue 而状态仍记录 Blocked
    - Block 粘滞：决策仍为 Block（后一条不得软化既有 veto）
    - stop 与 subagent_stop 可 block：决策为 Block 且状态携带 reason；矩阵单源确认两个 continuation 面只有 block 无 rewrite， 而停止失败面无 block

场景: 零杠杆面记录 Ran 等 4 项见证
  测试:
    过滤: test_post_tool_use_without_feedback_lever_records_ran
    过滤: test_cwd_changed_block_announcement_records_ran
    过滤: test_config_change_exit_two_is_plain_failure
    过滤: test_stderr_does_not_corrupt_announcement
    过滤: test_blocked_announcement_survives_signal_death
    过滤: test_continue_announcement_never_whitewashes_signal_death
    过滤: test_signal_death_with_continue_announcement_is_failure
    层级: 单元
  假设 零杠杆面记录 Ran：在无杠杆事件上输出 `blocked` 的钩子；配置变更无 veto：`config_change` 上退出码 2 的钩子；stderr 不污染公告：钩子先往 stderr 打警告再往 stdout 打 `blocked`；公告与信号死亡：钩子先打印公告再自杀（`blocked` / `continue` 两种）
  当 零杠杆面记录 Ran：派发；配置变更无 veto：派发；stderr 不污染公告：派发；公告与信号死亡：派发
  那么 以下各条同时成立：
    - 零杠杆面记录 Ran：决策为 Continue、状态为普通 Ran
    - 配置变更无 veto：决策为 Continue，状态为普通失败（消息含退出状态），不存在否决杠杆
    - stderr 不污染公告：决策仍为 Block（stderr 与公告面互不干扰）
    - 公告与信号死亡：`blocked` 仍 veto 成 Block（安全杠杆只能硬化）；`continue` 不产生 veto 且被记为该事件上的 失败（告示只能软化零退出，不能软化被杀）

### Rule: hook-diagnosis — 噪音与未知决策诊断

场景: 噪音诊断判据 等 3 项见证
  测试:
    过滤: test_stdout_noise_diagnosis_predicate
    过滤: test_pre_tool_use_stdout_noise_stays_ran_and_diagnosed
    过滤: test_pre_tool_use_stdout_noise_on_failure_stays_plain_failure
    过滤: test_unknown_decision_value_diagnosed
    过滤: test_post_tool_use_unparseable_stdout_diagnosed
  假设 噪音诊断判据：决策面上出现纯噪音、噪音后埋公告、纯空白、可解析公告（含尾随换行）、以及非决策面的噪音；噪音使公告失效但钩子仍 Ran：前置面钩子先输出一行文字再输出 `blocked`（成功与失败两版）；未知决策值与后置面噪音：公告里的 decision 取词表外的值、CC 拼写、shadow 拼写、零杠杆面、以及完全非 JSON
  当 噪音诊断判据：求诊断判据；噪音使公告失效但钩子仍 Ran：派发；未知决策值与后置面噪音：求诊断判据
  那么 以下各条同时成立：
    - 噪音诊断判据：前两者需要诊断；空白与可解析公告不需要；非决策面不需要（其 stdout 另有消费者或无人消费）
    - 噪音使公告失效但钩子仍 Ran：两版决策都为 Continue；成功版状态 Ran、失败版状态为普通失败；两版都应触发诊断
    - 未知决策值与后置面噪音：只有词表外的值需要诊断；两种合法拼写与零杠杆面不需要；非 JSON 归噪音诊断而非未知决策诊断； 后置面的可解析/不可解析同理

### Rule: hook-failure — 失败策略、超时与进程组

场景: 失败策略两向 等 5 项见证
  测试:
    过滤: test_failed_abort_stops
    过滤: test_failed_continue_proceeds
    过滤: test_hook_timeout_policy
    过滤: test_signal_killed_hook_is_failure_not_success
    过滤: test_empty_command_array_errors_not_panics
    过滤: test_hook_timeout_kills_process_group
    过滤: test_kill_tree_conversion_is_fail_closed
    过滤: test_async_classification_single_source
  假设 失败策略两向：`user_prompt_submit` 上一个会失败的钩子，后跟一个正常钩子，分别配 abort 与 continue；超时策略两向：一个超时 50ms 的慢钩子，分别配 pass 与 block；信号死亡与被杀即失败：一个自杀的钩子（配 FailedAbort）与一个空 argv 钩子；进程组杀与 fail-closed 转换：一个在后台派生出永久循环孙进程的钩子（unix 平台门控）、以及 runner.rs 生产源码；异步分类单源：runner.rs 生产源码（以最后一个 `#[cfg(test)]` 为界）
  当 失败策略两向：派发；超时策略两向：派发；信号死亡与被杀即失败：派发；进程组杀与 fail-closed 转换：超时触发并扫描源码；异步分类单源：扫描分类实现
  那么 以下各条同时成立：
    - 失败策略两向：abort 时决策 Block 且只有一个执行；continue 时决策 Continue、两个执行且记录错误
    - 超时策略两向：pass 时决策 Continue、状态 TimedOut、记录「hook timed out」；block 时决策 Block、状态仍 TimedOut
    - 信号死亡与被杀即失败：自杀被判错误且 abort 生效成 Block；空 argv 记为失败执行，派发不 panic
    - 进程组杀与 fail-closed 转换：超时后后台孙进程在限期内消失（组杀生效）；源码的生产区域不含 `-1` 哨兵回落， 而是显式转换失败即放弃
    - 异步分类单源：不存在把缺失退出码当成功的 `Some(0) | None` 形态，共享分类函数存在，且同步 interpret 与 异步 AsyncTask::run 都消费它（无第三份实现）

### Rule: hook-async — 后台执行与重唤醒

场景: 异步不阻塞主流程 等 6 项见证
  标签: critical
  测试:
    过滤: test_async_hook_non_blocking
    过滤: test_async_hook_on_vetoable_event_fails_loudly
    过滤: test_async_hook_on_nonvetoable_event_stays_spawned_async
    过滤: test_in_flight_registry_stays_bounded
    过滤: test_asyncrewake_records_rewake_signal
    过滤: test_asyncrewake_records_rewake_signal_88
    过滤: test_asyncrewake_record_arrives_after_completion
    过滤: test_plain_async_no_rewake
    过滤: test_plain_async_no_rewake_85
    过滤: test_asyncrewake_dispatch_nonblocking
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    过滤: test_asyncrewake_failure_and_timeout_outcomes_88
    过滤: test_asyncrewake_failure_and_timeout_outcomes_88dup2
    过滤: test_asyncrewake_failure_and_timeout_outcomes_88dup3
    过滤: test_asyncrewake_failure_and_timeout_outcomes_88dup4
  假设 异步不阻塞主流程：一个睡 100ms 再落盘标记的异步钩子；后台态不得静默丢弃 veto：分别把 `pre_tool_use`/`stop` 与 `session_start` 上的钩子配成后台态；在飞注册表有界：连续八次派发一个快速异步钩子；以及一个失败派发；asyncrewake 记录：一个重唤醒态钩子与一个纯异步钩子；派发不阻塞且有界：一个睡 1 秒的重唤醒钩子；后台态结果四分族：后台钩子分别信号死亡、非零退出、干净退出、超时
  当 异步不阻塞主流程：派发；后台态不得静默丢弃 veto：派发；在飞注册表有界：派发后轮询在飞数量；asyncrewake 记录：派发并在完成后读快照；派发不阻塞且有界：派发；后台态结果四分族：等全部完成
  那么 以下各条同时成立：
    - 异步不阻塞主流程：派发在远小于睡眠时长内返回、状态 SpawnedAsync，随后标记文件出现（后台真的跑完）
    - 后台态不得静默丢弃 veto：可 veto 事件上的后台钩子产生 Failed 并点名事件与修法（决策不变成 Block）；不可 veto 事件上 保持 SpawnedAsync
    - 在飞注册表有界：成功的派发完成后离开注册表（数量回到 0），失败派发保留给退出收割
    - asyncrewake 记录：派发时状态 SpawnedAsync 且决策 Continue；完成后快照出现恰一条记录（outcome ok、事件与匹配器 正确）；纯异步永不产生记录
    - 派发不阻塞且有界：返回远早于该睡眠（小于 500ms）、状态立即 SpawnedAsync；且 dispatch_async 的文档注释 不得包含与代码矛盾的绝对非阻塞断言
    - 后台态结果四分族：结果分别落在四种 outcome 族（失败带信号死亡措辞、失败带退出状态措辞、精确 ok、超时）， 且都不升级成决策（后台不 veto）

场景: 记录与通知存储有界 等 4 项见证
  测试:
    过滤: test_rewake_store_caps_at_limit
    过滤: test_push_rewake_notice_drops_oldest_in_insertion_order
    过滤: test_rewake_notices_bounded_drop_oldest
    过滤: test_rewake_notice_blocking_exit_two
    过滤: test_rewake_notice_blocking_blocked_announcement
    过滤: test_rewake_notice_nonblocking_enqueued
    过滤: test_rewake_notice_output_tail_capped_redacted
    过滤: test_async_cwd_changed_carries_payload
    过滤: test_async_agent_hook_uses_runner
  假设 记录与通知存储有界：记录与通知两个共享存储；通知的阻断判定：重唤醒钩子分别退出 2、输出 blocked 公告、正常输出；输出尾巴截断与清洗：钩子输出含凭据的文本、以及超长多字节文本；后台载荷不丢：一个后台的目录变更钩子把 stdin 落盘；一个后台 agent 钩子
  当 记录与通知存储有界：分别推入超过帽值的记录与通知、并让 260 个重唤醒钩子并发完成；通知的阻断判定：各自完成后取走通知；输出尾巴截断与清洗：取通知尾巴；后台载荷不丢：派发
  那么 以下各条同时成立：
    - 记录与通知存储有界：记录数与通知数都恰为帽值、最早的一批被丢弃、最新的存活（260 完成时恰剩 256 条）
    - 通知的阻断判定：前两者通知标记为阻断（前者 outcome 为 failed: 前缀，后者 outcome 仍是 ok），第三者不阻断且 尾巴携带输出
    - 输出尾巴截断与清洗：凭据值被清洗而键名保留、尾巴不超过帽值、按字符边界切断（不劈开码点）、空输出无尾巴； 跨越截断边界的凭据必须先整段清洗再截断
    - 后台载荷不丢：落盘文档里 old/new 两个键都在（后台信封整体搬运上下文，不重建）；agent 钩子到达已安装的 runner 且参数为「名字:提示词」

### Rule: hook-http — HTTP 钩子

场景: 2xx 公告与决策 等 3 项见证
  测试:
    过滤: test_http_hook_decision_can_block
    过滤: test_http_hook_non_2xx_failed_with_status
    过滤: test_http_hook_kind_label
  假设 2xx 公告与决策：一个返回 200 且 body 为 `blocked` 公告的本地服务；非 2xx 报失败并带状态：本地服务返回 500；命令种类标签：四种命令形态各一
  当 2xx 公告与决策：派发前置钩子；非 2xx 报失败并带状态：派发；命令种类标签：取种类标签
  那么 以下各条同时成立：
    - 2xx 公告与决策：决策为 Block、状态 Blocked（HTTP body 与命令钩子的 stdout 走同一个解析器，状态行不前缀它）
    - 非 2xx 报失败并带状态：状态为 Failed 且消息含 500
    - 命令种类标签：分别为 http / command / prompt / agent

### Rule: hook-vault — 秘密引用解析

场景: hook env 引用解析 等 3 项见证
  测试:
    过滤: test_hook_env_vault_reference_resolved
    过滤: test_http_hook_header_vault_reference_resolved
    过滤: test_hook_unknown_vault_reference_follows_failure_policy
    过滤: test_hook_non_reference_value_unchanged
  假设 hook env 引用解析：钩子环境变量值是一个 vault 引用，注入了含该条目的解析器；http header 引用解析：一个 header 值为引用、另一个为普通值；引用失败走失败策略、非引用值不变：引用指向不存在的条目（分别配 continue 与 abort），以及无解析器时的普通值与引用值
  当 hook env 引用解析：派发；http header 引用解析：逐个解析；引用失败走失败策略、非引用值不变：派发或直接解析
  那么 以下各条同时成立：
    - hook env 引用解析：变量解析成真值（钩子内可见且非空），决策 Continue、状态 Ran 且退出 0
    - http header 引用解析：引用替换为解析值，普通值逐字节不变
    - 引用失败走失败策略、非引用值不变：continue 时记录 Failed 且消息只带引用名（绝无解析值）、决策 Continue；abort 时否决； 无解析器时普通值穿透、引用意图被判分类错误并点名引用

### Rule: hook-lua — 进程内 lua 钩子

场景: 决策与命令钩子一致 等 3 项见证
  标签: critical
  测试:
    过滤: test_lua_hook_command_runs_callable_with_decision_parity
    过滤: test_lua_hook_execution_kind_label
    过滤: test_lua_hook_callable_failure_record
    过滤: test_lua_hook_non_sync_mode_fails_loudly
  假设 决策与命令钩子一致：一个在进程内返回 `blocked` 与其 reason 的 lua 可调用体；种类标签与失败记录：一个正常返回的 lua 可调用体与一个抛错的；后台态不支持：把 lua 钩子配成后台态
  当 决策与命令钩子一致：派发前置事件；种类标签与失败记录：派发；后台态不支持：派发
  那么 以下各条同时成立：
    - 决策与命令钩子一致：决策为 Block、状态 Blocked 且 reason 原样携带（与命令钩子共用同一决策解析器）
    - 种类标签与失败记录：种类标签为 `lua`、正常者状态 Ran；抛错者状态 Failed 且消息携带脚本错误文本、决策仍 Continue
    - 后台态不支持：状态为 Failed 且消息含「sync mode only」，可调用体一次都没被调用

### Rule: hook-debug-row — 钩子执行的调试行

同步钩子的耗时与退出码此前只活在有界内存轨迹里（持久事件词表只记失败）。

场景: 每次同步执行一行 等 1 项见证
  标签: critical
  测试:
    过滤: test_hook_run_emits_one_debug_row
    层级: 单元
  假设 一个装了 `CollectingSink` 的 runner，注册一个同步 command 钩子
  当 派发
  那么 恰好一行、通道为 `hooks`，message 含事件名、`status=ran` 与耗时字段

### Rule: hook-execution — 四种形态与封顶输出

场景: 四种命令形态全部触发 等 2 项见证
  测试:
    过滤: test_four_command_kinds_trigger
    过滤: test_four_command_kinds_trigger_79
    过滤: test_hook_run_output_capped
  假设 四种命令形态全部触发：同一事件上分别注册 command / prompt / http / agent 四种钩子；超帽输出截断不影响退出码：一个输出远超 64 KiB 的钩子
  当 四种命令形态全部触发：派发；超帽输出截断不影响退出码：派发
  那么 以下各条同时成立：
    - 四种命令形态全部触发：四条执行全部 Ran，决策 Continue；http 的 stdout 恰为响应 body（不含状态行）
    - 超帽输出截断不影响退出码：输出被截断并带截断标记、真实退出码 0 保留（截断不等于失败）
