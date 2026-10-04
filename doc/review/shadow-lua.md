# 审核报告：shadow-lua（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码 + 旧 finding 逐条复核 + 生产接线点核对；未跑 cargo） |
| crate 规模 | 4243 行 / 12 文件（生产 ≈2352：`lib.rs`38 + `register.rs`58 + `sandbox.rs`915 + `tool.rs`416 + `stdlib/{mod,fs,text,util,process,http}.rs` 759；测试 ≈1891：`src/tests.rs`1169 + `stdlib/tests.rs`688 + `util.rs` 内联 34） |
| 依赖位置 | **上游**：`shadow-core`（`Tool`/`ToolRegistry`/`ExtensionTier`/`LuaRunReport`）、`shadow-protocol`（HTTP 单源 081、`SENSITIVE_KEYS`、`CHILD_OUTPUT_CAP_BYTES`/`TRUNCATION_MARKER`、`fnv1a`）、`mlua 0.12`（workspace 钉 `vendored`/`lua54`/`send`/`serde`，见根 `Cargo.toml:74`）、`flate2`/`glob`/`regex`/`chrono`/`futures`；`libc`（仅 unix）、`windows-sys`（仅 windows）。**反向**：`shadow-cli/src/run.rs:1767` `wire_lua_into_registry*`、`shadow-commands`（`commands.rs`/`lib.rs:7`）。 |
| 参照合约 | 015（运行时）/ 016（stdlib）/ 077（信任加固）/ 164（生产接线）/ 227（deadline 类级合约 + 宿主暴露面 + wire v27）；交叉 014、081、127 R8 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未跑真实脚本；未审 shadow-hooks 生产链路与 slash 命令装载器（crate 范围外），未审其它 crate 内部实现 |

## 0. 结论摘要

**227 的类级不变量在本 crate 内落地扎实、且经测试钉死：deadline 对主线程 / `coroutine.create` / `coroutine.wrap` / 嵌套协程 / 协程内 `pcall` 全部不可逃逸（逐线程 escalation），装载根白名单化，`LuaTool::run` 全程 `spawn_blocking` 不再钉 async worker，per-run `SandboxRunReport` 成败双排水并经 wire v27 落会话。旧报告最重的两条生产断链：LU-2（运行期 terminal 丢失）已彻底修复；LU-1（命令/hook 通道零生产消费）仍在，但 164 已把它从「静默」改写为「具名诊断的已知限界」——残留问题降级为 015 场景措辞与 164 决策之间的相互矛盾。**

**本轮新发现集中在「宿主侧资源面」与「原生阻塞调用不被 deadline 钳位」两条线上：** 227 给 `process`/`http` 显式传了 `sandbox_timeout`，却把同族的 `shadow.fs` 落在 deadline 覆盖之外（instruction hook 无法中断阻塞原生调用），根内 FIFO / 超大文件可永久挂住 VM Mutex；`shadow.terminal.write` 的 Collected 缓冲只在**排水时**截到 2048 字节，**写入时**无上限（Lua 内存上限不约束 Rust `String`）。另有 `script_timeout` 在 sandbox_timeout=0 时把任意正超时钳成 1ns、panic 路径 report=None 时 terminal 文本漏排水、`render_result` 对 Lua 字节串走 lossy 转换等 P3/P4。

