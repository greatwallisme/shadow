spec: task
name: "shadow-026-subagents"
inherits: project
tags: [m3, subagent, task]
depends: [shadow-018-agents, shadow-006-tool-system]
estimate: 5d
satisfies: [REQ-SHADOW-015]
---
## 意图

实现子代理：`Task` 工具按名 spawn，独立上下文、受限权限、可指定 agent 定义；
结果以 tool 角色 tool_result 注入主线并受双预算帽。并行扇出不进 v1。
（[2026-09-25 评审修订] 原「嵌套子代理」措辞归真：深度上限默认 1、孙代理默认不可达，
机制与 `[agents] max_depth` 键保留可复活——见 187 depth-guard；原「user 角色消息注入
cap 1000 tokens」归真为 tool 角色 tool_result + 报告 8000/载荷 1000 双预算，见已定决策。）

## 已定决策

- `Task` 工具按名 spawn 子代理，过滤 `mcpServers`
- 子代理独立上下文、受限权限、可指定 agent 定义
- 结果注入主线：`Task` 工具经 `ToolOutput::ok(result)` 返回，由回合编排塑成 **tool 角色
  tool_result**（带 call_id，wire 合法性要求与 assistant_tool_calls 配对）；预算为
  **报告 8000 / 载荷 1000 双预算**（097/105/113/208/215 同源修订）。
  （[2026-09-25 评审修订 AG-6] 原措辞「以 user 角色消息注入主线并 cap 1000 tokens
  （含 100 预留）」与实现分叉：唯一 user 载体 `result_message` 是仅测试调用的死公共 API，
  随本修订退役删除；tool 角色与 CC/codex 现行形态一致）
- 生命周期事件：`subagent_start` / `subagent_stop`
- 并行扇出不进 v1（`fanout` 排除）

## 边界

### 允许修改
- crates/shadow-core/src/subagent/**

### 禁止做
- 不把子代理结果无上限注入主线
- 不实现 v1 并行子代理扇出
- 不绕过子代理权限边界执行危险操作

## 完成条件

### Rule: spawn — 生成

场景: Task 按名 spawn（critical）
  标签: critical
  测试:
    过滤: test_task_spawns_by_name
    层级: 集成
  假设 已注册的 agent 定义
  当 `Task` 工具按名 spawn
  那么 子代理以该定义启动且事件流含 `subagent_start`

场景: 结果 cap 双预算
  测试:
    过滤: test_result_capped_1000
    层级: 单元
  假设 子代理返回超长结果
  当 结果注入主线
  那么 以 tool 角色 tool_result 呈现且载荷 token 数不超过 `1000`（报告另受 8000 帽，
    [2026-09-25 评审修订] 原「user 角色消息」断言随 AG-6 归真）

### Rule: subagent-lifecycle — 生命周期

场景: subagent_stop 事件
  测试:
    过滤: test_subagent_stop_event
    层级: 单元
  假设 子代理完成
  当 回主线
  那么 事件流含 `subagent_stop` 且结果注入

场景: 子代理错误处理
  测试:
    过滤: test_subagent_error_handled
    层级: 单元
  假设 子代理执行失败
  当 回主线
  那么 错误进入事件流且主循环不崩溃

场景: 受限权限执行被阻断
  测试:
    过滤: test_restricted_permission_blocks
    层级: 单元
  假设 子代理尝试危险操作
  当 权限管线处理
  那么 操作被阻断

场景: 并行扇出不实现
  测试:
    过滤: test_no_parallel_fanout
    层级: 单元
  假设 v1 主循环
  当 检查子代理调度
  那么 不存在 `fanout` 并行扇出路径

## 排除范围

- agent 定义解析（合约 018）
- 跨会话记忆自动写入（合约 025 依赖本合约）
