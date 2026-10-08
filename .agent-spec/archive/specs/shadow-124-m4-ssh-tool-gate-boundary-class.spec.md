spec: task
name: "shadow-124-m4-ssh-tool-gate-boundary-class"
inherits: project
tags: [m4, review-fix, class-level, core, security, done]
depends: [shadow-121-m4-ssh-production-wiring, shadow-032-linux-sandbox]
estimate: 1d
---

## 意图

处置 M4 六轮评审对 121 实现的四类 ssh 工具行为缺陷（工具面类级，非单点补丁）：

1. **read 动作绕过权限管线**——`SshTool::run` 仅对 `exec`/`write` 评估权限（tooling/mod.rs:847
   `if action == "exec" || action == "write"`），`read` 零评估即可拉取远端 `/etc/shadow`、远端
   `~/.ssh/id_rsa`；工具文档自称「ssh cannot bypass approval」与实现矛盾。
2. **sandbox 边界完全缺席**——`SshTool::run` 不读 `ctx.sandbox`：contract 032 sandbox-as-boundary
   下，`[ssh] host="127.0.0.1"` + key 认证时沙箱内 agent 可沙箱外任意执行，ssh 成为唯一未进边界的
   执行面。
3. **校验顺序倒置**——`ssh_session_for` 拨号先于参数/动作校验：`{"action":"read"}` 缺 `path` 或
   未知 `action` 先对远端做完整 TCP+SSH 握手，不可达主机时真实参数错误被连接失败掩盖（错误优先级
   错误），每次畸形调用浪费一次握手。
4. **会话零复用**——每次调用新建连接（握手吃 30s 工具超时预算），且 write 的权限评估文本是伪造
   命令 `ssh write {path} ({N} bytes)`（路径注入可篡改审批展示，长度占位无语义）。

**机制维度推演（强制前置③）**：工具面正确性 = 参数校验（拨号前完成、错误文本定位到缺失键）+
权限评估（全动作覆盖、评估文本与真实操作同构）+ 边界审查（沙箱激活即显式拒绝而非静默绕过）+
资源复用（会话随上下文生命周期缓存、失败不缓存）。四者缺一即半完成形态。

## 已定决策

- **前置校验管线（单点形态）**：`SshTool::run` 统一为「先参数校验 → 再权限评估 → 最后拨号执行」——
  `action` 白名单（exec/read/write 之外即错）与各动作必需参数（exec 需 `command`、read 需 `path`、
  write 需 `path`+`contents`）在拨号前全部验证；无效调用零网络 I/O。
- **权限评估全动作覆盖**：exec/read/write 三动作过同一 `PermissionGate`；评估文本与本地写工具同构
  （`gate_permission` 的 `"{tool} {target}"` 惯例）——exec 评估真实命令文本，read/write 评估
  `ssh read <path>` / `ssh write <path>`（**删除伪造的 `(N bytes)` 占位**）。
  （覆盖：`test_ssh_tool_read_permission_pipeline` / `test_ssh_tool_gate_family_table` /
  `test_ssh_tool_write_permission_text`）
- **sandbox 边界纪律**：`ctx.sandbox` 存在时 ssh 工具**拒绝执行**并返回明确错误（点名 sandbox 与
  ssh 互斥、给出指导）；远程执行无法进入本地沙箱边界，显式拒绝是 sandbox-as-boundary 的唯一
  一致形态——静默绕过与「沙箱内代理连接」均属半完成形态。
- **会话缓存（上下文级）**：`ToolContext` 增惰性会话槽（类型 `Arc<dyn RemoteExecSession>`，
  `OnceLock` 式或等价单初始化），首次成功拨号后缓存、后续调用复用；拨号失败不缓存（下次重试）；
  生命周期 = 上下文生命周期。测试缝计数拨号次数以断言复用。
  （覆盖：`test_ssh_tool_session_reused` / `test_ssh_tool_session_failure_not_cached`）
- **拨号失败与连接中断（R7 修订：落地强制）**：复用中的会话在 exec 返回连接错误时由调用方**丢弃缓存**
  （下次重拨），不允许把失效会话当成功路径复用——「拨号失败不缓存」已有实现，「连接中断丢弃缓存」必须
  同源落地（exec/read/write 任一返回会话错误即清空缓存槽，下一次调用重拨）。
  （覆盖：`test_ssh_tool_session_evicted_on_exec_error`）
- **注入点完整装配（R7 修订）**：`with_ssh` 注入点必须同时装配会话槽——注入点语义 = 完整可用的 ssh
  上下文（端点 + 缓存槽），不允许「端点可配但槽缺失 → SDK 注入点路径每次调用重拨」的分裂装配；
  CLI 的 `gated_context` 不得手工补槽掩盖缺口（补槽责任归属 `with_ssh` 单点）。
  （覆盖：`test_ssh_context_with_ssh_wires_slot`）
- **subagent 上下文复制 ssh（R7 修订）**：subagent 子上下文与 sandbox 同纪律——父上下文的 `ssh` 端点
  与会话槽必须复制进子上下文（子代理内 ssh 工具可达，与父会话复用同一缓存槽）；漏复制 = 子代理内
  ssh 恒报「no [ssh] section」的半完成形态。
  （覆盖：`test_subagent_context_carries_ssh`）
