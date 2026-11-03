# shadow-debug — 运行时观测与诊断

进程自观测的唯一归属：「单核 100%、内存持续上涨」类问题可复现、可定位。

基础层 crate，内部依赖仅 `shadow-protocol`。数据全部落在项目自己的
`<project>/.shadow/debug/`，**零外发**（PRD §12.6 零遥测）。项目目录不可写时不落盘、
只提示一次、进程照常运行——绝不改写到用户级目录。

## 1. 它产出什么

| 面 | 位置 | 内容 |
| --- | --- | --- |
| events | `.shadow/debug/events.jsonl`（8 MiB 轮转到 `.jsonl.1`） | 调试发射行：channel / level / message / bounded fields |
| metrics | `.shadow/debug/metrics/<session>.jsonl` | 1 s 采样：RSS / VMS / CPU / 线程数 / fd / loop_lag / 每线程 CPU / 内存分解 / watcher 队列 |
| incidents | `.shadow/debug/incidents/<ts>-<reason>-<pid>/` | 告警 bundle：`meta.json` / `samples.jsonl` / `threads.txt` / `traces.log` / `crash.txt` |
| logs | `.shadow/debug/logs/shadow.<date>` | WARN 轨迹，几乎每行都是一个 incident/alert |

四条检测规则：`spin_suspected`（单核热 **且** 事件心跳停滞）、`cpu_sustained`（窗口内平均高 CPU，
不要求心跳停滞）、`memory_growth`（60 s 斜率，最小 30 s 窗口）、`loop_lag`（唤醒延迟）。

## 1.1 发射面（REQ-SHADOW-DEBUG）

一个 `DebugSink` trait（`NullSink` / `FileSink` / `BroadcastSink` / `Tee`）、一个 `DebugEvent`、
一个 `emit_if_armed` 调用形状。档位 `off` / `silent` / `trace` / `verbose`：`silent` 装配机制但
一行不发（闭包不执行），`off` 连采样与产物一起停。

## 2. 告警里的代码归因：两个面

2026-10-23 事故的诊断慢在一件事上：**能说"哪个线程烧了多少 CPU"，说不出"烧在哪个循环"**。
现在 `crash.txt` 带两个面：

```
hot_thread: Some("shadow-watch")
watcher_phase: Some("watcher.debounce.insert")     ← 协作式阶段标记

hot thread stack (innermost first):               ← 热线程栈
  #0  target/release/shadow+0x1b9374
  #1  /lib/x86_64-linux-gnu/libc.so.6+0x3fd70
```

- **`watcher_phase`**：watcher 自己上报所处步骤（`debounce.insert` / `flush` / `idle`）。
  成本 3 ns/次，只覆盖自埋标记的循环。
- **热线程栈**：告警时抓**目标线程**的真实调用栈，覆盖任意帧。

两者互补：阶段标记告诉你循环在哪一段，栈告诉你具体函数。

## 3. 栈采集怎么用（重点）

### 3.1 有一个显式前置条件：必须先武装

**采集 handler 不会自己安装。** 这是一个刻意选择：

- 安装 signal handler 是**进程级副作用**；一次采集是**单次操作**。
  让便宜的那个调用悄悄改变整个进程的信号处置，是隐式副作用。
- 未武装时**不会发信号**，而是直接返回 `None`。原因很硬：
  捕获信号在 Linux 上是实时信号，`SIG_DFL` 的默认动作是**终止进程**。
  真发出去，进程就死了。（实测：一个忘了武装的测试二进制以 `signal: 34` 被杀。）

武装方式是**一次调用**：

```rust
// unix only
shadow_debug::hot_stack::install_signal_handler();
```

`shadow_debug::spawn()` 已经替你做了这件事——它内部在启动采样线程前武装，
所以 **run / rpc / interactive / serve 四个 CLI 入口都不需要额外动作**。
幂等（`OnceLock`），重复调用无害。

自己直接调 `capture()` 的库使用者才需要显式武装。要检查状态：

```rust
shadow_debug::hot_stack::is_armed()   // bool
```

### 3.2 采集

```rust
use shadow_debug::hot_stack::{self, ThreadTarget};

// Linux：tid 来自 /proc/self/task/<tid>/stat；捕获时用 tgkill(pid, tid, sig)
let stack = hot_stack::capture(ThreadTarget::Unix(tid));

// Windows：tid 来自 THREADENTRY32::th32ThreadID；捕获时挂起 + StackWalk64
let stack = hot_stack::capture(ThreadTarget::Windows(tid));

if let Some(stack) = stack {
    println!("{}", stack.render("hot thread stack (innermost first):"));
}
```

失败一律返回 `None`，**绝不让诊断拖垮告警**。超时 200 ms 后放弃。

### 3.3 信号选择（改过，原因重要）

| 平台 | 捕获信号 | 为什么 |
| --- | --- | --- |
| Linux | `SIGRTMIN()` | 实时信号，无人占用，且会排队不会合并 |
| macOS | `SIGUSR1` | Apple 无实时信号；`SIGUSR2` 已被手动事故面占用 |

