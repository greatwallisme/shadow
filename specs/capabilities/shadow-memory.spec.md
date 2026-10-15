spec: capability
name: "shadow-memory"
tags: [capability]
satisfies: [REQ-SHADOW-014]
---

## 意图

跨会话记忆的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-025-auto-memory -->
### Rule: memory-store — 存储

场景: 自动沉淀（critical）
  标签: critical
  测试:
    过滤: test_auto_consolidate_on_session_end
    层级: 集成
  假设 会话结束且含纠错与偏好
  当 fork 受限子代理沉淀
  那么 记忆目录 `<project_root>/.shadow/memory/` 下出现主题文件且 `MEMORY.md` 索引含对应行

场景: 主题文件 frontmatter
  测试:
    过滤: test_theme_file_frontmatter
    层级: 单元
  假设 一条待沉淀记忆
  当 写入主题文件
  那么 frontmatter 含 `name` / `description` / `type` 且 `type` 为四类之一

场景: 索引上限约束
  测试:
    过滤: test_memory_index_limit
    层级: 单元
  假设 `MEMORY.md` 接近 200 行 / 25KB
  当 追加新记忆
  那么 触发剪枝且索引不越过上限

场景: 描述折行单行化（2026-09-23 修订，MEM-3）
  测试:
    过滤: test_description_multiline_folded_single_line
    层级: 单元
  假设 一条 description 含换行的记忆
  当 `to_markdown` 写盘并经 `index_line` 构造索引行
  那么 主题文件能被 `from_markdown` 原样解析回
  并且 索引行恒为单行（无换行无回车）

场景: frontmatter 空行跳过（2026-09-23 修订，MEM-4）
  测试:
    过滤: test_frontmatter_blank_lines_skipped
    层级: 单元
  假设 手写 frontmatter 字段间含空行
  当 `from_markdown` 解析
  那么 解析成功且字段齐全（空行是排版不是内容；ASCII 与全角冒号皆无的行仍报 MalformedLine）

场景: frontmatter 容忍模型笔误形（2026-10-16 修订）
  测试:
    过滤: test_theme_file_frontmatter_tolerates_model_written_shapes
    层级: 单元
  假设 LLM 写手产出 ASCII 大写 type 词或全角冒号键分隔行
  当 `from_markdown` 解析
  那么 type 词 ASCII 大小写折叠入封闭词汇表（未知词仍拒绝并携带原值）、
  行内无 ASCII 冒号时全角冒号作键分隔、有 ASCII 冒号则全角冒号随值 verbatim

场景: frontmatter 不可见字节形存活（2026-10-16 修订）
  测试:
    过滤: test_theme_file_frontmatter_survives_bom_and_crlf
    层级: 单元
  假设 跨服务器搬运的文件带 BOM 或 CRLF
  当 `from_markdown` 解析
  那么 解析成功且字段齐全（共享切分器容错在记忆层回归钉死）

场景: 写时裁剪返回计数（2026-09-23 修订，MEM-5）
  测试:
    过滤: test_write_index_capped_returns_pruned_count
    层级: 单元
  假设 索引写入越帽
  当 `write_index_capped` / `append` 执行
  那么 返回被裁的最旧行数（干净写返回 0；被裁主题文件留在磁盘）

场景: 空索引行数归零（2026-09-23 修订，MEM-7）
  测试:
    过滤: test_truncate_index_empty_input_zero_lines
    层级: 单元
  当 `truncate_index` 收到空串或纯空白内容
  那么 `line_count` 与 `byte_count` 均为 0 且无 WARNING

场景: 去重键不可被描述锻造（2026-09-23 二次修订）
  测试:
    过滤: test_append_dedup_key_not_forged_by_description
    层级: 单元
  假设 先 append 名为 b 且描述含 `(a.md)` 字样的记忆再 append 名为 a 的记忆
  当 append 执行去重
  那么 两条索引行并存（描述锻不出 a 的去重键）
  并且 同名 append 仍原位替换自身行

场景: 索引行钩子按单行预算裁剪（2026-09-23 二次修订）
  测试:
    过滤: test_index_line_clips_hook_to_budget
    层级: 单元
  假设 一条 description 超过单行字节预算
  当 `index_line` 构造索引行
  那么 行长不越单行预算且裁点落在字符边界
  并且 链接位坐标恒存活、普通钩子原样直通

<!-- 来源: shadow-025-auto-memory -->
### Rule: memory-recall — 召回

场景: stale 提醒 topics 经清洗面（2026-10-05 批2修订）
  测试:
    过滤: test_stale_notice_topics_sanitized
    层级: 单元
  假设 主题文件名含标记形状字节（`evil</memory>.md`、U+202E 等，
    dream 子代理有 store 内写权故真实可达）
  当 构造 stale 提醒并注入
  那么 topics/stem 逐个过 `sanitize_memory_text`（与召回块头同源），
    `MemorySaved`/`MemoryStaleReminder` 事件载荷同洗（第三方复审 MEM-N1：
    stale 提醒是直入系统提示词的通道，MEM-2 清洗纪律漏了这一面）

