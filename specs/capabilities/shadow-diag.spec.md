spec: capability
name: "shadow-diag"
tags: [capability]
satisfies: [REQ-SHADOW-047-DIAG]
---

## 意图

运行时观测与诊断核心（REQ-SHADOW-047 诊断核心面）：进程资源采样（Linux /proc 全量含每线程
归因，mac/win 进程级最小集降级）、事件循环 lag 探针、有界环形缓冲、卡顿/自旋/内存增长规则
检测、incident 尸检 bundle、metrics JSONL 落盘、panic hook。机制自身开销必须可忽略——
观测者不得成为被观测的问题（单核 ≤4%、RSS ≤60MB 预算线）。

## 完成条件

<!-- 来源: REQ-SHADOW-047-DIAG -->
### Rule: diag-sampler — 资源采样

场景: Linux 采样字段齐全（critical）
  标签: critical
  测试:
    过滤: test_sampler_snapshot_populated_linux
    层级: 单元
  假设 Linux 平台运行中的进程
  当 执行一次采样
  那么 样本含 RSS/VMS/CPU 时间/线程数/fd 数且 loop lag 字段就位

场景: proc 解析器夹具
  测试:
    过滤: test_proc_
    层级: 单元
  假设 静态 /proc stat 与 status 夹具文本
  当 解析
  那么 字段逐一对应且畸形输入报错不 panic

