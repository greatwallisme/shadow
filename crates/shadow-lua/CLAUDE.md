# shadow-lua — Lua 5.4 沙箱运行时与 stdlib（015/016/227/037）

mlua **必须以 `feature = "vendored"` 编译**（内嵌 Lua 源码，不依赖系统 Lua 开发库，三平台同源——workspace 依赖已钉死）。

## 227 类级不变量（deadline 对一切 Lua 执行路径不可逃逸）

- 装载根白名单：`Lua::new_with(TABLE|STRING|MATH|COROUTINE|UTF8)`——io/os/package
  从装载根不存在；mlua 的 `_G`/base 无条件装载（print/dofile/load 由 hide-list 承担）；
  `os.date`/`os.clock`/`os.getenv` 退役为已知限界（shadow.time/os/env 替代面既有）。
  **037 修订**：`require` 不在 hide-list——它是宿主受控模块面（`modules.rs`），
  点分名只映射脚本根子目录，顶层入口文件结构性不可 require；`package` 系统仍不存在
- 协程覆盖：sandbox 安装期 shadow `coroutine.create`/`coroutine.wrap`（委托原实现），
  新线程经 `Thread::set_hook` 装 deadline hook（arm_thread_hook 单点）；escalation 逐线程
  各自升级——每个观测到 deadline 的线程都把自己升为 per-instruction（077 语义逐线程复刻；
  2026-10-01 评审清偿：一次性共享升级旗标退役，二线程 pcall 循环不再逃逸）；`wrap` 面经
  Lua 层 trampoline 复刻原生语义（`error(v,0)` 重抛原错误值，错误对象身份保真）
- 阻塞纪律：`LuaTool::run` 的转换+call+渲染+报告排水全程 `spawn_blocking`
  （`RegistryKey` 入 `Arc`）；命令臂 dispatch 保持同步有界面
- 宿主暴露面：`SandboxRunReport`（墙钟——取点先于 watchdog join——+ 平台 per-thread CPU
  time `thread_cpu_time()`——linux libc / macos mach thread_info 自声明 FFI（完整 XNU
  ThreadBasicInfo 布局）/ windows GetThreadTimes，零新增依赖——+ used_memory + 分类错误 +
  per-run drain 的 terminal/error 文本字节帽（RUN_TERMINAL_DRAIN_CAP=RUN_ERROR_DRAIN_CAP=2048））
  → `ToolContext.lua_run_report` 槽（每调用先排水）→ `EventKind::LuaRunReport` wire v27；
  失败运行同样出报告（排水不分成败臂）；子代理 origin 报告入 `persists_mid_turn` 持久化臂；
  TUI 只渲染 `error_kind` 分类，错误原文/terminal 文本不作为时间线内容
- `SandboxError::Path` 死变体已退役；watchdog 旗标全 `Relaxed`（正确性由 join happens-before 承载，
  全文件无 SeqCst 点）；`LUA_VERSION` 与 `_VERSION` 断言同源；`header_pairs` 走
  mlua 表遍历（整数键具名拒绝；缺省形态——未传 headers——按空 headers 执行，081 只增不改）

## 037 可用性再设计（限额/模块/文件根/布局）

- **限额**：`SandboxLimits::default` = 128 MiB / 30s（单源，跨 crate 同值由 run.rs
  `test_lua_settings_default_matches_runtime_default` 钉定）；`lua.timeout_secs`(1..=600) /
  `lua.memory_mb`(16..=1024) 经 `shadow-config::lua_sandbox_settings_from_config` 读取、
  CLI 装配（run.rs `lua_limits_from_settings`）喂给两 tier 每个 VM；同一 timeout 钳
  Lua hook 与全部原生阻塞调用（fs/http/process 的 `Deadline`），无第二常数
- **布局**（REQ-SHADOW-037-LAYOUT）：装载单位=lua 根的直接子目录（`<mod>/init.lua` 为入口，
  一模块一 VM）；模块目录即该 VM 的主 fs/require 根——兄弟模块结构性不可达，
  删目录即删模块；顶层散置 `*.lua` 不装载（逐个迁移警告），无 `init.lua` 的子目录具名跳过；
  仲裁报告以 `<mod>/init.lua` 路径具名
- **文件根**：`LuaSandbox.roots: Vec<PathBuf>` 有序根序列——主根=模块目录（require 搜索根），
  其后=项目根与 `lua.fs_roots` 追加根（安全键：`SecurityKeyPolicy::LuaFsRoots`，
  project 层剥除记违规；`..` 成分与不存在的路径装配期具名拒绝）。fs 读面依序试根取首个存在者
  （界外目标统一 not-found，无存在性 oracle；全根不可读时具名报错）；写面三分支定落点
  （已存在就地写 → 父目录存在则写在父目录下 → 其余落主根，主根界内性复查保留 dangling-link
  拒绝；分支② MUST 单独判父目录真实为目录，`canonical_within` 对缺失成分返 true 会吞掉分支③）；
  glob 跨根展开同名合并（全根不可读具名报错）
