spec: task
name: "热重载接线合约（019 兑现：双触发 + config_change 生产者 + 独立命令退役）"
inherits: project
tags: [config, hot-reload, wiring, hooks, slash-commands, security-gate]
depends: [shadow-019-config-hot-reload, shadow-013-hooks-system, shadow-017-skills, shadow-018-agents, shadow-008-config-layer]
estimate: 3d
satisfies: [REQ-SHADOW-012]
---

## 意图

019 建成了热重载原语（`DebouncedWatcher` / `classify_scope` 作用域三分 / `ReloadReport`
摘要 / `reload_skills` diff），但**接线面为零**（2026-10-01 取证，档案
`.planning/2026-10-01-hot-reload-wiring/`）：

1. `DebouncedWatcher` 唯一生产消费者是 `--debug` 门控的观察线程
   （`interactive.rs:314` / `rpc.rs:407`），语义只有「shadow.toml 变更 → redacted diff →
   debug trace」——skills/agents/权限的**应用面**零接线；019 承诺的 watch 面
   （skills/agents depth:2）从未建成。
2. 会话内 `/reload` 不存在（Builtin 8 个无 reload）；独立进程 `shadow reload` 只做
   skills diff + baseline 落盘，对运行中会话零作用。
3. `HookEvent::ConfigChange` 在 16 事件词汇表在册，但 HookFace 12 面无此事件、core
   测试明文记「rides the 019 reload face outside core」而该 face 从未建成；配置
   `[hooks.config_change]` 启动即报错（184 F2 resolver 拒绝）。
4. spec 019 七个测试选择器全部是 `reload/tests.rs` 原语级测试，其中
   `test_running_subagent_not_interrupted` 是常量自等伪断言；仓库内不存在任何
   「重载结果应用到运行中会话」的代码路径。

本合约把接线立为类级不变量：**「019 的作用域三分对运行中会话可达」**——手动 `/reload`
触达全部热加载/即时生效作用域，watcher 自动触达非安全面，`config_change` 钩子在重载
应用点真实派发；进行中的工作不打断，缓存归因诚实。

## 已定决策

- **合约分工**：019 保持原语层合约（允许修改面不变）；本约承接全部跨 crate 接线
  （shadow-cli / shadow-core / shadow-commands / shadow-config hooks 解析）
  <!-- lint-ack: decision-coverage — 组织性分工决策，无独立可观测行为，行为覆盖由后续各触发面决策与其场景承载 -->

- **触发面三分**（2026-10-01 用户定夺）：手动 `/reload`（`T0 帧面` 出 `usage 契约`，`/effort` `/rewind` 同形）；自动 `watcher`（`交互会话` + `rpc 装配面` 双面，`不受 debug 门控`）；`config_change` 生产者（`重载应用点派发`）
  - 手动：会话内 `/reload` Builtin + interactive `submit_route` 路由（`/effort` /
    `/rewind` / `/experimental` 同形：交互环路由优先，T0 帧面出 usage 契约）；
    一次性 `shadow run` 模式不武装（进程生命期与重载语义不匹配）
  - 自动：watcher 非 debug 门控武装（interactive + rpc 双面），**只自动应用 skills
    与 agents**（非安全面安全门，2026-10-01 用户定夺）；现有 `--debug` 的
    shadow.toml 诊断臂语义保持不变（观察不应用）
  - 退役：独立进程 `shadow reload` 子命令删除（skills diff 收编进会话内 `/reload`；
    `.shadow/reload-fingerprints.json` baseline 机制随之退役；034 契约快照若钉有
    reload 面则同步迁移）
- **重载作用域本轮五类**（2026-10-01 用户定夺「最小闭环 + hooks/commands」）：`skills`、
  `agents`、`权限键`（`下一次权限决策按新规则裁决`，`PolicyGate` 加整模替换面）、
  `hooks 配置快照`（`重载后触发的生命周期事件按新 hooks 配置派发`）、`Command` 类
  保留为原语面（`Command 类保留为原语面`）；Lua 插件沙箱重建与 MCP servers 重连不在本轮
  （PRD §9.3 全集剩余项留待后续合约）
