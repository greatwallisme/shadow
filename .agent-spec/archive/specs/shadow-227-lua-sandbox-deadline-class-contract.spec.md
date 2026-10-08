spec: task
name: "Lua 沙箱 deadline 类级合约与宿主暴露面加固（077 同形态）"
inherits: project
tags: [lua, sandbox, security, class-level, wire-v27, hardening, done]
depends: [shadow-015-lua-runtime, shadow-016-lua-stdlib, shadow-077-m2-lua-plugin-trust-hardening, shadow-164-m4-lua-agents-flags-extension-wiring]
estimate: 3d
---

## 意图

处置 2026-10-01 lua 模块评估的 8 项 finding，其中前两项共享同一根因——「沙箱约束只在
主线程与事后层成立」这一**类**没有统一不变量：

1. **协程完全绕过 deadline（P2，PoC 实测永久挂死）**：`install_hooks`（sandbox.rs:499-528）
   经 `Lua::set_hook` 装 mlua `HookKind::Thread` 主 state 钩（state.rs:756-761）；Lua 5.4
   hook 是 per-`lua_State`，协程不继承。Lua 层 `coroutine.create`/`coroutine.wrap` 在 C
   lcorolib 内直接 `lua_newthread`，不经 mlua Rust 路径的 global-hook 继承（raw.rs:656-657
   只覆盖 `Lua::create_thread`）。`coroutine` 不在 hide 列表（sandbox.rs:386）——
   `coroutine.wrap(function() while true do end end)()` 死循环，watchdog 翻旗标无人读，
   `call()` 持 VM Mutex 永不返回（sandbox.rs:276-288），该 VM 上所有工具与 slash 命令挂死
   （shadow-commands 共享此 VM，commands.rs:228 同步 dispatch）。077 封的「pcall 吞超时」
   escalation 同样只在主线程成立。内存上限不受影响（分配统计全局）。
2. **装载根黑名单（P2）**：`Lua::new()` = `StdLib::ALL_SAFE`（sandbox.rs:151；mlua
   stdlib.rs:100 位掩码含 IO/OS/PACKAGE 仅排 DEBUG/FFI），hide-list（sandbox.rs:385-389）
   是事后兜底，持引用对象可逃逸。shadow.os/shadow.time/shadow.env 替代面已存在（util.rs），
   白名单装载根的兼容前提成立。
3. **`LuaTool::run` async future 内阻塞直呼（P3）**：tool.rs:61-85 三次加锁零
   `spawn_blocking`；Global tier 脚本工具跑 `shadow.http`（http.rs:104-110 自证阻塞原生
   调用）钉死一个 tokio worker，并发 batch 可被 N 个脚本工具逐个占满。附带真缺陷：运行期
   从不 drain `terminal_text`（仅装载期 tool.rs:243），`shadow.terminal.write` 无限累积
   且永不浮出。
4. **宿主暴露面缺失（P2）**：日志 / 内存 / CPU 时间 / 异常信息无结构化宿主面——现状仅
   SandboxError 错误串与装载期 terminal_text。

加四个 P4：`SandboxError::Path` 死变体（全仓零构造点，fs 越界实际走 RuntimeError）；
watchdog SeqCst 过重（finish_watchdog 的 join happens-before 已保证正确性）；
`header_pairs`/`install_json` 表→JSON→表往返整数键混同（http.rs:76 from_value 管道，
`{[10]="x"}` 与 `{["10"]="x"}` 不可分）；`LUA_VERSION` 手写常量与 `_VERSION` 断言双源
（lib.rs:32 与 tests.rs:258-266 各自维护）。

本合约把「deadline 对一切 Lua 执行路径不可逃逸」立为类级不变量（077 同形态），并同批
落白名单装载根、阻塞纪律、宿主暴露面（wire v27）与四个 P4。

## 已定决策

- **类级不变量**：`deadline` 对一切 Lua 执行路径不可逃逸——主线程、`coroutine.create`、
  `coroutine.wrap`、嵌套协程、协程内 pcall 吞噬全部在 instruction hook 覆盖内
  （2026-10-01 评审清偿：escalation 逐线程各自升级——每个观测到 deadline 的线程都把自己
  升为 per-instruction，共享一次性升级旗标退役；否则第二个线程的 pcall 循环会永久捕获
  count-hook 的可捕超时错误，deadline 挂死回归）
