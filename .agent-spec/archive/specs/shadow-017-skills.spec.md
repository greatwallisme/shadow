spec: task
name: "shadow-017-skills"
inherits: project
tags: [m2, skills, agent-skills, done]
depends: [shadow-002-core-loop, shadow-015-lua-runtime]
estimate: 4d
satisfies: [REQ-SHADOW-012]
---
## 意图

实现 Agent Skills 规范：SKILL.md + frontmatter + 发现（同名解析与条件激活）+
静态清单层 + 双门控。skills 清单作为 `compose_system_prompt` 的快照层进静态
system prompt（171 定案 pi 形）。原地修订 2026-09-21（评审 shadow-skills SK-1~SK-10
处置）：原「`skill_listing` 附件注入 user 轮 + `sentSkillNames` 去重」设计与 171
静态层直接相反且整块零生产消费者，死代码增量注入类型一并删除；同名解析、
条件激活、路径线索补进生产路径。同日复审修复轮（1c1f8d7 findings 处置）：
激活过滤先于同名去重（未激活条件影子不锁全局）、走树 hidden 点路径不作证据
盲区（`.git` 剪枝）、单 `*` 锁单目录分量 + 无效 glob 拒绝于解析、未受信
scoped skill 逐个点名诊断、未受信跳过提示单源 `untrusted_skip_diagnostic`。

## 已定决策

- 格式：`.shadow/skills/<name>/SKILL.md`，frontmatter 字段封闭集 `name` /
  `description` / `when_to_use` / `version` / `allowed-tools` / `paths` /
  `user-invocable` / `disable-model-invocation`（未知键静默忽略；
  2026-09-22 修订：多词键均收中横线/下划线双拼写，`when_to_use` 双拼写并存
  按文档序首现胜出，其余键维持后写覆盖）
- 发现：项目级 `.shadow/skills/`（cwd 到 git root）+ 全局 `~/.shadow/skills/`
- git root 探测单源（2026-09-03 评审定夺）：`.git` 向上链探测统一经
  shadow-protocol 导出 `git_repository_root` 引用（158 环境块同源），
  本 crate 私有 walk-up 副本收敛删除
- 同名解析在生产发现路径（2026-09-21 修订；同日复审改序）：`discover()` 先按
  `paths` 激活过滤、后 keep-first 按名去重——胜出者只从激活集合中选，未激活
  的条件影子不锁全局同名 skill；两者皆激活时项目层先收集（cwd 向上、最深
  作用域优先）再全局层，同名项目 skill 整体胜出含其门控：项目
  `disable-model-invocation: true` 锁住全局同名 skill
  （评审 SK-1：原同名解析只存在于零消费者的 SkillManager）
- 条件 skill（2026-09-21 接线；同日复审补语义）：`paths` 非空的 skill 仅当受信
  项目树扫描存在匹配文件才进清单——装配时一次走树（上限
  `MAX_ACTIVATION_SCAN_ENTRIES` 命名常量；hidden 点路径不作证据盲区、`.git`
  元数据剪枝、gitignore 忽略文件不作证据）。2026-09-23 评审修订：证据仅取
  文件条目（空目录不作裸 scope 证据），且 VCS 忽略 `require_git(false)`
  显式关闭仓库门（无仓库 cwd 子树同样尊重 `.gitignore`）；
  glob 匹配单 `*` 锁单目录分量、
  `**` 递归跨分量、平台分隔符归一；无效 glob 拒绝于解析；未受信项目不读树、
  scoped skill 不激活且逐个点名诊断；斜杠菜单与模型清单同过 `discover()` 产出，
  条件语义两 face 一致
  （评审 SK-3：字段曾零接线）
- 清单形态（2026-09-21 修订替代原注入决策）：清单由
  `shadow-core::prompt::skill_listing_layer` 渲染为系统提示词快照层（171），
  启动装配发现一次、会话中期磁盘变更不回灌、下会话生效；行形态
  `- {name}: {description} (when to use: …; version: …; load: {source_path})`
  缺席段省略（171 修订：when_to_use/version 全渲染用户定夺 + SK-5 路径线索）