| 编号 | 严重度 | 一句话 | 位置 | 类别 |
| --- | --- | --- | --- | --- |
| LU-1 | P2 | Lua 命令 / hook 通道仍零生产消费；015「注册 hook…与外部命令 hook 同序执行」场景与实现不符 | `tool.rs:277-291`；`shadow-commands/src/commands.rs:367`、`lib.rs:7` | 旧 finding 仍存在 |
| LU-3 | P2/P3 | `spawn_blocking` 已不钉 async worker，但外层 `Cancel` 超时 drop future 无法取消已派发的阻塞任务（持 VM 锁跑到沙箱 deadline） | `tool.rs:85-95`；`orchestrator.rs:555-575` | 旧 finding 部分修复 |
| L-1 | P2 | `shadow.fs` 原生调用不在 deadline 钳位内：根内 FIFO/超大/慢文件可永久阻塞，钳住 VM Mutex，阻塞池线程泄漏 | `stdlib/fs.rs:16-59`；`stdlib/text.rs:97-131` | 本轮新发现 |
| L-2 | P3 | Collected terminal 缓冲写入侧无上限，227 字节帽只在排水施加 → 单次运行可撑大宿主内存 | `sandbox.rs:696-700` | 本轮新发现 |
| LU-4 | P3 | `fs.read_file` / `gzip_decompress` 仍无宿主侧字节上限（Rust 侧分配，Lua 内存帽管不到） | `stdlib/fs.rs:17-20`；`stdlib/text.rs:165-175` | 旧 finding 仍存在 |
| L-3 | P3 | `script_timeout` 在 `sandbox_timeout=0`（unbounded）时把任意正超时钳成 ~1ns，语义反转 | `stdlib/process.rs:201-209` | 本轮新发现 |
| L-4 | P3 | `take_run_report` 当 report 为 `None`（panic 早于 finish_run）时不排水 terminal → 残留文本串入下一次报告 | `sandbox.rs:512-521`；`tool.rs:105-113` | 本轮新发现 |
| LU-5 | P3 | doc 注释整体错位一个函数：`register_user_tools_ext` 零文档，陈旧「skipped tool names」仍在 | `tool.rs:189-198,205-226,265-293` | 旧 finding 仍存在 |
| LU-7 | P3 | `PoisonError::into_inner` 恢复语义在 5 处 `.expect()` 下失效；Collected 闭包把 `MutexGuard` 当 `Display` | `sandbox.rs:400-407,516-518,692-700` 等 | 旧 finding 仍存在 |
| LU-6 | P4 | 死/半死公开面：`tier()` 零调用者、`registration_summary` 仅测试、`register_user_tools` 静默丢弃 `overridden` | `sandbox.rs:410-413,459`；`tool.rs:226-235` | 旧 finding 部分修复 |
| L-5 | P4 | `render_result` 对 Lua `String` 走 `to_string_lossy`，二进制返回值静默损坏 | `tool.rs:136-150` | 本轮新发现 |
| L-6 | P4 | compression doc 声称 binary round-trip，但入参 `String`/出参 `read_to_string` 均要求 UTF-8，实为文本专用 | `stdlib/text.rs:150-153,165-175` | 本轮新发现 |

旧 finding 仍存在 5 条（LU-1/LU-4/LU-5/LU-6/LU-7，其中 LU-6 部分修复），旧 finding 部分修复 1 条（LU-3），已修复 1 条（LU-2）。本轮新发现 6 条。

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| LU-1 | Lua 命令 / hook 通道生产零消费 | **仍存在（措辞已缓和）** | 生产仍只消费 `shadow.register_tool`；`report_stored_registrations` 仍对 hooks/commands 发「registered but ignored」诊断 `tool.rs:277-291`；`lua_command` 唯一调用者仍是 `shadow-commands/src/tests.rs:72`，`Command::Lua` 除自身定义/分发外无生产构造点 `commands.rs:56-58,269,367`；015 场景仍写「hook 与外部命令 hook 同序执行」`specs/shadow-015-lua-runtime.spec.md:87-93`，而 `test_lua_registers_hook` 只断言沙箱内注册序与可调用性 `src/tests.rs:212-247`。164 已把该状态具名化 `specs/shadow-164-...:303-312` |
| LU-2 | 运行期 `shadow.terminal.write` 静默丢失 + 缓冲无界增长 | **已修复** | `LuaTool::run` 的 blocking 闭包内排空报告 `tool.rs:85-93`（`report: sandbox.take_run_report()`），`take_run_report` 经 `take_terminal_text` 收文本并 cap `sandbox.rs:512-521`，`channel_report` 投影 `terminal_output` `tool.rs:160-183`；成败双排水有测试钉住 `src/tests.rs:998-1108` |
| LU-3 | `LuaTool::run` 零 await 同步 future 绕过外层超时 | **部分修复** | 已改 `spawn_blocking` `tool.rs:85`，结构守卫 `src/tests.rs:1110-1126`，并发不钉 worker 测试 `src/tests.rs:1131-1169`；**残留**：`spawn_blocking` 派发的任务不可取消，`tool.rs:41` 仍 `InterruptBehavior::Cancel` + `tool.rs:47` `self_bounded:false`，外层 `timeout` 只能 drop join 句柄，阻塞线程会持 VM Mutex 跑到沙箱 deadline（orchestrator 注释自认此取舍 `orchestrator.rs:576-579`） |
| LU-4 | `fs.read_file` / `gzip_decompress` 无宿主侧字节上限 | **仍存在** | `stdlib/fs.rs:18` `std::fs::read_to_string(&target)` 无长度检查；`stdlib/text.rs:165-175` `GzDecoder::read_to_string(&mut out)` 无上限；二者分配在 Rust 侧，`lua.set_memory_limit` 不覆盖（`sandbox.rs:372-374`） |
| LU-5 | doc 注释整体错位一个函数 | **仍存在** | register_user_tools 的 doc（含 077 前陈旧「Returns the skipped tool names」）仍挂在 `fn lua_tool_error` 头上 `tool.rs:189-198`；目录加载器 doc 挂在 `pub fn register_user_tools` 上 `tool.rs:205-226`；`_ext` 的 doc 与 F9 doc 挤在 `fn report_stored_registrations` 上 `tool.rs:265-277`；`pub fn register_user_tools_ext`（`:293`）零文档 |
| LU-6 | 死公开面 | **部分修复** | `SandboxError::Path` 已删除（枚举仅 `Limit`/`Script` `sandbox.rs:76-84`，专门测试 `src/tests.rs:807`）；`LUA_VERSION` 现被版本断言消费 `lib.rs:35`+`src/tests.rs:269`（227 决策的单源化，判为合理保留）。**残留**：`tier()` 全仓零调用者 `sandbox.rs:410-413`；`registration_summary`/`RegistrationSummary` 仅测试 `sandbox.rs:459`+`src/tests.rs:180,222`；`pub fn register_user_tools` 生产零调用且丢弃 `UserToolsLoad.overridden` `tool.rs:226-235` |
| LU-7 | `PoisonError::into_inner` 两处误用 | **仍存在（且由 2 处增至 5 处）** | `take_terminal_text` `.map_err(into_inner).expect("terminal text lock")` `sandbox.rs:400-407`；同形无效恢复另见 `sandbox.rs:516-518,563-566,590-593,611-614`；Collected 写闭包仍把恢复出的 `MutexGuard` 经 `e.to_string()` 塞进错误串 `sandbox.rs:692-700` |

