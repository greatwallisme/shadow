spec: capability
name: "shadow-debug"
tags: [capability]
satisfies: [REQ-SHADOW-DEBUG]
---
## 意图

调试机制的唯一定义点（REQ-SHADOW-DEBUG），分两半，共用一份词汇与一个落盘根：

**发射面**——`DebugSink`（一个 trait：`level` + `emit`）、`DebugReport`（各模块自有的报告结构）、
`DebugEvent`（一条行的类型）、`emit_if_armed`（唯一调用形状）。这一半存在的理由只有一个：
**新模块要能自己接上调试**。入口若长在业务 crate 上（历史形态：`AgentLoop` 的 `pub(crate)` 方法），
`shadow-lua` / `shadow-lsp` / `shadow-sandbox` / `shadow-memory` / `shadow-mcp` / `shadow-skills` /
`shadow-hooks` / `shadow-ide` / `shadow-daemon` 九个 crate 就一个发射点也没有——不是没人想写，
是接了也够不到。本 crate 在依赖图底部，所以「取 sink + 定义报告 + 一行发射」不需要改
`shadow-core`、`shadow-protocol` 或本 crate。

**惰性**是发射面的硬性质：`emit_if_armed` 的构造闭包在档位不发射时**不执行**。没有这一条，
插桩只能放在冷路径，而「哪个工具慢」这类问题恰恰在热路径上。

**进程自观测**——采样 → 四条规则判定 → 尸检 bundle / metrics JSONL / crash 文件。
要解决的是「单核 100%、RSS 从 84 MB 涨到 2.49 GB」这类问题可复现、可定位。

四条规则，词表单源在 `shadow-protocol::RESOURCE_ALERT_KINDS`：`spin_suspected`（热 CPU **且** 事件
心跳停滞）、`cpu_sustained`（窗口内平均高 CPU，**不要求**心跳停滞——诚实的高负载同样是问题）、
`memory_growth`（斜率，需要最小可信跨度：两点就可能因预热差出兆字节）、`loop_lag`。每类 episode
单次触发、恢复后重新武装。判定用毫秒时钟并按「最后进度」锚定停滞起点：整秒比较会让真实
`Utc::now()` 节拍永远差一秒，实测 400 轮 0 次触发；抖动节拍也不得依赖采样周期整除。

归因链才是重点。Linux 读 `/proc/self/task/*` 拿每线程 CPU；`comm` **不是**身份（裸
`std::thread::spawn` 继承进程名，事故 bundle 里三行都叫 `shadow`，被误读成主循环），所以每行带
tid，未命名线程落 `unnamed` 桶。热线程栈经信号投递到**目标**线程（handler 只许
`trace_unsynchronized` 写定长数组，不得分配/加锁/格式化；未武装时发 RT 信号会按 `SIG_DFL` 杀进程，
所以捕获必须先武装），帧记 `module+0xoffset` 而非 PIE 绝对地址（进程退出即失效），符号化严格离线；
`<no module>` 帧永不按可执行文件解析——实测 `0x1000` 在二进制里恰好是个真函数，猜一个模块会给出
可信而错的符号名。macOS / Windows 的读取实现只做过 `cargo check --target`，能力边界在场景注释里
逐条标明，不得被读作已在真机验证。

硬不变量：观测者不得成为被观测者——所有缓冲固定上界、采样默认 1 s、单核 ≤4% / RSS ≤60 MB；
纯本地零外发，不自产会话事件（`AlertRecord` 经本 crate 的 sink 落到调试事件日志与 incident
bundle，会话重放看不到告警）；缺失值用 `None` 而非零（零会读作「有 watcher 且空闲」「这些段是
空的」这类另一个事实）。

**一个落盘根**：项目的 `.shadow/debug/` 下的 `events.jsonl`、`metrics/`、`incidents/`、`logs/`。
历史形态是用户级 `~/.shadow/diagnostics/`——两个项目同时跑会把 metrics 混进一个家目录，而项目的
取证也不在项目里。项目目录不可写时不落盘、只提示一次、进程继续（不偷偷改写用户目录）。

