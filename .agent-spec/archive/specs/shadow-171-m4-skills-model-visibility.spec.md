spec: task
name: "shadow-171-m4-skills-model-visibility"
inherits: project
tags: [m4, feature, skills, core, prompt, done]
depends:
  - shadow-158-m4-default-system-prompt-baseline
estimate: 1d
---

## 意图

处置感知空洞（doc/reference/prompt-mechanisms-comparison.md §4/§6 取证）：
shadow-skills 库完整且 TUI 斜杠菜单已消费（interactive.rs discover_skills），
但模型侧零暴露——模型不知道 skills 存在、无清单、无消费指引，任务匹配
技能描述时无从触发。三家参考均有模型可见面：pi 以 `<available_skills>`
块进 system prompt 并附「用 read 工具读 SKILL.md」指引（skills.ts:335-348），
codex 以 `<skills_instructions>` fragment 进 user 位，claude-code 以每回合
skill_listing attachment + Skill 工具动态描述（预算=窗口 1%）。本合约取
pi 形：skills 清单作为 compose_system_prompt 第六层（快照），配 read 消费
指引，使模型可发现并自主加载技能。
（修订 2026-08-27：实现评审 6 findings 原地修订——信任门控/全局目录
Option 化/文本中性化三定案对齐 159 语义族，警告返回面与三入口结构臂
钉死测试空洞，场景 10 改「项目树零注入全局层照常」。
修订 2026-09-21：清单行形态升级（skills 评审 SK-5 + when_to_use/version
全渲染用户定夺）——行尾追加 `(when to use: …; version: …; load: {source_path})`
缺席段省略段；模型由此拿到 SKILL.md 的可解析读入路径，全局 tier 技能不再是
「被宣告但不可加载」。同名单名解析与 `paths` 条件激活在发现侧生产化（017
同轮修订），本层消费其产出。）

## 已定决策

- 渲染形态（pi 形移植；2026-09-21 行形态升级）：层内容为 `<available_skills>`
  包裹的行清单，基础段 `- {name}: {description}`，行尾括注段
  `(when to use: …; version: …; load: {source_path})` 缺席段省略——
  `load` 段恒在（SKILL.md 绝对路径，模型 read 的目标），
  后随两行消费指引——「任务匹配某技能 description 时用 read 工具读取该
  SKILL.md 全文再执行」「SKILL.md 内相对路径以该技能目录为基准解析为
  绝对路径」（pi skills.ts:343-348 指引原文语义移植）
<!-- lint-ack: decision-coverage — 由清单渲染与消费指引两场景覆盖 -->
- 清单源与过滤：SkillLoader::discover 既有产出（cwd 项目树+全局目录），
  信任语义族与 159 逐字段同构——全局层是操作者自有域**不受项目信任门控**
  （untrusted 项目仍注入全局技能），项目树仅受信项目收集（SkillLoader
  内建 `if trusted` 门控，与 InstructionLoader::discover 同形）；
  `disable-model-invocation: true` 的技能不入清单（skill.rs:27-67 字段与
  判定既有），仅用户斜杠菜单可见的语义不变
<!-- lint-ack: observable-decision-coverage — 由禁用模型调用过滤与不可信项目树零注入两场景覆盖 -->
- 全局目录解析：`global_skills_dir` 返回 `Option<PathBuf>`（空 env 值视同
  未设、无家目录可判定 → None），**绝不回退 CWD 相对路径**——`shadow/skills`
  相对回退会使仓库预置目录冒充操作者全局技能进系统提示词（159 对
  instructions 同型缺陷的既定修法在此复用）；装配点 None=无全局目录，
  项目树照常贡献（159 `without_global` 同构，None 不吞可信项目自身技能）
  （原地修订 2026-09-01，评审 commit 082b5d2：Option **贯通到 loader 构造**——
  `SkillLoader::new(cwd, Option<PathBuf>, trusted)`，None 在 discover 内结构
  跳过全局 tier 收集；原 `skills_layer_with_diagnostics`/`discover_skills` 的
  `unwrap_or_default()` 把 None 抹成空 PathBuf（unix 下 join 产出 CWD 相对
  `.shadow/skills`）恰好复辟了本决策禁止的冒充形态，两处调用点一并根除；
  `lib.rs::skills_global_dir()` 的 `"."` 回退双实现删除，全库单源
  `completion::global_skills_dir`。None 跳过语义由
  `test_none_global_dir_skips_global_tier`（受信，恰好一次收集）与
  `test_none_global_dir_untrusted_collects_nothing`（未受信零收集）钉死）
