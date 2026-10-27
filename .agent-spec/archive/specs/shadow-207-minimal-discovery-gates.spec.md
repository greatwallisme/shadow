spec: task
name: "极简发现面闸门：指令/记忆/skills/agents/hooks/MCP/LSP/Lua/预取全关 + 压缩保留（keyring 来源已退役，见正文修订）"
inherits: project
tags: [minimal-mode, discovery, gates, hooks, mcp, lsp, memory, done]
depends: [shadow-205-minimal-startup-profile]
estimate: 2d
---

## 意图

极简模式的闸门全集（对齐 CC bare 闸门域划分，研究定案
`doc/reference/cc-minimal-mode-research.md` §三/§6.2）：Minimal 剖面下一切
需要发现、扫描、预取、派生子进程的上下文来源在装配层短路——指令发现（159/172）、
跨会话记忆与 dream（160/180/025）、skills（171）、自定义 agents（018）、
hooks（013 `disable_all` 硬闸）、MCP（012/186）、LSP（202-204）、Lua 脚本
（164）、keyring（OS 钥匙串来源；[207 修订 2026-09-25 评审 PR-1] 该来源已整体退役，原闸门
收敛为「配置 keyring 来源显式报错」）、后台预取（title 生成/热重载
watcher）。压缩族（027/198-201/173）完整保留，压缩后重组沿用会话剖面。
Full 剖面全部装配路径逐字节不变。

## 已定决策

- 闸门收束原则：全部关闭动作发生在 `shadow-cli/src/run.rs` 装配层（205 的
  `StartupProfile` 参数消费点），不在各领域 crate 内新增 minimal 检查——
  领域 crate 零改动（hooks 复用既有 `HookRegistry::disable_all(bool)` 硬闸、
  记忆复用既有 resolver 禁用语义 `Ok((None, _))`，两者零新机制）
- 指令：Minimal 下 `discover_project_context` 直接返回空层且 `InstructionLoader`
  零构造（159 唯一生产点 + 守卫测试纪律）
- 记忆：Minimal 下记忆 resolver 返回禁用语义、每回合抽取不装配、
  `DreamStarted`/`DreamFinished`/`MemoryRecallInjected` 三事件零产出、
  memory watcher 不启动
- skills：`skills_layer_with_diagnostics` 层文本为空且 `SkillLoader::discover`
  零调用；斜杠命令系统（014）独立于清单注入照常运行——补全菜单技能区零条目
  （无 /skills 命令，技能经菜单直列与 /skill-name 展开）、/skill-name 解析
  路径保留（无技能时自然无展开对象）
- agents：`AgentLoader` 目录源跳过；task 工具不进 Minimal 清单（206 六核心件
  定夺）——极简无子代理派生，无子代理继承面 [2026-09-17 用户定夺，对齐 CC
  bare 默认清单]
- hooks：`hooks_from_config` 组装后即 `disable_all(true)`——零注册等效面，
  全部 HookEvent 派发零执行
- MCP：`start_mcp_background_wiring` 整体跳过——零连接、零 MCP 工具进清单、
  `SessionPromptLayers` 无 MCP 重组合发生
- LSP：`attach_lsp_faces` 不调用——零 server 进程 spawn、
  `LspDiagnosticsInjected` 零产出
- Lua：Minimal 下 `experimental_lua` flag 通道视同关闭，无 Lua 工具注册
- keyring：OS 钥匙串凭据来源已整体退役（[207 修订 2026-09-25 评审 PR-1] 原 Minimal 闸门
  事实「keyring 槽位零调用」升级为全面收敛——配置 keyring 来源在装配层显式报错，两剖面
  一致）；provider 凭据链走 env/auth_file/显式配置键照常
  （provider 链不受损：env key + 配置 base_url/model 建会话可用）
- 后台预取：Minimal 下 title 生成与配置热重载 watcher（086）不启动——title
  是 side-channel LLM 请求（192），跳过的后果 = 极简会话无 LLM 标题，
  /resume 选择器行与 resume-by-title 按 192 既有降级语义回退（id 优先、
  无标题行按 192 既有形态显示），不新增面