## 2. 本轮新发现

### L-1（P2）`shadow.fs` 原生调用不受 deadline 钳位，可永久挂住 VM

**位置**：`stdlib/fs.rs:16-21`（`read_file`）、`:28-36`（`write_file`）、`:40-59`（`list_dir`）；同族 `stdlib/text.rs:97-131`（`glob::glob`）。

227 的理由链明写「the instruction-hook watchdog cannot interrupt a native call」，因此给 `process`/`http` 显式传 `limits.timeout` 做墙钟钳位（`stdlib/mod.rs:51-53`、`process.rs:16-24`、`http.rs:180-186`）。但同属「阻塞原生调用」的 `shadow.fs` 三函数与 `glob.expand` 既无 deadline 也无线程/进程边界：

- `std::fs::read_to_string` 读一个根内 FIFO（用 `shadow.fs.write_file` 造不出 FIFO，但根内可存在既有 FIFO/命名管道/网络挂载上的慢文件）会**永久阻塞**；此时 instruction hook 不触发（不在 Lua 指令流上），watchdog 翻 `deadline` 旗标无人读，`call`/`exec` 持 `lua` Mutex 永不返回（`sandbox.rs:427-443,492-508`）。
- 由于 `LuaTool::run` 走 `spawn_blocking`，外层 `tokio::time::timeout` 只能 drop 句柄，**阻塞池线程泄漏**（tokio 阻塞池有上限，重复触发可耗尽）；同一脚本的其它工具与 slash 命令全部排队挂死（与 227 意图段描述的 pre-227 协程挂死同形，只是入口换成 fs）。
- 触发面：Project 脚本来自「受信项目」，Global 脚本来自操作员目录——非不可信输入，故非 P1；但一次误操作（脚本被指向根内 FIFO）即可冻结整个脚本工具的 VM，无自愈路径。

**建议修法**：与 `process`/`http` 同法——把 `sandbox_timeout` 传进 `fs`/`glob` 安装（`mod.rs` 已持有 `limits`），在 `read_file` 前用 `File::metadata().len()` 预检 + 非普通文件（`!is_file()`）直接拒绝，读路径改用「线程 + `recv_timeout`」或 `set_read_timeout` 类有界读；至少在 `# Known limit` 文档与 227 决策里显式登记「fs/glob 不在 deadline 覆盖内」，避免「deadline 不可逃逸」被读作对全部模块成立。

### L-2（P3）Collected terminal 缓冲写入侧无上限

**位置**：`sandbox.rs:696-700`。

```rust
let mut guard = buffer.lock()...?;
guard.push_str(&text);
guard.push('\n');
```

227 的字节帽（`RUN_TERMINAL_DRAIN_CAP=2048`）在 `take_run_report` → `cap_terminal_text` **排水时**施加（`sandbox.rs:120-131,512-521`），写入侧只 `push_str`。单次运行的循环写（如 `for i=1,1e9 do shadow.terminal.write("x"*1024) end`）可在 5s deadline 内把宿主 `String` 撑到数百 MB：每次调用传入的 Lua 串受 32 MiB 内存帽约束并随即释放，**累积的宿主缓冲不受该帽约束**。测试 `test_runtime_terminal_output_drained_and_capped`（`src/tests.rs:998-1028`）只验证排水后 ≤ cap，无法捕获写入侧膨胀。

