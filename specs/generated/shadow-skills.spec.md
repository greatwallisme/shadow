spec: capability
name: "shadow-skills"
tags: [capability]
satisfies: [REQ-SHADOW-012-SKILL, REQ-SHADOW-042-SKILLS]
---

## 意图

Agent Skills 发现与解析（contract 017）。`.shadow/skills/<name>/SKILL.md` 的
frontmatter 定义 skill 字段，正文供模型按需加载；发现面把项目层（cwd→git root）
与全局层解析为一份 resolved 列表，条件激活（`paths` 非空时）、同名解析、双门控
（`user-invocable`/`disable-model-invocation`）全部在本 crate 一次完成。

四条硬纪律：

1. **frontmatter 单源**。切分与列表值语法走 `shadow-frontmatter`（SK-7/AG-3 收敛），
   本 crate 只持 skill 专属字段集
2. **无静默永不激活**。无效 glob 与 `!` 取反 pattern 在解析期拒绝（086）；受信无证据
   丢弃携诊断（NEW-3）；未受信作用域 skill 未激活逐个点名（086）；走树 IO 错误与
   扫描帽命中可观测（NEW-8）
3. **激活先于同名解析**。未激活的条件影子不锁全局同名（dedup-first 曾令 inactive
   影子杀掉整个名字）；项目孪生胜出含门控锁全局孪生（SK-1）
4. **信任门 owns 证据**。走树只在受信项目运行；未受信项目零证据，全局作用域 skill
   同样不激活（NEW-2 自证激活面封死：skill 自身子树不作自己的证据）