- 压缩与检查点保留 [2026-09-17 补取证定案]：/compact、auto-compact、partial-compact
  （027/198-201）与 /rewind 背后的 193 回合边界 checkpoint 自动捕获照常工作
  （会话面写入，非预取域）；压缩后重组（173）消费会话头剖面标记走 Minimal
  组合分支——重组不重新发现任何上下文源；CC 侧同判（压缩链零 bare 闸门，
  2026-09-17 反编译补取证）
- 命令面按剖面过滤 [2026-09-17 用户定夺，偏离 CC 零闸语义]：Minimal 下被禁
  功能域的斜杠命令**视同未注册**——不进补全菜单，硬敲报与未注册命令一致的
  未知命令错误，不触达任何禁用功能。被过滤集：记忆域 /dream 与 /remember
  （记忆不加载不生成）、MCP 域 /mcp（零服务器面无意义）；技能域本就经
  发现面自然为空（补全菜单技能区零条目）。保留集：/status /help /compact
  /effort /rewind /clear /reset /new /resume /exit 及其隐藏别名 /quit
  （过滤按功能域不按 visible 位，别名随本体保留）。CC 对照：CC bare 对命令
  清单零闸（其启动期闸只命中 subscriptionManager 预取，非命令注册表），
  命令保持注册呈空态——shadow 不沿袭：其命令注册收束在装配层，按剖面过滤
  零成本，且与极简「只保留显式输入」哲学一致。机制：HOST_SLASH_TABLE 与
  Builtin 注册面消费 StartupProfile 单点过滤，Full 下全量不变
- 命令面冻结与 Lua flag 态 [2026-09-18 评审修复轮定夺]：三路由臂（/dream
  /remember /mcp）与 host_args_notice 消费**启动时冻结的命令面剖面**（构建
  dispatcher 与补全菜单的同一值），绝不读活 `model.startup_profile` 状态栏
  marker——会话内 `/resume` 按 205 F4 仅重指 marker（显示面），装配与命令面
  恒为启动态（「闸门全收束装配层」的必然推论；读活值会让 Full 启动→resume
  Minimal 头会话后 /dream /remember 渲染冻结 Full dispatcher 的成功形
  builtin 回执而真实动体被跳过=假确认）。flags 态是 Lua 通道唯一输入：
  Minimal 下不计算不校验（`[flags]` 误配与过期旗标警告在通道关闭时零产出），
  三入口调用点随 wire_lua 一并置于剖面闸内。Minimal dispatcher 注册枚举
  镜像 stock 全表、由 denylist 谓词过滤，全集等价测试钉定（stock 新增
  builtin 未入枚举即红，杜绝静默缺席）
- Full 不变量：Full 剖面下 hooks 注册、MCP 装配、LSP 装配、记忆装配四路径
  行为与现状逐字节相同

## 边界

### Allowed Changes

<!-- 注解一律写在注释里：行内中文括号会使 glob 解析失败（16-phase1/193 先例，206 实现期三度复发确认）。 -->
<!-- interactive.rs：装配调用面（build_agent/命令面/补全菜单/watcher 调用点）。 -->
<!-- serve.rs：205 已收 startup_profile 的 assemble_driver 消费点（206 决策行预告归 207）。 -->
<!-- shadow-commands/src/lib.rs：仅 Builtin 重导出可见性（装配层 Minimal 注册面按剖面重建所需），零逻辑改动。 -->
<!-- tests/pty_e2e.rs：205 的 --minimal pty e2e 补一行 hermetic 全局层内联键——207 的 keyring 闸 -->
<!-- 在无 env/配置键时按场景要求于装配期显式报错（不回落 keyring），该 e2e 原以无凭据启动。 -->
<!-- shadow-server/tests/serve.rs：跨 crate 结构守卫 needle 更新至 _for_profile 装配名（守卫意图不变）。 -->
<!-- tests/invariant_guards.rs：两个结构守卫 needle 同步（build_provider_for_profile / -->
<!-- mcp_background_wiring_for_profile 装配名），守卫意图（precheck 先序、后台接线归属）不变。 -->
<!-- rpc 当年不在 Allowed：rpc::run 无 profile 参数（205 修订按 193 定为工厂断言面）， -->
<!-- 传输协议面属排除范围；其保持的 Full 委托调用经 run.rs 的 *_for_profile wrapper 模式零 ripple。 -->
<!-- 2026-10-25 补记（本契约已归档，此处只作历史指针）：该排除的两个前提都已失效——rpc::run 现在 -->
<!-- 收 startup_profile，Full 委托 wrapper 也全部删除，于是 rpc 面在 206/207 里被漏了两代：实测 -->
<!-- `--minimal rpc` 仍连 MCP、注册 LSP、加载 Lua、且提示词带全部发现层。补齐见 -->
<!-- specs/capabilities/shadow-cli.spec.md 的 shadow-207 规则新增三场景。 -->

- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/serve.rs
- crates/shadow-commands/src/lib.rs
- crates/shadow-cli/tests/invariant_guards.rs
- crates/shadow-cli/tests/pty_e2e.rs
- crates/shadow-server/tests/serve.rs
- specs/shadow-207-minimal-discovery-gates.spec.md

### 禁止做
- 不改 shadow-hooks / shadow-memory / shadow-skills / shadow-agents /
  shadow-instructions / shadow-mcp / shadow-lsp / shadow-lua /
  shadow-provider 任一领域 crate（闸门只在装配层）
- 不删除任何 Full 路径行为（只增 Minimal 分支，Full 零 diff）
- 不在压缩路径新增 minimal 分支判断（重组经组合点自然沿用剖面）
- 不实现显式放行旗标（D3 定夺不新设，205 排除范围已记）
- 不把 SHADOW_MINIMAL 读取散布到装配点之外

## 排除范围

- prompt 资产内容与工具收窄/单行化（206；本合约只断言闸门关闭与零产出）
- serve/rpc 传输协议面
- Minimal 下的性能基准数字（启动耗时对比留实施后实测记录，不作验收门）

## 完成条件

场景: Minimal 指令发现短路
  测试:
    过滤: test_minimal_short_circuits_instruction_discovery
    层级: 单元
  假设 Minimal 剖面且项目夹具含 .shadow 指令文件与 AGENTS.md
  当 `shadow-cli/src/run.rs` 装配层的会话装配完成
  那么 discover_project_context 返回空层且 InstructionLoader 零构造

场景: Minimal 记忆全链禁用
  测试:
    过滤: test_minimal_disables_memory_pipeline
    层级: 单元
  假设 Minimal 剖面且 .shadow/memory 存在已有记忆文件
  当 会话运行多回合后收集事件流
  那么 memory resolver 返回禁用语义、MemoryRecallInjected 与 DreamStarted/DreamFinished 零产出、记忆文件零改动

场景: Minimal skills 层空且补全菜单技能区空
  测试:
    过滤: test_minimal_empty_skills_layer_completion_empty
    层级: 单元
  假设 Minimal 剖面且项目含 .shadow/skills 技能
  当 会话装配完成并展开补全菜单
  那么 `skills_layer_with_diagnostics` 层文本为空、SkillLoader 零调用且补全菜单技能区零条目

场景: Minimal 命令面按剖面过滤被禁功能域
  测试:
    过滤: test_minimal_command_surface_filtered
    层级: 单元
  假设 Minimal 剖面会话展开补全菜单
  当 列出全部斜杠条目
  那么 不含 /dream、/remember、/mcp 且命令面按剖面过滤经 HOST_SLASH_TABLE 与 Builtin 注册面的 StartupProfile 单点过滤生效
  并且 含保留集 /status /help /compact /effort /rewind /clear /resume /exit

场景: Minimal 硬敲被禁命令报未知命令
  测试:
    过滤: test_minimal_disabled_commands_dispatch_unknown
    层级: 单元
  假设 Minimal 会话分别提交 /dream、/remember、/mcp
  当 dispatch 逐条执行
  那么 三条均报与未注册命令一致的未知命令错误、记忆零读写、零 MCP 进程

场景: Full 命令面全量不变
  测试:
    过滤: test_full_profile_command_surface_intact
    层级: 单元
  假设 Full 剖面会话展开补全菜单并提交 /dream /remember /mcp
  当 对比命令条目集与命令执行路径
  那么 与现状基线快照逐字节相同且三条命令照常可达

场景: 会话内 resume 不改命令面裁决
  测试:
    过滤: test_resume_swap_keeps_command_face_on_boot_profile
    层级: 单元
  假设 命令面剖面与状态栏 marker 刻意相左（双向）
  当 提交 /remember
  那么 Minimal 面报未知命令、Full 面跑真实臂（None recaller 报禁用文本），两向均不出现成功形假回执

