# 审核报告：shadow-lua

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-23 |
| 审核方式 | 静态审查（逐行读 `src/lib.rs`、`src/register.rs`、`src/sandbox.rs`、`src/tool.rs`、`src/tests.rs` 与 `stdlib/{mod,fs,text,util,process,http}.rs`、`stdlib/tests.rs` 全部 38 个内联测试；spec 015/016/077/164 与实现三方比对，并交叉核对 014/081/127 的共享面；跟踪全仓生产调用点：`shadow-cli/src/run.rs`、`shadow-commands/src/commands.rs`、`shadow-core/src/tools/mod.rs`、`shadow-protocol/src/{http.rs,lib.rs}`、`shadow-execpolicy/src/security.rs`；跑 `cargo test/clippy/agent-spec`；未改动任何代码） |
| crate 规模 | 2970 LOC（生产 ≈1848，测试 ≈1122）：`src/` 1448（`sandbox.rs` 528 + `tests.rs` 527 + `tool.rs` 300 + `register.rs` 58 + `lib.rs` 35）+ `stdlib/` 1522（`tests.rs` 595 + `process.rs` 254 + `util.rs` 188 + `text.rs` 173 + `http.rs` 131 + `fs.rs` 122 + `mod.rs` 59） |
| 依赖位置 | **上游**：`shadow-core`（`Tool` trait / `ToolRegistry` / `ExtensionTier`）+ `shadow-protocol`（HTTP 单源 081、`SENSITIVE_KEYS`、`TRUNCATION_MARKER`、`CHILD_OUTPUT_CAP_BYTES`、`fnv1a`）+ `mlua 0.12`（`vendored`/`lua54`/`send`/`serde`）+ `flate2`/`glob`/`regex`/`chrono`/`futures`，`libc`（仅 unix，进程组 kill）。**反向依赖**：`shadow-cli`（`run.rs:1652` `wire_lua_into_registry*`）、`shadow-commands`（`commands.rs:285` `lua_command`）。 |
| 合约 | 015（运行时）+ 016（stdlib）+ 077（信任加固）+ 164（生产接线）；交叉 014（Lua 斜杠命令）、081（HTTP 单源）、127 R8（子进程输出上限） |
| 需求追溯 | REQ-SHADOW-012 |
| 审核范围 | `crates/shadow-lua/**`（含 crate 根下的 `stdlib/`），以及其生产接线点 `shadow-cli/src/run.rs:1636-1756`、`shadow-commands/src/commands.rs`、`shadow-core/src/tools/mod.rs:780-960`、`shadow-protocol/src/http.rs` |

## 结论

**这个 crate 的核心承诺——沙箱白名单、分级信任、资源限幅、单源复用——实现得扎实，四条合约在正确的作用域下全绿，我逐条核对了它们的"反例形状"，没有发现沙箱逃逸或越权的 P1。** 077 的三处 HIGH（env 任意读 / 脚本超时逃逸 / 工具名劫持）修得干净且带结构守卫；016 的 14 模块集与 HLD §4 逐字一致；`shadow.*` 白名单入口、symlink 逃逸（单层 + 嵌套链）、glob 穿链泄漏、pcall 超时逃逸、子进程进程组 kill、64 KiB 输出上限的严格 `>` 语义（含截断标记单源）、HTTP 单源（禁 `read_to_end` / 禁自建 root store / managed header 名单直取单源）都有可执行断言钉住。

**但 crate 的两条垂直功能通道在生产是断的**，且两处都属于「合约宣称 + 生产静默 + 测试自证」的家族：

