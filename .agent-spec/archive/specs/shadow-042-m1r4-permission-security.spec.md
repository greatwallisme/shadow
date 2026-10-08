spec: task
name: "shadow-042-m1r4-permission-security"
inherits: project
tags: [m1, review-fix, security, done]
depends: [shadow-007-permission-model, shadow-035-m1r3-permission-security]
estimate: 2d
---
## 意图

处置 M1 第四轮评审发现的权限与安全缺陷（VER-18/19/20/G8，全部 CONFIRMED）。核心问题：运行时唯一接线的自动放行开关
`permissions.mode="allow"` 不在安全键白名单内，不可信项目可自行配置为全自动放行（设计保护的 `permissions.automode`
是零消费死键）；SAFE_PATTERNS 只匹配首词前缀，命令中含 `;`/`|`/换行等 shell 控制符即可免审批执行破坏性操作
（`echo hi; rm -rf /`、`git status\nrm -rf /`）；`find` 无条件安全致 `find . -delete` 放行；git 只读白名单允许
`git diff --output=<path>` 写文件；`.rules` 规则层与 `approve()` 审批路径在生产零加载/零调用，三层权限模型实际只有两层；
`with_project_trust` 零生产调用者致信任门控失效。修复后不可信内容无法提升自身权限，危险命令必须被拦截且可观测。

## 已定决策

- `permissions.mode` 加入安全键剥离清单（与 `permissions.automode` 同级，shadow-config layers.rs 的
  `strip_security_keys` 对项目层剥离），不可信项目层设置 `mode="allow"` 被拒绝；`permissions.automode`
  死键删除或移除白名单
- SAFE_PATTERNS 从"首词前缀匹配"改为"整命令令牌序列匹配"：安全命令后紧跟 shell 控制符（`;` `|` `&` `\n` `$(` `` ` ``）
  即不命中 Safe；DANGEROUS_PATTERNS 增加对控制符后破坏性动词的检测
- `find` 移出无条件安全列表：仅允许只读参数（`-name` `-type` `-maxdepth` `-print` 等），`-delete`/`-exec`/`-ok` 一律非安全
- git 只读白名单禁止写参数：`git diff --output=` / `git log --output=` 不命中 Safe
- `.rules` 层接线：CLI 加载 `shadow.rules`（若有）传入 `permission_model`；`NetworkRule::matches_network` 提供生产调用者
- `approve()`/allowlist 生产接线或移除：保留则 AgentLoop 暴露写路径使 Ask 可升级；否则删除死代码
- `with_project_trust` 接线：CLI run/rpc 依据项目信任调用，`project_instructions()` 提供消费方

[2026-10-05 批3b修订]（第三方复审 execpolicy N3/N4）`network_endpoint` 端点
抽取补两形状：IPv6 字面量 host 取 `[...]` 括号内整体、端口取 `]:` 之后
（此前首个 `:` 切开加「host 带点」判据把 IPv6 端点整丢，IPv6 显式网络规则
不可用、allow 模式放行）；省端口 URL 按 scheme 补隐含端口（http→80 /
https→443，显式端口优先）——端口限定规则对 `https://evil.com` 这类省端口
常见写法不再永不匹配（deny 静默失效根除）。配 IPv6 与 scheme 隐含端口判别
测试。

## 边界

### 允许修改
- crates/shadow-execpolicy/src/model.rs
- crates/shadow-execpolicy/src/rules.rs
- crates/shadow-execpolicy/src/security.rs
- crates/shadow-config/src/layers.rs
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/serve.rs（2026-10-05 批2修订：N2 trust 门控四装配点收齐）
- crates/shadow-cli/src/interactive.rs（2026-10-05 批2修订：N2 trust 门控四装配点收齐）
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/tooling/mod.rs

### 禁止做
- 不把 `ask` 决策静默降级为 `allow`
- 不新增任何可被项目配置覆写的全局权限开关
- 不改变 6 层配置合并的优先级顺序

## 完成条件

### Rule: permissions-mode-security-key — 自动放行开关安全键化

场景: mode=allow 被不可信项目配置时拒绝（critical）
  标签: critical
  测试:
    过滤: test_untrusted_project_cannot_set_mode_allow
    层级: 集成
  假设 项目处于不可信状态且其 shadow.toml 含 `permissions.mode` 值为 `"allow"`
  当 加载项目配置
  那么 该键被安全键剥离拒绝，`permission_mode()` 返回默认 `ask`

场景: 可信全局层可设置 mode=allow
  测试:
    过滤: test_global_layer_can_set_mode_allow
    层级: 集成
  假设 全局配置层含 `[permissions] mode = "allow"`
  当 加载全局配置
  那么 `permission_mode()` 返回 `allow` 且映射为 `ApprovalPolicy::Never`

### Rule: safe-pattern-shell-control-bypass — 安全模式防 shell 控制符逃逸