- **权限键即时生效 = 手动 `/reload` 重建 `PermissionModel`**（重读 shadow.toml +
  rules files，经 `permission_model` 单源重建后整模替换；session allowlist 随整模
  替换重置为重建模的自有状态）；watcher 永不自动应用权限键与 settings——安全门
  为绝对规则，外部改文件不得静默放宽权限或注入钩子
- **agents 热替换**：`SubagentRuntime` specs 增内部可变 swap 面（现 `with_specs`
  装配期烤死）；`在跑子代理按旧定义完成`（spawn 时副本天然不打断），`下次 spawn 用新定义`；
  `available_agents` 提示层随之重组装
- **skills 热替换**：重扫 → diff（复用 `reload_skills` 的指纹面）→ 重建
  `SkillGateState` entries 与 `available_skills` 提示层；**active 激活槽保留**
  （进行中的激活与其 whitelist 不被重载打断）；skill body 本就激活时活读盘，
  快照面只有 listing + gate entries
- **无效变更拒绝**：任何 skill/agent 候选解析失败 → 整个重载拒绝（`skills 层与 gate entries 保持旧定义`），
  `错误行进摘要且会话继续可用`；shadow.toml 重读失败（破损 TOML）→ `权限模型、hooks 快照、settings 均保持旧值`
- **config_change 生产者**：shadow-config hooks 解析放行该事件段（184 F2 拒绝语义
  演进为 16 词汇全放行）；重载应用点经 shadow-hooks runner 派发（core 循环外，HookFace
  12 面不变；core unreachable 清单注释语义演进为「由 228 reload face 在 core 外派发」
  且自此为真）；派发走后台臂（184 F4 同形），钩子失败不阻塞重载应用、失败行进摘要；
  payload 携带变更摘要
- **缓存联动**：skills/agents 层变更经提示重组装自然进入前缀指纹，`归因为 system-prompt 变更而非 server-side eviction`；
  Anthropic 预热走 provider 既有 `warm_up` API 首次生产接线（`warm_up_supported` 能力门），
  `后台预热以新前缀发起且出「缓存已重建」提示行`；`不具备该能力的 provider 不预热也无提示行`
- **可观测**：`/reload` 输出变更摘要（`ReloadReport::summary_text` 扩展 settings/
  permission/hooks/commands 各类计数）；watcher 自动应用出 TUI 通知行
  （FileChangeNotice 同族 dim 行）；**不 bump wire 版本**（无新事件词汇，通知行
  沿用既有 notice 通道）
- **019 伪断言处置**：`test_running_subagent_not_interrupted` 在 shadow-config 侧
  重写为真原语钉（agent 变更分类 HotReload + 变更归因到名字），真实不打断行为钉
  由本约在 shadow-core 侧承载
  <!-- lint-ack: decision-coverage — 测试钉点处置决策，行为面由「进行中的子代理不被重载打断」场景承载 -->


## 边界

