spec: capability
name: "shadow-skills"
tags: [capability]
satisfies: [REQ-SHADOW-012-SKILL, REQ-SHADOW-042-SKILLS]
---

## 意图

SKILL.md 发现与门控的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-017-skills -->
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

场景: license 字段解析
  测试:
    过滤: test_license_field_parses
    层级: 单元
  假设 SKILL.md frontmatter 声明 `license: Apache-2.0`（Agent Skills 规范的许可字段）
  当 parse_skill 解析
  那么 `license` 逐字保留；缺省与空值都收敛为 `None`（不是空字符串），
  且散文式引用（如 `Proprietary. LICENSE.txt`）不被当作列表拆开

场景: compatibility 字段解析
  测试:
    过滤: test_compatibility_field_parses
    层级: 单元
  假设 SKILL.md frontmatter 声明 `compatibility: Requires git, docker, jq`（环境要求字段）
  当 parse_skill 解析
  那么 `compatibility` 逐字保留；缺省与空值都收敛为 `None`；无任何运行路径据此门控

场景: metadata 块解析为扁平映射（critical）
  标签: critical
  测试:
    过滤: test_metadata_block_parses_flat_entries
    层级: 单元
  假设 SKILL.md frontmatter 的 `metadata:` 下有两级缩进的 `key: value` 条目
  当 parse_skill 解析
  那么 得到有序的 `string -> string` 映射，键名保留作者拼写、值逐字保留
  （有序是必需的：对映射做指纹必须与哈希迭代序无关）

场景: metadata 块在顶层键处关闭
  测试:
    过滤: test_metadata_block_closes_at_a_top_level_key
    层级: 单元
  假设 `metadata:` 块之后紧跟一个未缩进的 `version: 2.1`
  当 parse_skill 解析
  那么 未缩进行**结束**该块：`version` 按普通字段解析，绝不作为 metadata 键被吸收

场景: metadata 块丢弃嵌套与无值条目
  测试:
    过滤: test_metadata_block_drops_nested_and_valueless_entries
    层级: 单元
  假设 `metadata:` 块内有一行比首条目更深缩进（嵌套值）以及一个 `empty:` 无值条目
  当 parse_skill 解析
  那么 两者都不进映射（扁平映射装不下嵌套，无值条目无可承载），
  而同深度的 `tags: rust` 正常落库

场景: metadata 缺省为空洞
  测试:
    过滤: test_metadata_absent_is_an_empty_map
    层级: 单元
  假设 frontmatter 无 `metadata` 键、或只有裸 `metadata:` 头、或写成内联 `metadata: {author: Ada}`
  当 parse_skill 解析
  那么 三种形态都得到空映射——块语法是唯一接受的形态，内联/嵌套对象不被猜读

<!-- 来源: shadow-017-skills -->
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

<!-- 来源: shadow-017-skills -->
### Rule: gating — 门控

场景: 双门控生效
  测试:
    过滤: test_dual_invocation_gate
    层级: 单元
  假设 skill 设置 `disable-model-invocation`
  当 检查模型面
  那么 `model_invocable` 为假且 `user_invocable` 保持真（仅 `/skill-name`
  显式调用可触发）

<!-- 来源: REQ-SHADOW-042-SKILLS -->
### Rule: variable-rendering — 模板变量渲染

场景: 正文两变量替换（critical）
  标签: critical
  测试:
    过滤: test_skill_body_renders_shadow_variables
    层级: 单元
  假设 一份 SKILL.md 正文含 `${SHADOW_SKILL_DIR}` 与 `${SHADOW_PROJECT_DIR}`
  当 skill 加载渲染
  那么 正文含 SKILL.md 所在目录与项目 cwd 的绝对路径

场景: allowed-tools 字段渲染
  测试:
    过滤: test_skill_allowed_tools_renders_variables
    层级: 单元
  假设 一份 SKILL.md 的 allowed-tools 值含 `${SHADOW_PROJECT_DIR}`
  当 skill 加载渲染
  那么 allowed-tools 解析值含项目 cwd

场景: 未定义形参保留原文
  测试:
    过滤: test_skill_body_undefined_variable_kept_verbatim
    层级: 单元
  假设 一份 SKILL.md 正文含 `${UNDEFINED_VAR_X}`
  当 skill 加载渲染
  那么 正文中 `${UNDEFINED_VAR_X}` 逐字保留

场景: 变量缺失于无 skill 目录通道不替换
  测试:
    过滤: test_skill_render_session_forms_ride_verbatim
    层级: 单元
  假设 渲染上下文未提供 skill 目录来源（非 SKILL.md 加载路径）
  当 正文含 `${SHADOW_SKILL_DIR}`
  那么 该形参保留原文
