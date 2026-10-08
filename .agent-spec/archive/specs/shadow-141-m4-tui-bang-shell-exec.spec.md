spec: task
name: "shadow-141-m4-tui-bang-shell-exec"
inherits: project
tags: [m4, feature, tui, cli, protocol, core, done]
depends:
  - shadow-131-m4-tui-visual-overhaul
estimate: 1d
---

## 意图

交互 TUI 的提交路径只有 prompt 一种去向：用户想亲自跑一条系统命令必须切终端，
输出也无法带回对话供 agent 参考。本合约给交互提交加 `!` 前缀直执行：用户显式输入
即授权，命令在本机直接运行，输出以独立时间线块渲染并持久化到会话；默认注入下一轮
模型上下文（本轮不发起查询），`!!` 变体的输出仅供人看。语义基线经 pi 与 claude-code
双参考源码实证收敛（触发形态、零审批、user role 注入、执行完不查模型四点一致）；
四项分歧点由用户于 2026-08-22 定夺：完全绕过审批、不经沙箱、进上下文并带 `!!`
排除变体、与本批补全功能拆分为独立合约。

## 已定决策

- **触发**：提交行 trim 后以 `!` 开头即进入直执行路径，`!!` 开头为排除注入变体；
  命令体为剥去前缀后再 trim 的剩余文本；纯 `!`（空命令体）报错不 spawn；
  同一时刻仅允许一条直执行命令在跑，运行中再次提交报错提示先取消
- **权限语义**：用户显式即授权——直执行路径不经 `PermissionGate::evaluate` 的
  Ask/Deny 决策，allowlist/denylist 规则与审批弹窗均不约束（对齐 pi 零审批门与
  claude-code `checkPermissions` 从不调用的双实证）
- **沙箱**：不经 `SandboxGate` 直执行（claude-code 源码明示 user-initiated 命令
  在沙箱外运行；TUI 进程本身即用户进程）
- **执行器复用**：复用 bash 工具的 spawn 基础设施（`sh -c`、进程组、per-call
  timeout、输出 cap 常数单源，122/127 语义），cwd 取会话 cwd；不新建执行器
- **执行预算同源（2026-09-01 评审修复）**：`!` 命令的运行超时取装配期
  `ToolContext` 的已解析 `timeout`（`[tools] exec_timeout_secs` 或 120 秒
  默认），与模型 bash 调用同一预算——不读配置常量字面量，两面不漂移
<!-- lint-ack: decision-coverage — 由 test_run_bang_command_uses_context_timeout 场景覆盖 -->
- **事件词汇**：`EventKind` 新增
  `BashExec { command, output, exit_code, excluded, timed_out }`
  （serde internally-tagged，wire 形如 `{"type":"bash_exec",...}` snake_case，
  与既有变体一致；`exit_code: null` 且 `timed_out: false` 表示被取消，
  `timed_out: true` 表示执行超时被杀——两种非零终态必须可区分；加性演进，
  既有变体零改动）——shadow-protocol 单源；事件由交互循环在命令终态构造一次
  （seq/ts 与既有变体同构；turn_id 用独立 `exec-N` 编号族，镜像 075 的
  `compact-*` 先例：直执行不是模型轮，不占用也不虚构 turn 号，resume 的
  last-turn max 解析为 0）
- **活路径注入（2026-08-22 修订）**：直执行到达终态且 `excluded=false` 时，
  交互循环立即把重放文本（与 reconstruct 同一格式）经 `AgentLoop::inject`
  写入活会话消息存储——下一次真实 prompt 提交时模型自然可见，本轮仍不发起
  查询；resume 路径经 `reconstruct_messages` 还原出逐字节相同的 user 消息，
  活/续两态 wire 前缀一致（原条款只写了 reconstruct 侧，活路径缺失使主场景
  落空并造成两态分叉——评审修复）
- **会话版本 2→3**：`CURRENT_SESSION_VERSION` 3；`versioning.rs` 登记 Session v3
  （加性事件，无数据迁移）；`migrate_header` 增 2→3 恒等步（034/137 先例：
  旧二进制读新文件得干净 VersionTooNew）
- **不发起查询**：提交 `!` 行只执行、渲染、持久化，不调用 `run_turn`；模型在下一次
  真实 prompt 的轮次才看到注入文本（对齐双参考 shouldQuery=false 语义）
