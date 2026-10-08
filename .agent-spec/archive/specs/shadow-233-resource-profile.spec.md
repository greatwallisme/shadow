spec: task
name: "shadow-233-resource-profile"
inherits: project
tags: [testing, profiling, resource, memory, soak, done]
estimate: 1d
---

## 意图

建立可复用的资源足迹长跑测量机制（profile soak）：统一 /proc 采样器（内存 RSS/CPU/磁盘
IO/线程/fd）+ 双驱动面（进程内 interactive TUI 面 + 子进程真二进制 rpc 面）+ 测试内
mock provider 供给 + 稳态门禁判定与 summary 输出。直接动因：2026-10-04 实测
interactive TUI 长会话 RSS ≈ 800MB，超 50MB 硬上限 16 倍，而仓库当前零测量设施
（无 benches/criterion，旧 80MB 指标无任何测试承载）；机制先落地为永久评测面，随后用它
复现增长曲线、归因根因，并作为后续内存/CPU/磁盘 IO 收敛工作的回归门。内存硬上限定夺为 50MB
（用户 2026-10-04 口供：PRD 80MB 旧指标太松，作废并随批归真；根 CLAUDE.md
「单核 cpu <= 4%、内存占用 <= 50MB」同口径）。

## 已定决策

- **机制承载=测试基建**：shadow-cli 新集成测试目标 `tests/profile/`（采样器、summary/
  门禁判定、mock server、双驱动面按模块分文件）；解析与门禁判定为纯函数（/proc 文本
  注入式），仅孵化与读取边缘触 IO。长跑本体 `#[ignore]`（操作者显式触发）；机制正确性
  由正常单测承载（选择器全部非 ignore，lifecycle 零 skip）；不是产品子命令，不进发布面。
- **长跑测量协议（`SHADOW_SOAK_TURNS`/`SHADOW_SOAK_IDLE_SECONDS` 环境覆盖）**：默认
  40 回合（每回合 2 次 task spawn + 2 次 64KB bash + 文本收尾，脚本确定性无随机）→
  180s 静默窗；整跑在 `timeout 900` 壳层预算内；跑后子进程收尸并复核足迹归零
  （资源纪律：单进程受控，禁人工满载压测）。
- **三驱动面分工**：(1) 进程内面——公共 shadow-tui API 驱动 `Model` 全事件折叠
  （`apply`）与每回合 TestBackend 渲染（TUI 块/归档保留面）；绝对值含测试夹具开销，
  门禁=稳态增长（末静默窗相对首窗基线 ≤ 5120KB）。(2) 子进程面——
  `CARGO_BIN_EXE_shadow` 以 rpc 模式孵化（`--no-approve`，stdio JSON-RPC 逐回合提交），
  `/proc/<pid>` 净采样。(3) 全栈面——真二进制 interactive TUI 经 `script -qec` pty 孵化
  （等待 idle footer 后整批喂入提示，223 排队输入 FIFO 逐回合排水；**相位由输出
  字节静默判定**——「任务运行中」语义，静默 20s 记 idle），会话在受监视 cwd 里
  自写转录与 pad 文件（复刻自写→notify 反馈链），绝对门禁在此面同判。
- **采样口径**：250ms 一点；Linux `/proc/<pid>` 读 `statm`（RSS）、`stat`（utime/stime）、
  `io`（rchar/wchar/read_bytes/write_bytes）、`status`（Threads）、`fd` 目录（计数）；
  采样行带相位标签（`turn`/`idle`，驱动面在回合边界标注）；CPU 百分比 =
  tick 差/(CLK_TCK×时长)×100（单核口径）。测量面 linux-only（`cfg(target_os = "linux")`），
  其余平台编译通过且采样入口返回 Unsupported——平台门为单测内分支断言，不产生 skip。
- **mock provider=测试内 axum `/chat/completions` 网关**（pty_e2e 先例同款，已在
  shadow-cli dev-dependencies）：回环临时端口；按请求体 `tools` 声明分类父/子请求。
  父请求按计数轮换 `task`（真 spawn 子代理，夹具落 `soak-worker` agent 定义）、
  ~64KB 大输出 bash 与纯文本收尾；**子请求按计数每 "20" 次一轮：前 "19" 次各回一个
  ~64KB 大输出 bash 工具调用、第 "20" 次文本收尾**——对齐真实子代理形状（同进程
  完整评审循环：单回合 194 次工具调用、读 30-66KB 文件、转录 ~1MB、37 份共 24MB，
  真实会话 2026-10-04 05:13：4 回合/149 工具调用/111 task/59 分钟；初版「子请求立即
  文本收尾」的零工作量子代理被用户纠正后重建）。畸形请求 400；provider 走既有
  openai 兼容配置链，孵化面经环境层注入 `base_url` 指向 mock
  （`SHADOW_PROVIDER__DEEPSEEK__BASE_URL`，非安全键）。