- `allowed-tools` 保留解析、暂不施加（2026-09-21 定夺）→ **已由 spec 217 兑现**
  （[017 修订 2026-10-06 批4c1，第三方复审 skills NEW-5] 状态归真：激活边界收窄已在
  217 建成并接线——shadow-core 工具编排按激活 skill 的 `allowed_tools` 过滤可调用
  面（orchestrator 消费），017 本体仍只负责解析；「施加前是咨询性文本」的
  SK-4 前提随 217 实现失效，历史定夺原文保留于修订链）
- 列表值语法单源（2026-09-21 修订）：`paths` / `allowed-tools` 的方括号列表经
  `shadow-frontmatter::parse_list`（逗号或空白切分、引号剥离），与 agents
  `tools` 同源（评审 SK-7 / agents AG-3 收敛）
- 双门控：`user-invocable` 与 `disable-model-invocation`
- 附带脚本可为 Lua（贯通 015/016）
<!-- lint-ack: decision-coverage — git root 单源由既有评审决策覆盖，无新增场景 -->
<!-- lint-ack: decision-coverage — 列表值语法单源由 frontmatter/skills 测试覆盖，场景不单列 -->
<!-- lint-ack: decision-coverage — 未受信跳过提示单源由 test_untrusted_skip_diagnostic_reports_skipped 覆盖，场景不单列 -->
<!-- lint-ack: decision-coverage — 附带 Lua 脚本经 015/016 运行时执行，本合约仅声明能力存在 -->
<!-- lint-ack: observable-decision-coverage — allowed-tools 施加面已由 spec 217 实现并接线，本合约仅保留解析职责 -->

- [017 修订 2026-10-05 批3b]（第三方复审 frontmatter NF-1）parse_list 引号
  语义归真：引号在切分前参与分词（引号段为整体条目，段内空白/逗号不分隔）
  ——此为「先切分后剥首尾引号、`["a b"]` 被切成 `["a","b"]`」的语义反转
  修正；现网消费字段（工具名/glob/mcp 名）不含空白与逗号，无生产行为变化，
  解析器语义与 rustdoc 读者预期对齐；配引号分组判别测试。
  <!-- lint-ack: decision-coverage — 既有 lint-ack 维持：列表值语法由 frontmatter/skills 测试覆盖，场景不单列 -->

- 激活与解析卫生三修（2026-10-05 批3c修订，第三方复审 skills NEW-2/NEW-3/NEW-4）：
  (1) NEW-2 激活证据排除技能自身路径子树——`paths` 限定为自身目录名的 skill 不再被自己
  的 SKILL.md 自证激活（空树其余证据时按无证据处理）；
  (2) NEW-3 受信项目下被证据门滤除的 scoped skill 发出诊断（与未受信面同形，原静默 retain
  退役；与 instructions NI-3 同批同词汇）；
  (3) NEW-4 `!` 取反 pattern 在 parse 时拒绝（InvalidValue 点名 pattern，与未闭 `[` 类同判；
  原「文档声明不支持但静默永不命中」退役——用户定夺=parse 时拒，不实现取反语义）

- [017 修订 2026-10-07 批4c2]（第三方复审 frontmatter NF-2）parse_list 方括号
  剥壳从贪婪 trim_matches 改配对校验：至多剥一对**配对**的 `[]`（`[[a]]` 得
  `["[a]"]` 不再静默坍缩成 `a`），不配对形态（`[a`、`a]`）字面保留——剥壳
  只对真包裹生效，畸形值浮出而非顺手修；配对判定与引号分组（批3b 修订）
  同一处单源。

## 边界