- **上下文注入**：`reconstruct_messages` 新增 `BashExec` 臂——`excluded=false` 的
  事件按到达顺序转为 user role 文本：首行 ``Ran `{command}` ``、围栏代码块包输出、
  末行终态附注（`exit N` / `(timed out)` / `(cancelled)`；输出含 ``` 时围栏升级为
  四反引号防结构劫持）；`excluded=true` 跳过
- **TUI 渲染**：`TimelineBlock` 新增 `BashExec` 独立块（首行 `$ {command}`、输出
  正文、末行状态 `exit N` / `cancelled` / `timeout` / 截断标注；`excluded` 块以
  dim 样式区分，对齐 pi 的 bashMode/dim 双主题色）；缓存行文本纪律与 071/140
  同构；resume 回放重建；流式中先 `flush_text()` 再入块（050 排序纪律）
- **取消与超时**：运行中 Esc 或 Ctrl-C 杀命令进程组（复用 126 进程树 kill；
  Ctrl-C 与模型轮的 Interrupt 语义同族），终态事件 `exit_code=null` 且
  `timed_out=false`，渲染 `cancelled`；执行超时被杀则 `exit_code=null` 且
  `timed_out=true`，渲染 `timeout`——两种终态不得混淆（评审修复：原实现把
  超时谎报为取消）
- **存活不变量**：`excluded=true` 的输出永不进入 `reconstruct_messages` 产物；
  **审计投影（2026-08-22 修订）**：`is_audit_event` 增 `BashExec`——唯一不经
  PermissionGate 与 SandboxGate 的执行面必须进审计（命令经脱敏入 summary、
  终态入记录；输出不进审计摘要），取代原「audit 保持既有忽略」条款（137 先例
  不适用于无门控执行面）；webui / server 对 `bash_exec` 透传行为不动
- **文档同步**：`event.rs` 该变体 doc 注释与 `docs/protocol/protocol.md` 事件表同步
<!-- lint-ack: decision-coverage — 文档表述同步为注释级变更无行为可测；wire 形状由回放重建场景侧面钉死；审计条款由 audit-projection Rule 覆盖 -->

## 边界

### Allowed Changes
<!-- 逐条说明：protocol=事件变体+版本+TRUNCATION_MARKER 单源+审计位；contract=v3 登记与迁移；
core=spawn 面暴露/reconstruct 臂/超时常量单源；cli=直执行路径+重建臂+活路径注入；tui=BashExec 块；
audit=BashExec 投影臂；hooks 与 lua 的 marker 声明随 protocol 单源迁移（家族守卫钉三处同文，无新依赖） -->
- crates/shadow-protocol/src/**
- crates/shadow-contract/src/**
- crates/shadow-contract/tests/**
- crates/shadow-core/src/**
- crates/shadow-cli/src/**
- crates/shadow-tui/src/**
- crates/shadow-audit/src/**
- crates/shadow-hooks/src/**
- crates/shadow-lua/stdlib/**
- docs/protocol/protocol.md
- specs/shadow-141-*.spec.md

### Forbidden
- 直执行路径不允许经过审批决策：`PermissionGate::evaluate` 结果不得改变 `!` 命令的
  执行与否（本合约核心语义，用户显式即授权）
- 直执行路径不允许经过 `SandboxGate`
- 不允许改既有事件变体的字段或 wire 形状（BashExec 自身字段随本合约定形）
- 不允许在 `!` 提交路径调用 `run_turn` 发起模型轮
- 不允许把 `excluded=true` 的输出并入任何 reconstruct 产物
- 不允许把 BashExec 的 output 并入审计 summary（审计只记命令与终态）；webui /
  server 透传行为不动
- 不允许动 130 键面冻结的既有键位语义（Esc 仅在直执行运行中生效）
- 不允许添加新 cargo 依赖或外部进程依赖
- 不允许 unwrap()/todo!()

## 完成条件
<!-- lint-ack: error-path — 渲染投影层无失败路径（合约 010 纪律）；失败面由空命令拒绝、并发拒绝、exit code 保全场景覆盖 -->

### Rule: bang-execution — 直执行主路径
场景: 提交感叹号行执行并产出事件（critical）
  标签: critical
  测试:
    过滤: test_bang_submit_executes_and_emits_bash_exec
    层级: 单元
  假设 交互循环就绪且 provider 为记录调用次数的桩
  当 提交行 "!echo hello"
  那么 产生一条 BashExec 事件且 command 为 "echo hello"、output 含 "hello"、exit_code 为 0、timed_out 为 false
  并且 turn_id 以 "exec-" 编号前缀开头
  并且 provider 调用次数为零（本轮不发起查询）

场景: 双感叹号变体打上排除标记
  测试:
    过滤: test_bang_bang_marks_excluded
    层级: 单元
  当 提交行 "!!echo quiet"
  那么 BashExec 事件 excluded 为 true 且 command 为 "echo quiet"

场景: 普通行与含感叹号尾随的行不走直执行
  测试:
    过滤: test_non_bang_lines_unaffected
    层级: 单元
  当 分别提交 "hello world" 与 "what a day!"
  那么 两者均作为普通 prompt 进入既有路径且无 BashExec 事件

场景: 非零退出码保全
  测试:
    过滤: test_bash_exec_exit_code_preserved
    层级: 单元
  当 提交行 "!sh -c \"exit 3\""
  那么 BashExec 事件 exit_code 为 3

场景: Esc 或 Ctrl-C 取消杀进程组
  测试:
    过滤: test_esc_kills_running_bang_process
    层级: 单元
  假设 一条 "!sleep 30" 正在运行
  当 按 Esc（Ctrl-C 走同一取消通道）
  那么 命令进程组终止且终态事件 exit_code 为 null、timed_out 为 false

场景: 执行超时被杀标注 timeout
  测试:
    过滤: test_bang_timeout_reports_timed_out
    层级: 集成
  假设 命令运行超过其执行超时预算
  当 执行器到点杀进程组并收集部分输出
  那么 终态事件 exit_code 为 null 且 timed_out 为 true，渲染状态行为 "timeout" 而非 "cancelled"

场景: 直执行预算取装配上下文超时
  测试:
    过滤: test_bang_command_rides_context_timeout
    层级: 单元
  假设 装配的 ToolContext 携带 exec_timeout_secs 解析出的 300 秒预算
  当 提交 "!sleep 400" 直执行
  那么 直执行超时以 300 秒上下文预算计（非 120 秒默认字面量），两面同源

场景: 超限输出按共享 cap 截断并标注
  测试:
    过滤: test_bang_output_truncation_marks_and_bounds
    层级: 单元
  假设 命令输出超过 bash 工具输出 cap 常数
  当 命令终态落事件
  那么 output 按共享 cap 截断（头部保留）且带共享截断标记、总量有界
  并且 渲染末行出现截断标注

场景: 空命令体拒绝
  测试:
    过滤: test_bare_bang_rejected_without_spawn
    层级: 单元
  当 提交行 "!"
  那么 不产生进程且界面出现错误提示

场景: 并发第二条直执行拒绝
  测试:
    过滤: test_second_concurrent_bang_rejected
    层级: 单元
  假设 一条直执行命令正在运行
  当 再次提交 "!echo x"
  那么 得到需先取消的错误提示且第二条未执行

### Rule: context-injection — 下一轮上下文注入
场景: 活会话终态即注入重放文本
  测试:
    过滤: test_bang_replay_enters_live_context
    层级: 单元
  假设 交互循环持有活 AgentLoop 且直执行以 excluded=false 到达终态
  当 终态落定后读取 agent 消息存储
  那么 存储尾部含与 reconstruct 同格式的 Ran 重放 user 消息（下一轮 prompt 提交时模型可见）

场景: 重建转为 user 文本
  测试:
    过滤: test_reconstruct_maps_bash_exec_to_user_text
    层级: 单元
  假设 事件序列含 UserPrompt 与一条 excluded=false 的 BashExec
  当 reconstruct_messages 重建
  那么 产物含一条 user 消息：首行为反引号包裹的 Ran 命令行且含围栏输出与 exit 附注

场景: 排除变体不入重建产物
  测试:
    过滤: test_reconstruct_skips_excluded_bash_exec
    层级: 单元
  假设 事件序列仅含一条 excluded=true 的 BashExec
  当 reconstruct_messages 重建
  那么 产物不含该命令的任何文本（存活不变量）

### Rule: audit-projection — 无门控执行面入审计
场景: 直执行投影为审计记录
  测试:
    过滤: test_audit_projects_bash_exec
    层级: 集成
  假设 一条 BashExec 事件（command 含待脱敏内容）
  当 audit 投影该事件
  那么 记录 kind 为 "bash_exec" 且 summary 含脱敏后的命令与终态、不含 output 正文

### Rule: session-version-3 — 会话版本化
场景: v3 登记且 v2 会话照常加载
  测试:
    过滤: test_session_version_three_registered_and_v2_loads
    层级: 集成
  假设 CURRENT_SESSION_VERSION 为 3 且 versioning 登记 Session v3
  当 加载 v2 header 的会话文件
  那么 迁移归一为 v3 且既有事件保全

### Rule: tui-bang-render — 时间线块渲染
场景: 独立块渲染（critical）
  标签: critical
  测试:
    过滤: test_tui_renders_bash_exec_block
    层级: 单元
  假设 渲染模型 apply 一条 exit_code 为 0 的 BashExec
  当 渲染一帧
  那么 时间线新增 BashExec 块：首行为美元符号加命令、正文含输出、末行含 "exit 0"

场景: wire 回放重建渲染逐字节一致
  测试:
    过滤: test_tui_bash_exec_wire_roundtrip_byte_equal
    层级: 单元
  假设 从 bash_exec 事件 JSON 反序列化出 Event 并 apply
  当 渲染一帧
  那么 与直接构造同一事件的渲染结果逐字节一致

场景: 排除变体以 dim 样式区分
  测试:
    过滤: test_tui_excluded_bash_exec_dim_styled
    层级: 单元
  假设 apply 一条 excluded=true 的 BashExec
  当 渲染一帧
  那么 该块前景使用 palette.dim 且与 excluded=false 块样式可区分

## 排除范围

- @ 文件提及与 / 命令、skill 菜单补全（合约 142）
- 后台运行（trailing & 语义、超时自动后台、手动后台键）
- 多命令并发队列（同一时刻仅一条）
- shell 补全 ghost text 与输入历史持久化
- run / rpc / serve 面的 `!` 支持（仅交互 TUI）