**告警与普通调试行同源**：`AlertRecord` 实现 `DebugReport`，于是「采样发现自旋」与「某个工具
跑了 8 秒」在同一种行里，面板与文件同一段渲染。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-debug/**：src/{sink,event,home,sampler,detect,incident,metrics,ring,logring,hot_stack,symbolize,pe,panic_hook,lib}.rs 与 tests/{idle_e2e,spin_e2e}.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁绕过 `shadow-protocol` 自建 metrics wire schema 或 `RESOURCE_ALERT_*` 词表/脱敏规则
- 禁在信号 handler 里分配、加锁或格式化（只许 `trace_unsynchronized` 写定长数组）
- 禁占用 `SIGUSR2`（手动事故面已注册）或 `SIGTERM`/`SIGINT`/`SIGHUP`/`SIGSEGV` 作捕获信号
- 禁未武装时发送捕获信号（RT 信号走 `SIG_DFL` 会直接终止进程）
- 禁把 `<no module>` 帧按可执行文件解析（会输出可信而错误的符号名）
- 禁畸形/截断的 PE 头返回猜测的 `ImageBase`（宁可不 rebase 也不能按错值 rebase）
- 禁用 Mach absolute time 当纳秒读（Apple Silicon 上低报约 41 倍）
- 禁告警入会话事件流；禁把 `AlertRecord` 写进会话重放可见的位置
- 禁对未命名辅助线程用 `comm` 当身份（裸 `std::thread::spawn` 继承进程名，会伪装成主循环）
- 禁在 `shadow-debug` 之外的 crate 自建 sink 实现或 debug 事件类型（发射面单源）
- 禁业务 crate 用别的方式发射调试行：不自建 `println!`/`eprintln!`，也不拿 `tracing` 扮演
  debug（那是日志面，`log_level` 与 `level` 是两条面，混用会让面板看不到）
- 禁给纯函数 crate（`shadow-sanitize` / `shadow-frontmatter` / `shadow-ssh` / `shadow-vault` /
  `shadow-skills`）加 sink 参数：无状态、无耗时、无决策，需要时由**调用方**测量
- 禁把调试产物写到用户级目录，也禁在项目目录不可写时静默改道

## 完成条件

### Rule: diag-sampler — 资源采样

场景: Linux 采样字段齐全 等 6 项见证
  标签: critical
  测试:
    过滤: test_sampler_snapshot_populated_linux
    过滤: test_proc_stat_parse_fixture
    过滤: test_proc_status_parse_fixture
    过滤: test_cpu_milli_pct_math
    过滤: test_per_thread_cpu_attribution
    过滤: test_hot_threads_carry_tid_identity
    层级: 单元
  假设 Linux 采样字段齐全：Linux 平台运行中的进程；proc stat 解析夹具：静态 `/proc/self/stat` 夹具（comm 含空格）与无括号的畸形文本；proc status 解析夹具：静态 `/proc/self/status` 夹具与无键文本；CPU 毫核百分比数学：计数器差值与墙钟间隔；每线程归因：两帧 task/*/stat 合成数据；热线程携带 tid 身份：多个不同线程的 `comm` 相同（裸 `std::thread::spawn` 从进程继承名字）
  当 Linux 采样字段齐全：执行一次采样；proc stat 解析夹具：解析 utime/stime 与 comm；proc status 解析夹具：解析；CPU 毫核百分比数学：计算 CPU 毫核百分比；每线程归因：计算差分；热线程携带 tid 身份：采样热线程
  那么 以下各条同时成立：
    - Linux 采样字段齐全：RSS > 0、VMS ≥ RSS、线程数 ≥ 1 且 fd 数 ≥ 3
    - proc stat 解析夹具：字段按位对应、最后反括号切分使带空格 comm 仍解析；畸形输入返回 None 不 panic
    - proc status 解析夹具：RSS/VMS/线程数逐一对应；无键文本三段全 None
    - CPU 毫核百分比数学：半核 = 50000、满核 = 100000；缺计数器/零墙钟/计数器回绕一律钳为零
    - 每线程归因：输出按 CPU 降序的线程归因表且线程名来自 comm；无 per-thread 面时归因为空而非报错
    - 热线程携带 tid 身份：每行携带 `tid` 使它们可区分——`comm` 不是身份：事故 bundle 里三行都叫 `shadow`，被误读成主循环

场景: 未命名桶吃掉 comm 碰撞 等 4 项见证
  测试:
    过滤: test_thread_roles_separate_the_unnamed_bucket
    过滤: test_thread_roles_reach_the_sample
    过滤: test_sampler_partial_fields_degrade
    过滤: test_sampler_self_cost_below_budget
    层级: 单元
  假设 未命名桶吃掉 comm 碰撞：一个未命名辅助线程烧满一核，其 `comm` 等于进程名；平台降级：只提供 RSS 的后端（非 Linux 最小面）；采样自身开销达标：Linux 平台
  当 未命名桶吃掉 comm 碰撞：按角色分组统计 CPU；平台降级：执行采样；采样自身开销达标：连续执行 1000 次完整读取（status + stat + fd walk + task walk）
  那么 以下各条同时成立：
    - 未命名桶吃掉 comm 碰撞：该线程落入 `unnamed` 桶而非伪装成主循环（"unnamed 组 100%"立刻可见）
    - 角色分拆真的进入样本：第二次采样（有基线）的 `thread_roles` 必须是 `Some` 且分桶数值对得上——
      纯函数 `thread_roles()` 全绿也说明不了这条：`compute` 曾把上次读数 `take()` 掉再查一次，
      于是每一帧的角色分拆都是 `None`，metrics 与 incident bundle 里从来没有每角色 CPU
    - 平台降级：记录照常产出，缺失字段为 None/零（fds None、hot_threads 空、无基线时 CPU 为零）
    - 采样自身开销达标：总耗时低于 2 s（2 ms/次预算）且采样器不得成为热线程

### Rule: diag-ring — 有界缓冲与 lag 探针

场景: 采样 ring 上界 等 4 项见证
  测试:
    过滤: test_ring_buffer_cap
    过滤: test_ring_window_by_timestamp
    过滤: test_ring_trace_layer_captures
    过滤: test_loop_lag_probe_math
    层级: 单元
  假设 采样 ring 上界：容量 3600 的 ring；ring 按时间戳取窗：环形缓冲依次写入 10 条时间戳递增的样本；日志 ring 捕获：已安装 ring tracing layer（容量 4）；lag 探针：期望唤醒时刻与实际唤醒时刻
  当 采样 ring 上界：连续写入 10000 条；ring 按时间戳取窗：按跨度取窗；日志 ring 捕获：产生 6 条 WARN 事件；lag 探针：计算 lag
  那么 以下各条同时成立：
    - 采样 ring 上界：只保留最近 3600 条且次序最旧在前
    - ring 按时间戳取窗：窗口含边界（跨度 3 s → 4 条），首条是被切的边界样本
    - 日志 ring 捕获：仅保留最近 4 条，每条含级别、目标模块与结构化字段，最旧保留项与最新项各自对得上
    - lag 探针：准确唤醒为零、差值毫秒数正确且负值钳为零

