spec: task
name: "shadow-023-project-instruction-files"
inherits: project
tags: [m2, instruction-files, agents-md, done]
depends: [shadow-005-cache-discipline, shadow-008-config-layer]
estimate: 4d
satisfies: [REQ-SHADOW-024]
---
## 意图

实现项目指令文件覆盖层：`.shadow/AGENTS.md` / `CLAUDE.md` 发现、优先级、传递包含、路径限定与信任门控。
用户指令覆盖模型默认行为，且作为稳定前缀注入系统提示（§7.1）。

## 已定决策

- 发现：项目级 `.shadow/AGENTS.md`（cwd 到 git root 逐级）+ 全局 `~/.shadow/AGENTS.md`；兼容 `CLAUDE.md` / `AGENTS.md` 既有约定
- git root 探测单源（2026-09-03 评审定夺）：`.git` 向上链探测统一经
  shadow-protocol 导出 `git_repository_root` 引用（158 环境块同源），
  本 crate 私有 walk-up 副本收敛删除
- 优先级：全局 < 项目 < 工作区（越靠近 cwd 越高）
- 传递包含：`@import` 引用文件递归展开；导入文件仅贡献正文（2026-09-23 修订）——
  其 frontmatter 剥离不内联，`topic` / `paths` 键不生效，只有导入方自身 frontmatter 治理合并
- 路径范围限定 2026-09-23 修订（替代「仅作用于匹配路径的工具调用」原措辞）：
  装配时定去留（与 017 条件 skill 同款语义）——受信装配时对项目树一次走树取证据，
  `paths` 与树内任何文件都不匹配的指令文档不进合并集；未受信项目零树读取，
  带 `paths` 的文档不激活；列表值走 shadow-frontmatter `parse_list` 共享语法（空白+逗号双切分）。
  2026-09-23 评审修订：证据仅取文件条目（空目录不作裸 scope 证据）；VCS 忽略
  `require_git(false)` 显式关闭仓库门（无仓库 cwd 子树同样尊重 `.gitignore`，
  `.ignore` 本就不受仓库门限制）
- 空 `topic:` 视同未声明（2026-09-23 修订）：空白值不作 topic 合并键，
  两份空白 `topic:` 文档互不吞并、各自存活
- 注入：作为稳定前缀注入系统提示（`prefix_inject`）；变更视为系统提示变化触发缓存重建
  [2026-09-27 用户定夺·分发面扩展] 项目指令消费面扩展至子代理：装配时冻结的
  同源合并串经生产装配单点注入 subagent runtime，由 `compose_child_prefix`
  渲染进子代理前缀 project_context 层（026 同日修订）——023/159 治理下的
  会话其子代理不再看不到项目指令；CC 对齐（参考克隆 `runAgent.ts`：子代理
  userContext 默认含 claudeMd，仅内建只读代理 opt-out）。消费的是装配时冻结
  快照，本面「装配时读盘一次、中途变化不回灌」纪律对子代理前缀同约束
- 注入块定界符逃逸 2026-09-23 修订（033 纪律参数化）：渲染面将内容中命中的
  全部层级 `<{tier}.md from ` 前缀与 `</{tier}.md>` 改写为 `ESCAPED_BEGIN_TAG` /
  `ESCAPED_END_TAG` 固定拼写（单源 `shadow_sanitize::escape_delimiter_pairs`；
  2026-09-23 评审修订：global/project/workspace 三拼写对每份文档全量改写——
  跨层级伪造块头同样中性化，非仅自身层级）；逃逸仅呈现面——
  指纹与变更归因仍哈希原始字节。
  [2026-09-26 分工归真 PR-1] 本面逃逸的是 **tier 标签族**（`<{tier}.md from `
  / `</{tier}.md>` 呈现面）；AGENTS.md 内容进入组合器后的**全部尖括号中和**
  在 158 组合器咽喉点（`sanitize_trusted_content`）承接——两层面互补不重复，
  eager 链不再被「已经 neutralize」的旧措辞误称（shadow-sanitize 与
  prompt 模块两处 doc 同步归真）
