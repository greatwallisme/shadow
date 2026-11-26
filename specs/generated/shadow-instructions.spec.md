spec: capability
name: "shadow-instructions"
tags: [capability]
satisfies: [REQ-SHADOW-024]
---
## 意图

项目指令文件层（合约 023/159/172）。两条通道，一条进稳定前缀、一条进尾部追加：

- eager（`loader.rs`）——装配时发现 `AGENTS.md` / `CLAUDE.md` 链并构建**稳定系统提示前缀**：
  git root → cwd 逐级收集（无 `.git` 标记时回退到文件系统根），global 层合并在前，同层按
  根→cwd 排序（不是路径字符串排序），同目录并存只取 `AGENTS.md`（`.shadow/AGENTS.md` 不在任何
  一方的兄弟关系里，独立收集），`topic` 同主题按 tier 取最近者。
- lazy（`lazy.rs`）——read 命中 cwd **严格**子目录文件后，下一回合把该目录链上的指令文件以
  `<system-reminder>` 尾部追加（cwd 及以上属 eager 链，永不回流；去重集只增不驱逐，驱逐会重复
  注入）；模型本会话写过的**文件所在目录**断链（判定单位是文件所在目录，不是链层，否则
  `mod/.shadow/AGENTS.md` 能被写进去再经高信任框架回到对话）。

三个易错点已在代码里定死，改这里之前先看它们：路径判定必须 canonicalize 后判界（词法
`starts_with` 会被 `..` 与符号链接骗过）；文件名匹配按 `read_dir` 字节名（大小写不敏感文件系统上
`agents.md` 不能应答 `AGENTS.md` 探测，也不该因此压制 `CLAUDE.md`）；`paths` 证据走树只在装配时
发生一次（证据只认文件，空目录不是证据；非仓库子树同样尊重 `.gitignore`）。

