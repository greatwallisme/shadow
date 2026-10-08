spec: task
name: "shadow-007-permission-model"
inherits: project
tags: [m1, security, permission, done]
depends: [shadow-002-core-loop]
estimate: 5d
satisfies: [REQ-SHADOW-010]
---
## 意图

实现三层权限模型：显式规则层 + 启发式分类层 + 审批策略层，并支持运行时规则修订。
权限是安全底线：未授权危险操作必须被拦截，注入内容不能绕过权限。

## 已定决策

- 三层结构：① 显式规则层 `.rules`（命令前缀 allow/deny、网络端点规则）② 启发式分类层（危险命令检测：`safe` / `dangerous` / `unknown`）③ 审批策略层 `AskForApproval`（never / ask / granular）
- 审批结果三级：`allow` / `deny` / `ask`
- 危险操作（删除、写敏感路径、网络外发、执行未知命令）默认 `ask`
- 运行时规则修订：批准后可把命令前缀追加进会话内 `allowlist`
- 权限规则支持全局/项目配置 + 规则文件热加载
<!-- lint-ack: decision-coverage — 规则文件热加载语义由合约 019 配置热加载统一覆盖，本合约仅声明权限规则参与热加载 -->

## 边界

### 允许修改
- crates/shadow-execpolicy/**

### 禁止做
- 不绕过启发式分类直接放行未知命令
- 不把 `ask` 决策静默降级为 `allow`
- 不引入任何可被注入内容覆写的全局权限开关

## 完成条件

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
