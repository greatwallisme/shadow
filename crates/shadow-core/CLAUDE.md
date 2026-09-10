# shadow-core — agent 主循环、缓存纪律与工具编排

UI-free 状态机（002/005/006）：TUI、headless CLI、remote control、SDK 都是它的投影；workspace 最大的领域 crate。

## 模块（HLD §1.3）

- `agent/` — 主循环 + 控制平面（002）：`AgentLoop` Facade 在 mod.rs（struct + 构造/查询/控制生命周期 +
  ScriptedProvider 等 test fixture）；五个职责面文件按 C1/C2 拆解挂同一类型的跨文件 impl：
  `events.rs`（事件投影/提交单一发射锚，149/155/176）、`hooks.rs`（hook 派发 + `HookEngine` 组件，163/184）、
  `compaction.rs`（回合压缩驱动 + breaker，027/102）、`turn.rs`（回合状态机 + wire 请求构建，002/091/095）、
  `CancelFlag` 组件（mod.rs，048/153 cancel/epoch 私有化）
- `context/` — **前缀稳定纪律** + 预算（005）：latch（system prompt / tools / model / flag 集合）进入稳定前缀后禁止变异
- `tools/` + `tooling/` — 工具注册表 + 四层编排（006）与工具实现（含 image 输入）
- `subagent/` — 子代理（026）：继承父会话 sandbox 配置与 limits（148 边界）
- `compaction/` — 压缩（027/178）：压缩作为一 turn 处理，压缩前后前缀不可混
- `diagnostics/` — 缓存诊断（020）：`run_ci_guard` 跨轮 wire-prefix 字节稳定，`STEADY_STATE_THRESHOLD = 0.99` 是 CI 硬门禁
- `memory/` — 记忆召回注入 + 回合末自动提取 + 退出 drain（160）：读写同走 `shadow_memory::MemoryStore`
- `prompt/` — 系统提示基线与 `compose_system_prompt` 单源拼装（158）：所有入口必经，输出字节稳定

## 边界（合约硬约束）

- 不 import TUI/CLI/server 任何类型；对外只暴露类型化事件流与控制命令
- 每个工具调用必须过权限管道（`shadow-execpolicy`）——含 subagent 与 SDK 入口（032 全入口同管道）
- 外部内容（工具输出/MCP/文件）进入模型上下文前必须经 `shadow-sanitize` 清洗与数据边界包裹（033）

## 验证

```bash
cargo test -p shadow-core                                    # 含内联 tests.rs（agent/compaction/subagent）
cargo clippy -p shadow-core --all-targets                    # 零警告
agent-spec lifecycle --code crates/shadow-core specs/shadow-002-core-loop.spec.md   # 改 002 后
```
