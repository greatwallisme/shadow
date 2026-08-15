# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-sdk — 双轨 SDK（合约 022）

- **Track A（进程内）**：`harness.rs` `AgentHarness` 包装 core agent 循环，
  `start` / `inject` / `cancel` / `steer` 控制平面 + 类型化事件流
- **Track B（进程外）**：`rpc.rs` JSON-RPC 2.0 over stdio（`shadow rpc` 说同一协议）+
  `conformance.rs` 语言无关一致性套件（JSON fixtures，任何客户端实现可对照校验）

协议契约文档：`docs/protocol/protocol.md`。

## 边界

- 权限模型由调用方显式传入：`gated_context` 只是硬编码默认（M4 评审教训：
  宿主带 `--no-approve` 类策略时无法表达，会静默得到默认 ask 模型——须显式传 model）
- SDK 入口同样过 SandboxGate / 权限管道（032 全入口接线不变量）
- SDK 类型表面受 shadow-034 契约冻结，破坏性变更须版本化登记

## 验证

```bash
cargo test -p shadow-sdk --test sdk
cargo clippy -p shadow-sdk --all-targets
agent-spec lifecycle --code crates/shadow-sdk specs/shadow-022-sdk.spec.md
```
