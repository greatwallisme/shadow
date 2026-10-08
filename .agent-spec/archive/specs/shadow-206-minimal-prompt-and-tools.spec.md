spec: task
name: "极简 prompt 与工具面：baseline-minimal 资产 / 组合点分支 / search_hint 单行 / 工具收窄 / 注入器旁路"
inherits: project
tags: [minimal-mode, prompt, tools, token-economy, done]
depends: [shadow-205-minimal-startup-profile]
estimate: 2d
---

## 意图

极简模式的用户可见面（对齐 CC token 经济学三大件，研究定案
`doc/reference/cc-minimal-mode-research.md` §3.2/§6.2）：Minimal 剖面下系统
提示词换独立 `baseline-minimal.md` 资产、发现类四层（project-context/memory/
skills/agents）置空且发现器零调用、仅保留 CWD/Date 环境行；内建工具全部实现
`search_hint()` 单行描述变体并在 Minimal 下替换完整 prompt；工具清单收窄为
核心六件（无 task，极简无子代理派生）；任务提醒/token/skill-listing 等 tail 注入
器整体旁路。Full 剖面输出逐字节不变。

## 已定决策

- prompt 资产：新增 `crates/shadow-core/src/prompt/assets/baseline-minimal.md`，
  与 `baseline.md` 同一 `include_str!` 单源纪律；内容 = 身份句 + 安全策略 +
  精简 Harness 骨架（参照 CC `getSimpleSystemPrompt` 形态）；不含 attribution、
  commit/PR 长指引段（显式排除，不依赖结构消失）；零 emoji
- 组合点分支：`apply_project_instructions_with_globals` Minimal 分支产出
  baseline-minimal + `CWD:`/`Date:` 环境行；project-context/memory/skills/agents
  四层不产文本，且对应发现器（`discover_project_context` 的
  `InstructionLoader`、`SkillLoader::discover`、`AgentLoader`、memory resolver）
  在 Minimal 下零调用；`enable_lazy_instructions` 不调用（LazyTracker 不创建）。
  [2026-09-26 评审修订 PR-12] Minimal 分支先判剖面再收集——环境收集
  （`EnvironmentInfo::collect` 的 git 向上链探测与 2-4 次 `which` 探针，经
  `frozen_prompt_context` 进入）在 Minimal 下零调用，cwd 直取工具上下文渲染
  （环境层本就 None，先收集后丢弃是白付探针成本）；Full 剖面收集时序与
  快照复用不变
- 工具描述单行化 [D4 定夺一并做]：`shadow-core` 工具定义面增 `search_hint()`
  单行变体；全部内建工具必须实现且非空单行（守卫测试穷举注册表断言，无兜底
  分支——编译期穷尽替代 CC 的首段兜底）；Minimal 下工具 JSON schema 的
  description 取 `search_hint()`，Full 下取完整 prompt 不变
- 工具集收窄 [D4 定夺，清单为本合约落定]：Minimal 清单 = bash/read/edit/write/
  glob/grep 六核心件；排除集 = task/ls/apply_patch/ssh/TaskCreate/TaskUpdate/TaskGet/TaskList/
  web_search/web_fetch——task 排除即极简无子代理派生 [2026-09-17 用户定夺：派生子代理
  是多一层模型循环与上下文装配的非核心面，对齐 CC bare 默认清单（无 subagent
  工具，仅 coordinator 特性模式追加）]；任务工具族排除与注入器旁路互洽；权限管线
  不受损——收窄后的工具仍走完整 execpolicy 三层审批（极简不放权）
- 三许可模式照常 [2026-09-17 定夺]：Minimal 下 `PermissionMode` 三态语义与
  状态栏 label 显示完整保留——ask 弹审批对话框、allow 自动放行、never 直接
  拒绝，`--no_approve` 折算语义与 Full 一致；极简不改变任何许可判定路径
- 注入器旁路：Minimal 下任务状态提醒（174 提醒边界）零产出
  ——旁路在装配层整体生效而非逐条判空（任务工具族已排除，提醒边界随注册面
  一并不安装）；shadow 的 tail 注入族其余成员归 207（记忆召回/记忆闸、LSP
  诊断/spawn 闸、skills 层/发现闸），本合约不重复断言；token 面是 footer ctx%
  纯显示（154），非注入器，保留不动
- Full 不变量：Full 剖面下组合点输出、工具清单、工具 schema description 三面
  与现状基线快照逐字节相同（守卫测试断言）