场景: Minimal agents 目录跳过且子代理不可派生
  测试:
    过滤: test_minimal_skips_agent_dirs_no_subagent
    层级: 单元
  假设 Minimal 剖面且项目含 .shadow/agents 自定义代理
  当 会话装配完成且模型发起 task 工具调用
  那么 `AgentLoader` 目录源零加载、task 零注册且派生请求报未知工具错误

场景: Minimal hooks 零注册
  测试:
    过滤: test_minimal_hooks_disabled_all
    层级: 单元
  假设 Minimal 剖面且 shadow.toml 配置了 hooks
  当 hooks_from_config 组装完成
  那么 disable_all(true) 生效且任一 HookEvent 派发零执行

场景: Minimal MCP 零装配
  测试:
    过滤: test_minimal_skips_mcp_wiring
    层级: 单元
  假设 Minimal 剖面且 shadow.toml 配置了 [mcp.servers]
  当 会话装配完成
  那么 start_mcp_background_wiring 零调用、MCP 进程零 spawn、工具清单无 MCP 工具且无提示词重组合

场景: Minimal LSP 零装配
  测试:
    过滤: test_minimal_skips_lsp_faces
    层级: 单元
  假设 Minimal 剖面且 shadow.toml 配置了 [lsp.servers]
  当 会话装配完成
  那么 attach_lsp_faces 零调用、LSP server 进程零 spawn 且 LspDiagnosticsInjected 零产出

场景: Minimal Lua 视同关闭
  测试:
    过滤: test_minimal_treats_experimental_lua_off
    层级: 单元
  假设 Minimal 剖面且 experimental_lua flag 为开
  当 工具注册表装配完成
  那么 无 Lua 工具注册

场景: Minimal 凭据 env 链存活（keyring 已退役）
  测试:
    过滤: test_minimal_skips_keyring_env_chain_works
    层级: 单元
  假设 Minimal 剖面且 provider 凭据经环境变量提供
  当 会话装配并发起一轮 provider 请求
  那么 请求按 env 凭据正常发出（keyring 来源已退役，无槽位可读取）

场景: Minimal 缺凭据时启动期显式报错
  测试:
    过滤: test_minimal_missing_credentials_error_explicit
    层级: 单元
  假设 Minimal 剖面且环境变量与配置键均无凭据
  当 会话装配请求 provider 凭据
  那么 报凭据缺失显式错误（启动期，措辞不含 keyring）且 Full 剖面保持延迟到请求时

场景: Minimal 后台预取不启动
  测试:
    过滤: test_minimal_skips_background_prefetch
    层级: 单元
  假设 Minimal 剖面会话启动
  当 启动期后台任务清点完成
  那么 title 生成与配置热重载 watcher 两任务零启动

场景: Minimal 下 /compact 照常工作
  测试:
    过滤: test_minimal_compact_works
    层级: 单元
  假设 Minimal 会话已有可压缩历史
  当 执行 /compact
  那么 压缩完成且 summary 按现有 027 语义落盘；auto-compact 与 partial-compact（198-201）走同一保留路径

场景: 压缩后重组沿用 Minimal 剖面
  测试:
    过滤: test_post_compact_reassembly_keeps_minimal
    层级: 单元
  假设 Minimal 会话完成一次压缩
  当 压缩后重组系统提示词
  那么 重组输出仍为 baseline-minimal + CWD/Date 形态且发现器零调用

场景: Minimal 与 untrusted Full 的发现差异面
  测试:
    过滤: test_minimal_trusted_equals_untrusted_layers
    层级: 单元
  假设 同一 trusted 项目夹具分别以 Minimal 与 untrusted Full 装配
  当 对比两者发现层文本
  那么 Minimal trusted 与 untrusted Full 的发现层均为空文本
  <!-- lint-ack: verification-metadata-suggestion — 双夹具内存装配对比，替身不适用 -->

场景: Full 剖面四装配路径行为不变
  测试:
    过滤: test_full_profile_four_assembly_paths_intact
    层级: 单元
  假设 同一项目夹具以 Full 剖面装配且配置了 hooks/mcp/lsp/memory
  当 装配完成
  那么 hooks 注册、MCP 连接、LSP 装配、记忆装配四路径与现状基线快照逐字节相同
<!-- lint-ack: bdd-rule-grouping — 平铺场景结构与 202-204 既有合约一致，闸门面行为无需 Rule 提升面 -->