### 允许修改
- crates/shadow-config/**（reload/ 扩展 + hooks 解析放行）
- crates/shadow-core/**（PolicyGate / SubagentRuntime / SkillGateState / ContextManager
  提示面 / subagent 提示层组装）
- crates/shadow-commands/**（Builtin::Reload）
- crates/shadow-cli/**（interactive 路由 + watcher 武装 + T0 契约臂 + 独立命令退役）
- crates/shadow-hooks/**（如需 core 外派发面）
- crates/shadow-tui/**（通知行渲染如需）
- shadow.toml.example（hooks 注释归真）
- crates/shadow-config/CLAUDE.md、crates/shadow-commands/CLAUDE.md、crates/shadow-core/CLAUDE.md
- specs/shadow-019、shadow-013、shadow-184、shadow-171 修订注（折叠既有 bullet）

### 禁止做
- 不自动应用权限键 / settings / hooks / commands（watcher 安全门，绝对规则）
- 不打断进行中的子代理；不在重载路径重建 provider 或沙箱（Restart 作用域只报告不应用）
- 不静默重建缓存前缀（归因与提示行必须可达）
- 不引入新第三方依赖；不 bump wire 版本（无新事件词汇）
- 不删除或改写 019 的原语层场景选择器（其 lifecycle 以 shadow-config 自有测试为锚）

## 排除范围

- Lua 插件沙箱重建、MCP servers 配置重读重连（PRD §9.3 全集剩余项，后续合约）
- 文件型自定义 slash 命令重扫（2026-10-01 取证修订：shadow v1 的 `Command::Markdown`
  零生产构造点——文件型命令面不存在，`ReloadKind::Command` 保留为原语分类，重扫随
  插件/MCP 合约落地）
- serve / WS 远程会话的 `/reload` 面
- 重载摘要的会话 JSONL 持久化事件（本轮通知行 + 命令输出即可）
- settings.env 即时生效语义（019 已定决策保留原状，本轮不改其现状）

## 完成条件

### Rule: reload-manual — 手动 /reload 全量触达

场景: /reload 重扫 skills 与 agents 并重建提示层（critical）
  标签: critical
  测试:
    过滤: test_reload_command_rebuilds_skill_and_agent_layers
    层级: 集成
  假设 运行中的交互会话（装配期快照了 skills 与 agents）
  当 磁盘上新增一个 skill 与修改一个 agent 定义后提交 /reload
  那么 命令输出变更摘要含 1 added 与 1 modified
    并且 下一轮请求的系统提示含新 skill 行与新 agent 行

场景: /reload 重建权限模型即时生效
  测试: test_reload_rebuilds_permission_model
  假设 shadow.toml 的权限键在会话启动后被修改
  当 提交 /reload
  那么 下一次权限决策按新规则裁决
    并且 会话内 `PolicyGate` 持有的是重建后的模型

场景: /reload 更新 hooks 配置快照
  测试: test_reload_updates_hooks_snapshot
  假设 shadow.toml 的 hooks 段在会话启动后被修改
  当 提交 /reload
  那么 重载后触发的生命周期事件按新 hooks 配置派发

场景: Command 类保留为原语面（2026-10-01 取证修订）
  测试: test_command_kind_reserved_as_primitive
  假设 reload 原语层
  当 一条 Command 类变更进入 ReloadReport
  那么 其分类为 HotReload 且摘要行可载
    并且 本轮不接线文件重扫（见排除范围）

场景: /reload 零变更出零摘要
  测试:
    过滤: test_reload_no_changes_reports_zero
    层级: 集成
  假设 磁盘与装配基线一致
  当 提交 /reload
  那么 摘要各类计数为零且提示层不重建（前缀指纹不变）

场景: 无效 skill 或 agent 变更拒绝整类重载
  测试:
    过滤: test_reload_rejects_invalid_definition
    层级: 集成
  假设 磁盘上存在一个缺 description 的 skill 候选
  当 提交 /reload
  那么 错误行进摘要且 skills 层与 gate entries 保持旧定义
    并且 会话继续可用

场景: 破损 shadow.toml 拒绝配置类重载
  测试: test_reload_broken_config_keeps_old_config
  假设 shadow.toml 在会话启动后被改成非法 TOML
  当 提交 /reload
  那么 权限模型、hooks 快照、settings 均保持旧值
    并且 错误行进摘要且 skills/agents 重扫不受影响

场景: Restart 作用域键只报告不应用
  测试: test_reload_reports_restart_scope_keys
  假设 shadow.toml 的 provider 凭据或 sandbox 键被修改
  当 提交 /reload
  那么 摘要标出这些键为 requires-restart
    并且 provider 与沙箱实例保持原样

场景: T0 帧面 /reload 出 usage 契约
  测试: test_reload_t0_reports_usage_contract
  假设 非交互 dispatcher（T0 帧面）
  当 提交 /reload
  那么 返回 usage 契约文本且不触发重载（/effort /rewind 同形）

### Rule: reload-auto — watcher 自动应用（非安全面）

场景: watcher 自动应用 skills 变更（critical）
  标签: critical
  测试:
    过滤: test_watcher_auto_applies_skill_change
    层级: 集成
  假设 交互会话武装了非 debug 门控的 watcher
  当 磁盘上修改一个 skill 文件并越过稳定阈值
  那么 提示层与 gate entries 自动重建且下一轮请求携带新 listing
    并且 TUI 通知行出变更摘要

场景: watcher 自动应用 agents 变更下次 spawn 生效
  测试:
    过滤: test_watcher_auto_applies_agent_change
    层级: 集成
  假设 交互会话武装了 watcher
  当 磁盘上修改一个 agent 定义并越过稳定阈值
  那么 下次 spawn 用新定义
    并且 `available_agents` 提示层重建

场景: watcher 永不自动应用权限键与 settings
  测试:
    过滤: test_watcher_never_auto_applies_privilege_keys
    层级: 集成
  假设 交互会话武装了 watcher
  当 磁盘上修改 shadow.toml 的权限键并越过稳定阈值
  那么 `PolicyGate` 持有的模型保持装配期原样
    并且 出「/reload 以应用」提示行（权限应用只走手动）

场景: 进行中的子代理不被重载打断
  测试: test_reload_running_subagent_keeps_spec
  假设 一个子代理已按旧定义 spawn 且在运行中
  当 重载替换了该名字的 agent 定义
  那么 在跑子代理按旧定义完成（其 system_prompt 为 spawn 时副本）
    并且 重载后同名 spawn 用新定义

场景: rpc 模式武装同一 watcher
  测试: test_rpc_arms_reload_watcher_structural
  假设 rpc 装配面源码
  当 检查 watcher 武装点
  那么 rpc 与 interactive 走同一武装函数且不受 debug 门控

### Rule: reload-hook — config_change 生产者

场景: config_change 钩子段启动放行
  测试: test_config_change_hook_section_accepted
  假设 shadow.toml 配置了 [hooks.config_change] 段
  当 启动解析
  那么 接受该段且不再报错（184 F2 拒绝语义退役）

场景: 重载应用点派发 config_change
  测试: test_config_change_hook_fires_on_reload
  假设 会话配置了 config_change 命令钩子
  当 /reload 完成应用
  那么 钩子收到携带变更摘要的 payload（经 shadow-hooks runner，core 循环外）

场景: config_change 钩子失败不阻塞重载应用
  测试: test_config_change_hook_failure_non_blocking
  假设 config_change 钩子命令必然失败
  当 /reload 完成应用
  那么 重载应用本身成功且失败行进摘要（184 F4 后台臂同形）

### Rule: reload-cache — 缓存归因与预热

场景: 重载后前缀变更归因诚实
  测试: test_reload_prefix_change_attributed_honestly
  假设 重载改变了 skills 提示层
  当 下一轮请求发生缓存失效
  那么 归因为 system-prompt 变更而非 server-side eviction

场景: Anthropic 预热触发且提示
  测试: test_reload_triggers_anthropic_warmup
  假设 provider 具备 `warm_up_supported` 能力且重载改变了前缀
  当 重载应用完成
  那么 后台预热以新前缀发起且出「缓存已重建」提示行
    并且 不具备该能力的 provider 不预热也无提示行

### Rule: reload-retire — 独立命令退役

场景: shadow reload 子命令退役
  测试: test_shadow_reload_subcommand_retired
  假设 cli 子命令表
  当 检查 reload 面
  那么 子命令与 `.shadow/reload-fingerprints.json` baseline 机制均已删除
    并且 034 契约快照同步（若钉有该面）