- root 单算（2026-09-23 修订）：walk 边界与包含性检查根自同一次 `git_repository_root`
  派生（先词法后 canonicalize）；无仓库时 scope 证据根取 cwd 子树（文件系统根不可走）
- 信任门控：项目未信任前不加载项目指令文件（`projectTrust`）

- scope 门控三修（2026-10-05 批3c修订，第三方复审 NI-2/NI-3/NI-7）：
  (1) NI-2 全局层证据门控语义钉定（用户定夺=保持）：全局层文档的 `paths` 同样按项目树证据
  激活（evidence root=项目仓库根/工作子树）——同一全局文档在匹配项目激活、无匹配项目不激活，
  语义与项目层一致并有判别测试钉定；
  (2) NI-3 受信项目下被 scope 门滤除的文档发出诊断（原静默 retain 退役；与 shadow-skills
  受信面同形同词汇）；
  (3) NI-7 发现面按文档降级：单文档读取失败只跳过该文档并携诊断返回（`discover` 返回
  partial+errors 形状），消费面 `<project-context>` 层保留其余文档——原「任一失败全层降级
  为空」退役（stderr 全局警告保留为最外层兜底）

## 边界

### 允许修改
- crates/shadow-instructions/**
- crates/shadow-protocol/src/**（git root 探测单源 `git_repository_root`
  导出落点，158 同轮收敛）
- crates/shadow-cli/src/run.rs（[2026-09-27 复审 F-2] 装配单点冻结共享槽的
  生产落点与守卫——分发面扩展的装配半腿）

### 禁止做
- 不加载未信任项目的指令文件
- 不把指令文件注入到非稳定前缀位置
- 不展开不存在的 `@import` 引用而不报错

## 完成条件

### Rule: discovery — 发现

场景: 逐级发现（critical）
  标签: critical
  测试:
    过滤: test_hierarchical_discovery
    层级: 集成
  假设 cwd 下有多级目录且逐级含 AGENTS.md
  当 会话启动
  那么 从 cwd 到 git root 逐级收集指令文件

场景: 全局与项目合并
  测试:
    过滤: test_global_and_project_merge
    层级: 集成
  假设 全局与项目均含指令文件
  当 构建系统提示前缀
  那么 两者均注入且全局内容在前

### Rule: precedence — 优先级

场景: 追加层收集不越过附加根域（2026-10-05 批2修订，232 追加层语义）
  测试:
    过滤: test_additional_layer_no_ancestor_recollect
    层级: 集成
  假设 附加目录位于主仓库的兄弟子目录
  当 附加层经 `discover_project_context(root, …)` 组装
  那么 收集只在附加根本身域内（不重收主链已有的祖先链文档、
    无 git 根不向上收至文件系统根）——同一文档重复注入与
    越界注入两面封死（第三方复审 NI-1）

场景: 全局小于项目小于工作区
  测试:
    过滤: test_instruction_precedence
    层级: 集成
  假设 全局、项目、工作区均含同主题指令
  当 合并
  那么 工作区优先于项目优先于全局

场景: @import 传递包含
  测试:
    过滤: test_at_import_transitive
    层级: 单元
  假设 指令文件含 `@import` 引用另一文件
  当 解析
  那么 被引用内容被展开且多层递归展开

场景: 缺失引用报错
  测试:
    过滤: test_missing_import_errors
    层级: 单元
  假设 `@import` 指向不存在的文件
  当 解析
  那么 返回明确错误且不部分注入

场景: 导入文件 frontmatter 剥离
  测试:
    过滤: test_imported_frontmatter_stripped_not_inlined
    层级: 单元
  假设 被导入文件头部带 frontmatter 块
  当 展开导入
  那么 只有正文内联，frontmatter 不进提示词且其键不生效

### Rule: scope — 路径范围限定装配时定去留

场景: 无证据的范围限定文档不注入
  测试:
    过滤: test_scoped_doc_without_tree_evidence_dropped
    层级: 单元
  假设 指令文档声明 `paths` 且项目树内无匹配文件
  当 受信装配
  那么 路径范围限定生效：该文档不进合并集

场景: 共享列表语法与证据激活
  测试:
    过滤: test_scoped_doc_with_whitespace_list_evidence_stays
    层级: 单元
  假设 `paths` 用空白切分的方括号列表且树内存在匹配文件
  当 受信装配
  那么 条目按共享语法切分且文档激活

场景: 未受信不激活范围限定文档
  测试:
    过滤: test_untrusted_scoped_doc_never_activates
    层级: 单元
  假设 项目未受信且带 `paths` 文档的匹配证据在盘上存在
  当 会话装配
  那么 零树读取，该文档不激活

### Rule: injection — 注入

场景: 稳定前缀注入
  测试:
    过滤: test_stable_prefix_injection
    层级: 单元
  假设 指令文件未变化
  当 跨轮构建系统提示
  那么 `prefix_inject` 前缀字节不变

场景: 变更触发缓存重建
  测试:
    过滤: test_change_triggers_cache_rebuild
    层级: 单元
  假设 指令文件内容变更
  当 下一轮请求
  那么 前缀重建且变更归因可诊断

场景: 装配单点冻结项目指令快照供子代理消费（[2026-09-27 复审 F-2 新增] 分发面扩展的生产半腿——子代理渲染面由 026 场景钉定，本场景钉生产装配冻结点本身）
  测试:
    过滤: test_assembly_freezes_project_context_for_children
    层级: 集成
  假设 受信项目 cwd 携带 AGENTS.md 且经共享装配单点组装
  当 装配完成
  那么 tool_context 共享槽冻结与父提示词 project_context 层同源的合并串（重构若丢弃
    冻结调用，本场景转红而子代理静默失去项目指令）

场景: 空 topic 视同未声明
  测试:
    过滤: test_blank_topic_treated_as_undeclared
    层级: 单元
  假设 两份文档的 `topic` 值均为空白
  当 合并
  那么 两份各自存活互不吞并

场景: 注入块定界符逃逸不可由内容伪造
  测试:
    过滤: test_prefix_content_cannot_forge_block_delimiters
    层级: 单元
  假设 正文含自身层级与他层级同形行
  当 渲染前缀
  那么 注入块定界符逃逸生效：命中内容改写为逃逸拼写且真实标记各恰一处（跨层级同形行同样改写）

场景: 空目录不作裸范围证据
  测试:
    过滤: test_scoped_bare_scope_empty_directory_dropped
    层级: 单元
  假设 文档声明裸 `paths` 且树内同名目录存在但其中无文件
  当 受信装配
  那么 该文档不进合并集；目录内出现文件后文档激活

场景: 非仓库尊重 gitignore
  测试:
    过滤: test_gitignore_respected_without_repository
    层级: 单元
  假设 无仓库子树内 `.gitignore` 排除的生成物存在
  当 受信装配
  那么 被忽略条目不作证据，scoped 文档不激活

### Rule: trust — 信任

场景: 未信任项目不加载
  测试:
    过滤: test_untrusted_project_not_loaded
    层级: 单元
  假设 项目未被信任
  当 会话启动
  那么 项目指令文件不注入且不读取（`projectTrust` 生效）

场景: 全局层文档按项目证据激活（语义钉定）
  测试:
    过滤: test_global_tier_scoped_doc_gated_by_project_evidence
    层级: 集成
  假设 全局目录含 paths 限定文档且项目树无匹配文件
  当 scope 证据门控装配指令集
  那么 该全局层文档不注入；项目树出现匹配文件后激活（与项目层同一证据规则）

场景: 受信无证据滤除携诊断
  测试:
    过滤: test_trusted_scoped_drop_reports_diagnostic
    层级: 集成
  假设 受信项目含 paths 限定文档且 scope 证据门无匹配
  当 装配完成
  那么 该文档被滤除且诊断点名文档与原因（非静默）

场景: 单文档失败按文档降级
  测试:
    过滤: test_project_context_degrades_per_document
    层级: 单元
  假设 链上一文档不可读、其余可读
  当 装配 project-context 层
  那么 可读文档照常注入、失败文档携诊断跳过（层不再整体为空）
