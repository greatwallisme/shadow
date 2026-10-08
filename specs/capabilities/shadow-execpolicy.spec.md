spec: capability
name: "shadow-execpolicy"
tags: [capability]
---

## 意图

三层权限模型的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-007-permission-model -->
### Rule: permission-decision — 审批决策

场景: 危险操作默认 ask
  测试:
    过滤: test_dangerous_ops_default_ask
    层级: 单元
  假设 未显式配置的 `rm -rf /` 调用
  当 进入审批管线
  那么 决策为 `ask` 且事件流含 permission_request

场景: allow 规则放行
  测试:
    过滤: test_allow_rule_passes
    层级: 单元
  假设 `.rules` 显式 `allow` `git status`
  当 发起 `git status` 调用
  那么 决策为 `allow` 且工具直接执行

场景: deny 规则拦截
  测试:
    过滤: test_deny_rule_blocks
    层级: 单元
  假设 `.rules` 显式 `deny` `curl`
  当 发起 `curl` 调用
  那么 决策为 `deny` 且工具被拦截

<!-- 来源: shadow-007-permission-model -->
### Rule: heuristic-classification — 启发式分类

场景: 危险命令启发式拦截
  测试:
    过滤: test_dangerous_command_heuristic
    层级: 单元
  假设 未显式匹配的 `sudo dd of=/dev/sda` 命令
  当 启发式分类
  那么 归类为 `dangerous` 且默认转 `ask`

场景: 未知命令归类
  测试:
    过滤: test_unknown_command_classified
    层级: 单元
  假设 一个既非已知安全也非 banned 前缀的命令
  当 启发式分类
  那么 归类为 `unknown` 且进入审批而非直接放行

<!-- 来源: shadow-007-permission-model -->
### Rule: runtime-amendment — 运行时修订

场景: 批准后追加 allowlist
  测试:
    过滤: test_approval_appends_allow_prefix
    层级: 单元
  假设 用户批准了一次 `npm install` 调用
  当 修订会话内规则
  那么 后续同前缀调用不再反复询问

场景: 项目层无法覆盖安全键
  测试:
    过滤: test_project_cannot_override_security_keys
    层级: 单元
  假设 项目配置试图覆盖 provider API key
  当 合并权限与配置
  那么 覆盖被拒绝且决策仍受全局约束
