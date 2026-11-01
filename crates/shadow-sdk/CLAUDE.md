# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-sdk — 双轨 SDK（合约 022）

- **Track A（进程内）**：`harness.rs` `AgentHarness` 包装 core agent 循环，
  `start` / `inject` / `cancel` / `steer` / `compact` 控制平面 + 类型化事件流；
  装配统一走 core 单点 `wire_runtime_capabilities(_tuned)`，prompt 基线走
  `compose_system_prompt` 单源
- **Track B（进程外）**：
  - `client.rs` 官方 Rust 协议客户端（spawn `shadow rpc` + stdio JSONL 收发 +
    请求 id 关联（string 与 integral-float id 回复兼容关联）+ 无 `id` 通知分路
    （未关联 id 帧亦走通知通道可观测）+ 批按元素出料
    `Vec<Result<Value, RpcClientError>>`（错误信封与流关闭两路径皆无首错弃断，
    2026-09-28 复审 F-21，台账 v3）；通知通道 unbounded 为设计取舍——读者任务
    永不阻塞，嵌入方长请求期间须并发 drain；`over` 面可驱动任意字节流；
    teardown 正面=`close()`（shutdown+drop 双面），`Drop`=best-effort 收停读者
    任务（`tokio::io::split` 半体裸 drop 不传 EOF）
  - `rpc.rs` 参考服务端 dispatch：`handle_rpc`（单行串行面，签名
    `-> Option<String>`：通知返回 None 不应答）与 `serve`（混合分发传输面：
    词表即时臂在读者侧按 `RpcImmediateArm` 类别执行——`Cancel` 经
    `AgentLoop::cancel_handle()`、`Answer` 即时 `-32000` 拒绝（同文本单源）；
    EOF 与读侧 I/O 错误同纪律：先取消在飞回合+收停 worker 再出 Err）
  - **wire 单源**：信封分类/批帧/响应侧分帧（`classify_reply`）/方法词表
    （Shared/RpcOnly 传输面标注 + `RpcImmediateArm` 即时臂类别标注）/错误码/
    钉定错误文本（含 `unknown_method_message`）/请求信封 `request_envelope`/
    **应答策略 `rpc::respond`（通知不应答/批元素级/空 method=-32700/空批单个
    -32700）**全在 `shadow-protocol` 的 `rpc` 模块，本 crate 与
    `shadow-cli/src/rpc.rs` 都是薄封装，禁止任何一面自建第二份；SDK 参考面
    实现集=词表 Shared 面（`agent.answer` / `mcp.servers` = RpcOnly，-32000
    拒绝，serve 读者侧即时臂同文本即时拒绝）；取消中断标记构造器=
    `shadow_protocol::interrupt_marker`（合成 seq/turn_id 语义随构造器 doc；
    追写会话的嵌入方须重盖 seq）
  - `harness.rs` `compact` 为 core `AgentLoop::manual_compaction_round`
    单源面薄消费（与 CLI rpc 臂同配方：截断压缩器经 RESOLVED 窗、emit 锚
    发 `post_compact` 钩）
  - `conformance.rs` 语言无关一致性套件（JSON fixtures；`result.ok` /
    `jsonrpc=="2.0"` / `silent` 通知零响应断言 + `transport` / `needs_provider`
    适用面标注；**用例有状态**，须同会话按行序串行跑）；免 provider 用例全集由
    `shadow-cli/tests/cli.rs`（`test_conformance_suite_drives_real_shadow_rpc`）
    对真实 `shadow rpc` 二进制驱动（驱动消费 `transport` 与 `needs_provider`
    两轴适用面）

## 边界

- 权限模型由调用方显式传入：`gated_context` 只是硬编码默认（M4 评审教训：宿主带
  `--no-approve` 类策略时无法表达，须显式传 model）；SDK 入口与 CLI 同过**权限管道**，
  沙箱路由由嵌入方经 `ToolContext::with_sandbox` 附加（默认 `local_direct` 等价于不挂）
- SDK pub 类型表面受 shadow-034 冻结且已落地：`Surface::Sdk` v1 基线 + v2
  （`handle_rpc`/套件签名，SD-2/SD-4）+ v3（client 面：批按元素出料/Drop/string id
  关联，2026-09-28 复审）+ v4（`exit_background_harvest`/`harvest_background_faces`
  收割面）+ v5（`new_with_limits` 增 collapse 配置参，2026-10-13）入
  `shipped_changelog`；结构守卫=本 crate
  `tests/sdk_surface.rs`（pub 项改名/移除/签名改即红——签名经 fn 指针与
  签名包装断言，2026-09-28 复审 F-5），wire 守卫=conformance 套件；
  任何 pub 面变更必须同改 `tests/sdk_surface.rs` 并登记 034 台账
- 破坏性签名面：`handle_rpc -> Option<String>` 与 `ConformanceSuite::run` 的
  Option handler——消费方匹配 `None` 即通知

## 验证

```bash
cargo test -p shadow-sdk                       # 全部（lib 内联 + sdk.rs + sdk_surface.rs）
cargo clippy -p shadow-sdk --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-sdk.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-sdk.spec.md   # 跨 crate 一律 --code .
```
