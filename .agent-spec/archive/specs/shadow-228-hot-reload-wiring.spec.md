spec: task
name: "热重载接线合约（019 兑现：双触发 + config_change 生产者 + 独立命令退役）"
inherits: project
tags: [config, hot-reload, wiring, hooks, slash-commands, security-gate, done]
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
  12 面不变——2026-10-02 合约 229 修订：词汇表 16→21、HookFace 随可达面扩至 19、
  三分区演进 19+2+0，本句「12 面不变」为 228 时点真值；core unreachable 清单注释语义演进为「由 228 reload face 在 core 外派发」
  且自此为真——2026-10-02 合约 230 修订：词汇表 21→22（增 `cwd_changed`，core
  `set_working_dir` 单点生产）、三分区演进 20+2+0、core 直 fire 名册 8→9（无
  `HookFace` 枚举变体，`fire_host_event` 派发）；/cd 成功臂对 extension watcher 重挂根
  （旧 watcher 退役、新根重臂，根路径不再固定于启动目录）——2026-10-03 合约 232 修订：
  词汇表 22→23（增 `dir_added`，/add-dir 应用面单点生产）、三分区演进 21+2+0、直 fire
  名册 9→10；`/reload` 与 auto-reload 的 skills 扫描根集扩为 cwd+附加目录集并集
  （`skills_rescan_roots`，cwd 先扫先赢，附加根由 `/add-dir` 臂与 resume 恢复臂挂
  watcher 并入同一组合信号））；派发走后台臂（184 F4 同形），钩子失败不阻塞重载应用、失败行进摘要；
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

- **2026-10-02 评审清偿（efdf4ce 评审 18 findings，`.planning/2026-10-01-efdf4ce-review/`）**：
  - `agents 类 diff=customs 作用域`：diff 基线与 swap 都不触及装配面固有的
    `内置 default spec`（`general-purpose`，`DEFAULT_SUBAGENT_NAME` 保留名）——
    内置头由装配面持有、重扫面永不产出保留名；swap 后目录表 = default 头 + customs，
    裸 `task` 兜底名不因重载漂移
  - `watcher 触发面收窄`：项目 skills 树（`**/SKILL.md`）+ 项目 agents 树（`**/*.md`）
    + 两份配置文件（`shadow.toml`、`.shadow.local/shadow.toml`）——全树任意位置的
    SKILL.md/`agents` 目录不触发（零变更通知噪音根除）；配置文件信号驱动
    `「/reload 以应用」提示行`（安全门不变，提示可达，spec 场景「修改权限键出提示行」
    在生产触发面真实可达）
  - `watcher 死亡面`：检测线程任何退出（创建失败含 inotify 上限耗尽 / 通道断开）→
    消费面`一次性告警并退役`接收臂（select 臂 `Ready(None)` 每轮通选热旋根除）；
    `Minimal 会话不武装 watcher`（207 零后台面，interactive spawn 点 profile 门）
  - `config 类基线推进`：`ReloadOutcome` 携 applied 后的配置文本，应用回合推进
    调用面基线（二次 `/reload` 零重放、改回原样重应用，`session allowlist` 不再被
    幻影重换装清空）；auto 面提示行每次编辑至多一次（提示后采纳观测文本）
  - `hooks fire 门`：config_change 仅在 hooks 快照`实际换装成功`后派发——auto 面
    （永不换装）与被拒回合（破损 TOML / 解析失败保持旧值）不 fire
  - `预热请求形状`：`warm-up 请求=系统 prompt+全量工具表+合法 user 结尾`
    （Anthropic 缓存序 tools→system→messages，094 裁剪要求 user 结尾——system-only
    请求必落零派发臂）；预热失败出警告行不再静默（`let _` 吞错退役）
  - `config_change payload 摘要`：`HookContext.message` = `ReloadReport::summary_text`
    （spec 决策「payload 携带变更摘要」兑现；「无自由文本通道」旧注释退役）
  - `非重载面告警`：`run`/`serve` 启动装配对 `config_change` 钩子段出「本会话无
    生产者、钩子不会 fire」告警（不拒绝——拒绝面已全局退役，告警恢复 184 F2 的
    可观测性而不回退 228 放行）
  - `类型化拒绝判定`：skills/agents 重扫诊断分流为解析错误与信任提示两通道
    （`SkillsRescan`/`AgentsRescan` 类型化结构），整类拒绝只看解析错误通道——
    「匹配显示文本子串」的判定面退役
  - `settings 键仅报告不应用`：HotReload 级 settings 键变更出「本轮不应用」说明行
  - `rpc 基线`：传真实 boot 配置文本基线（`None` 全 Added 幻影根除）；skills 基线走
    discovery-only 面（不重复构建提示层文本）
  - `槽位 poison 恢复式`：hooks 槽与 skill gate 锁 poison 走 `into_inner` 恢复
    （不静默禁用、不引入 panic 新模态）
