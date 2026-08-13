spec: task
name: "shadow-014-slash-commands"
inherits: project
tags: [m2, commands, slash]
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

## 边界

### 允许修改
- crates/shadow-commands/**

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
    层级: 集成
  假设 一个交互会话
  当 执行 `/status`
  那么 输出会话统计且退出码为 0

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

## 排除范围

- Lua 运行时本身（合约 015）
- Skills 的 `/skill-name` 显式调用（合约 017）