### Rule: diag-detect — 规则检测

栈采集是进程级副作用（向热线程投信号）。`debug.capture_stacks = false` 是操作者拒绝它：
旗标必须真的关掉 `capture_hot_stack`，handler 也不得安装——一个被解析却从不被查询的开关
是在说谎。

场景: 栈采集开关 等 2 项见证
  测试:
    过滤: test_capture_stacks_defaults_on
    过滤: test_spawn_publishes_the_capture_switch
    层级: 单元
  假设 默认值：`DiagConfig::new`；开关关/开：`spawn_with_sink` 分别以 `capture_stacks=false` 与默认值装配
  当 默认值：读取；开关关/开：采样器启动后读旗标
  那么 以下各条同时成立：
    - 默认值：捕获默认开启（未配置即武装）
    - 开关关/开：关时旗标为假（`capture_hot_stack` 直接返回 None），默认时为真——配置值必须到达判定点

场景: 自旋判定 等 6 项见证
  标签: critical
  测试:
    过滤: test_detector_spin_suspected
    过滤: test_detector_spin_requires_stagnant_heartbeat
    过滤: test_detector_spin_resets_on_progress_inside_the_run
    过滤: test_detector_spin_fires_on_jittered_cadence
    过滤: test_detector_cpu_sustained_while_progressing
    过滤: test_detector_cpu_sustained_ignores_short_bursts
    层级: 单元
  假设 自旋判定：单核 CPU 持续超阈值且心跳计数停滞的样本窗；自旋要求心跳停滞：热 CPU 但事件心跳持续推进的样本窗；自旋在热段内出现进度即重置：15 个热样本的连续段，最后进度发生在段内第 11 个样本；抖动节拍上的自旋仍触发：15 个热样本落在抖动 1 s 节拍上（覆盖 >10 s，但无两样本恰好相隔停滞窗）；持续高 CPU 判定不要求心跳停滞：尾部 cpu_sustained_secs 窗口内平均 CPU 超阈值且事件心跳持续推进的样本窗；短时突发不触发持续高 CPU：窗口内前数秒满核、其余空闲、平均低于阈值的样本窗
  当 自旋判定：检测器评估；自旋要求心跳停滞：检测器评估；自旋在热段内出现进度即重置：检测器评估；抖动节拍上的自旋仍触发：检测器评估；持续高 CPU 判定不要求心跳停滞：检测器评估两次；短时突发不触发持续高 CPU：检测器评估
  那么 以下各条同时成立：
    - 自旋判定：产出 spin_suspected 判定并附最热线程名与持续时长
    - 自旋要求心跳停滞：无自旋判定——诚实的高负载不算自旋
    - 自旋在热段内出现进度即重置：停滞只从最后进度起算（3 s < 10 s 预算），不产出自旋判定
    - 抖动节拍上的自旋仍触发：仍产出恰好一条判定且持续时长 ≥ 10 s——判定不得依赖采样周期整除
    - 持续高 CPU 判定不要求心跳停滞：首次恰产出一条 cpu_sustained 判定并附 CPU 读数、最热线程名与 ≥窗口时长；同一持续段第二次评估不再产出
    - 短时突发不触发持续高 CPU：无任何判定产出

场景: 持续高 CPU 窗口超过 60 秒时仍可触发 等 6 项见证
  测试:
    过滤: test_cpu_sustained_beyond_60s_fires_through_sampler_window
    过滤: test_cpu_sustained_fires_on_non_periodic_timestamps
    过滤: test_cpu_sustained_still_ignores_a_short_window
    过滤: test_detector_rearm_after_recovery
    过滤: test_detector_memory_growth
    过滤: test_memory_growth_needs_minimum_window
    层级: 单元
  假设 持续高 CPU 窗口超过 60 秒时仍可触发：cpu_sustained_secs 配为 120、采样环持续满核样本且节拍带抖动；非周期时间戳上的持续高 CPU：64 轮各 90 个样本，样本间亚秒偏移由 LCG 抖动产生、无重复周期；短于规则跨度的热段仍不触发：20 个样本按 1 s 节拍构成 19 s 热段（规则跨度为 30 s）；恢复后重新武装：先热段（触发一条）、再平静段（无判定）、再热段；内存增长判定：RSS 一分钟内增长 100 MiB（斜率超预算）；内存斜率需要最小窗口：两个采样点之间的覆盖跨度短于 `MIN_GROWTH_WINDOW_SECS`
  当 持续高 CPU 窗口超过 60 秒时仍可触发：按采样器实际交给检测器的窗口跨度评估；非周期时间戳上的持续高 CPU：每轮从采样环取窗评估；短于规则跨度的热段仍不触发：检测器评估；恢复后重新武装：逐段评估；内存增长判定：检测器评估；内存斜率需要最小窗口：判定内存增长
  那么 以下各条同时成立：
    - 持续高 CPU 窗口超过 60 秒时仍可触发：产出 cpu_sustained 判定（窗口跨度不小于该配置值）
    - 非周期时间戳上的持续高 CPU：每轮都产出 cpu_sustained——覆盖门槛不得按整秒比较（旧形在真实 `Utc::now()` 节拍下永远差一秒，400 轮实测 0 次触发）
    - 短于规则跨度的热段仍不触发：无 cpu_sustained 判定——跨度容差不得变成免费通行证
    - 恢复后重新武装：平静段清空 episode，第三段重新触发恰好一条
    - 内存增长判定：产出 memory_growth 判定并附斜率
    - 内存斜率需要最小窗口：不告警——两采样可因预热（arena 建立、首请求缓冲）差出兆字节

