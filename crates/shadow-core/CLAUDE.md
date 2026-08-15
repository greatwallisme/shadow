# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-core — agent 主循环、缓存纪律与工具编排

UI-free 状态机（合约 002/005/006）：TUI、headless CLI、remote control、SDK 都是这一 core 的投影。
本 crate 是 workspace 最大的领域 crate（约 5.9K 行），其余 crate 围绕它接线。

## 模块（HLD §1.3）

- `agent/` — 主循环 + 控制平面（002）：`AgentLoop`、`ControlCommand`（start/inject/cancel/steer）、
  turn 状态机、`LoopError`
- `context/` — **前缀稳定纪律** + 上下文预算（005）：这是缓存命中率 ≥ 99% 硬指标的第一法则落点；
  latch（system prompt / tools / model / flag 集合）一旦进入稳定前缀禁止变异
- `tools/` — 工具注册表 + 四层编排（006）：`ToolRegistry`、`Tool` / `ToolDefinition` /
  `ToolContext`、`PermissionGate` / `PolicyGate`（并行工具调用的门也在这一层）
- `tooling/` — 内置工具实现（006）
- `subagent/` — 子代理（026）；subagent 继承父会话的 sandbox 配置
- `compaction/` — 压缩（027）；**压缩作为一 turn 处理**，且必须做缓存隔离（压缩前后前缀不可混）
- `diagnostics/` — 缓存诊断（020）：`CacheDiagnostics` 滚动窗口（排除首轮与压缩后首轮）计算稳态命中率；
  命中率跌 > 5 点且 ≥ 2000 tokens 触发 `CacheBreakAlert` 七因归因；
  `run_ci_guard` 用 mock provider 回放转录、校验跨轮 wire-prefix 字节稳定，
  **`STEADY_STATE_THRESHOLD = 0.99` 是 CI 硬门禁**

## 边界（合约硬约束）

- core 不注入 UI：不 import TUI/CLI/server 任何类型；对外只暴露类型化事件流与控制命令
- 每个工具调用必须过权限管道（`shadow-execpolicy`）——包括 subagent 与 SDK 入口（032 全入口同管道）
- 外部内容（工具输出/MCP/文件）进入模型上下文前必须经 `shadow-sanitize` 清洗与数据边界包裹（033）

## 验证

```bash
cargo test -p shadow-core                                    # 含内联 tests.rs（agent/compaction/subagent）
cargo test -p shadow-core test_full_loop_read_edit_verify    # 单个场景测试
cargo clippy -p shadow-core --all-targets                    # 零警告
agent-spec lifecycle --code crates/shadow-core specs/shadow-002-core-loop.spec.md   # 改 002 后
```