- **协程覆盖机制**：sandbox 安装期 shadow `coroutine.create`/`coroutine.wrap`（保存原实现
  委托调用），新线程经 mlua `Thread::set_hook` 装 deadline hook；escalation 经
  `Lua::current_thread()` + `Thread::set_hook` 升级 per-instruction（077 escalation 语义
  逐线程复刻；2026-10-01 评审清偿：`deadline` 旗标全沙箱共享、升级逐线程各自发生）
  ——`wrap` 面经 Lua 层 trampoline 复刻原生语义（resume 后 `error(v, 0)` 重抛**原错误值**，
  非 Rust 侧 resume：mlua `pop_error` 会把非字符串错误对象摊平为 tostring 串）
- **装载根白名单**：`Lua::new_with(StdLib::TABLE | STRING | MATH | COROUTINE | UTF8, ..)`——
  io/os/package/require 从装载根不存在；mlua 无 BASE 常量且 `_G`/base 库无条件装载
  （raw.rs:142），print/dofile/load 由 hide-list 承担；`os.date`/`os.clock`/`os.getenv`
  退役为已知限界（shadow.time/os/env 替代面既有，不补 shadow.time.date）；016 的
  14 模块集不增删
- **阻塞纪律**：`LuaTool::run` 的 json 转换 + call + 渲染全程 `spawn_blocking`
  （`RegistryKey` 入 `Arc` 跨闭包，mlua registry_key.rs:99 证实 Send+Sync）；
  shadow-commands `dispatch` 同步面保持（阻塞 ≤sandbox timeout 有界），文档化不重构
- **宿主暴露面**：`LuaSandbox` 每 run 出 `SandboxRunReport`（墙钟 + per-thread CPU time +
  `used_memory` + Limit/Script 分类错误 + per-run drain 的 terminal 文本字节帽）；工具
  通道经 `ToolContext` 报告槽（每调用先排空防串线）→ `ToolCallOutcome.lua_report` →
  `EventKind::LuaRunReport` wire v27 专属词汇落会话 JSONL（2026-10-01 评审清偿：报告排水
  不分成败臂——`call` 结果与报告同出 spawn_blocking，失败运行同样出报告且 `ok=false`/
  `error_kind`/`error` 生产可达；error 消息字节帽与 terminal 帽同形；墙钟取点先于 watchdog
  join，join 等待不入墙钟；子代理 origin 报告入 `persists_mid_turn` 持久化臂（225
  FileChangeNotice 同形），audit-in 承诺全场景兑现；TUI 通知行只渲染 `error_kind` 分类，
  错误原文与 terminal 文本同样不作为时间线内容）
- **CPU time 取平台真值，零新增第三方依赖**：linux `clock_gettime(CLOCK_THREAD_CPUTIME_ID)`
  （libc 既有依赖）、macos mach `thread_info` 自声明 FFI、windows `GetThreadTimes`
  （workspace `windows-sys` 增 feature，非新依赖）；采样点在 VM 执行线程（arm/finish 同线程）
- **wire v27**：`CURRENT_SESSION_VERSION` 26→27 + `SESSION_VERSION_LUA_RUN_REPORT = 27` +
  迁移步 + rollout redact 穷尽臂 + audit summary 臂 + TUI dim 渲染 + 155 record-sample
  资产 + 计数钉三族（225 的 v26 同款全套仪式）
- **P4 批**：`SandboxError::Path` 变体删除；watchdog 原子序收敛 `Relaxed`（正确性由 join
  happens-before 承载；2026-10-01 评审清偿：升级随一次性旗标退役，全沙箱无 SeqCst 点）；
  `header_pairs` 改 mlua 表遍历（整数键具名拒绝，string→string 语义收紧；缺省形态——
  未传 headers——按空 headers 执行，None 与非 table 分流，081 只增不改）；`shadow.json`
  往返键型限界文档化+行为钉；`LUA_VERSION` 测试同源钉（断言拼常量，单一手写点）

