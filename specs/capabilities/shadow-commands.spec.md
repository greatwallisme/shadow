spec: capability
name: "shadow-commands"
tags: [capability]
satisfies: [REQ-SHADOW-012-CMD, REQ-SHADOW-042-COMMANDS, REQ-SHADOW-043-COMMANDS]
---

## 意图

斜杠命令系统的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-014-slash-commands -->
### Rule: command-dispatch — 分发

场景: 内建命令执行（critical）
  标签: critical
  测试:
    过滤: test_builtin_command_dispatch
    层级: 单元
  假设 一个已注册内建表的 dispatcher
  当 执行 `/status`
  那么 输出就绪行并点出可用命令数（`test_builtin_command_dispatch` 断言计数真实形状）
    （[014 修订 2026-10-06 批4c1，第三方复审 commands CM-3] 原「交互会话→输出会话统计」
    归真为 dispatcher 命令面：commands crate 无会话状态，`/status` 的命令面输出=就绪行+
    命令计数；交互层会话统计由 status pane 呈现（合约 190），不经本 dispatcher）

场景: 自定义 markdown 命令
  测试:
    过滤: test_custom_markdown_command
    层级: 集成
  假设 用户配置了一个 markdown 命令
  当 执行该 `/command`
  那么 命令体以扩展（Expansion）形状返回并驱动回合，永不落内建 Output 面
    （[014 修订 2026-10-14 批6-#2，REQ-SHADOW-043-COMMANDS] 原「命令体被执行」
    归真为扩展语义：markdown 命令体渲染后作为用户消息驱动回合，与 skill 行扩展
    （142）同一语义；内建命令保持 Output 面不变）

场景: Lua 命令执行
  测试:
    过滤: test_lua_command_execution
    层级: 集成
  假设 一个以 Lua 实现的命令
  当 执行
  那么 Lua 脚本返回值以扩展（Expansion）形状返回，与脚本返回逐字一致
    （[014 修订 2026-10-14 批6-#2，REQ-SHADOW-043-COMMANDS] 原「输出与 Lua 脚本
    返回一致」归真为扩展语义：成功文本走 Expansion 驱动回合，非 Output 面）

<!-- 来源: shadow-014-slash-commands -->
### Rule: command-safety — 安全

场景: 未知命令拒绝
  测试:
    过滤: test_unknown_command_rejected
    层级: 单元
  假设 执行一个不存在的 `/command`
  当 分发
  那么 返回 `unknown_command` 错误且不执行任何动作

场景: 插件命名空间隔离
  测试:
    过滤: test_plugin_namespace_isolation
    层级: 单元
  假设 两个插件定义同名 `cmd`
  当 注册
  那么 命令名以 `plugin:<name>:<cmd>` 隔离且不冲突

场景: 制表符分隔命令名一致解析
  测试:
    过滤: test_parse_command_line_tab_separator_single_source
    层级: 守卫
  假设 输入行以制表符分隔命令名与参数
  当 dispatcher 与宿主拦截面各自解析
  那么 两侧命令名与 args 完全一致（单源 tokenizer，无漂移）

场景: Lua 命令不冻结执行器
  测试:
    过滤: test_dispatch_lua_runs_off_executor
    层级: 单元
  假设 一个长时间运行的 Lua 命令经 dispatch 执行
  当 该 async 分派被 await
  那么 VM 跑在阻塞线程池（spawn_blocking）且回归面 runtime 不被钉死

场景: 裸斜杠点名空命令名问题（2026-10-06 批4c1 commands CM-5 修订新增）
  测试:
    过滤: test_empty_command_name_names_the_problem
    层级: 单元
  假设 提交一个裸 `/`（解析产出空命令名）
  当 dispatch_line 处理
  那么 返回执行错误且文案点名「empty command name」，不再产出「unknown command `/`」
  的误导形状

场景: MCP prompt 命令在非交互臂呈错误形状（2026-10-06 批4c1 commands N-5 修订新增）
  测试:
    过滤: test_mcp_prompt_outside_interactive_is_an_error_not_output
    层级: 单元
  假设 `Command::McpPrompt` 节点被非交互分派（宿主未拦截的路径）
  当 dispatch 处理
  那么 结果为 Error(CommandError::Execution) 携「interactive-only」文案——非交互
  消费者按结果形状即可区分「已展开」与「未执行」（[014 修订 2026-10-06 批4c1] 原
  Output 成功外形退役；交互环仍在 dispatch 前拦截，生产行为不变）
<!-- lint-ack: verification-metadata-suggestion — 本场景为进程内 dispatch 的结果形状判别，无外部 I/O 参与，单元测试即完整验证 -->

<!-- 来源: shadow-221-experimental-command-wiring -->
### Rule: experimental-route — 路由与语法

场景: /experimental 语法解析
  测试:
    过滤: test_experimental_route_parses_forms
    层级: 单元
  假设 交互循环的 `route_submit`
  当 解析 `/experimental`、`/experimental <name>`、`/experimental <name> on|off`、
    非法值与 `/experimentalfoo`
  那么 三种合法形态分别产出 列表 / 翻转 / 设值 路由，非法值产出 usage 错误
    且含 `/experimental [<name> [on|off]]` 同串文法，连写名不误路由

场景: 非交互 dispatcher 回 usage 文案
  测试:
    过滤: test_experimental_builtin_usage
    层级: 单元
  假设 非交互 dispatcher 注册 `experimental`
  当 dispatch `/experimental`
  那么 返回 usage 提示而非执行开关

<!-- 来源: shadow-221-experimental-command-wiring -->
### Rule: experimental-host-arm — 处理臂与 Minimal 过滤

场景: 处理臂输出面
  测试:
    过滤: test_experimental_output_faces
    层级: 单元
  假设 `TuiLoop` 携带 `FlagState`（目录含 on 与 off 旗标与零消费者旗标）
  当 `render` 列表、`apply` 翻转与显式设值、`apply` 未知名
  那么 列表含目录、`not yet wired` 与 `next session` 接线标注及同串 usage 文法、
    翻转即时落旗标状态并报 `on` / `off`、装配期生效旗标注 `next session`、
    未知名报错

场景: Minimal 档任意形态过滤面
  测试:
    过滤: test_experimental_minimal_face_covers_every_form
    层级: 单元
  假设 `Minimal` 档 flags 缺席
  当 裸 `/experimental`、带旗标名、显式 `on` / `off` 与解析错误各形态提交
  那么 全部走 unknown-command 面，任何形态不泄漏 usage 文法

场景: Minimal 档过滤 experimental
  测试:
    过滤: test_minimal_command_surface_filtered
    层级: 单元
  假设 `Minimal` 档
  当 构建 dispatcher 与命令面
  那么 `experimental` 不注册，过滤面与其余过滤名一致，`Full` 档保留

<!-- 来源: shadow-221-experimental-command-wiring -->
### Rule: latch-guard — 门闩守卫

场景: flag 翻转不改请求字节（critical）
  标签: critical
  测试:
    过滤: test_flag_flip_preserves_request_bytes
    层级: 单元
  假设 `ScriptedProvider` 两回合会话
  当 回合间经命令面翻转一个旗标
  那么 第二回合请求字节与不翻转的对照逐字节相同
    （2026-10-05 批2修订：被测面必须经生产装配持 `FlagState`——旧测试四参构造
    `AgentLoop` 与旁路 `FlagState` 无关联，断言结构上无失败路径；修订后另附
    正对照：临时夹具把旗标值泄漏进请求前缀，证明该守卫能转红。第三方复审
    flags NF-1，用户定夺=a 真装配端到端）

<!-- 来源: shadow-221-experimental-command-wiring -->
### Rule: wired-ledger — 台账与消费者互钉

场景: 生产读点与台账双向集合相等
  测试:
    过滤: test_production_flag_readers_sit_on_wired_ledger
    层级: 单元
  假设 shadow-cli 生产源码的字面读点全集（`is_enabled` 家族，测试段剔除）
  当 与 `WIRED_FLAGS` 台账对比
  那么 双向集合相等：漏登记的读者与无读者的台账都变红

<!-- 来源: REQ-SHADOW-042-COMMANDS -->
### Rule: variable-rendering — 模板变量渲染

场景: 正文四变量替换（critical）
  标签: critical
  测试:
    过滤: test_command_body_renders_identity_variables
    层级: 单元
  假设 一份 command 正文含全部四个 SHADOW_ 变量且会话有 id 与 effort
  当 command 加载渲染
  那么 正文含项目 cwd、会话 id、effort 档值（skill 目录形式保留原文）

场景: effort 无值留原文
  测试:
    过滤: test_command_body_missing_effort_keeps_form
    层级: 单元
  假设 会话 effort 未设置
  当 command 正文含 `${SHADOW_EFFORT}`
  那么 该形参保留原文

场景: 正文未定义形参保留原文
  测试:
    过滤: test_command_body_undefined_form_kept_verbatim
    层级: 单元
  假设 command 正文含 `${NOT_A_SHADOW_VAR}`
  当 command 加载渲染
  那么 该形参逐字保留

<!-- 来源: REQ-SHADOW-043-COMMANDS（markdown 命令扫描单源与扩展结果形状） -->
### Rule: custom-command-loading — 生产加载与扩展形状

场景: 目录扫描产载荷
  测试:
    过滤: test_scan_markdown_commands_loads_dir
    层级: 单元
  假设 目录含两个合法 `.md` 命令文件
  当 扫描
  Then 产两条载荷且 stem、description、正文逐字段正确（输出：载荷表）

场景: 非法 stem 跳过并警告
  测试:
    过滤: test_scan_markdown_commands_skips_invalid_names
    层级: 单元
  假设 目录含 stem 带空白的 `.md` 文件与合法文件各一
  当 扫描
  Then 非法文件跳过、警告点名文件名、合法文件照常入载荷（输出：警告行文本）

场景: frontmatter 切分与 description
  测试:
    过滤: test_scan_markdown_command_frontmatter_description
    层级: 单元
  假设 命令文件带 frontmatter 且含 `description` 键
  当 扫描
  Then 载荷 description 取该键、正文为剥 frontmatter 后内容（输出：两字段值）

场景: markdown 命令分发产扩展形状
  测试:
    过滤: test_markdown_command_dispatch_expands_arguments
    层级: 单元
  假设 注册一个正文含 `${SHADOW_ARGUMENTS}` 的 markdown 命令
  当 带 args 分发
  Then 结果为扩展形状且参数已替换（输出：扩展文本）

场景: Lua 命令分发产扩展形状
  测试:
    过滤: test_lua_command_dispatch_expands_output
    层级: 单元
  假设 注册一个返回文本的 Lua 命令
  当 分发
  Then 结果为扩展形状且文本即脚本返回（输出：扩展文本）