**`SIGUSR2` 是手动事故触发信号**（`shadow-cli` 通过 tokio/signal-hook-registry 注册）。
第一版用 `SIGUSR2` 并直接覆盖了它，实测手动事故面从「能收到」变成「收不到」——
用功能损失换诊断能力不可接受。现在捕获信号独立，并且 handler 会
**链回上一个 handler**（`CAPTURE_PENDING` 标志区分"这次信号是我的"还是"别人的"）。

## 4. release 剥离符号后怎么还原函数名

`release` profile 是 `strip = "symbols"`，产物**没有 `.debug_info`**。
所以栈帧记的不是运行时地址，而是**模块相对偏移** `module+0xOFFSET`：

- 二进制是 PIE，同一函数三次运行的绝对地址是 `0x55f2…` / `0x55c2…` / `0x55a8…`，
  只记绝对地址的 bundle 在进程退出后无法定位。
- 偏移稳定：同一函数两次运行都是同一个值。

### 4.1 三步

```bash
# 1. 构建带行表的产物（strip = "symbols" 会压过 debug 设置，所以必须是独立 profile）
cargo build --profile symbolized -p shadow-cli

# 2. 拿最近的 bundle 符号化
shadow doctor symbols --binary target/symbolized/shadow

# 或者指定某个 bundle
shadow doctor symbols \
  --bundle .shadow/debug/incidents/20261023-034312-spin_suspected-1234 \
  --binary target/symbolized/shadow
```

输出：

```
symbolized against: target/symbolized/shadow
  target/symbolized/shadow+0x1b9374  shadow_debug::hot_stack::unix::on_capture_signal at src/hot_stack.rs:312
  /lib/x86_64-linux-gnu/libc.so.6+0x3fd70  <unresolved: build has no symbols for this offset>
  (1/3 frames unresolved — build without line tables for those offsets)
```

### 4.2 `[profile.symbolized]` 是什么

```toml
[profile.symbolized]
inherits = "release"
strip = "none"
debug = "line-tables-only"
```

必须独立，不能只给 `release` 加 `debug`：**`strip = "symbols"` 会赢**
（实测：只设 `debug` 仍无 `.debug_info`）。产物约 137 MB，仅本地排查用，不发布。

### 4.3 `unresolved` 不是 bug

- `<no module>` 帧没有归属产物，**不会**拿去猜——实测 `0x1000` 在二进制里
  恰好是 `mi_stats_get_json_from`，猜一个会给出可信却**错误**的符号名。
- 用 `release` 产物解析必然全帧 `??`：它没有行表。
- 两个符号化工具都缺时，逐帧报 `<unresolved…>`，不产生任何假符号。

## 5. Windows 额外一步：ImageBase rebase

bundle 记的 Windows 偏移是 **RVA**（运行时地址 − 模块基址）；
PE 的 DWARF 按 **VA** 索引。实测同一个地址两种喂法：

| 传给 `addr2line` | 结果 |
| --- | --- |
| `0x1000`（RVA） | `??` |
| `0x140001000`（VA） | 函数名 + 源行 |

所以 `resolve_offset` 会先读产物自带的 `ImageBase` 再加回去（`pe.rs`）。
头畸形/截断一律 `None`（不 rebase），宁可"查不到"也不按错值 rebase。

工具选择：GNU `addr2line` 能读 PE/COFF+DWARF，故 Windows-GNU 与 Linux 共用一条路径；
msvc 构建的行表只在 `.pdb` 里，GNU `addr2line` 读不了，回落到 `llvm-symbolizer`。

## 6. 成本

观测者不得成为问题。实测：

| 操作 | 时机 | 成本 |
| --- | --- | --- |
| 阶段标记 | 每个 watcher 事件 / 空闲 tick | **3 ns** |
| 完整采样 `read_raw` | 1 Hz | **35 µs**（单核 0.0035%） |
| 栈渲染 | 仅告警时，每 episode 一次 | **557 ns** |
| 栈采集 | 仅告警时 | ~4 µs，上限 200 ms 超时 |
| 武装 handler | 进程生命周期一次 | 441 ns |
| 符号化 | 只在 `shadow doctor symbols` | 子进程，采样路径永不触碰 |

约束：栈采集**只在告警 episode 内**发生（`episode.fired` 早退之后），
不是每 tick 抓一次。所有缓冲固定上界（64 帧静态数组）。

## 7. 验证

```bash
cargo test -p shadow-debug                                    # 含 live e2e
cargo clippy -p shadow-debug --all-targets
agent-spec lifecycle --code . specs/generated/shadow-debug.spec.md
```

`tests/spin_e2e.rs` 是真燃烧线程的端到端：检测 → 按名归因 → bundle 含栈 →
栈能被 `parse_coordinates` 原样读回。

## 8. 已知限制

- **macOS / Windows 的采集实现只用 `cargo check --target` 验证过**，没有真机运行
  （完整构建被 `ring` 的交叉 C 编译器挡住）。类型正确性已证，行为正确性未证。
- **msvc 的 PDB 路径未验证**：需要装 `llvm-symbolizer` 的 Windows 机器。
  缺工具时的降级行为已测（诚实报 unresolved）。
- 阶段标记只覆盖自埋标记的循环（watcher 的 debounce/flush），不覆盖任意帧；
  任意帧要靠栈。
- 采集信号被目标线程**阻塞**时（该线程 mask 掉了它）捕获会超时返回 `None`。