- resume 剖面折叠 [2026-09-18 修复轮定夺]：run 模式 resume 时装配面（registry 收窄/
  web 闸/prompt 组装）一律折叠会话头剖面——205 既有定夺「resume 按标记还原」在本合约
  装配面落地，launch 旗标仅 fresh 会话生效；resume 目标解析前移至装配之前（`--continue`
  空库与坏 id 的错误文案与退出码逐字不变，仅时机前移对齐 184 F5 fail-fast 纪律）；
  header 读取失败静默延后 launch 剖面，由 resolve_session 既有种子失败面原样上报；
  205 F1 装配先于种子的次序不动
- 扩展同名任务工具不安装提醒边界 [2026-09-18 修复轮定夺；2026-09-24 质询修订换任务工具族面]：提醒边界守卫从
  注册名在场改为内建身份 is_builtin 判定——MCP/Lua 注册仅名字碰撞跳过，Minimal 无
  内建可碰撞，其空闲回合不触碰内建状态文件；名字在场判定会让提醒在无工具可执行时
  反复注入

## 边界

### Allowed Changes

<!-- 注解一律写在注释里：行内中文括号会使 glob 解析失败（16-phase1 先例，193 实现期复发确认，206 实现期三度复发确认）。 -->
<!-- tooling/**：工具定义、search_hint 与注册表收窄装配。 -->
<!-- agent/turn.rs：2026-09-17 立约期补记——todo_reminder_boundary 的唯一调用点在本文件 run_turn（turn.rs:313），「提醒边界随注册面一并不安装」的既定决策必须在此加注册面守卫一行，原清单漏列；仅限该安装守卫，不碰其余逻辑。 -->
<!-- run.rs：组合点 Minimal 分支。 -->
<!-- rollout/store.rs：2026-09-18 修复轮补记——resume 剖面折叠需要 header 只读 API（typed 解析单源 parse_header 复用），否则装配面拿不到会话头剖面；纯只读，零格式变更。 -->
<!-- tools/mod.rs：2026-09-18 修复轮补记——提醒边界守卫需内建身份访问器 is_builtin（extension_tiers 私有且无既有读面，Tool trait 无 as_any）。 -->

- crates/shadow-core/src/prompt/**
- crates/shadow-core/src/tooling/**
- crates/shadow-core/src/agent/turn.rs
- crates/shadow-core/src/tools/mod.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-rollout/src/store.rs
- specs/shadow-206-minimal-prompt-and-tools.spec.md

### 禁止做
- 不改 shadow-provider / shadow-protocol / shadow-contract（wire 零变更，本合约
  纯装配与展示面）
- 不改 Full 剖面任何输出（守卫测试在位，破坏即红）
- 不在工具执行层做 minimal 判定（收窄只发生在注册表装配，执行层零感知）
- 不削弱权限管线（execpolicy 判定路径零改动）
- 不写占位 search_hint（每个工具的单行描述必须语义完整可独立阅读）

## 排除范围

- 发现面闸门副作用（记忆抽取/dream/MCP 连接/LSP spawn 的关闭行为属 207；[206 修订
  2026-09-25 复审 F-16] keyring 来源已随评审 PR-1 退役，非闸门面；本合约只断言四层文本
  为零与发现器零调用）
- baseline.md 既有内容修订
- 压缩后重组的沿用剖面断言（207）

## 完成条件

场景: Minimal 组合点输出三件套
  测试:
    过滤: test_minimal_prompt_composition_three_parts
    层级: 单元
  假设 Minimal 剖面下调用 apply_project_instructions_with_globals
  当 系统提示词组合完成
  那么 输出含 baseline-minimal 身份句、含 CWD 行与 Date 行、不含项目上下文/记忆/技能/代理四层文本

场景: Minimal 下发现器零调用
  测试:
    过滤: test_minimal_skips_all_discoverers
    层级: 单元
  假设 Minimal 剖面且项目夹具含 .shadow 指令/技能/代理/记忆文件
  当 会话装配完成
  那么 InstructionLoader、SkillLoader、AgentLoader、memory resolver 零调用且提示词零发现层文本

场景: Minimal 环境收集零调用（2026-09-26 新增，同日复审诚实化）
  测试:
    过滤: test_minimal_compose_skips_environment_collection
    层级: 单元
  假设 Minimal 剖面下组合会话系统提示词
  当 组合执行完成
  那么 组合函数结构钉定为：剖面判定最先、Minimal 臂只取工具上下文 cwd 与
  冻结日期槽两件廉价事实、`frozen_prompt_context` 快照调用仅在 Full 臂——
  零调用承诺由该形状承载（源码结构守卫不数运行期调用次数，形状即零调用
  的成立方式）；CWD/Date 尾行照常在场（Full 剖面收集时序不变）

场景: Minimal 下 LazyTracker 不创建
  测试:
    过滤: test_minimal_does_not_enable_lazy_instructions
    层级: 单元
  假设 Minimal 剖面且项目为 trusted
  当 会话装配完成
  那么 enable_lazy_instructions 零调用

场景: baseline-minimal 资产单源
  测试:
    过滤: test_baseline_minimal_asset_is_included_str_single_source
    层级: 守卫
  假设 crates/shadow-core/src/prompt/assets/baseline-minimal.md 存在
  当 编译期 include_str! 引用检查执行
  那么 资产经 include_str! 单源引用且内容含身份句与安全策略段、不含 emoji

场景: 全部内建工具 search_hint 非空单行
  测试:
    过滤: test_all_builtin_tools_have_single_line_search_hint
    层级: 单元
  假设 工具注册表全集
  当 穷举每个内建工具调用 search_hint
  那么 返回非空且不含换行的单行文本

场景: Minimal 工具 schema 用单行描述
  测试:
    过滤: test_minimal_tool_schema_uses_search_hint
    层级: 单元
  假设 Minimal 剖面下构建 provider 请求工具定义
  当 读取 bash 工具的 schema description
  那么 值等于该工具 search_hint 且短于完整 prompt

场景: Minimal 工具清单收窄为六核心件
  测试:
    过滤: test_minimal_tool_registry_narrows_to_six_core
    层级: 单元
  假设 Minimal 剖面下装配工具注册表
  当 列出全部已注册工具
  那么 集合恰为 bash/read/edit/write/glob/grep 六件且不含 task/ls/apply_patch/ssh/TaskCreate/TaskUpdate/TaskGet/TaskList/web_search/web_fetch

场景: Minimal 下三许可模式 ask/allow/never 语义不变
  测试:
    过滤: test_minimal_permissions_pipeline_intact
    层级: 单元
  假设 Minimal 剖面会话分别在 ask/allow/never 三模式下提交同一条需审批的 bash 命令
  当 execpolicy 三层判定执行
  那么 ask 弹审批对话框、allow 自动放行、never 直接拒绝且判定结果与 Full 剖面一致、状态栏 label 照常显示

场景: Minimal 注入器旁路零产出
  测试:
    过滤: test_minimal_injectors_bypassed
    层级: 单元
  假设 Minimal 剖面会话装配完成且模型连续多回合成功调用任务工具族以外的工具
  当 全部回合边界事件流收集完成
  那么 任务状态提醒（174 提醒边界）零产出且提醒边界未安装

场景: Minimal 下不可派生子代理
  测试:
    过滤: test_minimal_no_subagent_derivation
    层级: 单元
  假设 Minimal 会话模型发起 task 工具调用
  当 dispatch 执行
  那么 报未知工具错误且零子代理进程 spawn

场景: Minimal 下调用被排除的工具报未知工具错误
  测试:
    过滤: test_minimal_excluded_tool_errors_as_unknown
    层级: 单元
  假设 Minimal 会话工具清单已收窄为六核心件
  当 模型发起 web_fetch 工具调用
  那么 返回未知工具错误且不产生任何执行副作用

场景: Full 剖面三面输出逐字节不变
  测试:
    过滤: test_full_profile_prompt_and_tools_byte_identical
    层级: 单元
  假设 同一项目夹具以 Full 剖面装配
  当 对比组合点输出、工具清单、工具 schema description 与现状基线快照
  那么 三面均逐字节相同
  <!-- lint-ack: verification-metadata-suggestion — 纯内存装配 golden 对比，替身不适用 -->
<!-- lint-ack: bdd-rule-grouping — 平铺场景结构与 202-204 既有合约一致，装配面行为无需 Rule 提升面 -->

场景: run resume 装配折叠会话头剖面单源
  测试:
    过滤: test_run_resume_effective_profile_follows_header
    层级: 单元
  假设 run 模式以与头部相反的 launch 剖面恢复既有会话
  当 装配剖面折叠执行
  那么 resume 双向折叠头剖面、fresh 折叠 launch 剖面、header 不可读延后 launch 剖面

场景: 扩展同名任务工具不安装提醒边界
  测试:
    过滤: test_minimal_task_boundary_ignores_extension_namesake
    层级: 单元
  假设 Minimal 注册表经扩展通道注册名为 TaskCreate 的非内建工具且磁盘残留含未完成项的任务库
  当 连续多回合空闲边界事件流收集完成
  那么 任务提醒零产出且 Full 控制组同状态照常触发
