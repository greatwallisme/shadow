# shadow-diag — 运行时观测与诊断（REQ-SHADOW-047）

进程自观测的唯一归属：「单核 100%、内存持续上涨」类问题可复现、可定位。基础层 crate，内部依赖仅
`shadow-protocol`（metrics wire schema 与 `RESOURCE_ALERT_*` 词表单源在那里）。

## 模块

- `sampler.rs` — 分层采集后端 + 差分计算 + 采样 tokio task。Linux 读 `/proc/self/{stat,status,fd}`
  与 `/proc/self/task/*/{stat,comm}`（**每线程 CPU 归因**，自旋定位的核心武器）；macOS =
  `proc_pid_rusage` 取 RSS + `getrusage` 取 CPU（**不用** `ri_user_time`：那是 Mach absolute
  time，Apple Silicon 上读成 ns 会低报 ~41 倍）；Windows = psapi 工作集 + `GetProcessTimes`。
  非 Linux 字段缺失以 `Option` 降级。task 同时测事件循环 lag（期望 vs 实际唤醒差）
- `detect.rs` — 三条规则：`spin_suspected`（尾部热段 + 事件心跳停滞，**毫秒时钟、进度锚定**：
  `last_progress` 跨评估记忆，停滞起点 = max(热段起点, 最后进度)）/ `memory_growth`（60s 斜率）/
  `loop_lag`。每类 episode 单次触发、恢复后重新武装
- `incident.rs` — bundle 目录 `<HOME>/.shadow/diagnostics/incidents/<ts>-<reason>-<pid>/`：
  meta.json / samples.jsonl / threads.txt / traces.log（+ crash.txt）；保留上界 FIFO 清理
- `metrics.rs` — metrics JSONL 追加：稳态每 5 样本落一次、告警窗逐样本；8MiB 轮转 3 代 + 按天 GC
- `panic_hook.rs` — 写 crash bundle（地址级 backtrace，release `strip=symbols` 为定案，线下符号化）
  后**链回原 hook**，不破坏 050 Drop 终态恢复
- `logring.rs` — tracing `Layer`，内存保留最近 N 行供 bundle 携带
- `lib.rs` — `spawn` 装配、`DiagHandle`（拥有 task，Drop 即停）/ `DiagShare`（可克隆读面）、
  进程级事件心跳 `bump_event_heartbeat`（shadow-core 单一发射锚 `emit_event_unhooked` 调用）

## 边界

- 纯本地文件，零外发（PRD §12.6 零遥测）；不自产会话事件。告警**有意不入会话**：
  `AlertRecord` 只落诊断日志、incident bundle 与宿主 TUI notice（`note_resource_alert`），
  会话重放看不到告警；`EventKind::ResourceAlert` 仅作旧会话可读的 wire 变体保留
- 观测者不得成为问题：所有缓冲固定上界；采样默认 1s，开销远低于单核 4% / RSS 60MB 预算
- 采样是**进程级**：同一测试二进制里的另一个测试线程会被（正确地）观测到——需要「空闲」前提的
  测试放独立 test binary（`tests/idle_e2e.rs` 与 `tests/spin_e2e.rs` 分开即此原因）

## 验证

```bash
cargo test -p shadow-diag                      # 含 live e2e：真燃烧线程被检测并按名归因
cargo clippy -p shadow-diag --all-targets
agent-spec lifecycle --code . specs/capabilities/shadow-diag.spec.md   # 跨 crate 一律 --code .
```
