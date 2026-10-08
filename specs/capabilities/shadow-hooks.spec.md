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