- **门禁（稳态判定取静默窗末 60s 采样集）**：(1) 子进程面稳态 RSS ≤ 51200KB（50MiB）；
  (2) 稳态 CPU ≤ 4% 单核；(3) 静默窗写盘增量 ≤ 128KB/min（静默期合法写≈0，留 flush
  余量；持续超限=静默写盘缺陷）——(3) 为实现侧提案，呈报可修订；进程内面门=稳态增长
  ≤ 5120KB；峰值 RSS/CPU 与 threads/fds/IO 总量只上报不设门；任一硬门 FAIL → 长跑
  测试非零退出。
- **输出**：`target/profile/<run-id>/samples.jsonl`（逐采样行）+ 末尾 summary 块
  （peak/steady/slope/逐门 PASS|FAIL）；采样行与 summary 均可回读复算。
- **指标归真（doc-truth）**：`doc/prd.md` REQ-SHADOW-005 的 statement 与 acceptance 由
  80MB 修订为 50MB（口径=稳态会话 RSS ≤ 50MB，空闲与工作稳态同判，测量协议=本机制）；
  `doc/hld.md` 指标行、`specs/shadow-001-workspace.spec.md` 指标场景行随批归真；
  根 CLAUDE.md 硬指标行已在，不动。
- **CC 对齐记分歧**：CC 无 profile 机制与资源门禁（shadow 超集能力）。
- **根因修复=全局分配器切换 mimalloc `0.1.52`（2026-10-04 用户定夺方案 B）**：活体采样
  实证长会话并发子代理工作期 RSS 150→520MB（glibc 多线程 arena 棘轮，smaps 差分多
  匿名区各涨 1–5MB/60s），工作结束后仅归还 79MB、441MB 驻留不还（静默期逐字节冻结
  =无活动泄漏）；mimalloc decay 策略主动还页。三平台覆盖=linux glibc+musl 静态、
  macOS、Windows；`shadow-cli` main.rs `#[global_allocator]` 单点接线，回归=soak 门禁
  自动对账（结构守卫钉死分配器在场）。

## 边界