1. **`shadow.terminal` 桥在生产运行期是个黑洞**：164 把装载面的 `shadow.terminal.write` 收进 Collected 缓冲并作为诊断上浮（F3），但**运行期**（`LuaTool::run` / `LuaSandbox::call`）从不排空该缓冲——一个工具在运行中写出的用户可见文本被静默吞掉，且缓冲随每次调用无界增长。016 的「`shadow.terminal` 为脚本↔界面唯一通道」在装载期成立、运行期失效。
2. **Lua 命令 / hook 通道生产零消费**：`shadow.register_command` / `shadow.register_hook` 的登记只被 `report_stored_registrations` 读一次用于「registered but ignored」告警；`shadow-commands::lua_command` 与 `Command::Lua` 这两个桥面**没有任何生产调用者**（仅 `shadow-commands/src/tests.rs`）。015 完成条件的「注册 hook」场景、014 的「Lua 命令执行」场景都只在本 crate / 自证层通过。

另有若干 P3：`LuaTool::run` 是零 `await` 的同步 future（外层 per-call 超时与 `InterruptBehavior::Cancel` 无法中断它）、`shadow.fs.read_file` / `gzip_decompress` 缺宿主侧字节上限（资源面与 127 R8 / 081 不一致）、两处文档注释错位（doc 整体后移一个函数）、死公开面（`SandboxError::Path` / `LUA_VERSION` / `tier()` 等）、以及 `PoisonError::into_inner` 的两处错误用法。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| LU-1 | **P2** | Lua 命令 / hook 通道生产零消费：`register_command`/`register_hook` 登记存即弃，`lua_command`/`Command::Lua` 零生产调用者 → 015「注册 hook」/014「Lua 命令」只在本 crate/自证层为真 | `src/tool.rs:172-189`；`shadow-commands/src/commands.rs:285`、`lib.rs:6` |
| LU-2 | **P2** | 运行期 `shadow.terminal.write` 静默丢失：Collected 缓冲只在装载期 `take_terminal_text` 排空一次，`LuaTool::run`/`call` 运行期从不排空且缓冲无界增长 → 016「唯一脚本↔界面通道」运行期是黑洞 | `src/tool.rs:243`（唯一排空点）；`src/sandbox.rs:186-195`、`251-259` |
| LU-3 | P3 | `LuaTool::run` 是零 `await` 同步 future：编排器的 per-call 超时与 `Cancel` 语义无法中断它，唯一上界是沙箱 deadline；`SandboxLimits::timeout == 0` 时该路径无上界 | `src/tool.rs:61-90`；`shadow-core/src/tools/orchestrator.rs:429-441` |
| LU-4 | P3 | `shadow.fs.read_file` / `gzip_decompress` 无宿主侧字节上限（Rust 侧分配不受 Lua 内存上限约束）→ 与 127 R8（64 KiB）/ 081（16 MiB）资源面不一致，超大文件 / 解压炸弹可 OOM 宿主 | `stdlib/fs.rs:14-21`；`stdlib/text.rs:160-170` |
| LU-5 | P3 | 文档注释整体错位一个函数：`register_user_tools` 的 doc 实为目录加载器（ext）的 doc，被挂到 `lua_tool_error`；`register_user_tools_ext` 的 doc 被挂到 `report_stored_registrations`；`pub fn register_user_tools_ext` 自身零文档；且残留 077 前陈旧语义（"skipped tool names"） | `src/tool.rs:89-96`、`103-124`、`166-175`、`191` |
| LU-6 | P3 | 死公开面：`SandboxError::Path` 变体零构造、`LUA_VERSION` 零引用、`LuaSandbox::tier()` 零调用者、`registration_summary`/`RegistrationSummary` 仅测试调用、`register_user_tools`（非 ext）生产零调用者 | `src/sandbox.rs:60,198`、`src/lib.rs:32`、`src/register.rs:51`；`src/tool.rs:124` |
| LU-7 | P3 | `PoisonError::into_inner` 两处用法错误：`take_terminal_text` 里 `.map_err(into_inner).expect(...)` 的"恢复"被 `expect` 抵消（中毒仍 panic，且与 lua 锁的优雅错误策略不一致）；Collected 写闭包里 `.map_err(into_inner).map_err(\|e\| ...)` 把 `MutexGuard` 当 `Display` 塞进错误串 | `src/sandbox.rs:186-195`、`399-405` |

