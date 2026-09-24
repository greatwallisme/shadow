spec: task
name: "shadow-006-tool-system"
inherits: project
tags: [m1, tools, orchestration]
depends: [shadow-002-core-loop, shadow-007-permission-model]
estimate: 6d
satisfies: [REQ-SHADOW-019]
---
## 意图

实现工具系统：内建工具集 + 工具 schema + 编排四层执行 + 并行准入门控 + 结果预算。
工具是 agent 与本地环境交互的唯一通道，必须保证注册顺序字节稳定（§7.1）与并行安全。

## 已定决策

- 内建工具集与固定插入序：`read` / `ls` / `grep` / `glob` / `edit` / `write` / `apply_patch` / `bash` / `task` / `TaskCreate` / `TaskUpdate` / `TaskGet` / `TaskList`，尾部追加 `web_search` / `web_fetch`（合约 156：web_search 仅在配置了搜索密钥时进表，web_fetch 恒注册；任务工具族系 [2026-09-24 质询修订] 174 四工具接替原 `todo` 位）
- 注册顺序：内建 → 扩展 → MCP，会话内固定，不随轮次变化
- 编排四层：`registry` → `router` → `orchestrator` → 执行器
- 并行准入门控：`isConcurrencySafe` 为真才并行；写/状态改变工具串行
- 保序回填：并行工具结果按原始调用顺序回填（`original_order`）
- 结果预算：单结果 ≤ 50K 字符超限落盘 + 路径预览；每轮聚合 ≤ 200K 字符；绝对上限 100K tokens
- 中断行为：`interruptBehavior`（`cancel` / `block`），超时中止并回填错误
- 执行超时（2026-09-01 原地修订，CC 对齐，用户定夺）：默认 120 秒
  （`DEFAULT_EXEC_TIMEOUT`，CC `BASH_DEFAULT_TIMEOUT_MS` 同值——原 30 秒
  硬编码会砍掉 find/构建类长命令）；`[tools] exec_timeout_secs` 经
  `resolve_tool_limits` 单源解析覆盖（>600 秒分类启动报错，139 纪律）；
  bash 工具 schema 暴露 per-call `timeout` 毫秒参数（模型可对慢命令自带
  更长超时），**钳制上限 600 秒**（`MAX_EXEC_TIMEOUT`，CC
  `BASH_MAX_TIMEOUT_MS` 同值）——超限请求钳到帽而非报错；**该参数同时
  约束 orchestrator 外层 drop 预算与 bash 内层 graceful deadline 两层**
  （外层短于请求值会先 drop future，扩展臂失效）；ask-gated 调用仍不受
  外层超时约束（153/169 审批等待无自动超时语义不变）
- 执行超时常量单源与外层预算键声明式（2026-09-01 评审修复）：`DEFAULT_EXEC_TIMEOUT` `MAX_EXEC_TIMEOUT` 由 `shadow-config` 的
  `DEFAULT_EXEC_TIMEOUT_SECS` / `MAX_EXEC_TIMEOUT_SECS` const 派生（编译期
  单源，运行时钳制帽与配置拒绝帽不可能分叉）；外层 drop 预算的参数键经
  `ToolDefinition::outer_timeout_arg` 声明（bash 定义声明 `timeout` 参数键），
  orchestrator 零工具名字符串特判——第二个带 per-call 超时参数的工具只需
  声明自身定义，不改编排层
<!-- lint-ack: decision-coverage — 由 config 四测试（默认/覆盖/误类型/帽）与 bash per-call 三臂测试（延长/遵守/钳制）共同覆盖 -->
<!-- lint-ack: universal-claim — "两层同源"由 test_bash_per_call_timeout_extends_and_clamps 的延长臂（外层必须放行）与遵守臂（内层必须杀）双向钉死 -->

## 边界