### 允许修改
- crates/shadow-cli/tests/profile/**
- crates/shadow-cli/src/main.rs（全局分配器接线，2026-10-04 方案 B 修订）
- crates/shadow-cli/Cargo.toml（mimalloc 依赖行）
- Cargo.toml（workspace mimalloc 依赖行）
- doc/prd.md（REQ-SHADOW-005 指标行与测量协议行）
- doc/hld.md（指标行）
- specs/shadow-001-workspace.spec.md（指标场景行）
- knowledge/requirements/**（REQ-SHADOW-005 同步行）
- specs/shadow-233-resource-profile.spec.md

### 禁止做
- 不动任何其他产品运行路径代码（`src/**` 生产段零改动；`#[cfg(test)]` 模块与
  main.rs 的分配器接线除外）
- 不新增 workspace 外第三方依赖；不放宽既有 lint/测试门禁
- 不在正常 `cargo test` 路径引入分钟级用例（长跑一律 `#[ignore]`）
- 不做人工满载压测；采样与门禁判定不写死伪造数据（mock provider 是被测系统外的受控
  供给，不属占位代码）

### 排除范围
- 堆级剖析器集成（dhat/jemalloc/valgrind）
- serve/WebUI/subagent/真实 provider 长跑面
- 非 linux 测量 API（mac/win 等价接口）
- 800MB 根因修复本体——已随批实施：2026-10-04 用户定夺方案 B（mimalloc 全局分配器），
  从本条移出

## 完成条件

### Rule: proc-sampling — /proc 采样器

场景: 采样行解析全字段
  测试:
    过滤: test_sampler_parses_proc_sample_fields
    层级: 集成
  假设 注入字段齐全的 /proc 样本文本
  当 采样器解析该文本
  那么 rss_kb、utime、stime、rchar、wchar、read_bytes、write_bytes、threads、fds
    全部解析为记录值
  并且 解析值与样本常量逐字段相等

场景: 畸形与缺字段容错
  测试:
    过滤: test_sampler_tolerates_malformed_proc
    层级: 集成
  假设 注入缺行或含非数字段的 /proc 文本
  当 采样器解析该文本
  那么 缺失字段产出 None 且不 panic
  并且 可解析字段仍返回记录值

场景: CPU 单核百分比换算
  测试:
    过滤: test_cpu_percent_from_tick_delta
    层级: 集成
  假设 两次采样 tick 差为 "100"、CLK_TCK 为 "100"、间隔 "2" 秒
  当 换算 CPU 百分比
  那么 结果为 "50.0"

场景: 平台门分支
  测试:
    过滤: test_platform_gate_linux_or_unsupported
    层级: 集成
  假设 构建目标为任意平台
  当 调用采样入口
  那么 linux 上返回采样值
  并且 其余平台返回 Unsupported 且编译通过

### Rule: gates-summary — 稳态门禁与 summary

场景: 稳态窗取静默末段
  测试:
    过滤: test_summary_steady_window_uses_idle_tail
    层级: 集成
  假设 采样序列含 turn 相位高峰与 idle 相位平稳段
  当 计算 summary
  那么 稳态统计只取静默窗末 "60" 秒采样集
  并且 turn 相位峰值不出现在稳态统计

场景: 稳态 RSS 超门判 FAIL
  测试:
    过滤: test_gate_rss_fails_over_budget
    层级: 集成
  假设 稳态 RSS 为 "60000" KB
  当 门禁判定
  那么 结果为 FAIL 且门行标明 "51200" KB 预算

场景: 稳态 RSS 达标判 PASS
  测试:
    过滤: test_gate_rss_passes_within_budget
    层级: 集成
  假设 稳态 RSS 为 "40000" KB
  当 门禁判定
  那么 结果为 PASS

场景: 稳态 CPU 超门判 FAIL
  测试:
    过滤: test_gate_cpu_fails_over_four_percent
    层级: 集成
  假设 稳态 CPU 为 "7.5" %
  当 门禁判定
  那么 结果为 FAIL 且门行标明 "4" % 预算

场景: 静默写盘超门判 FAIL
  测试:
    过滤: test_gate_steady_write_fails_over_budget
    层级: 集成
  假设 静默窗写盘速率为 "256" KB/min
  当 门禁判定
  那么 结果为 FAIL 且门行标明 "128" KB/min 预算

场景: 峰值只上报不设门
  测试:
    过滤: test_summary_reports_peaks_without_gating
    层级: 集成
  假设 采样序列含 RSS 峰值超过稳态预算
  当 输出 summary
  那么 峰值出现在报告行
  并且 判定结果不因峰值翻转

场景: 增长斜率报告
  测试:
    过滤: test_summary_reports_growth_slope
    层级: 集成
  假设 首静默窗稳态 "40000" KB、末静默窗稳态 "46000" KB
  当 输出 summary
  那么 报告含两窗差值 "6000" KB 的增长行

### Rule: mock-provider — mock 供给面

场景: 文本回合应答
  测试:
    过滤: test_mock_serves_text_turn
    替身: axum 进程内 mock（无外部服务）
    层级: 集成
  假设 mock server 已绑定回环临时端口
  当 openai 兼容客户端连续提交 "20" 次 `/chat/completions` 子请求（无 task 工具声明）
  那么 前 "19" 次响应各含 bash 大输出工具调用
  并且 第 "20" 次响应含脚本化助手文本且 HTTP "200"

场景: 工具调用脚本轮换
  测试:
    过滤: test_mock_rotates_tool_call_script
    替身: axum 进程内 mock（无外部服务）
    层级: 集成
  假设 脚本序列为 task、bash 大输出、bash 大输出、task、文本收尾
  当 连续提交 "5" 次父请求（携 task 工具声明）与 "1" 次子请求（无 tools 声明）
  那么 第 "1" 次与第 "4" 次响应含 task 工具调用
  并且 第 "2" 次与第 "3" 次响应含 bash 大输出调用
  并且 父第 "5" 次与子请求均纯文本收尾

场景: 畸形请求拒绝
  测试:
    过滤: test_mock_rejects_malformed_request
    层级: 集成
  假设 mock server 在跑
  当 提交缺失 messages 字段的请求体
  那么 响应状态码为 "400"

场景: 回环临时端口绑定
  测试:
    过滤: test_mock_binds_ephemeral_loopback
    层级: 集成
  当 启动 mock server
  那么 监听地址为 127.0.0.1 且端口为 "0" 系统分配
  并且 实际绑定地址暴露给驱动面

### Rule: soak-drivers — 双驱动面

场景: 进程内面缩尺冒烟
  测试:
    过滤: test_inprocess_face_smoke_drives_turns
    层级: 集成
  假设 mock server 与临时工作目录就绪
  当 进程内面驱动 "3" 回合并逐回合采样
  那么 每回合产出 turn_completed 且采样序列非空
  并且 结束后 Model 弃置无 panic

场景: 子进程面缩尺冒烟
  测试:
    过滤: test_child_face_smoke_spawns_and_samples
    层级: 集成
  假设 mock server、临时 SHADOW_HOME 与项目 shadow.toml 就绪
  当 子进程以 rpc 模式孵化并驱动 "3" 回合
  那么 /proc 净采样序列非空且子进程回合完成
  并且 孵化参数含 "--no-approve"

场景: 全栈面缩尺冒烟
  测试:
    过滤: test_interactive_face_smoke_spawns_and_samples
    替身: script pty + axum 进程内 mock（无外部服务）
    层级: 集成
  假设 mock server 与临时项目目录就绪且目录含 agent 定义
  当 真二进制以 interactive TUI 经 pty 孵化并排队喂入 "2" 回合提示
  那么 pty 输出被持续排水且采样序列非空
  并且 退出臂收尸后无残留进程

场景: 相位标签翻转
  测试:
    过滤: test_phase_tags_follow_turn_boundaries
    层级: 集成
  假设 驱动面依次经历回合与静默段
  当 读取采样序列
  那么 回合期间相位为 turn、静默期间为 idle
  并且 边界对齐回合完成点

场景: 长跑本体带 ignore 且常规用例非 ignore
  测试:
    过滤: test_structural_soak_entry_ignored
    层级: 集成
  假设 测试目标源文件在 `tests/profile/` 下
  当 结构守卫扫描属性行
  那么 长跑入口函数携带 #[ignore]
  并且 正常用例函数不带 #[ignore]

场景: 测量协议环境覆盖
  测试:
    过滤: test_soak_env_overrides_scale_workload
    替身: 进程内环境变量注入（无外部服务）
    层级: 集成
  假设 环境含 `SHADOW_SOAK_TURNS` 为 "5"、`SHADOW_SOAK_IDLE_SECONDS` 为 "2"
  当 驱动面在 `timeout 900` 壳层预算内装载测量协议配置
  那么 回合数按 "5" 缩放
  并且 静默时长按 "2" 秒缩放

场景: 采样 JSONL 回读
  测试:
    过滤: test_samples_jsonl_roundtrip
    层级: 集成
  假设 一次缩尺采样已落盘 samples.jsonl
  当 回读该文件重算 summary
  那么 回读 summary 与内存 summary 逐字段一致

场景: 预算超限中止
  测试:
    过滤: test_soak_budget_timeout_marks_partial
    层级: 集成
  假设 时间预算设为极小值
  当 长跑触达预算上限
  那么 驱动中止且报告标 partial
  并且 不再孵化后续回合

场景: 子进程收尸足迹归零
  测试:
    过滤: test_child_face_reaps_process_on_exit
    层级: 集成
  假设 子进程面缩尺冒烟已结束
  当 驱动面执行收尸臂
  那么 子进程已退出且无同名残留进程

场景: 门禁 FAIL 非零退出
  测试:
    过滤: test_soak_fails_when_gate_fails
    层级: 集成
  假设 注入超预算的合成采样序列
  当 报告器出 summary
  那么 报告器返回失败且逐门 FAIL 行在场

### Rule: doc-truth — 指标归真

场景: PRD 内存指标修订为 50MB
  测试:
    过滤: test_prd_memory_metric_line_50mb
    层级: 集成
  假设 硬上限为 "50MB"（2026-10-04 定夺，旧 "80MB" 作废）
  并且 仓库工作树就绪
  当 结构守卫扫描 doc/prd.md、doc/hld.md 与 shadow-001 场景行
  那么 REQ-SHADOW-005 的 statement 与 acceptance 携 "50MB"
  并且 三处文件不再有 "80MB" 旧指标残行

场景: 全局分配器钉定在场
  测试:
    过滤: test_structural_global_allocator_pinned
    层级: 集成
  假设 仓库工作树就绪
  当 结构守卫扫描 crates/shadow-cli/src/main.rs
  那么 入口携带 #[global_allocator] 且分配器为 mimalloc `MiMalloc`
