spec: task
name: "shadow-002-core-loop"
inherits: project
tags: [m1, core, event, done]
depends: [shadow-001-workspace]
estimate: 5d
satisfies: [REQ-SHADOW-001, REQ-SHADOW-002]
---
## 意图

实现 `shadow-core` 的 agent 主循环：对话状态机 + 工具编排 + 流式事件输出，并暴露统一控制面。
core 是「无 UI 的状态机」，TUI / headless / 远程 / SDK 都只是它的投影，所有业务逻辑可脱离 UI 测试。

## 已定决策

- 事件模型：类型化事件流 `turn_started` / `text_delta` / `tool_call` / `tool_result` / `permission_request` / `compaction` / `memory_updated` / `subagent_start` / `subagent_stop`，定义于 `shadow-protocol`
- 控制面：`start` / `inject` / `cancel` / `steer`
  （[2026-09-25 评审修订 AG-11] 控制面由方法面承载——`AgentLoop::inject` /
  `cancel` / `reset` / `steer`，外部经 wire 面（rpc/serve/SDK JSON-RPC 方法）消费；
  词汇的进程内类型化壳 `ControlCommand` 枚举全仓零消费者，随死面纪律退役删除，
  `shadow_core::ControlCommand` 公共导出同撤）
  （[2026-09-30 修订（224）] 请求循环在工具结果入列后、下一请求组装前新增宿主
  排队 prompt 排水点（2026-09-30b 评审 F-4 归位：注入门旗在工具结果入列处置位，
  非循环头迭代计数——「循环头必刚落工具结果」由构造保证），经 ToolContext
  注入源槽取行、以 emit_tail_injection × UserPrompt 纯尾部追加进当前回合
  （与 204 LSP 注入同族同位，drain-once；注入族尾带发射走无 hook 派发面，
  163 user_prompt_submit 面由 submit_prompt 独享——评审 F-1；2026-09-30c
  F-1 清偿: 发射仪式单源化，emit_event 的 push 体委托无 hook 面
  emit_event_unhooked，push 先于 dispatch 与无 hook 零克隆形状保留）；子代理上下文
  结构性无源，回合尾排水链（223）不受影响）
- 确定性测试：`mock provider` 与录制转录（fixture）喂给 core，无网络、可复现
- 主循环仅依赖 provider 能力抽象与 ToolRegistry 接口，不感知厂商差异
<!-- lint-ack: decision-coverage — provider 能力抽象的可观察行为由合约 004「能力模型驱动核心」场景验证 -->
- 模型请求的并行工具调用由编排层按声明门控，core 不假设模型行为
<!-- lint-ack: decision-coverage — 并行准入门控的具体行为由合约 006 工具系统「并行准入门控」场景验证 -->

## 边界

### 允许修改
- crates/shadow-core/src/agent/**
- crates/shadow-protocol/**

### 禁止做
- 不在 core 内实现任何终端渲染 / UI 逻辑
- 不直接调用具体 provider HTTP 客户端（须经 provider 抽象）
- 不引入全局可变状态；会话状态经显式上下文传递

## 完成条件

### Rule: agent-loop — 主循环

场景: 读改验证闭环（critical）
  标签: critical
  测试:
    过滤: test_full_loop_read_edit_verify
    层级: 单元
  假设 mock provider 与 fixture 转录返回 read → edit → 验证工具调用序列
  当 主循环处理该请求
  那么 会话事件流包含 `turn_started`、`tool_call`、`tool_result`、`text_delta` 事件且顺序正确

场景: 事件流确定性回放
  测试:
    过滤: test_deterministic_replay
    层级: 单元
  假设 同一 fixture 转录输入 core 两次
  当 执行两轮完整会话
  那么 两次产生的事件流逐字节相同

场景: 注入新消息
  测试:
    过滤: test_inject_user_message
    层级: 单元
  假设 会话处于等待状态
  当 控制面发出 `inject` 一条用户消息
  那么 下一轮处理包含该消息

场景: 无外部 agent 运行时依赖
  测试:
    过滤: test_no_external_harness_dependency
    层级: 单元
  假设 shadow-core 的依赖清单
  当 检索外部 agent harness 依赖
  那么 不存在外部 harness 依赖

### Rule: failure-handling — 错误处理

场景: provider 错误不崩溃
  测试:
    过滤: test_provider_error_emits_event
    层级: 单元
  假设 mock provider 与 fixture 转录返回 5xx 状态
  当 主循环处理
  那么 会话不崩溃且错误进入事件流

场景: cancel 超时中止
  测试:
    过滤: test_cancel_timeout_aborts_turn
    层级: 单元
  假设 一个超过超时阈值的回合
  当 控制面发出 `cancel` 或超时触发
  那么 回合中止且事件流包含中断标记

场景: 无效注入被拒绝
  测试:
    过滤: test_invalid_inject_rejected
    层级: 单元
  假设 会话收到格式非法的 `inject` 载荷
  当 控制面处理
  那么 返回错误且不进入主循环

## 排除范围

- 具体工具实现（合约 006）
- provider 适配（合约 004 / 021 / 028）
- 任何 UI 渲染
