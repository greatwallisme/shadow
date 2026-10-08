spec: task
name: "shadow-121-m4-ssh-production-wiring"
inherits: project
tags: [m4, review-fix, wiring, class-level, cli, core, done]
depends: [shadow-120-m4-ssh-security-resource-class, shadow-032-linux-sandbox]
estimate: 1d
---

## 意图

处置 M4 四轮评审接线 finding：**shadow-ssh 零生产接线**——实证 grep 全部 crate 的 Cargo.toml 仅 shadow-ssh 自身
引用自己，core 工具层/CLI/sdk 均无 ssh 工具注册——合约 030 的零安装远程 exec/文件传输能力在交付物中**不可达**。
这是 M4 首轮「接线断层」主题的第三次复发（M4 R1 已处置 5/6 crate 零反向依赖，shadow-ssh 至今未闭合）；
同时使 120 的 host-key/缓冲缺陷因不可达被测试掩盖，一旦未来接线将直接生效。

事实链：`grep -rln "shadow-ssh" crates/*/Cargo.toml` 仅命中自身；`crates/shadow-core/src/tooling/` 无 ssh 条目；
CLI 装配点（builtin_registry / wire_runtime_capabilities）无 ssh 工具注册。

**接线维度推演（强制前置③）**：接线 = 能力出现在用户可调用的工具表中 + 凭据/目标配置可表达 + 全入口
（run/interactive/rpc）同装配点 + 权限管道（032）与清洗管道（033）不缺席——缺任何一项即半完成接线。

## 已定决策

- **core 工具层注册 ssh 工具**：`crates/shadow-core/src/tooling/` 新增 `ssh` 内置工具（动作：`exec <command>` /
  `read <path>` / `write <path> <contents>`），依赖 `shadow-ssh`（crate 反向依赖由此建立）；
  工具经 `SshSession` 执行，输出走既有 tool-result 预算与 `sanitize_external` 清洗管道（033）。
- **配置面**：`shadow.toml` 新增可选 `[ssh]` 段（`host` / `user` / `port` / `key_path` / `agent` 布尔）——
  仅可选新增键，向后兼容（034 配置冻结面不破坏）；无配置时工具返回明确错误（不静默不可达）。
- **权限管道**：ssh exec 与 bash 同权限管道（PermissionGate 评估命令文本，032 全入口同管道）——
  不允许 ssh 绕过审批。
- **全入口同装配点**：run/interactive/rpc 三模式的工具表经既有单装配点（builtin_registry 或 wire 层）
  注册 ssh 工具，不新增第四处装配。
- **接线守卫**：结构守卫断言 (a) `shadow-core/Cargo.toml` 依赖 `shadow-ssh`；(b) 工具注册点含 `ssh`
  条目且仅一处；(c) 三模式装配路径共享该注册点（既有 wire_runtime_capabilities 单点纪律扩展）。
- **零回归纪律**：032/033 既有场景原样通过——`test_bash_permission_pipeline`、
  `test_external_output_sanitized`（权限/清洗管道行为不变）。

## 边界

### 允许修改
- crates/shadow-core/src/tooling/（ssh 工具 + 测试）
- crates/shadow-core/Cargo.toml（依赖 shadow-ssh）
- crates/shadow-cli/src/（装配点注册 + 配置接线 + 测试）
- crates/shadow-config/src/（可选 [ssh] 段 + 测试）
- crates/shadow-ssh/src/（若需暴露工具所需访问器，仅当实现需要）

- [2026-10-05 批3c修订 SS-N4] ssh 工具装配点把 `ctx.timeout` 注入 `SshConnectOptions` 的 exec 期限
  字段（原内层恒 2min）——工具超时语义由工具上下文单源，120 修订注为资源类权威

### 禁止做
- 不允许 ssh 能力保持不可达（工具表可调用即完成条件）
- 不允许 ssh exec 绕过权限管道（032 全入口同管道）
- 不允许 ssh 输出绕过清洗管道（033 数据边界）
- 不允许在 run/interactive/rpc 之外新增第四处装配点（单点接线纪律）
- 不允许 ssh 凭据（key 路径之外的密钥材料/密码）入日志或会话（030 边界）

## 完成条件

场景: ssh 工具注册可达（critical）
  测试:
    过滤: test_ssh_tool_registered_in_registry
    层级: 单元
  假设 生产装配点构建工具表
  当 查询注册表
  那么 含名为 "ssh" 的工具条目
  并且 动作 exec/read/write 可调用

场景: 无配置时返回明确错误
  测试:
    过滤: test_ssh_tool_without_config_errors
    层级: 单元
  假设 shadow.toml 无 [ssh] 段
  当 调用 ssh 工具
  那么 返回明确错误（含配置指引），不静默不可达

场景: ssh exec 过权限管道
  测试:
    过滤: test_ssh_tool_permission_pipeline
    层级: 单元
  假设 权限门拒绝 "ssh exec" 前缀规则（R7 修订：124 将 exec 评估文本统一为 `ssh exec <command>`
      ——deny 规则形态随评估文本前缀调整，原「deny 裸命令」规则不再命中）
  当 调用 ssh exec
  那么 返回权限拒绝错误（与 bash 同管道）

场景: ssh 输出过清洗管道
  测试:
    过滤: test_ssh_tool_output_sanitized
    层级: 单元
  假设 远端输出含外部注入文本
  当 调用 ssh exec
  那么 注入文本被清洗/边界包裹（033 语义）

场景: 接线守卫（crate 依赖 + 单点注册）
  测试:
    过滤: test_ssh_wiring_guard
    层级: 守卫
  当 检查装配源码与 Cargo.toml
  那么 shadow-core 依赖 shadow-ssh
  并且 ssh 注册点经既有单装配点（`wire_runtime_capabilities`）唯一注册
  并且 run/interactive/rpc 三模式共享该注册点（既有场景 `test_bash_permission_pipeline`、
      `test_external_output_sanitized` 原样通过）

<!-- lint-ack: external-io-error-strength — ssh 工具路径经 ScriptedSshSession 夹具验证，无真实远端 I/O -->
<!-- lint-ack: verification-metadata-suggestion — 注册可达与守卫由注册表查询/源码断言计算验证 -->
<!-- lint-ack: bdd-rule-grouping — 场景按接线维度（可达/配置/管道/清洗/单点）平铺 -->
