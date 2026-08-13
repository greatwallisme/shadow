spec: task
name: "shadow-022-sdk"
inherits: project
tags: [m2, sdk, protocol]
depends: [shadow-009-cli-modes, shadow-002-core-loop]
estimate: 6d
satisfies: [REQ-SHADOW-017]
---
## 意图

实现双轨 SDK：进程内 Rust 库（`shadow-core` API）+ 进程外协议客户端（`shadow rpc` / WS），
交付协议规范文档、Rust 官方客户端与语言无关 conformance 测试套件。

## 已定决策

- 双轨：(A) 进程内 Rust 库，公开 `AgentHarness` / `Session` / `ToolRegistry` / `HookRegistry` 与类型化事件流 API；(B) 进程外协议客户端 `shadow rpc`（JSON-RPC over stdio）+ `shadow serve`（WS）
- 交付物：协议规范文档 + Rust 官方客户端 crate + 语言无关 conformance 测试套件
- 官方仅维护 Rust；Python / TypeScript 社区主导
<!-- lint-ack: decision-coverage — 语言覆盖政策（官方仅维护 Rust、Python/TS 社区主导）属交付范围声明，非行为契约 -->
- 事件与控制契约：WS / JSON-RPC 覆盖 `turn_started` / `tool_call` / `text_delta` 等事件与 `start` / `inject` / `cancel` / `steer` 控制面

## 边界

### 允许修改
- crates/shadow-sdk/**
- docs/protocol/**

### 禁止做
- 不破坏对外协议契约（v1 后冻结，§13.5）
- 不把 conformance 套件限定为仅 Rust
- 不在 SDK 层绕过会话核心直接改状态

## 完成条件

### Rule: in-process — 进程内

场景: AgentHarness 嵌入（critical）
  标签: critical
  测试:
    过滤: test_agent_harness_embed
    层级: 集成
  假设 一个 Rust 应用依赖 `shadow-core`
  当 调用 `AgentHarness` 发起请求
  那么 返回类型化事件流（`turn_started` / `tool_call` / `text_delta`）

场景: 控制面操作
  测试:
    过滤: test_sdk_control_plane
    层级: 集成
  假设 SDK 持有会话句柄
  当 发出 `cancel`
  那么 回合停止且事件流含中断标记

### Rule: out-of-process — 进程外

场景: shadow rpc 驱动会话
  测试:
    过滤: test_rpc_drives_session
    层级: 集成
  假设 `shadow rpc` 子进程已启动
  当 以 JSON-RPC over stdio 发送请求
  那么 收到一致的事件流响应

场景: 非法 RPC 消息拒绝
  测试:
    过滤: test_invalid_rpc_rejected
    层级: 单元
  假设 发送格式非法的 RPC 消息
  当 处理
  那么 返回错误响应且进程不崩溃

### Rule: conformance — 一致性

场景: conformance 套件跑通
  测试:
    过滤: test_conformance_suite_passes
    层级: 集成
  假设 一个对照协议实现的非 Rust 客户端
  当 运行 conformance 套件
  那么 全部协议用例通过

场景: 协议漂移被拒
  测试:
    过滤: test_protocol_drift_rejected
    层级: 集成
  假设 协议实现偏离规范
  当 运行 conformance 套件
  那么 漂移用例失败且退出码非 0

## 排除范围

- 远程 serve / WS 服务端（合约 029）
- 语言覆盖中 Python / TS 官方实现（社区主导）