场景: 每线程归因
  测试:
    过滤: test_per_thread_cpu_attribution
    层级: 单元
  假设 两帧 task/*/stat 合成数据
  当 计算差分
  那么 输出按 CPU 降序的线程归因表且线程名来自 comm

场景: 平台降级
  测试:
    过滤: test_sampler_partial_fields_degrade
    层级: 单元
  假设 只提供进程级字段的后端
  当 执行采样
  那么 缺失字段为 None 且快照照常产出

场景: 采样自身开销达标
  测试:
    过滤: test_sampler_self_cost_below_budget
    层级: 单元
  假设 Linux 平台
  当 连续执行 1000 次采样
  那么 总耗时低于预算线且采样器不得成为热线程

<!-- 来源: REQ-SHADOW-047-DIAG -->
### Rule: diag-ring — 有界缓冲与 lag 探针

场景: 采样 ring 上界
  测试:
    过滤: test_ring_buffer_cap
    层级: 单元
  假设 容量 3600 的 ring
  当 连续写入 10000 条
  那么 只保留最近 3600 条且次序最旧在前

场景: 日志 ring 捕获
  测试:
    过滤: test_ring_trace_layer_captures
    层级: 单元
  假设 已安装 ring tracing layer
  当 产生超过容量的日志事件
  那么 仅保留最近 N 条且含级别与目标模块

场景: lag 探针
  测试:
    过滤: test_loop_lag_probe_math
    层级: 单元
  假设 期望唤醒时刻与实际唤醒时刻
  当 计算 lag
  那么 差值毫秒数正确且负值钳为零

<!-- 来源: REQ-SHADOW-047-DIAG -->
### Rule: diag-detect — 规则检测

场景: 自旋判定（critical）
  标签: critical
  测试:
    过滤: test_detector_spin_suspected
    层级: 单元
  假设 单核 CPU 持续超阈值且心跳计数停滞的样本窗
  当 检测器评估
  那么 产出 spin_suspected 判定并附最热线程名与持续时长

场景: 内存增长判定
  测试:
    过滤: test_detector_memory_growth
    层级: 单元
  假设 RSS 增长斜率超阈值的样本窗
  当 检测器评估
  那么 产出 memory_growth 判定并附斜率

场景: loop lag 判定
  测试:
    过滤: test_detector_loop_lag
    层级: 单元
  假设 loop lag 超阈值的样本窗
  当 检测器评估
  那么 产出 loop_lag 判定

场景: 空闲无误报（critical）
  标签: critical
  测试:
    过滤: test_detector_idle_no_false_positive
    层级: 单元
  假设 空闲稳态样本序列
  当 检测器评估
  那么 无任何判定产出

场景: 持续高 CPU 判定不要求心跳停滞（2026-10-21 现场修订）
  测试:
    过滤: test_detector_cpu_sustained_while_progressing
    层级: 单元
  假设 尾部 cpu_sustained_secs 窗口内平均 CPU 超阈值且事件心跳持续推进的样本窗
  当 检测器评估两次
  那么 首次恰产出一条 cpu_sustained 判定并附 CPU 读数、最热线程名与 ≥窗口时长
  并且 同一持续段第二次评估不再产出

场景: 短时突发不触发持续高 CPU
  测试:
    过滤: test_detector_cpu_sustained_ignores_short_bursts
    层级: 单元
  假设 窗口内前数秒满核、其余空闲、平均低于阈值的样本窗
  当 检测器评估
  那么 无任何判定产出

场景: 持续高 CPU 窗口超过 60 秒时仍可触发（复审修订 2026-10-22）
  测试:
    过滤: test_cpu_sustained_beyond_60s_fires_through_sampler_window
    层级: 单元
  假设 cpu_sustained_secs 配为 120、采样环持续满核样本且节拍带抖动
  当 按采样器实际交给检测器的窗口跨度评估
  那么 产出 cpu_sustained 判定（窗口跨度不小于该配置值）

场景: 内存增长判定携带 CPU 且具滞回（2026-10-21 现场修订）
  测试:
    过滤: test_detector_memory_alert_carries_cpu_and_hysteresis
    层级: 单元
  假设 RSS 持续爬升后斜率短暂回落、再小幅增长、最后越过再触发步长
  当 检测器逐段评估
  那么 首段产出的 memory_growth 判定附 CPU 读数与最热线程名
  并且 短暂回落与随后小幅增长均不再产出
  并且 越过再触发步长后恰再产出一条

<!-- 来源: REQ-SHADOW-047-DIAG -->
### Rule: diag-incident — 尸检 bundle

场景: bundle 目录布局（critical）
  标签: critical
  测试:
    过滤: test_incident_bundle_layout
    层级: 单元
  假设 一次触发的 incident
  当 检查产物目录
  那么 存在 meta.json/samples.jsonl/threads.txt/traces.log 且命名含时间戳原因与 pid

场景: meta 脱敏
  测试:
    过滤: test_incident_meta_redacted
    层级: 单元
  假设 配置快照含敏感键
  当 写 meta.json
  那么 敏感值经 protocol redaction 单源替换

场景: 保留上界
  测试:
    过滤: test_incident_keep_cap
    层级: 单元
  假设 incidents 目录超出保留数
  当 写入新 incident
  那么 最旧目录被清理且总数不超上界

<!-- 来源: REQ-SHADOW-047-DIAG -->
### Rule: diag-metrics-log — 落盘

场景: 写读 roundtrip
  测试:
    过滤: test_metrics_log_writer_roundtrip
    层级: 单元
  假设 metrics 写入器与临时目录
  当 写 header 与若干样本后读取
  那么 首行为 protocol schema header 且每行样本可解析逐字段相等

场景: 轮转有界
  测试:
    过滤: test_metrics_log_rotation_cap
    层级: 单元
  假设 持续写入超过单文件上界
  当 写盘
  那么 发生轮转且文件总数不超上界

场景: 常规节流告警逐样本
  测试:
    过滤: test_metrics_log_throttle_flush
    层级: 单元
  假设 常规窗口与告警窗口样本流
  当 落盘
  那么 常规窗口按节流间隔写、告警窗口逐样本写

场景: 诊断跟随宿主当前会话（2026-10-21 现场修订：/resume 后数据仍记在启动会话名下）
  测试:
    过滤: test_diagnostics_follow_the_host_session_switch
    层级: 单元
  假设 诊断以宿主会话单元启动于会话 first，随后单元被改指向 resumed
  当 采样器下一个 tick 跟随会话并写一次 incident
  那么 metrics 文件以 resumed 重新打开，incident 的 meta.json 记 session_id 为 resumed

场景: 会话跟随的重开失败不标记已绑定、下个 tick 重试（复审修订 2026-10-22）
  测试:
    过滤: test_failed_session_follow_is_retried
    层级: 单元
  假设 目标 metrics 文件名被目录占位致重开失败，宿主会话单元已改指向 resumed
  当 采样器跟随会话两次（第二次前移除占位）
  那么 第一次后绑定仍为旧会话，第二次后绑定为 resumed 且文件已建

场景: 同一进程内重访会话不产生第二个头行（复审修订 2026-10-22）
  测试:
    过滤: test_metrics_revisited_session_keeps_one_header
    层级: 单元
  假设 会话依次为 A、B、A 各打开写者并各写一个样本
  当 读取 A 的 metrics 文件
  那么 恰有一个头行，且两次访问的样本均在该头行之下

<!-- 来源: REQ-SHADOW-047-DIAG -->
### Rule: diag-panic — panic 捕获

场景: crash 文件（critical）
  标签: critical
  测试:
    过滤: test_panic_hook_writes_crash_file
    层级: 单元
  假设 已安装 panic hook
  当 发生受控 panic
  那么 incidents 下出现含 backtrace 地址与 panic 信息的 crash 文件

场景: 链回原 hook
  测试:
    过滤: test_panic_hook_chains_previous
    层级: 单元
  假设 安装前存在默认 hook
  当 受控 panic 发生
  那么 原 hook 仍被调用且终态恢复路径不受影响

<!-- 来源: opt.md 2026-10-23 事故整改（观测四项，63110e3） -->
### Rule: diag-attribution — 归因身份与内存分解

事故形态：单核 100% 四小时、RSS 84 MB → 2.49 GB，而 bundle 只能说"某线程烧了
多少"，说不出"谁在烧、涨在哪"。本 Rule 钉四条归因面。

场景: 热线程携带 tid 身份
  测试:
    过滤: test_hot_threads_carry_tid_identity
    层级: 单元
  假设 多个不同线程的 `comm` 相同（裸 `std::thread::spawn` 从进程继承名字）
  当 采样热线程
  那么 每行携带 `tid` 使它们可区分——`comm` 不是身份：事故 bundle 里三行都叫
    `shadow`，被误读成主循环

场景: 未命名桶吃掉 comm 碰撞
  测试:
    过滤: test_thread_roles_separate_the_unnamed_bucket
    层级: 单元
  假设 一个未命名辅助线程烧满一核，其 `comm` 等于进程名
  当 按角色分组统计 CPU
  那么 该线程落入 `unnamed` 桶而非伪装成主循环（"unnamed 组 100%"立刻可见）

场景: 内存分解解析
  测试:
    过滤: test_proc_memory_breakdown_parse
    层级: 单元
  假设 `/proc/self/status` 携带 `VmData`/`VmStk`/`VmExe`
  当 解析内存分解
  那么 三段分别给出字节数——总 RSS 无法区分真实泄漏与分配器持有：
    `VmData` 跟堆/arena，`VmStk` 是线程栈（线程泄漏在此显形），`VmExe` 不增长；
    三段全缺失时返回 `None` 而非零（零会读作"这些段是空的"，与"平台不说"不同）

场景: 内存斜率需要最小窗口
  测试:
    过滤: test_memory_growth_needs_minimum_window
    层级: 单元
  假设 两个采样点之间的覆盖跨度短于 `MIN_GROWTH_WINDOW_SECS`
  当 判定内存增长
  那么 不告警——两采样可因预热（arena 建立、首请求缓冲）差出兆字节；
    旧形两次采样即触发，且在 2 s uptime / 34 MB 时误报

场景: 协作式阶段标记报出当前位置
  测试:
    过滤: test_phase_mark_reports_the_entered_label
    层级: 单元
  假设 一个空的阶段标记
  当 进入 `watcher.flush` 后离开
  那么 离开前读到该标签、离开后读不到——标记是"当前位置"，不是日志

场景: 阶段标记后写覆盖前写
  测试:
    过滤: test_phase_mark_last_write_wins
    层级: 单元
  假设 标记已记录 `watcher.debounce.insert`
  当 再进入 `watcher.flush`
  那么 读到的是后者（一个位置，不是流水账）

场景: 无标记时不报空串
  测试:
    过滤: test_watcher_phase_is_none_when_nothing_marked
    层级: 单元
  假设 watcher 未进入任何阶段
  当 读取进程阶段面
  那么 返回 `None` 而非 `Some("")`——空串会读作"一个叫空的阶段"

场景: watcher 循环上报所处步骤
  测试:
    过滤: test_phase_observer_reports_the_watcher_step
    层级: 单元
  假设 武装了阶段观察器的 watcher
  当 一次写入驱动去抖插入与随后的静默 flush
  那么 观察器收到 `watcher.debounce.insert` 与 `watcher.flush`——这正是
    2026-10-23 事故里二次方扫描所在的循环

场景: 捕获的是目标线程的栈而非调用者的
  测试:
    过滤: test_capture_lands_on_the_target_thread_not_the_caller
    层级: 单元
  假设 一个在自旋线程
  当 从另一个线程按 tid 捕获它的栈
  那么 处理器记录的自身 tid 等于**目标** tid，不等于调用者——处理器运行在
    被信号打断的线程上，故 unwind 的是目标栈。断言用 tid 而非符号名：
    符号断言不可靠（编译期把标记循环内联掉后，测试会因与线程无关的原因失败，
    实测抖动约 1/16）；回退验证：把 `tgkill` 目标改成调用者，3/3 次精确变红

场景: 并发捕获不互相覆盖
  测试:
    过滤: test_capture_of_the_calling_thread_yields_frames
    层级: 单元
  假设 两个测试线程各自捕获自己的栈
  当 两次捕获并发进行
  那么 各自拿到自己的帧——帧数组是进程级单槽，故捕获侧以 mutex 串行化
    （处理器永不触碰该 mutex，故自捕获不会死锁；回退验证：去掉锁，
    3 次运行出现 1 次失败）

场景: 帧预算给出截断标记
  测试:
    过滤: test_captured_stack_render_reports_truncation
    层级: 单元
  假设 一次走到 64 帧上限仍未结束的 walk
  当 渲染该栈
  那么 文本明写 `truncated at 64 frames`——截断的栈不得被读作完整栈

场景: 空捕获显式说空
  测试:
    过滤: test_captured_stack_render_reports_empty
    层级: 单元
  假设 一次没拿到任何帧的捕获
  当 渲染该栈
  那么 文本明写 `(no frames captured)`——空白块会被读作"栈干净"

场景: 渲染含每一帧地址
  测试:
    过滤: test_captured_stack_render_includes_every_frame
    层级: 单元
  假设 只截到少数帧的栈
  当 渲染该栈
  那么 每帧占一行且各自坐标可区分，完整栈不带截断标记

场景: macOS 每线程 CPU 归因
  测试:
    过滤: test_per_thread_cpu_attribution
    层级: 单元
  假设 macOS 后端经 `task_threads` + `thread_info(THREAD_BASIC_INFO)` 读取每线程
  当 差分计算热线程
  那么 线程以 Mach 端口 id 区分（`comm` 会碰撞，端口 id 不会）；时间源是
    `time_value_t`（秒+微秒），不是 Mach absolute ticks——后者在 Apple Silicon
    上读成 ns 会低报约 41 倍。端口权与数组每次采样都释放，1 s 节奏下不泄漏
  <!-- 验证边界：选择器钉的是三平台共用的差分数学（`hot_threads` 喂 `RawThread`）。
       macOS 读取面本身只做过 `cargo check --target aarch64-apple-darwin`（1.96
       工具链），未在真机执行——完整构建被 `ring` 的 C 交叉编译器挡住。本场景
       不得被读作「macOS 行为已验证」。 -->

场景: Windows 每线程 CPU 归因
  测试:
    过滤: test_per_thread_cpu_attribution
    层级: 单元
  假设 Windows 后端经 `CreateToolhelp32Snapshot`（全系统枚举，按
    `th32OwnerProcessID` 收窄）+ `OpenThread` + `GetThreadTimes`
  当 差分计算热线程
  那么 kernel 与 user 时间求和，形状与 Linux 的 `utime + stime` 一致；每个
    OpenThread 句柄都在所有路径上关闭；线程名取自 `GetThreadDescription`
    （Rust std 的 `thread::Builder::name` 会设置它），无名线程回落到 tid
  <!-- 验证边界：同上一场景。Windows 读取面只做过 `cargo check --target
       x86_64-pc-windows-gnu`，未在真机执行；选择器钉的是共用差分数学。 -->

场景: 栈帧记模块相对偏移而非运行时绝对地址
  测试:
    过滤: test_module_offset_is_stable_across_runs
    层级: 单元
  假设 一个 PIE 二进制里的已知函数
  当 解析它所属模块并计算 `address - module_base`
  那么 偏移落在模块内部、且同一函数两次解析一致；二进制是 PIE，同一函数
    三次运行的绝对地址分别是 `0x55f2c3e2ff30` / `0x55c2ba837f30` /
    `0x55a814100f30`，只记绝对地址的 bundle 在进程退出后无法定位

场景: 渲染给出模块相对偏移
  测试:
    过滤: test_render_reports_module_relative_offsets
    层级: 单元
  假设 一帧真实代码地址
  当 渲染栈
  那么 每行带 `module+0xoffset`，裸运行时地址不是唯一坐标

场景: 各帧坐标可区分且无模块者保留原值
  测试:
    过滤: test_captured_stack_render_includes_every_frame
    层级: 单元
  假设 两个同模块函数地址与一个无模块地址
  当 渲染栈
  那么 三行齐全、两函数偏移不同、无模块者写作 `<no module>+0x1000`
    （不得因取名失败而丢帧）

场景: 两种渲染形态都能被离线符号化器解析
  测试:
    过滤: test_stripped_shape_without_brackets_is_parsed
    层级: 单元
  假设 剥离构建的形态（无符号，故只有 `#N  module+0xOFFSET`，无方括号）
  当 解析坐标
  那么 两种形态都取出 module 与 offset——剥离形态正是离线路径存在的理由，
    漏掉它等于在最需要的地方失效

场景: 旧 bundle 无坐标时明确空结果
  测试:
    过滤: test_parse_coordinates_ignores_bundles_without_offsets
    层级: 单元
  假设 只记裸地址的旧 bundle
  当 解析坐标
  那么 返回空列表而非报错，并由渲染说明「无 `module+0xoffset` 坐标」

场景: 无模块者不得对可执行文件解析
  测试:
    过滤: test_unknown_module_is_never_resolved_against_the_executable
    层级: 单元
  假设 一帧写作 `<no module>+0x1000`
  当 用可执行文件作符号源
  那么 保持未解析——实测 `0x1000` 在二进制里恰好是个真实函数
    （`mi_stats_get_json_from`），猜一个模块会给出可信却错误的符号名

场景: 未解析帧计数可见
  测试:
    过滤: test_render_symbolized_reports_unresolved_counts
    层级: 单元
  假设 用无行表的产物解析三帧
  当 渲染符号化结果
  那么 每帧标 `<unresolved…>` 且给出 `3/3 frames unresolved` 总计，
    `??` 不得被读成「没有帧」

场景: 符号化对真实二进制端到端可用
  测试:
    过滤: test_resolve_offset_against_a_real_binary
    层级: 集成
  假设 测试二进制里已知函数的实时地址
  当 按模块相对偏移经 `addr2line` 解析
  那么 取回该函数自身的名字——这条证明的是握手真的通，不是只跑了进程

场景: PE 偏移需按镜像基址 rebase
  测试:
    过滤: test_pe_offset_needs_the_image_base_rebase
    层级: 集成
  假设 真实 PE32+ 产物（`rust-lld` 链接，ImageBase `0x140000000`）
  当 用 bundle 记的 RVA 直接喂符号化器，再按产物自带 ImageBase rebase 后喂
  那么 未 rebase 必须解析失败（`??`）、rebase 后必须取回函数与行号。
    两个方向都断言：去掉 rebase 会红；重复 rebase 也会红。
    实测：RVA `0x1000` → `??`；VA `0x140001000` → 函数名 + `tiny.rs:4`

场景: PE 头解析读对两种可选头
  测试:
    过滤: test_image_base_reads_pe32_plus
    层级: 单元
  假设 PE32+（magic 0x20b，8 字节 ImageBase）与 PE32（0x10b，4 字节）
  当 读取 ImageBase
  那么 各自取到正确值、machine 可辨（x86_64 / i686）

场景: 畸形或截断的 PE 头不得给出错误基址
  测试:
    过滤: test_truncated_header_yields_none_not_a_wrong_base
    层级: 单元
  假设 头部在 ImageBase 字段处被截断，或 SizeOfOptionalHeader 超出文件
  当 读取 ImageBase
  那么 返回 `None`——宁可「不好 rebase」也不能按错值 rebase，
    那会输出可信却错误的符号名

场景: ELF 产物不做 PE rebase
  测试:
    过滤: test_elf_needs_no_rebase
    层级: 单元
  假设 当前测试二进制（ELF）
  当 读取 ImageBase
  那么 `None`，故 `resolve_offset` 原样传偏移——防止重构时把 Linux 路径
    也 rebase 掉，那条路径是端到端验过的

场景: 装配诊断即武装捕获，且不劫持手动事故信号
  测试:
    过滤: test_live_spin_detected_and_attributed
    层级: 集成
  假设 一个真实自旋线程与已装配的诊断（`spawn()` 走全部四个 CLI 入口）
  当 告警触发
  那么 告警携带目标线程的栈，bundle 的 `crash.txt` 含 `hot thread stack` 块，
    每帧是 `module+0x` 坐标，且该块能被 `parse_coordinates` 原样读回
    （解析出的坐标数 == 帧数）。捕获信号不得是 SIGUSR2——实测原本占用它会让
    手动事故面从 `true` 变 `false`

场景: 无 watcher 时队列样本缺席而非零
  测试:
    过滤: test_watcher_stats_none_without_armed_watcher
    层级: 单元
  假设 进程内没有武装的 watcher
  当 采样 watcher 队列面
  那么 返回 `None` 而非零——零会声称"有 watcher 且空闲"，是另一个事实
