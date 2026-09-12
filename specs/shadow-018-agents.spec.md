spec: task
name: "shadow-018-agents"
inherits: project
tags: [m2, agents, roles]
depends: [shadow-017-skills, shadow-015-lua-runtime]
estimate: 4d
satisfies: [REQ-SHADOW-012, REQ-SHADOW-015]
---
## 意图

实现自定义 agent（子代理 / 角色）定义：`.shadow/agents/*.md` frontmatter + 优先级解析 + 按名 spawn。
文件优先于 toml 兜底，对齐 claude-code 事实（无 temperature 字段）。

## 已定决策

- 格式：`.shadow/agents/*.md`，frontmatter 含 `name`（必填）/ `description`（必填，兼作 whenToUse）/ `tools` / `disallowedTools` / `model`（允许 `inherit`）/ `memory` / `isolation` / `effort` / `permissionMode` / `maxTurns` / `skills` / `initialPrompt` / `mcpServers` / `hooks`
- 无 `temperature` 字段（模型不暴露该参数）
- 优先级：`built-in > plugin > project > user > flag > managed`（同名后者生效）
- [018 修订 2026-09-12] 层序定案=项目级优先于全局（Project(4) > User(3)，用户定夺；与 skills/lua/config 合并序同向）——起草时决策写 user > project 而场景文本写「project 层覆盖 user 层」自相矛盾，本轮按用户定夺收敛到场景一侧
- 兜底：`shadow.toml` 可定义轻量 agent；文件与 toml 冲突以文件为准
- spawn：`Task` 工具按名 spawn，过滤 `requiredMcpServers`

## 边界

### 允许修改
- crates/shadow-agents/**

### 禁止做
- 不引入 `temperature` 字段
- 不绕过优先级直接采用同名校验
- 不把 agent 定义逻辑写入 core 主循环

## 完成条件

### Rule: agent-definition — 定义

场景: 文件定义解析（critical）
  标签: critical
  测试:
    过滤: test_agent_file_parsed
    层级: 单元
  假设 `.shadow/agents/<name>.md` 含合法 frontmatter
  当 解析
  那么 生成 agent 定义且 `name` / `description` 必填通过

场景: 优先级覆盖
  测试:
    过滤: test_agent_priority_override
    层级: 单元
  假设 project 与 user 层各定义同名 agent
  当 解析
  那么 project 层覆盖 user 层（built-in > plugin > project > user > flag > managed）

场景: 无 temperature 字段
  测试:
    过滤: test_no_temperature_field
    层级: 单元
  假设 agent frontmatter 声明 `temperature`
  当 解析
  那么 该字段被忽略且不存在对应配置

场景: 缺失 name 被拒绝
  测试:
    过滤: test_missing_name_rejected
    层级: 单元
  假设 agent 文件缺 `name` 或 `description`
  当 解析
  那么 返回无效配置错误且不注册

### Rule: agent-spawn — 生成

场景: 按名 spawn
  测试:
    过滤: test_task_tool_spawns_agent
    层级: 集成
  假设 已注册的 agent 定义
  当 `Task` 工具按名 spawn
  那么 子代理以该定义启动且权限受限

场景: 冲突以文件为准
  测试:
    过滤: test_file_wins_over_toml
    层级: 单元
  假设 `shadow.toml` 与 `.md` 文件均定义同名 agent
  当 解析
  那么 生效定义来自文件

## 排除范围

- 嵌套子代理运行时（合约 026）
- skills 解析（合约 017）