- **exec 评估文本带工具前缀（R7 修订）**：exec 的评估文本统一为 `ssh exec <command>`（与 read/write 的
  `ssh read <path>` / `ssh write <path>` 同构）——SSH 面在权限门上与本地 bash 可分（deny 规则
  `ssh exec` 对真实命令生效），不再允许裸命令文本（裸文本使 deny `ssh exec` 规则永不命中）。
  121 的 `test_ssh_tool_permission_pipeline` 场景同步修订 deny 规则形态（原「deny
  dangerous-remote-command」改为 `ssh exec` 前缀规则，语义不变）。
  （覆盖：`test_ssh_tool_exec_permission_text`）
- **评估文本单行化（R7 修订）**（`test_ssh_tool_path_singlelined_in_evaluation`）：read/write/exec
  评估文本中 path/command 的控制字符（换行、回车、TAB 等）替换为空格——评估文本必须单行，不允许
  换行 path 伪造多行审批展示。
- **清理（R7 修订）**：删除 `SshTool::run` 内同值重绑定死代码 let 语句（随前置校验管线重构一并落地）；
  测试侧提取共享 `ssh_endpoint` 字面量 helper（`ssh_context` 与 sandbox 拒绝测试不再重复四字段字面量）。
- **零回归纪律**：121 既有场景原样通过——`test_ssh_tool_registered_in_registry`、
  `test_ssh_tool_without_config_errors`、`test_ssh_tool_permission_pipeline`、
  `test_ssh_tool_output_sanitized`、`test_ssh_wiring_guard`（注册/配置错误/exec 管道/清洗/接线不变）。

## 边界

### 允许修改
- crates/shadow-core/src/tooling/mod.rs（SshTool 校验/权限/缓存/清理/评估文本形态）
- crates/shadow-core/src/tools/mod.rs（ToolContext 会话槽字段 + 构造 + with_ssh 完整装配）
- crates/shadow-core/src/subagent/mod.rs（子上下文复制 ssh 端点与会话槽 + 测试）
- crates/shadow-core/src/tooling/（测试：拨号计数缝、sandbox 拒绝、会话复用、失效清理）

### 禁止做
- 不允许 read（或任何动作）绕过权限评估——三动作全过同一 gate
- 不允许在参数校验完成前拨号（无效调用必须零网络 I/O）
- 不允许 sandbox 激活时静默执行 ssh（必须显式拒绝 + 指导）；「沙箱内代理连接」不算满足
- 不允许 write 权限评估文本含伪造内容（`(N bytes)` 占位删除；评估文本 = 动作 + 目标路径）
- 不允许 exec 评估文本缺失工具前缀（评估文本必须为 `ssh exec <command>` 形态）
- 不允许评估文本含换行/控制字符（path/command 必须单行化后进入评估文本）
- 不允许每次调用重新拨号（上下文内会话必须复用；测试断言拨号计数）
- 不允许复用中的会话 exec 报错后仍留在缓存（连接中断必须丢弃缓存、下次重拨）
- 不允许 with_ssh 注入点分裂装配（注入点必须同时装配端点与会话槽）
- 不允许 subagent 子上下文丢失 ssh 端点与会话槽（与 sandbox 复制同纪律）
- 不允许在 121 之外改变 `[ssh]` 段键集合或工具动作集合（动作仍为 exec/read/write）

## 完成条件

### Rule: validate-before-dial — 拨号前完成参数校验
场景: 未知动作零拨号（critical）
  测试:
    过滤: test_ssh_tool_unknown_action_no_dial
    层级: 单元
  假设 测试缝计数拨号次数
  当 调用 `SshTool::run` 传入未知动作 "foobar"
  那么 返回参数错误（点名未知动作，`test_ssh_tool_unknown_action_no_dial` 断言）
  并且 拨号计数为 0

场景: 缺参零拨号
  测试:
    过滤: test_ssh_tool_missing_arg_no_dial
    层级: 单元
  假设 测试缝计数拨号次数
  当 调用 ssh 工具传入动作 "read" 且无 path 字段
  那么 返回参数错误（点名缺失键 "path"，`test_ssh_tool_missing_arg_no_dial` 断言）
  并且 拨号计数为 0

### Rule: full-action-gate — 三动作全过同一权限管线
场景: read 被拒绝规则拦截
  测试:
    过滤: test_ssh_tool_read_permission_pipeline
    层级: 单元
  假设 权限门拒绝 "ssh read" 目标
  当 调用 ssh 工具传入动作 "read" 与受限路径
  那么 返回权限拒绝错误（`PermissionGate` 评估与 exec 同管道，`test_ssh_tool_read_permission_pipeline`
      断言）

场景: 三动作家族全表
  测试:
    过滤: test_ssh_tool_gate_family_table
    层级: 单元
  假设 权限门对 "ssh" 前缀命令全部拒绝
  当 依次调用 exec/read/write 三动作
  那么 三动作均返回权限拒绝错误（无一绕过，`test_ssh_tool_gate_family_table` 断言）