场景: 内存增长判定携带 CPU 且具滞回 等 3 项见证
  标签: critical
  测试:
    过滤: test_detector_memory_alert_carries_cpu_and_hysteresis
    过滤: test_detector_loop_lag
    过滤: test_detector_idle_no_false_positive
    层级: 单元
  假设 内存增长判定携带 CPU 且具滞回：RSS 持续爬升后斜率短暂回落、再小幅增长、最后越过再触发步长；loop lag 判定：loop lag 超阈值的样本窗；空闲无误报：空闲稳态样本序列（低 CPU、RSS 平稳、小 lag、心跳在走）
  当 内存增长判定携带 CPU 且具滞回：检测器逐段评估；loop lag 判定：检测器评估；空闲无误报：检测器评估
  那么 以下各条同时成立：
    - 内存增长判定携带 CPU 且具滞回：首段产出的 memory_growth 判定附 CPU 读数与最热线程名；短暂回落与随后小幅增长均不再产出；越过再触发步长后恰再产出一条
    - loop lag 判定：产出 loop_lag 判定且持续时长取最新样本的 lag 值
    - 空闲无误报：无任何判定产出且告警窗不活跃

### Rule: diag-incident — 尸检 bundle

场景: bundle 目录布局 等 6 项见证
  标签: critical
  测试:
    过滤: test_incident_bundle_layout
    过滤: test_incident_meta_redacted
    过滤: test_reason_sanitized
    过滤: test_incident_keep_cap
    过滤: test_log_ring_feeds_bundle
    过滤: test_diagnostics_follow_the_host_session_switch
    层级: 单元
  假设 bundle 目录布局：一次触发的 incident（带样本、线程表、日志、配置快照与会话上下文）；meta 脱敏：配置快照含凭据类叶子；原因名净化：原因串含分隔符（`a/b c.d`）或本身就是合法词（`spin_suspected`）；保留上界：incidents 目录已有 6 个 bundle、保留数为 3；日志 ring 入 bundle：一个容量 8 的 LogRing 写入一条 WARN 行；诊断跟随宿主当前会话：诊断以宿主会话单元启动于会话 first，随后单元被改指向 resumed
  当 bundle 目录布局：检查产物目录；meta 脱敏：写 meta.json；原因名净化：净化原因名；保留上界：写入新 incident；日志 ring 入 bundle：取出行文；诊断跟随宿主当前会话：采样器下一个 tick 跟随会话并写一次 incident
  那么 以下各条同时成立：
    - bundle 目录布局：存在 meta.json/samples.jsonl/threads.txt/traces.log 且目录名含原因与 pid； meta 记 reason/config_snapshot/session_id/uptime_secs，samples 逐行对应、threads 含归因行
    - meta 脱敏：敏感值经 protocol redaction 单源替换、密文原文不出现
    - 原因名净化：非安全字符一律换 `_`（`a_b_c_d`），合法词原样保留
    - 保留上界：最旧目录被清理、写入后总数恰为 3
    - 日志 ring 入 bundle：该行逐字进 traces.log 流程
    - 诊断跟随宿主当前会话：metrics 文件以 resumed 重新打开，incident 的 meta.json 记 session_id 为 resumed

场景: 会话跟随的重开失败不标记已绑定、下个 tick 重试 等 3 项见证
  测试:
    过滤: test_failed_session_follow_is_retried
    过滤: test_failed_initial_metrics_open_is_retried
    过滤: test_repeated_session_switch_failure_is_counted
    层级: 单元
  假设 会话跟随的重开失败不标记已绑定、下个 tick 重试：目标 metrics 文件名被目录占位致重开失败，宿主会话单元已改指向 resumed；首次打开失败不占用绑定：启动会话的 metrics 路径被目录占位致首次打开失败；反复切换失败持续计数：目标会话 metrics 路径被永久占位，切换连续失败三次
  当 会话跟随的重开失败不标记已绑定、下个 tick 重试：采样器跟随会话两次（第二次前移除占位）；首次打开失败不占用绑定：装配后用同一会话名重试跟随；反复切换失败持续计数：每次跟随都失败
  那么 以下各条同时成立：
    - 会话跟随的重开失败不标记已绑定、下个 tick 重试：第一次后绑定仍为旧会话，第二次后绑定为 resumed 且文件已建
    - 首次打开失败不占用绑定：首次装配后绑定为空（不是自称已绑定），移除占位后下一次跟随成功绑定并建文件—— 绑定必须描述「实际已打开」的东西
    - 反复切换失败持续计数：失败计数逐次增长到 3（告警被节流，计数不节流），绑定仍指向实际在写的旧会话

### Rule: diag-metrics-log — 落盘