**建议修法**：在写闭包内维护 `guard.len()`，达 `RUN_TERMINAL_DRAIN_CAP` 后置一个 `truncated` 标志并停止追加（首次截断后丢弃），排水时按标志补 `(truncated)`；可复用 `cap_text_bytes` 的语义到写侧。

### L-3（P3）`script_timeout` 在 `sandbox_timeout == 0` 时反转语义

**位置**：`stdlib/process.rs:201-209`。

```rust
let capped = secs.min(sandbox_timeout.as_secs_f64());
Duration::from_secs_f64(capped.max(EPSILON))
```

`sandbox_timeout=0` 表示 unbounded（`process.rs:48-52`、`sandbox.rs:52-55`）。此时任何正脚本超时 `secs` 被 `min(secs, 0.0)` 钳为 0，再 `.max(1e-9)` 得到 **1 纳秒**——「回退到沙箱上限」变成「立即超时」。默认 `SandboxLimits::default()` 为 5s（生产 `run.rs:1847,1857` 均传 default），故生产不可达；但这是公开 API 的语义缺陷：自建 embedder 设 `timeout: 0` 时，`run_with_timeout(cmd, 10)` 与 `run(cmd)` 行为背离。测试只覆盖有限 `sandbox_timeout`（`stdlib/tests.rs:455-507`）。

**建议修法**：显式分支——`if sandbox_timeout.is_zero() { return Duration::from_secs_f64(secs.max(EPSILON)); }`（保持「无上限」），或与 `run` 的 `Duration::ZERO = unbounded` 语义对齐；补一条 `sandbox_timeout=0` 的测试。

### L-4（P3）report 为 `None` 时 terminal 文本漏排水

**位置**：`sandbox.rs:512-521`。

```rust
let mut report = self.report.lock()...take();
if let Some(run) = report.as_mut() {
    run.terminal = cap_terminal_text(&self.take_terminal_text());
}
report
```

`take_terminal_text` 仅在 `report` 为 `Some` 时执行。`tool.rs:110` 的 join-failure 臂在 `spawn_blocking` **panic** 时调用 `take_run_report`——若 panic 发生在 `finish_run` 之前（`report` 仍为上一轮已排空后的 `None`），该 run 已写入的 terminal 文本不会被清空，会**串入下一次成功运行的报告**（正是 227 review fix 声称消除的 bleed 类；`src/tests.rs:1030-1081` 的「second run 恰好一份」断言覆盖的是正常失败路径，非 panic）。同理，`exec`/`eval`/`call` 若在 `finish_run` 前 panic（`expect` 锁中毒），也会留下未排水的 terminal。

**建议修法**：把 `take_terminal_text` 提到 `report` 的 `any` 之外无条件执行——先排水取文本，再决定是否挂到 report；这样 panic 路径也不残留。

### L-5（P4）`render_result` 对 Lua 字符串做 lossy 转换

**位置**：`tool.rs:136-150`。

```rust
mlua::Value::String(value) => value.to_string_lossy(),
```

Lua 5.4 字符串是字节串；脚本返回含无效 UTF-8 的字节串（例如 `string.char(0xff)`，或 compression 承诺的「binary-safe bytes」）时 `to_string_lossy` 以 U+FFFD 静默替换，模型收到的是被篡改的文本。ToolOutput 是 `String`（UTF-8 约束）导致无法无损承载，但至少应在非 UTF-8 时给出具名提示而非静默替换。

**建议修法**：`match value.to_str()`——合法 UTF-8 原样返回，否则走 JSON 序列化路径（字节数组）或加 `(non-UTF-8 bytes, lossy)` 标记。

### L-6（P4）compression doc 与实现不符（文本专用却声称 binary round-trip）

**位置**：`stdlib/text.rs:150-153`（doc）、`:158-175`（实现）；测试 `stdlib/tests.rs:384-406`。

doc 写「`gzip_compress` returns a Lua byte string … so binary content round-trips through `gzip_decompress` unmodified」，但 `gzip_compress` 入参是 `text: String`（只能收合法 UTF-8），`gzip_decompress` 用 `read_to_string` 读回（非 UTF-8 解压结果会 `InvalidData` 报错）。测试只覆盖 UTF-8 输入（含 emoji），未覆盖任意字节。属文档漂移，脚本作者据 doc 传二进制串会踩坑。

**建议修法**：把 doc 改为「UTF-8 文本往返」；若要真正 binary-safe，入参改 `Vec<u8>`、出参改 mlua 字节串。

## 3. 性能优化建议

