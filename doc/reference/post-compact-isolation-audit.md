# 压缩后隔离审计（合约 201）

- 日期：2026-09-15
- 审计问题：CC 以 postCompactCleanup（packages/agent/postCompactCleanup.ts:31-77）修复
  「subagent 压缩腐蚀主线程模块级单例」；其根因是 CC 的 React/模块级单例缓存架构。
  shadow 为实例化架构——子代理在 subagent/mod.rs:946-949 经独立 `AgentLoop::new` +
  自有 truncating compactor 装配——表面上免疫。本审计逐面证实或证伪。
- 审计清单单源：代码常量 `AUDITED_SHARED_SURFACES`（crates/shadow-core/src/agent/compaction.rs），
  与本报告逐面对应；主线程 compact 的重置面独立枚举于 `MAIN_COMPACT_RESET_SURFACES`
  （两者语义不同，不得混用）。
- 三态判定：`immune`（实例化隔离，无共享面）/ `shared-safe`（共享但压缩路径只读或
  幂等，附论证）/ `shared-risk`（可被子代理压缩路径污染，需处置）。任何
  `shared-risk` 小节必须附一行 ASCII 关键字 `remediation:`（守卫解析器按此验收，
  避免模型可见面混入 CJK 字面量）。

## 结论总览

shadow 的子代理压缩触点全部收敛在 `AgentLoop` 实例自有字段上：压缩路径的全部写操作
为 `messages` / `file_state` / `usage_anchor` / `rebuild_head_len` / `request_cache` /
`auto_compact_failures` / `compact_counter` / `cache_diagnostics`（经
`end_session_compact`）与 collapse store——这些是 `AgentLoop` 结构体的私有字段
（crates/shadow-core/src/agent/mod.rs:282 起），子代理与主循环各自持有一份。十面中
无 shared-risk；清单的「子代理压缩触点」枚举见文末。

## memory(160)

verdict: immune

证据: 跨会话记忆走 `shadow_memory::MemoryStore`，主循环经 `apply_memory_instructions`
（crates/shadow-cli/src/run.rs:2208）装配 recaller；子代理 loop 的 memory 字段独立
（`AgentLoop` 私有字段，subagent/mod.rs:946 装配点不共享 memory 句柄）。压缩路径
（agent/compaction.rs 全文件）不触碰任何 memory 写面——`memory/` 模块的写入只发生
在回合末提取与显式 `/remember`，与压缩无关。

## instructions-lazy(172)

verdict: immune

证据: lazy 指令通道是 `AgentLoop.lazy_instructions: Option<Arc<Mutex<LazyTracker>>>`
（agent/mod.rs:276 起 struct 定义）；子代理装配点（subagent/mod.rs:946-949）不安装
该通道（None），主循环的 tracker 在压缩重置时经 `clear_lazy_injected`
（agent/compaction.rs end_session_compact:84-90）只清空主循环自己的 injected 集合。

## skills(171)

verdict: shared-safe

证据: 技能清单在会话装配期一次性发现并渲染进系统提示（shadow-skills crate，读侧
无缓存写回）；压缩不重写技能面——压缩后的技能可见性经既有 158 组装重组合保持只读。
子代理持同一只读清单句柄，但压缩路径对它是纯读（无污染通道）。

## agents(159)

verdict: shared-safe

证据: agent 定义经 `discover_agent_specs`（run.rs）在装配期解析为 `Vec<SubagentSpec>`
传值（subagent/mod.rs:1687-1735 各 wire 函数签名按值接收 `custom_specs`）；压缩不写
specs；子代理 spawn 期间对 specs 仅读。传值 + 只读 ⇒ 无共享可变面。

## diagnostics(020)

verdict: immune

证据: `AgentLoop.cache_diagnostics: CacheDiagnostics`（agent/mod.rs struct 字段）为
循环实例自有；压缩经 `end_session_compact` / `mark_post_compact` 只重写本实例的
baseline（crates/shadow-core/src/agent/compaction.rs:84-90）。子代理诊断累积在子
loop 自己的实例里（026/187 记录经 sink 回传父级，事件单向）。

## filehistory(193)

verdict: immune

证据: file checkpoint 引擎由 CLI 侧按会话装配（`file_state` 为 `AgentLoop` 私有字段，
crates/shadow-core/src/agent/compaction.rs:50-74 的 with_compactor /
set_compaction_inputs 写入的都是本实例状态）；压缩轮对 `file_state` 的合并写
（apply_compaction_outcome 与 compact_session 内）只落本循环。子代理 loop 的
file_state 独立默认空。

## flags(024)

verdict: shared-safe

证据: `FlagState` 经 Arc 共享（shadow-flags crate），生命周期全会话只读——压缩路径
对 flags 零写操作（全库压缩面无 flags 写点）；子代理继承的 flag 集合进入前缀指纹
（latch 集）后冻结（context/mod.rs Latch）。共享但只读 ⇒ 无污染通道。

## config-merge(008)

verdict: shared-safe

证据: `shadow.toml` 六层合并结果在装配期 resolve 成值（`resolve_agent_settings` /
`collapse_settings_from_config` 等 crates/shadow-config 入口全部按值返回）；循环内
不保留可变 config 缓存——`context_manager` 的 latch 冻结属本实例（context/mod.rs
Latch 单源）。压缩不写 config 面。

## mcp-registry(161/186)

verdict: shared-safe

证据: 工具/MCP 注册表 `ToolRegistry`（tools/mod.rs:724-731，`RwLock<IndexMap>` +
extension_tiers）经 Arc 在父子间共享，但注册表写入只发生在装配期与 186 后台接线
落地（land_mcp_wiring，回合边界外）；压缩路径对注册表零写。子代理经 depth 过滤的
registry 视图（187 机制）同样只读。并发启动（186）在压缩不可达的边界外。

## prompt-assembly(158)

verdict: immune

证据: 系统提示组装走 `AgentLoop.context_manager`（ContextManager，agent/mod.rs 私有
字段）+ 冻结的 `environment_memo`（同 struct，装配期收集一次）；压缩轮不重组提示，
仅经 `end_session_compact` 的 latch/懒注入清理作用于本实例（compaction.rs:84-90）。
子代理的 context_manager 独立实例化（subagent/mod.rs:946 AgentLoop::new）。

## 子代理压缩触点清单（从装配点出发的写操作枚举）

装配点 subagent/mod.rs:946-949（`AgentLoop::new` + `with_compactor(truncating_with_window)`）。
从该装配可达的压缩写面全部为子代理自有实例字段：messages 重建
（apply_compaction_outcome / compact_session / compact_partial_session）、file_state
合并、usage_anchor 置空、rebuild_head_len 记录、request_cache 置空、
auto_compact_failures 计数、compact_counter 递增、cache_diagnostics baseline、
collapse store 清理。无一写入父循环或任何 Arc 共享结构。

## 与 CC postCompactCleanup 的对照

| CC 面（postCompactCleanup.ts） | shadow 对应物 | 结论 |
| --- | --- | --- |
| 模块级单例缓存重置 | 无对应物——实例字段随 loop 生灭 | immune（对照表说明） |
| getUserContext 双层缓存 | 无对应物（环境快照冻结于 context_manager） | immune（对照表说明） |
| subagent 压缩后清理钩子 | 无需：实例化隔离使「清理」成为空操作 | immune（对照表说明） |

（2026-09-15 初版审计；随新增共享面扩展清单时同步本文件与常量。）