场景: 写读 roundtrip 等 6 项见证
  测试:
    过滤: test_metrics_log_writer_roundtrip
    过滤: test_metrics_log_rotation_cap
    过滤: test_blocked_rotation_keeps_the_live_inode
    过滤: test_metrics_log_throttle_flush
    过滤: test_metrics_revisited_session_keeps_one_header
    过滤: test_partial_header_fragment_is_repaired_not_appended_to
    层级: 单元
  假设 写读 roundtrip：metrics 写入器与临时目录；轮转有界：持续写入超过单文件上界；轮转受阻不得吞掉活 inode：活 inode 已被改名为 `.1`、写入量越过上界且轮转被标记受阻（磁盘满形态）；常规节流告警逐样本：常规窗口 10 个样本与告警窗口 3 个样本；同一进程内重访会话不产生第二个头行：会话依次为 A、B、A 各打开写者并各写一个样本；半截头行被修复而非续写：metrics 文件只剩一段被崩溃截断的头行片段
  当 写读 roundtrip：写 header 与若干样本后读取；轮转有界：写盘；轮转受阻不得吞掉活 inode：继续追加 4 个样本；常规节流告警逐样本：落盘；同一进程内重访会话不产生第二个头行：读取 A 的 metrics 文件；半截头行被修复而非续写：打开写入器并写样本
  那么 以下各条同时成立：
    - 写读 roundtrip：首行为 protocol schema header 且每行样本可解析逐字段相等
    - 轮转有界：发生轮转且文件总数（含代数文件）不超上界
    - 轮转受阻不得吞掉活 inode：不再推进级联（不产 `.2`、不删 `.2`），4 个样本全部落在活 inode 里
    - 常规节流告警逐样本：常规窗口每 5 个写一次（10 个里 2 条）、告警窗口逐样本写（3 条），合计 5 条记录
    - 同一进程内重访会话不产生第二个头行：恰有一个头行，且两次访问的样本均在该头行之下
    - 半截头行被修复而非续写：片段被真头行替换（首行可解析为 header）、旧片段不复存在

### Rule: diag-panic — panic 捕获

场景: crash 文件 等 2 项见证
  标签: critical
  测试:
    过滤: test_panic_hook_writes_crash_file
    过滤: test_panic_hook_chains_previous
    层级: 单元
  假设 crash 文件：已安装 panic hook；链回原 hook：安装前存在默认 hook
  当 crash 文件：发生受控 panic；链回原 hook：受控 panic 发生
  那么 以下各条同时成立：
    - crash 文件：incidents 下出现含 backtrace 地址与 panic 信息的 crash 文件
    - 链回原 hook：原 hook 仍被调用且终态恢复路径不受影响

### Rule: diag-hot-stack — 热线程栈采集

场景: 捕获的是目标线程的栈而非调用者的 等 6 项见证
  测试:
    过滤: test_capture_lands_on_the_target_thread_not_the_caller
    过滤: test_capture_of_the_calling_thread_yields_frames
    过滤: test_captured_stack_render_reports_truncation
    过滤: test_captured_stack_render_reports_empty
    过滤: test_captured_stack_render_includes_every_frame
    过滤: test_module_offset_is_stable_across_runs
    层级: 单元
  假设 捕获的是目标线程的栈而非调用者的：一个在自旋线程；并发捕获不互相覆盖：两个测试线程各自捕获自己的栈；帧预算给出截断标记：一次走到 64 帧上限仍未结束的 walk；空捕获显式说空：一次没拿到任何帧的捕获；渲染含每一帧地址：两个同模块函数地址与一个无模块地址的栈；栈帧记模块相对偏移而非运行时绝对地址：一个 PIE 二进制里的已知函数
  当 捕获的是目标线程的栈而非调用者的：从另一个线程按 tid 捕获它的栈；并发捕获不互相覆盖：两次捕获并发进行；帧预算给出截断标记：渲染该栈；空捕获显式说空：渲染该栈；渲染含每一帧地址：渲染该栈；栈帧记模块相对偏移而非运行时绝对地址：解析它所属模块并计算 `address - module_base`
  那么 以下各条同时成立：
    - 捕获的是目标线程的栈而非调用者的：处理器记录的自身 tid 等于**目标** tid，不等于调用者——处理器运行在 被信号打断的线程上，故 unwind 的是目标栈。断言用 tid 而非符号名： 符号断言不可靠（编译期把标记循环内联掉后，测试会因与线程无关的原因失败， 实测抖动约 1/16）；回退验证：把 `tgkill` 目标改成调用者，3/3 次精确变红
    - 并发捕获不互相覆盖：各自拿到自己的帧——帧数组是进程级单槽，故捕获侧以 mutex 串行化 （处理器永不触碰该 mutex，故自捕获不会死锁；回退验证：去掉锁， 3 次运行出现 1 次失败）
    - 帧预算给出截断标记：文本明写 `truncated at 64 frames`——截断的栈不得被读作完整栈
    - 空捕获显式说空：文本明写 `(no frames captured)`——空白块会被读作"栈干净"
    - 渲染含每一帧地址：三行齐全、两函数偏移可区分、无模块者写作 `<no module>+0x1000` （不得因取名失败而丢帧）且完整栈不带截断标记
    - 栈帧记模块相对偏移而非运行时绝对地址：偏移落在模块内部、且同一函数两次解析一致；二进制是 PIE，同一函数 三次运行的绝对地址分别是 `0x55f2c3e2ff30` / `0x55c2ba837f30` / `0x55a814100f30`，只记绝对地址的 bundle 在进程退出后无法定位