1. **watchdog 线程每次运行创建 + 最长 10ms join 延迟**（`sandbox.rs:618-640,643-650`）：`spawn_watchdog` 每次 `exec`/`eval`/`call` 起一个 OS 线程，循环 `sleep(10ms)`，`finish_watchdog` 的 `join` 必须等其下一次醒来（`Ordering::Relaxed` + `cancel` 旗标）。快速调用（如 slash 命令、频繁工具调用）每次平白多一次线程创建/销毁 + 最多 10ms 结算延迟。建议改用 `std::sync::Condvar`/`mpsc::recv_timeout` 的「park 到 deadline 或被唤醒」，或复用一个 per-sandbox 定时线程，把结算延迟降到调度量级。
2. **`shadow.regex` 每次调用重编译**（`stdlib/text.rs:45,52`）：`Regex::new(&pattern)` 无缓存，脚本在循环里按同一 pattern 调用会重复编译。可在模块表闭包内放一个 `Mutex<HashMap<String, Regex>>` LRU（小容量），或文档提示脚本自行缓存。
3. **report/slot 分配**：每次成功运行都 `serde_json::to_string` + `cap_text_bytes` 分配（`tool.rs:147`、`sandbox.rs:128-136`）；对高频小结果可先判 `text.len()+... <= cap` 短路（`cap_text_bytes` 已短路），`channel_report` 无谓 `String` 克隆可再省。
4. **VM 复用已到位**：同一脚本的多个工具共享一个 `LuaSandbox`（`tool.rs:34-46`），运行串行化在 VM Mutex 上（`is_concurrency_safe:false` `tool.rs:42`）——符合 015 设计，不建议改成多 VM（会破坏脚本内共享 `shadow.register_*` 状态与单源 discipline）。
5. **CPU 采样**：`thread_cpu_time` 每 run 采两次（`sandbox.rs:562-568`）；linux `clock_gettime` 廉价，macOS 每次 `mach_thread_self`+`thread_info`+`mach_port_deallocate`（3 次 syscall）——量大时可只在 `wall` 超阈值时采样 CPU，或按 run 计费阈值采样。

## 4. 易用性优化建议

1. **补齐 `register_user_tools_ext` 文档**（见 LU-5）：这是生产唯一入口（`run.rs:1843,1852`），却零 rustdoc；同时把 `register_user_tools` 的「Returns the skipped tool names」（077 前语义，实际返回 `warnings`）改正。
2. **stdlib 函数级 `# Errors` / 返回语义**：`fs.read_file`（缺失文件报错而非 nil）、`fs.write_file`（越界具名拒绝）、`http`（非 2xx 报错不返 body）、`json`（整数键拒绝 / `"10"` 键解码为 string）目前只散落在 README 与个别 doc，建议在各 Lua 面 doc comment 收敛一句，降低脚本作者试错成本。
3. **错误信息统一前缀**：`SandboxError::Script` → `script error: {msg}`，`Limit` → `sandbox limit exceeded: {msg}`，工具层再包一层。建议保留一个稳定的机器可读 `error_kind`（已有）并在 README 给「脚本侧如何区分超时 vs 语法错」的示例（现有 README §6 只有现象表）。
4. **`shadow.strings.split` 空分隔符语义**：Rust `str::split("")` 会产生首尾空串（`["","a","b",""]`），与 Lua 生态常见 split 直觉不同；建议文档注明或对齐。
5. **`shadow.glob` 空 pattern / 元字符**：建议文档补「pattern 为相对路径、`*`/`**` 语义、越界条目被静默过滤」的说明（`stdlib/text.rs:97-131` 的过滤是静默的）。

## 5. 稳定性优化建议

