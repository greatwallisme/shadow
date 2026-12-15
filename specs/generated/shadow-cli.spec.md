spec: capability
name: "shadow-cli"
tags: [capability]
satisfies: [REQ-SHADOW-002-CLI, REQ-SHADOW-003, REQ-SHADOW-005, REQ-SHADOW-030, REQ-SHADOW-040-CLI, REQ-SHADOW-041-CLI, REQ-SHADOW-043-CLI, REQ-SHADOW-047-CLI, REQ-SHADOW-049-IDE-CMD, REQ-SHADOW-049-PILL-SCAN, REQ-SHADOW-049-PILL-DISMISS, REQ-SHADOW-049-PILL-CONSUME, REQ-SHADOW-050-CLI, REQ-SHADOW-051, REQ-SHADOW-052-CLI, REQ-SHADOW-053-CLI, REQ-SHADOW-054-CLI, REQ-SHADOW-055-CLI, REQ-SHADOW-056-CLI]
---

## 意图

`shadow` 二进制的入口与全部接线（合约 009）。三种模式（交互 / headless run / rpc）与 serve、vault
共享**同一套** agent core、同一套系统提示装配、同一套权限门与沙箱门。

这个 crate 的价值不在「有个 main」，而在**每一条能力都必须在这里有一个真入口**。历史上断过两类
线：整 crate 零反向依赖（库写完了没人调）、serve 未进 CLI。所以新增 crate 或能力的判据不是
「库里有 API」，而是「CLI 的某个子命令/旗标真的能到它」。

四条接线纪律：

1. **装配只有一处。** 系统提示、指令层、技能层、工具表、权限门、沙箱门、记忆面都在
   `assembly/` 里组装成一次会话；三种模式与 serve 都从这一处取。任何入口自行拼一套，就会出现
   「同一个会话两个真相」。
2. **`interactive.rs` 只做路由与显示驱动。** 它把一行输入分派到「内建命令 / 补全 / 提交 / 斜杠」，
   把事件流交给 TUI 渲染。业务决策在 core，渲染在 tui；这里多放一个判断，就是在两个地方各养一份。
3. **`/reload` 的重扫面是显式闸。** 手工面才重扫 `.shadow/lua/`；自动面永不重扫（Lua 模块是可执行
   内容，与 hooks / 权限同一道闸），且重扫要重新判 `lua.enabled` 与 `flags.experimental_lua`——
   被关掉的通道不得被一次重载复活。**工具永不重注册**：改工具表会移动 provider `tools` schema，
   直接断缓存前缀。