## 详细发现

### LU-1（P2）Lua 命令 / hook 通道生产零消费

015 的意图段写「脚本可注册工具 / 命令 / hooks」，完成条件含场景「注册 hook … hook 与外部命令 hook 同序执行」（`test_lua_registers_hook`）；014 的已定决策写「自定义命令以 markdown 文件或 Lua 脚本实现」，完成条件含「Lua 命令执行」（`test_lua_command_execution`）。crate 侧的桥面确实存在：`shadow-commands::lua_command(sandbox, RegisteredCommand)` 把登记包成 `Command::Lua`。

问题在于**这两个场景的"end"都在测试自己**：

- `test_lua_registers_hook`（`src/tests.rs:214-244`）只断言沙箱按登记序保存了两个 hook、且它们**可被本沙箱 `call`**——它没有、也无法触及 `shadow-hooks::HookRunner`。
- `test_lua_command_execution`（`shadow-commands/src/tests.rs:53`）自己手工 `dispatcher.register("greet", lua_command(...))`，生产没有任何加载器做这件事。

全仓符号计数（`rg`，排除测试）：

| 符号 | 生产调用点 | 测试调用点 |
| --- | --- | --- |
| `RegisteredHook` | **0**（仅 `src/register.rs` 定义 + `sandbox.rs` 写入 + `report_stored_registrations` 读长度） | 无 |
| `RegisteredCommand` | **0**（同上） | `shadow-commands/src/tests.rs:63` 经 `take_registrations` |
| `lua_command` | **0** | `shadow-commands/src/tests.rs:69` |
| `Command::Lua` | **0** | `shadow-commands/src/tests.rs:69` |
| `shadow-hooks` 侧 lua 桥 | **0**（`runner.rs`/`tests.rs` 仅注释引用 "shadow-lua process module"） | — |

生产唯一消费者是 `report_stored_registrations`（`src/tool.rs:175`），它对非空 hooks/commands 推一条 "registered but ignored — the tools channel consumes shadow.register_tool only" 的诊断。这条告警诚实地说明了"存即弃"，但**它只覆盖 tools 通道**；014 描述的"命令通道"（`lua_command`）从装配到分发**完全没接线**，是零生产调用者的公开 API——与 shadow-ssh 报告里 SS-2（`ssh_error_event` 死 API）同形。

**修法（二选一，都需一条跨 crate 场景）**：
1. 在某个装配点（如 014 的 user-command 加载器，若它本身存在）把脚本的 `take_registrations().commands` 经 `lua_command` 注入 `CommandDispatcher`，hook 同理经一条 `RegisteredHook → HookRunner` 桥注入；此时 164 的 F9 告警应改为"仅当通道缺席时"。
2. 若 v1 决定不做命令/hook 通道，则删除 `lua_command` / `Command::Lua` / `register_command` / `register_hook`（或降为明确的 `unimplemented` 诊断），并同步修订 015 的「已定决策」与 014 的「Lua 命令执行」场景——不能维持"合约宣称 + 生产静默 + 测试自证"。注意 164 的「禁止做」明确要求"未启用时零开销"与"扩展工具只经 register_extension 通道"，删除桥面不与之冲突。

### LU-2（P2）运行期 `shadow.terminal.write` 静默丢失

164 评审修订 F3 定案：`register_user_tools` 用 `TerminalSink::Collected` 构建沙箱，`shadow.terminal.write` 文本"收集为逐脚本诊断、永不写进程 stdout"。装载面实现正确（`src/tool.rs:243` 在 `exec` 之后取 `take_terminal_text`，非空则入诊断）。

但 **Collected 缓冲的唯一排空点就是装载期那一处**：

```
rg take_terminal_text  →  src/sandbox.rs:186（定义）  src/tool.rs:243（唯一次调用）
```