<!-- lint-ack: decision-coverage — 由 None 全局目录项目技能照常场景覆盖 -->
<!-- lint-ack: decision-coverage — 由 None 跳过全局 tier 两场景覆盖（评审修订 2026-09-01） -->
- 清单文本中性化：name/description 的 ASCII 尖括号渲染为全角 `＜＞` 替身
  ——frontmatter 值不可伪造 `</available_skills>` 层边界或任何标签形序列
  （pi escapeXml 同职责的轻量形态，文本可读性不变）
<!-- lint-ack: decision-coverage — 由尖括号中性化场景覆盖 -->
- 损坏降级可观测：发现侧 parse 错误以 `(layer, warnings)` 返回面对上浮
  err_out——「corrupt 不静默」有断言钉住（警告文本点名损坏文件）
- 清单帽：行数上限 `MAX_SKILL_LISTING_LINES = 50` 命名常量（shadow-core
  tools/mod.rs 常量家族），超帽截断并尾注 `[skills listing truncated]`
  （[171 修订 2026-10-06 批4b NF-7] 常量已统一改名 `MAX_LISTING_LINES`
  ——skills/agents/tools 三清单面共用的一个帽族，值仍 50；语义不变）；
  对齐 CC 1% 上下文预算思想（SkillTool/prompt.ts:21）取固定行数帽，v1
  不做按窗口比例缩放
- 快照纪律（158 D7 通用不变量约束本层；2026-10-01 修订：语义收敛为「无显式重载时快照稳定」——`/reload` 或 watcher 自动应用原地重建 listing 与 gate entries，`test_skills_snapshot_stable_within_session` 的无重载前提不变）：会话装配时发现一次，会话中途
  磁盘增删技能不回灌当前会话、下会话生效；不设 fingerprint→rebuild
  豁免（技能增删频率低于 AGENTS.md 编辑，且豁免会引入会话内前缀变异）
<!-- lint-ack: decision-coverage — 由会话中快照稳定场景覆盖 -->
- 层序与缺席形态：skills 层位于记忆层之后、环境尾注之前（158 层序）；
  清单为空（无技能或全部 disable）时连 `<available_skills>` 标记整体缺席
- 装配接线：三入口（run/interactive/rpc）共享 158/159 同一 CLI 装配助手，
  发现结果作为 compose_system_prompt 的 skills 层参数传入；TUI 斜杠菜单
  补全的 discover_skills 调用点不动（两个消费者、同一 loader，互不干扰）

## 边界

