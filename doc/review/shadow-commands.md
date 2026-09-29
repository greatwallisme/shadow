# 审核报告：shadow-commands

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-29 |
| 审核方式 | 静态审查（逐行读 `lib.rs`/`commands.rs`/`tests.rs`；全仓 grep 消费点与注册路径；与合约 014 及 142/183/190/207/221 对照；**未跑编译/测试**——遵守只读约定） |
| crate 规模 | 498 LOC（`lib.rs` 10 + `commands.rs` 374（含内联测试）+ `tests.rs` 114） |
| 依赖位置 | 仅 `mlua` + `serde_json` + `thiserror` + `shadow-lua`。**不依赖** `shadow-protocol`/`shadow-core`/`shadow-flags`。被 `shadow-cli`（`interactive.rs`：`dispatcher_for_profile`/`route_submit`/`dispatch_line`/补全菜单 `entries()`）消费 |
| 合约 | 主：`specs/shadow-014-slash-commands.spec.md`；关联 142（补全菜单描述）/183（`/mcp`）/190（`/status` 面板）/207（Minimal 过滤）/221（`/experimental`） |
| 审核范围 | `crates/shadow-commands/**`、`shadow-cli/src/interactive.rs` 的命令路由/分派/装配消费面、`shadow-lua/src/tool.rs`（`lua_command` 源） |

## 结论

`shadow-commands` 的**分派核心**（`CommandDispatcher` 的注册/查找/`dispatch_line` 解析、插件命名空间、`Builtin` 穷举 + `description()` 穷举）本身干净、可测、无 `unwrap`/占位。问题全部在**「这个 crate 声明的可执行面，生产中有没有接上」**：

1. 生产里 `route_submit`（`shadow-cli/src/interactive.rs:7298`）把 8 个内建命令里的 7 个（`/status`/`/compact`/`/dream`/`/remember`/`/effort`/`/experimental`/`/rewind`）**先行拦截**为宿主路由，`SubmitRoute::Command` 只剩 `/help` 会真正落到 `run_builtin`。于是这 7 个 handler 的「non-interactive dispatcher usage summary」**没有消费者**——全仓没有任何非交互入口使用 `shadow_commands`（`run.rs`/`serve.rs`/`rpc.rs` 零引用）。
2. 合约 014 的两条自定义命令交付面（markdown 体命令、Lua 命令）在**生产中没有加载器**：`Command::Markdown` 与 `Command::Lua` 只在 crate 内测试里被构造，插件的 `register_plugin` 同样零生产调用者。014 的对应完成条件由**crate 内手工 `register` 的单元测试**自证，与生产接线脱节（与 `shadow-lua.md` LU-1 同源：`lua_command`/`Command::Lua` 生产零调用者）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| CM-1 | **P2** | 自定义命令（markdown 体 / Lua 脚本）生产无可达加载路径：`Command::Markdown`、`Command::Lua`、`lua_command`、`register_plugin` 全仓仅测试构造，014 的两条交付场景由手工 `register` 的单元测试自证 | `commands.rs:44-53`、`tests.rs:39-52,79-113`；`shadow-cli/src/interactive.rs`（无自定义加载器） |
| CM-2 | **P2** | 8 个内建命令里 7 个的 `run_builtin` handler 生产不可达：`route_submit` 全部预先拦截，非交互面又无人消费 `shadow_commands`；其 doc 声称的「non-interactive dispatcher」消费者不存在 | `commands.rs:236-289` vs `interactive.rs:7298-7410` |
| CM-3 | P3 | 014 critical 场景「内建命令执行 `/status` 输出会话统计」由 stub 输出（`"shadow status: ready (N command(s) available)"`）自证，非真实状态面板（190 的面板测试在别处）；场景层级标「集成」实为 crate 内单元 | `commands.rs:243-246`、`tests.rs:33-42`、`specs/shadow-014` Rule command-dispatch |
| CM-4 | P4 | `CommandDispatcher::register` 对已存在名字静默覆盖（`BTreeMap::insert`），014「禁止做：不引入与内建命令冲突的顶层命令名」无结构守卫 | `commands.rs:157-159` |
| CM-5 | P4 | `dispatch_line` 对空名 `/`（或 `/␣…`）产出 `UnknownCommand { name: "" }`，错误文案出现空反引号 `` `/` `` | `commands.rs:193-205` |