运行期路径——`LuaTool::run` → `LuaSandbox::call`（`src/sandbox.rs:276-283`）与 `shadow-commands` 的 `Command::Lua` 分发——**从不调用 `take_terminal_text`**。后果：

1. **静默丢失**：一个已注册工具在运行中执行 `shadow.terminal.write("...")`，文本被 `push_str` 进 `terminal_text` 后再无人读取。016 的「脚本↔界面经 `shadow.terminal` 桥接，为唯一通道」在运行期失效（装载期是诊断，运行期是黑洞）。对比：内建 bash/read 工具的输出都经 `ToolOutput` 回到模型，而 lua 工具只有**返回值**可达模型——`shadow.terminal.write` 是脚本作者会自然使用的旁路，却无声无效。
2. **无界增长**：`terminal_text: Arc<Mutex<String>>` 随沙箱与工具同寿，每次运行期写入 `push_str` 而无人排空（`call` 返回后也不清）。高频调用同一 lua 工具的会话会把该缓冲撑大——虽有沙箱 5s/32 MiB 限幅，但那是**单次** `exec` 分配的约束，Rust 侧 String 不受 `set_memory_limit` 约束（见 LU-4），跨调用累积。

**修法**：在 `LuaTool::run`（以及命令分发）每次 `call` 返回后调 `take_terminal_text`，把非空文本并入 `ToolOutput`（或作为工具诊断事件上浮，方向与 164 F3 一致：绝不写 stdout）。补一条「工具运行期 terminal 写可见」的集成场景；016/164 的措辞应明确运行期语义。

### LU-3（P3）`LuaTool::run` 的同步 future 绕过编排器超时

编排器 `run_one`（`shadow-core/src/tools/orchestrator.rs:429-441`）对非 Block/非 ask-gated/非 parks 工具套 `tokio::time::timeout(per_call_timeout, tool.run(...))`，并在 `InterruptBehavior::Cancel` 下于超时 drop future。`LuaTool` 声明了 `interrupt_behavior: Cancel`、`self_bounded: false`。

但 `LuaTool::run` 的 body **没有任何 `.await`**（`src/tool.rs:61-90` 全是同步 `json_to_lua` / `call` / `value_to_json`）：

```rust
Box::pin(async move {
    let lua_value = self.sandbox.json_to_lua(&args)…?;   // sync
    let result = self.sandbox.call(&self.function, lua_value)…?;  // sync, blocks
    …
})
```

零 await 的 future 首次 `poll` 即 `Ready`，`tokio::time::timeout` **没有机会在其间插入计时器到期**——外层 per-call 预算对运行中的 lua 工具实际不生效。真正的上界是 `SandboxLimits::timeout`（默认 5 s）的 instruction-hook deadline。当 `limits.timeout == 0`（`SandboxLimits` 文档明示"0 = no timeout"，`spawn_watchdog` 返回 `None`、`process` 的 deadline 也变 unbounded）时，一个 `shadow.register_tool("x",…, function() while true do end end)` 的**运行期**调用会永久钉住调用线程，外层超时无法救场。

生产默认 5 s，因此这不是现实缺陷；但它使「外层预算 = 最后防线」这一编排器不变量对 lua 工具失效。**修法**：或把 `LuaTool::run` 的阻塞体包进 `tokio::task::spawn_blocking`（与 164 F10 装载面同法）让外层 `timeout` 真正可 drop；或在定义里把该工具标为 `self_bounded: true` 并显式声明"预算由沙箱 deadline 拥有"，让语义诚实。任一都能消除"看似有外层预算、实则没有"的错觉。

### LU-4（P3）`shadow.fs` / `gzip` 缺宿主侧字节上限

`shadow.fs.read_file`（`stdlib/fs.rs:14-21`）直接 `std::fs::read_to_string(&target)`，无长度检查；`gzip_decompress`（`stdlib/text.rs:160-170`）`GzDecoder::read_to_string(&mut out)` 亦无上限。这两处的结果 String 在 **Rust 侧**分配，而 `lua.set_memory_limit` 只约束 Lua 分配器，**管不到它们**。对照同 crate/workspace 的其它资源面：

