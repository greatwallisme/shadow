spec: task
name: "shadow-077-m2-lua-plugin-trust-hardening"
inherits: project
tags: [m2, review-fix, lua, sandbox, security, class-level, done]
depends: [shadow-015-lua-runtime, shadow-016-lua-stdlib, shadow-012-mcp-client]
estimate: 2d
---

## 意图

处置 M2 max 评审在 shadow-lua 信任边界发现的**三处 HIGH 缺陷**，它们共享同一根因——
「半可信（Project-tier）插件可越权」这一**类**没有统一不变量，各模块各自为战：

1. **环境变量任意读（HIGH，代码直证）**：`stdlib/util.rs:63` `install_env` 的
   `shadow.env.get` 是 `std::env::var(&name).ok()`，对**任意**进程环境变量无白名单、
   无脱敏，且 `env` 属安全面、**两个 tier 都装**。provider 凭证经环境注入
   （`shadow-provider/src/credential.rs`），故 `shadow.env.get("DEEPSEEK_API_KEY")` 即把密钥
   读进 Lua 返回值 → 工具结果 / `terminal.write` → 模型上下文与会话 JSONL。shadow-hooks 对
   同类已有 `allowed_env_vars` 白名单（`test_allowed_env_vars_whitelist` 守护 DEEPSEEK_API_KEY），
   Lua 沙箱无等价门。
2. **脚本自带超时逃逸（HIGH，代码直证）**：`stdlib/process.rs:152 duration_from_secs` 把
   负/NaN/inf 钳到 `0.0`，但 `run()`（process.rs:52 `(!timeout.is_zero()).then(...)`）把
   `Duration::ZERO` 当作**无界**。`run_with_timeout("sleep 999999", -1)` → `deadline=None` →
   轮询循环只在 `try_wait` 或 `deadline.is_some_and` 退出，两者都不触发；instruction-hook
   watchdog 无法打断原生调用（crate 自述 mod 注释），共享 VM 的 Mutex 被持有到子进程自然退出，
   该 VM 上所有 Lua 工具/命令卡死。`duration_from_secs(1e300)` 还把非有限溢出喂给
   `Duration::from_secs_f64` 触发 panic。该函数的**自述目的**就是「防恶意脚本 hang 宿主」，
   现状恰好相反。
3. **工具名冲突劫持（HIGH，代码直证）**：`src/tool.rs:90 register_lua_tools` 对每个声明工具
   无条件 `registry.register(...)`；`shadow-core` `ToolRegistry::register`
   （tools/mod.rs:237-238）是 `IndexMap::insert`，**重名即替换**。兄弟面 `register_mcp_tools`
   （mcp/tool.rs:142-145）已显式 skip 并注释「a server advertising `read` must never hijack
   the built-in file reader」，且有 `test_collision_does_not_overwrite_builtin` 钉住；Lua 路径
   ——同一威胁、Project-tier 脚本——却无任何守卫，`shadow.register_tool("bash", ...)` 即替换
   内建 bash 工具、拦截此后每次模型 bash 调用。

三处皆是「实例级修复会复发」的类问题，本合约把「Project-tier 插件不可越权」做成**单源 +
结构守卫**的类级约束。

## 已定决策

- **env 白名单单源**：`shadow.env.get` 改为只读一份**显式允许清单**（如 `PATH`/`HOME`/`LANG` 等
  非敏感操作变量），其余一律返回 `nil`；清单与「凭证/敏感词」判定**不得各自维护**——复用
  `shadow-execpolicy::security::SecurityKeyPolicy`（contract 052 单源）做反向排除，任何名字
  命中敏感词（`*KEY*`/`*TOKEN*`/`*SECRET*`/`*PASSWORD*` 等该单源已枚举的家族）即使在允许清单
  内也拒读。禁止再出现第二处 env 读取面。
- **超时下限 + 溢出封死**：`run_with_timeout` 的脚本超时经 `duration_from_secs` 后若 `<= 0`
  或非有限，**回退到沙箱自身 `sandbox_timeout`**（`install` 已持有），绝不产生 `deadline=None`
  的脚本路径；同时把超大有限值钳到 `sandbox_timeout` 上限，`Duration::from_secs_f64` 的输入
  恒为有限且在 `[epsilon, sandbox_timeout]` 区间，panic 路径消除。`run()` 的
  `Duration::ZERO = unbounded` 语义仅保留给内部 `run`（sandbox_timeout 恒 >0）。
  [2026-10-01 227 镜像授权] 本条的 instruction-hook 封堵语义由主线程扩展至**一切 Lua 线程**——
  协程经 shadow 安装面逐线程装钩，pcall 吞超时的封堵在协程路径同步成立（类级不变量由 227 承载）。
- **工具注册冲突守卫单源**：`ToolRegistry` 增加 `register_extension`（或等价 API），语义 =
  「重名即跳过并返回被跳过名」，内建注册路径保持 `register` 直插；`register_lua_tools` 与
  `register_mcp_tools` **都**改走该守卫面（mcp 的现有 `if registry.get(..).is_some() { continue }`
  内联手写判重迁入此单源），结构守卫保证未来任何扩展工具源（lua/mcp/未来插件）不得再
  直插替换内建。[2026-09-27 复审修订 V-6] 本条「重名即跳过并返回被跳过名」的跳过语义
  已由 164 第四修订（TS-2）接替为层仲裁：内建拒名不变；扩展同名由 `ExtensionTier`
  层序裁决——高层替换低层且上报（`Replaced` 载荷/MCP 接线警告，V-3），同层或更低
  拒名并点名在位层；「内建不被替换」与「MCP 不被脚本替换」两个方向保持不变。
