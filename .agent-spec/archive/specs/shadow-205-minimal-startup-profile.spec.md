spec: task
name: "极简模式启动剖面：--minimal 旗标 / StartupProfile 穿层 / 会话头标记 / 四模式与派生继承"
inherits: project
tags: [minimal-mode, startup-profile, cli, session, wiring, done]
depends: []
estimate: 1d
---

## 意图

为 shadow 引入极简模式的启动剖面骨架（对齐 CC `--bare`/`CLAUDE_CODE_SIMPLE`，
研究定案见 `doc/reference/cc-minimal-mode-research.md` §六）：`--minimal` 全局
旗标与 `SHADOW_MINIMAL=1` 环境变量（OR 语义）在 `dispatch` 入口收口折叠为
`StartupProfile{Full, Minimal}`，作为参数穿入全部共享装配函数——不复制 CC 的
全局 env 散布检查。本合约只做剖面：旗标/env 解析、装配穿层、会话头标记落盘与
resume/fork 继承还原、四模式（interactive/run/rpc/serve）可达、剖面可见性标记
（TUI 状态栏/WebUI 会话头）；prompt 与工具面（206）、发现面闸门（207）由后续
合约承接。

## 已定决策

- 旗标：`crates/shadow-cli/src/lib.rs` `Cli` 增 `#[arg(long, global = true)]
  minimal: bool`（沿 `debug` 旗标先例；`global = true` 使 run/rpc/serve 子命令
  全部可达）。`--` 分隔符之后的 argv 不参与判定（clap 解析天然满足）；用户
  prompt/参数文本中的 `--minimal` 字样不触发
- 环境变量：`SHADOW_MINIMAL=1` 与旗标 OR 语义；仅在 `dispatch` 入口收口读取
  一次折叠进 `StartupProfile`，装配点之外禁止任何 env 直查（结构守卫纪律：
  改装配层，不散布检查点）
- 剖面类型：`pub enum StartupProfile { Full, Minimal }` 定义于
  `crates/shadow-protocol`（与会话头 `startup_profile` 字段同源单源；core 消费
  bash 子进程 env 剥除、cli/tui/server 穿层均符合依赖方向——禁止定义于
  shadow-cli，core 反向依赖 cli 触红线）；dispatch 收口折叠后穿入
  `load_config` 链、`apply_project_instructions_with_globals`、`hooks_from_config`、
  `start_mcp_background_wiring`、`attach_lsp_faces`、serve `assemble_driver`
  （均在 shadow-cli）、shadow-core bash 工具 env 构造（`tooling/mod.rs`）
- 作用面 [2026-09-17 用户定夺]：四模式全部接受——interactive/run/rpc/serve；
  serve 实例的全部远程会话沿用其启动剖面（宽于 191 `debug` 的 serve 拒绝先例，
  serve 仍拒绝 `debug` 不变）
- 会话头标记：`shadow-protocol` 会话 JSONL meta 增 `startup_profile` 字段
  （serde default `"full"`）；`CURRENT_SESSION_VERSION` bump 一档 + shadow-contract
  快照与迁移钉补步（034 纪律）；旧版本会话 resume 读回 Full 不破
- resume 语义：会话头标记是剖面的唯一真源——resume 按标记还原，启动旗标仅在
  新建会话时生效；`--minimal` resume 一个 Full 会话按 Full 运行且不报错
- fork/派生继承 [2026-09-17 用户定夺，偏离 CC 阻断语义]：fork-at-zero 新会话
  （/clear //reset //new）与 193 rewind 分支继承父会话剖面标记，不阻断
  （shadow 无 CC 式会话复制功能，fork-at-zero 是内部延续）；极简无子代理派生
  （206 六核心件清单排除 task），不存在子代理继承面
- 子进程环境：bash 工具执行 env 构造剥除 `SHADOW_MINIMAL`（对齐 CC
  `ENV_VARS_TO_REMOVE`；嵌套 `shadow` 不因继承意外进入极简）
- Full 不变量：Full 剖面下装配输出与现状基线快照逐字节相同——系统提示词组合
  输出、工具清单、hooks 注册三面零 diff（守卫测试逐字节断言；快照由本合约
  实施提交先行固化）
