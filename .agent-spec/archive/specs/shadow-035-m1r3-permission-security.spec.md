spec: task
name: "shadow-035-m1r3-permission-security"
inherits: project
tags: [m1, review-fix, security, done]
depends: [shadow-007-permission-model]
estimate: 1d
---
## 意图

处置 M1 第三轮评审发现的权限与安全缺陷：SAFE_PATTERNS 的 git 白名单前缀匹配过宽导致破坏性
git 子命令免审批放行（安全底线）；权限决策事件（permission_request / permission_denied）在生产
路径零构造方导致 007 合约场景空真通过；permissions.mode 配置项零消费；bash 工具硬编码 `sh -c`
在 Windows 必然失败。修复后危险操作必须被拦截且可观测。

## 已定决策

- git 白名单锚定：`git\s+(status|diff|log|show|branch|remote|stash|tag)` 之后必须跟结尾锚（`$` 或 `\b`），
  `branch -D` / `stash clear` / `tag -d` / `remote remove` 等带参数子命令不再命中 Safe
- 决策事件接线：bash 工具 Ask 决策时由 AgentLoop 或工具层构造 `EventKind::PermissionRequest`，
  deny 时构造 `EventKind::PermissionDenied`，事件进入 turn 事件流与会话 JSONL
- permissions.mode 消费：CLI 装配 `permission_model` 时读取 `Config::permission_mode()`；
  `never` 等价于 `--no-approve`（would-ask 拦截为 deny），`allow` 全放行，`ask` 为默认
- bash 工具平台适配：非 unix 平台不执行 `sh -c`，返回明确的不支持错误；unix 行为不变

## 边界

### 允许修改
- crates/shadow-execpolicy/src/model.rs
- crates/shadow-core/src/tooling/**
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-config/src/lib.rs

### 禁止做
- 不把 `ask` 决策静默降级为 `allow`
- 不引入任何可被注入内容覆写的全局权限开关
- 不修改 `permissions.automode` 的安全键剥离行为

## 完成条件

### Rule: git-pattern-anchoring — git 白名单锚定

场景: 破坏性 git 子命令被拦截（critical）
  标签: critical
  测试:
    过滤: test_git_destructive_subcommand_not_allowed
    层级: 单元
  假设 未显式配置任何规则
  当 依次发起 `git stash clear`、`git branch -D main`、`git tag -d v1`、`git remote remove origin`
  那么 四个命令的决策均为 `ask` 或 `deny`，绝不等于 `allow`

场景: 只读 git 子命令仍放行
  测试:
    过滤: test_git_readonly_subcommands_allowed
    层级: 单元
  假设 未显式配置任何规则
  当 发起 `git status`、`git log --oneline`、`git diff HEAD~1`、`git show HEAD`
  那么 四个命令的决策均为 `allow`

场景: 无参数 git 命令不被误伤
  测试:
    过滤: test_git_bare_command_not_misclassified
    层级: 单元
  当 发起 `git branch`、`git tag`
  那么 决策不为 `deny` 且分类不为 `dangerous`

### Rule: permission-events — 权限决策事件

场景: ask 决策产生 permission_request 事件（critical）
  标签: critical
  测试:
    过滤: test_ask_decision_emits_permission_request_event
    层级: 集成
  假设 会话事件流为空
  当 bash 工具对一条命令返回 `ask` 决策
  那么 事件流出现一条 `PermissionRequest` 事件且携带工具名与决策值

场景: deny 决策产生 permission_denied 事件
  测试:
    过滤: test_deny_decision_emits_permission_denied_event
    层级: 集成
  当 bash 工具对一条命令返回 `deny` 决策
  那么 事件流出现一条 `PermissionDenied` 事件

场景: 放行决策不产生权限事件
  测试:
    过滤: test_allowed_decision_emits_no_permission_event
    层级: 集成
  当 bash 工具对一条命令返回 `allow` 决策
  那么 事件流不出现任何权限决策事件

### Rule: permission-mode-consumed — permissions.mode 消费

场景: mode=never 自动拦截 would-ask（critical）
  标签: critical
  测试:
    过滤: test_permission_mode_never_blocks_would_ask
    层级: 集成
  假设 配置 `[permissions] mode = "never"`
  当 经 `permission_model` 装配后发起一条本应 `ask` 的命令
  那么 该命令被拦截为 `deny` 且产生 `PermissionDenied` 事件

场景: mode=allow 直接放行
  测试:
    过滤: test_permission_mode_allow_passes
    层级: 集成
  假设 配置 `[permissions] mode = "allow"`
  当 经 `permission_model` 装配后发起一条本应 `ask` 的命令
  那么 该命令被放行且工具执行

场景: 默认 mode 为 ask
  测试:
    过滤: test_permission_mode_default_ask
    层级: 集成
  假设 无任何 permissions 配置
  当 经 `permission_model` 装配后发起一条未分类命令
  那么 决策为 `ask` 且产生 `PermissionRequest` 事件

### Rule: bash-platform-portability — bash 工具平台适配

场景: 非 unix 平台明确报错
  测试:
    过滤: test_bash_tool_reports_unsupported_without_sh
    层级: 单元
  假设 运行平台非 unix（cfg 分支）
  当 调用 bash 工具
  那么 返回明确的不支持错误且不尝试执行 `sh`

## 排除范围

- `.rules` 规则文件热加载语义（由合约 019 覆盖）
- 网络外发命令分类（`curl`/`ssh` 等）的调整