## 详细发现

### CM-1（P2）自定义命令（markdown / Lua）生产无可达加载路径

合约 014 意图与已定决策：「内建命令 + 用户自定义命令（markdown 或 Lua 实现）」「自定义命令以 markdown 文件或 Lua 脚本实现」。crate 提供了承载类型：

- `Command::Markdown(String)`（`commands.rs:44-45`）
- `Command::Lua { sandbox, function }`（`commands.rs:46-53`）+ 构造器 `lua_command`（`commands.rs:320-327`）
- `CommandDispatcher::register` / `register_plugin`（`commands.rs:157-172`）

但全仓 grep：`Command::Markdown` / `Command::Lua` / `lua_command` / `register_plugin` 在 `crates/shadow-commands/**` 之外**零命中**；生产里唯一的注册调用是 `shadow-cli/src/interactive.rs:6949`，只注册 `Builtin`（Minimal profile 的子集）。也就是说：

- 没有任何 loader 扫描 `.shadow/commands/*.md` 或调用 Lua `shadow.register_command` 把结果 `register` 进 dispatcher；
- 014 完成条件里 `test_custom_markdown_command`（`tests.rs:39-52`）与 `test_lua_command_execution`（`tests.rs:79-104`）都**在测试体内手工 `dispatcher.register(...)`**，只证明「分派器能执行已注册的 Command」，**不证明**生产会把用户命令注册进去。
- `test_plugin_namespace_isolation`（`tests.rs:107-113`）同样手工 `register_plugin`，插件命令在产线无可达面。

这与 `shadow-lua.md` LU-1 是同一事实的两面：`lua_command`/`Command::Lua` 无生产调用者。注：用户可调用的「斜杠命令」在产线实际由 **skills**（合约 017，`skill_line_override`，`interactive.rs:4960` 一带）承担——即 014 的两条自定义命令交付面**名义存在、实体缺位**。

**建议**：二选一——(a) 落一个自定义命令 loader（扫描命令目录构造 `Command::Markdown`；Lua 侧把 `take_registrations().commands` 经 `lua_command` 注册），并把 014 的场景接到真实加载路径；(b) 若判定 v1 已由 skills 取代自定义命令，则把 014 的「自定义 markdown / Lua 命令」措辞与 `CLAUDE.md` 的模块说明一并降级为「预留/未实现」，并删除 `Command::Markdown`/`Command::Lua`/`lua_command`（或标注为预留），不留「已定决策停在纸面」。

### CM-2（P2）7/8 内建 handler 生产不可达

`route_submit`（`interactive.rs:7298-7410`）以词边界规则把以下内建全部拦截为宿主路由，**不进入 dispatcher**：`/compact(+select)`、`/clear|/reset|/new`、`/dream`、`/remember`、`/effort`、`/experimental`、`/mcp`、`/status`、`/resume`、`/rename`、`/rewind`、`!`/`!!`。只有以 `/` 开头且**未被拦截**的行才落到 `SubmitRoute::Command(line)` → `dispatcher.dispatch_line`（`interactive.rs:4987`）。

`CommandDispatcher::new()` 注册的 8 个内建中，被拦截的是 `status/compact/dream/remember/effort/rewind/experimental` 共 7 个；**唯一真正经 `run_builtin` 执行的是 `help`**。于是 `run_builtin`（`commands.rs:236-289`）里 7 个分支的返回文案——如 `"compact: session compaction triggered (contract 066)"`、`"experimental: usage …"`——是**不可达的生产代码**。它们的 doc 统一写着「this builtin only serves non-interactive dispatchers with the … summary」，但全仓没有任何**非交互**入口消费 `shadow_commands`（`run.rs`/`serve.rs`/`rpc.rs` 零引用；rpc.rs 的 `dispatch_line` 是同名不同物的 RPC 函数）。参照物不存在。

`dispatcher_for_profile`（`interactive.rs:6920-6950`）在 Minimal profile 下也只是「同表减去被过滤名」，被过滤名走 `render_filtered_dispatch` → dispatcher 的 **`UnknownCommand`** 路径，同样不进 `run_builtin`。