场景: 渲染给出模块相对偏移 等 7 项见证
  测试:
    过滤: test_render_reports_module_relative_offsets
    过滤: test_unarmed_capture_refuses_instead_of_sending
    过滤: test_arming_is_the_precondition_for_capture
    过滤: test_capture_signal_is_not_one_the_harness_owns
    过滤: test_capture_does_not_take_over_a_foreign_signal
    层级: 单元
  假设 渲染给出模块相对偏移：一帧真实代码地址；未武装的捕获拒绝发送：进程尚未武装栈采集 handler；武装是捕获的显式前置：安装捕获 handler 之后的进程；捕获信号不得是 harness 已占用的信号：当前进程的捕获信号；安装不得接管他人信号：测试二进制启动时 SIGUSR2 为 SIG_DFL；macOS 每线程 CPU 归因：macOS 后端经 `task_threads` + `thread_info(THREAD_BASIC_INFO)` 读取每线程
  当 渲染给出模块相对偏移：渲染栈；未武装的捕获拒绝发送：请求按 tid 捕获栈；武装是捕获的显式前置：请求按 tid 捕获栈；捕获信号不得是 harness 已占用的信号：与已知占用的信号比对；安装不得接管他人信号：安装捕获 handler；macOS 每线程 CPU 归因：差分计算热线程
  那么 以下各条同时成立：
    - 渲染给出模块相对偏移：每行带 `module+0xoffset`，裸运行时地址不是唯一坐标
    - 未武装的捕获拒绝发送：返回 None 且一个信号都不发——未武装时发 RT 信号按 `SIG_DFL` 会终止进程 （实测：测试二进制以 `signal: 34` 死亡）。若别的测试已武装，本测试按序言放弃断言
    - 武装是捕获的显式前置：`is_armed()` 为真且捕获成功返回帧——「必须先武装」是显式前置，不再有惰性安装
    - 捕获信号不得是 harness 已占用的信号：捕获信号既不是 SIGUSR2（手动事故面），也不是 SIGTERM/SIGINT/SIGHUP/SIGSEGV
    - 安装不得接管他人信号：SIGUSR2 的处置前后完全一致，且捕获信号自己的 handler 不挂在 SIGUSR2 上。 进程级共享状态（pending 标志、帧数组）刻意不断言：测试并行运行时另一测试的 在飞捕获会合法地占用它（断言它会 30 次里失败 1 次）
    - macOS 每线程 CPU 归因：线程以 Mach 端口 id 区分（`comm` 会碰撞，端口 id 不会）；时间源是 `time_value_t`（秒+微秒），不是 Mach absolute ticks——后者在 Apple Silicon 上读成 ns 会低报约 41 倍。端口权与数组每次采样都释放，1 s 节奏下不泄漏 <!-- 验证边界：选择器钉的是三平台共用的差分数学（`hot_threads` 喂 `RawThread`）。 macOS 读取面本身只做过 `cargo check --target aarch64-apple-darwin`（1.96 工具链），未在真机执行——完整构建被 `ring` 的 C 交叉编译器挡住。本场景 不得被读作「macOS 行为已验证」。 -->
    - Windows 每线程 CPU 归因：Windows 后端经 `CreateToolhelp32Snapshot`（全系统枚举，按 `th32OwnerProcessID` 收窄）+ `OpenThread` + `GetThreadTimes` 读取每线程；kernel 与 user 时间求和，形状与 Linux 的 `utime + stime` 一致；每个 OpenThread 句柄在所有路径上关闭；线程名取自 `GetThreadDescription`（Rust std 的 `thread::Builder::name` 会设置它），无名线程回落到 tid。<!-- 验证边界：选择器钉的是三平台共用的差分数学（`hot_threads` 喂 `RawThread`）；Windows 读取面只做过 `cargo check --target x86_64-pc-windows-gnu`，未在真机执行——本场景不得被读作「Windows 行为已验证」。 -->


### Rule: diag-symbolize — 离线符号化

场景: 两种渲染形态都能被离线符号化器解析 等 6 项见证
  测试:
    过滤: test_stripped_shape_without_brackets_is_parsed
    过滤: test_parse_coordinates_reads_every_frame
    过滤: test_parse_coordinates_ignores_bundles_without_offsets
    过滤: test_parse_coordinates_survives_absent_stack_section
    过滤: test_render_symbolized_explains_an_empty_bundle
    过滤: test_unknown_module_is_never_resolved_against_the_executable
    层级: 单元
  假设 两种渲染形态都能被离线符号化器解析：剥离构建的形态（无符号，故只有 `#N  module+0xOFFSET`，无方括号）；逐帧坐标全部读回：一个含三帧的 hot stack 块（可执行文件、系统库、无模块各一）；旧 bundle 无坐标时明确空结果：只记裸地址的旧 bundle；缺 stack 段时返回空：空文本或只有告警键值的 bundle；无坐标 bundle 的渲染给出解释：一段不含 `module+0xoffset` 的文本；无模块者不得对可执行文件解析：一帧写作 `<no module>+0x1000`
  当 两种渲染形态都能被离线符号化器解析：解析坐标；逐帧坐标全部读回：解析坐标；旧 bundle 无坐标时明确空结果：解析坐标；缺 stack 段时返回空：解析坐标；无坐标 bundle 的渲染给出解释：渲染符号化报告；无模块者不得对可执行文件解析：用可执行文件作符号源
  那么 以下各条同时成立：
    - 两种渲染形态都能被离线符号化器解析：两种形态都取出 module 与 offset——剥离形态正是离线路径存在的理由， 漏掉它等于在最需要的地方失效
    - 逐帧坐标全部读回：每帧一条坐标，module 与 offset 逐字段对应
    - 旧 bundle 无坐标时明确空结果：返回空列表而非报错，并由渲染说明「无 `module+0xoffset` 坐标」
    - 缺 stack 段时返回空：返回空列表，不 panic
    - 无坐标 bundle 的渲染给出解释：文本明写 `no \`module+0xoffset\` coordinates found`——空白报告会被读作"没有栈"
    - 无模块者不得对可执行文件解析：保持未解析——实测 `0x1000` 在二进制里恰好是个真实函数 （`mi_stats_get_json_from`），猜一个模块会给出可信却错误的符号名