`allowed-tools` 仅解析、声明性（contract 234 撤回 217 执行期强制）——任何工具准入
不得读它。无增量注入通道（171 静态快照层替代），模型面清单由 shadow-core 渲染，
消费面不得绕过 `discover()` 自拼。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-skills/**：src/skill.rs、src/discovery.rs、src/tests.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁自写 frontmatter 切分或列表值解析——shadow-frontmatter 唯一单源
- 禁让无效 glob 或 `!` 取反 pattern 静默通过解析——永不激活形态必须解析期拒绝（086）
- 禁让受信/未受信作用域 skill 的未激活静默丢弃——逐点具名诊断（086/NEW-3）
- 禁让激活证据包含 skill 自身子树——自证激活封死（NEW-2）
- 禁在 dedup 之前跑激活过滤——未激活孪生不得锁全局同名（SK-1）
- 禁让 `None` 全局目录回退为 cwd 相对替身——仓库供给目录不得冒充操作者全局层 （加载在信任门外，159 缺陷形态）
- 禁让任何工具准入读 `allowed-tools`——声明性字段，contract 234 已撤回执行
- 禁引入增量注入通道——171 静态快照层是唯一模型面，注入类型已删（SK-2）
- 禁在本 crate 直写模型面清单渲染——消费面在 shadow-core::prompt（contract 171）

## 完成条件

### Rule: skill-parse — SKILL.md 解析（contract 017）

场景: 项目 skill 发现基线 等 6 项见证
  测试:
    过滤: test_project_skill_discovery
    过滤: test_project_skill_discovery_80
    过滤: test_skill_body_renders_shadow_variables
    过滤: test_skill_allowed_tools_renders_variables
    过滤: test_skill_body_undefined_variable_kept_verbatim
    过滤: test_skill_render_session_forms_ride_verbatim
    过滤: test_when_to_use_kebab_alias
    层级: 单元
  假设 项目 skill 发现基线：cwd 含 .shadow/skills/greet/SKILL.md（name/description/when_to_use/version 齐全）；正文模板变量渲染：正文含 ${SHADOW_PROJECT_DIR}、${SHADOW_SKILL_DIR} 变量；allowed-tools 列表模板渲染：allowed-tools 字段含变量；未定义变量保留原文：正文含 ${NOT_A_SHADOW_VAR}；会话形态变量原文保留：正文含 ${SHADOW_SESSION_ID} 与 ${SHADOW_EFFORT}，发现面无会话；when-to-use 烤串别名：frontmatter 写 when-to-use（烤串形）
  当 项目 skill 发现基线：SkillLoader::discover；正文模板变量渲染：discover 解析渲染；allowed-tools 列表模板渲染：discover 解析渲染；未定义变量保留原文：discover 解析渲染；会话形态变量原文保留：discover 解析渲染；when-to-use 烤串别名：parse_skill 解析
  那么 以下各条同时成立：
    - 项目 skill 发现基线：恰发现一条、四字段正确落位
    - 正文模板变量渲染：project_dir/skill_dir 两变量按活值渲染、正文不再含变量原文
    - allowed-tools 列表模板渲染：allowed_tools 逐条经同一渲染面
    - 未定义变量保留原文：该变量逐字保留——渲染不吞不识别的形态
    - 会话形态变量原文保留：两形态逐字保留——发现期无来源臂（REQ 原文保留语义）
    - when-to-use 烤串别名：与 when_to_use 同字段等价

场景: when-to-use 双拼写首次出现胜 等 6 项见证
  测试:
    过滤: test_when_to_use_first_occurrence_wins
    过滤: test_crlf_frontmatter_parses
    过滤: test_invalid_frontmatter_rejected
    过滤: test_frontmatter_close_at_eof_without_trailing_newline
    过滤: test_license_field_parses
    过滤: test_compatibility_field_parses
    层级: 单元
  假设 when-to-use 双拼写首次出现胜：同一 frontmatter 块两种拼写各一行（两种文档序）；CRLF frontmatter 解析：Windows 检出 SKILL.md（CRLF 行尾）；非法 frontmatter 拒绝：三形态：缺 description、全文无 frontmatter、布尔字段写非真假字面词（如 perhaps）；EOF 无尾换行闭合 frontmatter：闭合 --- 位于文件末行且无尾换行；license 字段三态：四形态：SPDX 名、缺席、空值、散文许可引用；compatibility 字段三态：三形态：环境需求串、缺席、空值
  当 when-to-use 双拼写首次出现胜：parse_skill 解析；CRLF frontmatter 解析：parse_skill 解析；非法 frontmatter 拒绝：parse_skill 解析；EOF 无尾换行闭合 frontmatter：parse_skill 解析；license 字段三态：parse_skill 解析；compatibility 字段三态：parse_skill 解析
  那么 以下各条同时成立：
    - when-to-use 双拼写首次出现胜：两种序均取文档序首次出现的值——可预期解析，非末行偶然胜出
    - CRLF frontmatter 解析：name/description/body 正确解析（body 保留行尾 \r）
    - 非法 frontmatter 拒绝：分别报 MissingField(description)/MissingFrontmatter/InvalidValue
    - EOF 无尾换行闭合 frontmatter：正常解析、body 为空
    - license 字段三态：SPDX 与散文值逐字保留；缺席与空值均折叠为 None——声明性字段不耗清单预算
    - compatibility 字段三态：需求串逐字保留；缺席与空值折叠为 None

场景: metadata 块解析平铺条目 等 4 项见证
  测试:
    过滤: test_metadata_block_parses_flat_entries
    过滤: test_metadata_block_closes_at_a_top_level_key
    过滤: test_metadata_block_drops_nested_and_valueless_entries
    过滤: test_metadata_absent_is_an_empty_map
    层级: 单元
  假设 metadata 块解析平铺条目：metadata: 后接两空格缩进键值行；metadata 块顶层键闭合：metadata 块后接顶层 version 键；metadata 块丢弃嵌套与无值条目：块内含更深缩进行与空值条目；metadata 缺席为空中：三形态：缺席、裸头、内联 JSON 风格值
  当 metadata 块解析平铺条目：parse_skill 解析；metadata 块顶层键闭合：parse_skill 解析；metadata 块丢弃嵌套与无值条目：parse_skill 解析；metadata 缺席为空中：parse_skill 解析
  那么 以下各条同时成立：
    - metadata 块解析平铺条目：条目原样拼写与值保留、map 有序（指纹稳定）
    - metadata 块顶层键闭合：version 解析为顶层字段、不被吸入 metadata
    - metadata 块丢弃嵌套与无值条目：更深行不摊平为假键、空值条目丢弃、同深度正常条目落位
    - metadata 缺席为空中：三形态 map 均为空——块语法是唯一接受的形态，不发明更宽语法误读作者内容

### Rule: paths-scope — paths 条件激活语法

场景: 条件 skill paths 解析与匹配基线 等 6 项见证
  测试:
    过滤: test_conditional_skill_paths
    过滤: test_bare_prefix_path_matches_subtree
    过滤: test_bare_scope_matches_any_depth_and_space_list_parses
    过滤: test_leading_slash_scope_is_root_relative
    过滤: test_single_star_stays_within_one_component
    过滤: test_recursive_glob_still_crosses_components
    层级: 单元
  假设 条件 skill paths 解析与匹配基线：frontmatter 写 paths: [src/**, lib/**]；裸前缀匹配子树：paths: [docs]（裸前缀无元字符）；裸 scope 任意深度与同深列表：paths: [src lib]（空白分隔）与 paths: [docs]；前导斜杠 scope 根相对归一：paths: [/docs]（gitignore 锚定形）；单星不跨目录分量：paths: [src/*.rs]；递归双星仍跨分量：paths: [src/**/*.rs]
  当 条件 skill paths 解析与匹配基线：parse_skill 解析并测 active_for；裸前缀匹配子树：active_for 测试；裸 scope 任意深度与同深列表：parse_skill 解析并测 active_for；前导斜杠 scope 根相对归一：parse_skill 解析并测 active_for；单星不跨目录分量：active_for 测试；递归双星仍跨分量：active_for 测试
  那么 以下各条同时成立：
    - 条件 skill paths 解析与匹配基线：src/lib 下匹配、tests 下不匹配
    - 裸前缀匹配子树：docs/guide.md 与 docs 目录本身匹配、src/main.rs 不匹配
    - 裸 scope 任意深度与同深列表：空白形得两条独立 pattern；docs 裸前缀匹配 src/docs/guide.md 任意深度
    - 前导斜杠 scope 根相对归一：按原文存 paths、匹配时归一为根相对 scope——/docs 与 docs 同 scope （锚定形不再是死形态，SK-8）
    - 单星不跨目录分量：src/main.rs 匹配、src/a/main.rs 不匹配、src/main.rs.bak 不匹配—— require_literal_separator 锁单分量
    - 递归双星仍跨分量：src/a/b/main.rs 与 src/main.rs 均匹配——分隔符字面开关不误伤双星

