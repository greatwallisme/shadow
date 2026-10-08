spec: capability
name: "shadow-instructions"
tags: [capability]
satisfies: [REQ-SHADOW-024]
---

## 意图

AGENTS.md/CLAUDE.md 指令体系的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-023-project-instruction-files -->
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

<!-- 来源: shadow-023-project-instruction-files -->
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

<!-- 来源: shadow-023-project-instruction-files -->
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

<!-- 来源: shadow-023-project-instruction-files -->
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

<!-- 来源: shadow-023-project-instruction-files -->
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

<!-- 来源: shadow-159-m4-agents-md-auto-load-wiring -->
### Rule: auto-load — 三层自动加载

场景: 项目根 AGENTS.md 自动进入系统提示词（critical）
  标签: critical
  测试:
    过滤: test_project_agents_md_loaded_into_system_prompt
    层级: 集成
  假设 临时项目树根含含特征句的 AGENTS.md 且项目受信
  当 run 入口装配会话
  那么 系统提示词含该特征句且带 Project 层来源路径标记块

场景: 多层并存按层序全量在场
  测试:
    过滤: test_three_tiers_all_present_in_order
    层级: 集成
  假设 全局、项目根、cwd 工作区三处各有内容可辨的指令文件
  当 装配会话
  那么 三段标记块按 Global → Project → Workspace 序全部出现在系统提示词

场景: cwd 子目录模块级文件加载
  测试:
    过滤: test_workspace_subdir_agents_md_loaded
    层级: 集成
  当 在仓库子目录启动会话且该子目录含 .shadow/AGENTS.md
  那么 该文档以 Workspace 层标记块在场（cwd 到 git root 逐级发现生效）

场景: 不可信项目零读取
  测试:
    过滤: test_untrusted_project_zero_instruction_read
    层级: 集成
  假设 项目树含指令文件但信任门未放行
  当 装配会话
  那么 系统提示词无任何项目指令段落（零读取零注入）

场景: 同目录 AGENTS.md 优先于 CLAUDE.md
  测试:
    过滤: test_agents_md_supersedes_sibling_claude_md
    层级: 单元
  当 同目录同时存在两文件且内容各异
  那么 仅 AGENTS.md 内容被收集、CLAUDE.md 不产生第二份段落

场景: @import 展开与越界拒绝随接线生效
  测试:
    过滤: test_import_expansion_and_escape_rejection_wired
    层级: 单元
  当 指令文件分别引用合法相对文档与越出根的文档
  那么 前者展开内联、后者返回分类错误且装配失败信息可辨

场景: 符号链接越界文档被拒且根内链接存活
  测试:
    过滤: test_symlinked_doc_escape_rejected
    层级: 单元
  当 落盘项目链上的指令文档是指向树外文件的符号链接而另一链接指向根内文件
  那么 前者返回 DocEscape 点名解析路径、后者内容正常进入注入前缀

场景: 家目录不可判定时链照常加载零全局读取
  测试:
    过滤: test_without_global_discovery_skips_only_global
    层级: 单元
  当 loader 以 without_global 构造且落盘存在形似全局目录的文件
  那么 链上文档正常收集且全局段缺席

场景: 小写同名文件不冒名不压制
  测试:
    过滤: test_lowercase_sibling_never_matches_selector
    层级: 单元
  当 落盘目录内存在小写 agents.md 与 CLAUDE.md
  那么 小写文件不入集且 CLAUDE.md 正常收集（大小写不敏感文件系统同判）

场景: 非 git 目录祖先链注入
  测试:
    过滤: test_non_git_ancestors_injected
    层级: 集成
  当 无 git 标记的祖先目录 AGENTS.md 落盘且 cwd 在其更深子目录
  那么 祖先文档以 Project 层标记块在场（fs 根回退为明文行为）

场景: 无全局目录装配保持基线加链
  测试:
    过滤: test_no_global_dir_assembly_keeps_chain
    层级: 集成
  当 共享装配助手收到 None 全局目录参数
  那么 系统提示词含链上文档且无任何 global 标记块、基线完整在场

<!-- 来源: shadow-159-m4-agents-md-auto-load-wiring -->
### Rule: cache-linkage — fingerprint 与守卫

场景: fingerprint 变化触发系统提示词重建
  测试:
    过滤: test_fingerprint_change_triggers_rebuild
    层级: 单元
  当 两次 discover 之间修改指令文件
  那么 fingerprint 变化且重建路径以新内容重组系统提示词（诊断记录可见变更）

场景: 超帽单文档拒绝
  测试:
    过滤: test_oversized_instruction_doc_rejected
    层级: 单元
  当 单个指令文件展开后超过 256KiB 帽
  那么 discover 返回分类错误且错误信息点名该文件路径

场景: 巨型原始文件读取前拒绝
  测试:
    过滤: test_raw_oversize_rejected_before_read
    层级: 单元
  当 落盘原始文件字节超帽但展开后远小于帽（重 frontmatter 形态）
  那么 仍按 Oversized 拒绝且 size 为原始字节数（读取未发生语义）

场景: 链聚合超预算拒绝
  测试:
    过滤: test_chain_aggregate_cap_rejected
    层级: 单元
  当 多份各自低于单文档帽的落盘文档合计超过 1MiB 链帽
  那么 discover 返回 ChainOversized 点名总量与限额、闭边界合计可过

场景: 同层两级文件注入序
  测试:
    过滤: test_same_tier_docs_ordered_root_to_cwd
    层级: 集成
  假设 项目根与其子目录各含一份 Project 层指令文件且内容可辨
  当 装配会话
  那么 根文件标记块出现在子目录文件之前（近者靠后显著）

场景: 装配单点结构守卫
  测试:
    过滤: test_single_discovery_assembly_structural
    层级: 守卫
  假设 shadow-cli 与 shadow-core 生产段源码
  当 扫描 InstructionLoader 使用形态
  那么 生产 discover 调用仅存在于共享装配助手一处（三入口不得各自私接）