- 实现期修订 [2026-09-17]：Allowed 清单补记 crates/shadow-rollout/**（create/fork
  的剖面参数与 fork 继承不变量的必经通路）与 crates/shadow-webui/assets/**
  （WebUI 标记 chip 的资产物理位置）；rpc 场景按 193 零持久化不变量修订断言面
  （rpc 无会话文件，剖面头面由 run/interactive/serve 承载）
- 实现期修订二 [2026-09-17] (205 评审修复轮)：剖面穿层收敛为「有消费者的面」——
  四入口签名、`store.create`/`fork` 头落盘、serve `assemble_driver`+`ServeHarness`
  +meta、TUI 状态栏、bash 子进程 env 剥除；组装层（`apply_project_instructions_with_globals`
  及 hooks/MCP/LSP/load_config 收口）**不设空置穿层参数**，其消费随 206/207
  与真实闸门同批落地；装配序保持「校验/组装（装载 lazy 去重集）→ 会话解析
  （种子+落盘）」，分类启动失败零会话文件残留
- 实现期修订三（205 评审修复轮）[2026-09-17]：非会话子命令（config / doctor /
  reload / audit / mcp）显式拒绝 `--minimal`（沿 `--debug` 的拒绝先例，exit 2
  点名旗标与模式），不静默吞旗标；serve 接受不变（NO_FLAGS_DEBUG 不含
  `--minimal`）；rpc 接受旗标（会话模式），拒绝清单不含
- 剖面可见性 [2026-09-17 用户定夺]：Minimal 会话在 TUI 状态栏与 WebUI 会话
  界面显示极简标记——TUI 走 `permission_mode` 同路（interactive 传入 TUI
  model，TUI 只渲染不决策，标记渲染紧邻 mode 段）；WebUI 经 serve driver
  会话 meta 透传显示于会话头；Full 剖面零标记（输出与现状逐字节相同）。
  CC 对照：CC bare 无任何模式指示（主要面向 headless `-p`），shadow 反其道
  显示——用户须知道命令面为何收窄
- 标记渲染修订（205 评审修复轮）[2026-09-17]：状态栏 minimal 标记为**最低
  优先级可降级段**——按实测宽度定价（前缀+标记+effort+分隔+硬地板 ≤ 终端宽
  才渲染），先于 contract-131/154 硬地板与 contract-182 effort 段让位；
  会话中 /resume 切换与启动装配同路重注入目标会话头剖面

## 边界

### Allowed Changes
- crates/shadow-cli/**
- crates/shadow-protocol/**
- crates/shadow-contract/**
- crates/shadow-core/src/tooling/mod.rs（仅剖面参数穿层：bash 子进程 env 剥除
  SHADOW_MINIMAL）
- crates/shadow-tui/**（仅状态栏 minimal 标记渲染面）
- crates/shadow-server/**（仅 WebUI 会话头 minimal 标记与 driver meta 透传）
- crates/shadow-rollout/**（create/fork 剖面通路，清单补记见已定决策修订条）
- crates/shadow-webui/assets/**（WebUI 标记资产，清单补记见已定决策修订条）
- specs/shadow-205-minimal-startup-profile.spec.md

### 禁止做
- 不在本合约实现任何发现面闸门（指令/记忆/skills/agents/hooks/MCP/LSP/Lua 的关闭行为
  属 207；[205 修订 2026-09-25 复审 F-16] keyring 来源已随评审 PR-1 退役——配置即装配
  报错，非闸门面，原列举随之移除）
- 不改 baseline.md、不新建 baseline-minimal.md、不改工具描述（206 职责）
- 不新增全局 env 扫描点（`SHADOW_MINIMAL` 只在 `dispatch` 收口读取一次）
- 不新增 CLI 子命令、不新增 shadow.toml 配置键
- 不改 serve WS 消息既有字段语义（WebUI minimal 标记经会话 meta additive
  字段透传，serde default 旧客户端兼容——204 v18 同纪律）

## 排除范围

- prompt 资产与工具面（206）
- 发现面/预取/压缩重组沿用闸门（207；[205 修订 2026-09-25 复审 F-16] keyring 已退役，
  207 的 keyring 面收敛为「配置该来源显式报错」）
- 显式放行旗标：`--add-dir`/`--mcp-config`/`--agents` 等价物不新设
  [2026-09-17 D3 用户定夺——shadow 现有 CLI 无任何 CC 式显式放行承载物，
  极简显式输入 = 用户 prompt + 既有旗标（resume/-c/no_approve/debug 照常）]
- SDK crate（shadow-sdk）独立 API 面变更（rpc 路径经 run 共享工厂自然获得剖面，
  SDK 直连 API 的显式剖面参数留待后续批次）
- resume 会话选择器列表的剖面列（选择器仍按现状显示，仅会话进入后的状态栏
  显示标记；列表列可后补）

## 完成条件

场景: --minimal 旗标折叠为 Minimal 剖面
  测试:
    过滤: test_minimal_flag_folds_to_startup_profile
    层级: 单元
  假设 `Cli` 解析到 --minimal 旗标
  当 dispatch 折叠启动剖面
  那么 产出 StartupProfile::Minimal 且共享装配函数收到 Minimal

场景: SHADOW_MINIMAL 环境变量等价
  测试:
    过滤: test_shadow_minimal_env_folds_to_startup_profile
    层级: 单元
  假设 进程环境含 SHADOW_MINIMAL=1 且命令行无 --minimal
  当 dispatch 折叠启动剖面
  那么 产出 StartupProfile::Minimal

场景: 旗标与环境变量 OR 语义
  测试:
    过滤: test_minimal_flag_and_env_are_or_semantics
    层级: 单元
  假设 四组启动形态分别仅旗标、仅环境变量、两者皆有、两者皆无
  当 dispatch 逐组折叠
  那么 前三组产出 Minimal 且最后一组产出 Full

场景: prompt 文本中的 --minimal 字样不触发
  测试:
    过滤: test_minimal_literal_in_prompt_does_not_trigger
    层级: 单元
  假设 run 子命令 prompt 文本含 "--minimal" 字样且命令行无该旗标、环境无该变量
  当 dispatch 折叠启动剖面
  那么 产出 StartupProfile::Full

场景: 会话头标记落盘
  测试:
    过滤: test_minimal_session_header_records_profile
    层级: 单元
  假设 以 Minimal 剖面（startup_profile="minimal"）新建会话
  当 会话 JSONL meta 落盘
  那么 startup_profile 字段值为 "minimal"

场景: 旧版本会话 resume 读回 Full 不破
  测试:
    过滤: test_resume_legacy_session_without_profile_field_is_full
    层级: 单元
  假设 一份缺 startup_profile 字段的旧版本会话 JSONL
  当 resume 还原
  那么 剖面为 Full 且会话可继续回放

场景: resume 按会话头标记还原
  测试:
    过滤: test_resume_profile_follows_session_header_not_flag
    层级: 单元
  假设 一份 startup_profile 为 "full" 的会话且本次启动携带 --minimal
  当 resume 还原
  那么 剖面为 Full 且进程零错误退出码零警告

场景: resume 种子落在组装装载去重集之后
  测试:
    过滤: test_resume_seed_lands_after_assembly_arms_lazy_dedup
    层级: 单元
  假设 受信项目会话含 LazyInstructionInjected 事件
  当 组装（apply_memory_instructions 装载 lazy 去重集）先于 resolve_session 种子
  那么 lazy_injected_count 为 1（种子进入已装载去重集，wire 前缀不因重复注入漂移）

场景: 分类启动失败零会话文件残留
  测试:
    过滤: test_run_classified_startup_failure_leaves_no_session_file
    层级: 集成
  假设 全局层配置含 memory.extract_every_n_turns = 0 的误配
  当 shadow run 以 fixture 启动
  那么 exit 2 且 .shadow/sessions 无任何会话文件（装配校验先于会话解析落盘，`store.create` 在校验通过后执行）

场景: fork-at-zero 继承剖面
  测试:
    过滤: test_fork_at_zero_inherits_profile
    层级: 单元
  假设 Minimal 剖面（startup_profile="minimal"）会话内执行 /clear
  当 新会话文件创建
  那么 新会话头 startup_profile 仍为 "minimal"

场景: fork 头解析单源坏词响报
  测试:
    过滤: test_fork_refuses_corrupt_parent_profile_loudly
    层级: 单元
  假设 父会话头 startup_profile 词 serde 不可分类
  当 fork 继承剖面
  那么 响报 Corrupt 且不静默落 Full（resume 同文件同拒，fork 与 resume 走同一严格头解析器；缺键旧头按 serde default 读 Full）

场景: bash 子进程环境剥除 SHADOW_MINIMAL
  测试:
    过滤: test_bash_child_env_strips_shadow_minimal
    层级: 单元
  假设 Minimal 会话进程环境含 SHADOW_MINIMAL=1
  当 bash 工具构造子进程 env
  那么 子进程 env 不含 SHADOW_MINIMAL 且其余继承项不变

场景: interactive 模式作用面以 Minimal 剖面装配
  测试:
    过滤: test_minimal_interactive_assembles_with_profile
    层级: 集成
  假设 shadow --minimal 以 startup_profile="minimal" 剖面启动 interactive TUI
  当 会话装配完成
  那么 共享装配函数收到 Minimal 且会话头 startup_profile 为 "minimal"

场景: run 以 Minimal 剖面装配
  测试:
    过滤: test_minimal_run_assembles_with_profile
    层级: 集成
  假设 shadow run --minimal "任务" 以 startup_profile="minimal" 剖面启动
  当 headless 会话装配完成
  那么 共享工厂收到 Minimal 且会话头 startup_profile 为 "minimal"

场景: rpc 以 Minimal 剖面折叠
  测试:
    过滤: test_minimal_rpc_folds_with_zero_persistence
    层级: 单元
  假设 shadow rpc --minimal 以 startup_profile="minimal" 剖面启动
  当 dispatch 折叠启动剖面
  那么 Minimal 折叠到达 rpc 调用且 rpc 不持久化任何会话文件（193 既有不变量；2026-09-17 实现期修订二：rpc 无会话文件故无头面，亦无空置穿层参数，组装层消费随 206/207 落地）

场景: 非会话子命令拒绝 --minimal
  测试:
    过滤: test_minimal_flag_rejected_on_non_session_modes
    层级: 集成
  假设 shadow doctor --minimal 启动
  当 dispatch 校验全局旗标
  那么 exit 2 且诊断点名 --minimal 与 doctor 模式（--debug 拒绝先例；config/doctor/reload/audit/mcp 同清单，serve 清单不含 --minimal 照常接受）

场景: serve 以 Minimal 剖面装配
  测试:
    过滤: test_serve_assembles_with_minimal_profile
    层级: 集成
  假设 shadow serve 以 Minimal 剖面（startup_profile="minimal"）启动
  当 驱动装配完成
  那么 assemble_driver 收到 Minimal 且该实例派生的会话头 startup_profile 为 "minimal"
  并且 `debug` 旗标在 serve 下仍被拒绝的既有先例不变

场景: TUI 状态栏显示极简标记
  测试:
    过滤: test_minimal_tui_status_bar_shows_marker
    层级: 单元
  假设 Minimal 剖面 interactive 会话启动
  当 状态栏渲染完成
  那么 minimal 标记紧邻 permission mode 段显示且 Full 剖面同位置零标记

场景: 状态栏 minimal 标记让位阶梯已退役（212 接管）
  测试:
    过滤: test_footer_minimal_marker_always_visible
    层级: 单元
  假设 30 列终端与满窗 ctx 的 Minimal 会话（contract-131 最宽紧凑地板 17 列之下由 212
    原子换行接管）
  当 状态栏渲染完成
  那么 minimal 标记恒显不让位（整段换行、model+ctx 保持完整）
    （[205 修订 2026-09-25 复审] 原场景「先于硬地板让位」钉的是合约 212 已退役的
    205 让位阶梯，其选择器 `test_minimal_marker_yields_to_hard_floor_at_narrow_width`
    从未落地全仓零匹配——归真为 212 的反行为钉定测试；重引入让位即违 212）

场景: 会话中 resume 切换重注入剖面标记
  测试:
    过滤: test_resume_switch_repoints_profile_marker
    层级: 单元
  假设 Full 启动的 TUI 中切换到 minimal 头会话
  当 resume_into_session 完成种子
  那么 model.startup_profile 重指向目标会话头剖面（标记与会话实况一致）

场景: WebUI 会话界面显示极简标记
  测试:
    过滤: test_minimal_webui_shows_marker
    层级: 集成
  假设 shadow serve --minimal 且客户端打开 WebUI 会话
  当 会话界面渲染完成
  那么 会话头显示 minimal 标记且 Full 剖面 serve 同位置零标记

场景: Full 剖面装配输出逐字节不变
  测试:
    过滤: test_full_profile_assembly_is_byte_identical
    层级: 单元
  假设 同一项目夹具以 Full 剖面装配
  当 对比系统提示词组合输出、工具清单、hooks 注册三面与现状基线快照
  那么 三面均逐字节相同
  <!-- lint-ack: verification-metadata-suggestion — 纯内存装配函数 golden 对比，替身不适用 -->
<!-- lint-ack: bdd-rule-grouping — 平铺场景结构与 202-204 既有合约一致，剖面行为无需 Rule 提升面 -->