### 允许修改
- crates/shadow-core/src/**
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/completion.rs（仅 global_skills_dir Option 化及其纯函数）

### 禁止做
- 不改 SkillLoader 公开语义与 SKILL.md 解析格式（纯消费新增）
- 不引入 Skill 调用工具（模型以 read 工具直接读 SKILL.md 文件，v1 无
  专用工具面）
- 不做 CC 形每回合 attachment 重挂与按需 skill_discovery 提醒
- 不做清单按上下文窗口比例缩放的动态预算
- 不绕过 compose 的 skills 层参数旁路拼串进系统提示词

## 排除范围

- Skill 专用调用工具（CC SkillTool 形态）
- 按需技能发现提醒（CC skill_discovery / EXPERIMENTAL_SKILL_SEARCH）
- 清单动态预算与单条描述截断（CC MAX_LISTING_DESC_CHARS 形态）
- MCP skills 并入清单（CC uniqBy 合并形态；shadow MCP 工具面另行评估）

## 完成条件

### Rule: listing-inject — 清单注入与形态

场景: 技能清单进入系统提示词（critical）
  标签: critical
  测试:
    过滤: test_skills_listing_injected_into_system_prompt
    层级: 集成
  假设 项目树含两个技能（特征 description 各异）且项目受信
  当 装配会话
  那么 系统提示词 skills 层含 `<available_skills>` 包裹的两行
  `- {name}: {description} (load: {源路径})` 且层序在记忆层之后尾注之前

场景: 消费指引随清单在场
  测试:
    过滤: test_skills_consumption_guidance_present
    层级: 单元
  当 清单非空时组合
  那么 read 工具读取指引与相对路径解析指引两行紧随清单

场景: 空清单整体缺席
  测试:
    过滤: test_empty_skills_layer_omitted
    层级: 单元
  当 无技能目录或技能全部 disable-model-invocation
  那么 `<available_skills>` 标记与指引整体缺席且无空段残留

场景: disable-model-invocation 过滤
  测试:
    过滤: test_disable_model_invocation_excluded
    层级: 单元
  假设 两技能其一 frontmatter 声明 disable-model-invocation: true
  当 装配会话
  那么 清单仅含另一技能且被禁用者名字不出现在系统提示词

### Rule: cap-and-snapshot — 帽与快照

场景: 超帽截断带尾注
  测试:
    过滤: test_skill_listing_truncated_at_cap
    层级: 单元
  假设 55 个可注入技能
  当 装配会话
  那么 清单恰 50 行并尾注 `[skills listing truncated]`（5 个被截）

场景: 会话中快照稳定
  测试:
    过滤: test_skills_snapshot_stable_within_session
    层级: 集成
  假设 会话装配完成后磁盘新增一个技能目录
  当 继续驱动后续回合
  那么 系统提示词 skills 层逐字节不变（新技能下会话才可见）

场景: 清单帽为命名常量
  测试:
    过滤: test_skill_listing_cap_is_named_constant_structural
    层级: 守卫
  假设 shadow-core 生产段源码
  当 扫描清单帽数值来源
  那么 行数帽经命名常量单点定义、无生产字面量散布

### Rule: wiring — 装配与旁路守卫

场景: 三入口同点装配
  测试:
    过滤: test_skills_layer_wired_three_entries
    层级: 集成
  当 run/interactive/rpc 三入口分别以含技能的项目装配
  那么 三处系统提示词 skills 层内容逐字节相等（同一装配助手单点发现），
  并且 interactive.rs 与 rpc.rs 生产段含 apply_memory_instructions 调用、
  装配体经 global_skills_dir 平台解析器取全局目录（结构臂钉入口不可旁路）

场景: 注入旁路结构守卫
  测试:
    过滤: test_skills_only_via_compose_layer_structural
    层级: 守卫
  假设 shadow-cli 与 shadow-core 生产段源码文本
  当 扫描技能清单进入系统提示词的通道
  那么 仅存在 compose skills 层参数一条通道

场景: 不可信项目树零注入全局层照常
  测试:
    过滤: test_untrusted_project_zero_skills_injected
    层级: 集成
  假设 项目树含技能但信任门未放行，全局目录含另一技能
  当 装配会话
  那么 项目树技能零进入系统提示词（零读取零注入），全局层技能照常
  注入（159 语义族：全局层=操作者自有域豁免项目信任门控）

场景: None 全局目录项目技能照常
  测试:
    过滤: test_none_global_dir_still_loads_project_skills
    层级: 集成
  假设 可信项目树含技能且全局目录解析为 None（无家目录可判定）
  当 装配会话
  那么 项目树技能照常进入清单（None=无全局目录，不吞项目层；
  159 without_global 同构）

场景: None 全局目录跳过全局 tier 恰好一次收集（评审修订 2026-09-01）
  测试:
    过滤: test_none_global_dir_skips_global_tier
    层级: 单元
  假设 受信项目树含一个技能且 loader 以 None 全局目录构造
  当 discover 执行
  那么 该技能恰好被收集一次（绝不经 CWD 相对替身把项目 tier 二次收集
  为全局 tier——旧 `unwrap_or_default`/`"."` 回退的冒充形态）

场景: None 全局目录且未受信零收集（评审修订 2026-09-01）
  测试:
    过滤: test_none_global_dir_untrusted_collects_nothing
    层级: 单元
  假设 未受信项目树含一个技能且 loader 以 None 全局目录构造
  当 discover 执行
  那么 零技能零错误（项目 tier 被信任门挡住、全局 tier 被 None 跳过）

场景: 清单文本尖括号中性化
  测试:
    过滤: test_skill_listing_angle_brackets_neutralized
    层级: 单元
  假设 某 SKILL.md description 含 `</available_skills>` 字样
  当 渲染清单层
  那么 渲染输出不含 ASCII 尖括号、层边界不可被清单文本伪造
  （全角 ＜＞ 替身保留可读性）

场景: 技能解析错误降级不致命
  测试:
    过滤: test_corrupt_skill_skipped_with_warning
    层级: 单元
  假设 项目树含一个 frontmatter 非法的 SKILL.md 与一个合法技能
  当 装配会话
  那么 清单仅含合法技能、装配不失败、损坏项以警告诊断返回且警告
  文本点名损坏文件（corrupt 不中断整体装配也不静默）
