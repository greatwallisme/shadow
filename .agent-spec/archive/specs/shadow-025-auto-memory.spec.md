spec: task
name: "shadow-025-auto-memory"
inherits: project
tags: [m3, memory, dream, done]
depends: [shadow-002-core-loop, shadow-026-subagents]
estimate: 6d
satisfies: [REQ-SHADOW-014]
---
## 意图

实现跨会话结构化记忆：MEMORY.md 索引 + 主题文件 + auto-dream 收敛。
明确排除向量召回，一律结构化文件存储与 LLM 查询选择检索。

**2026-09-02 原地修订（shadow-180 记忆质量重设计第三环）**：用户对 CC 2.1.212
取证（doc/reference/memory-mechanisms-comparison.md）证实纯代码 dream pass 是
「跑了但什么也没变好」的假收敛——CC 的 dream 是 LLM 反思代理。本合约原地修订
将 dream 升级为分叉 LLM 反思代理（四阶段 prompt 对齐 CC generateDreamPrompt），
纯代码 pass 与 `grep_recall`（substring 匹配，非 CC 对应物，生产零调用死面）
随之退役。`.consolidate-lock`、validate-before-write、索引帽三面不变。

**2026-09-23 原地修订（shadow-memory 审核清偿 MEM-3/4/5/6/7）**：存储层输入卫生
与可观测性四则。写侧 `to_markdown` 对 description 折行单行化（frontmatter 方言
是行=键，多行描述要么产生自己解析不回的文件、要么经索引行伪造第二条目），
`index_line` 在构造处同折（append 直传多行描述也锻不出第二行）；读侧
`from_markdown` 跳过空行（与 skills/agents 同族解析器对齐，手写空行不再是
死刑判由，无冒号行仍报错）；写时索引裁剪从静默丢行改为**返回被裁行数**
（`append`/`write_index_capped` 同返，调用方面向用户呈现，读时 WARNING 的
写侧对应面）；扫描帽 200 文件的静默截断文档化（与索引帽同值，索引被手工
删减而文件堆积时才可能触达）；`truncate_index` 空输入 `line_count` 归 0
（`"".split` 的 `[""]` 单例是切分伪影，不是行）。

**2026-09-23 二次原地修订（5dafde2 评审清偿）**：去重键与索引行预算两则。
append 去重从整行子串搜索改为**行内链接槽解析**（`index_line_target` 读
`- [name](target.md)` 形的链接位）——描述是模型可写文本，子串搜索允许一条
「see (a.md) for details」描述锻出 a 主题的去重键、顶掉其索引行；`index_line`
同时把钩子尾部**按单行字节预算裁剪**（字符边界安全）——单行超过整库字节
预算会在写时裁剪里把整索引连同自己裁空。另修正同日修订两处不实陈述：
MEM-5 的「rpc 的 append 调用面」（rpc 无生产 append 面，唯一调用面是
interactive `/remember`）；MEM-6 的「仅手工删减才触达」（append 插入序裁剪
与扫描字典序截断两套次序错位，纯 append 累积越 200 文件即触达）。

## 已定决策

- 目录：`<project_root>/.shadow/memory/`（记忆随项目走，用户定夺 2026-09-01）
- 索引：`MEMORY.md`（无 frontmatter，≤200 行 / 25KB，每行 `- [Title](file.md) — one-line hook`）
- 主题文件：每记忆一 markdown，YAML frontmatter：`name` / `description` / `type`；type 四类：`user` / `feedback` / `project` / `reference`
- 自动写入：会话结束时 fork 受限子代理自动沉淀纠错 / 偏好 / 技术决策
- 召回（无向量）：`MEMORY.md` 常驻 system prompt + **LLM 查询选择主题文件**
  （160 修订版兑现：预取小模型从 manifest 选 ≤5 个主题文件注入；扫描上限
  200 文件）。**grep_recall 删除（2026-09-02 修订）**：substring 匹配选不出
  「名字描述有用但措辞不同」的记忆，且生产零调用死面——被 LLM 选择器取代，
  不留死代码（用户定夺 2026-09-02）
- dream 收敛：`/dream` 手动 + 会话退出自动双触发；**LLM 反思代理（2026-09-02
  修订）**——分叉代理跑四阶段 prompt（CC generateDreamPrompt 同款，去 logs/
  team 段）：Orient 读索引 + skim 主题文件；Gather 找漂移记忆 + grep
  `.shadow/` 会话 JSONL 转录（narrow grep 不整读）；Consolidate 合并新信号进
  既有文件（不造近似重复）、相对日期转绝对（语境级由 LLM 完成，代码词面替换
  退役）、删除被现实反驳的事实；Prune 索引降级超长行（>200 字符行的内容归位
  主题文件）、删 stale/superseded 指针、解决矛盾；附 Reconcile AGENTS.md/
  CLAUDE.md 段（memory stale 删记忆 / 指令文件 stale 标注矛盾交用户）；
  prompt 引用索引帽常量（200 行/25KB）与读时截断 WARNING（160 修订）形成
  反馈环。纯代码 DreamPass 四阶段实现退役删除（用户定夺 2026-09-02）
