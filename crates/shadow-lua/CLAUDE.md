# shadow-lua — Lua 5.4 沙箱运行时与 stdlib（015/016/227）

mlua **必须以 `feature = "vendored"` 编译**（内嵌 Lua 源码，不依赖系统 Lua 开发库，三平台同源——workspace 依赖已钉死）。

## 227 类级不变量（deadline 对一切 Lua 执行路径不可逃逸）

- 装载根白名单：`Lua::new_with(TABLE|STRING|MATH|COROUTINE|UTF8)`——io/os/package/require
  从装载根不存在；mlua 的 `_G`/base 无条件装载（print/dofile/load 由 hide-list 承担）；
  `os.date`/`os.clock`/`os.getenv` 退役为已知限界（shadow.time/os/env 替代面既有）
- 协程覆盖：sandbox 安装期 shadow `coroutine.create`/`coroutine.wrap`（委托原实现），
  新线程经 `Thread::set_hook` 装 deadline hook（arm_thread_hook 单点）；escalation 经
  `Lua::current_thread()` 升级 per-instruction（077 语义逐线程复刻）
- 阻塞纪律：`LuaTool::run` 的转换+call+渲染+报告排水全程 `spawn_blocking`
  （`RegistryKey` 入 `Arc`）；命令臂 dispatch 保持同步有界面
- 宿主暴露面：`SandboxRunReport`（墙钟 + 平台 per-thread CPU time `thread_cpu_time()`
  ——linux libc / macos mach thread_info 自声明 FFI / windows GetThreadTimes，零新增依赖）
  + per-run drain 的 terminal 文本字节帽（RUN_TERMINAL_DRAIN_CAP=2048）→
  `ToolContext.lua_run_report` 槽（每调用先排水）→ `EventKind::LuaRunReport` wire v27
- `SandboxError::Path` 死变体已退役；watchdog 旗标全 `Relaxed`（正确性由 join happens-before 承载，
  escalated swap 保持 SeqCst）；`LUA_VERSION` 与 `_VERSION` 断言同源；`header_pairs` 走
  mlua 表遍历（整数键具名拒绝）

## 模块

- `sandbox.rs` — `LuaSandbox`：构建 mlua VM，唯一 `shadow.*` 白名单入口；分级 `SandboxTier`（`Project` 只给安全模块，`Global` 额外获得特权模块）
- `stdlib/`（**在 crate 根、`src/` 之外**，016 允许变更边界特意如此）— 14 个 `shadow.*` 模块：安全面 12 个 + Global tier 特权 2 个（`process` `http`，受沙箱超时约束）；按文件分组 `fs.rs` / `text.rs` / `util.rs` / `process.rs` / `http.rs`（http 走 `shadow-protocol` 单源，081）
- `register.rs` — 脚本侧 `shadow.register_tool/register_hook/register_command` 注册面；`register_extension` 冲突守卫单源（077，防 Lua 工具撞名劫持内建）
- `tool.rs` — Lua 脚本作为工具暴露给 agent；`tests.rs` + `stdlib/tests.rs` — 内联测试

## 边界

- 脚本经白名单 API 访问能力，无任意 io/os；阻塞型原生调用（process/http）受沙箱超时钳位（077：timeout 下限回退沙箱上限）
- stdlib 14 模块集是 HLD §4 定案，不得随意增删
- slash 命令扩展由 `shadow-commands`（依赖本 crate）承载，勿在此做命令层逻辑

## 验证

```bash
cargo test -p shadow-lua
cargo clippy -p shadow-lua --all-targets
agent-spec lifecycle --code crates/shadow-lua specs/shadow-227-lua-sandbox-deadline-class-contract.spec.md
```