场景: 安全前缀后接控制符被拦截（critical）
  标签: critical
  测试:
    过滤: test_safe_prefix_followed_by_control_operator_blocked
    层级: 单元
  假设 未显式配置任何规则
  当 依次发起 `echo hi; rm -rf /`、`git status; rm -rf .`、`git status\nrm -rf /`、`ls -la | sudo dd of=/dev/sda`、`cat /etc/passwd && sudo shutdown now`
  那么 五个命令的决策均为 `ask` 或 `deny`，绝不等于 `allow`

场景: 纯安全命令仍放行
  测试:
    过滤: test_pure_safe_commands_still_allowed
    层级: 单元
  当 发起 `ls -la`、`echo hi`、`git status`、`cat file.txt`
  那么 决策均为 `allow`

### Rule: find-safety — find 只读参数白名单

场景: find -delete 被拦截（critical）
  标签: critical
  测试:
    过滤: test_find_delete_not_allowed
    层级: 单元
  当 发起 `find . -delete`、`find / -name '*.log' -exec rm {} \;`
  那么 决策均为 `ask` 或 `deny`

场景: find 只读用法仍放行
  测试:
    过滤: test_find_readonly_usage_allowed
    层级: 单元
  当 发起 `find . -name '*.rs' -type f -print`
  那么 决策为 `allow`

### Rule: git-readonly-no-write — git 只读白名单禁止写参数

场景: git diff --output 被拦截（critical）
  标签: critical
  测试:
    过滤: test_git_diff_output_not_allowed
    层级: 单元
  当 发起 `git diff --output=~/.shadow/todo.json`、`git log -p --output=src/lib.rs`
  那么 决策均为 `ask` 或 `deny`

### Rule: rules-layer-wired — 显式规则层接线

场景: deny 规则被加载并生效（critical）
  标签: critical
  测试:
    过滤: test_rules_file_deny_enforced
    层级: 集成
  假设 存在含 `deny = ["rm"]` 的 shadow.rules 文件
  当 经 `permission_model` 装配后发起 `rm -rf /`
  那么 决策为 `deny`

场景: 显式 allow 覆盖启发式
  测试:
    过滤: test_rules_file_allow_overrides_heuristic
    层级: 集成
  假设 存在含 `allow = ["npm install lodash"]` 的 shadow.rules 文件
  当 经 `permission_model` 装配后发起 `npm install lodash`
  那么 决策为 `allow`
    （2026-10-05 批2修订：本场景限**受信**项目层——第三方复审 execpolicy N2
    定夺=未受信项目层 shadow.rules 只允许收紧规则（deny/network 生效），
    allow 类规则剥离并进 violation 账，与 EP-1 base_url 剥离同形状；
    敌意仓库自授 allow 的面封死，配 trust 语义判别测试）

场景: IPv6 端点命中网络 deny（critical）
  标签: critical
  测试:
    过滤: test_network_rule_matches_ipv6_endpoint
    层级: 单元
  假设 网络 deny 规则含 IPv6 host "::1"
  当 evaluate("curl 'http://[::1]:8080/health'")
  那么 决策为 Deny（IPv6 端点被抽取、规则被咨询）

场景: 省端口 URL 命中端口限定网络 deny（critical）
  标签: critical
  测试:
    过滤: test_network_rule_matches_default_port_url
    层级: 单元
  假设 网络 deny 规则含 host "evil.example.com" 且限定端口 443
  当 evaluate("curl https://evil.example.com/x")
  那么 决策为 Deny（scheme 隐含端口参与匹配）

[2026-10-05 批2修订]（第三方复审 execpolicy N1）`network_endpoint` 端点抽取
只认 URL/主机形状候选：含 `://` 的 token、`@` 后段、或最后一个非选项 token；
带点的选项值（`curl -o out.html http://evil.com` → `out.html`）不得抢占端点——
显式网络 deny/allow 被选项值绕过的面根除，配报告三条复现命令的判别测试。

### Rule: approval-path-functional — 审批路径可用

场景: Ask 决策可经 approve 升级（critical）
  标签: critical
  测试:
    过滤: test_ask_decision_upgradable_via_approve
    层级: 集成
  假设 会话内存在一条 Ask 决策
  当 调用 approve 升级该命令
  那么 后续同命令评估为 `allow` 且 allowlist 记录该命令

### Rule: trust-gating-active — 信任门控接线

场景: 不可信项目指令被剥离（critical）
  标签: critical
  测试:
    过滤: test_untrusted_project_instructions_stripped
    层级: 集成
  假设 项目含 `[project] instructions` 且处于不可信状态
  当 加载配置并查询 project_instructions
  那么 返回空列表且项目指令不进入对话

场景: 可信项目指令可见
  测试:
    过滤: test_trusted_project_instructions_visible
    层级: 集成
  假设 项目含 `[project] instructions` 且 `with_project_trust(true)` 已调用
  当 加载配置并查询 project_instructions
  那么 返回项目指令内容

## 排除范围

- 危险命令启发式对 `curl`/`ssh` 等网络外发命令的分类调整（由 035 边界覆盖）
- `.rules` 热加载与监听（合约 019 覆盖）