### 允许修改
- crates/shadow-skills/**
- crates/shadow-protocol/src/**（git root 探测单源 `git_repository_root`
  导出落点，158 同轮收敛）
- crates/shadow-frontmatter/src/**（列表值语法单源 `parse_list` 落点，SK-7/AG-3）
- crates/shadow-core/src/prompt/**（`skill_listing_layer` 行形态与条目结构，
  171 同源渲染面）
- crates/shadow-cli/src/**（skills 装配、斜杠补全与清单消费面）

### 禁止做
- 不在会话中期把磁盘 skill 变更回灌当前会话（快照纪律 171，变更下会话生效）
- 不绕过发现路径的同名解析与条件激活（任何消费面不得自行全量拼清单）
- 不把声明 `paths` 的 skill 在无项目树证据时视为激活
- 不把不可信 skill 脚本直呼系统 API
<!-- lint-ack: decision-coverage — 禁止做由快照/同名/条件三 Rule 场景锁定 -->

## 完成条件

### Rule: discovery — 发现

场景: 项目级 skill 发现（critical）
  标签: critical
  测试:
    过滤: test_project_skill_discovery
    层级: 单元
  假设 项目含 `.shadow/skills/<name>/SKILL.md`
  当 `discover()` 执行
  那么 skill 被发现且 name/description/when_to_use/version 齐备

场景: 条件 skill 按 paths 激活
  测试:
    过滤: test_conditional_skill_paths
    层级: 单元
  假设 skill 声明 `paths` 匹配某文件
  当 检查该文件匹配
  那么 skill 激活；不匹配文件则不激活

场景: 条件 skill 需项目树证据（2026-09-21 接线）
  测试:
    过滤: test_paths_conditional_skill_requires_tree_match
    层级: 单元
  假设 受信项目含声明 `paths` 的 skill 与一个无条件 skill
  当 树内无匹配条目时装配
  那么 scoped skill 不进清单且无条件 skill 照常；树内出现匹配条目后激活

场景: 激活证据仅文件条目（2026-09-23 评审修订）
  测试:
    过滤: test_activation_evidence_requires_files_under_the_scope
    层级: 单元
  假设 受信项目含声明裸 `paths` 的 skill 且树内同名目录存在但其中无文件
  当 装配执行
  那么 空目录不作证据、skill 不进清单；目录内出现文件后激活

场景: 非仓库尊重 gitignore（2026-09-23 评审修订）
  测试:
    过滤: test_activation_gitignore_respected_without_repository
    层级: 单元
  假设 无仓库子树内 `.gitignore` 排除的生成物存在
  当 装配执行
  那么 被忽略条目不作证据、scoped skill 不进清单

场景: 点路径证据可激活（2026-09-21 复审）
  测试:
    过滤: test_paths_activation_includes_hidden_entries
    层级: 单元
  假设 受信项目含声明 `paths: [.github/workflows]` 的 skill
  当 树内出现隐藏点路径条目
  那么 该条目计入激活证据、skill 进清单

场景: 未受信 scoped skill 逐个点名（2026-09-21 复审）
  测试:
    过滤: test_untrusted_scoped_global_skill_reports_inactivity
    层级: 单元
  假设 未受信项目装配时存在声明 `paths` 的 skill
  当 `discover()` 返回
  那么 清单为零且诊断逐个点名未激活 skill 与 `SHADOW_TRUST_PROJECT=1`

场景: 未受信跳过可观测（2026-09-21）
  测试:
    过滤: test_untrusted_skill_skip_is_reported_as_warning
    层级: 单元
  假设 未受信项目树存在 SKILL.md
  当 装配诊断返回
  那么 清单为零且警告点名被跳过 skill 与 `SHADOW_TRUST_PROJECT=1`；
    受信时无此警告

场景: 自证 paths 不自激活
  测试:
    过滤: test_skill_self_scoped_paths_not_self_certifying
    层级: 集成
  假设 skill 的 paths 限定为自身目录名且项目树无其他匹配证据
  当 激活证据收集执行
  那么 技能自身路径子树不入证据集——该 skill 不激活（自证激活面封死）

场景: 受信无证据滤除携诊断
  测试:
    过滤: test_trusted_scoped_skill_drop_reports_diagnostic
    层级: 单元
  假设 受信项目 scoped skill 无匹配证据
  当 发现完成
  那么 该 skill 不激活且诊断点名（非静默丢弃）

场景: 取反 pattern 解析拒绝
  测试:
    过滤: test_skill_negation_pattern_rejected_at_parse
    层级: 集成
  假设 SKILL.md `paths: [!docs]`（`!` 取反 pattern）
  当 parse_paths 解析该 pattern
  那么 产出 InvalidValue 点名该 pattern（非静默永不命中，与未闭 `[` 类同判）

### Rule: listing — 清单快照层（原 injection 规则 2026-09-21 修订）

场景: 清单进系统提示词（critical）
  标签: critical
  测试:
    过滤: test_skills_listing_injected_into_system_prompt
    层级: 集成
  假设 受信项目含两个技能
  当 装配会话
  那么 系统提示词 skills 层含 `<available_skills>` 包裹的两行，行带
  `load` 源路径，层序在记忆层之后尾注之前

场景: 同名项目胜出且锁全局（2026-09-21 生产化）
  测试:
    过滤: test_project_skill_wins_over_global_same_name
    层级: 单元
  假设 项目与全局各有一个同名 skill 且项目侧 `disable-model-invocation: true`
  当 `discover()` 解析
  那么 恰余项目一份，其门控生效，全局双胞胎不出现在模型可调用集合
  （项目胜出不被全局绕过）

场景: 未激活条件影子不锁全局同名（2026-09-21 复审）
  测试:
    过滤: test_conditional_twin_inactive_leaves_global_twin_listed
    层级: 单元
  假设 项目与全局各有一个同名 skill 且项目侧声明未命中的 `paths`
  当 `discover()` 解析
  那么 全局同名 skill 照常进清单；树内证据出现后项目侧整体胜出

### Rule: gating — 门控

场景: 双门控生效
  测试:
    过滤: test_dual_invocation_gate
    层级: 单元
  假设 skill 设置 `disable-model-invocation`
  当 检查模型面
  那么 `model_invocable` 为假且 `user_invocable` 保持真（仅 `/skill-name`
  显式调用可触发）

### Rule: frontmatter — 解析严格性

场景: 无效 frontmatter 被拒绝
  测试:
    过滤: test_invalid_frontmatter_rejected
    层级: 单元
  假设 SKILL.md 缺 `description` 或 frontmatter 非法
  当 解析
  那么 返回解析错误且 skill 不激活

场景: 无效 glob 拒绝于解析（2026-09-21 复审）
  测试:
    过滤: test_invalid_glob_pattern_rejected_at_parse
    层级: 单元
  假设 SKILL.md 的 `paths` 含 glob 编译器拒绝的 pattern
  当 解析
  那么 返回 InvalidValue 错误点名 pattern，不静默失活

场景: when-to-use 中横线别名识别（2026-09-22 修订）
  测试:
    过滤: test_when_to_use_kebab_alias
    层级: 单元
  假设 SKILL.md 以 `when-to-use` 拼写声明触发提示
  当 解析
  那么 该值进 `when_to_use` 字段，与下划线拼写等效

场景: when_to_use 双拼写并存首现胜出（2026-09-22 修订）
  测试:
    过滤: test_when_to_use_first_occurrence_wins
    层级: 单元
  假设 同一 SKILL.md 中 `when-to-use` 与 `when_to_use` 并存
  当 解析
  那么 按文档序首现胜出，两种先后方向皆然

场景: 单 `*` 锁单目录分量（2026-09-21 复审）
  测试:
    过滤: test_single_star_stays_within_one_component
    层级: 单元
  假设 skill 声明 `paths: [src/*.rs]`
  当 检查跨目录分量的候选匹配
  那么 不匹配且 `src/main.rs` 匹配（`**` 递归跨分量由
  test_recursive_glob_still_crosses_components 另行覆盖）