场景: write 评估文本同构
  测试:
    过滤: test_ssh_tool_write_permission_text
    层级: 单元
  假设 权限门捕获评估文本
  当 调用 ssh 工具传入动作 "write" 与路径 "/tmp/x"
  那么 评估文本等于 "ssh write /tmp/x"（无伪造占位，`test_ssh_tool_write_permission_text` 断言）

### Rule: sandbox-boundary-refusal — 沙箱激活即显式拒绝
场景: 沙箱激活时拒绝执行
  测试:
    过滤: test_ssh_tool_rejects_when_sandbox_active
    层级: 单元
  假设 上下文挂载沙箱门
  当 调用 ssh 工具任意动作
  那么 返回明确错误（点名 sandbox 与 ssh 互斥并给出指导）
  并且 拨号计数为 0

### Rule: session-reuse — 上下文内会话复用
场景: 同上下文多次调用复用会话
  测试:
    过滤: test_ssh_tool_session_reused
    层级: 单元
  假设 测试缝计数拨号次数
  当 同上下文内连续调用 exec/read/write
  那么 拨号计数为 1（`test_ssh_tool_session_reused` 断言会话槽缓存）

场景: 拨号失败不缓存
  测试:
    过滤: test_ssh_tool_session_failure_not_cached
    层级: 单元
  假设 测试缝首次拨号失败、后续成功
  当 第一次调用返回连接错误后再次调用
  那么 第二次调用重新拨号并成功（`test_ssh_tool_session_failure_not_cached` 断言）

场景: 连接中断丢弃缓存（critical）
  测试:
    过滤: test_ssh_tool_session_evicted_on_exec_error
    层级: 单元
  假设 测试缝首次拨号成功、exec 返回连接错误、后续拨号成功
  当 第一次 exec 返回连接错误后再次调用
  那么 第二次调用重新拨号并成功（`test_ssh_tool_session_evicted_on_exec_error` 断言缓存槽已清空）

场景: with_ssh 注入点完整装配
  测试:
    过滤: test_ssh_context_with_ssh_wires_slot
    层级: 单元
  当 经 `with_ssh` 注入端点
  那么 上下文同时携带端点与会话槽（`test_ssh_context_with_ssh_wires_slot` 断言槽存在）

场景: subagent 子上下文复制 ssh
  测试:
    过滤: test_subagent_context_carries_ssh
    层级: 单元
  假设 父上下文携带 ssh 端点与会话槽
  当 构造 subagent 子上下文
  那么 子上下文 ssh 端点与父相同（`test_subagent_context_carries_ssh` 断言复制纪律）

场景: 生产装配的子上下文携带全部继承面
  测试:
    过滤: test_wire_assembly_child_context_carries_inherited_faces
    层级: 单元
  假设 父上下文经生产装配点（interactive/run/rpc/serve/SDK 共用的
    `wire_runtime_capabilities_tuned`）完整装配 ssh/ssh_session/web_search/
    file_history/lsp_edit/approval
  当 经该装配构造 runtime 并取 `child_context_for`
  那么 子上下文逐面携带上述继承字段（[2026-09-25 评审修订 AG-1] 原装配把 base 裁成
    6 字段，继承断言只有直连 `SubagentRuntime::new` 的测试覆盖、生产路径全绿假象；
    base 改父上下文整体副本形态，本场景走生产装配钉住「字段映射」之外的「装配」层；
    156 web 继承 / 193 子代理编辑进检查点 / 169 共享审批门 同受益于此守卫）

### Rule: eval-text-shape — 评估文本形态与单行化
场景: exec 评估文本带工具前缀
  测试:
    过滤: test_ssh_tool_exec_permission_text
    层级: 单元
  假设 权限门捕获评估文本
  当 调用 ssh 工具传入动作 "exec" 与命令 "ls"
  那么 评估文本等于 "ssh exec ls"（`test_ssh_tool_exec_permission_text` 断言前缀形态）

场景: 换行 path 单行化
  测试:
    过滤: test_ssh_tool_path_singlelined_in_evaluation
    层级: 单元
  假设 权限门捕获评估文本
  当 调用 ssh 工具传入动作 "read" 与含换行的 path
  那么 评估文本为单行（控制字符替换为空格，`test_ssh_tool_path_singlelined_in_evaluation` 断言）

### Rule: zero-regression — 121 行为不变
场景: 121 既有场景原样通过
  测试:
    过滤: test_ssh_tool_permission_pipeline
    层级: 单元
  当 运行 121 的 `test_ssh_tool_registered_in_registry` / `test_ssh_tool_without_config_errors` /
      `test_ssh_tool_permission_pipeline` / `test_ssh_tool_output_sanitized` / `test_ssh_wiring_guard` 场景
  那么 全部原样通过（注册可达、无配置错误、exec 管道、清洗管道、接线守卫不变）

<!-- lint-ack: verification-metadata-suggestion — 拨号计数/评估文本捕获由测试缝计算验证 -->
<!-- lint-ack: bdd-rule-grouping — 场景按机制规则（校验/门禁/边界/复用/回归）分组 -->
