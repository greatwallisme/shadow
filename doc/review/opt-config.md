2026-10-25

# shadow-config 优化方案：配置面自然膨胀，不构成耦合

## 一、结论先行

`shadow-config` 的 4,481 行生产代码里有 24 个 struct/enum 定义（`lib.rs` 3,519 行），看着多，
但这是**配置面的固有形状**：每一节 `shadow.toml` 都需要一个带类型的读面。
这一份文档记录为什么它不需要结构改造。

> **B20 复核（2026-10-25）**：结论未过期，三处数字已漂移。用词法掩码
> 重测（整 crate 生产非空行口径）：`lib.rs` 生产段 2,466 行、整 crate 3,249 行
> （原文 3,519 / 4,481 是按行数截断法测的，含 `#[cfg(test)]` 前的空行与注释）；
> struct 16 / enum 8（原文 21 / 12）；`Config::` 的 `pub fn` 67（原文 41）。
> `agent/` 对 `Config::get` 零调用这一条**复核成立**（该目录 71 处 `.get(`
> 全是 `HashMap` / 锁守卫 / 快照句柄，没有一处走 config）。

| 项 | 值 | 判断 |
| --- | --- | --- |
| 生产 LOC | 4,481 | 中等 |
| `crates/shadow-config/src/lib.rs` 生产段 | 3,519 行 | 单文件为主 |
| 生产段 `unwrap`/`expect` | 0.6/k | 全仓最低 |
| 生产段 `clone` | 6.3/k | 正常 |
| 结构 / 枚举 | 21 / 12 | 配置节数量 |
| `Config::` 的 `pub fn` | 41 | 访问器 |

## 二、为什么「21 个 struct」不是问题

每一节配置都有对应的带类型读面，这是**有意的设计**而不是膨胀：

| 配置节 | 类型 |
| --- | --- |
| 会话上限 | `SessionLimits` |
| 记忆 | `MemorySettings` |
| 工具限制 | `ToolLimits` |
| agent | `AgentSettings` |
| web 搜索 | `ResolvedSearchProvider` |
| MCP | `McpServerDeclaration` / `McpServerEntry` |
| LSP | `LspServerEntry` / `LspConfig` |
| 压缩 | `CollapseSettings` |
| 诊断 | `DiagnosticsSettings` |
| Lua 沙箱 | `LuaSandboxSettings` |
| hooks | `HookEntry` / `HookEntryMode` / `HookCommandDeclaration` / `HookFailurePolicy` / `HookTimeoutPolicy` |

对比反模式的判据（`rust-design-patterns` 的「Overusing String Types」）：
这个 crate 做的是**相反**的事——它在把 `Table` 的字符串键读成带类型的结构，
而且每种配置节都有独立的类型，不是一个大 `HashMap<String, Value>` 到处查。

41 个 `pub fn` 访问器同理：`project_trusted()`、`violations()`、
`main_config_dir()`、`home_dir()`、`get()`、`get_str()` 各司其职。

## 三、真正的设计要点（都在正常态）

### 3.1 `Config` 的字段全部私有，只能通过访问器读

```rust
pub struct Config {
    data: Table,                    // 私有
    trusted: bool,                  // 私有
    env: Arc<dyn EnvSource>,        // 私有
    violations: Vec<SecurityViolation>,
    main_config_dir: Option<PathBuf>,
    vault: Option<Arc<dyn VaultSource>>,
}
```

这正是 [opt-core-tooling.md](opt-core-tooling.md) 要给 `ToolContext` 达到的目标形态：
内部数据私有、能力通过方法暴露。`shadow-config` 已经是这样了。

### 3.2 手写 `Debug` 做脱敏，三个出口共用一个源

```rust
impl fmt::Debug for Config {
    // contract 080：merged table 含 provider 明文密钥，{:?} 必须走
    // 与 Display / redacted_json 相同的 redact_security 单源
}
```

`Config` 与 `ConfigLoader` 的 `Debug` 都是手写的、都调 `redact_security`。
这是「敏感键脱敏单源」纪律的正确实现，不是重复代码。

### 3.3 `ConfigLoader` 的分层字段是配置模型的固有形状

```rust
pub struct ConfigLoader {
    env: Arc<dyn EnvSource>,
    default: Table,
    managed: Option<Table>,       managed_path: Option<PathBuf>,
    global: Option<Table>,        global_path: Option<PathBuf>,
    project_dir: Option<PathBuf>,
    local: Option<Table>,         local_path: Option<PathBuf>,
    trusted: bool,
}
```

四个层级（default / managed / global / project+local）各有 table 与 path 成对。
10 个字段是**配置层数 × 2**，不是上帝对象。

## 四、唯一值得记录的一点：`get` 的路径分配

```rust
pub fn get(&self, key: &str) -> Option<&Value> {
    let parts = key.split('.').collect::<Vec<_>>();
    get_path(&self.data, &parts)
}
```

每次点路径查询都分配一个 `Vec<&str>`。这是 41 个访问器里最常被调用的一条
（所有带类型读面最终都落到它）。

调用频次决定是否值得优化。实测：

| 位置 | `.get(` / `.get_str(` 次数 |
| --- | --- |
| `crates/shadow-config/src/lib.rs` | 76 |
| `crates/shadow-config` 全 crate（含测试） | 92 |
| 全仓 `.get_str(` | 24 |
| `crates/shadow-core/src/agent/**` | **0** |
| `crates/shadow-cli/src/run.rs` | 11 |

`agent/`（回合循环）**一次都不调**——回合用的是装配期解析好的
`SessionLimits` / `ToolLimits` / `AgentSettings` 等带类型结构。`run.rs` 的 11 处
全部在**装配函数**里（`provider_base_url`、`ssh_endpoint_from_config`、
`bash_command_prefix_from_config`、`resolve_ssh_key_path`）。

**结论：`get` 不在热路径上，一次 `Vec` 分配可以忽略，不改。**

这正是「网上随便能找到的优化方案」的典型陷阱——「避免每帧分配」听起来对，
但在这里被实测否决了。

## 五、必须保留的约束

- [ ] 分层合并顺序（default → managed → global → project → local）
- [ ] 项目层未受信时的安全过滤：`project_trusted()` / `violations()`
- [ ] 敏感键脱敏的单源（`redact_security`，三个出口共用）
- [ ] `~` 展开的空 HOME 视为未设置（否则相对路径会落到进程 CWD）
- [ ] `vault://` 引用无法解析时报 `NoSource` 而不是静默 `None`
- [ ] `include` 解析的锚点（`main_config_dir`）
- [ ] 环境注入源单源（`EnvSource`：测试与嵌入方看到同一个环境视图）
- [ ] `shadow.toml.example` 与本地 `shadow.toml` 的字节镜像（仓库级纪律）

## 六、收益

**无结构改动建议。** 本 crate 是其它 crate 改造的**参照标准**：

| 目标形态 | `shadow-config` 已具备 | `ToolContext`（opt-core-tooling.md）待达到 |
| --- | --- | --- |
| 字段私有 + 访问器 | 是（6 个字段全私有） | 否（32 个 pub 字段） |
| `Debug` 脱敏单源 | 是 | 不适用 |
| 分层配置的固有字段数 | 是（10 = 层 × 2） | — |
| panic 面 | 0.6/k | 需实测 |

如果 `shadow-config` 有可以改的地方，那也与「耦合」无关——它就是配置读面，
规模由配置文件支持的节数量决定，而这个数量只会继续增长。
