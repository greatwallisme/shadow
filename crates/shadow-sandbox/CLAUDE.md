# shadow-sandbox — Linux 沙箱执行（032，v1 仅 Linux）

立场：**sandbox-as-boundary** —— 沙箱启用时工具进程真的运行在其中；不存在「看起来安全但依赖宿主」的部分沙箱，也不静默回落 local-direct。

## 模式（`Mode`）

- `LocalDirect`（默认）— 普通子进程，性能优先
- `Bubblewrap` — 工具进程置入 `bwrap` mount/pid/net namespace 监狱，只 bind-mount workspace；bwrap 挂载源路径必须存在（实证教训）
- `Container` — 工具执行路由到容器运行时（隔离环境归 operator 所有）

## 边界

- 初始化失败显式（`Error::Init`）：沙箱**绝不自行降级**到不安全模式
- 全入口接线：CLI（gate 经 run 装配接线）、SDK（`gated_context` 是硬编码默认 face，gate 由嵌入者经策略工厂接——SDK 侧不自动附 SandboxGate，SB-4 批4c1 归真）、subagent（继承父会话沙箱配置）——新增入口必须补 gate（M4 评审发现过整 crate 零接线与 subagent 不继承两类断层）
- 进程树 kill：`killpg` 是 Linux-only，跨平台须门控（126/128）；`sandbox.force` 属安全敏感配置键（`shadow-execpolicy` 白名单管辖）
- Windows 走 named-pipe agent 路径（非 bwrap）；跨平台代码不得假设 Linux 路径

## 验证

```bash
cargo test -p shadow-sandbox --test sandbox
cargo clippy -p shadow-sandbox --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-sandbox.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-sandbox.spec.md   # 跨 crate 一律 --code .
```