场景: 未解析帧计数可见 等 6 项见证
  测试:
    过滤: test_render_symbolized_reports_unresolved_counts
    过滤: test_resolve_offset_against_a_real_binary
    过滤: test_same_artifact_compares_base_names
    过滤: test_pe_offset_needs_the_image_base_rebase
    过滤: test_image_base_reads_pe32_plus
    过滤: test_image_base_reads_pe32
    过滤: test_truncated_header_yields_none_not_a_wrong_base
    过滤: test_optional_header_beyond_the_file_yields_none
    层级: 单元
  假设 未解析帧计数可见：用无行表的产物解析三帧；符号化对真实二进制端到端可用：测试二进制里已知函数的实时地址；同产物按基名比较：三个组合：异路径同名产物、相对/绝对同名产物、系统库 vs 产物；PE 偏移需按镜像基址 rebase：真实 PE32+ 产物（`rust-lld` 链接，ImageBase `0x140000000`）；PE 头解析读对两种可选头：PE32+（magic 0x20b，8 字节 ImageBase）与 PE32（0x10b，4 字节）；畸形或截断的 PE 头不得给出错误基址：头部在 ImageBase 字段处被截断，或 SizeOfOptionalHeader 超出文件
  当 未解析帧计数可见：渲染符号化结果；符号化对真实二进制端到端可用：按模块相对偏移经 `addr2line` 解析；同产物按基名比较：判断是否同一产物；PE 偏移需按镜像基址 rebase：用 bundle 记的 RVA 直接喂符号化器，再按产物自带 ImageBase rebase 后喂；PE 头解析读对两种可选头：读取 ImageBase；畸形或截断的 PE 头不得给出错误基址：读取 ImageBase
  那么 以下各条同时成立：
    - 未解析帧计数可见：每帧标 `<unresolved…>` 且给出 `3/3 frames unresolved` 总计， `??` 不得被读成「没有帧」
    - 符号化对真实二进制端到端可用：取回该函数自身的名字——这条证明的是握手真的通，不是只跑了进程
    - 同产物按基名比较：前两组为真、系统库为假——路径前缀不同不代表不同产物
    - PE 偏移需按镜像基址 rebase：未 rebase 必须解析失败（`??`）、rebase 后必须取回函数与行号。 两个方向都断言：去掉 rebase 会红；重复 rebase 也会红。 实测：RVA `0x1000` → `??`；VA `0x140001000` → 函数名 + `tiny.rs:4`
    - PE 头解析读对两种可选头：各自取到正确值、machine 可辨（x86_64 / i686）
    - 畸形或截断的 PE 头不得给出错误基址：返回 `None`——宁可「不好 rebase」也不能按错值 rebase， 那会输出可信却错误的符号名

场景: 非 PE 输入一律 None 等 2 项见证
  测试:
    过滤: test_elf_and_garbage_yield_none
    过滤: test_elf_needs_no_rebase
    层级: 单元
  假设 非 PE 输入一律 None：ELF 头、空字节、`MZ` 前缀与非 PE 字节序列；ELF 产物不做 PE rebase：当前测试二进制（ELF）
  当 非 PE 输入一律 None：判断 PE / 读 ImageBase / 读 machine；ELF 产物不做 PE rebase：读取 ImageBase
  那么 以下各条同时成立：
    - 非 PE 输入一律 None：全部返回 None 或 false——ELF 路径不会被误认作 PE
    - ELF 产物不做 PE rebase：`None`，故 `resolve_offset` 原样传偏移——防止重构时把 Linux 路径 也 rebase 掉，那条路径是端到端验过的

### Rule: diag-attribution — 归因身份与协作式阶段标记

场景: 内存分解解析 等 6 项见证
  测试:
    过滤: test_proc_memory_breakdown_parse
    过滤: test_phase_mark_reports_the_entered_label
    过滤: test_phase_mark_last_write_wins
    过滤: test_watcher_phase_is_none_when_nothing_marked
    过滤: test_watcher_stats_none_without_armed_watcher
    过滤: test_watcher_stats_reports_counters_once_armed
    层级: 单元
  假设 内存分解解析：`/proc/self/status` 携带 `VmData`/`VmStk`/`VmExe`；协作式阶段标记报出当前位置：一个空的阶段标记；阶段标记后写覆盖前写：标记已记录 `watcher.debounce.insert`；无标记时不报空串：watcher 未进入任何阶段；无 watcher 时队列样本缺席而非零：进程内没有武装的 watcher；武装后上报计数器：已武装 watcher 并记入 7 个事件、2 个丢弃
  当 内存分解解析：解析内存分解；协作式阶段标记报出当前位置：进入 `watcher.flush` 后离开；阶段标记后写覆盖前写：再进入 `watcher.flush`；无标记时不报空串：读取进程阶段面；无 watcher 时队列样本缺席而非零：采样 watcher 队列面；武装后上报计数器：采样 watcher 队列面
  那么 以下各条同时成立：
    - 内存分解解析：三段分别给出字节数——总 RSS 无法区分真实泄漏与分配器持有： `VmData` 跟堆/arena，`VmStk` 是线程栈（线程泄漏在此显形），`VmExe` 不增长； 三段全缺失时返回 `None` 而非零（零会读作"这些段是空的"，与"平台不说"不同）
    - 协作式阶段标记报出当前位置：离开前读到该标签、离开后读不到——标记是"当前位置"，不是日志
    - 阶段标记后写覆盖前写：读到的是后者（一个位置，不是流水账）
    - 无标记时不报空串：返回 `None` 而非空串——空串会读作"一个叫空的阶段"
    - 无 watcher 时队列样本缺席而非零：返回 `None` 而非零——零会声称"有 watcher 且空闲"，是另一个事实
    - 武装后上报计数器：样本携带丢弃计数，且首次读取不虚构高于观测总量的每秒速率

### Rule: diag-live — 端到端观测