1. **deadline 覆盖缺口**：`fs`/`glob` 的阻塞原生调用不在钳位内（L-1）；`process`/`http` 已钳。建议把「一切阻塞原生调用都传 `sandbox_timeout`」立为与 227 同形的**类级不变量**，并加一条结构守卫扫描 stdlib 中所有 `std::fs::` / `std::process::` 调用点，防止新模块再次旁路。
2. **deadline 不可逃逸的剩余面**：`deadline_hook_body`（`sandbox.rs:806-836`）的 escalation 在 `set_hook` 失败时 `let _ =` 吞掉——此时若 pcall 循环捕获 count-hook 超时，理论上可回归挂死；现有测试覆盖了正常路径，建议在 `set_hook` 失败时改为「直接 `std::process::abort` 级 fail-closed」或至少记一条宿主诊断，避免「静默降级」。
3. **取消语义诚实化**（承接 LU-3）：或把 `LuaTool` 标 `self_bounded: true` 并声明「预算由沙箱 deadline 拥有」，或在 `ToolDefinition` 增加「不可取消阻塞派发」语义位，让「Cancel」名实相符；当前 orchestrator 已注释此取舍，但工具定义面仍是 `Cancel`（`tool.rs:41`）。
4. **锁中毒策略统一**（承接 LU-7）：`lua` 锁走优雅 `Script("sandbox lock poisoned")`（`sandbox.rs:429,455,494,526,534,547`），而 terminal/report/arm/registrations 锁走 `expect` panic（`sandbox.rs:400-407,463,482,516,565,591,613`）。建议统一为「`unwrap_or_else(PoisonError::into_inner)` 继续 + 一次性诊断」，删除无效的 `map_err(into_inner)`。
5. **panic 路径排水**（承接 L-4）：`spawn_blocking` join 失败时确保 terminal/report 一定清空，防止跨 run 串线。
6. **平台 FFI**：macOS `thread_info` 的完整 `ThreadBasicInfo` 布局已在 doc 说明并带结构测试（`src/tests.rs:845`）；windows `GetThreadTimes` 伪句柄用法正确。建议给 `thread_cpu_time` 各分支补一条「时钟不可用时返回 `None`」的显式测试（当前仅 `test_thread_cpu_time_sampling` 正例，`src/tests.rs:833`）。

## 6. 通过的检查项

- **红线：vendored mlua** — workspace `Cargo.toml:74` 钉 `mlua = { version="0.12.0", features=["lua54","vendored","send","serde"] }`，crate `Cargo.toml` `default=["vendored"]`；`LUA_VENDORED` 经 `cfg!(feature="vendored")`（`lib.rs:32`）并由 `test_vendored_runtime_consistent` 断言 `_VERSION == "Lua 5.4"`（`src/tests.rs:261-273`）。
- **红线：沙箱白名单** — 装载根 `StdLib::TABLE|STRING|MATH|COROUTINE|UTF8`（`sandbox.rs:365-368`），io/os/package/require 从根不存在；hide-list 兜底 base 的 `print/dofile/load/loadfile`（`sandbox.rs:684-688`）；`shadow.*` 为唯一系统入口；`test_load_root_whitelist_excludes_io_os_package`/`_keeps_safe_globals`（`src/tests.rs:893-919`）钉住。
- **红线：不绕过 provider 缓存 / 不新依赖** — 本 crate 不触碰 provider；HTTP 全程经 `shadow_protocol::http::request`（`stdlib/http.rs:186`），`is_forbidden_header` 直取单源 `is_managed_header`（`stdlib/http.rs:22-24`）无第二份 managed header 清单；`test_single_http_client_source`/`test_tls_trust_face_single_source`/`test_http_consumers_no_new_dependencies` 在场。
- **红线：无 `unwrap()`/`todo!`/`unimplemented!`/`panic!`（生产）** — 生产仅锁 `expect(带消息)` 与 `unwrap_or`；`#[expect]` 仅 1 处 item 级且带 reason（`src/tests.rs:249-253`），无文件级 `#![allow]/#![expect]`。
- **红线：不放宽 lint** — crate `[lints] workspace = true`，未见任何 lint 配置改动。
- **077 三处 HIGH 复核通过**：env 白名单复用 `SENSITIVE_KEYS` 单源（`stdlib/util.rs:61-90`，测试 `:155-188` + `stdlib/tests.rs:409-453`）；timeout 下限/溢出封死（`process.rs:201-209`，除 L-3 的 0 边界）；工具名冲突经 `register_extension_replacing`（`tool.rs:410-431`）+ 结构守卫（`src/tests.rs:369-402`）。
- **fs 越界（单层 + 嵌套链）与 glob 穿链**：`resolve`/`canonical_within`（`stdlib/fs.rs:96-152`）、glob 每匹配 `canonicalize` 后过滤（`stdlib/text.rs:122-129`）；测试 `stdlib/tests.rs:94-197`。
- **227 deadline 类不变量**：协程 shadow + 逐线程 escalation（`sandbox.rs:751-836`），测试 `src/tests.rs:608-805`（含第二线程 pcall 循环、嵌套协程、wrap 错误对象保真）。
- **227 宿主暴露面**：`SandboxRunReport` 墙钟先于 watchdog join（`sandbox.rs:571-616`）、per-thread CPU（`thread_cpu_time` 三平台）、`channel_report` 经 `ctx.lua_run_report` → `EventKind::LuaRunReport` wire v27（`shadow-protocol/src/event.rs:681,1132`）；成功/失败/join 三臂均排水（`tool.rs:85-113`）。
- **164 接线**：双闸 `[lua] enabled` + `experimental_lua`、全局/项目双层 tier、`spawn_blocking` move 出 registry（`run.rs:1780-1866`）；装载 `TerminalSink::Collected` 不写 stdout（`tool.rs:302-307`）。