| 面 | 上限 | 位置 |
| --- | --- | --- |
| 子进程 stdout/stderr | 单流 64 KiB（超限继续排空、盖截断标记） | `stdlib/process.rs`（`CHILD_OUTPUT_CAP_BYTES`，127 R8） |
| HTTP 响应体 | 16 MiB（`MAX_BODY_BYTES`） | `shadow-protocol/src/http.rs` |
| Lua 堆 | 32 MiB（`SandboxLimits::default`） | `src/sandbox.rs:40-45` |
| **`fs.read_file` / `gzip_decompress`** | **无** | 本发现 |

由于 `shadow.fs` 在 **Project tier 也装**（016 安全面），一个半可信插件只需沙箱根下存在一个巨大文件（或一个 gzip 炸弹，1 KB → 数十 GB）即可让宿主进程在 Lua 内存上限生效之前先行 OOM。**修法**：给 `read_file` 与 `gzip_decompress` 各设一条与 127 R8 同族的字节上限（并在超限时给出与 process 一致的截断/报错语义），常量若可复用则置于 `shadow-protocol` 单源。

附带（不单列）：`stdlib/text.rs:147` 的 doc 宣称「binary content round-trips through `gzip_decompress` unmodified」，但 `gzip_compress(text: String)` 入参本就是 UTF-8 `String`、`gzip_decompress` 又走 `read_to_string`（非 UTF-8 解压数据会 `InvalidData` 报错）——即该模块两端其实**只支持文本**，文档与实现不符。测试 `test_shadow_compression_round_trip` 也只覆盖了 UTF-8 往返。

### LU-5（P3）文档注释整体错位一个函数

`src/tool.rs` 的文档与函数体错位（doc 描述的是**后一个**函数），左移一位后各归其位：

- `src/tool.rs:89-95` 的「Registers every tool a sandbox script declared… Returns the skipped tool names.」——这段本属目录加载器语义、且 `register_extension`/"skipped tool names" 是 **077 之前的陈旧措辞**（077 起 lua 走 `register_extension_replacing`，返回的是 `UserToolsLoad` 而非跳过名）——现在挂在私有 `fn lua_tool_error`（`:96`）头上。
- `src/tool.rs:103-123` 的「Loads every `*.lua` tool script…」描述的是**目录加载器**（`register_user_tools_ext`），却挂在薄包装 `pub fn register_user_tools`（`:124`）头上。
- `src/tool.rs:166-174` 的「[`register_user_tools`] with tier-aware registration and attributed replacement reporting…」描述的是 `register_user_tools_ext`，却挂在私有 `fn report_stored_registrations`（`:175`）头上，并与 F9 那句解释挤在同一块。
- 结果：`pub fn register_user_tools_ext`（`:191`）**没有任何文档**——一个对外公开、被生产唯一使用的入口反而零文档。

`std::fs` 的手滑没被编译器接住（crate 未 `deny(missing_docs)`，rustdoc 也不会报"doc 张冠李戴"）。**修法**：把三段 doc 各归位、删掉 077 前的陈旧句、给 `register_user_tools_ext` 补 `# Errors`/语义文档。

### LU-6（P3）死公开面

| 符号 | 状态 | 位置 |
| --- | --- | --- |
| `SandboxError::Path(String)` | 变体零构造（fs 的越界一律返回 `mlua::Error::RuntimeError`，从不产 `SandboxError::Path`） | `src/sandbox.rs:58-61` |
| `LUA_VERSION` | `pub const`，全仓零引用 | `src/lib.rs:32` |
| `LuaSandbox::tier()` | `#[must_use] pub fn`，全仓零调用者（`root()` 仅测试用） | `src/sandbox.rs:196-200` |
| `registration_summary` / `RegistrationSummary` | 仅 `src/tests.rs:179,221` 调用，生产零消费 | `src/sandbox.rs:243-259`；`src/register.rs:51-58` |
| `register_user_tools`（非 ext） | 生产零调用者（`run.rs` 用的是 `_ext`；`run.rs:8910` 在测试模块内），且**静默丢弃** `UserToolsLoad.overridden` | `src/tool.rs:124-131` |

