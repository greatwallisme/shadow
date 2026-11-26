# 调试与自观测

shadow 的"调试"分两半，两者都由 `[debug]` 段控制：

- **发射机制**：任何 crate 怎么报一行调试（`provider_request` / `retry_backoff` /
  `cache_usage` …）。
- **进程自观测**：单核跑满、内存持续上涨、崩溃取证。

全部产物都是**本地文件**，不向外发送。

## 1. 产物在哪

```
<项目>/.shadow/debug/
├── events.jsonl      调试事件（8 MiB 轮转，先改名再开新文件）
├── metrics/          metrics JSONL（按天 GC）
├── incidents/        incident bundle（FIFO 保留上界）
└── logs/             日志环的快照
```

项目目录不可写时**不写入磁盘**，提示一次后继续运行（不改道别的目录）。
`[debug] dir` 是安全键：项目层不得指向项目之外。

## 2. 档位

`[debug] level`：

| 档位 | 行为 |
| --- | --- |
| `off` | 全部发射关闭，机制也不装 |
| `silent` | 机制装配但**不发送**（默认）——采样与检测在跑，事件不落盘 |
| `trace` | 每个决策点一行 |
| `verbose` | trace 之外附加物理载荷摘要 |

`--debug` 命令行旗标只能把档位**提升到 `trace`**，不能提高或降低到 `verbose`，
也不能在 `off` 之上关掉。

## 3. 采纳方式：三种读面

### 3.1 `/debug` 面板（会话内）

`/debug`（别名 `/status`）打开面板，内容包括缓存命中率、破缓存归因、当前配置摘要、
hook / skill 状态段、资源状态段、最近的调试行。

### 3.2 `shadow stats`（命令行，读 metrics）

```bash
shadow stats                      # 最近的 metrics
shadow stats --last 5             # 最近 5 个文件
shadow stats --session <id>       # 限定某个会话
shadow stats --dir <dir>          # 换产物根
```

### 3.3 `shadow doctor`（健康检查 + incident）

```bash
shadow doctor                     # 环境与配置健康检查（含 default provider）
shadow doctor --dir <dir>         # 看指定产物根下的 incident
shadow doctor symbols             # 读 bundle 的 crash.txt，把 module+0xoffset 还原成函数名
shadow doctor symbols [--bundle DIR] [--binary PATH] [--dir DIR]
```

## 4. 自观测的四条规则

默认采样间隔 1000 ms，环容量 1800（约 30 分钟）：

| 规则 | 判据 | 可调键 |
| --- | --- | --- |
| `spin_suspected` | 热线程 + 心跳停滞（毫秒时钟、进度锚定） | `stall_cpu_milli_pct`（默认 50000 = 半核）、`stall_secs`（10） |
| `cpu_sustained` | 窗口均值超阈值（不要求停滞） | `cpu_sustained_secs`（30） |
| `memory_growth` | 斜率 + 最小可信跨度 | `rss_growth_mb_per_min`（50） |
| `loop_lag` | 事件循环卡顿 | `loop_lag_ms`（500） |

告警时若 `capture_stacks = true`（默认开），会**先武装信号处理**再向热线程投递信号抓栈
——handler 只做 `trace_unsynchronized` 写定长数组。Linux 用 `SIGRTMIN`，macOS 用
`SIGUSR1`；未认领的投递回原 handler。

## 5. incident bundle 与崩溃取证

一个 incident bundle 目录含 `meta.json` / `samples.jsonl` / `threads.txt` /
`traces.log`（崩溃时另有 `crash.txt`）。FIFO 保留上界由 `incidents_keep`（20）控制。

- **手动触发**：向进程发 `SIGUSR2`（unix 平台门控）。
- **panic 自动取证**：崩溃钩子写 `module+0xoffset` 形式的帧——不是
  `{Backtrace:?}`，因为 strip 产物上后者渲染出空栈。bundle 同时带上 samples /
  threads / logs / session_id，所以崩溃现场是可还原的。
- **离线符号化**：`shadow doctor symbols` 把偏移还原成函数名与行号。PIE / PE 的重定位
  都在这一步处理，Windows 的偏移是 RVA、按 `ImageBase` rebase。
  **前提**：要有一个带行表（未 strip）的同一次构建产物——release 产物是 strip 的，所以
  崩溃现场只记 `module+0xoffset`。这个产物用专门的 profile 构建：

  ```bash
  cargo build --profile symbolized -p shadow-cli
  ```

  然后把 `--binary` 指向它（或让 `doctor symbols` 按默认路径找到它）。没有带行表的产物时
  符号化只能还原到模块粒度，这是设计上的取舍（不为诊断把每个 release 产物都留一份符号）。

## 6. 日志环

`ring_logs`（2048 行）与 `ring_samples`（1800 个采样）是 incident bundle 携带的样本。
`metrics_keep_days`（7）控制 metrics 文件的保留天数，`shadow gc` 也会清过期会话与孤儿
checkpoint blob。

## 7. 排查一条具体的心路

**"它 CPU 跑满了"**：

```bash
shadow stats --last 3            # 看 cpu 曲线与峰值
shadow doctor                    # 看有没有 incident
ls .shadow/debug/incidents/      # 有 bundle 就进去看 samples 与 threads
shadow doctor symbols            # 有栈就符号化
```

如果 `stats` 显示 CPU 只在某个相位高（phase 标签跟随回合边界），那不是自旋；如果
`incidents/` 里有 `spin_suspected`，就该看抓到的热线程栈。

**"它内存一直涨"**：

看 `metrics` 的 RSS 曲线与 `memory_growth` 告警。增长斜率告警只在"最小可信跨度"满足
时才发，所以单次抖动不会误报。

## 8. 调试行的脱敏

`agent.debug` 通知与 `events.jsonl` 里的消息**按字段名脱敏**：命中敏感键清单的字段
（键名与值）被整体剔除。这**不扫描正文文本**——你粘贴进对话的凭证不在字段级剔除范围
内。所以不要把密钥贴进提示里。

## 9. 与 Web UI 的关系

`serve` 必须把同一个 sink 装上 provider / tool context / loop / store，否则
`/ws/debug` 只有 sandbox 与采样器行。Web UI 的调试面板读的就是这条通道，鉴权与
`/ws` 同级（调试行可能含模型名、工具名、路径）。

## 10. 已知边界

- 采集面在 Linux 最全（`/proc` 含每线程归因）；macOS 与 Windows 是进程级最小面，
  缺失字段以 `Option` 降级。
- `capture_stacks = false` 时，抓栈请求会被拒绝而不是静默忽略。
- 事件循环卡顿的检测只在事件循环真的在等时有效——长时间同步计算不会被它发现，
  那类问题要看 `cpu_sustained`。
