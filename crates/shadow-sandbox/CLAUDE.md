# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-sandbox — Linux 沙箱执行（合约 032，v1 仅 Linux）

立场：**sandbox-as-boundary** —— 沙箱启用时工具进程真的运行在其中；
不存在「看起来安全但依赖宿主」的部分沙箱，也不静默回落 local-direct。

## 模式（`Mode`）

- `LocalDirect`（默认）— 普通子进程，性能优先
- `Bubblewrap` — 工具进程置入 `bwrap` mount/pid/net namespace 监狱，只 bind-mount workspace。
  注意：bwrap 的挂载源路径必须存在（实证教训）
- `Container` — 工具执行路由到容器运行时（隔离环境归 operator 所有）

## 边界

- 初始化失败显式（`Error::Init`）：沙箱**绝不自行降级**到不安全模式
- 全入口接线：CLI、SDK（`gated_context` 附 SandboxGate）、subagent（继承父会话沙箱配置）——
  M4 评审发现过整 crate 零接线与 subagent 不继承两类断层，新增入口必须补 gate
- `sandbox.force` 属安全敏感配置键（`shadow-config` 白名单管辖）
- Windows 用 named-pipe agent 路径（非 bwrap）；跨平台代码不得假设 Linux 路径

## 验证

```bash
cargo test -p shadow-sandbox --test sandbox
cargo clippy -p shadow-sandbox --all-targets
agent-spec lifecycle --code crates/shadow-sandbox specs/shadow-032-linux-sandbox.spec.md
```