## 7. 建议优先级

1. **L-1**（P2）：把 `sandbox_timeout` 引入 `fs`/`glob` 或显式登记为已知限界——「deadline 不可逃逸」的类级承诺当前对 fs 不成立，且可冻结整个 VM。
2. **LU-1**（P2）：先定夺 Lua 命令/hook 通道 v1 是否落地——落地则接线 `lua_command` + hook 桥并补跨 crate 场景；不落地则修订 015「注册 hook」场景措辞使之与 164 的「存即弃」决策一致，或删除 `lua_command`/`Command::Lua`/`register_hook`/`register_command` 桥面。
3. **LU-3**（P2/P3）：让取消语义诚实（`self_bounded` 或语义位）——与 LU-1 的接线决定同批定夺。
4. **L-2 / L-3 / L-4**（P3）：terminal 写侧截断、`script_timeout` 0 边界、panic 路径排水，三处均为小改动 + 一条测试。
5. **LU-4**（P3）：给 `fs.read_file`/`gzip_decompress` 加与 127 R8 同族的字节帽（可与 L-1 同批，常量入 `shadow-protocol` 单源）。
6. **LU-5 / LU-7 / LU-6**（P3/P4）：文档归位 + 锁策略统一 + 死面清理，零风险，适合同批提交。
7. **L-5 / L-6**（P4）：返回值 lossy 转换与 compression doc 漂移，含 UX，随手修。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：HLD §4「14 模块全量保留」在**模块名层面**已兑现（`install_shadow_modules` 装载 14 个模块表），但 PRD §8.2 的**函数级能力表**大面积未实现（实际面即 README §3 的窄表）；015 的「工具 + 命令 + hooks」三扩展点只消费了工具；`registerProvider` roadmap 零实现；此外 227「deadline 对一切 Lua 执行路径不可逃逸」对 `shadow.fs`/`shadow.glob` 的原生阻塞调用不成立。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| HLD §4:169-171（O3/Q32） | 14 模块全量保留：`fs/path/process/http/json/regex/glob/time/env/terminal/hashing/strings/compression/os` | 14 个模块表全部装载（安全 12 + Global tier 特权 `process`/`http` 2） | 一致 | `crates/shadow-lua/stdlib/mod.rs:28-59`；`crates/shadow-lua/CLAUDE.md:24-28` |
| PRD §8.2:651（`shadow.fs`） | 读写/追加/遍历/stat/exists/mkdir/remove/rename/copy | 仅 `read_file`/`write_file`/`list_dir` | 部分实现（缺 append/stat/exists/mkdir/remove/rename/copy） | `crates/shadow-lua/README.md:93`；`crates/shadow-lua/stdlib/fs.rs:11-59` |
| PRD §8.2:652（`shadow.path`） | join/dirname/basename/ext/normalize/absolute/relative | 仅 `join`/`basename`/`dirname` | 部分实现（缺 ext/normalize/absolute/relative） | `crates/shadow-lua/README.md:94`；`crates/shadow-lua/stdlib/util.rs:12-41` |
| PRD §8.2:653（`shadow.process`） | run(捕获)/run_stream/spawn/kill/exit code/信号/超时，cmd-vs-sh 抽象 | `run`/`run_with_timeout`（cmd-vs-sh 抽象在）；无 run_stream/spawn/kill/信号独立面 | 部分实现 | `crates/shadow-lua/README.md:105`；`crates/shadow-lua/stdlib/process.rs:31-46` |
| PRD §8.2:654（`shadow.http`） | get/post/request/headers/body/json/TLS/重定向/超时 | get/post/request + headers/body/超时/TLS；无 json 便利面，重定向无显式设计兑现 | 部分实现 | `crates/shadow-lua/README.md:106,108-109`；`crates/shadow-lua/stdlib/http.rs:27-55` |
| PRD §8.2:655（`shadow.json`） | parse/stringify/encode | `encode`/`decode`（语义等价，命名不同） | 部分实现（命名差异） | `crates/shadow-lua/README.md:95`；`crates/shadow-lua/stdlib/text.rs:19-38` |
| PRD §8.2:656（`shadow.regex`） | match/find_all/replace/split/捕获组 | 仅 `is_match`/`find` | 部分实现（缺 find_all/replace/split/captures） | `crates/shadow-lua/README.md:96`；`crates/shadow-lua/stdlib/text.rs:40-58` |
| PRD §8.2:657（`shadow.glob`） | 通配匹配/find by pattern | 仅 `expand` | 部分实现 | `crates/shadow-lua/README.md:97`；`crates/shadow-lua/stdlib/text.rs:60-105` |
| PRD §8.2:658（`shadow.time`） | 时间戳/格式化/解析/duration/sleep | 仅 `now`/`epoch` | 部分实现（缺 format/parse/duration/sleep） | `crates/shadow-lua/README.md:98`；`crates/shadow-lua/stdlib/util.rs:43-59` |
| PRD §8.2:659（`shadow.env`） | 环境变量 get/set/list、home/temp、平台只读信息 | 仅 `get`（白名单只读，凭据族永拒）；无 set/list/home/temp | 部分实现（set 属安全收窄，其余缺失） | `crates/shadow-lua/README.md:99`；`crates/shadow-lua/stdlib/util.rs:87-104` |
| PRD §8.2:660（`shadow.terminal`） | 与父 TUI 桥接：print/status/confirm/ask——脚本 ↔ 界面唯一通道 | 仅 `write`；无 status/confirm/ask 交互面 | 部分实现（双向桥接面未实现） | `crates/shadow-lua/README.md:100`；`crates/shadow-lua/stdlib/util.rs:105-118` |
| PRD §8.2:661（`shadow.hashing`） | sha256/sha1/md5/hmac、hex/base64 | 仅 `fnv1a`（16 位 hex） | 部分实现（密码学哈希与编码面全缺） | `crates/shadow-lua/README.md:101`；`crates/shadow-lua/stdlib/text.rs:111-121` |
| PRD §8.2:662（`shadow.strings`） | 模板/trim/split/大小写/slug/escape | upper/lower/trim/split/join | 部分实现（缺模板/slug/escape） | `crates/shadow-lua/README.md:102`；`crates/shadow-lua/stdlib/text.rs:123-152` |
| PRD §8.2:663（`shadow.compression`） | gzip/zlib | 仅 gzip | 部分实现（缺 zlib） | `crates/shadow-lua/README.md:103`；`crates/shadow-lua/stdlib/text.rs:154-176` |
| PRD §8.2:664（`shadow.os`） | is_linux/is_macos/is_windows、默认 shell、路径分隔符 | 仅 `platform()` 返平台名 | 部分实现（缺谓词/默认 shell/分隔符） | `crates/shadow-lua/README.md:104`；`crates/shadow-lua/stdlib/util.rs:119-135` |
| PRD §8.1:639,643（入口=注册工具/命令/hooks；扩展点）+ 015 spec:87-93 | 脚本可注册工具/命令/hooks，hooks 与外部命令 hook 同序执行 | 工具已消费；`register_hook`/`register_command`「registered but ignored」存即弃；`lua_command`/`Command::Lua` 除测试外零生产构造点 | 部分实现（命令/hooks 通道零生产消费） | `crates/shadow-lua/src/tool.rs:284`；`specs/shadow-164-...:49`；`crates/shadow-lua/README.md:84-85` |
| 227 类级不变量（CLAUDE.md/227 spec） | deadline 对一切 Lua 执行路径不可逃逸 | `process`/`http` 显式传 `sandbox_timeout` 做墙钟钳位；`shadow.fs` 三函数与 `glob.expand` 的原生阻塞调用**不在** deadline 内，根内 FIFO/慢文件可永久持 VM Mutex | 偏离/部分实现 | `crates/shadow-lua/stdlib/mod.rs:51-57`；`crates/shadow-lua/stdlib/fs.rs:16-59`；`crates/shadow-lua/stdlib/text.rs:60-105`；`crates/shadow-lua/CLAUDE.md:5-9` |
| PRD §7.9:626；inventory 9b:27 | Lua `registerProvider` 自定义 provider（代理路由/自托管端点/OAuth-SSO/自定义流式 API） | 全仓零实现；`register.rs` 仅 tool/hook/command | 未实现（roadmap） | `doc/prd.md:626`；`doc/prd-non-v1-inventory.md:27`；`crates/shadow-lua/src/register.rs:1-58` |

### 明确 deferred / excluded（非差距）

| 设计出处 | 设计面 | 性质 |
| --- | --- | --- |
| specs/shadow-016-lua-stdlib.spec.md:已定决策（227 修订） | `os.date`/`os.clock`/`os.getenv` 随装载根退役为已知限界（shadow.time/os/env 替代面既有） | 明确 retired/excluded |
| specs/shadow-016-lua-stdlib.spec.md:已定决策 | 特权模块 `process`/`http` 仅 Global tier 可用 | 设计约束，实现一致 |
| doc/prd.md:626 | `registerProvider` | roadmap（主表已列） |
| specs/shadow-015-lua-runtime.spec.md:排除范围 | skills / agents 解析（017 / 018） | excluded |
| specs/shadow-164-...:排除范围 | lua 工具热重载、脚本市场与签名校验 | excluded |