场景: 装配诊断即武装捕获，真实自旋被检测并按名归因 等 2 项见证
  测试:
    过滤: test_live_spin_detected_and_attributed
    过滤: test_live_idle_stays_quiet
    层级: 集成
  假设 装配诊断即武装捕获，真实自旋被检测并按名归因：一个真实自旋线程与已装配的诊断（`spawn()` 走全部四个 CLI 入口）；空闲进程保持安静：空闲进程以 100 ms 节拍采样 2 s
  当 装配诊断即武装捕获，真实自旋被检测并按名归因：告警触发；空闲进程保持安静：采样结束
  那么 以下各条同时成立：
    - 装配诊断即武装捕获，真实自旋被检测并按名归因：告警携带目标线程的栈，bundle 的 `crash.txt` 含 `hot thread stack` 块， 每帧是 `module+0x` 坐标，且该块能被 `parse_coordinates` 原样读回 （解析出的坐标数 == 帧数）。捕获信号不得是 SIGUSR2——实测原本占用它会让 手动事故面从 `true` 变 `false`
    - 空闲进程保持安静：产生了样本快照且告警数为零——观测者不得喊狼来了

### Rule: debug-emission — 发射面单源与惰性

发射面存在的唯一理由是可接入性：任何 crate 都能在不改业务 crate 的前提下自己发射。
因此形态必须收敛到一套——一个 trait、一个事件类型、一个调用形状。

场景: 惰性发射 等 5 项见证
  标签: critical
  测试:
    过滤: test_emit_if_armed_skips_build_when_silent
    过滤: test_emit_if_armed_builds_once_when_tracing
    过滤: test_null_sink_builds_nothing
    过滤: test_fields_over_cap_are_refused
    过滤: test_new_module_emits_without_touching_lower_crates
    过滤: test_silent_emission_cost_stays_far_below_the_budget
    层级: 单元
  假设 惰性发射：档位为 `silent` 的 sink；追踪档：档位为 `trace` 的 sink；空 sink：未装 sink 的模块默认面；超限字段：字段数超过上界；新模块接入：一个只依赖本 crate 的假想模块；静默开销：20 万次 silent 发射
  当 惰性发射：调用 `emit_if_armed` 并传入计数构造闭包；追踪档：同上；空 sink：同上；超限字段：构造一条超限行；新模块接入：定义报告结构并发射；静默开销：连续调用 `emit_if_armed`
  那么 以下各条同时成立：
    - 惰性发射：构造闭包调用计数为零，且没有任何行产出（只断言"没有行"会让「构建后丢弃」的实现也通过）
    - 追踪档：构造计数恰为一次，且行携带通道、消息与字段
    - 空 sink：构造计数为零、`is_armed` 为假——模块不需要 `Option` 分支
    - 超限字段：整条行被拒绝而不是截断（静默丢字段会让行说谎），上界本身被接受
    - 新模块接入：接入只需该模块内部文件；`shadow-core` / `shadow-protocol` / 本 crate 零改动
    - 静默开销：20 万次合计 < 100 ms（< 0.5 µs/次）且报告构造零次——发射面本身不得成为性能回归

### Rule: debug-home-project — 项目级落盘根与告警同源

调试产物属于它描述的那个项目。用户级根会让并发项目的 metrics 混在一起，也让项目的取证
不在项目里。且告警与普通调试行必须是同一种行——否则「发现自旋」与「工具慢」落在两条互不相通的路上。

场景: 项目根、布局失败与不可写退化 等 5 项见证
  标签: critical
  测试:
    过滤: test_debug_home_resolves_under_project_root
    过滤: test_unwritable_root_degrades_once_without_writing
    过滤: test_layout_obstruction_disables_artifacts_with_a_reason
    过滤: test_alert_record_is_a_debug_report
    过滤: test_file_sink_rotation_keeps_the_live_file_live
    层级: 单元
  假设 项目根：默认相对目录与绝对覆写；不可写：项目 `.shadow` 只读；布局失败：`metrics/` 位置被普通文件占位；告警同源：一次检测器触发；轮转：事件日志越过 8 MiB 上界后继续写
  当 项目根：解析并创建；不可写：装配并触发一次落盘；布局失败：解析；告警同源：发射；轮转：连续两次越过上界
  那么 以下各条同时成立：
    - 项目根：根为项目下的 `.shadow/debug`，含 `events.jsonl` / `metrics` / `incidents` / `logs` 四个名字；相对路径按项目拼接、绝对路径原样使用，两者都不读家目录
    - 不可写：不创建任何文件、只提示一次（第二次装配不再重复）、进程继续运行而不是报错退出
    - 布局失败：`0700` 建立不了就当「不可用」——不交出发射路径，且提示点名真实原因（不是笼统的 not writable）
    - 告警同源：`AlertRecord` 经同一 sink 落到同一份事件日志，且与普通行共用通道与字段词汇
    - 轮转：先改名再开新文件；轮转后的行落进**活**文件 `events.jsonl`，旧一代在 `.jsonl.1`；第二次轮转替换的是被替换的那一代而不是把历史清空

场景: 事件日志写面自愈 等 2 项见证
  测试:
    过滤: test_file_sink_appends_json_lines_in_order
    过滤: test_file_sink_reopens_once_the_path_recovers
    层级: 单元
  假设 正常追加：一个可写的日志路径；路径阻塞：`events.jsonl` 位置起初是个目录、随后被移除
  当 正常追加：连续发射两行；路径阻塞：先在阻塞状态下发射，再在恢复后发射
  那么 以下各条同时成立：
    - 正常追加：每行一条 JSON、字段与顺序对得上
    - 路径阻塞：阻塞期间的行丢弃，恢复后的行落盘——句柄按需重开，一次瞬时原因不会让本进程的日志永久失效