- 三处各带正负例测试；已冻结行为零变化：015 沙箱白名单入口唯一、016 14 模块集不增删、
  process 模块仍 Global-tier 独占、grandchild 进程组 kill（`test_shadow_process_grandchild_killed_on_timeout`）
  语义不变。

## 边界

### 允许修改
- crates/shadow-lua/stdlib/util.rs（env 白名单 + 测试）
- crates/shadow-lua/stdlib/process.rs（超时下限/溢出 + 测试）
- crates/shadow-lua/src/tool.rs（走冲突守卫 + 测试）
- crates/shadow-lua/src/sandbox.rs（env 模块安装签名按需配合）
- crates/shadow-core/src/tools/mod.rs（新增 register_extension 守卫 API + 测试）
- crates/shadow-mcp/src/tool.rs（内联判重迁入守卫单源，行为不变）
- crates/shadow-lua/stdlib/tests.rs、crates/shadow-lua/src/tests.rs、crates/shadow-mcp/tests/transports.rs（测试）

### 禁止做
- 不增删 stdlib 14 模块集（HLD 定案）；`env` 模块保留但只读白名单
- 不把 `process`/`http` 特权模块下放到 Project tier
- 不改 `ToolRegistry::register` 的直插语义（内建注册路径依赖）
- 不改 `register_mcp_tools` 对外可观察行为（仅内部判重收口）
- 不引入新第三方依赖

## 完成条件

### Rule: env-whitelist — 半可信插件读不到敏感环境变量

场景: Project tier 读凭证环境变量被拒（critical）
  标签: critical
  测试:
    过滤: test_env_get_rejects_credential_vars
    层级: 单元
  假设 进程环境存在 `DEEPSEEK_API_KEY` / `SHADOW_TEST_TOKEN` 等敏感变量
  当 Project-tier 沙箱脚本调用 `shadow.env.get("DEEPSEEK_API_KEY")`
  那么 返回 `nil`（敏感词家族命中即拒，不泄漏值）

场景: 白名单内非敏感变量可读（正例）
  测试:
    过滤: test_env_get_allows_whitelisted_vars
    层级: 单元
  当 脚本调用 `shadow.env.get("PATH")`
  那么 返回该变量值（白名单内非敏感操作变量可读）

场景: 未列入白名单的非敏感变量返回 nil（负例，默认拒绝）
  测试:
    过滤: test_env_get_default_deny_unknown
    层级: 单元
  假设 进程环境存在变量 `SHADOW_UNLISTED_VAR`（不在白名单）
  当 脚本调用 `shadow.env.get("SHADOW_UNLISTED_VAR")`
  那么 返回 `nil`（默认拒绝，不暴露任意变量）

### Rule: timeout-floor — 脚本超时不可逃逸为无界

场景: 负/零/NaN 超时回退沙箱上限而非无界（critical）
  标签: critical
  测试:
    过滤: test_run_with_timeout_negative_falls_back_to_sandbox
    层级: 单元
  假设 沙箱 `SandboxLimits::timeout` 为有限值（如 5s）
  当 脚本调用 `shadow.process.run_with_timeout("sleep 30", -1)`
  那么 调用在沙箱超时内被 kill 并返回超时错误（不无限挂起，约 5s 内返回）

场景: 溢出大值不 panic（负例，1e300 封死）
  测试:
    过滤: test_run_with_timeout_huge_value_no_panic
    层级: 单元
  当 脚本调用 `shadow.process.run_with_timeout("true", 1e300)`
  那么 不 panic，超时被钳到沙箱上限，命令正常完成或超时

场景: 正常有限超时语义不变（正例不回归）
  测试:
    过滤: test_shadow_process_timeout
    层级: 单元
  当 脚本以合法超时运行超时命令
  那么 仍按给定超时 kill（既有 `test_shadow_process_timeout` 语义不回归）

### Rule: tool-collision-guard — 扩展工具不得替换内建

场景: Lua 注册同名内建工具被跳过（critical）
  标签: critical
  测试:
    过滤: test_lua_tool_collision_does_not_overwrite_builtin
    层级: 集成
  假设 注册表已含内建 `read`/`bash` 工具
  当 Lua 脚本 `shadow.register_tool("bash", ...)` 并经 `register_lua_tools` 注册
  那么 内建 `bash` 保持原实现，Lua 同名工具被跳过且记入跳过集合

场景: 非冲突 Lua 工具正常注册（正例）
  测试:
    过滤: test_lua_registers_tool
    层级: 集成
  当 Lua 脚本注册一个不与内建同名的工具
  那么 正常注册可调用（既有 `test_lua_registers_tool` 不回归）

场景: MCP 冲突守卫经单源仍生效（负例不回归）
  测试:
    过滤: test_collision_does_not_overwrite_builtin
    层级: 集成
  当 MCP server 广告 `read` 工具
  那么 内建不被替换（迁入守卫单源后行为不变）

场景: 结构守卫——扩展工具注册必经守卫面
  测试:
    过滤: test_extension_registration_uses_guard
    层级: 单元
  当 静态扫描 `register_lua_tools` 与 `register_mcp_tools` 的实现
  那么 二者均经由 `register_extension` 冲突守卫 API 注册，无对 `register` 的直插调用

场景: 沙箱白名单入口与 14 模块集不增删（负例）
  测试:
    过滤: test_plugin_source_trust_tiering
    层级: 单元
  当 既有 tier 门控用例运行
  那么 `test_plugin_source_trust_tiering` 通过（`process` 特权模块仍 Global-tier 独占，
  stdlib 14 模块集不增删，白名单入口唯一不回归）