- `.consolidate-lock` 防并发：LLM 反思 pass 与手动 /dream 共用同一锁；锁语义
  不变（独占创建、1h 陈旧锁可破）
- dream 子代理工具面（2026-09-02 用户定夺）：read/grep/glob 放行 + write/edit
  限 store.dir（ExtractionGate 同族），bash 整体不进注册表（032 注册表层
  边界纪律）
- 退出臂（2026-09-02 用户定夺）：auto_dream_on_exit=true 时 drain(60s) → LLM
  dream，超时键 `[memory] dream_timeout_secs` 默认 120s（非正整数启动报错，
  同族解析纪律）；TUI 状态栏黄色 dreaming... 随起随灭（180 可见性环）
- 描述单行化（2026-09-23 修订，MEM-3）：description 定义为一行 hook——
  `to_markdown` 写盘前把换行折叠为空格（自家写出的文件恒能过自家解析器），
  `index_line` 构造索引行时同折（多行描述永不能伪造第二条索引行）；正文
  body 不折叠（多行是正文的合法形态）
- 空行是排版不是内容（2026-09-23 修订，MEM-4）：`from_markdown` 跳过空行，
  与 skills / agents 的同族 frontmatter 消费者三方一致；无冒号行仍报
  `MalformedLine`（用户的笔误必须浮现，原注释「与 agents/skills 一致」对
  空行语义的不实陈述随之修正）
- 写时裁剪可见（2026-09-23 修订，MEM-5；同日二次修订措辞）：`write_index_capped`
  返回被裁的最旧行数，`append` 原样回传（被裁主题文件留在磁盘，只是索引行
  没了）；interactive `/remember` 的 append 调用方面向用户呈现该计数（rpc
  无生产 append 面，不存在对应呈现义务），与 180 读时 WARNING 构成同构的
  可见性环
- 扫描帽文档化（2026-09-23 修订，MEM-6 用户定夺「仅文档写明」；同日二次
  修订措辞）：`topic_files` 超出 200 的静默截断写死在函数文档（签名不动，
  不设诊断面）——错位成因如实记为 append 插入序裁剪与扫描字典序截断两套
  次序不同，纯 append 累积即可触达；越帽文件的索引行会被任何 settle 重建
  丢弃，不声称「仅手工删减才触达」
- 去重键是解析槽不是子串（2026-09-23 二次修订）：append 去重经
  `index_line_target` 读索引行的链接位（`- [name](target.md)` 形），与
  `index_line` 模板共享 `(name.md)` 坐标但按位置解析——描述文本（模型可写）
  锻不出他主题的去重键；同名 append 仍原位替换自身行
- 索引行单行字节预算（2026-09-23 二次修订）：`index_line` 把钩子尾部裁剪到
  单行预算内（写时字节帽减换行记账；字符边界安全，链接位恒存活）——单行
  超预算会在写时裁剪里把整索引连同自己裁空；预算是兜底不是修剪，普通钩子
  原样直通
- 空索引行数归零（2026-09-23 修订，MEM-7）：`truncate_index` 对空输入报
  `line_count = 0` / `byte_count = 0`

## 边界

### 允许修改
- crates/shadow-memory/**
- crates/shadow-core/src/memory/**
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-config/src/lib.rs
- shadow.toml.example

### 禁止做
- 不引入 embedding / 向量库 / 语义检索
- 不并发执行 dream 而不加锁
- [2026-10-05 批3修订 memory MEM-N3/N8] store 小文件写走原子面（tmp+fsync+rename，
  完成后零 staging 残留，崩溃不留半截索引）；索引读加 25KiB 界（外部超帽文件不再
  整载入内存）；`write_index_capped` 裁剪改头排水单遍 O(n)
- dream 子代理不得获得 store.dir 之外任何写权；bash 不进其工具表
- 纯代码 DreamPass 不得保留双轨（替换退役，用户定夺 2026-09-02）

## 完成条件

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


## 排除范围

- 嵌套子代理运行时（合约 026）
- 向量记忆（明确排除）
- cron 式夜间调度（CC /dream nightly，待调度面立项）
