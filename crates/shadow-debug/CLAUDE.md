# shadow-debug — 调试发射面 + 运行时自观测（REQ-SHADOW-DEBUG）

「调试」的唯一定义点，分两半：**发射机制**（任何 crate 怎么报一行调试）与**进程自观测**
（单核 100%、内存持续上涨、崩溃取证）。基础层 crate：内部依赖仅 `shadow-protocol`
（通道/档位/字段/上限的词汇单源在那里）。

## 发射面

- `sink.rs` — `DebugSink`（`level` + `emit` 两个方法，`Send + Sync`），四个实现：
  `NullSink`（默认，惰性）、`FileSink`（项目 `.shadow/debug/events.jsonl`，8 MiB 轮转），
  `BroadcastSink`（进程内分发：`/debug` 面板、rpc `agent.debug`、webui `/ws/debug`）、
  `Tee`（文件 + 广播）。`CollectingSink` 是跨 crate 测试的唯一录制面——**消费方不得自建第二份**。
- `event.rs` — `DebugEvent`（通道 + 消息 + 有界字段，**不带档位**：档位在 sink 上，一行自报档位
  就会与运行档位打架）。
- `report.rs` — `DebugReport` trait 与 `emit_if_armed(sink, || report)`：**唯一调用形状**。
  闭包只在发射档位执行，`silent` 下不构造报告——这是懒性的可判别证明（构造计数）。
- `field.rs` — 跨模块共享字段名（`duration_ms` / `bytes` / `ok` / `attempt`）。
- `home.rs` — 落盘根 `<project>/.shadow/debug/`（相对项目根、绝对路径原样），`0700`，
  不可写时 `degrade_notice` 只提示一次且不落盘、不改道家目录。

## 进程自观测（继承 shadow-diag 的 11 个模块）

- `sampler.rs` — 分层采集：Linux 读 `/proc` 全量含每线程归因；macOS `proc_pid_rusage` +
  `task_threads`/`thread_info`（不用 Mach absolute time）；Windows psapi + Toolhelp。缺失字段
  以 `Option` 降级
- `detect.rs` — 四条规则：`spin_suspected`（热 + 心跳停滞，毫秒时钟、进度锚定）、
  `cpu_sustained`（窗口均值，不要求停滞）、`memory_growth`（斜率 + 最小可信跨度）、`loop_lag`
- `hot_stack.rs` — 信号投递到目标线程抓栈（handler 只 `trace_unsynchronized` 写定长数组）；
  Linux `SIGRTMIN` / macOS `SIGUSR1`，**先武装才发送**，未认领投递链回原 handler
- `symbolize.rs` / `pe.rs` — 离线符号化；Windows 偏移是 RVA，须按 `ImageBase` rebase；
  畸形头一律 `None`；`<no module>` 帧永不按可执行文件解析
- `incident.rs` — bundle 目录：meta.json / samples.jsonl / threads.txt / traces.log（+ crash.txt），
  FIFO 保留上界
- `metrics.rs` — metrics JSONL（稳态节流、告警窗逐样本、轮转 + 按天 GC）
- `panic_hook.rs` — 崩溃取证：`module+0xoffset` 帧（不是 `{Backtrace:?}`——strip 产物上它渲染
  空栈），并把 samples/threads/logs/session_id 一并写进 bundle
- `logring.rs` / `ring.rs` — 有界缓冲
- `lib.rs` — `spawn` / `spawn_with_sink` 装配（武装栈采集）、`DiagHandle`/`DiagShare`、
  `AlertRecord`（`impl DebugReport`：**告警与普通调试行同源**）、`PhaseMark`/`WATCHER_PHASE`、
  进程级事件心跳 `bump_event_heartbeat`

## 边界

- 调试行**不进会话事件流**（会话 JSONL 是对话记录；`EventKind::DebugTrace` 只作旧会话可读的
  wire 变体保留，TUI 时间线不渲染它）
- 一切产物落 `<project>/.shadow/debug/`；项目目录不可写时不落盘、只提示一次、进程继续
- 观测者不得成为问题：缓冲固定上界、采样默认 1 s、单核 ≤4% / RSS ≤60 MB
- 栈采集的跨平台边界如实：Linux 真跑过；macOS/Windows 读取面只 `cargo check --target`

## 验证

```bash
cargo test -p shadow-debug                      # 含 live e2e：真燃烧线程被检测、按名归因并抓到栈
cargo clippy -p shadow-debug --all-targets
agent-spec lifecycle --code . specs/generated/shadow-debug.spec.md
cargo build --profile symbolized -p shadow-cli  # 带行表产物，供 `shadow doctor symbols` 解析 bundle
```