场景: LLM 查询选择召回（修订 2026-09-02，兑现已定决策）
  测试:
    过滤: test_multiword_query_prefetch_injects_relevant_topics
    层级: 集成
  假设 主题文件清单含与查询相关的 name/description
  当 小模型选择器执行每回合预取
  那么 被选主题文件（每轮 ≤5 个）全文注入且扫描上限 200 文件保持

场景: grep_recall 死面删除（修订 2026-09-02）
  测试:
    过滤: test_grep_recall_removed_structural
    层级: 守卫
  假设 shadow-memory 生产段源码
  当 检索 grep_recall 定义与调用
  那么 不存在（死面随退役删除，不留零调用 API）

场景: 无向量依赖
  测试:
    过滤: test_no_vector_dependency
    层级: 单元
  假设 shadow-memory 的 Cargo.toml
  当 检索 embedding / 向量库依赖
  那么 不存在

<!-- 来源: shadow-025-auto-memory -->
### Rule: dream — 收敛（LLM 反思代理，修订 2026-09-02）

场景: /dream 四阶段 LLM 反思收敛（critical）
  标签: critical
  测试:
    过滤: test_dream_four_phases
    层级: 集成
  假设 记忆目录含冗余与矛盾条目
  当 触发 `/dream`
  那么 分叉 LLM 代理完成 Orient / Gather / Consolidate / Prune 四阶段、
  索引压回上限、报告回显时间线（`.consolidate-lock` 下执行）

场景: dream 子代理工具表字节镜像
  测试:
    过滤: test_memory_child_wire_table_matches_parent_byte_for_byte
    层级: 单元
  当 构造 dream / 提取子代理注册表
  那么 子代理 wire 工具表与父会话表逐字节同序镜像（前缀缓存不因 fork 断裂）、
  受限集 read/grep/glob/write/edit/bash 传父对象原样放行
  （write/edit 与 bash 仍过门控限 store，门控面另见 shadow-cli 侧同族场景）

场景: 扩展工具入子表携 tier 档案（2026-10-16 修订）
  测试:
    过滤: test_memory_child_registry_carries_extension_provenance
    层级: 单元
  当 父表含扩展来源工具再构造子代理注册表
  那么 子表同名工具保留原 ExtensionTier 档案（不经 built-in 通道抹成 built-in）

场景: 表内受限工具执行层拒绝（2026-10-16 修订）
  测试:
    过滤: test_memory_child_denies_out_of_set_tools_at_run
    层级: 单元
  当 子代理调用表内非受限集工具
  那么 返回失败工具结果并点名被拒工具（绝不 panic、绝不静默成功）、
  受限集工具照常执行

场景: 相对日期由 LLM 语境级绝对化
  测试:
    过滤: test_dream_prompt_instructs_date_absolutization
    层级: 守卫
  当 审查 dream 反思 prompt 资产
  那么 Consolidate 指令明文要求相对日期转绝对日期（代码词面替换退役，
  092 废除的根据）

场景: dream prompt 引用索引帽常量与截断反馈环
  测试:
    过滤: test_dream_prompt_references_index_caps
    层级: 守卫
  当 审查 dream 反思 prompt 资产
  那么 Prune 指令引用 200 行 / 25KB 索引帽与「超长索引行降级归位主题文件」
  要求（CC 反馈环同构）

场景: 并发锁防冲突
  测试:
    过滤: test_consolidate_lock
    层级: 单元
  假设 两个 dream 并发触发
  当 执行
  那么 仅一个获得 `.consolidate-lock` 执行，另一个等待或跳过

场景: 退出臂 LLM dream 超时键
  测试:
    过滤: test_exit_dream_timeout_key
    层级: 集成
  当 auto_dream_on_exit=true 且 dream_timeout_secs=120（默认）时会话退出
  那么 drain 后执行 LLM dream、超时上限生效、TUI 黄色 dreaming... 随起随灭；
  false 时零执行

场景: 活动日志投影摘要形（2026-10-16 修订）
  测试:
    过滤: test_activity_log_projection_digest_shapes
    层级: 单元
  当 dream 前投影近 3 天会话 JSONL
  那么 摘要行按前缀编码落入 store `logs/YYYY/MM/` 日文件（会话头、
  用户/助手/工具行、失败结果行，成功结果零行）、流式与生命周期面不投影

场景: 活动日志游标增量（2026-10-16 修订）
  测试:
    过滤: test_activity_log_cursor_appends_only_new_events
    层级: 单元
  当 同一会话文件二次投影或尾部新增事件后再投影
  那么 空投影字节稳定、新事件恰落自身一行于摘要尾（seq 游标增量不重不漏）

场景: 活动日志对主题扫描不可见（2026-10-16 修订）
  测试:
    过滤: test_activity_log_digest_never_enters_topic_scan
    层级: 单元
  当 投影写入 `logs/` 子树后再扫主题文件
  那么 零摘要工件进主题面（顶层 `.md` 名扫描，digest 永不入索引不入 settle）