硬不变量：指令前缀是缓存稳定前缀的组成部分——加载时序与拼接次序一变就破缓存，所以 lazy 通道
只能尾部追加。项目未受信前绝不读取项目指令；lazy 通道的信任位由 tracker 自身结构承载
（`Default` 即未武装，`collect` 恒空），不是仅靠 CLI 装配门。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-instructions/**：src/{loader,lazy,lib}.rs 与 tests/discovery.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁未受信时读取任何项目指令文件（零读取零注入，eager 与 lazy 两侧都成立）
- 禁同目录 AGENTS.md 与 CLAUDE.md 同时注入；禁小写 `agents.md` 冒名应答 `AGENTS.md` 探测 （按 `read_dir` 字节名匹配，大小写不敏感文件系统同判）
- 禁路径判定走词法 `starts_with`——必须 canonicalize 后判（`..`/symlink 不得欺骗门）
- 禁 `@import` 越出指令根（路径穿越与树外符号链接一律拒绝并点名）
- 禁把导入文件的 frontmatter 内联进提示词或让其键生效（只取正文）
- 禁注入块定界符可由正文伪造（三档拼写全量转义；指纹与 `changed_vs` 仍哈希原始字节）
- 禁超出单文档 256 KiB 帽或链聚合 1 MiB 帽继续注入；原始字节超帽必须在读取前拒绝
- 禁空目录单独作为裸 `paths` scope 的证据（证据只认文件条目）；禁把 `.gitignore` 排除的生成物 当证据（非仓库子树同样尊重）
- 禁 lazy 通道从 cwd 及以上层级收集（那属 eager 链）；禁去重集做驱逐（会重复注入）
- 禁重复上浮同一跳过的诊断（会话级一次）；禁在 reminder 头部路径里原样带控制字符或尖括号
- 禁另行解析 frontmatter / 列表语法——单源在 `shadow-frontmatter`

## 完成条件

### Rule: discovery — 发现

场景: 逐级发现 等 5 项见证
  标签: critical
  测试:
    过滤: test_hierarchical_discovery
    过滤: test_global_and_project_merge
    过滤: test_within_tier_order_root_toward_cwd
    过滤: test_non_git_ancestors_injected
    过滤: test_without_global_discovery_skips_only_global
    层级: 集成
  假设 逐级发现：cwd 下有多级目录且逐级含 AGENTS.md；全局与项目合并：全局与项目均含指令文件；同层注入序由根向 cwd：仓库根与更深层各一份指令文件（文件名刻意让字节序与注入序相反）；非 git 目录祖先链注入：全程无 `.git` 标记，祖先目录与内层各含 AGENTS.md；无全局目录装配保持链：以 `without_global` 构造 loader，盘上另有一个形似全局目录的位置
  当 逐级发现：会话启动；全局与项目合并：构建系统提示前缀；同层注入序由根向 cwd：装配前缀；非 git 目录祖先链注入：从更深 cwd 装配；无全局目录装配保持链：发现
  那么 以下各条同时成立：
    - 逐级发现：从 cwd 到 git root 逐级收集指令文件（三层各一份）
    - 全局与项目合并：两者均注入且全局内容在前
    - 同层注入序由根向 cwd：仓库根文档先于更深文档出现——不是路径字符串排序
    - 非 git 目录祖先链注入：两份祖先文档都收集，较远祖先在前，且非 cwd 链文档带 `<project.md from …>` 标记
    - 无全局目录装配保持链：该全局目录零读取，链上文档照常收集

### Rule: precedence — 优先级与变更归属

场景: 全局小于项目小于工作区 等 5 项见证
  测试:
    过滤: test_instruction_precedence
    过滤: test_blank_topic_treated_as_undeclared
    过滤: test_change_triggers_cache_rebuild
    过滤: test_changed_vs_detects_tier_migration
    过滤: test_fingerprint_stable_across_checkout_locations
    层级: 集成
  假设 全局小于项目小于工作区：全局、项目、工作区均声明同一 `topic`；空 topic 视同未声明：两份文档的 `topic` 值均为空白；变更归因到具体文件：指令文件内容从 v1 改为 v2；变更归属含 tier 迁移：同一路径同一字节的文档从 Project tier 迁到 Workspace tier；指纹与检出位置无关：两个不同路径的检出目录含字节相同的指令文件
  当 全局小于项目小于工作区：合并；空 topic 视同未声明：合并；变更归因到具体文件：两次 discover 对比；变更归属含 tier 迁移：与迁移前的集合对比；指纹与检出位置无关：各自发现
  那么 以下各条同时成立：
    - 全局小于项目小于工作区：只保留最高优先级者（最近的 workspace 文档），其余同主题文档被吞并
    - 空 topic 视同未声明：两份各自存活互不吞并
    - 变更归因到具体文件：前缀与指纹均变化，`changed_vs` 恰点出该文件
    - 变更归属含 tier 迁移：报为变更（优先级权重变了）；同路径同 tier 同字节则安静
    - 指纹与检出位置无关：指纹相等——指纹哈希逻辑内容而非检出前缀

### Rule: import — @import 展开

场景: @import 传递包含 等 6 项见证
  测试:
    过滤: test_at_import_transitive
    过滤: test_missing_import_errors
    过滤: test_import_inside_code_block_not_expanded
    过滤: test_import_escape_rejected
    过滤: test_imported_frontmatter_stripped_not_inlined
    过滤: test_crlf_frontmatter_parsed
    层级: 单元
  假设 @import 传递包含：指令文件 `@import` 一份又 `@import` 另一份的文件；缺失引用报错并单文档降级：`@import` 指向不存在的文件；代码块内的 @import 不展开：围栏代码块与缩进示例里各写一行 `@import missing.md`；越界 @import 被拒：`@import ../<树外目录>/secret.md`；导入文件 frontmatter 剥离：被导入文件头部带 `topic`/`paths` frontmatter；CRLF frontmatter 解析：指令文件用 CRLF 行尾写 frontmatter（`topic`/`paths`）并有匹配证据
  当 @import 传递包含：解析；缺失引用报错并单文档降级：发现；代码块内的 @import 不展开：解析；越界 @import 被拒：发现；导入文件 frontmatter 剥离：展开导入；CRLF frontmatter 解析：发现
  那么 以下各条同时成立：
    - @import 传递包含：多层递归展开、`@import` 行被替换为被引用正文
    - 缺失引用报错并单文档降级：该文档零贡献，诊断点名缺失目标与「does not exist」，发现整体仍成功
    - 代码块内的 @import 不展开：两处示例逐字保留、不当作指令（故不会因缺文件而失败）
    - 越界 @import 被拒：该文档零贡献，诊断含「escapes the instruction root」，链上其余文档不受影响
    - 导入文件 frontmatter 剥离：只内联正文，frontmatter 不进提示词、其键不生效（主文档 `topic` 仍为 None）
    - CRLF frontmatter 解析：`paths` 按共享列表语法解析、frontmatter 不进正文、正文保留

场景: EOF 处闭合的 frontmatter
  测试:
    过滤: test_instructions_frontmatter_close_at_eof
    层级: 单元
  假设 文件内容以 `---` 结束且无尾随换行
  当 解析
  那么 frontmatter 正常闭合、`topic` 解析成功

### Rule: scope — paths 范围限定（装配时定去留）

场景: 无证据的范围限定文档不注入 等 6 项见证
  测试:
    过滤: test_scoped_doc_without_tree_evidence_dropped
    过滤: test_scoped_doc_with_whitespace_list_evidence_stays
    过滤: test_untrusted_scoped_doc_never_activates
    过滤: test_scoped_bare_scope_empty_directory_dropped
    过滤: test_gitignore_respected_without_repository
    过滤: test_global_tier_scoped_doc_gated_by_project_evidence
    层级: 单元
  假设 无证据的范围限定文档不注入：指令文档声明 `paths: [docs/**]` 且项目树内无匹配文件；共享列表语法与证据激活：`paths` 用空白切分的方括号列表（两个 scope）且树内只匹配其中一个；未受信不激活范围限定文档：项目未受信，而全局层带 `paths` 的匹配证据在盘上存在；空目录不作裸范围证据：文档声明裸 `paths: [src]` 且树内同名目录存在但为空；非仓库尊重 gitignore：无仓库子树内 `.gitignore` 排除了 `generated/`，而 scoped 文档正是 `paths: [generated/**]`；全局层文档按项目证据激活：全局目录含 `paths: [docs/**]` 文档且项目树无匹配文件
  当 无证据的范围限定文档不注入：受信装配；共享列表语法与证据激活：受信装配；未受信不激活范围限定文档：会话装配；空目录不作裸范围证据：受信装配；非仓库尊重 gitignore：受信装配；全局层文档按项目证据激活：装配
  那么 以下各条同时成立：
    - 无证据的范围限定文档不注入：该文档不进合并集
    - 共享列表语法与证据激活：条目按共享语法切成两项，任一有证据即激活
    - 未受信不激活范围限定文档：零树读取，该文档不激活
    - 空目录不作裸范围证据：该文档不注入；目录内写入文件后文档激活
    - 非仓库尊重 gitignore：被忽略条目不作证据，文档不激活
    - 全局层文档按项目证据激活：不注入；项目树出现匹配文件后激活（与项目层同一证据规则，跨 tier 一种语义）

场景: 受信无证据滤除携诊断
  测试:
    过滤: test_trusted_scoped_drop_reports_diagnostic
    层级: 集成
  假设 受信项目含 `paths: [nosuch/**]` 文档且无匹配
  当 装配完成
  那么 滤除并留诊断，点名「no matching file」与具体 scope（非静默）

### Rule: injection — 注入与降级

场景: 稳定前缀注入 等 3 项见证
  标签: critical
  测试:
    过滤: test_stable_prefix_injection
    过滤: test_prefix_content_cannot_forge_block_delimiters
    过滤: test_project_context_degrades_per_document
    层级: 单元
  假设 稳定前缀注入：指令文件未变化；注入块定界符逃逸不可由内容伪造：正文含自身层级与他层级同形的块头/块尾行（workspace 与 project/global 拼写）；单文档失败按文档降级：链上一文档是不可读字节序列、另一份可读
  当 稳定前缀注入：连续两次取注入前缀；注入块定界符逃逸不可由内容伪造：渲染前缀；单文档失败按文档降级：装配 project-context 层
  那么 以下各条同时成立：
    - 稳定前缀注入：前缀字节与指纹均逐字节不变
    - 注入块定界符逃逸不可由内容伪造：每档真实标记各恰一处，伪造的开闭行全部改写为转义拼写（`[escaped-begin-tag]` / `[escaped-end-tag]`），正文其余部分照常在场
    - 单文档失败按文档降级：可读文档照常注入，坏文档携点名诊断（含目录与 UTF-8）跳过——层不整体塌陷

### Rule: sibling-selector — 同目录互斥与选择器

场景: 同目录 AGENTS.md 优先于 CLAUDE.md 等 3 项见证
  测试:
    过滤: test_agents_md_supersedes_sibling_claude_md
    过滤: test_lowercase_sibling_never_matches_selector
    过滤: test_symlinked_doc_escape_rejected
    层级: 单元
  假设 同目录 AGENTS.md 优先于 CLAUDE.md：同目录同时存在 AGENTS.md、CLAUDE.md，且另有一份 `.shadow/AGENTS.md`；小写同名文件不冒名不压制：目录内存在小写 `agents.md` 与 `CLAUDE.md`；符号链接越界文档被拒且根内链接存活：链上指令文档是指向树外文件的符号链接，另一份链接指向根内文件
  当 同目录 AGENTS.md 优先于 CLAUDE.md：发现；小写同名文件不冒名不压制：发现；符号链接越界文档被拒且根内链接存活：发现
  那么 以下各条同时成立：
    - 同目录 AGENTS.md 优先于 CLAUDE.md：只有 AGENTS.md 与 `.shadow/AGENTS.md` 两份入集；CLAUDE.md 不产生第二份段落 （`.shadow/AGENTS.md` 不是任何一方兄弟，独立收集）
    - 小写同名文件不冒名不压制：小写文件不入集、不触发互斥；CLAUDE.md 正常收集（大小写不敏感文件系统同判）
    - 符号链接越界文档被拒且根内链接存活：前者零贡献且诊断点名「escapes the instruction root」与该解析路径；后者内容正常进前缀

### Rule: caps — 尺寸帽

场景: 超帽单文档按文档拒绝 等 3 项见证
  测试:
    过滤: test_oversized_instruction_doc_rejected
    过滤: test_raw_oversize_rejected_before_read
    过滤: test_chain_aggregate_cap_rejected
    层级: 单元
  假设 超帽单文档按文档拒绝：单文档展开后超过 256 KiB 帽（另测：`@import` 内联后超帽、以及恰好落在帽上的闭边界）；巨型原始文件读取前拒绝：落盘原始字节超帽，但剥 frontmatter 后正文远小于帽；链聚合超预算拒绝：六份各自低于单文档帽的文档合计超过 1 MiB 链帽（另有五份的闭边界对照）
  当 超帽单文档按文档拒绝：发现；巨型原始文件读取前拒绝：发现；链聚合超预算拒绝：发现
  那么 以下各条同时成立：
    - 超帽单文档按文档拒绝：超帽文档零贡献且诊断点名路径与帽值；内联超帽归罪主文档；落帽的文档被接受
    - 巨型原始文件读取前拒绝：仍按原始字节拒绝，诊断里的 size 等于盘上字节长度（证明读取未发生）
    - 链聚合超预算拒绝：返回分类错误点名总量与限额、文案含「aggregate cap」；五份未越帽时全部接受

### Rule: trust — 信任门

场景: 未信任项目不加载
  测试:
    过滤: test_untrusted_project_not_loaded
    层级: 单元
  假设 项目未被信任，且其指令文件本身写了一条会失败的 `@import`
  当 会话启动
  那么 项目指令零读取零注入（连失败路径都没走过）

### Rule: lazy-collect — 尾部追加通道

场景: 逐层收集 等 6 项见证
  测试:
    过滤: test_directory_chain_collected_per_level
    过滤: test_should_trigger_strict_subdirectory_only
    过滤: test_lazy_same_dir_agents_md_preferred
    过滤: test_dotslash_and_dots_trigger_paths_normalize_to_one_dedup_key
    过滤: test_chain_levels_above_cwd_contribute_nothing
    过滤: test_chain_aggregate_cap_bounds_one_turn
    层级: 单元
  假设 逐层收集：cwd 下两层各含 AGENTS.md，read 命中落在更深层；仅严格子目录触发：三个候选路径：cwd 的严格子目录文件、cwd 自身文件、cwd 之外的绝对路径；同目录 AGENTS.md 优先：目录内并存 AGENTS.md 与 CLAUDE.md；规范触发路径归一为单一去重键：同一目录下两个不同文件触发，随后同目录再触发一次；cwd 以上层级零贡献：一个含 `..` 段的非规范触发路径（词法链会越过 cwd），而 cwd 层有指令文件；单回合聚合帽封顶：八个 200 KiB 的文档各在其目录触发
  当 逐层收集：收集；仅严格子目录触发：判定是否触发；同目录 AGENTS.md 优先：收集；规范触发路径归一为单一去重键：收集；cwd 以上层级零贡献：收集；单回合聚合帽封顶：收集
  那么 以下各条同时成立：
    - 逐层收集：两层都贡献，近 cwd 的那份在前、更深的那份在后，正文逐字对应
    - 仅严格子目录触发：只有严格子目录为真（cwd 层属 eager 链，永不从 lazy 通道回流）
    - 同目录 AGENTS.md 优先：只注入 AGENTS.md
    - 规范触发路径归一为单一去重键：只注入一份、去重集只增一个键；下一回合同目录再读注入为空
    - cwd 以上层级零贡献：每一层都按 canonical cwd 重新锚定，非严格后代全部丢弃，零注入（cwd 层属 eager 领地）
    - 单回合聚合帽封顶：前六份注入（越过 1 MiB 前的预检仍放行），第七、八份拒绝且各自留「aggregate」诊断

场景: 非普通文件跳过 等 4 项见证
  测试:
    过滤: test_non_regular_file_skipped
    过滤: test_oversized_file_skipped_with_warning
    过滤: test_unreadable_file_skipped_not_fatal
    过滤: test_seed_injected_restores_dedup_set
    层级: 单元
  假设 非普通文件跳过：一个目录被命名为 `CLAUDE.md`；超大文件跳过并告警：同层一份超帽文件与一份正常 `.shadow/AGENTS.md`；不可读文件不致命：链上一份文档在触发与收集之间被删除；resume 后回种去重集：会话恢复时以持久化的注入事件路径回种新的 tracker
  当 非普通文件跳过：收集；超大文件跳过并告警：收集；不可读文件不致命：收集；resume 后回种去重集：同目录再次被读
  那么 以下各条同时成立：
    - 非普通文件跳过：它不被当作文件读取，留「not a regular file」诊断；同轮普通文件照常注入
    - 超大文件跳过并告警：只注入正常那份，跳过分录点名路径与帽原因
    - 不可读文件不致命：它零注入且收集不失败，更深层文档照常注入；文件恢复后下一轮正常注入
    - resume 后回种去重集：注入为空（恢复后不重复注入）

### Rule: lazy-trust-write — 断链与诊断

场景: 未武装 tracker 结构性惰性 等 6 项见证
  测试:
    过滤: test_default_tracker_is_structurally_inert
    过滤: test_model_written_directory_skips_injection
    过滤: test_model_written_shadow_subdir_instruction_suppressed
    过滤: test_model_written_denial_surfaces_once_per_session
    过滤: test_lazy_skip_diagnostics_deduped_across_arms
    过滤: test_take_denials_consumes_log
    层级: 单元
  假设 未武装 tracker 结构性惰性：以 `Default` 构造的 tracker（未受信）有了一个真实触发；模型写过的目录跳过注入：模型写过 `crates/demo/src/lib.rs`，该目录与其上层各有一份指令文件；模型写的 .shadow 指令文件同样被抑制：模型写过 `mod/.shadow/AGENTS.md`（判定单位是文件所在目录，不是链层 `mod`）；同一跳过每次会话只上报一次：模型写过的目录被连续两回合读；各跳过臂共享同一诊断去重集：一个不可读（非 UTF-8）的模块级文档被连续两回合触发；取走诊断即消费：一次跳过后第一次取走诊断
  当 未武装 tracker 结构性惰性：收集；模型写过的目录跳过注入：收集；模型写的 .shadow 指令文件同样被抑制：收集；同一跳过每次会话只上报一次：收集两次；各跳过臂共享同一诊断去重集：收集两次；取走诊断即消费：再次取走
  那么 以下各条同时成立：
    - 未武装 tracker 结构性惰性：返回空——信任规则由 tracker 结构承载，不只靠 CLI 装配门
    - 模型写过的目录跳过注入：只注入未被写的那层，跳过分录留「model-written」诊断并点名文件
    - 模型写的 .shadow 指令文件同样被抑制：该指令文件永不注入，诊断点名「model-written」与 `.shadow`
    - 同一跳过每次会话只上报一次：首回合留一条诊断，次回合不再重复（抑制每回合重新武装，诊断不重新武装）
    - 各跳过臂共享同一诊断去重集：「unreadable … UTF-8」诊断恰好出现一次，路径走后半段，两回合都零注入
    - 取走诊断即消费：第二次为空——跳过每回合只浮出一次

### Rule: lazy-render — reminder 渲染面

场景: reminder 消息形态 等 3 项见证
  测试:
    过滤: test_reminder_message_form
    过滤: test_lazy_doc_body_sanitized_before_injection
    过滤: test_reminder_header_path_flattened
    层级: 单元
  过滤: test_reminder_envelope_matches_protocol_copy
  假设 reminder 消息形态：一份路径与正文；正文注入前清洗：正文含不可见方向覆盖符与伪造的 `</system-reminder>` 闭合；reminder 头部路径扁平化：路径里含换行与尖括号；信封常量与 protocol 副本：`shadow-protocol` 侧的 `REMINDER_OPEN`/`REMINDER_CLOSE` 拷贝
  当 reminder 消息形态：渲染 reminder；正文注入前清洗：渲染 reminder；reminder 头部路径扁平化：渲染 reminder；信封常量与 protocol 副本：逐字节比对两 crate 的常量
  那么 以下各条同时成立：
    - reminder 消息形态：形如 `<system-reminder>\nContents of <absolute path>:\n\n<body>\n</system-reminder>`
    - 正文注入前清洗：不可见符被剥除、伪造闭合被中性化，正文合法内容保留，ASCII 闭合恰剩一处 （包装器自身），包裹形态不变
    - reminder 头部路径扁平化：头部路径无换行、无尖括号，正文以标准闭合结尾（去重键与事件载荷仍用原路径）
    - 信封常量与 protocol 副本：两端拼写逐字节相等——副本漂移会让渲染侧认不出本 crate 产出的信封