### 允许修改
- crates/shadow-core/src/tools/**
- crates/shadow-core/src/tooling/**

### 禁止做
- 不破坏工具注册插入序（前缀字节稳定纪律）
- 不绕过并行准入门控执行写工具
- 不把超过绝对上限的结果直接注入模型

## 完成条件

### Rule: tool-registry — 注册与 schema

场景: 内建工具集注册（critical）
  标签: critical
  测试:
    过滤: test_builtin_tools_registered
    层级: 单元
  假设 一个新建的 ToolRegistry
  当 完成默认激活集注册
  那么 注册顺序为 `read`、`grep`、`edit`、`bash` 等在列且插入序固定

场景: 注册顺序跨轮稳定
  测试:
    过滤: test_registration_order_stable
    层级: 单元
  假设 同一会话连续两轮
  当 序列化工具表
  那么 字节逐一相同（内建 → 扩展 → MCP）

场景: 读改验证闭环
  测试:
    过滤: test_read_edit_verify_loop
    层级: 集成
  假设 模型依次请求 `read` → `edit` → `bash` 验证
  当 工具系统执行三步
  那么 每步 `tool_result` 正确回填且闭环完成

### Rule: tool-orchestration — 编排

场景: 并行准入门控
  测试:
    过滤: test_concurrency_admission_gate
    层级: 单元
  假设 模型请求并行调用一个 `isConcurrencySafe` 只读工具与一个写工具
  当 `orchestrator` 层执行
  那么 只读工具并行、写工具串行

场景: 保序回填
  测试:
    过滤: test_ordered_result_backfill
    层级: 单元
  假设 并行发出 3 个工具调用
  当 结果就绪
  那么 按 `original_order` 回填，而非完成顺序

场景: 写工具串行
  测试:
    过滤: test_write_tools_serialized
    层级: 单元
  假设 两个写工具并发触发
  当 经串行队列执行
  那么 任一时刻仅一个写工具在运行

### Rule: tool-limits — 预算与中断

场景: 单结果超限落盘
  测试:
    过滤: test_single_result_over_limit
    层级: 单元
  假设 一个输出 60K 字符的工具
  当 处理其结果
  那么 内容落盘到临时目录且回填路径预览

场景: 聚合超限降级
  测试:
    过滤: test_aggregate_over_limit
    层级: 单元
  假设 一轮内多个工具结果合计超 200K 字符
  当 聚合
  那么 触发降级且不越过绝对上限

场景: 取消超时中止
  测试:
    过滤: test_interrupt_timeout_aborts
    层级: 单元
  假设 一个超过超时阈值的工具调用且 `interruptBehavior` 为 `block`
  当 超时触发
  那么 调用中止且错误回填事件流

场景: 执行超时常量单源无字面量漂移
  测试:
    过滤: test_guard_exec_timeout_single_sourced
    层级: 单元
  假设 全 workspace 生产源码（非测试代码）中 `DEFAULT_EXEC_TIMEOUT` 与 `MAX_EXEC_TIMEOUT` 单源
  当 结构守卫扫描 `from_secs(120)` 与 `from_secs(600)` 超时字面量
  那么 零命中——任何字面量回归（第二个真源）守卫即红

场景: 外层预算参数键声明于工具定义
  测试:
    过滤: test_guard_outer_timeout_key_declared_not_name_matched
    层级: 单元
  假设 bash 工具定义声明了 `outer_timeout_arg` 外层预算参数键
  当 结构守卫扫描工具名字符串特判（`.name` 与 `eq(` 同行组合）
  那么 零命中且该声明值为 bash 的 timeout 毫秒参数键——外层预算键只从定义声明读取

场景: 未知工具调用被拒绝
  测试:
    过滤: test_unknown_tool_rejected
    层级: 单元
  假设 模型请求一个未注册的工具名
  当 `router` 路由
  那么 返回错误且不执行任何处理器

## 排除范围

- MCP 工具接入（合约 012）
- Lua 扩展工具（合约 015）
- 权限审批细节（合约 007）