4. **凭据面单点。** `FileVaultSource` 是会话级单例（`/reload` 复用同一解锁实例，零重提示），
   `install_vault_source` 挂在 precheck_hooks 上覆盖 run / rpc / interactive / serve 四个入口；
   非交互面走 `SHADOW_VAULT_PASSPHRASE` 与管道 stdin，缺口令是分类错误。项目库的 `.gitignore`
   守卫在 `set` 时自动增补、启动装配时检测未 ignore 并告警。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-cli/**：：；`main.rs` / `lib.rs`（入口 + `dispatch` + `config` / `doctor` 两个轻量子命令）；`assembly/`（`mod.rs` 会话装配单点、`extensions.rs` 扩展层装配）；`interactive.rs` 与 `interactive/`（`router.rs` 行路由、`commands.rs`、`gates.rs`、`host_loop.rs`、；`run.rs`（headless）、`rpc.rs`、`serve.rs`（远程）、`vault_cmd.rs`；`reload.rs`（`/reload` 五类热重载应用面）、`add_dir.rs`、`cd.rs`、`mcp_cmd.rs`、`diag.rs`；`completion.rs`、`editing.rs`、`history.rs`；`tests/`（`cli.rs`、`cli_contract.rs`、`invariant_guards.rs`、`pty_e2e.rs`）

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁让任何入口自建一套会话装配——系统提示 / 指令层 / 技能层 / 工具表 / 权限门 / 沙箱门 / 记忆面 只能经 `assembly/` 一处组装，否则同一会话出现两个真相
- 禁在 `interactive.rs` 里做业务决策——它只做行路由与显示驱动；决策在 core、渲染在 tui
- 禁让新增 crate 或能力只有库 API 而没有 CLI 入口（M4 评审的「零反依赖」「serve 未进 CLI」是 同一类断层）
- 禁让自动 reload 面重扫 `.shadow/lua/`——Lua 是可执行内容，与 hooks / 权限同一道显式闸；重扫后 必须重判 `lua.enabled` 与 `flags.experimental_lua`（被关掉的通道不得被一次重载复活）
- 禁让 `/reload` 重注册工具——改工具表会移动 provider `tools` schema 并断缓存前缀
- 禁让 vault 源在 `/reload` 后变成新实例（会话级单例：同一解锁实例复用，零重提示）
- 禁绕过 `install_vault_source` 挂点（run / rpc / interactive / serve 四入口必须都覆盖）
- 禁在非交互面要求交互输入（口令走 `SHADOW_VAULT_PASSPHRASE`、`set` 值走管道 stdin， 缺口令是分类错误而不是挂起）
- 禁让项目库的 `.gitignore` 守卫缺位（`set` 自动增补覆盖行；启动装配检测未 ignore 即 stderr 告警）
- 禁在 CLI 层自建事件词汇、wire schema 或脱敏清单（单源在 `shadow-protocol`）
- 禁在入口各自解析自定义基线来源（解析只在一处，装配点只接收已解析文本）
- 禁让 `--minimal` 与自定义基线同时生效（Minimal 档只有一份精简资产，静默忽略会让操作者以为基线生效）
- 禁改 CLI flags / 子命令语义而不更新 `shadow-contract/src/cli.rs` 的冻结快照
- 禁让 `main.rs` 自行分派（必须走 `shadow_cli::dispatch`，集成测试与生产同路径）
- 禁把 `--debug` 的 trace 面写进会话持久化（只做实时订阅）

## 完成条件

<!-- 来源: shadow-009-cli / shadow-233 资源门 -->

### Rule: cli-workspace — 产物与资源门

场景: 工作区构建与单二进制（critical）
  标签: critical
  测试:
    过滤: test_workspace_cargo_build
    过滤: test_single_binary_output
    过滤: test_three_platform_build
    过滤: test_deps_smoke_tokio_serde
  层级: 集成
  假设 整个 workspace
  当 构建
  那么 构建通过且只产出一个 `shadow` 二进制；三平台同源可编译；tokio/serde 依赖可用

场景: 稳态内存门（critical）
  标签: critical
  测试:
    过滤: test_idle_rss_under_60mb
  层级: 集成
  假设 一个空闲会话
  当 测量 RSS
  那么 稳态低于 60 MB（2026-10-19 操作者定案把上限从 50 MB 提到 60 MB；旧线只留约 1.5 MB 余量）

场景: 分配器内存策略钉定（critical）
  标签: critical
  测试:
    过滤: test_idle_rss_allocator_policy_is_pinned
  层级: 集成
  假设 环境把 mimalloc 的 arena 预提交与巨页都放开（MIMALLOC_ARENA_EAGER_COMMIT=1 / MIMALLOC_ALLOW_THP=1）
  当 `shadow rpc` 空闲启动并测量 RSS 与 AnonHugePages
  那么 前置构造器钉定的策略压过环境变量：arena 按需提交、进程不取巨页（AnonHugePages 为 0），稳态仍在 60 MB 门内

场景: 依赖与清单约束
  测试:
    过滤: test_invalid_workspace_manifest_rejected
    过滤: test_core_crate_no_tui_dep
    过滤: test_no_banned_deps
    过滤: test_no_production_eprintln_in_library_crates
  层级: 集成
  假设 一份非法 workspace 清单、core 的依赖表、以及 workspace 依赖全集；各库 crate 的 `src/` 生产源码
  当 检查；扫描 `eprintln!`
  那么 非法清单被拒；core 不含 tui 依赖（方向不可逆）；被禁依赖（SQLite / reqwest 等）不在清单里； 库 crate 的 `src/`（排除 `bin/` 与测试段）不出现 `eprintln!`——写 stderr 一律走调试发射面（`shadow-rollout` 曾是唯一生产违规）

场景: 工具链钉定
  测试:
    过滤: test_toolchain_pin_matches_msrv
    过滤: test_ci_pins_the_toolchain
    过滤: test_clippy_config_carries_no_lint_levels
  层级: 集成
  假设 工具链钉定文件、CI 配置、clippy 配置
  当 检查
  那么 钉定值等于 MSRV、CI 使用同一钉定值；clippy 配置不含 lint 级别（级别在命令行给，配置里放等于绕过）

<!-- 来源: shadow-034 冻结面 -->

### Rule: cli-contract-freeze — CLI 冻结表面

场景: 活表面与冻结快照一致（critical）
  标签: critical
  测试:
    过滤: test_cli_contract_stable
    过滤: test_cli_contract_stable_134
    过滤: test_cli_contract_snapshot_places_session_flags
  层级: 集成
  假设 活的 clap 表面与 `shadow-contract` 的冻结快照
  当 比对
  那么 逐项一致；会话类旗标落在它们的子命令位置上（不在全局位置）；不需要 bless 旗标——
    漂移即红，修法是同步快照而不是放行

<!-- 来源: shadow-139 / shadow-203 配置面 -->

### Rule: cli-config-init — 配置初始化与样例镜像

场景: 样例写入与往返
  测试:
    过滤: test_config_init_writes_sample_to_cwd
    过滤: test_config_init_sample_round_trips_through_loader
    过滤: test_config_init_sample_round_trips_through_loader_139
  层级: 集成
  假设 一次 `shadow config init`
  当 写入并读回
  那么 样例写进 cwd，且能原样穿过 loader（样例必须是一份可加载的配置，不是文档）

场景: 拒绝覆盖与悬垂链接
  测试:
    过滤: test_config_init_refuses_to_overwrite_existing
    过滤: test_config_init_refuses_dangling_symlink
  层级: 集成
  假设 目标已存在，或目标是一个悬垂符号链接
  当 初始化
  那么 都拒绝（覆盖操作者配置是破坏；悬垂链接会写到一个看不见的地方）

场景: 样例与模板镜像
  测试:
    过滤: test_shadow_toml_example_is_byte_mirror_of_sample
    过滤: test_shadow_toml_example_is_byte_mirror_of_sample_203
    过滤: test_example_template_documents_web_section
    过滤: test_example_mcp_section_advises_against_latest
    过滤: test_example_template_documents_dream_keys_structural
    过滤: test_example_template_documents_memory_section
  层级: 守卫
  假设 `shadow.toml.example` 与内置样例
  当 比对并检查分段
  那么 两者逐字节镜像；web / mcp / dream / memory 各段都在样例里有说明；mcp 段明确劝阻
    使用 `latest` 标签（浮动标签会让同一配置在不同时间拉到不同 server）

场景: 样例的活跃键面与文档一致
  测试:
    过滤: test_sample_config_active_keys_match_documented_shape
  层级: 守卫
  假设 内置样例（以及与之字节镜像的 `shadow.toml.example`）
  当 解析成 TOML 表，并与文档声明的活跃键面比对
  那么 活跃键恰为 project.name、provider.default、provider.deepseek.model、effort.default
    四项（外加空的 `[include]` 段）；其余键一律是注释。注释改写可能把一行键提升到上一个
    段（段头被注释掉、键还留着），这种偏移不会被 loader 往返测试发现——`[include]` 在加载
    前就被摘掉，落进去的键静默加载成功——所以判定必须看解析后的键面

<!-- 来源: shadow-234 代理与凭据次序 -->

### Rule: cli-env-order — 代理与凭据的注入次序

场景: 子进程面不继承代理
  测试:
    过滤: test_bash_tool_does_not_export_proxy_vars
    过滤: test_child_spawn_faces_do_not_read_the_proxy_plan
    过滤: test_hook_env_whitelist_carries_no_proxy_names
  层级: 集成
  假设 一个配置了全局代理的会话
  当 派生 bash / 子进程 / 钩子
  那么 三面都不读代理计划、也不导出代理变量（代理只服务 provider 出站，泄漏给子进程会改变
    它们的行为并可能把凭据带去别处）

场景: vault 源先于代理解析
  测试:
    过滤: test_vault_source_installs_before_proxy_resolution
  层级: 集成
  假设 一个代理 URL 是 vault 引用
  当 装配
  那么 vault 源先装好，引用才能解析（次序反了会得到一个无法解析的代理地址）

<!-- 来源: 接线守卫（076/101/102/110/190/205/228/229/230） -->

### Rule: cli-wiring-guards — 装配单点守卫

场景: 提示提交单入口（critical）
  标签: critical
  测试:
    过滤: test_prompt_submission_single_production_entry
    过滤: test_prompt_entry_guard_detects_scattered_inject
    过滤: test_prompt_persistence_symmetric_across_modes
    过滤: test_inject_sites_have_symmetric_persist
    过滤: test_interactive_persist_helper_shared_with_run
  层级: 守卫
  假设 生产源码的各入口
  当 扫描提示提交与持久化点
  那么 提交只有一个生产入口、持久化在各模式对称；守卫本身能抓出散落的注入点（非空转）

场景: 三种模式共享装配点
  测试:
    过滤: test_build_agent_shares_subagent_wiring
    过滤: test_build_agent_shares_subagent_wiring_110
    过滤: test_build_agent_shares_subagent_wiring_111
    过滤: test_build_agent_wires_compactor
    过滤: test_collapse_settings_ride_every_entry_assembly
    过滤: test_resume_agent_derives_session_summary_path
    过滤: test_session_limits_resolver_lives_in_shared_layer
    过滤: test_provider_default_resolution_single_method
    过滤: test_share_window_guard_uses_production_assembly
  层级: 守卫
  假设 生产源码
  当 扫描
  那么 子代理运行器、压缩器、collapse 设置、会话限额解析、provider 默认解析都只经**一个**装配点
    （散落即出现两个真相）；恢复路径也从该点派生摘要路径并挂压缩输入

场景: 可达性与死机制守卫
  注: 这是**类**约束而非单点：压缩与 fork 的全部入口（`compact_session` /
    `end_session_compact` / `SessionStore::fork` / 生产压缩构造）必须有生产调用者；任何新增
    pub 机制不得再次零生产调用者。通用可达性守卫的宿主在本 crate 的
    `tests/invariant_guards.rs`，由本守卫集执法。[2026-09-29 修订] 类成员「生产压缩构造」由
    `TruncatingGenerator` 更名为 `Compactor::with_provider` /
    `AgentLoop::production_compactor`——027 换装后截断生成器退为测试替身与保留回退，
    不再是生产机制成员。
  测试:
    过滤: test_reachability_guard_detects_dead_mechanism
    过滤: test_guard_detects_dropped_fork_session_id
    过滤: test_guard_fork_session_id_consumed_after_fix
    过滤: test_compact_command_signature_requires_session_slot
    过滤: test_fork_sites_classified_for_task_store
    过滤: test_prune_pairing_assert_is_pinned_structural
    过滤: test_boundary_consumers_enumerated_mode_aware
  层级: 守卫
  假设 生产源码
  当 扫描
  那么 无死机制（写了没人调）、fork session id 被消费、compact 命令签名必须带会话槽、
    每个 fork 点对任务存储的分类明确、剪枝配对断言被钉住、边界消费者按模式枚举

场景: MCP 装配与运行期面守卫
  测试:
    过滤: test_guard_mcp_registration_runs_in_event_loop_arm
    过滤: test_guard_wire_mcp_split_single_source
    过滤: test_run_entry_awaits_all_mcp_before_first_request
    过滤: test_rpc_serve_entries_await_mcp_semantics
    过滤: test_interactive_precheck_precedes_provider
    过滤: test_rpc_mode_wires_config_reload_debug_watcher
    过滤: test_rpc_arms_reload_watcher_structural
    过滤: test_minimal_session_never_arms_reload_watcher
  层级: 守卫
  假设 生产源码
  当 扫描
  那么 MCP 注册在事件循环臂里跑、wire 的 MCP 拆分单源；run/rpc/serve 入口在首次请求前等完
    MCP；交互面 precheck 先于 provider；rpc 模式接上配置 reload 的 debug watcher；
    Minimal 会话**永不**装 reload watcher

场景: 契约注记与口径
  测试:
    过滤: test_latch_reset_docs_match_contract
    过滤: test_prd_and_contract_notes_match_229_semantics
    过滤: test_prd_and_inventory_notes_match_230_semantics
    过滤: test_sample_hooks_vocabulary_matches_event_all
    过滤: test_shadow_reload_subcommand_retired
  层级: 守卫
  假设 模块文档、PRD 注记、样例钩子词表
  当 比对代码
  那么 latch 重置范围只写 `/clear`（`/compact` 故意保留表）；229/230 语义注记与实现一致；
    样例钩子词表等于 `HookEvent::all()`；独立 `reload` 子命令确实已退役

<!-- 来源: 072 守卫集（2026-11-01 自 shadow-core 合约归位：测试宿主是 crates/shadow-cli/tests/invariant_guards.rs） -->

### Rule: guard-zero-production-caller — 零生产调用者守卫

场景: 守卫测试集随工作区测试常驻 等 3 项见证
  标签: critical
  测试:
    过滤: guard_suite_runs_with_workspace_tests
    过滤: guard_detects_known_dead_mechanism
    过滤: guard_zero_production_caller_allowlist_explicit
    层级: 集成
  假设 已知死机制被守卫抓住：守卫扫描一个仅测试调用、零生产调用者的 pub 入口（构造临时死函数或回放 R7 前的 compaction/fork 形态）
  当 守卫测试集随工作区测试常驻：运行 `cargo test --workspace`；已知死机制被守卫抓住：运行 guard-zero-production-caller；白名单 API 显式豁免：运行 guard-zero-production-caller 并检查白名单
  那么 以下各条同时成立：
    - 守卫测试集随工作区测试常驻：守卫测试集被执行（非 skip 非 ignore），任何守卫失败即报告具体违反面
    - 已知死机制被守卫抓住：该入口被标记为违反（守卫有效，能抓回 R7 #4/#5 类接线断层）
    - 白名单 API 显式豁免：白名单项均有显式理由（刻意导出的库公开 API），无白名单项是「因守卫失败临时放行」

### Rule: guard-resume-wellformedness — resume 重建配对不变量守卫

场景: 任意事件形状重建满足配对不变量 等 2 项见证
  标签: critical
  测试:
    过滤: guard_resume_reconstruction_always_wellformed
    过滤: guard_resume_reconstruction_rejects_dangling
    层级: 集成
  假设 一组事件形状：全解析 / 悬挂于流末 / 批量中途悬挂 / 有正文悬挂 / 空五形态；共享重建辅助接受含悬挂 ToolCall 的形状
  当 任意事件形状重建满足配对不变量：对一组事件形状（全解析/悬挂于流末/批量中途悬挂/有正文悬挂/空）逐条重建消息；悬挂形状被断言拦截：向共享重建辅助喂入含悬挂 ToolCall 的形状
  那么 以下各条同时成立：
    - 任意事件形状重建满足配对不变量：每条输出满足 tool 配对不变量（任何非空 tool_calls 的 assistant 消息，其后 tool 消息段覆盖全部 call_id）
    - 悬挂形状被断言拦截：断言/校验拦截或净化的悬挂调用不进入任何 assistant 消息（不变量强制，非仅测试期望）

### Rule: guard-cli-prompt-symmetry — CLI 提示持久化对称性守卫

场景: 持有会话存储的注入模式均对称持久化 等 2 项见证
  标签: critical
  测试:
    过滤: guard_cli_prompt_persistence_symmetric
    过滤: guard_cli_prompt_symmetry_rejects_unpaired_inject
    层级: 集成
  假设 新增注入模式未配持久化即失败：临时在 CLI 源码加一个无配对持久化的 agent.inject 调用点（或回放 R7 前 interactive 形态）
  当 持有会话存储的注入模式均对称持久化：扫描 CLI 生产源码的 agent.inject 调用点；新增注入模式未配持久化即失败：运行 guard-cli-prompt-symmetry
  那么 以下各条同时成立：
    - 持有会话存储的注入模式均对称持久化：每个生产注入点要么同路径持 user_prompt_event 持久化、要么所在模式显式声明无会话存储 （run/interactive 对称，rpc 显式豁免并注明理由）
    - 新增注入模式未配持久化即失败：该注入点被标记为违反（新增模式必须配持久化，否则守卫失败）

### Rule: guard-definition-fields-consumed — ToolDefinition 字段消费守卫

场景: 全部字段被执行路径读取 等 2 项见证
  标签: critical
  测试:
    过滤: guard_tool_definition_fields_all_consumed
    过滤: guard_tool_definition_field_consumption_rejects_unread
    层级: 集成
  假设 新增字段未消费即失败：临时在 ToolDefinition 加一个无读取点的字段（或回放 R7 前 interrupt_behavior 形态）
  当 全部字段被执行路径读取：扫描编排器执行路径对 ToolDefinition 各字段的读取点；新增字段未消费即失败：运行 guard-definition-fields-consumed
  那么 以下各条同时成立：
    - 全部字段被执行路径读取：每个字段至少有一个执行路径读取点（name / description / input_schema / is_concurrency_safe / interrupt_behavior / external_output 全消费）
    - 新增字段未消费即失败：该字段被标记为未消费（新增字段必须接线，否则守卫失败）

### Rule: guard-single-source-allowlist — 守卫白名单单源

场景: 白名单变更须显式理由（守卫自守）
  测试:
    过滤: guard_allowlist_changes_require_explicit_reason
    层级: 集成
  当 检查守卫白名单 定义，每项必须显式并注明理由
  那么 无理由的白名单项即违反（守卫自身不被静默放宽）


<!-- 来源: MCP 命令行面（183/186） -->

### Rule: cli-mcp-face — MCP 声明管理面

场景: add / list / remove / refresh
  测试:
    过滤: test_mcp_add_handshakes_catalogs_then_writes
    过滤: test_mcp_add_failure_keeps_declaration_out
    过滤: test_mcp_add_rejects_duplicate_before_handshake
    过滤: test_mcp_add_declaration_env_toml_roundtrip
    过滤: test_mcp_list_and_remove_faces
    过滤: test_mcp_remove_strips_project_declaration
    过滤: test_mcp_refresh_rehandshakes_and_updates
    过滤: test_mcp_refresh_unknown_name_and_per_server_isolation
    过滤: test_mcp_add_env_missing_equals_warns
  层级: 集成
  假设 一次 add / list / remove / refresh
  当 执行
  那么 add 先握手成功才写声明（失败不落半个声明）、重复名在握手前就拒、env 的 TOML 形状往返；
    list 与 remove 面可用、remove 只剥项目层声明；refresh 重新握手并更新、未知名与单服务器隔离
    都具名；env 缺等号给警告不静默吞

<!-- 来源: 顶层子命令面 -->

### Rule: cli-mode-gates — 模式旗标门

场景: 会话类旗标只属于会话模式
  测试:
    过滤: test_minimal_flag_refused_on_non_session_modes
  层级: 集成
  假设 在非会话模式（config / doctor 等）传 `--minimal`
  当 解析
  那么 拒绝（旗标若被静默接受，操作者会以为自己拿到了 Minimal 行为）

场景: resume 缺值吞掉
  测试:
    过滤: test_resume_value_shaped_token_is_swallowed
  层级: 集成
  假设 `--resume` 后面跟一个形似取值的 token
  当 解析
  那么 该 token 被当作取值吞下而不是被当成子命令（否则会话名恰好像命令时会跑错东西）

场景: debug 旗标多模式解析与 gc 报告单位
  测试:
    过滤: test_debug_flag_parses_all_modes
    过滤: test_gc_report_tail_units_match_constants
    过滤: test_gc_report_tail_units_pin_the_constants
  层级: 集成
  假设 各模式下传 `--debug`；以及 gc 报告尾部单位
  当 解析
  那么 各模式都能解析；gc 报告的单位文案与常量一致（单位写错会让数字看上去差一千倍）

场景: 审批策略映射
  测试:
    过滤: test_approval_policy_mode_mapping_asks_by_default
  层级: 单元
  假设 未显式配置策略
  当 映射
  那么 默认 Ask（不静默放行）

<!-- 来源: shadow-009 一次性执行面 -->

### Rule: cli-run-output — run 的输出契约

场景: `--json` 结构化输出（critical）
  标签: critical
  测试:
    过滤: test_run_json_structured_output
    过滤: test_run_json_success_stdout_only_json
    过滤: test_plain_stdout_clean
    过滤: test_interactive_degrade_goes_to_stderr_without_ansi
    过滤: test_run_debug_stderr_output
    过滤: test_run_debug_stderr_output_191
  层级: 集成
  假设 一次成功运行；一次带 `--debug` 的运行
  当 检查标准输出
  那么 `--json` 时 stdout 只有 JSON（不含任何人类可读噪声）；非 `--json` 时 stdout 干净；
    降级走 stderr 且不带 ANSI；`--debug` 只在 stderr 印一行指针（档位 + 产物根），
    行体写进项目 `.shadow/debug/events.jsonl`，stdout 仍只有数据

场景: 失败面各有报告
  测试:
    过滤: test_run_json_resume_failure_emits_report
    过滤: test_run_json_all_pre_turn_failures_emit_report
    过滤: test_run_json_features_misconfig_reports
    过滤: test_run_config_error_single_prefix
    过滤: test_broken_toml_surfaces_parse_error
    过滤: test_empty_stream_cli_json_fails
    过滤: test_run_json_continue_empty_store_reports
    过滤: test_run_json_bare_resume_reports
  层级: 集成
  假设 各类启动期与回合期失败
  当 运行
  那么 每一种都产出一份 JSON 报告（不是静默退出码）；配置错误只有一个前缀（不重复打两遍）；
    破损 TOML 报解析错误；空流在 `--json` 下是失败

场景: 分类启动失败不留会话文件
  测试:
    过滤: test_run_classified_startup_failure_leaves_no_session_file
  层级: 集成
  假设 一次在装配期就失败的运行
  当 退出
  那么 不留会话文件（留下一个空会话会让列表里出现「跑过但什么都没有」的幽灵）

场景: 非法旗标与配置错误优先级
  测试:
    过滤: test_unknown_cli_flag_rejected
    过滤: test_config_error_precedes_provider_error
    过滤: test_array_shape_check_precedes_unreachable_check
    过滤: test_broken_project_toml_is_a_hard_loader_error
  层级: 集成
  假设 非法旗标；同时存在配置错误与 provider 错误；同时存在数组形状错误与不可达事件错误；
    破损的项目 TOML
  当 启动
  那么 非法旗标被拒；配置错误先于 provider 错误报出；数组形状检查先于不可达检查；破损项目 TOML
    是硬错误（不降级成警告）

<!-- 来源: shadow-070/112 恢复面 -->

### Rule: cli-run-resume — 恢复与重建

场景: 恢复完整历史（critical）
  标签: critical
  测试:
    过滤: test_resume_restores_full_message_history
    过滤: test_resume_no_duplicate_user_prompt
    过滤: test_resume_preserves_wire_prefix
    过滤: test_resume_preserves_attribution
    过滤: test_resume_restores_hit_rate
    过滤: test_resume_attach_uses_loaded_events
    过滤: test_seed_from_store_rebuilds_checkpoint_coverage_and_vintage_gate
    过滤: test_compact_counter_seeding_guard
  层级: 集成
  假设 一次恢复
  当 重建上下文
  那么 完整消息历史被还原、不重复注入用户提示、wire 前缀逐字节保持（否则缓存全灭）、归因与
    命中率一并恢复；seed 来自已加载事件；检查点覆盖与版本门重建；压缩计数器落地有守卫

场景: 恢复上游计量锚点（critical）
  标签: critical
  测试:
    过滤: test_resume_restores_usage_anchor
    层级: 集成
  假设 一个含 `turn_usage` 行的会话被恢复，其上游报告合计高于本地估算
  当 `seed_from_store` 重建上下文
  那么 计量锚点按最后一条 `turn_usage` 重建（hit/miss/completion + 被覆盖的消息长度），
    ctx 快照不再回落到会低报的本地估算

场景: 重建良好形态（critical）
  标签: critical
  测试:
    过滤: test_reconstruct_output_always_wellformed
    过滤: test_reconstruct_wellformedness_guard_active
    过滤: test_reconstruct_drops_dangling_tool_call
    过滤: test_reconstruct_rewrite_double_tool_call_overrides_arguments
    过滤: test_reconstruct_feedback_between_results_keeps_pairing
    过滤: test_reconstruct_keeps_text_of_interrupted_segment
    过滤: test_reconstruct_unterminated_turn_tail_is_well_formed
    过滤: test_reconstruct_partial_batch_keeps_resolved_only
    过滤: test_reconstruct_normal_resume_unchanged
    过滤: test_interrupted_session_resume_continuation_wellformed
    过滤: test_reconstruct_retry_boundary_drops_abandoned_partials
    过滤: test_reconstruct_mixed_delta_and_consolidated
    过滤: test_dangling_toolcall_persisted_to_file_then_resume_cleans
  层级: 集成
  假设 各类被中断 / 残缺的会话
  当 重建
  那么 输出**总是**良好形态（工具调用与结果配对、无悬垂工具调用、无未终结回合尾巴）；重复工具
    调用以最后一次参数为准；结果之间的 feedback 保持配对；中断段落的文本被保留（信息不丢）；
    部分批次只保留已解析的；重试边界的废弃部分被丢弃；delta 与整块混排等价；正常恢复逐字不变；
    落盘的悬垂工具调用在恢复时被清理

场景: 压缩模式重建
  测试:
    过滤: test_resume_reconstruct_from_mode
    过滤: test_resume_reconstruct_up_to_mode_user_first
    过滤: test_resume_stamped_reconstruction_carries_seqs
    过滤: test_reconstruct_rebuilds_compacted_context_from_summary
    过滤: test_reconstruct_replays_todo_reminder_event
    过滤: test_reconstruct_defers_change_notice_inside_tool_run
    过滤: test_todo_updated_replayed_on_resume_stream
    过滤: test_reconstruct_micro_compaction_preserves_history
    过滤: test_reconstruct_summary_less_rebuild_boundary_clears
  层级: 集成
  假设 带压缩点的会话
  当 重建
  那么 from 模式从压缩点起、up_to 模式以用户消息领衔；重建携带 seq；摘要重建压缩后上下文；
    todo 提醒事件被重放；工具运行期间的文件变更通知被延后（不打断工具块）；
    时间基微压缩点的重建**不清空会话**（该轮只占位旧工具输出正文、不删任何消息，恢复后的
    前缀必须与存活期间一致），而摘要缺失的**重建**边界仍然清空前缀（两者同为
    `summary: None`，只能由 `strategy` 区分）

场景: 各类注入通道重放
  测试:
    过滤: test_hook_context_injected_persisted_and_replayed
    过滤: test_cli_uploaded_images_persist_and_resume_replays_parts
    过滤: test_image_result_roundtrip_resume_visible
    过滤: test_hook_rewake_resume_replays_tail_user_message
    过滤: test_hook_rewake_resume_dedupes_delivered_body
    过滤: test_steer_emits_event_and_reconstructs
    过滤: test_run_recall_event_persisted_in_conversation_order
    过滤: test_resume_replays_every_injected_channel
    过滤: test_resume_replays_lsp_diagnostics_injected
    过滤: test_file_change_notice_roundtrip
    过滤: test_lua_run_report_roundtrip
    过滤: test_reasoning_delta_round_trips_to_reconstructed_message
    过滤: test_reconstructed_plain_round_omits_reasoning
    过滤: test_reconstruct_maps_bash_exec_to_user_text
    过滤: test_reconstruct_skips_excluded_bash_exec
    过滤: test_session_file_matches_record_sample_asset
    过滤: test_session_file_matches_record_sample_asset_181
  层级: 集成
  假设 各类被注入并被持久化的内容
  当 恢复
  那么 每一个通道都按原有形状重放：钩子上下文、上传图像（parts 面）、图像结果、重唤醒尾消息
    （且已交付的正文不重复）、steer、召回（落在该回合事件批次内、按请求头位置，不在回合结束后追加）、
    LSP 诊断、文件变更通知、lua 运行报告、
    推理增量（纯文本回合不带）；bash_exec 映射成用户文本、被排除的 `!!` 不映射；会话文件形态与
    记录样例资产一致

场景: 失败回合不留悬垂提示
  测试:
    过滤: test_failed_turn_no_dangling_prompt_on_resume
  层级: 集成
  假设 一个失败回合
  当 恢复
  那么 不留下一条悬垂的用户提示（否则下一回合会看到两条「用户刚刚说了什么」）

场景: 恢复的 profile 跟随会话头
  测试:
    过滤: test_resume_profile_follows_session_header_not_flag
    过滤: test_run_resume_effective_profile_follows_header
    过滤: test_minimal_resume_of_full_session_stays_full
    过滤: test_resume_seed_lands_after_assembly_arms_lazy_dedup
    过滤: test_resume_pre_v13_session_tolerated
  层级: 集成
  假设 一个 Full 会话被以 `--minimal` 恢复；一个 v13 之前的会话
  当 恢复
  那么 生效 profile 跟随**会话头**而不是旗标（Full 会话恢复后仍是 Full）；seed 在装配武装 lazy
    去重之后落地；旧版本会话被容忍

<!-- 来源: shadow-205 Minimal 档 -->

### Rule: cli-minimal — Minimal 启动档

场景: Minimal 摘掉的全部面（critical）
  标签: critical
  测试:
    过滤: test_minimal_flag_folds_to_startup_profile
    过滤: test_shadow_minimal_env_folds_to_startup_profile
    过滤: test_minimal_flag_and_env_are_or_semantics
    过滤: test_minimal_literal_in_prompt_does_not_trigger
    过滤: test_cli_minimal_session_header_records_profile
    过滤: test_minimal_rpc_folds_with_zero_persistence
  层级: 集成
  假设 `--minimal`、环境变量、两者同时、提示词里出现字面量
  当 装配
  那么 旗标与环境都折叠到启动档（或语义）、提示词里的字面量不触发、会话头记录 profile、
    rpc 面折叠后零持久化

场景: Minimal 跳过各发现器
  测试:
    过滤: test_minimal_skips_all_discoverers
    过滤: test_minimal_short_circuits_instruction_discovery
    过滤: test_minimal_compose_skips_environment_collection
    过滤: test_minimal_does_not_enable_lazy_instructions
    过滤: test_minimal_injectors_bypassed
    过滤: test_minimal_disables_memory_pipeline
    过滤: test_minimal_skips_background_prefetch
    过滤: test_minimal_skips_agent_dirs_no_subagent
    过滤: test_minimal_no_subagent_derivation
    过滤: test_minimal_hooks_disabled_all
    过滤: test_minimal_skips_mcp_wiring
    过滤: test_minimal_skips_lsp_faces
    过滤: test_minimal_trusted_equals_untrusted_layers
    过滤: test_minimal_treats_experimental_lua_off
    过滤: test_minimal_excluded_tool_errors_as_unknown
    过滤: test_minimal_task_boundary_ignores_extension_namesake
    过滤: test_minimal_empty_skills_layer_completion_empty
    过滤: test_minimal_skips_keyring_env_chain_works
    过滤: test_minimal_missing_credentials_error_explicit
    过滤: test_keyring_credential_source_errors_in_both_profiles
    过滤: test_minimal_permissions_pipeline_intact
    过滤: test_minimal_compact_works
    过滤: test_post_compact_reassembly_keeps_minimal
  层级: 集成
  假设 Minimal 会话
  当 装配并运行
  那么 指令发现、环境收集、lazy 指令、各类注入器、记忆管线、后台预取、agent 目录与子代理派生、
    钩子、MCP、LSP 面全部摘掉；受信与未受信层一致；`experimental_lua` 视为关；被排除工具的调用
    返 unknown 错误；任务边界忽略扩展同名；空 skills 层时补全为空；keyring/env 链仍工作且缺凭据
    是显式错误；**权限管线保持完整**（Minimal 不做权限降级）；压缩仍可用且压缩后重装配仍是 Minimal

场景: Minimal 提示词形状与字节不变
  测试:
    过滤: test_minimal_prompt_composition_three_parts
    过滤: test_full_profile_assembly_is_byte_identical
    过滤: test_full_profile_prompt_and_tools_byte_identical
    过滤: test_full_profile_four_assembly_paths_intact
    过滤: test_minimal_run_assembles_with_profile
    过滤: test_minimal_env_var_run_records_profile
    过滤: test_full_profile_command_surface_intact
    过滤: test_filtered_builtin_names_stay_reserved_under_minimal
  层级: 集成
  假设 Minimal 与 Full 两种档
  当 组装
  那么 Minimal 提示词只有三段；Full 档装配与 205 之前逐字节相同（这是零扰动的要求）；
    四个装配路径都完整；Minimal 的 run 能装配并记录档位；Full 命令面不变；即便某内建被过滤，
    它的名字仍在保留集合里（不得被用户命令顶替）

<!-- 来源: shadow-176/041 内存与渲染纪律 -->

### Rule: cli-turn-memory — 回合内存与渲染节流

场景: 单次读取恢复
  测试:
    过滤: test_seed_returns_events_matching_store_resume
    过滤: test_resume_restores_without_second_resume_call
    过滤: test_resume_startup_reads_file_once
    过滤: test_resume_renders_restored_history
    过滤: test_resume_seed_error_surfaces
    过滤: test_resume_last_turn_ignores_compaction_prefix
  层级: 集成
  假设 一次恢复
  当 启动
  那么 文件只读一次、不二次调用 resume；渲染还原历史；seed 错误上浮；最后一回合忽略压缩前缀

场景: 渲染节流（critical）
  标签: critical
  测试:
    过滤: test_streaming_burst_marks_dirty_without_immediate_draw
    过滤: test_tick_draws_only_when_dirty
    过滤: test_keypress_draws_immediately
    过滤: test_approval_notify_draws_immediately
    过滤: test_batch_drain_applies_pending_events_single_wake
    过滤: test_drain_bound_keeps_input_arm_responsive
    过滤: test_drain_survives_channel_close
    过滤: test_draw_error_keeps_loop_alive
    过滤: test_no_redraw_while_ask_parked_idle
    过滤: test_render_policy_wake_kind_table
    过滤: test_burst_renders_at_most_tick_rate
    过滤: test_first_delta_visible_within_one_tick
    过滤: test_long_session_streaming_cpu_bounded
    过滤: test_long_session_streaming_cpu_bounded_187
  层级: 集成
  假设 一次流式突发、一次空闲、一次按键、一次审批通知、一次长会话
  当 驱动
  那么 突发只标脏不立刻绘制（帧率有上限，实测长会话 CPU 有界）、tick 只在脏时绘制、按键与审批
    通知立刻绘制；批排空单次唤醒应用全部待处理事件；排空有界且输入臂保持响应；通道关闭不崩；
    绘制错误不杀循环；ask park 空闲时不重绘；唤醒种类表固定；首个 delta 在一个 tick 内可见

场景: ctx 与命中率的回合内新鲜度
  测试:
    过滤: test_message_growth_publishes_snapshot
    过滤: test_snapshot_matches_refresh_stats_estimate
    过滤: test_midturn_tick_refreshes_ctx_stats
    过滤: test_usage_record_publishes_hit_rate
    过滤: test_ticker_midturn_refreshes_hit_rate
    过滤: test_drain_defers_lagged_to_175_semantics
    过滤: test_tokens_update_during_turn_stream
    过滤: test_no_token_estimation_in_stats_path_structural
    过滤: test_lagged_records_notice
    过滤: test_lagged_resyncs_cursor_no_duplicate_replay
    过滤: test_normal_recv_path_unchanged
    过滤: test_completion_replay_covers_unconsumed_tail
    过滤: test_completion_replay_skips_rendered
    过滤: test_persistence_uses_returned_events_exactly
    过滤: test_turn_events_render_during_turn
  层级: 集成
  假设 一次长回合
  当 驱动
  那么 ctx 快照随消息增长与 tick 刷新（回合内新鲜）、usage 记录发布命中率、tick 刷新命中率；
    令牌流在回合内更新；lagged 时记录 notice 并重同步游标（不重复重放）；正常接收路径不变；
    补全重放覆盖未消费尾部且跳过已渲染；持久化用返回的事件逐字；回合内事件实时渲染；
    **统计路径里没有令牌估算**（结构守卫：估算会被读成真值）

场景: 流式落盘（flusher）
  测试:
    过滤: test_midturn_flush_lands_during_parked_stream
    过滤: test_flusher_tail_skips_already_landed_prefix
    过滤: test_flusher_closed_batch_keeps_reasoning_block_whole_across_windows
    过滤: test_flusher_reads_the_mirror_so_a_lag_cannot_truncate
    过滤: test_flusher_residue_is_the_mirror_past_the_cursor
    过滤: test_flusher_open_run_holds_until_closing_event
    过滤: test_flusher_failed_attempt_degrades_with_backoff
    过滤: test_flush_lane_single_flight_skips_when_busy
    过滤: test_settle_waiting_waits_out_inflight_before_tail
  层级: 集成
  假设 一次被 park 的流、一个未闭合的 run、一次落盘失败
  当 中途落盘
  那么 已落前缀不重落；跨窗口的推理块保持完整（不劈开）；读的是镜像所以滞后不会截断；
    残留是游标之后的镜像；未闭合的 run 等到闭合事件；失败按退避降级；单飞跳过忙时；
    结算等待在飞落盘结束再收尾

<!-- 来源: shadow-041 重唤醒 -->

### Rule: cli-rewake — 重唤醒链与帽

场景: 链帽（critical）
  标签: critical
  测试:
    过滤: test_rewake_chain_cap_degrades_fourth_hop
    过滤: test_user_input_resets_rewake_chain_cap
    过滤: test_delegation_wake_cap_defers_until_reset
    过滤: test_delegation_completions_share_rewake_chain_cap
    过滤: test_busy_select_arms_the_delegation_completion_wake
  层级: 集成
  假设 连续四次纯重唤醒
  当 达到第四跳
  那么 前三跳放行、第四跳被扣下并给具名诊断；用户输入重置计数器；委派完成与重唤醒**共享**同一个
    帽（两套计数器等于帽失效）；忙时 select 挂上委派完成唤醒（否则回合运行期间完成的委派没有消费者）

场景: 三个接线面
  测试:
    过滤: test_idle_rewake_blocking_opens_new_turn
    过滤: test_busy_rewake_injects_reminder_at_tool_boundary
    过滤: test_mid_turn_drain_moves_bodies_into_the_slot
    过滤: test_background_band_is_polled_in_both_loops
    过滤: test_turn_loop_struct_prefers_completion_over_shutdown
    过滤: test_every_turn_exit_runs_the_exit_funnel
  层级: 守卫
  假设 空闲时重唤醒、忙时重唤醒、回合中排空
  当 处理
  那么 空闲时会话开新回合、忙时在工具边界注入提醒、回合中排空把正文搬进槽；后台带在两个循环里都被
    轮询；回合循环结构优先处理完成再处理停机；**每一个**回合退出都走共享退出漏斗（散落的
    `return TurnExit::Exit` 即红）

<!-- 来源: shadow-169/153 审批面 -->

### Rule: cli-approval — 审批闸门

场景: 会话内 allow 与自定义回调
  测试:
    过滤: test_session_allow_wires_policy_gate_approve
    过滤: test_custom_approval_callback_drives_gate
    过滤: test_ask_decision_upgradable_via_approve
    过滤: test_run_mode_default_approval_denies
    过滤: test_shift_tab_cycles_ask_allow
    过滤: test_shift_tab_leaves_never_to_ask
    过滤: test_allow_mode_runtime_auto_approves_unknown
    过滤: test_never_mode_runtime_denies_unknown
    过滤: test_policy_gate_set_policy_reaches_evaluate
    过滤: test_shift_tab_ignored_while_turn_running
    过滤: test_mode_cycle_never_writes_config
    过滤: test_no_approve_folds_to_never_display_and_gate
    过滤: test_no_approve_keeps_allow_display
    过滤: test_no_approve_survives_two_cycles
  层级: 集成
  假设 各类模式切换
  当 切换与判定
  那么 会话 allow 接到 policy gate；自定义回调驱动门；ask 决策可经批准升级；run 模式默认拒；
    shift+tab 在 ask/allow 间循环且不会把 never 转成 ask；allow 自动放行未知、never 拒绝未知、
    `set_policy` 真的到达 `evaluate`；回合运行中忽略切换；**切换绝不写配置文件**（会话级）；
    `--no-approve` 折叠为 never 显示与判定、不改变 allow 显示、经两轮循环仍生效

场景: 停靠信号与对话框
  测试:
    过滤: test_shared_gate_park_emits_signal
    过滤: test_park_signals_and_front_carries_dialog_data
    过滤: test_idle_approval_wake_renders_the_front
    过滤: test_idle_approval_wake_closes_on_an_empty_queue
    过滤: test_two_live_asks_queue_and_promote
    过滤: test_key_decision_promotes_the_next_ask_into_the_pane
    过滤: test_decision_closes_dialog_same_frame
    过滤: test_no_dialog_no_decision_routing
    过滤: test_second_ask_gets_fresh_dialog
    过滤: test_reset_drains_stale_signals
    过滤: test_reset_keeps_a_live_detached_ask
  层级: 集成
  假设 一次 park、两个并发 ask、一次重置
  当 处理
  那么 共享门发出信号且队首携带对话框数据；空闲唤醒渲染队首、队列空时关闭对话框；两个活 ask
    排队并在决断后晋升下一个；决断当帧关闭对话框；无对话框时不路由决断；第二个 ask 拿到新对话框；
    重置排空陈旧信号但保留仍然存活的游离 ask

场景: 键面
  测试:
    过滤: test_first_keypress_decides_immediately
    过滤: test_plain_chars_ignored_while_approval_open
    过滤: test_arrow_selection_and_enter_confirm
    过滤: test_approval_highlight_lives_on_the_render_source
    过滤: test_approval_esc_still_denies
    过滤: test_cancel_settles_and_closes_without_pre_decision
    过滤: test_ctrl_c_cancels_request_not_turn
    过滤: test_ctrl_c_cancels_request_not_turn_169
    过滤: test_approval_view_replaces_input_mode_exclusive
  层级: 单元
  假设 审批对话框打开
  当 按键
  那么 首键立即决断；普通字符被忽略（不能把它打进输入行）；方向键选中、Enter 确认；高亮来自渲染源；
    Esc 仍是拒绝；取消结算并关闭且不产生前置决策；Ctrl-C 取消的是**请求**而不是回合；对话框
    独占输入模式

场景: 决策通知与边界
  测试:
    过滤: test_approval_verdict_notice_first_line_digest
    过滤: test_decision_notice_inserted_immediately
    过滤: test_turn_completion_settles_the_ask_boundary
    过滤: test_cancel_flag_settles_unparked_ask
  层级: 集成
  假设 一次决断、一次回合完成、一次取消
  当 处理
  那么 决断通知立刻插入并带首行摘要；回合完成结算 ask 边界；取消旗标结算未 park 的 ask
    （否则它会一直挂着）

<!-- 来源: shadow-141 `!` 直接执行 -->

### Rule: cli-bang — `!` 直接执行

场景: 执行与形状（critical）
  标签: critical
  测试:
    过滤: test_bang_submit_executes_and_emits_bash_exec
    过滤: test_bang_bang_marks_excluded
    过滤: test_non_bang_lines_unaffected
    过滤: test_bash_exec_exit_code_preserved
    过滤: test_bang_result_shapes
    过滤: test_bang_replay_enters_live_context
    过滤: test_bang_output_truncation_marks_and_bounds
    过滤: test_bare_bang_rejected_without_spawn
    过滤: test_second_concurrent_bang_rejected
  层级: 集成
  假设 一条 `!cmd`、一条 `!!cmd`、一条普通行、一条超长输出、一条裸 `!`、一次并发
  当 执行
  那么 `!` 执行并发出 bash_exec 事件；`!!` 标记为排除（不进上下文）；普通行不受影响；退出码保留；
    结果形状固定；重放进入实时上下文；超长输出被截断且带标记；裸 `!` 被拒且不派生；第二条并发
    `!` 被拒

场景: 超时与中断
  测试:
    过滤: test_esc_kills_running_bang_process
    过滤: test_bang_timeout_reports_timed_out
    过滤: test_bang_command_rides_context_timeout
  层级: 集成
  假设 一条超时的 `!`、一次 Esc
  当 处理
  那么 超时报告「超时」；命令跟随工具上下文的超时（没有第二个超时）；Esc 杀掉运行中的进程

场景: 路由与命令提交
  测试:
    过滤: test_route_and_reject_helpers
    过滤: test_route_prompt_mcp_prefix
    过滤: test_enter_applies_slash_and_dispatches
    过滤: test_status_routed_not_prompted
    过滤: test_unknown_slash_command_reports_error
    过滤: test_quit_exit_compact_semantics_unchanged
    过滤: test_compact_routes_instructions_and_word_boundary
    过滤: test_clear_routes_with_aliases
    过滤: test_clear_command_resets_agent_and_forks_fresh_session
    过滤: test_clear_fork_failure_keeps_pointer_and_reports
    过滤: test_host_command_with_args_gets_notice_not_unknown_command
    过滤: test_host_command_with_args_gets_notice_not_unknown_command_183
  层级: 集成
  假设 各类提交形态
  当 路由
  那么 路由与拒绝助手正确；MCP 前缀被路由；Enter 应用斜杠并派发；`/status` 被路由而不是当提示词；
    未知斜杠报错；`/quit` `/exit` `/compact` 语义不变；compact 带指令且按词边界；clear 支持别名、
    重置 agent 并 fork 新会话、fork 失败时保留指针并报告；宿主命令带参时给 notice 而不是
    unknown command（未知命令的报错会误导操作者）

<!-- 来源: shadow-228 /reload -->

### Rule: cli-reload — 会话内热重载

场景: 重扫与应用（critical）
  标签: critical
  测试:
    过滤: test_reload_command_rebuilds_skill_and_agent_layers
    过滤: test_reload_command_rebuilds_skill_and_agent_layers_228
    过滤: test_reload_reports_command_changes
    过滤: test_reload_command_diff_reports_no_phantoms
    过滤: test_reload_writeback_updates_layers_snapshot
    过滤: test_reload_rebuilds_permission_model
    过滤: test_reload_detects_direct_rules_file_edit
    过滤: test_reload_updates_hooks_snapshot
    过滤: test_reload_rescans_custom_commands
    过滤: test_reload_agent_class_scoped_to_customs
    过滤: test_reload_agents_swap_reports_tool_warnings
    过滤: test_reload_rescans_lua_commands
  层级: 集成
  假设 一次 `/reload`
  当 应用
  那么 技能与 agent 层重建、命令变更被报告且无幻影条目、写回更新 layers 快照、权限模型重建、
    直接改规则文件也能被检出、钩子快照更新、自定义命令重扫、agent 类只作用于自定义（内建默认
    spec 不参与 diff 也不被逐出）、agent 换入时重新校验工具名并给警告、lua 命令重扫

场景: Lua 通道的显式闸
  测试:
    过滤: test_reload_rescan_skips_when_lua_channel_disabled
    过滤: test_reload_rescan_skips_without_experimental_flag
  层级: 集成
  假设 `lua.enabled` 关闭，或 `experimental_lua` 旗标关闭
  当 `/reload`
  那么 都不重扫 lua（被关掉的通道不得被一次重载复活）

场景: 基线推进与回退
  测试:
    过滤: test_reload_no_changes_reports_zero
    过滤: test_reload_no_changes_reports_zero_228
    过滤: test_reload_config_baseline_advances_on_apply
    过滤: test_reload_config_baseline_advances_on_apply_228
    过滤: test_reload_revert_to_baseline_reapplies
    过滤: test_reload_revert_to_baseline_reapplies_228
    过滤: test_reload_broken_config_keeps_old_config
    过滤: test_reload_rejects_invalid_definition
    过滤: test_reload_reports_restart_scope_keys
    过滤: test_reload_unreadable_skill_rejects_class
    过滤: test_reload_unreadable_skill_rejects_class_228
    过滤: test_reload_untrusted_hint_does_not_reject
  层级: 集成
  假设 无变更、一次干净应用后、回退到改动前、配置破损、无效定义、需重启的键、不可读的技能、
    未受信提示
  当 处理
  那么 无变更报零；基线随应用推进（再跑一次 `/reload` 报零、权限模型不重换、config_change 钩子
    不重发）；回退到改动前按**最后应用**状态 diff 并重新应用；破损配置保留旧配置；无效定义拒绝
    整类；需重启的键被如实报告；不可读技能走同一分类错误通道；未受信提示不当作类拒绝

场景: watcher 自动面
  测试:
    过滤: test_watcher_auto_applies_skill_change
    过滤: test_watcher_auto_applies_agent_change
    过滤: test_watcher_never_auto_applies_privilege_keys
    过滤: test_watcher_relevant_path
    过滤: test_watcher_config_hint_fires_once_per_edit
    过滤: test_watcher_signals_config_change_for_hint
    过滤: test_additional_root_agents_edit_triggers_auto_reload
    过滤: test_reload_watcher_death_signals_closed_channel
  层级: 集成
  假设 一次自动面变更
  当 处理
  那么 技能与 agent 变更自动应用；**权限键永不自动应用**（要重启）；路径相关性判定正确；
    配置提示每次编辑只发一次；信号映射到 config_change 提示；额外根目录下的 agent 编辑也触发自动
    重载；检测线程死亡用关闭通道作为退役信号

场景: 钩子与预热
  测试:
    过滤: test_config_change_hook_fires_on_reload
    过滤: test_config_change_hook_fires_only_on_applied_swap
    过滤: test_config_change_hook_failure_non_blocking
    过滤: test_config_change_hook_without_producer_warns
    过滤: test_reload_triggers_anthropic_warmup
    过滤: test_reload_warmup_failure_surfaces_warning
  层级: 集成
  假设 一次应用成功的 `/reload`、一次钩子失败、一次预热失败
  当 处理
  那么 config_change 钩子只在真的换入后触发；钩子失败不阻塞；无生产者的事件配置时给警告；
    重载后用重建的提示触发 anthropic 预热；预热失败上浮警告（不静默吞）

场景: `/cd` 与重载的交互
  测试:
    过滤: test_reload_after_cd_scans_new_tree
    过滤: test_cd_reroots_extension_watcher
    过滤: test_cd_after_reload_keeps_listing
    过滤: test_reload_scans_additional_roots
    过滤: test_reload_recomposes_additional_instruction_layer
  层级: 集成
  假设 一次 `/cd` 与额外根目录
  当 重载
  那么 重载扫描新树、扩展 watcher 重锚、`/cd` 后的列表保持；额外根被扫描且追加指令层被重组

<!-- 来源: shadow-022 rpc -->

### Rule: cli-rpc — 进程外 JSON-RPC

场景: 基本信封与错误码
  测试:
    过滤: test_rpc_ping
    过滤: test_invalid_rpc_payload
    过滤: test_rpc_unknown_method
    过滤: test_rpc_notification_no_response
    过滤: test_rpc_batch_processed_per_element
    过滤: test_rpc_transport_implements_full_vocabulary
    过滤: test_protocol_doc_marks_question_methods_rpc_only
  层级: 集成
  假设 各类信封
  当 分派
  那么 ping 应答；非法载荷 -32700；未知方法 -32000；通知不应答；批按元素处理；传输面实现完整
    词表；协议文档把 question 方法标为 RPC-only

场景: 会话与身份
  测试:
    过滤: test_rpc_wires_task_identity
    过滤: test_rpc_resume_flag_not_silently_dropped
    过滤: test_rpc_over_stdio
    过滤: test_rpc_pipeline_order_preserved
    过滤: test_rpc_mcp_servers_increment
    过滤: test_rpc_compact_stores_no_session
  层级: 集成
  假设 一次 rpc 会话
  当 运行
  那么 任务身份接线；`--resume` 不被静默丢弃；stdio 可驱动；流水线顺序保持；MCP 服务器计数递增；
    rpc 的 compact 不落会话

场景: 取消与 park
  测试:
    过滤: test_rpc_post_cancel_semantics_match_protocol
    过滤: test_rpc_cancel_during_parked_turn
    过滤: test_rpc_cancel_during_parked_turn_189
    过滤: test_rpc_park_only_after_inject_validation
    过滤: test_rpc_run_paths_consume_parked_or_clear_on_reset
    过滤: test_rpc_cancel_then_reset_recovers
  层级: 集成
  假设 卡住、取消、注入校验、重置
  当 处理
  那么 取消后语义与协议一致；park 中的回合可被取消；park 只在注入校验通过后发生；run 路径消费
    parked 或在重置时清空；取消后重置能恢复

场景: 提问方法
  测试:
    过滤: test_rpc_question_notification_and_answer
    过滤: test_rpc_answer_declined
    过滤: test_rpc_concurrent_answer_during_run
    过滤: test_rpc_answer_unknown_call_id_errors
    过滤: test_rpc_answer_invalid_params_rejected
  层级: 集成
  假设 一次提问通知与各类作答
  当 处理
  那么 通知与作答往返；拒绝作答被接受；运行中并发作答可处理；未知 call_id 报错；非法参数被拒

场景: debug 与重唤醒
  测试:
    过滤: test_rpc_debug_notification_forwarded
    过滤: test_rpc_debug_rows_survive_a_failed_turn
    过滤: test_rpc_run_response_harvests_rewake_completion
  层级: 集成
  假设 一次 debug 通知、一次会失败的运行、一次带重唤醒完成的运行
  当 分派
  那么 debug 通知被转发到订阅面；失败回合的 debug 行同样转发（排空在**每个**结果分支之后，
    否则最需要的诊断恰好在失败时丢掉）；运行响应把重唤醒完成一并收割

<!-- 来源: shadow-029 serve 接线 -->

### Rule: cli-serve — serve 装配

场景: 身份与装配面
  测试:
    过滤: test_serve_wires_task_identity
    过滤: test_serve_assembly_arms_approval_gate_only_in_ask_mode
    过滤: test_serve_assembly_wires_steer_source_into_loop
    过滤: test_serve_assembly_shares_one_debug_sink
    过滤: test_serve_token_vault_reference_resolved_at_assembly
  层级: 集成
  假设 一次 serve 装配
  当 组装
  那么 任务身份接线；审批门只在 ask 模式武装（其他模式不装）；steer 源接进 loop；serve token 的
    vault 引用在装配时解析；/ws/debug 广告的 fan-out 必须是**真的**被装上的那一个——
    provider / tool context / loop / store 全部共享同一个 sink，否则该通道只有 sandbox 与采样器行

场景: 停机与前排收割
  测试:
    过滤: test_serve_graceful_shutdown_drains_memory
    过滤: test_serve_turn_tail_harvests_rewakes_completion
  层级: 集成
  假设 一次优雅停机、一次回合尾部
  当 处理
  那么 停机等 in-flight 的轮末 dream 收完；回合尾部收割重唤醒完成（serve 面原先完全没有排空）

场景: serve.log 卫生边界（spawn 轮转 + 子进程就地截断）
  测试:
    过滤: test_serve_log_rotates_when_spawn_meets_oversized_log
    过滤: test_serve_log_cap_truncates_in_place
  层级: 单元
  假设 一个达到 8 MiB 卫生帽的 serve.log、一个未达帽的 serve.log（events.jsonl 同一
    帽值——全树日志一个口径）
  当 spawn 前、子进程周期检查各自触发
  那么 spawn 时达帽轮转为 serve.log.1（保留上一轮尾巴、活文件让位、remove-先于-rename 的
    正确次序）、未达帽原样不动；detached 子进程的 cap watch 对达帽日志就地截断（同一
    inode，继承的 stdout/stderr 句柄全部保持有效，无需任何重定向手术）、未达帽不动；
    轮转失败只警告、不失败一次启动

场景: 真二进制的首页可用
  测试:
    过滤: test_real_serve_binary_serves_a_usable_webui
  层级: 集成
  假设 `shadow` 二进制以 `serve` 启动并绑定临时端口
  当 打开其首页
  那么 首页带空态且控制台干净——这一条覆盖 CLI 装配（进程内路由测不到装配断线）

场景: 切换会话注入真实 resume 语义
  测试:
    过滤: test_activate_seed_resumes_the_target_conversation
  层级: 集成
  假设 一个「有提示与目录记录」的会话、一个全新的空 agent，以及一次装配注入的激活闭包
  当 激活闭包按目标会话 id 运行
  那么 目标会话的提示成为对话历史的一部分；额外工作目录按目标会话的记录**替换**（contract 232）；
    额外指令层在该会话的信任口径下被重新合成（闭包恢复的是集合，合成是闭包自己的职责）。
    这条断言跑的是**真实闭包**而不是夹具——夹具只能证明交接成功，而 resume 本身才是会错的那一半

<!-- 来源: shadow-030 vault 命令行 -->

### Rule: cli-vault — vault 子命令

场景: 读面与作用域
  测试:
    过滤: test_vault_cli_get_prints_metadata_only
    过滤: test_vault_cli_global_scope_selection
    过滤: test_cli_contract_includes_vault_command
    过滤: test_vault_read_faces_absent_store_fail_without_creating
  层级: 集成
  假设 一次 get、一次全局作用域选择、一个不存在的库
  当 执行
  那么 get 只打印元信息（不打印值）；作用域选择正确；`vault` 在冻结 CLI 表里；读面在库不存在时
    失败且不创建库（读操作不该有副作用）

场景: run 注入与形状门
  测试:
    过滤: test_vault_run_injects_env_without_echo
    过滤: test_vault_run_unknown_name_fails
    过滤: test_vault_run_env_spec_shape_gates
  层级: 集成
  假设 一次 `vault run`
  当 执行
  那么 注入环境变量且不回显值；未知名字失败；env 规格形状被门控

场景: run 不把库口令交给子进程
  测试:
    过滤: test_vault_run_strips_passphrase_from_child_env
    过滤: test_vault_run_refuses_session_secret_env_specs
  层级: 集成
  假设 父进程设置 `SHADOW_VAULT_PASSPHRASE` 并用它解锁库；子进程命令回读该变量；
    以及一次 `--env SHADOW_VAULT_PASSPHRASE=<条目>` 的注入尝试
  当 执行 `vault run`
  那么 子进程看到口令未设置（剥离走 `shadow-protocol` 的单源名单，条目值照常注入）；
    `--env` 指向会话秘密名时在派生之前被拒并点名该变量——剥离后再注入等于开后门

场景: 口令轮换与非交互
  测试:
    过滤: test_vault_passwd_rotates_with_distinct_new_passphrase
    过滤: test_vault_cli_noninteractive_automation_roundtrip
    过滤: test_vault_cli_noninteractive_passwd_rotation
  层级: 集成
  假设 一次口令轮换、一次非交互自动化
  当 执行
  那么 轮换要求新旧口令不同；非交互面（口令走环境变量、值走管道）可往返并支持轮换

场景: 解锁失败与占用
  测试:
    过滤: test_vault_unlock_failure_retryable
    过滤: test_vault_unlock_partial_names_still_locked_store
    过滤: test_vault_startup_prompt_skippable
    过滤: test_vault_tui_lock_clears_session_key
  层级: 集成
  假设 一次解锁失败、一次部分名不解锁、一次跳过启动提示、一次锁定
  当 处理
  那么 失败可重试；部分名不解锁的库仍保持锁定；启动提示可跳过；锁定会清掉会话密钥

场景: gitignore 守卫
  测试:
    过滤: test_vault_set_project_gitignore_guard
    过滤: test_vault_startup_unignored_project_vault_warns
  层级: 集成
  假设 一次项目库 set、一次启动时库未被 ignore
  当 处理
  那么 set 自动增补覆盖行；启动检测到未 ignore 时告警（不静默让加密库进版本控制）

<!-- 来源: shadow-134/192 会话管理 -->

### Rule: cli-session-mgmt — 会话选择与管理

场景: 恢复选择器
  测试:
    过滤: test_resume_picker_lists_sessions_mtime_desc
    过滤: test_resume_picker_enter_resumes_same_id
    过滤: test_resume_picker_empty_store
    过滤: test_resume_flag_without_value_opens_picker
    过滤: test_resume_arg_uuid_resumes_directly
    过滤: test_resume_unknown_id_error_notice
    过滤: test_resume_unreadable_exact_reference_refuses_with_store_message
    过滤: test_resume_ambiguous_title_prefills_picker
    过滤: test_resume_during_turn_is_refused
    过滤: test_resume_interrupted_turn_notice
    过滤: test_picker_renders_degraded_row_and_refuses_enter
    过滤: test_picker_preview_renders_tail
    过滤: test_picker_fork_keys_new_session_id
  层级: 集成
  假设 各类恢复入口
  当 使用
  那么 选择器按 mtime 降序列出、Enter 恢复同一 id、空库可开；`--resume` 无值时开选择器、
    给 uuid 直接恢复；未知 id 与不可读的精确引用各给具名错误；歧义标题预填选择器；回合进行中拒绝
    恢复；中断回合给 notice；降级行渲染并拒绝 Enter；预览渲染尾部；picker 的 fork 键产生新 id

场景: 会话切换
  测试:
    过滤: test_resume_switch_replaces_set_and_rebuilds_prompt
    过滤: test_resume_switch_repoints_profile_marker
    过滤: test_resume_switch_replays_usage_into_counters
    过滤: test_resume_swap_keeps_command_face_on_boot_profile
    过滤: test_loop_teardown_retires_additional_watchers_structural
    过滤: test_resume_rearms_extension_watcher
  层级: 集成
  假设 一次会话切换
  当 切换
  那么 额外目录集合被**替换**而不是并集、提示重建、profile 标记重指、用量重放进计数器；
    命令面保持启动档；loop 拆卸时额外 watcher 一并退役；扩展 watcher 重新武装

场景: 标题与清洗
  测试:
    过滤: test_rename_writes_user_title_event
    过滤: test_auto_title_after_first_turn
    过滤: test_auto_title_failure_falls_back
    过滤: test_exit_prints_resume_hint
    过滤: test_unclean_notice_reconciled_after_sweep
    过滤: test_continue_flag_resumes_most_recent
    过滤: test_continue_target_uses_facts_path
    过滤: test_continue_target_skips_corrupt_row
  层级: 集成
  假设 一次改名、首回合后自动标题、自动标题失败、退出、一次清扫后、
    `--continue`
  当 处理
  那么 改名写用户标题事件；首回合后自动生成标题；生成失败有回落；退出打印恢复提示；
    清扫后的不洁通知被对账；`--continue` 恢复最近会话且走事实路径、跳过损坏行

场景: gc 与清扫
  测试:
    过滤: test_gc_command_reports_cleanup
    过滤: test_gc_dry_run_reports_without_deleting
    过滤: test_gc_noop_when_nothing_to_clean
    过滤: test_startup_sweep_wired_at_assembly
    过滤: test_gc_mark_shrinks_after_session_sweep
    过滤: test_gc_dry_run_counts_match_wet
  层级: 集成
  假设 一次 gc、一次干跑、一次无可清理
  当 执行
  那么 gc 报告清理结果；干跑只报告不删且计数与湿跑一致；无可清理时无操作；启动清扫在装配里接线；
    会话清扫后 mark 集合缩小

场景: 审计导出
  测试:
    过滤: test_audit_export_command_writes_file
    过滤: test_audit_export_file_output_shape
    过滤: test_audit_export_missing_session_classified
    过滤: test_audit_export_refuses_overwrite
    过滤: test_audit_export_csv_format_writes_summary
    过滤: test_audit_export_csv_default_path_extension
    过滤: test_audit_export_unknown_format_rejected
  层级: 集成
  假设 各类导出
  当 执行
  那么 写出文件且形状正确；缺会话是分类错误；拒绝覆盖；CSV 格式写摘要且默认扩展名正确；
    未知格式被拒

场景: doctor 与 stats
  测试:
    过滤: test_doctor_reads_project_layer
    过滤: test_doctor_detects_env_credential
    过滤: test_doctor_detects_auth_file_credential
    过滤: test_doctor_reports_proxy_source
    过滤: test_doctor_reports_upstream_api
    过滤: test_doctor_output_carries_no_internal_bookkeeping
    过滤: test_doctor_lists_incidents
    过滤: test_stats_renders_summary
    过滤: test_stats_empty_state
    过滤: test_stats_reads_the_configured_debug_dir
  层级: 集成
  假设 一次 doctor 与一次 stats；一次配置了 `[debug] dir = "var/dbg"` 的 stats
  当 执行
  那么 doctor 读项目层、能识别环境与 auth 文件凭据来源、报告代理来源与上游 API、列出
    incidents；stats 渲染摘要，空态可渲染；且 stats/doctor/symbols 按写入侧同一规则解析产物根
    （`shadow.toml` 所在项目根 + `[debug] dir`），配置过的 dir 不需要 `--dir` 也能读到

场景: 日志面
  测试:
    过滤: test_log_file_created_with_trace_level
    过滤: test_log_level_default_drops_debug_lines
    过滤: test_tracing_never_targets_the_terminal
  层级: 集成
  假设 一次 `[debug] level = "trace"` 的运行；一次默认档位的运行；一次生产 subscriber 体扫描
  当 记录
  那么 日志文件落在项目 `.shadow/debug/logs/`、默认档位（silent 对应 warn）丢掉 debug 行；
    终端从来不是 tracing 汇（交互面会打花 TUI，headless 面只印指针行）——subscriber 里没有
    stderr writer，也不读已退役的 `SHADOW_LOG`

<!-- 来源: shadow-009 输入行编辑与历史 -->

### Rule: cli-editing — 输入行编辑

场景: 光标与插入删除
  测试:
    过滤: test_cursor_moves_within_buffer
    过滤: test_insert_and_delete_at_cursor
    过滤: test_backspace_at_end_matches_legacy
    过滤: test_replace_text_anchors_caret_at_new_tail
    过滤: test_cursor_stays_on_char_boundary
    过滤: test_line_edit_ctrl_a_ctrl_e_move_caret
    过滤: test_line_edit_ctrl_u_kills_to_line_start
    过滤: test_line_edit_ctrl_u_noop_at_line_start
  层级: 单元
  假设 各类编辑操作
  当 编辑
  那么 光标在缓冲内移动、按光标插入与删除、行尾退格与旧行为一致、替换后光标锚在新尾；
    光标**始终**落在字符边界上（落在多字节字符中间会立刻 panic 或被截断）；Ctrl-A/E 跳行首尾、
    Ctrl-U 删到行首、已在行首时无操作

场景: 多行与换行
  测试:
    过滤: test_newline_eats_backslash_only_when_asked
    过滤: test_line_edit_caret_up_down_between_lines
    过滤: test_caret_up_clamps_to_char_boundary
    过滤: test_caret_up_down_multibyte_lines
    过滤: test_caret_moves_between_visual_rows_of_a_soft_wrap
  层级: 单元
  假设 多行输入、反斜杠续行、多字节行
  当 编辑
  那么 只有被要求时才吃掉反斜杠插入换行；上下移动在**视觉行**间工作（显示列保持、多字节
    钳到字符边界——软换行段不再整段读作一行）

场景: 软换行段的上下键不再误触历史
  测试:
    过滤: test_key_router_soft_wrap_up_moves_caret_not_history
  层级: 单元
  假设 一条超过换行宽度的单硬行段落（80 格行宽下 200 格 = 3 个视觉行）
  当 段中按 ↑/↓
  那么 段中上下移动光标（CaretUp/CaretDown），不落入历史召回（旧行为把整段读作一行，
    按历史会**整缓冲替换**正在编辑的输入）；首/末视觉行保持历史回落（contract 195）

场景: 历史导航
  测试:
    过滤: test_up_recalls_most_recent_prompt
    过滤: test_first_up_preserves_nonempty_draft
    过滤: test_down_returns_to_preserved_draft
    过滤: test_down_past_newest_restores_empty_input
    过滤: test_history_nav_sync_input_resets_on_clear
    过滤: test_history_missing_file_noop
    过滤: test_history_navigation_edit_keeps_index
    过滤: test_walk_dispatch_and_hand_clear_reset
    过滤: test_recalled_prompt_edits_and_resubmits
  层级: 单元
  假设 一次历史导航
  当 上下翻
  那么 上翻召回最近提示、首次上翻保留草稿、下翻回到草稿、越过最新回到空输入；导航同步输入
    并在 clear 时重置；历史文件缺失是无操作；导航中编辑保持索引；walk 派发与手工 clear 重置；
    召回后可编辑并重新提交

场景: 历史记录内容
  测试:
    过滤: test_submit_appends_history_entry
    过滤: test_slash_line_recorded_verbatim
    过滤: test_bang_line_recorded_verbatim
  层级: 单元
  假设 一次提交、一条斜杠行、一条 `!` 行
  当 记录
  那么 提交追加历史；斜杠与 `!` 行**逐字**记录（过滤掉它们会让操作者无法重跑刚用过的命令）

<!-- 来源: shadow-009 `/cd` 与 `/add-dir` -->

### Rule: cli-cd-add-dir — 工作目录变更

场景: `/cd` 的解析与拒绝
  测试:
    过滤: test_cd_route_resolves_relative_and_canonical
    过滤: test_cd_route_expands_home_prefix
    过滤: test_cd_route_rejects_file_target
    过滤: test_cd_route_rejects_missing_target
    过滤: test_cd_bare_tilde_requires_directory
    过滤: test_cd_tilde_backslash_expansion_helper
    过滤: test_cd_access_error_classification
    过滤: test_windows_verbatim_prefix_stripped
    过滤: test_cd_route_bare_shows_current_directory
  层级: 单元
  假设 各类 `/cd` 目标
  当 解析
  那么 相对路径被规范化、`~` 展开、文件目标与不存在目标被拒、裸 `~` 必须指向目录、反斜杠转义
    助手正确、访问错误分类、windows verbatim 前缀被剥掉、裸 `/cd` 显示当前目录

场景: `/cd` 的应用面
  测试:
    过滤: test_footer_root_label_follows_cd
    过滤: test_cd_same_target_noop
    过滤: test_cd_rearms_dead_watcher
    过滤: test_cd_reroot_rebaselines_discovery_only
    过滤: test_cd_midturn_refused_with_notice
    过滤: test_cd_allowed_under_minimal_profile
  层级: 集成
  假设 一次 `/cd`
  当 应用
  那么 页脚根标签跟随；同一目标是无操作；死亡的 watcher 被重新武装；重锚只重基发现面
    （不重写主链）；回合中被拒并给 notice；Minimal 档也允许（`/cd` 不是可选能力）

场景: 页脚分支标签跟随仓库 HEAD
  测试:
    过滤: test_footer_branch_label_follows_head_switch
    过滤: test_branch_label_unchanged_head_reports_no_move
    过滤: test_branch_label_recovers_from_a_failed_read
    过滤: test_branch_label_cost_guard_skips_unchanged_head
    过滤: test_cd_route_refreshes_footer_branch
    过滤: test_head_stamp_uses_the_head_content
    过滤: test_head_stamp_walks_up_from_a_subdirectory
    过滤: test_head_stamp_resolves_a_gitdir_file
    过滤: test_head_stamp_refuses_the_reftable_backend
    过滤: test_head_stamp_marks_an_absent_repository
    过滤: test_unresolvable_gitdir_file_is_not_absent
    过滤: test_bare_repository_cwd_is_recognised
    过滤: test_detached_head_labels_the_short_sha
  层级: 单元
  假设 进程启动后仓库在会话之外切换了分支（另一终端或 `!` 命令），会话未 `/cd`
  当 下一次 stats 刷新
  那么 页脚分支标签从启动时读到的名字更新为 HEAD 现在指向的分支；`/cd` 重锚到另一个仓库
    后同样取该仓库的分支（启动时的一次性读取不得再把标签钉死在旧分支上）；HEAD 未变时
    刷新不报告变化（空闲不重绘）且不派生 git，且子目录 cwd、worktree/submodule 的 `.git`
    文件、裸仓库、reftable 后端与无仓库目录各取正确的标签；分离 HEAD 显示提交短 sha 而不是
    字面量 `HEAD`——跳过派生的判据是 HEAD 的内容而非时间戳，读失败（unborn 分支、
    safe.directory 拒绝、缺 git）与「走查没找到仓库但 git 答得出」两类都不缓存，一旦可读即跟上

场景: 页脚分支标签的读数不阻塞输入循环
  测试:
    过滤: test_branch_poller_publishes_and_stops
    过滤: test_branch_poller_nudge_rereads_immediately
    过滤: test_branch_poller_skips_spawn_on_unchanged_head
    过滤: test_branch_share_reads_do_not_touch_the_filesystem
    过滤: test_footer_branch_reads_stay_off_the_loop_structural
  层级: 单元
  假设 会话 cwd 落在一个会长时间阻塞的文件系统上（硬挂载的 NFS/SMB，服务器已消失）
  当 页脚需要刷新分支标签（空闲节拍、回合内 tick、`/cd` 之后）
  那么 读取只发生在 poller 线程上：TUI 任务克隆已发布的快照，不触达文件系统、不派生进程，
    因此按键、流式重绘与关机 watch 都不被拖住；`/cd` 经 nudge 让新仓库的分支在一次线程
    唤醒内落地而不是等下一个节拍；HEAD 未变时 poller 不派生 git，停止信号让线程在下一次
    唤醒内退出

场景: `/add-dir` 的解析与拒绝
  测试:
    过滤: test_add_dir_route_resolves_relative_and_canonical
    过滤: test_add_dir_route_expands_home_prefix
    过滤: test_add_dir_route_rejects_missing_target
    过滤: test_add_dir_route_rejects_file_target
    过滤: test_add_dir_route_rejects_inside_current_cwd
    过滤: test_add_dir_route_rejects_duplicate
    过滤: test_add_dir_rejects_non_utf8_target
    过滤: test_add_dir_bare_shows_listing_without_change
    过滤: test_add_dir_route_adds_directory_and_lists
  层级: 单元
  假设 各类 `/add-dir` 目标
  当 解析
  那么 相对路径规范化、`~` 展开；不存在、是文件、已在 cwd 内、重复、非 UTF-8 目标各被拒并具名；
    裸 `/add-dir` 只列不改

场景: `/add-dir` 的应用面
  测试:
    过滤: test_add_dir_appends_instruction_layer_on_rebuild
    过滤: test_add_dir_extends_tools_reach_in_sandbox
    过滤: test_add_dir_discovers_additional_root_skills
    过滤: test_add_dir_watches_additional_root
    过滤: test_additional_layer_no_ancestor_recollect
    过滤: test_additional_layer_no_ancestor_recollect_232
    过滤: test_add_dir_midturn_refused_with_notice
    过滤: test_add_dir_allowed_under_minimal_profile
  层级: 集成
  假设 一次 `/add-dir`
  当 应用
  那么 重建时追加指令层、沙箱内的工具可达集扩展、额外根下的技能被发现、额外根被监视；追加层
    **不重收**祖先链已有文档（否则同一文档注入两次或越界注入）；回合中被拒；Minimal 档允许

场景: `/add-dir` 的启动旗标与持久化
  测试:
    过滤: test_add_dir_flag_seeds_startup_dirs
    过滤: test_add_dir_flag_bad_dir_warns_not_blocks
    过滤: test_add_dir_flag_loads_additional_instructions
    过滤: test_workspace_dirs_event_persists_and_resume_restores
    过滤: test_fork_inherits_workspace_dirs
    过滤: test_resume_pre_v28_session_restores_empty_dirs
    过滤: test_resume_replaces_set_never_unions_across_switch
    过滤: test_persist_refuses_pre_v28_header_with_reason
    过滤: test_persist_idempotent_on_unchanged_set
    过滤: test_restore_warns_on_unresolvable_root
    过滤: test_flag_wired_at_assembly_faces
    过滤: test_docs_record_add_dir_semantics
  层级: 集成
  假设 启动旗标、持久化、恢复、fork
  当 处理
  那么 旗标种下启动目录、坏目录只警告不阻塞、额外指令被加载；集合事件持久化且恢复时还原；
    fork 继承；v28 之前的会话恢复为空集合；切换**替换**而不是并集；向 v28 之前头部持久化被拒
    并说明原因；未变化的集合持久化幂等（不重复写事件）；恢复时无法解析的根给警告；旗标在装配面
    接线；文档记录了语义

<!-- 来源: shadow-142 补全 -->

### Rule: cli-completion — 补全菜单

场景: `@` 文件提及（critical）
  标签: critical
  测试:
    过滤: test_at_token_triggers_file_completion
    过滤: test_file_candidate_scoring_order
    过滤: test_tab_applies_file_candidate_with_trailing_space
    过滤: test_directory_candidate_appends_slash
    过滤: test_space_path_escaped_on_apply
    过滤: test_second_mention_after_directory_opens_its_own_menu
    过滤: test_mid_sentence_mention_completes_and_keeps_its_tail
    过滤: test_mention_closes_once_caret_leaves_the_token
    过滤: test_apply_refuses_a_menu_whose_mention_the_caret_left
    过滤: test_apply_refuses_when_the_caret_sits_in_no_mention
    过滤: test_root_listing_reaches_every_top_level_directory
    过滤: test_directory_drill_down_still_reaches_deep_paths
    过滤: test_root_listing_is_deterministic_above_the_cap
    过滤: test_unreadable_drill_root_is_reported_not_silent
    过滤: test_drill_prefix_cannot_escape_the_project_root
    过滤: test_no_match_yields_empty_menu
    过滤: test_hidden_and_build_dirs_excluded
    过滤: test_at_scoped_query_scans_base_directory
  层级: 单元
  假设 各类 `@` 提及
  当 补全
  那么 提及由光标定位触发、候选按评分排序、Tab 应用并补尾随空格、目录补斜杠、含空格路径以反斜杠
    转义空格（REQ-SHADOW-054-APPLY：2026-11-08 修订，原为「加引号」——引号会让同一行出现两种
    路径书写法，而提交点只认转义）；第二个提及开自己的菜单；句中提及补全后保留尾部；光标离开
    token 即关闭；菜单的提及与光标不符时**拒绝应用**（否则会往错误位置插入）；根列举覆盖全部
    顶层目录、可逐层下钻；超帽时确定；不可读的下钻根被报告而非静默；下钻前缀不能逃出项目根；
    无匹配给空菜单；隐藏与构建目录排除；`@` 作用域查询扫基目录；应用后的文本保留 `@`，因此提交点
    仍能把它识别为提及（REQ-SHADOW-054-APPLY）

场景: 斜杠补全与技能
  测试:
    过滤: test_slash_opens_menu_listing_commands_and_skills
    过滤: test_fuzzy_subsequence_matches_command_names
    过滤: test_command_description_rides_the_menu_entry
    过滤: test_skill_apply_inserts_label_only
    过滤: test_skill_submission_expands_xml_block
    过滤: test_skill_expansion_resolve_rules
    过滤: test_escape_closes_menu_without_text_change
    过滤: test_nav_key_presses_only
    过滤: test_completion_sources_exclude_mcp_servers
    过滤: test_completion_sources_include_host_slash_commands
    过滤: test_hidden_slash_aliases_route_but_stay_invisible
    过滤: test_skill_line_override_priority_order
  层级: 单元
  假设 各类斜杠输入
  当 补全
  那么 菜单列出命令与技能；模糊子序列匹配；描述随条目走；技能只插入标签、提交时才展开成 XML 块
    且解析规则固定；Esc 关闭不改文本；导航只认按压；补全源不含 MCP 服务器（它们不是命令）；
    含宿主斜杠命令；隐藏别名可路由但不可见；技能行覆盖的优先级序正确

场景: 全局技能目录
  测试:
    过滤: test_global_skills_dir_none_without_any_base
    过滤: test_global_skills_dir_home_shape
    过滤: test_global_skills_dir_windows_shape
  层级: 单元
  假设 三种家目录状态
  当 求全局技能目录
  那么 无基址时为 None；unix 与 windows 各自形状正确

场景: 宿主路由命令可发现（resume/rename 登记 + help 合并清单）
  测试:
    过滤: test_completion_lists_resume_and_rename
    过滤: test_help_lists_host_routed_commands
  层级: 单元
  假设 宿主硬路由命令 /resume 与 /rename 已登记进宿主斜杠表（此前两表均无登记，
    硬输入可达但补全菜单永不提示）
  当 求补全宇宙与 /help 帮助行
  那么 补全菜单列出 resume/rename（带描述，与既有宿主命令同一装配源）；/help 合并清单
    列出全部可执行命令（dispatcher 内建 + 宿主可见项，Minimal 档同口径过滤），隐藏别名
    （quit/reset/new）仍不出现

<!-- 来源: shadow-047 / 041 状态面 -->

### Rule: cli-status-panels — 状态面板

场景: 调试面板分段
  测试:
    过滤: test_render_stats_summary
    过滤: test_render_stats_empty_state
    过滤: test_hook_status_section_reports_the_trail
    过滤: test_skill_status_section_shows_active_and_available
    过滤: test_skill_status_section_is_bounded
    过滤: test_hook_status_section_bounds_the_panel_so_cache_stays_visible
    过滤: test_status_panel_carries_the_hook_execution_section
    过滤: test_status_panel_carries_the_skill_activation_section
  层级: 单元
  假设 一次 `/debug` 面板渲染（`/status` 是别名）
  当 渲染
  那么 摘要有内容、空态也可渲染；钩子段报告执行轨迹、技能段显示已激活与可用；两段都有界
    （否则面板会挤掉缓存命中率那一行）；面板读的是 `/debug` 路由

场景: 诊断与性能面
  测试:
    过滤: test_profiling_feature_default_off
    过滤: test_sigusr2_triggers_incident_unix
  层级: 集成
  假设 默认构建与一次 SIGUSR2
  当 处理
  那么 profiling 特性默认关闭；SIGUSR2 触发一次手工事故采集（unix 平台门控）

<!-- 来源: shadow-233 资源门（profile 测试组） -->

### Rule: cli-profile-gates — 资源门与压测

场景: 门的判定（critical）
  标签: critical
  测试:
    过滤: test_gate_cpu_fails_over_four_percent
    过滤: test_gate_rss_fails_over_budget
    过滤: test_gate_rss_passes_within_budget
    过滤: test_gate_steady_write_fails_over_budget
    过滤: test_summary_reports_growth_slope
    过滤: test_summary_reports_peaks_without_gating
    过滤: test_summary_steady_window_uses_idle_tail
  层级: 集成
  假设 各类采样序列
  当 判定
  那么 CPU 超 4% 判失败、RSS 超预算判失败、预算内通过、稳态写超预算判失败；摘要报告增长斜率
    与峰值（峰值只报告不判定）；稳态窗只用空闲尾部（把启动峰值算进去会永远过不了）

场景: 采样器与 mock
  测试:
    过滤: test_cpu_percent_from_tick_delta
    过滤: test_platform_gate_linux_or_unsupported
    过滤: test_sampler_parses_proc_sample_fields
    过滤: test_sampler_tolerates_malformed_proc
    过滤: test_samples_jsonl_roundtrip
    过滤: test_mock_binds_ephemeral_loopback
    过滤: test_mock_rejects_malformed_request
    过滤: test_mock_rotates_tool_call_script
    过滤: test_mock_serves_text_turn
  层级: 集成
  假设 一次采样与一次 mock 服务
  当 处理
  那么 CPU 百分比由 tick 差算出；平台门（linux 或 unsupported）；`/proc` 字段解析且容忍畸形
    输入；采样 JSONL 往返；mock 绑临时 loopback 端口、拒绝畸形请求、轮转工具调用剧本、能服务
    一次文本回合

场景: 三种驱动面
  测试:
    过滤: test_child_face_reaps_process_on_exit
    过滤: test_child_face_smoke_spawns_and_samples
    过滤: test_inprocess_face_smoke_drives_turns
    过滤: test_interactive_face_smoke_spawns_and_samples
    过滤: test_phase_tags_follow_turn_boundaries
  层级: 集成
  假设 子进程面、进程内面、交互面
  当 压测
  那么 子进程面能派生并采样且退出时回收；进程内面能驱动回合；交互面能派生并采样；相位标签跟随
    回合边界

场景: 压测预算与结构
  测试:
    过滤: test_prd_memory_metric_line_60mb
    过滤: test_soak_budget_timeout_marks_partial
    过滤: test_soak_env_overrides_scale_workload
    过滤: test_soak_fails_when_gate_fails
    过滤: test_structural_global_allocator_pinned
    过滤: test_structural_soak_entry_ignored
  层级: 集成
  假设 一次压测
  当 执行
  那么 PRD 的内存指标线是 60MB（statement 与 acceptance 均携该值，旧 50MB / 80MB 残行已清除）；预算超时标记为部分结果；环境变量可缩放负载；门失败时压测失败；
    全局分配器被钉定（测量要能解释自己）；soak 入口在常规测试里被忽略（它是手动门）

<!-- 来源: shadow-009 模式与扩展面 -->

### Rule: cli-mode-surface — 模式与扩展面守卫

场景: 无头面扩展完整
  测试:
    过滤: test_full_headless_wiring_keeps_every_extension_face
    过滤: test_minimal_headless_wiring_closes_every_extension_face
  层级: 集成
  假设 Full 与 Minimal 的无头装配
  当 检查
  那么 Full 保留每一个扩展面；Minimal 关闭每一个（两个方向都钉，只钉一侧会漏掉「该关没关」）

<!-- 来源: shadow-158/159/171/172/023 提示装配 -->

### Rule: cli-prompt-assembly — 系统提示装配

场景: 基线单源与三入口一致（critical）
  标签: critical
  测试:
    过滤: test_run_entry_seeds_default_prompt
    过滤: test_interactive_entry_seeds_default_prompt
    过滤: test_rpc_entry_seeds_default_prompt
    过滤: test_compose_assembly_before_prompt_seeding
    过滤: test_first_request_system_field_starts_with_baseline
    过滤: test_no_bare_set_system_prompt_assembly_structural
    过滤: test_baseline_asset_matches_compiled_copy_structural
  层级: 守卫
  假设 三个入口的装配
  当 组装
  那么 三个入口都种下默认提示（漏一个就是那个入口没有系统提示）；装配在种提示之前；首次请求的
    system 字段以基线开头；不存在「裸 set 系统提示」的旁路；基线资产与编译进去的副本一致

场景: 指令文件三层与顺序
  测试:
    过滤: test_project_agents_md_loaded_into_system_prompt
    过滤: test_three_tiers_all_present_in_order
    过滤: test_workspace_subdir_agents_md_loaded
    过滤: test_same_tier_docs_ordered_root_to_cwd
    过滤: test_no_global_dir_assembly_keeps_chain
    过滤: test_config_instructions_appended_after_baseline
    过滤: test_compose_prompt_empty_main_chain_takes_layer_verbatim
    过滤: test_single_discovery_assembly_structural
    过滤: test_git_root_probe_single_source_structural
  层级: 集成
  假设 全局 / 项目根 / cwd 三处指令文件
  当 装配
  那么 三层按 Global → Project → Workspace 全部在场；子目录的模块级文件也加载；同层按根→cwd 排序；
    无全局目录时链仍完整；配置里的 instructions 追加在基线之后；主链为空时逐字采用层文本；
    发现点只有一处（结构守卫）；git root 探测单源

场景: 未受信零读取
  测试:
    过滤: test_untrusted_project_zero_instruction_read
    过滤: test_untrusted_project_instructions_stripped
    过滤: test_untrusted_config_instructions_stripped_in_compose
    过滤: test_lazy_channel_armed_only_inside_trust_gate
    过滤: test_project_trusted_from_env_parses
  层级: 集成
  假设 未受信项目
  当 装配
  那么 项目指令零读取零注入（配置里的 instructions 也在 compose 面被剥）；lazy 通道只在信任门内
    武装；`SHADOW_TRUST_PROJECT` 环境变量能解析成受信

场景: 导入与越界
  测试:
    过滤: test_import_expansion_and_escape_rejection_wired
  层级: 集成
  假设 一次合法相对导入与一次越出根的导入
  当 装配
  那么 前者展开内联、后者被拒且装配失败信息可辨

场景: 冻结与重采集
  测试:
    过滤: test_fingerprint_change_triggers_rebuild
    过滤: test_environment_frozen_across_prompt_rebuild
    过滤: test_search_tools_frozen_across_prompt_rebuild
    过滤: test_prefix_layers_snapshot_no_mid_session_reload
    过滤: test_assembly_freezes_project_context_for_children
  层级: 集成
  假设 一次指纹变化与一次提示重建
  当 重建
  那么 指纹变化触发重建；环境与搜索工具的快照在重建期间**不变**（重采集会改前缀）；层快照在
    会话中期不重载；装配冻结项目上下文供子代理消费

<!-- 来源: shadow-171 技能层 -->

### Rule: cli-skills-layer — 技能层

场景: 技能列表注入（critical）
  标签: critical
  测试:
    过滤: test_skills_listing_injected_into_system_prompt
    过滤: test_skills_listing_injected_into_system_prompt_171
    过滤: test_skills_layer_wired_three_entries
    过滤: test_skills_only_via_compose_layer_structural
    过滤: test_skills_snapshot_stable_within_session
    过滤: test_skills_rescan_roots_scan_global_tier_once
  层级: 集成
  假设 一次装配
  当 渲染提示
  那么 技能列表注入系统提示（三层三项）；技能只经 compose 层进入（结构守卫）；快照在会话内稳定；
    重扫时全局层只扫一次

场景: 未受信与损坏降级
  测试:
    过滤: test_untrusted_project_zero_skills_injected
    过滤: test_untrusted_project_no_skill_activation
    过滤: test_corrupt_skill_skipped_with_warning
    过滤: test_untrusted_skill_skip_is_reported_as_warning
    过滤: test_disable_model_invocation_excluded
    过滤: test_none_global_dir_still_loads_project_skills
  层级: 集成
  假设 未受信项目、损坏的技能、禁用模型调用的技能、无全局目录
  当 装配
  那么 未受信时零注入且零激活；损坏者被跳过并警告；未受信的跳过也上报为警告（不静默）；被禁用
    的技能不在列表里；无全局目录时项目技能仍加载

<!-- 来源: shadow-018/026/164 agent 与 lua 层 -->

### Rule: cli-agent-lua-layers — agent 定义与 lua 脚本层

场景: agent 定义
  测试:
    过滤: test_agent_listing_layer_renders_runtime_specs
    过滤: test_project_agent_definition_reaches_task_tool
    过滤: test_untrusted_project_agent_definitions_not_loaded
    过滤: test_invalid_agent_definition_skipped_with_warning_alias
    过滤: test_agent_loader_has_production_caller_structural
    过滤: test_agent_tool_name_warning_reported
  层级: 集成
  假设 一次 agent 装配
  当 组装
  那么 列表层渲染运行时 spec；项目定义能到达 `task` 工具；未受信不加载；无效定义跳过并警告；
    loader 有生产调用方（不是只被测试用）；定义里出现未注册工具名时给出警告

场景: lua 装载与配额
  测试:
    过滤: test_lua_tool_registered_via_flags_and_config
    过滤: test_lua_tool_absent_when_flag_off
    过滤: test_global_lua_script_registers_with_global_tier
    过滤: test_global_lua_loads_without_project_trust
    过滤: test_global_lua_gate_off_loads_nothing
    过滤: test_invalid_lua_script_rejected_at_load_alias
    过滤: test_lua_limits_from_settings_conversion
    过滤: test_lua_settings_default_matches_runtime_default
    过滤: test_lua_fs_roots_paths_anchor_and_reject
    过滤: test_wire_lua_applies_configured_memory_limit
    过滤: test_wire_lua_grants_project_root_fs_access
  层级: 集成
  假设 各类 lua 装配
  当 组装
  那么 旗标与配置都能注册工具、关闭时零注册；全局脚本以全局层注册且不需项目受信、门关时零装载；
    无效脚本在装载期被拒；限额从设置转换且默认值与运行时一致；fs 根锚定并拒绝越界；配置的内存
    上限到达 wire；项目根授予 fs 访问

场景: lua 与命令、钩子的桥接
  测试:
    过滤: test_lua_commands_register_after_markdown
    过滤: test_lua_hooks_bridged_into_registry
    过滤: test_lua_only_hook_arms_the_runner_without_config_hooks
    过滤: test_lua_hook_unknown_event_warns_loudly
    过滤: test_lua_command_name_shape_validated
    过滤: test_unconsumed_lua_command_warnings_aggregate_per_script
    过滤: test_command_fingerprint_payload_separator_unambiguous
    过滤: test_lua_hook_failure_policy_bridges_into_the_spec
    过滤: test_lua_hook_failure_policy_warns_on_a_face_without_veto
  层级: 集成
  假设 一次 lua 注册
  当 组装
  那么 lua 命令在 markdown 之后注册（顺序影响同名仲裁）；lua 钩子桥进注册表；只有 lua 钩子时也
    武装运行器（不需要 config 钩子）；未知事件名响亮警告；命令名形状被校验；未消费的命令警告按
    脚本聚合；命令指纹载荷分隔符无歧义（歧义会让两个不同脚本指纹相同）；脚本声明的失败策略原样
    进入 HookSpec（`block` 读作 FailedAbort），而在没有否决杠杆的面上声明 `block` 会响亮警告
    （该面无法把失败变成阻断，静默接受等于给操作者一个假的关闭感）

场景: 自定义命令层序
  测试:
    过滤: test_global_commands_dir_derivation
    过滤: test_custom_commands_builtin_conflict_protected
    过滤: test_project_commands_override_global_with_warning
    过滤: test_project_tool_overrides_global_same_name_with_warning
    过滤: test_project_override_warning_text
    过滤: test_wire_refuses_mcp_prompt_collision
  层级: 集成
  假设 全局与项目命令、内建冲突、MCP prompt 命名冲突
  当 装配
  那么 全局命令目录推导正确；内建名被保护；项目覆盖全局时给警告（不静默）；覆盖警告文本固定；
    wire 面拒绝与 MCP prompt 的命令名冲突

<!-- 来源: shadow-052/129 规则与凭据 -->

### Rule: cli-rules-credentials — 规则文件与凭据

场景: 规则文件
  测试:
    过滤: test_rules_file_deny_enforced
    过滤: test_rules_file_allow_overrides_heuristic
    过滤: test_untrusted_project_allow_rules_stripped
    过滤: test_malformed_rules_file_is_error
    过滤: test_rules_files_config_key_wired
    过滤: test_rules_files_default_unchanged
    过滤: test_permission_mode_never_blocks_would_ask
    过滤: test_permission_mode_allow_passes
    过滤: test_permission_mode_default_ask
  层级: 集成
  假设 各类规则与模式
  当 判定
  那么 deny 生效、allow 覆盖启发式；未受信项目的 allow 规则被剥；畸形规则文件是错误；配置键接线
    且默认值不变；never 拦下会问的、allow 放行、默认 ask

场景: 凭据与 provider 构建
  测试:
    过滤: test_cli_credential_chain_delegates_resolver
    过滤: test_unset_api_key_env_errors_not_fallback
    过滤: test_build_provider_default_deepseek
    过滤: test_build_provider_openai
    过滤: test_build_provider_anthropic
    过滤: test_build_provider_unknown_errors
    过滤: test_provider_base_url_config_overrides_default
    过滤: test_provider_base_url_config_overrides_default_21
    过滤: test_provider_base_url_config_overrides_default_28
    过滤: test_cli_web_search_enabled_with_configured_key
    过滤: test_cli_web_search_absent_without_key
    过滤: test_web_search_resolution_error_fails_entry
  层级: 集成
  假设 各类 provider 配置
  当 构建
  那么 凭据链委托 resolver（不自建）；未设的 `api_key_env` 报错而不是回落到别的源；三家的构建
    各正确、未知 provider 报错；配置的 `base_url` 覆盖默认（三个入口都验）；web 搜索配了凭据才
    启用、无凭据不启用、解析错误让入口失败

场景: 剥离警告
  测试:
    过滤: test_stripped_key_warning_names_key_and_remedy
    过滤: test_stripped_key_warning_env_collision_names_rename_remedy
    过滤: test_stripped_key_warning_project_layer_names_git_remedy
    过滤: test_stripped_warnings_collected_for_trusted_project_mode_allow
  层级: 集成
  假设 各类被安全键剥离的键
  当 装配
  那么 警告点名键并给出补救（改哪一层）；环境变量撞名时给改名建议；项目层被剥时提示用 gitignore
    的 `.shadow.local`；受信项目的 `mode = allow` 也被收集（受信不等于可写安全键）

场景: ssh 配置
  测试:
    过滤: test_ssh_config_unconfigured_class
    过滤: test_ssh_config_incomplete_missing_user
    过滤: test_ssh_config_incomplete_missing_host
    过滤: test_ssh_config_invalid_port_string
    过滤: test_ssh_config_invalid_port_out_of_range
    过滤: test_ssh_config_port_bounds_valid
    过滤: test_ssh_config_invalid_agent_non_bool
    过滤: test_ssh_config_invalid_host_type
    过滤: test_ssh_config_invalid_key_path_type
    过滤: test_ssh_config_key_path_relative_to_config_dir
    过滤: test_ssh_config_key_path_tilde_expansion
    过滤: test_ssh_config_key_path_bare_tilde
    过滤: test_ssh_config_key_path_user_prefix_invalid
    过滤: test_ssh_config_key_path_no_main_dir_invalid
    过滤: test_ssh_config_agent_flag_precedence
    过滤: test_ssh_endpoint_resolution_roundtrip
    过滤: test_ssh_hosts_profile_parses
    过滤: test_ssh_password_plaintext_rejected_at_parse
    过滤: test_ssh_password_vault_reference_resolves_into_endpoint
  层级: 集成
  假设 各类 ssh 配置
  当 解析
  那么 未配置是分类状态；缺 user / 缺 host 各具名；端口字符串与越界各被拒、边界值通过；agent
    非布尔与 host / key_path 类型错误各被拒；key_path 相对配置目录、`~` 展开、裸 `~` 与
    `~user` 前缀各按规则处理；agent 旗标优先级正确；端点往返；hosts profile 可解析；**口令明文在
    解析期被拒**，vault 引用能解析进端点（明文口令配置是泄漏面）

<!-- 来源: shadow-144/216/208 限额与预算 -->

### Rule: cli-limits — 会话限额与预算

场景: 窗口与压缩预算（critical）
  标签: critical
  测试:
    过滤: test_config_context_window_overrides_compaction_budget
    过滤: test_below_minimum_context_window_rejected
    过滤: test_apply_session_limits_enforces_window_floor
    过滤: test_loop_and_compactor_share_resolved_window
    过滤: test_config_override_reaches_auto_compact_threshold
    过滤: test_invalid_model_limit_values_rejected
    过滤: test_invalid_model_limit_values_rejected_144
    过滤: test_cli_max_output_tokens_override_reaches_session_limits
  层级: 集成
  假设 各类窗口与上限配置
  当 装配
  那么 配置的上下文窗覆盖压缩预算；低于最小窗口被拒；apply 时执行窗口下限；loop 与压缩器**共享**
    同一个解析后的窗口（两处各算一份就会在边界上打架）；配置覆盖到达自动压缩阈值；非法上限值被拒；
    `max_output_tokens` 到达 wire

场景: 超时与子代理预算
  测试:
    过滤: test_agent_turn_timeout_secs_wiring
    过滤: test_child_boundary_uses_subagent_timeout_key
    过滤: test_child_boundary_carries_stream_retry_budget
    过滤: test_parent_turn_timeout_no_longer_bounds_children
    过滤: test_apply_session_limits_transfers_stream_retry_budget
    过滤: test_accept_images_override_wiring
  层级: 集成
  假设 各类超时与预算配置
  当 装配
  那么 回合超时接线；子代理边界用自己的 `subagent_turn_timeout_secs`；子边界携带 stream retry
    预算；**父回合超时不再约束子代理**（曾经的一个错误耦合）；stream retry 预算被转移；
    `accept_images` 覆盖接线

场景: effort 解析
  测试:
    过滤: test_resolve_effort_levels
    过滤: test_resolve_effort_unset_is_none
    过滤: test_resolve_effort_rejects_non_string
    过滤: test_build_provider_rejects_invalid_effort
    过滤: test_fixture_still_validates_effort
  层级: 单元
  假设 各类 effort 取值
  当 解析
  那么 各档解析正确、未设是 None、非字符串被拒、非法档在构建 provider 时被拒；测试夹具仍然有效

<!-- 来源: shadow-221/024 旗标 -->

### Rule: cli-flags — 旗标与缓存雷线

场景: 翻转不改请求字节（critical）
  标签: critical
  测试:
    过滤: test_flag_flip_preserves_request_bytes
    过滤: test_flag_flip_preserves_request_bytes_221
    过滤: test_flag_flip_reaches_production_assembly
    过滤: test_flag_flip_byte_guard_positive_control
  层级: 集成
  假设 一次回合间翻转旗标
  当 下一回合请求
  那么 请求字节与不翻转的对照逐字节相同；翻转确实到达生产装配；守卫有正对照（能变红）

场景: 台账与读者互钉
  测试:
    过滤: test_production_flag_readers_sit_on_wired_ledger
    过滤: test_production_flag_reader_in_catalogue
    过滤: test_flag_state_has_production_consumer_structural
  层级: 守卫
  假设 生产源码的字面读点与 `WIRED_FLAGS` 台账
  当 比对
  那么 双向集合相等（漏登记与无读者都变红）；旗标状态有生产消费者

<!-- 来源: shadow-228/184/229 钩子装配 -->

### Rule: cli-hooks-assembly — 钩子装配

场景: 事件词表与模式
  测试:
    过滤: test_reachable_hook_events_still_accepted
    过滤: test_unreachable_hook_event_rejected
    过滤: test_unreachable_event_error_lists_single_source_vocabulary
    过滤: test_array_syntax_error_names_single_section_rule
    过滤: test_asyncrewake_mode_assembly_mapping
    过滤: test_config_hook_name_becomes_the_operator_label
  层级: 集成
  假设 各类钩子配置
  当 装配
  那么 可达事件被接受、不可达事件被拒且错误列出单源词表；数组语法错误点名「一个事件一个段」；
    形状检查先于不可达检查；`mode = "asyncrewake"` 装配成对应模式；配置里的 name 成为操作者标签

场景: 运行期面
  测试:
    过滤: test_debug_config_reload_summary
    过滤: test_config_reload_watcher_survives_quiet_period
    过滤: test_stranded_delegation_warning
    过滤: test_memory_trail_labels_distinguish_denial_from_settle
    过滤: test_memory_trail_text_is_clipped_and_neutralized
  层级: 集成
  假设 一次 debug 面、一次滞后、一次静默期、一次搁浅的委派、一条记忆轨迹
  当 运行
  那么 reload 摘要可读；排空能扛住滞后；watcher 熬过静默期；搁浅的委派给警告；记忆轨迹区分拒绝
    与结算（两种结果不能同一个标签）；轨迹文本按显示格数截断并中性化（CJK 与 ASCII 同格数口径）

<!-- 来源: shadow-161/203 MCP 与 LSP 装配 -->

### Rule: cli-mcp-lsp-assembly — MCP 与 LSP 装配

场景: MCP 降级与诊断分类
  测试:
    过滤: test_mcp_wiring_degrades_in_production_assembly
    过滤: test_mcp_wiring_failure_emits_session_error_event
    过滤: test_registration_diagnostics_produce_no_session_events
    过滤: test_mcp_env_vault_reference_resolved_at_wiring
    过滤: test_mcp_unknown_vault_reference_rejects_server
    过滤: test_mcp_non_reference_env_unchanged
  层级: 集成
  假设 各类 MCP 装配
  当 装配
  那么 失败只降级不崩；接线失败写会话错误事件；**注册诊断不写**会话事件；env 的 vault 引用在
    装配时解析、未知引用拒绝该 server、非引用值逐字节不变

场景: LSP 降级
  测试:
    过滤: test_lsp_misdeclaration_degrades_session_build
    过滤: test_lsp_wiring_failure_degrades_session_build
    过滤: test_lsp_zero_config_registers_no_tool
    过滤: test_lsp_reap_lsp_is_the_single_production_teardown
  层级: 集成
  假设 各类 LSP 装配
  当 装配
  那么 误声明与接线失败都只降级；零配置时零工具注册；LSP 回收只有一处生产拆卸点

<!-- 来源: shadow-212/213/225 记忆装配 -->

### Rule: cli-memory-assembly — 记忆装配

场景: 记忆库的信任门
  测试:
    过滤: test_untrusted_project_memory_store_not_opened
    过滤: test_trusted_project_memory_store_opens_in_project
    过滤: test_memory_gate_missing_config_is_closed
  层级: 集成
  假设 受信与未受信、缺配置
  当 装配
  那么 未受信不打开库；受信的库落在项目内；缺配置时门是**关闭**的（缺省不放行）

场景: 召回端口随装配安装
  测试:
    过滤: test_recall_source_installed_on_trusted_session
    过滤: test_recall_source_absent_on_untrusted_and_minimal
    过滤: test_every_production_recaller_attaches_the_recall_port
  层级: 集成
  假设 受信且记忆开启的会话；未受信项目、极简剖面、记忆关闭（enabled=false）三档；四个入口各自的装配段
  当 各入口完成装配
  那么 受信且开启的会话上下文装上召回端口，选择器用会话同一 provider（不存在第二个模型）；其余三档不安装，零读取零注入；子代理子上下文永不继承该端口；**每一个**构造了 recaller 的入口都必须装上端口（构造数与安装数逐文件相等——漏装的入口会付一次选择器却把结果丢掉）

场景: 回合收尾丢弃未就绪句柄
  测试:
    过滤: test_turn_end_drops_unready_recall_without_event
    过滤: test_turn_end_finish_is_idempotent
  层级: 集成
  假设 选择器在回合结束后仍未就绪；另一回合里收尾被调用两次；第三个回合以失败收尾
  当 回合收尾（成功、失败、取消三种结局都执行）
  那么 不注入任何消息、不写 MemoryRecallInjected 事件、不为召回补发 provider 请求；句柄被丢弃，下一次用户提交重新启动一次选择；收尾重复调用安全（第二次是空操作）；失败与取消的回合同样收尾（漏掉的收尾会让旧选择落进下一个 prompt）

<!-- 来源: shadow-230 `/cd` 沙箱提示 -->

### Rule: cli-cd-sandbox — `/cd` 的沙箱提示

场景: 移到沙箱外时给警告
  测试:
    过滤: test_cd_sandbox_outside_mounts_warns
  层级: 集成
  假设 一次移到沙箱挂载之外的 `/cd`
  当 应用
  那么 给警告（工具会被边界拒绝，操作者需要知道原因而不是遇到神秘失败）

<!-- 来源: shadow-176/192 交互装配 -->

### Rule: cli-interactive-shell — 交互外壳

场景: agent 循环与上下文
  测试:
    过滤: test_interactive_agent_loop_wired
    过滤: test_interactive_uses_term_context
    过滤: test_interactive_precise_key_dispatch
    过滤: test_render_single_entry_guard
    过滤: test_exit_arm_flip_single_site_guard
  层级: 守卫
  假设 一次交互装配
  当 装配
  那么 agent 循环接线；使用终端上下文；键分派精确；渲染单入口（结构守卫）；退出臂翻转只有一处

场景: 无头与交互的差异
  测试:
    过滤: test_reader_no_raw_fd_readiness_gate
    过滤: test_tty_fd_resolution_matches_crossterm_rule
    过滤: test_no_watchdog_outside_tui_structural
    过滤: test_orphan_owner_kill_no_cpu_burn_structural
    过滤: test_probe_negotiation_after_guard_structural
  层级: 守卫
  假设 生产源码
  当 扫描
  那么 读取面不用裸 fd 就绪门；tty fd 解析与 crossterm 规则一致；TUI 之外不装 watchdog；
    孤儿 owner 被杀不空转 CPU；探针协商在 guard 之后（调试行不再有时间线臂可门控——
    它已不经过时间线）

场景: 回合内按键与队列
  测试:
    过滤: test_ctrl_c_quits_or_interrupts
    过滤: test_key_router_ctrl_c_double_exit
    过滤: test_key_router_ctrl_c_timeout_resets
    过滤: test_interactive_ctrl_c_then_next_prompt_works
    过滤: test_key_router_esc_interrupts_running
    过滤: test_key_router_esc_idle_noop
    过滤: test_key_router_ctrl_c_interrupts_running
    过滤: test_key_router_slash_quit_exit
    过滤: test_esc_key_recognized_only_as_press
    过滤: test_key_router_release_event_inert
    过滤: test_key_router_release_keeps_exit_armed
  层级: 单元
  假设 各类按键
  当 路由
  那么 Ctrl-C 在空闲时退出、在运行时中断、双击退出、超时重置；中断后下一条提示照常工作；
    Esc 在运行时中断、空闲时无操作；`/quit` 退出；Esc 只认按压；释放事件惰性且不解除退出预备

场景: 键路由细节
  测试:
    过滤: test_key_router_ctrl_enter_inserts_newline
    过滤: test_key_router_alt_enter_inserts_newline
    过滤: test_key_router_shift_enter_inserts_newline
    过滤: test_key_router_ctrl_j_inserts_newline
    过滤: test_enter_after_backslash_eats_backslash_inserts_newline
    过滤: test_enter_midbuffer_backslash_still_submits
    过滤: test_key_router_enter_submits_multiline
    过滤: test_key_router_top_line_up_yields_history_previous
    过滤: test_key_router_bottom_line_down_yields_history_next
    过滤: test_key_router_ctrl_a_ctrl_e_ctrl_u_actions
    过滤: test_key_router_page_keys_scroll_by_page
    过滤: test_wheel_scroll_scrolls_timeline
    过滤: test_key_router_ctrl_g_jumps_to_newest
    过滤: test_ctrl_g_wired_at_every_key_execution_site
    过滤: test_key_router_ctrl_r_opens_subagent_view
    过滤: test_key_router_question_help_toggle
    过滤: test_key_router_paste_inserts_whole_text
    过滤: test_key_router_enter_submits_prompt
  层级: 单元
  假设 各类编辑与滚动键
  当 路由
  那么 Ctrl-Enter / Alt-Enter / Shift-Enter / Ctrl-J 插换行；行尾反斜杠后 Enter 吃反斜杠插换行、
    行中反斜杠仍提交；多行输入 Enter 提交；顶行上翻取历史、底行下翻；Ctrl-A/E/U 动作正确
    （Ctrl-U 删到光标所在硬行行首）；PageUp/Down 给出翻页动作、滚轮给出每格 3 行的滚动；
    Ctrl-G 跳最新且四个执行点都接线；Ctrl-R 打开子代理视图；提问的帮助切换；粘贴整段插入

场景: 去抖与持久化
  测试:
    过滤: test_debounce_coalesces_rapid_keys
    过滤: test_key_path_free_of_sync_completion_scan
    过滤: test_submit_arm_syncs_render_copy_before_routing
    过滤: test_interactive_prompt_written_exactly_once
    过滤: test_channel_closed_ends_turn
    过滤: test_handled_route_never_reaches_drive_turn
    过滤: test_queued_prompt_source_wired_from_model_queue
  层级: 集成
  假设 一次快速连击、一次提交、一次通道关闭
  当 处理
  那么 连击被合并；键路径不做同步补全扫描（会卡键）；提交臂在路由前同步渲染副本；提示恰好写一次；
    通道关闭结束回合；已处理的路由不再进 drive_turn；队列源从模型队列接线

场景: 提交与持久化对称
  测试:
    过滤: test_interactive_turn_persists_user_prompt
    过滤: test_interactive_resume_reconstructs_user_first
    过滤: test_interactive_failed_turn_persists_terminal_events
    过滤: test_answer_persists_in_session_jsonl
  层级: 集成
  假设 一次提交、一次失败回合、一次作答
  当 处理
  那么 用户提示恰好写一次；各模式的持久化对称；注入点也对称持久；恢复时用户消息在前；失败回合
    的终止事件被持久化；作答写进会话 JSONL

场景: 错误与审批可见性
  测试:
    过滤: test_interactive_turn_error_visible
    过滤: test_interactive_no_approve_denies_bash
  层级: 集成
  假设 一次回合错误、一次 no-approve
  当 处理
  那么 回合错误可见；`--no-approve` 真的拒绝 bash；run 模式默认拒

场景: 渲染与输入细节
  测试:
    过滤: test_ime_commit_renders_whole_word_same_frame
    过滤: test_arrow_keys_owned_by_completion_menu
    过滤: test_arrow_keys_owned_by_completion_menu_195
    过滤: test_arrows_move_cursor_when_menu_closed
    过滤: test_caret_moves_refresh_the_completion_menu
    过滤: test_submitted_prompt_renders_as_user_block_in_timeline
  层级: 单元
  假设 一次 IME 提交、一次菜单打开时的方向键
  当 渲染
  那么 IME 整词在同一帧渲染；菜单打开时方向键归菜单、关闭时移光标；光标移动刷新菜单；
    已提交提示作为用户块进时间线

场景: 视图与面板键
  测试:
    过滤: test_dispatch_subagent_view_key_consumes_exclusively
    过滤: test_subagent_view_stop_key_is_never_silent
    过滤: test_busy_esc_closes_panel_without_interrupt
    过滤: test_idle_ctrl_c_closes_task_panel
    过滤: test_busy_ctrl_t_toggles_panel_structural
  层级: 单元
  假设 子代理视图与任务面板
  当 按键
  那么 子代理视图独占消费按键；停止键永不静默；忙时 Esc 只关面板不中断；空闲 Ctrl-C 关任务面板；
    忙时 Ctrl-T 仍能切面板

场景: 提问视图与作答
  测试:
    过滤: test_interactive_wires_question_gate
    过滤: test_route_question_paste_captured_by_other_row
    过滤: test_question_view_key_classification
    过滤: test_question_view_key_left_right_split_by_other_focus
  层级: 单元
  假设 一次提问；Other 行被聚焦与未聚焦两种光标位
  当 处理
  那么 载荷形状正确；提问门接线；粘贴被 Other 行捕获；键分类正确；←/→ 在 Other 行上
    移动文本光标（CaretLeft/CaretRight）、行外仍翻页（PrevPage/NextPage），
    Tab/Shift+Tab/BackTab 永远翻页

<!-- 来源: shadow-193/194 回滚 -->

### Rule: cli-rewind — 回滚与检查点

场景: 回滚面（critical）
  标签: critical
  测试:
    过滤: test_checkpoint_snapshot_at_turn_start
    过滤: test_rewind_picker_lists_checkpoints
    过滤: test_rewind_picker_empty_state
    过滤: test_rewind_picker_disabled_engine_notice
    过滤: test_rewind_during_turn_refused
    过滤: test_checkpointing_disabled_by_config
    过滤: test_rewind_files_only_restores
    过滤: test_rewind_code_arm_refuses_on_stood_down_engine
    过滤: test_rewind_conversation_only_forks
    过滤: test_rewind_code_and_conversation
    过滤: test_restore_checkpoints_current_state_first
    过滤: test_rewind_options_round_trip_modes
  层级: 集成
  假设 各类回滚
  当 执行
  那么 检查点在回合开始时快照；选择器列出检查点、空态可开、引擎关闭时给提示；回合中拒绝回滚；
    配置关闭时整个面停用且代码臂拒绝；只回文件、只回对话（fork）、两者都回都可；回滚前先给当前
    状态打检查点（否则回滚本身不可撤销）；模式往返

场景: 回滚选择器预览按显示宽度钳制（CJK）
  测试:
    过滤: test_pivot_preview_truncates_by_display_cells_for_cjk
    层级: 单元
  假设 一条首行为 60 个宽字符的用户消息（60 码点 = 120 显示格）
  当 取回滚选择器的预览行
  那么 预览按显示格数钳制（29 字形 + 省略号 = 59 格 ≤ 60 格帽），行不再横向撑爆选择器；恰好适配的 ASCII 首行原样通过（省略号只是裁剪标记）

<!-- 来源: shadow-102/115/199/228 压缩面 -->

### Rule: cli-compact — 压缩与 fork

场景: 压缩触发与持久化
  测试:
    过滤: test_compact_slash_command_dispatch
    过滤: test_compact_session_replaces_messages_and_marks_post_compact
    过滤: test_interactive_compact_fires_pre_compact
    过滤: test_interactive_compact_command_wires_compact_session
    过滤: test_compact_failure_keeps_parent_identity
    过滤: test_compact_event_persist_failure_no_half_switch
    过滤: test_compact_without_store_compacts_in_memory
    过滤: test_production_generator_default_compacts_via_provider
    过滤: test_compaction_fork_have_production_callers
  层级: 集成
  假设 各类压缩
  当 执行
  那么 `/compact` 派发；替换消息并标记 post-compact；触发 pre_compact 钩子；接线到压缩会话；
    失败时保留父身份；事件持久化失败时不半切换（半个会话比不压更糟）；无 store 时内存内压缩；
    rpc 的 compact 不落会话；生产生成器走 provider；压缩与 fork 都有生产调用者

场景: 压缩 fork 会话链
  测试:
    过滤: test_compact_forks_session_and_child_continues
    过滤: test_compact_switches_session_and_next_prompt_writes_child
    过滤: test_post_compact_turns_append_to_child
    过滤: test_repeated_compact_forks_from_child
    过滤: test_compact_fork_failure_keeps_parent_session
    过滤: test_fork_resume_chain_end_to_end
    过滤: test_compact_fork_unknown_parent_errors
    过滤: test_compact_fork_header_model_follows_provider
    过滤: test_resume_old_header_delta_file_reconstructs_messages
  层级: 集成
  假设 一次压缩 fork
  当 执行
  那么 fork 出会话且子会话继续、下一条提示写进子；压缩后回合追加到子；重复压缩从子再 fork；
    fork 失败保留父会话；fork 与恢复链端到端可用；未知父报错；头部 model 跟随 provider

场景: 压缩选择器
  测试:
    过滤: test_compact_select_opens_pivot_picker
    过滤: test_picker_rows_carry_seq_and_preview
    过滤: test_picker_needs_two_messages
    过滤: test_picker_esc_cancels_without_state_change
    过滤: test_partial_completion_closes_picker_with_notice
  层级: 单元
  假设 一次 `/compact` 选择
  当 使用
  那么 打开 pivot 选择器；行携带 seq 与预览；少于两条消息不开；Esc 取消且不改状态；部分完成时
    关闭并给 notice

场景: 压缩转圈期间的按键面
  标签: critical
  测试:
    过滤: test_compact_spin_key_esc_cancels_the_round
    过滤: test_compact_spin_key_keeps_typing_and_queuing
    过滤: test_compact_spin_key_never_cancels_on_navigation_keys
    过滤: test_compact_spin_key_syncs_the_caret_for_caret_only_keys
    过滤: test_compact_spin_key_refuses_idle_only_commands_mid_round
    过滤: test_compact_spin_key_keeps_the_line_when_the_queue_does_not_drain
    过滤: test_compact_spinner_loop_reads_keys_and_cancels
    过滤: test_compaction_rounds_observe_both_cancels
    过滤: test_compact_round_esc_cancels_the_round
    过滤: test_compact_forks_session_and_child_continues
  层级: 集成
  假设 压缩进行中无法用 Esc 终止：`/compact` 与 `/compact select` 的转圈循环里起了压缩回合，
    活动行处于运行态（页脚因此显示 `esc to interrupt`）；转圈期间打字：同一回合里按字符键、
    再按回车；转圈期间的导航键：同一回合里按上下/翻页/Home/End/Tab；转圈期间的光标移动：
    已键入 `abc` 后按 Left 与 Home；转圈期间提交 idle-only 命令：编辑器里是 `/compact select`；
    队列不会排空的回合：`/compact select` 方向回合里键入一行并回车；结构与撤轮：生产源码里的
    共用转圈驱动器与两处调用点；真实二进制：以 mock 网关按请求内容单独挂起压缩摘要请求的 `/compact`
  当 压缩进行中无法用 Esc 终止：按 Esc（或 Ctrl-C）；转圈期间打字：逐键路由；转圈期间的导航键：
    逐键路由；转圈期间的光标移动：逐键路由；转圈期间提交 idle-only 命令：按回车；队列不会排空的
    回合：按回车；结构与撤轮：扫描驱动器与两处调用点的臂集合，并路由一次 Esc；真实二进制：在
    摘要请求被挂起时按 Esc
  那么 以下各条同时成立：
    - 压缩进行中无法用 Esc 终止：Esc 与 Ctrl-C 都判定为取消，翻转的是**回合自己的**
      `RoundCancel`（绝不碰会话级旗标——那一面同时被子代理运行时轮询，见契约 188，用它取消
      压缩会连带打断本该跨回合存活的后台委托），回合走 `compact_session` /
      `compact_partial_session` 的取消臂（`LoopError::Cancelled`）真实退出——不落任何事件、
      父会话身份不变（部分回合的取消臂与 full 回合同权）；回合 token 随回合消亡，因此不存在
      需要清除的会话标记，下一条提示不会在首个检查点被误中断；取消由操作者发起，因此报
      `compaction canceled` 的 info notice 而不是 error
    - 取消不留孤儿：回合在摘要请求**之前**就 fork 了子会话（契约 027），所以取消或失败的
      `/compact` 会经 `SessionStore::discard_session` 回收那个 child 的流文件与伴生制品
      （facts sidecar / subagent 目录，与保留期清扫同一套制品，不另立第二份清理面）；磁盘上
      只剩父会话的 `.jsonl`，不留一个列表面看不见、resume 也够不着的空会话
    - 真实二进制：摘要请求被挂起的回合在 Esc 后落到 `compaction canceled` 并回到 idle， 随后那条提示照常跑出回合（撤轮真的清除了标记，没有被判定成会话失败）
    - 转圈期间打字：字符进入编辑器且渲染副本同帧同步（转圈自己画帧，不走空闲循环的 per-frame
      sync）；回车把整行并入既有队列（容量上限由队列自身 32 行决定，满了则留在编辑器并给 notice），
      由回合结束后的 FIFO 排空按普通提交路由
    - 转圈期间的导航键：只做滚动/光标类无副作用动作，绝不判定为取消、也不改编辑器内容
    - 转圈期间的光标移动：文本未变时渲染副本的光标位置也同帧跟上（同步不按「本键是否编辑了文本」
      设门槛，否则再画一帧时画出的光标落后一列）
    - 转圈期间提交 idle-only 命令：`/resume` `/rewind` `/cd` `/add-dir` `/compact select` 这类
      host 弹窗命令经同一个 `busy_refusal_for` 判定拒绝入队，文本留在编辑器并给 notice（契约 223
      F-12：绝不由排空链弹出选择器）
    - 队列不会排空的回合：当轮是 modal 键处理器（其 `InputFlow::Consumed` 到不了排空链）时，
      整行留在编辑器而不是入队——`queued` 为空，文本不丢（`queue_drains` 为 false 的那一路）
    - 结构与撤轮：唯一的转圈驱动器 `drive_compaction_spinner` 含 `rx.recv()` 的按键臂
      （`key_feed_open` 守卫在通道关闭后放宽而不是热自旋）与 `cancel_handle.cancel()`；任务面板
      开着的 Esc 先经 `dispatch_task_panel_key` 关闭面板而不是取消回合（路由器把运行态 Esc 映射
      为 Interrupt）；绘制 tick 只装配一次、仅在自己触发时 reset（每轮重建的 sleep 会被按键
      自动重复不断重启而饿死计时动画）；`/compact` 与 `/compact select` 两处都经该驱动器、都在
      回合未来借用 agent 之前取 `cancel_handle`、都经共用 `settle_compaction_spin` 撤轮（该函数
      只在操作者取消时 reset）；`compact_spin_key` 的 Esc 判定走同一个 `key_router`；`canceled`
      info notice 只在回合自身返回 `Cancelled` 措辞时出现（`ROUND_CANCELLED`），操作者 Esc 之后
      才失败的回合仍按真实错误报 error

<!-- 来源: shadow-160/180 dream 与 remember -->

### Rule: cli-memory-commands — `/dream` 与 `/remember`

场景: 命令面
  测试:
    过滤: test_dream_command_runs_consolidation_and_reports
    过滤: test_dream_command_runs_reflection_and_reports
    过滤: test_dream_busy_under_lock
    过滤: test_dream_route_requires_word_boundary
    过滤: test_dream_outcome_reports_distinct_causes
    过滤: test_interactive_dream_ok_from_typed_outcome
    过滤: test_dream_command_stop_renders_canceled_with_inner_ok
    过滤: test_remember_command_writes_and_next_session_injects
    过滤: test_remember_command_writes_and_next_session_injects_182
    过滤: test_remember_without_text_fails_usage
    过滤: test_remember_cjk_text_gets_distinct_topics
    过滤: test_memory_only_via_compose_layer_structural
    过滤: test_no_hardcoded_cadence_constants_structural
  层级: 集成
  假设 各类记忆命令
  当 执行
  那么 `/dream` 跑整合并报告、跑反思并报告、持锁时返回忙、路由按词边界、结果区分不同原因；
    从类型化结果判定 ok；被停止时渲染成「已取消」而内部仍是 ok；`/remember` 写入并在下会话注入、
    缺文本返回用法错误、CJK 正文得到不同主题；记忆只经 compose 层进入（结构守卫）；
    没有硬编码节奏常量（节奏必须来自配置）

场景: 退出与超时
  测试:
    过滤: test_auto_dream_on_exit_runs_passive_consolidation
    过滤: test_exit_dream_timeout_key
    过滤: test_exit_dream_respects_timeout_no_orphan
    过滤: test_dream_timeout_releases_lock_no_orphan
    过滤: test_exit_dream_pair_stamps_started_before_pass
    过滤: test_dream_shutdown_arm_sets_stop_and_redraws_structural
    过滤: test_interactive_dream_events_persisted_to_store
    过滤: test_run_exit_dream_persists_events_trigger_exit
    过滤: test_run_exit_dream_without_store_skips_persist
  层级: 集成
  假设 一次退出、一次超时
  当 处理
  那么 退出时跑被动整合；超时键生效且尊重超时不留孤儿；超时释放锁不留孤儿；exit dream 的
    started 先于该趟；停机臂设停止并重绘（结构守卫）；dream 事件持久化；无 store 时跳过持久化

<!-- 来源: shadow-204/034/191 注入与诊断 -->

### Rule: cli-inject-diagnostics — 注入面与诊断

场景: LSP 诊断注入与文件改动通知
  测试:
    过滤: test_index_truncation_notice_on_timeline
  层级: 集成
  假设 各类注入
  当 处理
  那么 索引截断通知上时间线；文件改动通知往返；LSP 诊断在恢复时重放、回合中途在下一次请求前
    落地

场景: 命令面扩展
  测试:
    过滤: test_custom_command_expansion_drives_turn
    过滤: test_prompt_command_injects_into_session
    过滤: test_prompt_content_sanitized
    过滤: test_prompt_expansion_empty_content_notices
    过滤: test_prompt_expansion_missing_required_arg_refuses
    过滤: test_prompt_command_collision_skips_with_notice
    过滤: test_prompt_command_invalid_name_skips_with_notice
    过滤: test_prompt_expansion_runs_off_loop_thread_structural
  层级: 集成
  假设 各类自定义命令与 MCP prompt
  当 处理
  那么 自定义命令展开驱动回合；reload 重扫自定义命令；prompt 命令注入会话；内容经清洗；空内容
    给 notice；缺必需参数被拒；命名冲突跳过并给 notice；非法名跳过并给 notice；展开不在 loop 线程上
    跑（结构守卫：会卡键）

场景: IDE 与状态
  测试:
    过滤: test_ide_cmd_no_lock_file_shows_install_hint
    过滤: test_ide_cmd_disconnect_when_connected
    过滤: test_ide_cmd_connects_when_disconnected
    过滤: test_prompt_injects_selection_context
    过滤: test_prompt_injects_file_path_only_when_no_selection
    过滤: test_prompt_no_injection_when_no_context
    过滤: test_prompt_uses_latest_cached_selection
    过滤: test_ide_cmd_reconnects_after_disconnect
    过滤: test_ide_cmd_distinguishes_connected_without_file
  层级: 集成
  假设 各类 `/ide` 与选区注入
  当 处理
  那么 无锁文件时给安装提示；已连接时断开、未连接时连上；有选区时注入选区上下文、无选区时只注入
    文件路径、无上下文时不注入；使用最新缓存的选区；断开后再次 `/ide` 能重新连上（断开不是单向门）；
    「已连接但没打开文件」与「未连接」给不同的可行动提示

场景: 命令与 skill 输入同样携带 IDE 上下文
  标签: critical
  测试:
    过滤: test_skill_line_injects_ide_context
    过滤: test_custom_command_expansion_injects_ide_context
    过滤: test_handled_route_never_gets_ide_context
    过滤: test_ide_context_is_never_duplicated
  层级: 集成
  假设 缓存里有一处选区；提交的内容分别是用户可调用 skill 行、自定义命令模板、宿主管辖命令（`/ide` / `/clear` 一类 Handled 分支）、以及已经自带 `<ide-context>` 的展开文本
  当 路由并驱动回合
  那么 以下各条同时成立：
    - 提上 turn 的输入（普通 Prompt / skill 行 / 自定义命令模板）的模型文本都带上 IDE 上下文块——注入不因「谁提交」而不同，不再是 `SubmitRoute::Prompt` 的特例（choke point 在 `dispatch_route` 收口，由 `with_ide_context` 对 `Turn`/`TurnWithDisplay` 统一前置）
    - 宿主管辖的 Handled 分支不带上下文——上下文只随真正会驱动回合的输入走
    - 同一次提交里上下文只出现一次（注入不得重复叠加）

场景: IDE 上下文不进入操作者可见文本
  标签: critical
  测试:
    过滤: test_ide_context_not_in_display_text
    过滤: test_resolved_display_text_prefers_caller_display
  层级: 集成
  假设 缓存里有一处选区；提交的普通提示词里同时含一个 `@file` 提及
  当 驱动回合
  那么 `display_text`（TUI 渲染、会话回放、历史展示的可见面）始终是操作者原话，`<ide-context>` 只出现在模型面文本里——两种注入叠加时也不得让块漏进可见文本

场景: 会话结束钩子
  测试:
    过滤: test_session_end_hook_config_accepted
    过滤: test_session_end_fires_on_headless_run_exit
    过滤: test_session_end_not_fired_in_rpc_mode
    过滤: test_run_exit_harvest_persists_rewake_events
    过滤: test_serve_fires_session_end_on_server_exit
    过滤: test_serve_reports_failed_session_end_hook
    过滤: test_serve_no_approve_not_silently_dropped
  层级: 集成
  假设 各类退出
  当 退出
  那么 session_end 钩子配置被接受；headless run 退出时触发；**rpc 模式不触发**；run 退出收割并
    持久化重唤醒事件；serve 退出时触发、钩子失败被报告；serve 的 `--no-approve` 不被静默丢弃

场景: SIGTERM 停机信号不落进默认动作
  标签: critical
  测试:
    过滤: guard_serve_terminate_handler_precedes_bind
  层级: 守卫
  假设 serve 入口已经绑好监听端口（内核在 bind 返回的瞬间就完成握手，于是「端口能连上」是
    操作者与测试唯一可用的就绪探针）；SIGTERM 在 binder 返回之后、信号臂首次被轮询之前到达
  当 serve 进程启动，或在上述窗口内收到停机信号
  那么 信号 handler 在入口就注册好（早于 `bind`），窗口内到达的 SIGTERM 仍然走优雅停机：
    连接守卫观察到停机标记、在飞回合交给排空臂、session_end 钩子照常触发；进程**不得**被默认
    动作直接杀死（那样既无排空也无 hook，stderr 为空——2026-11-01 实测 1/40 命中，已修）

场景: 其他入口面
  测试:
    过滤: test_cli_resume_session
    过滤: test_cli_runs_beyond_legacy_iteration_cap
    过滤: test_run_cross_placement_resume_continue_conflict_refused
    过滤: test_run_degrades_without_persistence
    过滤: test_run_persists_prompt_and_continues_turn
    过滤: test_run_resume_title_unique_resumes
    过滤: test_run_resume_title_ambiguous_lists_candidates
    过滤: test_run_resume_title_unknown_reports
    过滤: test_run_resume_unreadable_session_reports_store_refusal
    过滤: test_serve_broken_config_reports_once
    过滤: test_conformance_suite_drives_real_shadow_rpc
    过滤: test_rpc_client_drives_real_shadow_rpc
    过滤: test_production_task_tool_invokes_subagent
    过滤: test_minimal_flag_rejected_on_non_session_modes
  层级: 集成
  假设 各类入口场景
  当 运行
  那么 恢复会话可用；超过旧迭代上限仍运行；跨位置同时给 resume 与 continue 被拒（冲突不静默择一）；
    无持久化时降级；持久化提示并继续回合；标题唯一时恢复、歧义时列候选、未知时报告、不可读时
    报告存储拒绝；serve 破损配置只报一次；conformance 套件驱动真实 rpc；客户端能驱动真实
    `shadow rpc`；生产 `task` 工具真的调起子代理

<!-- 来源: 交互面其余接线（MCP/任务/effort/experimental） -->

### Rule: cli-interactive-faces — 交互面其余接线

场景: MCP 面（critical）
  标签: critical
  测试:
    过滤: test_interactive_first_frame_precedes_mcp_ready
    过滤: test_background_mcp_failure_lands_on_timeline
    过滤: test_catalog_hit_full_table_at_t0_and_silent_landing
    过滤: test_catalog_all_hit_landing_skips_rebuild
    过滤: test_partial_catalog_hit_rebuilds_only_on_new_registration
    过滤: test_handshake_failure_keeps_catalog_tools_in_table
    过滤: test_first_turn_without_mcp_tools_still_completes
    过滤: test_late_mcp_registration_notice_and_toolset_rebuild
    过滤: test_late_registration_notice_text_shape
    过滤: test_mcp_overview_when_no_servers
    过滤: test_mcp_panel_lists_transport_trust_tools
    过滤: test_mcp_panel_excludes_skipped_tools
    过滤: test_mcp_panel_reports_failed_server
    过滤: test_mcp_panel_shows_connecting_before_landing
    过滤: test_mcp_panel_shows_connecting_before_landing_186
    过滤: test_mcp_pending_count_zero_after_landing
    过滤: test_help_lists_mcp
    过滤: test_wiring_arm_degrades_when_layers_unfilled
  层级: 集成
  假设 各类 MCP 装配与面板
  当 处理
  那么 首帧先于 MCP ready 渲染（否则界面会白屏等握手）；后台失败上时间线；catalog 全命中时 T0
    就有完整工具表且落地静默、不重建；部分命中只在新注册时重建；握手失败仍保留 catalog 工具；
    首回合即便没有 MCP 工具也能完成；迟注册给 notice 并重建工具集且文案形状固定；无服务器时
    给总览；面板列传输/信任/工具数、排除被跳过的工具、报告失败服务器、落地前显示「连接中」、
    落地后待处理计数归零；`/help` 列出 MCP 命令；层未填时装配臂降级

场景: 任务存储与对账
  测试:
    过滤: test_clear_resets_task_display_state
    过滤: test_exit_funnel_sweeps_task_store
    过滤: test_fork_clears_ledger_structural
    过滤: test_fork_arms_reconcile_after_carry_structural
    过滤: test_resume_reconciles_task_display_with_store
    过滤: test_resume_reconcile_resets_anchors_and_stays_closed
    过滤: test_startup_resume_reconciles_task_display_structural
    过滤: test_task_reminder_fires_inside_one_long_turn_pty
  层级: 集成
  假设 一次 clear、一次退出、一次 fork、一次恢复；真二进制单条输入驱动十一个工具请求轮且库内有未完任务
  当 处理；提交提示并跑完该回合
  那么 clear 重置任务显示状态；退出漏斗清扫任务存储；fork 清空台账并武装对账（结构守卫）；
    恢复时任务显示与存储对账、锚点重置且保持关闭；启动恢复同样对账；长回合内第 11 个请求头
    的请求体携带任务提醒（此前各轮不携带），且面板显示该任务行

场景: effort 与 experimental 命令
  测试:
    过滤: test_effort_unset_displays_default
    过滤: test_effort_no_arg_reports_default
    过滤: test_effort_command_sets_level
    过滤: test_effort_command_no_arg_shows_current
    过滤: test_effort_command_invalid_arg_lists_valid
    过滤: test_effort_command_never_writes_config
    过滤: test_effort_registered_in_dispatcher_and_completion
    过滤: test_experimental_route_parses_forms
    过滤: test_experimental_output_faces
    过滤: test_experimental_output_faces_221
    过滤: test_experimental_minimal_face_covers_every_form
    过滤: test_minimal_command_surface_filtered
    过滤: test_minimal_command_surface_filtered_221
    过滤: test_minimal_disabled_commands_dispatch_unknown
  层级: 集成
  假设 各类 effort 与 experimental 输入
  当 处理
  那么 effort 未设时显示默认、无参报告默认/当前档、设值生效、非法值列出合法集；**绝不写配置文件**；
    注册进派发器与补全；experimental 三种形态解析、各输出面对；Minimal 档任意形态都走 unknown 面、
    被过滤的命名空间与其余过滤名一致、被禁命令派发 unknown

场景: 会话恢复与记忆重指
  测试:
    过滤: test_interactive_resume_seeds_agent_and_persists
    过滤: test_interactive_resume_title_ambiguous_prefills_picker
    过滤: test_rewire_memory_session_retargets_sources
    过滤: test_queue_restore_keeps_draft
    过滤: test_skill_activation_on_slash_submit
    过滤: test_key_owner_precedence_follows_the_panel_ladder
    过滤: test_key_owner_decides_before_taking_any_mutable_face
    过滤: test_pty_e2e_platform_gated
  层级: 集成
  假设 各类交互恢复与键属主
  当 处理
  那么 恢复种下 agent 并持久化；歧义标题预填选择器；
    记忆会话重指时换源；队列恢复保留草稿；技能激活在斜杠提交时发生；键属主优先级跟随面板阶梯、
    且在取任何可变面之前就决定；pty e2e 平台门控
<!-- 「召回失败不推事件」不再由 CLI 守卫：注入点已移入 core 的请求头，改由
     core-memory-recall-timing 的 test_recall_injection_failure_writes_no_event 行为级钉住。 -->

场景: 装配语法面（run）
  测试:
    过滤: test_extension_registration_order_is_pinned
    过滤: test_gated_context_assembles_bash_command_prefix
    过滤: test_gated_context_bash_command_prefix_type_aware
    过滤: test_register_lua_tools_has_production_caller_structural
    过滤: test_trusted_project_instructions_visible
  层级: 守卫
  假设 一次装配
  当 检查
  那么 扩展注册顺序被钉住（顺序变了就动 tools schema 断缓存）；gated context 装配 bash 命令前缀且
    按类型感知；lua 工具注册有生产调用方；受信项目的指令可见

<!-- 来源: shadow-145/166/224/153/152/176 pty 端到端 -->

### Rule: cli-pty-e2e — 全终端端到端

场景: 基础会话与退出（critical）
  标签: critical
  测试:
    过滤: test_pty_e2e_session_scripted_keys
    过滤: test_pty_e2e_session_scripted_keys_145
    过滤: test_pty_quit_exits_without_stray_input
    过滤: test_pty_quit_exits_without_stray_input_166
    过滤: test_pty_hangup_exits_idle_tui
    过滤: test_pty_hangup_exits_idle_tui_146
    过滤: test_pty_hangup_exits_idle_tui_166
    过滤: test_pty_handled_command_never_runs_turn
    过滤: test_session_end_fires_on_interactive_exit
    过滤: test_pty_live_session_survives_watchdog_window
  层级: 集成
  假设 一个真实 pty
  当 驱动
  那么 脚本化按键能走完整会话；退出不留残留输入；挂断能退出空闲 TUI；已处理的命令不跑回合；
    退出时触发 session_end；活会话能熬过 watchdog 窗口

场景: 进程组卫生
  测试:
    过滤: test_childguard_reaps_setpgrp_grandchild
    过滤: test_group_scanner_rejects_argv_spoof
    过滤: test_group_scanner_subtree_scope
    过滤: test_pty_harness_probe_scoped_to_spawned_tree
    过滤: test_pty_harness_kills_whole_group
  层级: 集成
  假设 一个孙进程与 argv 伪装
  当 清理
  那么 即便孙进程 setpgrp 也会被收；组成员扫描拒绝 argv 伪装、只扫子树范围；测试夹具的探针只
    看自己派生的树、杀的是整组（否则会误杀同机其它进程）

场景: 父进程死亡即退出
  标签: critical
  测试:
    过滤: test_pty_harness_arms_parent_death_signal
    层级: 集成
  假设 一个 pty 树（script → sh → shadow）与由测试派生的子进程；测试二进制被 SIGKILL
    （SIGPIPE、OOM、超时强杀），此时 Drop 守卫不会执行
  当 测试二进制的每一次 spawn 都经 `die_with_parent()` 在 exec 之前武装，随后测试进程死亡
  那么 以下各条同时成立：
    - 每个 spawn 点在 `process_group(0)` 之外还必须调用 `die_with_parent()`，把
      `PR_SET_PDEATHSIG` 置为 `SIGKILL`——进程组隔离只解决「怎么杀」，不解决「父进程被
      SIGKILL 后没人来杀」
    - fork 与 prctl 之间的竞态必须处理：prctl 之后 `getppid()` 已不是原父进程则立即
      `_exit`，否则该子进程正是这道兜底要防的重挂孤儿
    - `script` 被内核随父进程杀死后 pty master 关闭，孙进程经 SIGHUP 退出（既有
      `test_pty_hangup_exits_idle_tui` 的机制），因此整棵树不残留

场景: 陈旧临时目录回收
  标签: critical
  测试:
    过滤: test_pty_harness_reaps_stale_temp_dirs
    层级: 集成
  假设 上一次运行被 SIGKILL 的测试二进制留下的 hermetic 夹具目录，以及一个仍存活的兄弟测试进程
    自己拥有的目录
  当 新的运行创建一个同族临时目录
  那么 以下各条同时成立：
    - 目录名以 `-p＜pid＞` 标注属主进程（`p` 使 pid 段与数字序号后缀不会互相混淆），
      只有该形状且族名匹配的条目才纳入回收范围
    - 属主进程已死则删除；属主仍存活则一律不动——并发的同 crate 测试二进制按自己的 pid 持有目录
    - 回收发生在**创建时**而不是退出时：Drop 守卫在被 SIGKILL 时根本不会执行，
      只有下一次运行这个必经点能把残骸清掉

场景: TUI 面渲染
  测试:
    过滤: test_pty_completion_menu_renders_live
    过滤: test_pty_mcp_panel_opens_navigates_and_closes
    过滤: test_pty_status_pane_opens_and_dismisses
    过滤: test_pty_skill_submission_expands_at_submit
    过滤: test_pty_resize_redraws_idle_tui
    过滤: test_pty_screen_shows_delta_during_suspended_turn
    过滤: test_pty_submit_leaves_bare_input_bar_mid_turn
    过滤: test_pty_e2e_bracketed_paste_chinese_input
    过滤: test_pty_burst_keys_all_delivered
    过滤: test_pty_ime_commit_full_word_visible
    过滤: test_pty_caret_edit_lands_mid_word
    过滤: test_pty_ask_dialog_y_allows_and_completes
    过滤: test_pty_ask_dialog_n_denies
  层级: 集成
  假设 一个真实 pty 里的各类 UI 面
  当 操作
  那么 补全菜单实时渲染；MCP 面板可开可导航可关；状态面板可开可关；技能提交时展开；resize 重绘
    空闲 TUI；被挂起的回合仍显示 delta；提交后回合中只留裸输入条；括号粘贴中文正确；连击全部
    送达；IME 整词可见；光标编辑落在词中；ask 对话框 y 允许、n 拒绝

场景: 回合中排队与注入（critical）
  标签: critical
  测试:
    过滤: test_mid_turn_typing_buffers_into_prompt
    过滤: test_mid_turn_up_recalls_history
    过滤: test_mid_turn_enter_enqueues_without_interrupt
    过滤: test_queued_prompt_autosubmits_after_turn
    过滤: test_queued_prompt_autosubmits_after_turn_224
    过滤: test_multiple_queued_prompts_drain_fifo
    过滤: test_multiple_queued_prompts_drain_fifo_224
    过滤: test_queued_command_line_routes_as_command
    过滤: test_command_drain_keeps_draining_queue
    过滤: test_interrupt_restores_queue_into_prompt
    过滤: test_queued_prompt_injects_at_tool_boundary_pty
    过滤: test_injected_prompt_recorded_in_history
    过滤: test_injected_line_recallable_after_turn
    过滤: test_harness_rewake_body_never_enters_prompt_history
    过滤: test_queued_command_not_injected_mid_turn
    过滤: test_interrupt_after_injection_preserves_injected_and_restores_rest
    过滤: test_turn_failure_restores_queue_without_injection
    过滤: test_mid_turn_delegation_completion_injected_at_tool_boundary
    过滤: test_injected_prompt_renders_and_queue_empties
    过滤: test_busy_refusal_command_rejected_from_queue
    过滤: test_mid_turn_blank_enter_ignored
    过滤: test_mid_turn_typing_does_not_open_completion_menu
    过滤: test_interrupt_without_queue_unchanged
  层级: 集成
  假设 一个正在跑的回合
  当 用户打字、上翻、回车
  那么 打字缓冲进提示行、上翻召回历史、回车入队且**不中断**回合；回合结束后队列自动提交且
    多条按 FIFO 排空；命令行走命令路由；排空继续处理队列；中断把队列恢复到提示行；入队的提示在
    工具边界注入；注入的行记入历史且可召回；**重唤醒正文永不进提示历史**（否则会被当成用户输入）；
    命令不入队到回合中；注入后中断保留已注入的、恢复其余的；回合失败恢复队列且不注入；委派完成
    也在工具边界注入；注入后渲染且队列清空；忙时被拒的命令从队列里剔除；回合中空 Enter 忽略；
    回合中打字不开补全菜单；无队列时中断行为不变

场景: 渲染节流端到端
  测试:
    过滤: test_burst_gateway_delivers_frames_in_authored_order
  层级: 集成
  假设 一次突发、一个长会话、一个网关
  当 驱动
  那么 突发按 tick 速率渲染、首个 delta 一个 tick 内可见、长会话 CPU 有界；网关按作者顺序投递帧
    且结束帧最后

场景: 提示与档位渲染
  测试:
    过滤: test_minimal_interactive_assembles_with_profile
    过滤: test_full_profile_interactive_renders_no_marker
    过滤: test_pty_up_recall_does_not_open_completion_menu
    过滤: test_pty_recall_after_edit_does_not_reopen_completion_menu
    过滤: test_prompt_command_expansion_lands_in_session_jsonl_pty
  层级: 集成
  假设 各类渲染组合
  当 驱动
  那么 已提交提示作为用户块进时间线；Minimal 装配并显示标记、Full 不显示；上翻召回不开补全菜单、
    编辑后召回也不重开；prompt 命令展开落进会话 JSONL

### Rule: cli-guard-suite — 072 常驻守卫集补充面

072 的守卫集是「写下去但没人调用」这类断层的主要发现面；下面这批是其中的具体成员，
每一条都有一个可命名的违反形态，且守卫本身必须能咬住（负例测试在场）。

场景: 交互层扫描覆盖其子模块 等 3 项见证
  标签: critical
  测试:
    过滤: guard_interactive_layer_scan_covers_its_submodules
    过滤: guard_spec_continuation_detection_bites
    过滤: guard_spec_continuation_lines_never_start_a_section
    层级: 守卫
  假设 交互层被拆分到子模块；一份含「续行以章节关键词开头」的合约；一份合规合约
  当 运行结构守卫
  那么 以下各条同时成立：
    - 交互层扫描覆盖全部子模块（拆分后不会静默失去覆盖）
    - 该探测本身有牙（对违规样本报红），合规样本不报
    - 现存活合约库全量扫描零命中

场景: 三模式共享运行时装配 等 3 项见证
  标签: critical
  测试:
    过滤: guard_three_modes_share_runtime_wiring
    过滤: guard_runtime_capabilities_single_shared_point
    过滤: guard_parent_attributed_envelopes_use_loop_turn_id
    层级: 守卫
  假设 三个入口模式的装配面
  当 扫描
  那么 以下各条同时成立：
    - 三模式共享同一套运行时装配（不存在第二个装配点）
    - 运行时能力只有一个共享接入点
    - 父归因信封使用 loop 的 turn id（不另造一个）

场景: 无孤儿会话 fork 与可达性 等 3 项见证
  标签: critical
  测试:
    过滤: guard_no_orphaned_session_fork
    过滤: guard_zero_production_caller
    过滤: soak_child_face_longrun
    过滤: soak_inprocess_face_longrun
    过滤: soak_interactive_face_longrun
    层级: 守卫
  假设 fork 路径；pub 机制集合；三个面的长跑入口
  当 扫描；运行长跑
  那么 以下各条同时成立：
    - fork 不在成功路径上留下孤儿会话
    - 没有零生产调用者的 pub 机制（白名单项均有显式理由）
    - 子进程面 / 进程内面 / 交互面三条长跑入口都在场（手动门，常规测试里被忽略）

### Rule: provider-identity-wiring — 身份配置接线

场景: 三家适配器装配读取同一身份配置
  测试:
    过滤: test_provider_identity_config_wires_all_adapters
    过滤: test_provider_identity_config_errors_fail_startup
  层级: 单元
  假设 顶层 `[provider]` 配置了 `user_agent` 与 `session_header`；另一份配置把 `session_header` 写成非法头名
  当 分别构造 deepseek / openai / anthropic 三个适配器配置
  那么 三者都携带同一身份配置；非法值在装配期报错而不是静默丢弃

### Rule: cli-serve-banner — serve 启动横幅是一条可复制的 URL

启动横幅是操作者拿到 Web UI 的唯一入口。分成「地址一行、token 一行」时，用户必须手动拼接两段
（还要自己补 `?token=`），这是产品面的缺陷，不是排版偏好。地址必须来自**真正 bind 成功**的
`listener.local_addr()`：绑定 `:0` 时打印请求值会给出端口 0。token 进 URL query 前必须做
RFC 3986 百分号编码——配置 token 可能含 `&`、`/`、空格，原样拼进去会截断 query 或改变语义。
绑定 `0.0.0.0`/`::` 时，展示地址换成一条可达的本机地址（UDP connect 探测），否则复制出来的 URL
在另一台机器上永远连不上。

场景: 单行 URL 携 token 且端口来自真实监听
  标签: critical
  测试:
    过滤: test_startup_banner_is_one_copyable_url
    过滤: test_startup_url_percent_encodes_the_token
  层级: 单元
  假设 一次已绑定的监听：`127.0.0.1:0` 拿到真实端口；一个含空格与斜杠的配置 token
  当 生成启动横幅
  那么 只输出一行 `shadow: serving on http://<ip>:<真实端口>/?token=<编码后的 token>`；不再出现单独的
    `shadow: token ...` 行；token 中的保留字符被百分号编码；未指定地址（`0.0.0.0`/`::`）时展示地址
    换成本机可达地址，而不是通配地址

### Rule: cli-serve-detach — `--detach` 让 serve 脱离终端继续运行

`shadow serve` 是前台进程，SSH 一断就随 SIGHUP 退出。`--detach` 把它交给一个脱离控制终端的子进程：
Unix 用 `setsid` 并显式忽略 SIGHUP（会话管理器或 `kill -HUP` 仍能投递该信号，靠推理「没有控制终端」
不足以保证存活）、Windows 用独立进程组 + `DETACHED_PROCESS`；stdin 接 `/dev/null`，stdout/stderr 追加
到 `<project>/.shadow/serve.log`。父进程**先等子进程的启动行**再退出：token 由子进程生成，不读回
日志就只能给出一个没有 token 的 URL；绑定失败时也不能打印一个没起来的服务地址。这个 URL 从
**该子进程自己的 sidecar** 读（`SHADOW_SERVE_READY_FILE`，父进程退出时删除），不从共享日志读：
同一项目并发两次 `--detach` 会追加到同一个日志，字节偏移说不出读到的 `serving on` 是哪一次的子进程，
读错就会把别人的 URL 配自己的 pid、并为一个没绑上端口的启动报成功。等待的上限是
「坏启动能挂多久」的封顶，不是健康启动的估计值——serve 装配会等待每个已配置 MCP server 的握手，
给健康但慢的启动发 SIGKILL 等于报告一次没发生的启动失败。日志里带 token，所以它是 `0600` 且
**拒绝符号链接**（否则项目可以把子进程的 stdout 引到任意文件，再把它 chmod 成 `0600`）；收紧权限
失败时必须出声，静默留下一个带凭据的可读文件是唯一不可接受的结果。启动行里的 token 只在
**终端**里出现真实值；写进日志的那一份是脱敏占位符（`<redacted>`），见下文场景。

场景: 父 shell 退出后 detached serve 仍可访问
  标签: critical
  测试:
    过滤: test_detached_serve_survives_parent_exit
  层级: 集成
  假设 `shadow serve --detach --addr 127.0.0.1:0` 在临时项目目录启动
  当 父进程退出（命令返回）后访问横幅里的 URL
  那么 首页可打开；显式 SIGHUP 下仍存活并继续应答（SSH 断开的形状）；日志落在 `.shadow/serve.log`
    且权限为 `0600`；父进程打印的 URL 来自该子进程自己的 sidecar 且 sidecar 在父进程退出后不再
    存在；**日志里那一行是脱敏的**（token 位置是占位符）——这个文件从不轮转，配置 token 往往是
    长期共享的，写进项目目录等于永久留凭据，真实 token 只经终端那一行交给操作者；SIGTERM 后进程
    退出且端口释放

### Rule: cli-project-lock — 同一项目的可写进程互相看得见

跨进程的存在性声明放在 `<project>/.shadow/project.lock/`，一个进程一个 JSON 条目。目录形态而不是
单文件：第二个进程也要持锁，先退出的进程 Drop 只删自己的条目，不会把后来者的锁一起抹掉。
PID 可复用，所以条目里带**进程起点**：Linux 用 `/proc/<pid>/stat` 的 starttime，macOS 用
`proc_pidinfo(PROC_PIDTBSDINFO)` 的 `pbi_start_tvsec/usec`，Windows 用 `GetProcessTimes` 的创建
`FILETIME`。三个平台都必须有：缺一个就退化成「只信 pid」，而 pid 被无关进程复用后，一条死条目会被
永久当作活持有者（每次启动都报同一条幽灵冲突，且没有清除入口）。pid 还必须按有符号 id 校验（超出
`i32` 的值在 `kill` 里会变成进程组号，`-1` 表示「所有进程」，这样一条垃圾条目会永远自称存活）；
Windows 上 `OpenProcess` 失败必须读错误码区分「已死」与「无权限」，后者与 Unix 的 EPERM 同义，是
**存活**。

条目还带 **pid 命名空间身份**（Linux 是 `<boot-id>:<ns-inode>`，其余平台是主机名），文件名也带它。
同一个 bind-mount 项目被容器与宿主同时打开时，两侧看到的 pid 是两套：宿主进程的 pid 在容器里要么
不存在、要么是别人，按「不存在」把它删掉会抹掉一个仍在工作的进程的声明；两侧 pid 相同时，共享的
`{pid}.json` 会让先退出的一方删掉另一方的条目。所以判定不了命名空间的条目一律按**存活**处理
（advisory 锁的职责是报告可能的持有者），并且文件名不会互相覆盖。

SIGKILL 下没有用户态代码能执行，stale 清理放在下一次启动——这是唯一可行的释放点，它同时清掉被 kill
的写入者留下的 `<pid>.tmp` 暂存文件（否则目录永远非空，`remove_dir` 再也不会成功）。条目来自磁盘
（项目可携带），它的字段进 stderr 与时间线，所以控制字符必须被替换——否则一条 OSC-52 序列就能改写
操作者的剪贴板。
冲突只提醒、不阻断：操作者可能就是要同时开两个面，工具的职责是让他知情。

场景: 并发进程互相提醒且各自释放 等 10 项见证
  标签: critical
  测试:
    过滤: test_project_lock_second_holder_is_reported_not_blocked
    过滤: test_project_lock_stale_entry_is_reclaimed
    过滤: test_project_lock_never_judges_a_foreign_namespace_entry
    过滤: test_project_lock_reclaims_an_abandoned_temp_file
    过滤: test_project_lock_entry_text_cannot_drive_the_terminal
    过滤: test_project_lock_release_removes_only_own_entry
    过滤: test_project_lock_skips_read_only_mode
    过滤: test_project_lock_unwritable_is_advisory_not_fatal
    过滤: test_project_lock_holders_project_structured_fields
    过滤: test_pty_project_lock_conflict_shows_on_timeline
  层级: 单元
  假设 两个不同 pid 的持有者；`u32::MAX` 与 `u32::MAX - 1` 这样越界的 pid 条目；一条命名空间
    为 `other-host`、pid 不可能存在的条目；一个被 kill 在 `write`/`rename` 之间留下的
    `<pid>.tmp`；一条带 OSC-52 控制字符的条目；只读模式（`permissions.mode = never`）；
    `.shadow` 是文件的项目；一个在真实 pty 里启动、项目里已有存活条目的 TUI
  当 各自 acquire / 其中一个 drop / 新进程 acquire
  那么 第二个持有者拿到冲突信息但 acquire 仍成功，两个条目都在；越界 pid 的条目被删除且不报
    冲突（旧实现把它算成「永远存活」）；异命名空间的条目被报为持有者且**从不被删除**（这个进程
    无法判定它）；`.tmp` 残留被回收且空目录随之删除；条目文案里不含任何控制字符；先退出的进程只
    删除自己的条目；`never` 模式不写锁；锁写不进去时返回带原因的 `Unavailable` 而不是拒绝启动；
    TUI 时间线出现点名 `serve / ask` 的冲突提醒（stderr 被备用屏抹掉）



### Rule: cli-paste-editor — 粘贴不预归一，字节原样进编辑器

输入栏的编辑层只存字节：`Event::Paste` 整段插入，`LineEdit::insert` 不在插入时改写行尾。归一化只发生在
渲染与光标投影那一侧（`shadow-tui` 的单次扫描映射负责两个坐标系）。这条分工正是 2026-11-06 粘贴崩溃的
分界线所在：编辑器若预处理行尾，投影侧的原始偏移就再也对不上，而崩溃发生在渲染线程上。

场景: 裸回车与多行粘贴按字节保留
  标签: critical
  测试:
    过滤: test_key_router_paste_inserts_whole_text
    过滤: test_pasted_bare_cr_projects_caret_without_panicking
  层级: 单元
  假设 一个 bracketed-paste 事件：中文单行、`\n` 多行、以及 `a\rb│`（裸 `\r` + 多字节字符）
  当 经过路由器并写入真实 `LineEdit`，随后做光标投影
  那么 路由器返回整段 `Insert`，不拆分、不改写任何字节；caret 停在插入文本的末尾；`\r` 与多字节字符
    原样留在缓冲里；投影仍返回位置而不是 panic

### Rule: cli-project-lock-headless — 无界面入口同样声明自己

`run` / `rpc` 也是可写进程，必须在项目锁里声明自己，否则一个正在跑 `shadow run` 的项目对 TUI 与 WebUI
是隐形的。两者都只往 stderr 报冲突：`run --json` 的 stdout 是协议面，`rpc` 的 stdout 是整个 JSON-RPC
通道，任何一句人话混进去都是协议破坏。`permissions.mode = never` 的只读进程不写锁。

场景: 冲突提醒只走 stderr，退出即释放
  标签: critical
  测试:
    过滤: test_run_reports_project_lock_conflict_and_releases_its_entry
    过滤: test_rpc_declares_itself_and_read_only_mode_does_not
  层级: 集成
  假设 项目锁里已有一个存活条目（当前测试进程，`tui / ask`）；另一组用 `permissions.mode = never`
  当 分别启动 `shadow run --json`、`shadow rpc`，以及只读模式下的 `shadow run`
  那么 前两者在 stderr 出现 `another shadow process is active in this project` 并点名 `tui / ask`，
    但都照常完成（run 的 `--json` 报告 `ok=true`，rpc 照常应答）；两者的 stdout 里没有任何提醒文字；
    退出后只剩预置条目（自己的条目被 Drop 删除）；只读模式完全不写锁目录条目

### Rule: cli-project-lock-wiring — serve 的锁贯通到 `/meta` 与页面

锁的四个入口里，serve 是唯一要跨进程序列化的一环：CLI 装配在启动时 acquire 并把冲突列表交给
`ServeState`，传输层只做投影（`/meta` 的结构化字段），页面再把字段翻译成横幅。链路上任何一段断开，
浏览器里就看不到另一个进程的存在——所以这条由真实二进制 + 真浏览器见证，而不是源码字符串断言。
detached 子进程的冲突行由父进程从日志里转发，否则 `--detach` 就把这条提醒藏进了用户不会看的文件。

场景: 真实 serve 的冲突贯通到页面与 stderr
  标签: critical
  测试:
    过滤: test_real_serve_binary_surfaces_a_project_lock_conflict
    过滤: test_detached_serve_survives_parent_exit
  层级: 集成
  假设 临时项目里预置一个存活的锁条目（当前测试进程，`tui / ask`），随后启动真实 `shadow serve`
  当 serve 就绪后打开页面（`?lang=zh`）等 `/meta` 落定
  那么 stderr 出现点名 `tui / ask` 的冲突提醒；页面上的横幅可见且文案含 `tui` 与 `ask`；页面无控制台
    错误；`--detach` 下父进程照常把可复制 URL 与 pid 交回终端并在收到 SIGTERM 后退出

### Rule: cli-help-face — 运行期帮助只讲用户能做的事

`--help` 是产品面。clap 把 Rust 文档注释当作帮助文本，于是仓库内部的合约编号、批次名、评审标签与
日期顺着 `///` 漏进了用户读到的句子——这些信息对用户没有任何可执行含义。它们属于代码注释（`//`），
不属于帮助输出。这条由遍历真实 clap 命令树的守卫钉住：新增任何一个参数时，只要文档注释里带内部
簿记，测试就红。

场景: 帮助面不出现内部簿记
  标签: critical
  测试:
    过滤: test_cli_help_carries_no_internal_contract_jargon
  层级: 单元
  假设 完整的 clap 命令树（顶层、每个子命令、每个嵌套动作）
  当 遍历每个命令的 `about` / `long_about` 与每个参数的 `help` / `long_help`
  那么 任一字符串都不含 `contract` / `REQ-SHADOW` / 第三方评审标签 / 批次名 / 年份；合约编号只
    留在代码注释里

### Rule: cli-runtime-text-hygiene — 运行期文案不出现内部簿记

`--help` 之外，CLI 还会产出用户逐行读的文本：`shadow config --init` 写出的样例配置与
`shadow doctor` 的健康检查输出。判定标准与帮助面相同：只讲用户能做的事与能判断的事实；合约编号、需求
编号、批次名、评审标签、内部文档小节属于源码注释，不属于这些输出。样例配置同时被
`shadow.toml.example` 逐字节镜像，所以两处一起守。

场景: 样例配置不出现内部簿记
  标签: critical
  测试:
    过滤: test_sample_config_carries_no_internal_bookkeeping
  层级: 单元
  假设 `shadow config --init` 写出的内置样例，以及与之字节镜像的 `shadow.toml.example`
  当 逐行读取样例文本
  那么 不含合约编号、需求编号、批次名、评审标签或内部文档小节标记；这些只留在源码注释里

场景: doctor 输出不出现内部簿记
  标签: critical
  测试:
    过滤: test_doctor_output_carries_no_internal_bookkeeping
  层级: 集成
  假设 一个隔离配置的临时项目
  当 运行 `shadow doctor`
  那么 stdout 不含 `contract` / `REQ-SHADOW` / 批次名 / 评审标签 / 内部文档小节标记；每行都是
    用户能判断或行动的事实

### Rule: cli-serve-command-channel — 远程面执行插件命令

serve 的命令表与 TUI 从同一处来：`wire_custom_commands_into_dispatcher` 把 `.shadow/commands` 的
markdown 与插件 `shadow.register_command` 的 Lua 绑定注册进一张表，菜单（`session_state.slash`）与
提交时的执行都从这张表读，所以「列出来但跑不了」不可能成立。这张表必须与 TUI 的**形状**一致：
先装内置表（它是共享接线判断「保留名」的依据——空表对每个名字都答「空闲」，插件于是能在远程面
抢下 `/compact`），再接上 `RenderCells`（markdown body 是模板；没有 cells 时 `dispatch` 原样返回
body，`${SHADOW_ARGUMENTS}` 与 `${SHADOW_PROJECT_DIR}` 会以字面量进模型），最后再把内置项摘掉
（远程面不执行内置，菜单不得广告）。命令表的优先级也沿用交互面：**命令表压过同名技能**
（`skill_line_override` 只在没有 dispatcher 认领该名时才展开技能）。`/compact` 仍然走压缩轮而不是
命令体；名字既不在表里也不是技能的，仍然拒绝而不是当提示词发出去。

场景: 插件命令在远程面装配并执行 等 3 项见证
  标签: critical
  测试:
    过滤: test_serve_slash_judge_runs_plugin_commands
    过滤: test_serve_slash_judge_keeps_compact_and_refusals
    过滤: test_serve_slash_judge_renders_markdown_template_variables
  层级: 单元
  假设 一个临时项目，`.shadow/lua/planning/init.lua` 注册 `/plan` 并返回 `PLAN VIEW <args>`；
    另有一个 `.shadow/commands/fix.md`，body 含 `${SHADOW_PROJECT_DIR}` 与 `${SHADOW_ARGUMENTS}`
  当 用生产的装配函数建出命令表与菜单，然后判定 `/plan 2`、`/fix the login race`、`/compact`、
    `/nope` 与一行普通文本
  那么 `/plan 2` 的判定结果是 `PLAN VIEW 2`（Lua 体真的执行了）；`/fix the login race` 的展开里
    出现真实项目目录与被提交的参数，且不残留任何 `${SHADOW_` 形式；菜单里出现 `plan` 与 `fix` 且
    不含远程面跑不了的内置项；`/compact` 仍是 `Compact`；`/nope` 被拒绝且提示里列出可用命令；
    普通文本原样通过

场景: 内置名不能被插件占用
  标签: critical
  测试:
    过滤: test_serve_slash_table_refuses_builtin_name_collisions
  层级: 单元
  假设 一个插件用 `shadow.register_command("compact", ...)` 注册同名命令
  当 用生产的装配函数建出命令表与菜单
  那么 该绑定被拒绝并给出「built-in owns that name」告警；命令表里没有 `compact`；菜单里
    `compact` 只出现一次（仍指向压缩轮）

<!-- 来源: shadow-054 @ 文件提及展开 -->

### Rule: cli-mention-expansion — 提交点把提及展开成上下文附件（REQ-SHADOW-054-EXPAND/BOUND/DEDUP）

展开发生在**提交点**，不在输入框：输入行始终只有路径，正文绝不进编辑器（与技能展开同一条定案）。
展开结果是模型文本的追加块，操作者原文原样进 `display_text`——于是 TUI 渲染的仍是操作者打的
那一行，正文不刷屏，但 `UserPrompt` 事件里存的是带正文的完整文本（恢复会话与后续请求重放同一
字节，缓存前缀不因展开方式漂移）。**两个提交面都走 `display_text_for`**：交互回合与 headless
`run -p` 各写一份会让其中一条把文件正文当成操作者原话持久化（`run -p` 曾传空串，恢复会话时
整个文件正文被画成一整轮用户输入）。扫描只针对 `QueuedOrigin::User`：harness 回合（hook rewake、
子代理完成）的正文里合法出现 `@path`，扫描它会把没人提的文件并进下一轮请求。

块形状固定：文件是 `<file path="…">` 三行式（路径经属性转义，正文原样——core 已消毒并加过
`<external-data>` 包裹，截断与二进制各自在块属性上标注）；目录是 `<directory path="…" entries="N">`
块，条目一行一个、与补全菜单同源同序，超限时带 `omitted="K"`，且**条目名按不可信输入转义**（名字
来自仓库：换行能伪造一行，`<>` 能移走标签边界——正文有 `sanitize_for_model_context` 兜底，列举没有）。
渲染是纯函数，IO 在它外面，这样「同一行 + 同一批读取结果 → 同一字节」可以被单元测试钉住。

预算有三条：单个块不超过单条工具结果预算、整次提交不超过聚合预算（耗尽后剩余文件逐一点名）、
图片附件不超过 10 张（图片不计入字符预算，但它随每一次后续请求重发，没有张数上限就等于没有上限）。

失败形状：缺失、无效图片、不可读、沙箱拒绝**各有自己的告警文本**且提及原文保留（不猜测、不替换）；
裸词 `@handle` 跳过且不告警；聚合预算耗尽后剩余文件逐一点名。**目录不是失败**：它是补全菜单自己的
产物（应用目录候选写入 `@src/`），所以并一层列举、零告警（REQ-SHADOW-054-DIRECTORY）。

场景: 提交一行提及产出确定文本（critical）
  标签: critical
  测试:
    过滤: test_expand_mentions_appends_file_blocks_after_the_line
    过滤: test_expand_mentions_keeps_display_text_verbatim
    过滤: test_expand_mentions_dedups_the_same_path
    过滤: test_display_text_for_keeps_the_operator_line_only_when_expanded
    过滤: test_both_submission_faces_share_the_display_text_rule
    过滤: test_expands_mentions_only_for_operator_lines
    过滤: test_turn_feed_expands_mentions_only_through_the_origin_rule
  层级: 单元
  假设 行 `@a.rs 解释一下`，`a.rs` 读取成功；同一行里 `@a.rs` 出现两次；harness 来源的回合正文
  当 展开
  那么 模型文本 = 原行 + 换行 + 一个 `<file path="a.rs">` 块；`display_text` 仍是原行；
    重复路径只并入一次；两个提交面（交互与 `run -p`）都由 `display_text_for` 决定展示文本；
    只有 `QueuedOrigin::User` 的行会被扫描——harness 正文原样进入，不并入任何文件

场景: 每种失败都有自己的名字（critical）
  标签: critical
  测试:
    过滤: test_expand_mentions_warns_per_failure_kind
    过滤: test_expand_mentions_skips_bare_words_silently
    过滤: test_expand_mentions_reports_budget_exhaustion_per_path
  层级: 单元
  假设 缺失 / 二进制 / 不可读三种提及，**外加一个目录**；一个裸词 `@handle`；聚合预算只够第一个文件
  当 展开
  那么 三种失败各自产出不同的告警文本且原行不变；目录产出列举块且**零告警**；裸词零告警；
    预算耗尽后每个剩余路径各一条告警

场景: 目录并一层列举且与菜单同源（critical）
  标签: critical
  测试:
    过滤: test_expand_mentions_directory_matches_the_menu_listing
    过滤: test_render_directory_block_escapes_untrusted_entry_names
  层级: 单元
  假设 目录 `src/` 含两个普通文件、一个隐藏项与一个 `target/`，行里出现 `@src/`；
    另一个目录的条目名含换行与 `<>`
  当 展开
  那么 生成 `<directory path="src/" entries="2">` 块，条目与补全菜单完全一致（噪声被滤掉、
    排序、目录带尾斜杠），零告警；条目名里的控制字符与 `<>` 被转义（名字来自仓库，
    不转义就能伪造一行或多移一个标签边界）

场景: 图片提及走图片载体
  测试:
    过滤: test_expand_mentions_collects_image_parts
    过滤: test_expand_mentions_caps_the_image_count_per_path
  层级: 单元
  假设 行里同时有一个文本文件与一张 PNG；另一行带 12 张 PNG（上限 10）
  当 展开
  那么 返回的图片列表带一张图，模型文本里该图片只留元信息行，不出现 base64；超过上限的
    每张图逐条点名被跳过，且不留元信息行（否则模型会以为收到了没收到的图）

场景: 应用候选后提及仍可再解析（关键回归）
  标签: critical
  测试:
    过滤: test_tab_applies_file_candidate_with_trailing_space
    过滤: test_space_path_escaped_on_apply
    过滤: test_special_char_path_round_trips_on_apply
    过滤: test_directory_candidate_appends_slash
  层级: 单元
  假设 候选 `README.md`；候选 `my notes.txt`；候选目录 `src/`；候选 `报告（2026）.md`、
    `src/@scope/x.ts`
  当 应用
  那么 插入文本分别是 `@README.md `、`@my\ notes.txt `、`@src/`——三者都能被提及语法重新解析出
    同一路径；含终止符或 `@` 的候选同样往返成立（只转义空格会解析成前缀，文件永远进不了模型）

### Rule: ide-pill-scan-isolation — IDE pill 不进入任何扫描输入

规则归属: REQ-SHADOW-049-PILL-SCAN / REQ-SHADOW-049-PILL-DISMISS / REQ-SHADOW-049-PILL-CONSUME

IDE pill 是渲染期的虚拟前缀，但「虚拟」这件事必须由 CLI 侧的事实钉住，而不是靠 TUI 的实现细节。
这里有三条读输入的路径，每条都能独立被污染：

- 提交时的路由判定（`/` 是否在首位、命令名是什么）；
- 补全扫描（`/` 命令名、`@` 提及、skill 名、文件路径）；
- 交互式编辑器往缓冲区写入的每一个字节。

只要这三处里的任何一处读到 pill，一个纯显示装饰就会把 `/co` 变成不匹配 `/commit`、把 `@src`
变成不匹配 `src/`。所以这条规则断言的是**输入面的字节相等**，不是「pill 看起来不影响补全」。

场景: 带 pill 时补全扫描输入与无 pill 完全相同
  标签: critical
  测试:
    过滤: test_completion_scan_input_excludes_ide_pill
  层级: 单元
  假设 缓冲区内容为 `/co`，IDE pill 正在显示（`[⧉ 12 lines selected] `）
  当 取补全扫描输入
  那么 扫描输入恰为 `/co`（逐字节），与没有 pill 时相同；补全结果匹配 `/commit` 一类命令

场景: 带 pill 时提及扫描输入与无 pill 完全相同
  标签: critical
  测试:
    过滤: test_mention_scan_input_excludes_ide_pill
  层级: 单元
  假设 缓冲区内容为 `@src/ma`，IDE pill 正在显示
  当 取提及扫描输入
  那么 扫描输入恰为 `@src/ma`，解析出的提及路径为 `src/ma`（pill 的 `⧉`、括号与文件名
    都不得出现在提及列表里）

场景: 带 pill 时提交路由判定与无 pill 相同
  标签: critical
  测试:
    过滤: test_route_decision_ignores_ide_pill
  层级: 单元
  假设 缓冲区内容分别为 `/ide` 与 `解释一下`，两种情况都带 pill
  当 判定提交路由
  那么 前者路由为 host 命令、后者路由为普通提示词——与无 pill 时逐项相同（pill 不得让一条
    普通提示词被当成命令，也不得让命令退化成正提示词）

场景: 丢弃 pill 不改变缓冲区
  测试:
    过滤: test_dismiss_ide_pill_leaves_buffer_untouched
  层级: 单元
  假设 缓冲区内容为 `解释一下这段`，pill 正在显示
  当 丢弃 pill
  那么 缓冲区文本与光标偏移都不变（丢弃是一个纯显示动作）

场景: 丢弃同时切断注入
  标签: critical
  测试:
    过滤: test_dismiss_ide_pill_clears_and_suppresses_the_key
  层级: 单元
  假设 缓存里有一段选区并正在显示 pill
  当 丢弃 pill
  那么 pill 消失，且缓存不再向注入路径提供该快照——下一次提交不得再拼出 `<ide-context>` 块
    （渲染面与注入面读同一个源，行变空而块仍进前缀即为违约）

场景: 丢弃只作用于当前快照
  标签: critical
  测试:
    过滤: test_dismissal_rearms_on_a_new_selection
    过滤: test_dismiss_ide_pill_scopes_to_the_shown_window
  层级: 单元
  假设 丢弃了某连接口的一条选区
  当 同一快照被重新广播；随后该窗口报告另一条不同的选区
  那么 同一快照的重播不重新显示 pill（扩展在每次焦点变化时都会重推当前状态）；而一条新的
    选区重新显示——丢弃回答的是一条快照，不是整个集成（另一窗口的选区自始至终不受影响）

场景: 提交消耗选集且只消耗一次
  标签: critical
  测试:
    过滤: test_ide_selection_consumed_on_submit
    过滤: test_handled_route_does_not_consume_the_selection
  层级: 单元
  假设 缓存里有选区，先提交一条会驱动回合的消息，再提交第二条
  当 两次提交依次发生
  那么 第一条携带 `<ide-context>` 块并将其消耗；第二条不携带任何块（同一份上下文不得连续
    挂两条消息）；此后一条新选区重新被下一条提交携带。被 host 接管的命令（`/clear`）不驱动
    回合，因此不消耗选集

<!-- 来源: REQ-SHADOW-049-IDE-CMD / REQ-SHADOW-049-SCOPE 选区归属与关闭入口 -->

### Rule: cli-ide-command — `/ide` 的关闭入口与归属回显

`/ide` 的三种状态回答的是「我现在能做什么」，但关闭通道此前只有 `disconnect` 这一种拼写，而
`/ide` 的其它任何参数都被当作裸命令处理。两个后果都是静默的：操作者敲 `/ide of` 以为关掉了，
实际什么都没发生；敲 `/ide off` 以为要重连，实际也没发生。

关闭与重开分成两条具名命令族：`off` / `disconnect` 关闭，`on` / `enable` / `connect` 重开，
裸 `/ide` 在未连接时重连（REQ-SHADOW-049-RECONNECT）。其余参数一律报用法——把笔误当裸命令
处理，等于把「关掉的通道」在操作者不知情时重新打开。

归属规则的读点在本 crate 的提交收口（`dispatch_route` 读缓存），所以 `/ide` 的状态回显也必须
走同一条口径：缓存里只有一条域外选区时，说「已连接，但当前选区属于别的项目」，而不是回显那个
文件。否则操作者会看到一条与自己项目无关的路径，而 pill 与注入面却什么都没有——两个面对同一份
缓存给出互相矛盾的答案。

场景: 关闭入口的两个拼写
  标签: critical
  测试:
    过滤: test_ide_cmd_off_alias_disconnects
    过滤: test_ide_cmd_disconnect_when_connected
  层级: 集成
  假设 已连接且有缓存选区
  当 分别执行 `/ide off` 与 `/ide disconnect`
  那么 两者都断开连接、清空缓存并给出已断开提示（同一条语义，两种拼写；`off` 是日常用语）

场景: 未知参数报用法且不改状态
  标签: critical
  测试:
    过滤: test_ide_cmd_unknown_argument_reports_usage
  层级: 集成
  假设 已连接且有缓存选区
  当 执行 `/ide of`（`off` 的笔误）
  那么 报出用法提示，连接保持、缓存保持——把笔误当裸命令会静默重连刚关掉的通道，把笔误当
    关闭会静默丢掉操作者的选择

场景: 域外选区如实报告而不回显
  标签: critical
  测试:
    过滤: test_ide_cmd_reports_foreign_scope_selection
  层级: 集成
  假设 已连接；缓存里只有一条 `filePath` 落在会话工作域之外的选区
  当 执行裸 `/ide`
  那么 提示「已连接，但当前选区属于别的项目」，且输出里不出现该域外文件的路径或行范围

场景: 选区归属穿透到提交注入
  标签: critical
  测试:
    过滤: test_prompt_skips_selection_outside_workspace
    过滤: test_prompt_injects_selection_inside_workspace
    过滤: test_production_ide_cache_is_scoped_structural
  层级: 集成
  假设 缓存里有选区，其 `filePath` 分别（a）落在会话工作域外、（b）落在工作域内
  当 提交一条普通提示词
  那么 域外时不带任何 `<ide-context>` 块（另一项目的内容不得进入本会话的模型上下文），
    域内时照常携带

<!-- 来源: REQ-SHADOW-056 自定义系统基线 prompt -->

### Rule: cli-prompt-custom-baseline — 启动期自定义基线

四个会话模式共用一条解析链：CLI 旗标优先，其次 `[prompt]` 配置段，最后内置基线。
解析只在一处发生，装配点只接收已解析的文本——两个入口各读一次配置，就会出现
「同一个会话两个真相」。

两条拒绝是用法错误而不是降级：两个 CLI 旗标同时给出（语义互斥，选一个不是我们能替他做的
决定），以及 `--minimal` 与自定义基线同时给出（Minimal 档按定义只有一份精简资产，
静默忽略会让操作者以为基线生效了）。两者都以退出码 2 结束且不创建会话文件。

交互面的告警必须进时间线：alternate screen 一旦进入，stderr 就再也看不见了。

场景: 旗标解析与优先级 等 3 项见证
  标签: critical
  测试:
    过滤: test_system_prompt_flag_and_file_are_mutually_exclusive
    过滤: test_system_prompt_file_missing_path_is_usage_error
    过滤: test_system_prompt_precedence_flag_over_config
    过滤: test_system_prompt_cross_placement_conflict_is_usage_error
  层级: 集成
  假设 两个旗标同时给出；文件旗标指向不存在的路径；旗标与 `[prompt]` 配置同时给出；顶层与子命令两处各给一个旗标
  当 解析启动输入
  那么 以下各条同时成立：
    - 两个旗标同时给出：用法错误退出码 2，报错点名两个旗标
    - 文件不存在：用法错误退出码 2，报错点名路径，不静默退回内置基线
    - 旗标与配置同时给出：取旗标，且不混用两份文本
    - 跨位置冲突：用法错误退出码 2

场景: Minimal 与自定义基线互斥
  测试:
    过滤: test_minimal_rejects_custom_baseline
  层级: 集成
  假设 `--minimal` 与自定义基线同时给出
  当 启动
  那么 用法错误退出码 2，报错说明 Minimal 档不接受自定义基线，且不运行任何会话

场景: 四模式与 SDK 都裁定基线
  测试:
    过滤: test_custom_baseline_wired_in_all_session_modes
  层级: 集成
  假设 interactive / run / rpc / serve 四个入口各带同一份自定义基线
  当 装配
  那么 四个入口的首个请求 system 字段都以该自定义基线开头（任一入口漏接即为该模式未生效）

场景: 非会话子命令拒绝基线旗标
  测试:
    过滤: test_baseline_flags_refused_on_non_session_modes
  层级: 集成
  假设 `--system-prompt` / `--system-prompt-file` 写在非会话子命令（config / doctor / stats / gc / audit / mcp / vault / daemon）之前
  当 分派
  那么 用法错误退出码 2 并点名该旗标（无声忽略会让操作者以为旗标生效了）；会话模式仍然接受它们

场景: 基线文件读取有界且只接受普通文件
  测试:
    过滤: test_system_prompt_file_bound_refuses_non_regular_and_oversized
  层级: 集成
  假设 基线文件指向字符设备（`/dev/zero`）、FIFO，或超过 256 KiB 的普通文件
  当 读取
  那么 非普通文件被拒并说明原因；超限的普通文件名点自身字节数与上限；读取本身按上限截断，超出即报错——stat 得到的长度不能当作读取界

场景: 交互面告警进时间线
  测试:
    过滤: test_interactive_custom_baseline_warnings_reach_timeline
  层级: 集成
  假设 一份缺 `{{TOOLS}}` 的自定义基线在交互面启动
  当 装配
  那么 告警进入 TUI 时间线的警告行，而不是依赖 stderr（alternate screen 会吞掉它）

场景: config --init-prompt 写出模板
  测试:
    过滤: test_config_init_prompt_writes_template
    过滤: test_config_init_prompt_refuses_overwrite
  层级: 集成
  假设 目标路径不存在 / 已存在一个文件
  当 执行 `shadow config --init-prompt`
  那么 前者写出与模板资产逐字节相同的文件；后者不覆盖并报错点名已有文件
