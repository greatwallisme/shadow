spec: task
name: "shadow-013-hooks-system"
inherits: project
tags: [m2, hooks, events, done]
depends: [shadow-008-config-layer, shadow-002-core-loop]
estimate: 6d
satisfies: [REQ-SHADOW-020]
---
## 意图

实现 Hooks 系统：23 事件分类（v1 核心 16 类，经 229/230/232 三轮扩展至
21 可达 + 2 外环生产）+ 四类命令 + 决策语义与失败语义，支持热加载。
Hooks 是 shadow 对外部脚本 / 命令 / 服务开放的生命周期钩子。
（[013 修订 2026-10-06 批4c1，第三方复审 hooks NF-7] 意图行原「28 事件分类（v1 核心 16 类）」
计数归真：现役词汇表=23（`reachable_events` 21 + `externally_produced_events` 2，
partition 测试 `test_partition_is_twenty_one_reachable_two_external_zero_unreachable` 钉定），
历史三轮扩展链见下方事件分类 bullet 修订注）

## 已定决策
<!-- lint-ack: flag-combination-coverage — 事件分类 bullet 是词汇表枚举而非 CLI flag 面；task_created/task_completed 两名被启发式误判为 multi-ID 输出型 flag。013 无任何输出型 flag，组合场景无从谈起（2026-10-02 合约 229 扩词汇表时引入该误报） -->

- 事件分类（v1 核心；2026-10-01 修订：`config_change` 生产者由合约 228 建立——019 reload face 在 core 循环外经本 crate runner 派发，配置侧拒配同步退役，见 184 修订。2026-10-02 合约 229 修订：事件集 16→21——增 post_tool_batch、notification、task_created、task_completed、file_changed 五变体；session_end、user_prompt_expansion、pre_compact 接入真实触发面，「声明无面」退役。2026-10-02 合约 230 修订：事件集 21→22——增 `cwd_changed`（/cd 原语成功臂生产，old_cwd/new_cwd payload，决策零杠杆）。2026-10-03 合约 232 修订：事件集 22→23——增 `dir_added`（/add-dir 应用面生产，added_dir/dirs payload，决策零杠杆，直 fire 名册同 cwd_changed）：`session_start` / `session_end` / `user_prompt_submit` / `user_prompt_expansion` / `pre_tool_use` / `post_tool_use` / `post_tool_use_failure` / `permission_request` / `permission_denied` / `pre_compact` / `post_compact` / `subagent_start` / `subagent_stop` / `stop` / `stop_failure` / `config_change` / `post_tool_batch` / `notification` / `task_created` / `task_completed` / `file_changed` / `cwd_changed` / `dir_added`
- 四类命令：`command` / `prompt` / `http` / `agent`
- 决策语义：`pre_tool_use` 返回 `blocked` 阻断或 `continue` 放行（`rewrite` 须携带 `input`，缺 `input` 不算改写、按原输入继续）；`stop` 总是 continue（2026-10-02 合约 229 CC 对齐修订退役：`stop`/`subagent_stop` 可阻断回合完成并注入 continuation、带连续帽，`post_tool_use` 增 feedback 杠杆，见 079/229 修订）；`continueOnBlock` soft-fail
- 决策词表（2026-10-02 评审清偿修订）：CC 拼法 `block` 收编为 `blocked` 的同义别名——`{"decision":"block"}` 与 `{"decision":"blocked"}` 同判（veto 面=阻断、feedback 面=Feedback 附加）；`continue` 语义不变；不在词表的 decision 值按退出码分类且出「stdout 不是决策公告」族诊断行（见 184 修订）
- 执行模式（2026-10-02 评审清偿修订）：配置面 `[hooks.<event>]` 增可选 `mode` 键——`sync`
  （默认，派发流 await 运行）/ `async`（后台任务注册表 fire-and-forget）；`asyncRewake`
  保持 085 程序化面、刻意不进配置面；未知拼写分类报错并列出两拼写。
  [2026-10-05 批2修订] async 飞行注册表（`in_flight`）与 rewake 记录同纪律加容量上界
  （丢最旧），且任务完成后 entry 可摘除——长驻 serve 会话每次 async 派发一条 entry
  的无界增长面根除（第三方复审 NF-2）
- 公告前提：决策公告必须占据 stdout 全部内容（一个 JSON 对象），其余输出一律走 stderr；stdout 前置其他输出时决策被静默丢弃，`pre_tool_use` 的此类杂音 stdout 记警告诊断且与退出码无关（可解析的 `blocked` 本无视退出码否决——失败分类只报退出码，不报丢失的否决企图）。2026-09-23 审核修订：`config_change` exit 2 veto 退役——该事件 v1 无派发面，配置侧拒绝，见合约 184 F2
- 失败语义：`FailedContinue`（继续）/ `FailedAbort`（中止）
- 执行方式：同步 / `async` / `asyncRewake`；`once` 运行一次后移除；per-hook `timeout`
- 环境变量白名单 `allowedEnvVars`，不暴露 secrets
- 配置变更即时生效（热加载）
<!-- lint-ack: decision-coverage — 配置变更即时生效语义由合约 019 配置热加载覆盖，本合约仅声明 hooks 参与热加载 -->

## 边界

### 允许修改
- crates/shadow-hooks/**

### 禁止做
- 不暴露 secrets 给 hook 命令（该约束的边界：`env_clear` + 白名单管的是**继承环境**；钩子自身载荷——stdin JSON 与 `SHADOW_*` 环境变量——与被审计内容同源，含操作原文明文，权限钩子必须见到真实命令才能裁决，属既定语义边界而非泄漏）
- 不绕过 `disable_all_hooks` / `allow_managed_hooks_only` 管控
- 不把 hooks 逻辑写入 core 主循环

## 完成条件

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