- 报告排水对称（2026-10-05 批3c修订，第三方复审 lua L-4）：`take_run_report` 在无已完成 run（报告 None）时同样无条件排水 terminal 缓冲——残留 terminal 文本不再串入下一次有报告的 run；报告内 terminal 文本仍过字节帽。终形含 per-run 归属前移：`finish_run` 在报告槽写入时即排水并附加本 run 的 terminal（槽位逐 run 替换，原形下未取走的报告会携带后继 run 的缓冲=前 run 残留搭车）；take 侧无条件排水保留，兜住命令桥直调 `sandbox.call`（不经 finish）的写入残留

## 边界

### 允许修改
- crates/shadow-lua/**（sandbox.rs / tool.rs / lib.rs / stdlib/http.rs / stdlib/text.rs / 测试）
- crates/shadow-core/src/tools/mod.rs、tools/orchestrator.rs、agent/turn.rs、agent/hooks.rs、agent/mod.rs
- crates/shadow-protocol/src/event.rs
- crates/shadow-rollout/src/store.rs、crates/shadow-audit/src/lib.rs
- crates/shadow-contract/**、crates/shadow-tui/src/render/mod.rs、crates/shadow-cli/src/run.rs
- 根 Cargo.toml（workspace windows-sys features 增项）
- specs/shadow-015/016/077/164 修订注（折叠既有 bullet）

### 禁止做
- 不增删 stdlib 14 模块集（016 HLD 定案）；不给脚本新增 `shadow.*` 之外的通道
- 不引入新第三方依赖（CPU time 手搓；windows-sys 只是既有依赖的 feature 增项）
- 不改 077 层仲裁与 `register_extension` 语义；不改 sandbox 内存上限与 timeout 配置语义
- 不把 shadow-commands `dispatch` async 化
- 不做指令计数（CPU 真值已定，instruction hook 保持 deadline 单职责）

## 排除范围

- shadow-commands 命令臂的 LuaRunReport 事件发射（同步 dispatch 无 ToolContext，文档化
  为有界面）
- `os.date` 格式化替代面（未来需要时另立）
- sampling / elicitation（226 已排除另立）

## 完成条件

### Rule: deadline-inescapable — deadline 对一切 Lua 执行路径不可逃逸

场景: 协程死循环被 deadline 击杀（critical）
  标签: critical
  测试:
    过滤: test_coroutine_infinite_loop_killed_by_deadline
    层级: 单元
  假设 沙箱 timeout 配置为 200ms
  当 脚本执行 `coroutine.wrap(function() while true do end end)()`
  那么 调用在 5s 内返回 Limit 超时错误（不再永久挂死、不再占死 VM Mutex）

场景: 协程内 pcall 吞噬超时仍被击杀
  测试:
    过滤: test_coroutine_pcall_timeout_swallow_escalated
    层级: 单元
  当 协程体内以 pcall 包裹死循环试图吞掉超时错误
  那么 escalation 升级 per-instruction 后超时错误仍逃出（077 语义逐线程复刻）

场景: 嵌套协程死循环被击杀
  测试:
    过滤: test_nested_coroutine_deadline
    层级: 单元
  当 协程再 resume 子协程死循环
  那么 仍在 deadline 内被杀（hook 覆盖链不因嵌套断裂）

场景: 第二线程 pcall 循环不再逃逸 deadline（评审清偿）
  测试:
    过滤: test_pcall_loop_on_second_thread_still_killed
    层级: 单元
  当 协程先观测到 deadline 并升级后，主线程以 pcall 循环反复捕获 count-hook 超时错误
  那么 主线程在自身下一次 hook 触发时也升级 per-instruction 并被击杀（升级逐线程各自发生，
    调用限 5s 内返回 Limit）

场景: wrap 错误对象保真（评审清偿）
  测试:
    过滤: test_shadowed_wrap_preserves_error_object
    层级: 单元
  当 协程体内 `error({code=42})` 且调用方以 pcall 捕获
  那么 捕获值仍是原 table（`.code == 42`，非 tostring 摊平串）

场景: 协程 shadow 不改 wrap 语义
  测试:
    过滤: test_shadowed_coroutine_wrap_semantics
    层级: 单元
  当 shadow 后的 `coroutine.wrap` 正常 yield、返回与出错
  那么 值透传与错误浮出语义与原生一致（shadow 只加 hook 不改行为）

场景: 结构守卫——协程 shadow 必装 per-thread hook
  测试:
    过滤: test_coroutine_shadow_installs_thread_hooks_structural
    层级: 单元
  当 静态扫描 sandbox.rs 的协程安装面
  那么 `coroutine.create`/`coroutine.wrap` shadow 路径均含 `Thread::set_hook`
    （whitespace-flattened needle）

### Rule: load-root-whitelist — Lua 自身库白名单装载根

场景: io/os/package 从装载根不可达（critical）
  标签: critical
  测试:
    过滤: test_load_root_whitelist_excludes_io_os_package
    层级: 单元
  当 脚本触 `os` / `io` / `package` / `require` 全局
  那么 查得 nil（装载根缺席，非事后摘除）

场景: 白名单六库与 14 模块集不回归
  测试:
    过滤: test_load_root_whitelist_keeps_safe_globals
    层级: 单元
  当 检查 `Lua::new_with` 白名单六库的全局面与 shadow.* 14 模块
  那么 全部在位（`test_plugin_source_trust_tiering` 同跑不回归）

场景: 直呼系统 API 仍拒
  测试:
    过滤: test_direct_syscall_rejected
    层级: 单元
  当 脚本执行 `os.execute("echo hi")` 或 `io.open("x", "w")`
  那么 调用被拒（015 场景语义演进：错误形态为全局缺席，修订注入 015）

### Rule: blocking-discipline — 脚本执行不钉死 async worker

场景: 结构守卫——LuaTool::run 必经 spawn_blocking
  测试:
    过滤: test_lua_tool_run_uses_spawn_blocking_structural
    层级: 单元
  当 静态扫描 tool.rs 的 run 实现
  那么 json 转换 + call + 渲染整体在 `spawn_blocking` 闭包内（whitespace-flattened needle）

场景: 长脚本工具不迟滞并发派发
  测试:
    过滤: test_long_script_tool_does_not_stall_concurrent_dispatch
    层级: 集成
  假设 一个长脚本工具与一个内建工具并发派发
  当 长脚本占住自身 VM 至 sandbox timeout
  那么 内建工具在其预算内先完成（async worker 未被钉死）

场景: 运行期 terminal 输出 per-run drain 且字节帽
  测试:
    过滤: test_runtime_terminal_output_drained_and_capped
    层级: 单元
  当 工具运行中脚本 `shadow.terminal.write` 超帽文本
  那么 报告携带帽内截断文本，缓冲不再无限累积

### Rule: host-exposure — RunReport 经 wire v27 落宿主

场景: Lua 工具运行后 LuaRunReport 事件落会话（critical）
  标签: critical
  测试:
    过滤: test_lua_run_report_event_lands_in_session
    层级: 集成
  当 一个 Lua 工具成功运行
  那么 会话事件流出 `LuaRunReport`（墙钟 / CPU / 内存字段非零，terminal 文本在帽内）

场景: 异常 run 携带分类错误
  测试:
    过滤: test_lua_run_report_error_face
    层级: 集成
  当 脚本运行超时
  那么 事件错误字段带 Limit 分类（非裸错误串）

场景: 非 Lua 工具零事件且槽位不串线
  测试:
    过滤: test_non_lua_tools_emit_no_report
    层级: 集成
  当 内建工具在 Lua 工具之后运行
  那么 无 LuaRunReport 事件（报告槽每调用先排空，不误挂前一调用）

场景: 失败运行同样出报告且不串线（评审清偿）
  测试:
    过滤: test_failing_lua_tool_emits_run_report
    层级: 单元
  当 脚本工具先 `shadow.terminal.write` 再抛错，随后同沙箱另一工具成功运行
  那么 失败调用报告槽携带 `ok=false`/`error_kind`/帽内 terminal 文本，成功调用只携带自身
    报告（失败路径排水，历史累积不归到后继成功运行）

场景: 报告错误消息字节帽（评审清偿）
  测试:
    过滤: test_lua_report_error_message_capped
    层级: 单元
  当 脚本以超长错误串失败
  那么 报告 `error` 在帽内截断（与 terminal 帽同形，wire 面无无界字符串）

场景: 墙钟采样先于 watchdog join（评审清偿）
  测试:
    过滤: test_wall_sampled_before_watchdog_join_structural
    层级: 单元
  当 静态扫描 sandbox.rs 的 run 收尾面
  那么 ended 取点先于 `finish_run` 且 `finish_run` 不再调 `started.elapsed()`（join 等待不入墙钟）

场景: 子代理来源报告持久化（评审清偿）
  测试:
    过滤: test_lua_run_report_persists_from_child_origin
    层级: 单元
  当 `persists_mid_turn` 收到带子代理 origin 的 `LuaRunReport`
  那么 返回 true（225 FileChangeNotice 同形；audit-in 承诺全场景兑现）

场景: mac CPU FFI 布局字段齐全（评审清偿）
  测试:
    过滤: test_mach_thread_basic_info_layout_structural
    层级: 单元
  当 静态扫描 sandbox.rs 的 macos cfg 臂
  那么 `ThreadBasicInfo` 含 `run_state` 与 `suspend_count` 字段（count 与
    THREAD_BASIC_INFO_COUNT 对齐，防 KERN_INVALID_ARGUMENT 恒败致 CPU 面静默缺席）

场景: per-thread CPU time 平台采样非零
  测试:
    过滤: test_thread_cpu_time_sampling
    层级: 单元
  当 在执行线程采样 CPU time 两次并夹一段真实计算
  那么 差值非零（linux/macos/windows 各自 cfg 臂编译执行）

场景: wire v27 迁移步与探针
  测试:
    过滤: test_wire_v27_migration_and_probe
    层级: 单元
  当 `CURRENT_SESSION_VERSION` 升 27 且 `SESSION_VERSION_LUA_RUN_REPORT` 注册
  那么 迁移步注册、future 探针 28、计数钉三族同步（225 v26 同款仪式）

场景: TUI 渲染报告事件
  测试:
    过滤: test_tui_renders_lua_run_report
    层级: 单元
  当 LuaRunReport 事件到达渲染层
  那么 以 dim 行渲染（FileChangeNotice 通知行同族；失败臂只出 `error_kind` 分类，
    错误原文与 terminal 文本不渲染）

场景: rollout redact 臂清洗脚本面
  测试:
    过滤: test_redact_lua_run_report_sanitizes
    层级: 单元
  当 redact_event 处理带凭证形标记的 LuaRunReport
  那么 错误体与 terminal 文本被清洗、数值面原样（穷尽臂纪律）

场景: 审计 summary 臂只载代价形状
  测试:
    过滤: test_audit_projects_lua_run_report
    层级: 单元
  当 审计投影处理 LuaRunReport
  那么 summary 载 ok/wall/cpu/mem 形状且 terminal 文本不入 summary

场景: 无报告臂同样排水 terminal
  测试:
    过滤: test_take_run_report_none_drains_terminal
    层级: 单元
  假设 一次 run 只写 terminal 未产出报告（排水先于报告取走）或报告已被取走
  当 再次调用 `take_run_report`
  那么 返回 None 且 terminal 缓冲已清空（残留不串入后续报告）

### Rule: hardening-batch — P4 清偿

场景: SandboxError::Path 变体退役
  测试:
    过滤: test_sandbox_error_path_variant_absent
    层级: 单元
  当 全仓扫描 `SandboxError::Path`
  那么 零定义零引用（死变体删除）

场景: watchdog 原子序收敛 Relaxed
  测试:
    过滤: test_watchdog_ordering_relaxed
    层级: 单元
  当 静态扫描 sandbox.rs 的 watchdog 面
  那么 deadline/cancel 旗标 store/load 均 `Relaxed`（正确性由 join happens-before 承载）

场景: LUA_VERSION 与 _VERSION 同源
  测试:
    过滤: test_vendored_runtime_consistent
    层级: 单元
  当 vendored 运行时一致性测试运行
  那么 `_VERSION` 断言拼 `LUA_VERSION` 常量（单一手写点）

场景: http headers 整数键具名拒绝
  测试:
    过滤: test_http_headers_integer_key_rejected
    层级: 单元
  当 `header_pairs` 收到整数键 headers 表
  那么 具名拒绝（mlua 表遍历，string→string 语义收紧）

场景: shadow.json 往返键型限界钉定
  测试:
    过滤: test_json_roundtrip_integer_key_shape
    层级: 单元
  当 `shadow.json` encode 整数键表
  那么 整数键被具名拒绝且 `"10"` 键解码为字符串键（serde 管道限界文档+测试钉定）
