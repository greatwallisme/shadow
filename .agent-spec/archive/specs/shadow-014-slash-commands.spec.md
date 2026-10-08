spec: task
name: "shadow-014-slash-commands"
inherits: project
tags: [m2, commands, slash, done]
depends: [shadow-015-lua-runtime, shadow-017-skills]
estimate: 3d
satisfies: [REQ-SHADOW-012]
---
## 意图

实现 Slash commands：内建命令 + 用户自定义命令（markdown 或 Lua 实现），统一 `/command` 分发，
插件内命令以命名空间隔离。

## 已定决策

- 内建命令（如 `/status`、`/help`）+ 用户自定义命令
- 自定义命令以 markdown 文件或 Lua 脚本实现
- 调用语法：`/command [参数]`
- 插件内命令命名空间：`plugin:<name>:<cmd>`，防冲突
- 未知命令返回明确错误（`unknown_command`）

- tokenizer 与执行面两修（2026-10-05 批3c修订，第三方复审 commands N-1/N-2，用户定夺=N-2
  dispatcher 全量 async）：
  (1) N-1 `parse_command_line` 升级为唯一 tokenizer（首 token=命令名、余串=原文 args，
  空白分隔含制表符）——宿主拦截面全部改调单源（原三处 split_whitespace 手抄退役），
  制表符分隔的命令不再被 dispatcher 误报 unknown；
  (2) N-2 `dispatch_line`/`dispatch` 改 async——Lua 臂经 `spawn_blocking` 跑 VM
  （227 同形），命令分派不再冻结 async 执行器；调用面与契约测试全量随迁

## 边界

### 允许修改
- crates/shadow-commands/**
- crates/shadow-cli/src/**（宿主拦截面与 async 分派调用面随迁，2026-10-05 批3c修订 N-1/N-2）

### 禁止做
- 不引入与内建命令冲突的顶层命令名
- 不绕过权限模型执行命令体
- 不在命令分发层引入平台特定逻辑

## 完成条件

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
  那么 命令体被执行

场景: Lua 命令执行
  测试:
    过滤: test_lua_command_execution
    层级: 集成
  假设 一个以 Lua 实现的命令
  当 执行
  那么 输出与 Lua 脚本返回一致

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

## 排除范围

- Lua 运行时本身（合约 015）
- Skills 的 `/skill-name` 显式调用（合约 017）
