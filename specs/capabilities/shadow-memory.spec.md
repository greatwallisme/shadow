spec: capability
name: "shadow-memory"
tags: [capability]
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
  那么 解析成功且字段齐全（空行是排版不是内容；无冒号行仍报 MalformedLine）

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

场景: dream 子代理工具面受限
  测试:
    过滤: test_dream_agent_tool_surface_restricted
    层级: 单元
  当 构造 dream 子代理注册表
  那么 read/grep/glob 放行、write/edit 仅 store.dir、bash 零注册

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