场景: 非法 glob 解析期拒绝 等 2 项见证
  测试:
    过滤: test_invalid_glob_pattern_rejected_at_parse
    过滤: test_skill_negation_pattern_rejected_at_parse
    层级: 单元
  假设 非法 glob 解析期拒绝：paths 含未闭合 [ 类；取反 pattern 解析期拒绝：paths: [!docs]
  当 非法 glob 解析期拒绝：parse_skill 解析；取反 pattern 解析期拒绝：parse_skill 解析
  那么 以下各条同时成立：
    - 非法 glob 解析期拒绝：解析失败、错误点名 paths 字段——glob 编译器拒绝的形态不静默永不激活（086）
    - 取反 pattern 解析期拒绝：解析失败、错误点名 negation 与原文——! 是字面量永不命中，旧形态解析通过 却静默永不激活

### Rule: invocation-gate — 双门控

场景: 双门控：禁模型唤而用户菜单仍可达
  测试:
    过滤: test_dual_invocation_gate
    层级: 单元
  假设 locked skill 写 disable-model-invocation: true 与 user-invocable: true
  当 检查 model_invocable 与 user_invocable
  那么 模型面 false（清单过滤即生产消费者）、用户菜单 true——双门互不越权

### Rule: discovery-resolution — 发现与同名解析

场景: None 全局目录跳过全局层 等 6 项见证
  标签: critical
  测试:
    过滤: test_none_global_dir_skips_global_tier
    过滤: test_none_global_dir_untrusted_collects_nothing
    过滤: test_none_global_dir_untrusted_collects_nothing_171
    过滤: test_project_skill_wins_over_global_same_name
    过滤: test_same_name_project_shadowing_drops_global_twin
    过滤: test_conditional_twin_inactive_leaves_global_twin_listed
    过滤: test_unreadable_skill_directory_reported
    层级: 单元
  假设 None 全局目录跳过全局层：无 home 可定（None 全局目录）且项目含 alpha skill；None 全局目录未受信零收集：未受信项目 + None 全局目录；同名项目胜出含门控锁全局孪生：全局 review 可调、项目孪生写 disable-model-invocation: true；同名项目遮蔽丢全局孪生：项目/全局各定义 deploy（无门控）；未激活条件孪生不锁全局孪生：项目 deploy 写 paths: [docs]（无 docs 证据）+ 全局无条件 deploy；目录不可读具名诊断：.shadow/skills 路径被常规文件占位
  当 None 全局目录跳过全局层：discover；None 全局目录未受信零收集：discover；同名项目胜出含门控锁全局孪生：discover；同名项目遮蔽丢全局孪生：discover；未激活条件孪生不锁全局孪生：discover；目录不可读具名诊断：discover
  那么 以下各条同时成立：
    - None 全局目录跳过全局层：恰收集一次 alpha——cwd 相对替身绝不顶替全局层（159 缺陷形态，信任门外加载）
    - None 全局目录未受信零收集：零 skill——项目层被信任门拦、全局层被 None 跳过
    - 同名项目胜出含门控锁全局孪生：恰一条 review 存活且为项目版、模型不可唤——项目门控 honored 而非被全局孪生 绕背调用；清单面该名字缺席
    - 同名项目遮蔽丢全局孪生：resolved 恰一条 deploy、为项目版、模型可唤
    - 未激活条件孪生不锁全局孪生：名字经全局孪生存活、未激活具名诊断；docs/runbook.md 落地后项目孪生胜出—— 激活过滤先于 dedup（dedup-first 曾令 inactive 影子杀名）
    - 目录不可读具名诊断：unreadable directory 诊断落地——目录级失败不静默为空层（SK-9/086）

场景: 未受信跳过提示具名
  测试:
    过滤: test_untrusted_skip_diagnostic_reports_skipped
    层级: 单元
  假设 未受信项目含 greet skill
  当 untrusted_skip_diagnostic
  那么 提示点名 1 project skill(s) skipped、greet 与 SHADOW_TRUST_PROJECT=1 逃生口； trusted 面无提示

### Rule: path-activation — 条件激活走树

场景: 条件激活需走树匹配 等 6 项见证
  测试:
    过滤: test_paths_conditional_skill_requires_tree_match
    过滤: test_untrusted_scoped_global_skill_reports_inactivity
    过滤: test_paths_activation_is_trust_gated
    过滤: test_activation_scan_cap_is_named_constant_structural
    过滤: test_paths_activation_includes_hidden_entries
    过滤: test_activation_evidence_requires_files_under_the_scope
    层级: 单元
  假设 条件激活需走树匹配：项目含 conditional（paths: [src/**]）与 always（无条件）；未受信丢弃全局 scoped 时逐条点名：全局目录里有一个 `paths: [src/**]` 的 scoped skill，项目未受信；未受信项目零证据：全局 scoped skill（paths: [src/**]）+ 项目含 src/main.rs、先未受信后受信；扫描帽命名常量结构守卫：扫 collect_tree_files 源体；隐藏条目作证据：scope: [.github/workflows]，先无证据后有 .github/workflows/ci.yml；证据仅需 scope 下文件：空 reports/ 目录 + scope: [reports]
  当 条件激活需走树匹配：discover（先无 src 再有 src/main.rs）；未受信丢弃全局 scoped 时逐条点名：discover；未受信项目零证据：discover；扫描帽命名常量结构守卫：检查帽引用；隐藏条目作证据：discover；证据仅需 scope 下文件：discover
  那么 以下各条同时成立：
    - 条件激活需走树匹配：无证据时 conditional 未激活且具名诊断、always 不受影响；src/main.rs 落地后 conditional 激活
    - 未受信丢弃全局 scoped 时逐条点名：该 skill 被丢弃，且诊断逐条点名它并给出逃生口——「不活跃」不得伪装成「不存在」， 否则操作者会以为自己没装这个 skill
    - 未受信项目零证据：未受信时 scoped 不激活（无证据可读）、受信时走树激活—— 未受信文件名不能替操作者开 skill
    - 扫描帽命名常量结构守卫：走树体引用 MAX_ACTIVATION_SCAN_ENTRIES、体内无裸 50_000 数字—— 预算恒为命名常量
    - 隐藏条目作证据：点路径不盲（默认 hidden 跳过曾盲全部点路径 scope）；无证据时未激活具名
    - 证据仅需 scope 下文件：空目录不作证据（walker 曾喂目录项）；reports/summary.md 落地后激活—— 证据前提为匹配的 FILE

场景: 无仓库时 gitignore 仍被尊重 等 4 项见证
  测试:
    过滤: test_activation_gitignore_respected_without_repository
    过滤: test_skill_self_scoped_paths_not_self_certifying
    过滤: test_trusted_scoped_skill_drop_reports_diagnostic
    过滤: test_skill_activation_tree_errors_and_cap_visible
    层级: 单元
  假设 无仓库时 gitignore 仍被尊重：.gitignore 写 generated/ + generated/out.txt + scope: [generated/**]（无仓库）；自身路径 scope 不自证：skill foo 写 paths: [foo]（自身目录名）；受信无证据丢弃携诊断：受信项目 scoped skill 无匹配证据；走树错误与扫描帽可观测：小帽测试 collect_tree_files_capped（帽=1）；对照源结构钉
  当 无仓库时 gitignore 仍被尊重：discover；自身路径 scope 不自证：discover；受信无证据丢弃携诊断：discover；走树错误与扫描帽可观测：走树两文件
  那么 以下各条同时成立：
    - 无仓库时 gitignore 仍被尊重：generated 产物不作证据——require_git(false) 令非仓库子树同样尊重 .gitignore
    - 自身路径 scope 不自证：自身 SKILL.md 不作证据（scope 门不得自证）；具名未激活诊断； docs/foo/readme.md 外国文件落地后激活
    - 受信无证据丢弃携诊断：skill 未激活且具名 no matching file 诊断——受信臂与未受信臂同观测
    - 走树错误与扫描帽可观测：收集截断于帽、errors 含 capped at 1 与 missing evidence 提示； 源体含 activation tree walk error 字面（走树 IO 错误臂可观测）