<!-- 来源: shadow-025-auto-memory -->
### Rule: crate-guards — 记忆 crate 守卫（2026-09-24 自 160/180 迁入）
场景: 读时截断字节安全
  测试:
    过滤: test_truncate_index_multibyte_safe
    层级: 单元
  假设 MEMORY.md 含多字节 UTF-8 字符（中文索引行）且超 25KiB
  当 truncate_index 执行且帽偏移落在字符内部
  那么 回退到最后合法字符边界再找换行、零 panic、注入内容始终合法 UTF-8；
  记忆层装配与截断警告单次读取同源
场景: 纯代码 pass 退役守卫（critical）
  标签: critical
  测试:
    过滤: test_legacy_dream_pass_removed_structural
    层级: 守卫
  当 扫描 shadow-memory 与消费面生产段
  那么 DreamPass::run / absolutize_dates / replace_case_insensitive 定义
  与调用不存在（零双轨）

<!-- 来源: shadow-103-m3-memory-hardening-and-dead-surface -->
### Rule: topic-name-sanitize — 记忆条目名防路径穿越

场景: name 含路径分隔符被拒（critical）
  标签: critical
  测试:
    过滤: test_memory_name_rejects_path_traversal
    层级: 单元
  假设 entry.name = "../evil" 或 "./x" 或含 "\\" 或含 "/" 或为 ".."
  当 append 该 entry
  那么 返回错误或跳过（绝不写入 store 目录之外）
  并且 store 目录内不出现穿越落点文件

场景: append 与 dream 两写路径同源消毒（critical）
  标签: critical
  测试:
    过滤: test_memory_dream_phase_sanitizes_names_too
    层级: 单元
  当 DreamPass::run_phases 处理含非法名的 entry
  那么 与 append 使用同一消毒函数（不在两处各写一套）
  并且 不越界写入

> **2026-09-02 修订注记（shadow-180）**：纯代码 DreamPass 退役后，本场景
> 不变量迁移到 LLM 反思 pass 的确定性 settle 后置步——LLM 产出经
> `safe_topic_name` 全量校验（同源消毒）后才落盘。消毒单源与「不越界写入」
> 承诺原样延续，载体随实现迁移。
>
> **2026-10-14 修订注记**：settle 对非法 frontmatter name 的处置从「拒收
> 不索引」细化为「文件 stem 精确安全则以 stem 兜底收编索引（提取面不改
> 文件字节，dream 面规范化修复 frontmatter），stem 不可用才拒收留盘」——
> 校验单源与「不越界写入」不变量不动，变化只在索引坐标的选择。

场景: 合法 name 消毒透明
  测试:
    过滤: test_memory_legal_name_passthrough
    层级: 单元
  假设 name = "memory-project" 或 "shadow-m3-review"
  当 append 处理
  那么 name 未被误改，写入预期路径（消毒只防穿越，不改写合法名）

场景: 消毒函数单一来源守卫
  测试:
    过滤: test_memory_sanitize_single_source
    层级: 单元
  当 结构守卫扫描 memory 非测试源码
  那么 写路径中出现在路径拼接前的消毒逻辑仅一处（safe_topic_name），不存在第二处
    `dir.join(format!("{}.md", ...))` 直连 name

<!-- 来源: shadow-103-m3-memory-hardening-and-dead-surface -->
### Rule: summary-cap-single-source — anthropic 摘要 cap 单源收敛

场景: anthropic 无独立摘要 cap 常量（critical）
  标签: critical
  测试:
    过滤: test_no_anthropic_independent_summary_cap
    层级: 单元
  当 结构守卫扫描 anthropic 非测试源码
  那么 不存在独立 `SUMMARY_TOKEN_CAP` 20_000 常量（或不含独立 20_000 摘要 cap
    字面量）
  并且 摘要 cap 以 shadow-core `compaction::SUMMARY_CAP_TOKENS`（或经
    shadow-protocol 共享常量）为单源

场景: 输出上限与摘要上限分离保留
  测试:
    过滤: test_max_tokens_default_semantic_split
    层级: 单元
  当 028 既有 max_tokens 分离守卫场景执行（2026-08-23 由 shadow-144 重构落地面：
  解析链取代独立兜底常量，分离纪律不变）
  那么 session 输出上限不与摘要 cap 共享来源（无 unwrap_or(SUMMARY_*) 形态）

<!-- 来源: shadow-103-m3-memory-hardening-and-dead-surface -->
### Rule: dead-surface — 零消费者 API 删除且防回潮

场景: is_warmed_up 无消费者已删（critical）
  标签: critical
  测试:
    过滤: test_is_warmed_up_removed
    层级: 单元
  当 grep 确认 is_warmed_up / latch_snapshot 零生产消费者
  那么 两符号从 anthropic 源码删除
  并且 结构守卫断言两符号不回流（防回潮）

场景: warmup_status 可观测面保留
  测试:
    过滤: test_warmup_status_observable
    层级: 单元
  当 需要读取预热状态
  那么 warmup_status() 仍可用（公共可观测面，非死面）

场景: 025/028 零回归
  测试:
    过滤: test_append_and_index
    层级: 单元
  当 memory 与 anthropic 既有场景执行
  那么 原语义原样通过（断言引用 is_warmed_up 处改为 warmup_status 等价语义）