**建议**：既然宿主路由已全面接管，可把 `run_builtin` 的这些 `Output("… triggered")` 分支改为如实的、或干脆让内建 handler 只保留 `Help`、其余由调用方在 `Command` 层表达（避免「看起来像是实现在这里、其实永不执行」）。若确有非交互面计划消费，则需补该消费者。

### CM-3（P3）014 critical 场景由 stub 自证

`specs/shadow-014` Rule command-dispatch 的 critical 场景「内建命令执行：执行 `/status` → 输出会话统计且退出码为 0」，层级 `集成`，绑定 `test_builtin_command_dispatch`（`tests.rs:33-42`）。该测试实际断言：

```rust
let output = result.output().expect("status succeeds");
assert!(output.contains("status"));
assert!(output.contains("command"));
```

即断言 stub 串 `"shadow status: ready (N command(s) available)"` 的两个子串——**不是**真实的「会话统计」（缓存命中率/诊断）面板（真实面板由合约 190 宿主拦截、在 `interactive.rs` 另测）。所以 014 的 critical 场景是「crate 内单元断言一个非交互 stub」，与产线 `/status` 行为无关，且层级标注（集成）名不副实。

**建议**：把 014 该场景的绑定改为真实面板测试（或如实降级为「内建登记存在」的单元事实），避免 critical 场景被 stub 满足。

### CM-4（P4）`register` 无冲突防护

`register` 直接 `self.commands.insert(name, command)`（`commands.rs:157-159`），同名静默覆盖。014「禁止做：不引入与内建命令冲突的顶层命令名」没有结构守卫：任何调用方（未来 loader）用 `register("status", …)` 就能顶替内建而无声。当前因无自定义注册而不可达，但一旦 CM-1 落 loader，这个缺口会被放大。

**建议**：`register` 拒绝已存在的名字（返回 `Result` 或按前缀区分），保留一个显式的 `override` 通道。

### CM-5（P4）空命令名的错误文案

`dispatch_line` 对 `/`（或 `/` 后仅空白）解析出 `name=""`，`dispatch("")` 落到 `UnknownCommand { name: String::new() }`，`Display` 渲染为 `` unknown command `/` ``（`commands.rs:193-205`、`11-13`）。属边角文案瑕疵。

## 无问题面（审读确认）

- **穷举纪律**：`Builtin` 的 `description()`（`commands.rs:150-165`）与 `run_builtin` 都是穷举 `match`，新增内建不补则编译失败；`dispatcher_for_profile` 的 Minimal 枚举与 `CommandDispatcher::new` 由全集合测试钉定（`interactive.rs:17866` 一带）。
- **插件命名空间**：`plugin:<name>:<cmd>` 拼接使用 `PLUGIN_SEPARATOR` 单源常量，两个插件同名 `cmd` 不冲突（`test_plugin_namespace_isolation`）；顶层 `cmd` 不泄漏。
- **未知命令**：返回结构化 `UnknownCommand`，`CommandResult::output()` 为 `None`，不误当成功。
- **Lua 结果渲染**：`lua_text` 对结构化返回值走 `value_to_json` + `serde_json`，避免 Lua `table: 0x…` 指针串污染输出。
- **无沙箱逻辑越界**：命令层不实现沙箱，Lua 执行委托 `shadow-lua`（符合 crate 边界声明）。
- **`/experimental` 壳**：`Builtin::Experimental` 的 usage 串与 221 的交互面错误/页脚同字节（`test_experimental_builtin_usage` 钉定 `/experimental [<name> [on|off]]`）。

## 未验证事项（诚实声明）

- 本次**只读静态审查**：未执行 `cargo build/test/clippy`，未运行交互会话实测 `/help`/自定义命令。CM-1/CM-2 的「生产不可达」由全仓 grep 交叉确认（`Command::Markdown`/`Command::Lua`/`lua_command`/`register_plugin` 在 `crates/shadow-commands` 外零命中；`shadow_commands` 仅被 `interactive.rs` 引用）。
- CM-3 的「层级名不副实」为读 spec + 读测试推断；若 `integration` 语义在本仓另有所指需以 014 评审口径复核。
- 工作树 `doc/review/status.md` 有他人改动、`doc/review/{shadow-rollout,spec}.md` 未跟踪——未触碰。