仓库有「不留零调用公开 API」纪律（shadow-ssh 报告 AU-4 / FL-2 同族）。这些多数无害，但 `SandboxError::Path` 作为枚举公开变体而永不可达、`register_user_tools` 会吞掉 `overridden`（比 `_ext` 少一层信息，易被误用），建议清理或补 note。`LUA_VERSION`/`LUA_VENDORED` 属 crate 元数据常量，可保留但应在 `lib.rs` 注明用途。

### LU-7（P3）`PoisonError::into_inner` 的两处错误用法

两处 `.lock().map_err(std::sync::PoisonError::into_inner)` 的写法都没有达到"从中毒中恢复"的意图：

```rust
// src/sandbox.rs:186-195 —— take_terminal_text
&mut self.terminal_text.lock()
    .map_err(std::sync::PoisonError::into_inner)   // 得到 Result<Guard, Guard>
    .expect("terminal text lock"),                 // 对 Err(Guard) 直接 panic —— 恢复失效
```

`expect` 对 `Err` 分支仍然 panic，`map_err(into_inner)` 因此**完全无效**；意图若是"中毒也要拿到 guard"，应为 `.unwrap_or_else(PoisonError::into_inner)`。对照 `exec`/`eval`/`call`/`value_to_json`/`json_to_lua` 对 **lua 锁**中毒一律优雅映射为 `SandboxError::Script("sandbox lock poisoned")`——同一 crate 内两套中毒策略（优雅 vs panic），且 `registration_summary`/`take_registrations` 用 `.expect("… not poisoned")` 属第三套。

```rust
// src/sandbox.rs:399-405 —— Collected 写闭包
let mut guard = buffer.lock()
    .map_err(std::sync::PoisonError::into_inner)      // Err(Guard)
    .map_err(|e| mlua::Error::external(e.to_string()))?;  // 把 MutexGuard 当 Display 塞进错误串
```

中毒时 `e` 是被恢复出来的 `MutexGuard`，`e.to_string()` 得到的是 `Mutex { data: ..., poisoned: true }` 的 Debug 串，作为终端写错误返回给脚本——非 panic（比上一处好），但错误信息无意义。

实际影响低（中毒需先有线程 panic），但属"看着像恢复、实则没有"的误导性代码，且与 crate 内其它锁的策略不一致。**修法**：统一中毒策略（建议全部走 `unwrap_or_else(PoisonError::into_inner)` 或全部优雅错误），删掉无效的 `map_err`。

## 通过的检查项