- **创建面**（2026-10-28）：`shadow.fs.mkdir(path)` 多级创建，**锚点=项目根 `roots[1]`**——路径
  无可观察成分时「就近选根」无意义（每个根都存在），故不可观察的创建必须声明锚点；某根已持父目录
  时按读面根序取首个。安全性=先 canonicalize **最深已存在前缀**验界内（其下成分不存在故不可能为
  链接），再逐级 `create_dir` 且**每级重新 canonicalize 复验**（竞态无确定性黑盒触发，故结构守卫
  `test_structural_native_faces_carry_deadline` 钉住循环内顺序），失败/被拒**回滚**本次已建级
  （已存在目录不删）。此前 Lua 插件结构性地无法在项目内建任何新路径：`write_file` 不建父目录，
  而唯一能跑 `mkdir` 的 `shadow.process` 仅 Global tier
- **敏感路径判定**（2026-10-28）：写面与 mkdir 共用 `sensitive_path_reason`，三档具名拒绝——
  执行面 `.git/hooks/**`/`.git/config`、凭据 `vault.enc`/`.shadow.local/**`、取证
  `.shadow/sessions/**`/`.shadow/audit/**`。**成分级**（`my.git` 不命中）、**大小写不敏感**（NTFS
  语义，`.GIT` 同样命中）、**canonicalize 之后**判定（界内链接不得洗白）。读面不受约束
- **require**（`modules.rs`）：`install_require` 宿主实现；点分段 `[A-Za-z0-9_-]` 形状校验
  结构性排除遍历（错误回显过帽+控制字符消毒）；`<root>/a/b.lua` → `<root>/a/b/init.lua`
  （单段名仅目录形态）；per-VM 命名注册表缓存 + Lua 5.4 package.loaded 纪律
  （先置 stand-in `true` 防循环，chunk 返回非 nil 时覆盖，**失败回滚 stand-in 可重试**）；
  模块路径逐项 canonicalize 界内复查（symlink 越根拒，与 shadow.fs 同一边界）；
  源码读取共享 `FS_READ_CAP_BYTES` + `Deadline` 分块读（禁原子整读，
  结构守卫 `test_structural_native_faces_carry_deadline` 已把 modules.rs 纳网）

## 模块

- `sandbox.rs` — `LuaSandbox`：构建 mlua VM，唯一 `shadow.*` 白名单入口；分级 `SandboxTier`（`Project` 只给安全模块，`Global` 额外获得特权模块）；`with_terminal_sink_and_roots` 多根构造
- `modules.rs` — 受控 `require`（037）
- `stdlib/`（**在 crate 根、`src/` 之外**，016 允许变更边界特意如此）— 15 个 `shadow.*` 模块：安全面 12 个 + Global tier 特权 3 个（`process` `http` `vault`，受沙箱超时约束；REQ-SHADOW-040 修订增 `vault`，HLD §4 的 14 模块定案由用户 2026-10-11 批准扩为 15）；按文件分组 `fs.rs` / `text.rs` / `util.rs` / `process.rs` / `http.rs`（http 走 `shadow-protocol` 单源，081）
- `register.rs` — 脚本侧 `shadow.register_tool/register_hook/register_command` 注册面；`register_extension` 冲突守卫单源（077，防 Lua 工具撞名劫持内建）；`register_hook` 第四个 `options` 表声明失败语义（`failure`/`on_timeout`，未知键与非法值注册期报错）——守卫型钩子必须显式 fail-closed，否则「钩子坏了」与「钩子放行」不可区分
- `tool.rs` — Lua 脚本作为工具暴露给 agent；`LuaHookCallable` 的返回值诊断三分（非 UTF-8 字符串 / 无法序列化的表 / `decision` 非字符串），不再统一报「返回类型不对」；`tests.rs` + `stdlib/tests.rs` — 内联测试

## 边界

- 脚本经白名单 API 访问能力，无任意 io/os；阻塞型原生调用（process/http）受沙箱超时钳位（077：timeout 下限回退沙箱上限）
- stdlib 15 模块集是 HLD §4 定案 + REQ-SHADOW-040 修订（2026-10-11 用户批准增 `vault`），不得随意增删（require 是装载面非模块，不在此列）
- slash 命令扩展由 `shadow-commands`（依赖本 crate）承载，勿在此做命令层逻辑

## 验证

```bash
cargo test -p shadow-lua
cargo clippy -p shadow-lua --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-lua.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-lua.spec.md
```
