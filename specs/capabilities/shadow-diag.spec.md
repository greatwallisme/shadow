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