- **四条合约全绿（正确作用域）**：`agent-spec lifecycle --code crates/shadow-lua` 015 **7/7**、016 **5/5**、077 **10 passed + 1 skipped**；该 skip 是 `test_collision_does_not_overwrite_builtin` 位于 `shadow-mcp`、被 crate 过滤器漏掉所致——按 AGENTS.md「跨 crate 用 `--code .`」重跑 077 即 **11/11**、164 亦 **19/19**（crate 作用域下 164 有 16 skip，同为过滤器跨 crate 现象，非缺陷）。
- **测试与静态检查**：`cargo test -p shadow-lua` **38 passed / 0 failed**；`cargo clippy -p shadow-lua --all-targets` **零警告**；`cargo fmt` 干净。
- **沙箱白名单入口唯一**：`install_shadow_with_sink` 把 `os/io/package/require/dofile/loadfile/load/debug/print` 全部置 `Nil`（`src/sandbox.rs`），`shadow.*` 为唯一系统入口；`test_direct_syscall_rejected` 断言 `os.execute`/`io.open` 被拒。补充观察：`mlua::Lua::new()` 实际加载的是 `StdLib::ALL_SAFE`（已排除 `debug`，但**含** `io`/`os`/`package`），`os`/`io` 是靠**事后 nil 掉全局**隐藏的——当前正确，但属"黑名单式"防御，未来新增模块时需保持同一纪律。
- **分级信任不回归**：`process`/`http` 只在 `SandboxTier::Global` 安装（`stdlib/mod.rs:44-52`），`test_plugin_source_trust_tiering` 钉住"Project 无 process、Global 有"；`ExtensionTier` 的仲裁（`LuaGlobal < LuaProject < Mcp`）在 `shadow-core` 由**数据**而非调用序决定，`register_extension_replacing` 的 `Replaced/RefusedByBuiltIn/RefusedByTier` 三态穷举。
- **077 三处 HIGH 修复复核通过**：
  - **env 白名单**：`ENV_ALLOWLIST = [PATH, HOME, LANG, TMPDIR]` + `env_name_is_sensitive`（`stdlib/util.rs`）复用**真单源** `shadow_protocol::SENSITIVE_KEYS`（与 `shadow-execpolicy::SecurityKeyPolicy`、audit、rollout、ssh 同源）做词根子串排除；`test_env_get_rejects_credential_vars` / `_allows_whitelisted` / `_default_deny_unknown` 正负例齐备，另有 `test_env_allowlist_contains_no_credential_names` 兜底"清单永不含凭证名"。077 原文写"复用 `SecurityKeyPolicy`"，实现改用其底层 `SENSITIVE_KEYS`——对 env 名（非点号配置键）而言是更贴切的单源选择，判定为**可接受的等价落地**。
  - **超时下限 + 溢出封死**：`script_timeout`（`stdlib/process.rs`）把非有限/≤ε 回退 `sandbox_timeout`、把超大有限值钳到 `sandbox_timeout`，`Duration::from_secs_f64` 输入恒有限且在 `[ε, sandbox_timeout]`；`test_run_with_timeout_negative_falls_back_to_sandbox` / `_huge_value_no_panic` 钉住，`Duration::ZERO = unbounded` 仅留给内部 `run`。
  - **工具名冲突守卫单源**：lua 走 `register_extension_replacing`（`src/tool.rs`），`test_lua_tool_collision_does_not_overwrite_builtin` 断言内建 `bash` 幸存；`test_extension_registration_uses_guard` 结构守卫扫描 lua/mcp 两个 `tool.rs`，禁 `registry.register(` 直插并强制 lua 用 `_replacing` 变体。