- **2026-10-02 评审清偿修订（34 findings 批）**：`/reload` 在 clone 上补丁 skills/agents
  listing 后，**补丁结果经 `ReloadOutcome` 回写调用面的 live layers 快照**
  （`applied_layers` 字段；interactive `/reload` 臂与 rpc 调用点回写
  `mcp_background.layers`）——`/reload` 之后的任何 `rebuild_prompt_for_late_toolset`
  消费者（`/cd` 重组装、MCP 晚接线重组装）不再拿装配期陈旧清单覆盖活提示，
  提示面与激活面（skill gate）不再分叉

- agents 换装后工具名核验（2026-10-05 批3c修订，第三方复审 NA-2）：/reload 与 watcher 的
  agents 换装臂在换装后对当前注册表重跑 AG-3 工具名告警（`agent_tool_warnings` 单源）——
  启动面与热重载面同判；MCP 后台未落地时段按交互面 landing arm 既有推迟规则处理，不产假告警

## 边界

### 允许修改
- crates/shadow-config/**（reload/ 扩展 + hooks 解析放行）
- crates/shadow-core/**（PolicyGate / SubagentRuntime / SkillGateState / ContextManager
  提示面 / subagent 提示层组装）
- crates/shadow-commands/**（Builtin::Reload）
- crates/shadow-cli/**（interactive 路由 + watcher 武装 + T0 契约臂 + 独立命令退役）
- crates/shadow-hooks/**（如需 core 外派发面）
- crates/shadow-tui/**（通知行渲染如需）
- shadow.toml.example（hooks 注释归真；2026-10-05 批2修订：hooks 事件词汇表段落
  改从 23 事件单源派生的表述——旧文本「12 事件/4 无生产者」与生产全面矛盾
  （第三方复审 NF-3），并加「样例列名集合 == `HookEvent::all()`」结构守卫，
  与 `SAMPLE_CONFIG` 字节镜像同步）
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
  测试:
    过滤: test_reload_rebuilds_permission_model
    层级: 单元
  假设 shadow.toml 的权限键在会话启动后被修改
  当 提交 /reload
  那么 下一次权限决策按新规则裁决
    并且 会话内 `PolicyGate` 持有的是重建后的模型

场景: /reload 更新 hooks 配置快照
  测试:
    过滤: test_reload_updates_hooks_snapshot
    层级: 单元
  假设 shadow.toml 的 hooks 段在会话启动后被修改
  当 提交 /reload
  那么 重载后触发的生命周期事件按新 hooks 配置派发

场景: Command 类保留为原语面（2026-10-01 取证修订）
  测试:
    过滤: test_command_kind_reserved_as_primitive
    层级: 单元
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
  测试:
    过滤: test_reload_broken_config_keeps_old_config
    层级: 单元
  假设 shadow.toml 在会话启动后被改成非法 TOML
  当 提交 /reload
  那么 权限模型、hooks 快照、settings 均保持旧值
    并且 错误行进摘要且 skills/agents 重扫不受影响

场景: Restart 作用域键只报告不应用
  测试:
    过滤: test_reload_reports_restart_scope_keys
    层级: 单元
  假设 shadow.toml 的 provider 凭据或 sandbox 键被修改
  当 提交 /reload
  那么 摘要标出这些键为 requires-restart
    并且 provider 与沙箱实例保持原样

场景: T0 帧面 /reload 出 usage 契约
  测试:
    过滤: test_reload_t0_reports_usage_contract
    层级: 单元
  假设 非交互 dispatcher（T0 帧面）
  当 提交 /reload
  那么 返回 usage 契约文本且不触发重载（/effort /rewind 同形）

场景: /reload 回写 live layers 快照
  测试:
    过滤: test_reload_writeback_updates_layers_snapshot
    层级: 单元
  假设 应用回合补丁了 skills/agents listing（prompt_changed）
  当 `ReloadOutcome` 返回、调用面回写
  那么 live layers 快照持补丁后清单（后续 `rebuild_prompt_for_late_toolset`
    消费者读到新清单，不再回退装配期值）

场景: 热重载换装后工具名告警
  测试:
    过滤: test_reload_agents_swap_reports_tool_warnings
    层级: 集成
  假设 注册表无 `nosuchtool` 且磁盘 agent 定义声明 `tools: [nosuchtool]`
  当 /reload agents 换装臂执行（换装后重跑工具名核验）
  那么 换装生效且 outcome 警告含 AG-3 工具名核验告警（与启动面同词汇单源）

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
  测试:
    过滤: test_reload_running_subagent_keeps_spec
    层级: 单元
  假设 一个子代理已按旧定义 spawn 且在运行中
  当 重载替换了该名字的 agent 定义
  那么 在跑子代理按旧定义完成（其 system_prompt 为 spawn 时副本）
    并且 重载后同名 spawn 用新定义

场景: rpc 模式武装同一 watcher
  测试:
    过滤: test_rpc_arms_reload_watcher_structural
    层级: 集成
  假设 rpc 装配面源码
  当 检查 watcher 武装点
  那么 rpc 与 interactive 走同一武装函数且不受 debug 门控

### Rule: reload-hook — config_change 生产者

场景: config_change 钩子段启动放行
  测试:
    过滤: test_config_change_hook_section_accepted
    层级: 单元
  假设 shadow.toml 配置了 [hooks.config_change] 段
  当 启动解析
  那么 接受该段且不再报错（184 F2 拒绝语义退役）

场景: 重载应用点派发 config_change
  测试:
    过滤: test_config_change_hook_fires_on_reload
    层级: 单元
  假设 会话配置了 config_change 命令钩子
  当 /reload 完成应用
  那么 钩子收到携带变更摘要的 payload（经 shadow-hooks runner，core 循环外）

场景: config_change 钩子失败不阻塞重载应用
  测试:
    过滤: test_config_change_hook_failure_non_blocking
    层级: 单元
  假设 config_change 钩子命令必然失败
  当 /reload 完成应用
  那么 重载应用本身成功且失败行进摘要（184 F4 后台臂同形）

### Rule: reload-cache — 缓存归因与预热

场景: 重载后前缀变更归因诚实
  测试:
    过滤: test_reload_prefix_change_attributed_honestly
    层级: 单元
  假设 重载改变了 skills 提示层
  当 下一轮请求发生缓存失效
  那么 归因为 system-prompt 变更而非 server-side eviction

场景: Anthropic 预热触发且提示
  测试:
    过滤: test_reload_triggers_anthropic_warmup
    层级: 单元
  假设 provider 具备 `warm_up_supported` 能力且重载改变了前缀
  当 重载应用完成
  那么 后台预热以新前缀发起且出「缓存已重建」提示行
    并且 不具备该能力的 provider 不预热也无提示行

### Rule: reload-retire — 独立命令退役

场景: shadow reload 子命令退役
  测试:
    过滤: test_shadow_reload_subcommand_retired
    层级: 单元
  假设 cli 子命令表
  当 检查 reload 面
  那么 子命令与 `.shadow/reload-fingerprints.json` baseline 机制均已删除
    并且 034 契约快照同步（若钉有该面）

### Rule: reload-review — 2026-10-02 评审清偿语义修正

场景: agents 类 diff 不触及装配面内置 default spec
  测试:
    过滤: test_reload_agent_class_scoped_to_customs
    层级: 集成
  假设 生产装配的运行时目录表以内置 default spec 为头（无自定义 agent）
  当 提交 /reload（磁盘零变更）
  那么 摘要各类计数为零（default 不幻报 deleted）
    并且 default spec 在 swap 后仍可解析、裸 task 兜底名不漂移
    并且 新增一个 custom agent 的 reload 只报该 custom

场景: 配置文件编辑唤醒 watcher 出提示行
  测试:
    过滤: test_watcher_signals_config_change_for_hint
    层级: 集成
  假设 交互会话武装了 watcher
  当 磁盘上修改 shadow.toml 的权限键并越过稳定阈值
  那么 watcher 信号驱动自动回合且出「/reload 以应用」提示行
    并且 权限模型保持装配期原样（安全门不变）

场景: watcher 谓词限项目树与两份配置文件
  测试:
    过滤: test_watcher_relevant_path
    层级: 单元
  假设 watcher 触发判定
  当 全树任意位置的 SKILL.md 或 agents 目录外的 markdown 变更
  那么 仅项目 skills 树、项目 agents 树与两份配置文件触发
    并且 docs/agents/、node_modules/ 等树外路径不触发

场景: 检测线程死亡消费面告警并退役
  测试:
    过滤: test_reload_watcher_death_signals_closed_channel
    层级: 单元
  假设 watcher 创建失败（目录不可观察）
  当 检测线程退出且通道关闭
  那么 接收端读到关闭信号（消费面据此一次性告警并退役该臂）
    并且 通道关闭不产生任何变更信号

场景: Minimal 会话不武装 watcher
  测试:
    过滤: test_minimal_session_never_arms_reload_watcher
    层级: 集成
  假设 interactive 装配面源码
  当 检查 watcher 武装点
  那么 Minimal profile 在 spawn 点前置返回（207 零后台面）
    并且 接收臂带存在性前置（通道关闭即退役）

场景: config 基线随应用回合推进
  测试:
    过滤: test_reload_config_baseline_advances_on_apply
    层级: 集成
  假设 权限键在会话启动后被修改且已 /reload 应用
  当 无进一步磁盘变更再次提交 /reload
  那么 摘要为零（不幻影重报）且权限模型不重换装（allowlist 保留）
    并且 config_change 钩子不重复 fire

场景: 改回原样重应用不脱钩
  测试:
    过滤: test_reload_revert_to_baseline_reapplies
    层级: 集成
  假设 权限键修改已应用（会话基线=修改后文本）
  当 磁盘改回启动前原样并提交 /reload
  那么 权限模型按磁盘原样重建（不报零变更）

场景: auto 面 config 提示行同一漂移至多一次
  测试:
    过滤: test_watcher_config_hint_fires_once_per_edit
    层级: 集成
  假设 auto 面已对一次配置漂移出过提示行
  当 后续 watcher 信号驱动新自动回合（漂移文本未变且未应用）
  那么 不再重复提示行（独立文本闩，diff 基线不受污染）
    并且 手动 /reload 应用后新漂移重新提示

场景: hooks 快照未换装不派发 config_change
  测试:
    过滤: test_config_change_hook_fires_only_on_applied_swap
    层级: 单元
  假设 会话配置了 config_change 命令钩子
  当 auto 面观测到 hooks 段变更（或破损 TOML 被拒）
  那么 钩子不 fire（旧快照不谎报已重载）
    并且 手动 /reload 实际换装后才 fire

场景: 预热请求以合法前缀发起
  测试:
    过滤: test_warmup_request_prefix_is_legal
    层级: 单元
  假设 provider 侧 warm-up 裁剪语义（094）
  当 重载面构造的预热请求（系统 prompt+工具表+user 结尾）进入 build_body
  那么 消息表以 user 结尾（合法可缓存前缀存在）且工具表在 wire body 上

场景: 预热失败出警告行
  测试:
    过滤: test_reload_warmup_failure_surfaces_warning
    层级: 单元
  假设 provider 具备预热能力但预热请求失败
  当 重载应用完成
  那么 失败行进摘要（不静默、不出成功提示行）

场景: 非重载 face 启动告警 config_change 无生产者
  测试:
    过滤: test_config_change_hook_without_producer_warns
    层级: 集成
  假设 run/serve 装配面解析出 config_change 钩子段
  当 启动装配
  那么 出「本会话无生产者、钩子不会 fire」告警（不拒绝装载）

场景: 类型化拒绝判定不误拒信任提示
  测试:
    过滤: test_reload_untrusted_hint_does_not_reject
    层级: 单元
  假设 未信任项目的 skills 树存在候选
  当 提交 /reload
  那么 信任提示行照发但不触发整类拒绝（提示与解析错误分流）

场景: 不可读 skill 候选拒绝整类
  测试:
    过滤: test_reload_unreadable_skill_rejects_class
    层级: 单元
  假设 skills 树存在不可读候选（IO 失败族）
  当 提交 /reload
  那么 整类拒绝且旧定义保持（与解析失败同通道，不经显示文本判定）