- **fs 越界防护（单层 + 嵌套链）**：`resolve` 先拒 `RootDir/ParentDir/Prefix`，再逐组件 `symlink_metadata` 走链、`canonicalize` 后必须 `starts_with(real_root)`，悬空 symlink 直接拒；`test_shadow_fs_symlink_escape_rejected` 与 `test_shadow_fs_nested_symlink_escape_rejected`（`vendor/a → vendor/real`（界内）+ `vendor/real/leak → 外部`）覆盖"第一跳界内、第二跳逃逸"的反例形状。**TOCTOU（检查后换链）已在 doc 显式声明为 v1 进程内沙箱的排除范围**，判定为已知取舍而非缺陷。
- **glob 穿链不泄漏**：`stdlib/text.rs` 的 `expand` 对每个匹配 `canonicalize` 后过滤 `starts_with(real_root)`；`test_shadow_glob_symlink_leak_rejected` 用根内 symlink → 外部目录断言"无外部条目泄漏"。
- **超时不可被 pcall 绕过**：`install_hooks` 首次到点即把 256 指令钩升级为逐指令钩（`escalated.swap`），使错误逃逸 `pcall`/`xpcall`；`test_timeout_not_bypassable_by_pcall` 用对抗脚本钉住。`debug` 已被移除，脚本亦无法 `sethook` 自行解除。
- **子进程树 kill 与输出上限**：`shell_command` 在 unix 走 `process_group(0)`，超时 `kill_tree(-pgid, SIGKILL)`（`libc`，带 SAFETY 注释且 `unsafe` 块合规），windows 走 `taskkill /F /T`；`test_shadow_process_grandchild_killed_on_timeout`（`sleep 30 &` 立刻返回）、`test_shadow_process_timeout`、`_output_capped`（64 KiB + 标记）、`_output_exact_cap_no_marker`（严格 `>`，恰好 64 KiB 不打标记，对齐 128 R9 F4）、`_timeout_not_false_positive` 全绿。上限与标记常量单源 `shadow_protocol::{CHILD_OUTPUT_CAP_BYTES, TRUNCATION_MARKER}`。
- **HTTP 单源（081）**：`stdlib/http.rs` 全部经 `shadow_protocol::http::request`，禁 `read_to_end` / 禁自建 `RootCertStore` / managed header 名单**直取** `is_managed_header`（第三修订）；`test_single_http_client_source` / `test_tls_trust_face_single_source` 结构守卫扫描本文件，`test_http_consumers_no_new_dependencies` 禁 `reqwest`。`test_shadow_http_post_with_body_and_headers`（本地 echo server 证 body/header 落到线上）与 `test_shadow_http_forbidden_headers_rejected` 齐备。
- **代码纪律**：生产代码零 `unwrap()` / `todo!()` / `unimplemented!()` / `panic!`；唯一 `unsafe`（`libc::kill`）带 SAFETY 注释；无文件级 `#![allow]`/`#![expect]`；唯一 item 级 `#[expect]` 带 reason；依赖 `mlua vendored` 由 workspace 钉死（`test_vendored_runtime_consistent` 断言 `_VERSION == "Lua 5.4"` 且 `LUA_VENDORED` 为真）。
- **三平台同源**：平台分支只落在 `process.rs`（cmd-vs-sh、`process_group`、`libc` 门控）与 `path`（分隔符）；`test_no_platform_specific_dep` 扫描 stdlib 非 process 源，禁 `/bin/`、`C:\`、`.exe`、`cmd /C`、`sh -c` 泄漏；`test_same_script_three_platforms` 用 `shadow.fs`+`shadow.path` 跑同一脚本。
- **164 接线面**：`run.rs` 双闸（`[lua] enabled` + `experimental_lua`）零开销、全局/项目双层以 `SandboxTier::{Global,Project}` 分别装载、装载经 `spawn_blocking`（F10，move 出 registry）——`test_lua_tool_absent_when_flag_off` / `_registered_via_flags_and_config` 等 cli 集成测试在场；`SandboxLimits::default()` 在 cli 侧传入，与 crate 默认一致。

## 建议优先级

1. **LU-1 + LU-2**：两条都是「合约宣称、生产不通」的垂直通道，且都在测试层自证。建议合并处理：先决定 Lua 命令/hook 通道 v1 是否落地——落地则接线 `lua_command` + hook 桥并补跨 crate 场景；不落地则删桥面并修订 015/014。LU-2 独立且改动小（运行期补一次 `take_terminal_text` 并入工具输出），但需要 016/164 明确运行期语义，否则下次仍会漏排空。
2. **LU-4**：给 `fs.read_file`/`gzip_decompress` 加宿主侧字节上限，是与 127 R8 同族的资源纪律缺口，属"先修先省事"；常量若可复用则进 `shadow-protocol` 单源。
3. **LU-3 / LU-5**：LU-5 是纯文档归位（零风险，改完 rustdoc 即正确）；LU-3 需一个语义决定（`spawn_blocking` vs `self_bounded: true`），建议与 LU-1 的接线决定一并定——若命令/hook 通道确认不做，`LuaTool` 仍应让超时语义诚实。
4. **LU-6 / LU-7**：清理死公开面 + 统一锁中毒策略，改动极小，适合与上面任一项合并提交。
