spec: capability
name: "shadow-memory"
tags: [capability]
satisfies: [REQ-SHADOW-014]
---

## 意图

跨会话结构化记忆（contract 025；180 修订）。记忆 = 纯 markdown 主题文件目录 +
`MEMORY.md` 索引——**无向量、无 embedding、无语义检索（PRD §1.3 硬约束）**；
grep/索引常驻 + 每回合 LLM 选择是设计决定，不是欠账。本 crate 只管 store 与文件
事实：打开/追加/索引读写/截断/锁/扫描；召回、自动提取、dream 反思业务环在
shadow-core（160/180）。

四条硬不变量：

1. **索引行格式跨 crate 单源**（contract 109，2026-11-02 瘦身）。`index_line` 是唯一
   `- name — hook` 构造器，本 crate `append` 与 shadow-core settle
   共用；守卫扫两份记忆源生产段恰一处模板。名字每行只出现一次——旧链接形
   `- [name](name.md) — hook` 把名字写两遍，143 条真实记忆因此超出 25 KiB
   帽、字母序最前的条目被写时裁剪吃掉。去重按**行首名字槽解析**
   （`index_line_name`）匹配、禁回退整行子串——描述是模型写的文本，可锻键；
   解析同时认旧链接形，迁移不堆重复行
2. **条目名消毒单源**（contract 103）。`safe_topic_name` 只拒不改：append 与
   dream settle 两写路径拼接前同源拦截路径穿越；消毒名即文件名即索引键
   （坐标统一）
3. **写时裁剪可见、读时截断带警告**。`write_index_capped`/`append` 返回挤出
   计数（MEM-5）；`truncate_index` 双帽（200 行/25 KiB）截断且 WARNING 面模型
   可见（180-D）；读侧有界（MEM-N8，CJK 中点截断不再 wipe 索引）
4. **原子小文件写**（MEM-N3）。tmp+fsync+rename，崩溃后旧完整文件或新完整文件，
   绝无就地截断；临时名 clamp 64 字节防 ENAMETOOLONG

`DreamPass`/`grep_recall`/`absolutize_dates` 已退役删除（防回潮结构守卫钉死），
勿复活；锁文件（`.consolidate-lock` 瞬态 RAII + `.consolidation-stamp` 持久时间锚）
为 LLM 反思传递保留。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-memory/**：src/lib.rs、src/tests.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁引入向量/embedding/语义检索依赖——记忆=结构化 markdown（no_vector 结构守卫 钉 Cargo.toml 不含 embedding/vector/qdrant/semantic 四词）
- 禁复活已退役机械 dream 面——DreamPass/grep_recall/absolutize_dates 等符号零残留 （结构守卫钉死）
- 禁自写 frontmatter 切分——shadow-frontmatter 唯一单源
- 禁手写 `- name — hook` 索引行模板——index_line 唯一构造器（跨 crate 守卫）
- 禁去重回退整行子串匹配——必须解析行首名字槽（描述可锻键，5dafde2 修订）
- 禁让原始条目名直达路径拼接——safe_topic_name 唯一消毒面（103 单源结构守卫）
- 禁重写被拒名——拒绝即拒绝，不静默改名落盘
- 禁复活 grep-recall 检索面——LLM 选择预取（160 修订）取代之
- 禁在本 crate 直写召回/提取/dream 业务环——消费面在 shadow-core（memory/ 模块）

## 完成条件

### Rule: topic-file-format — 主题文件格式与解析

场景: 主题文件 frontmatter 往返与封闭类型词 等 6 项见证
  测试:
    过滤: test_theme_file_frontmatter
    过滤: test_theme_file_frontmatter_malformed_line_errors
    过滤: test_theme_file_frontmatter_tolerates_model_written_shapes
    过滤: test_theme_file_frontmatter_survives_bom_and_crlf
    过滤: test_frontmatter_blank_lines_skipped
    过滤: test_description_multiline_folded_single_line
    层级: 单元
  假设 主题文件 frontmatter 往返与封闭类型词：一条 entry 序列化后再解析；对照 type: vector 非法值；畸形行报错不跳过：frontmatter 某行无冒号（用户笔误）；模型书写形态容错：四形态：type 首字母大写、全角冒号键分隔、行内已有 ASCII 冒号时全角冒号、 未知词 Wizard；BOM 与 CRLF 字节形态容错：跨服务器文件带 BOM 或 CRLF；空行是排版非内容：字段间插空行；多行描述折叠单行：entry 描述含换行与 CRLF；对照 index_line 多行描述
  当 主题文件 frontmatter 往返与封闭类型词：to_markdown/from_markdown 往返；畸形行报错不跳过：from_markdown 解析；模型书写形态容错：from_markdown 解析；BOM 与 CRLF 字节形态容错：from_markdown 解析；空行是排版非内容：from_markdown 解析；多行描述折叠单行：to_markdown 序列化、index_line 构造
  那么 以下各条同时成立：
    - 主题文件 frontmatter 往返与封闭类型词：四字段原样落位；非法类型报 InvalidType 且错误文案点名 vector 原文与 user/feedback/project/reference 四合法词——dream/reflection 写家自造类别时 settle 诊断可见合法词汇
    - 畸形行报错不跳过：报 MalformedLine 而非静默跳过该字段
    - 模型书写形态容错：ASCII 大小写折叠入合法词（词汇表仍封闭，错误携原值）；无 ASCII 冒号行 全角冒号作键分隔；有 ASCII 冒号行全角冒号随值 verbatim；Wizard 拒绝携原文
    - BOM 与 CRLF 字节形态容错：两种字节形态均解析正确——传输后读得干净的文件绝不拒绝解析
    - 空行是排版非内容：三字段正确落位——手工空行不再令文件不可解析（MEM-4，与 skills/agents frontmatter 消费同族一致）
    - 多行描述折叠单行：文件描述折行为单行（自家写永远可被自家解析回）；索引行保持单行—— 直接 append 多行描述不可锻第二条索引样行（MEM-3）

### Rule: name-sanitization — 条目名消毒（contract 103）

场景: 路径穿越名拒绝 等 5 项见证
  标签: critical
  测试:
    过滤: test_memory_name_rejects_path_traversal
    过滤: test_memory_name_rejects_path_traversal_109
    过滤: test_memory_legal_name_passthrough
    过滤: test_memory_dream_phase_sanitizes_names_too
    过滤: test_memory_sanitize_single_source
    过滤: test_dream_agent_tool_surface_restricted
    层级: 单元
  假设 路径穿越名拒绝：九类恶名：../evil、./x、..、a/b、a\b、.hidden、含空格、含 tab、空串；合法名原样通过：四合法名：memory-project、shadow-m3-review、a、A_b-9；dream settle 同名消毒：settle 读回路径含手工 planted 的 ../escape 主题文件；消毒单源结构守卫：生产源被扫；settle 工具面守卫：settle 写路径产名
  当 路径穿越名拒绝：append；合法名原样通过：safe_topic_name + append；dream settle 同名消毒：settle 验证序列跑；消毒单源结构守卫：检查路径拼接；settle 工具面守卫：safe_topic_name 拦截
  那么 以下各条同时成立：
    - 路径穿越名拒绝：全部 InvalidName 拒绝；store 父目录无 evil.md 落地——拒绝名永不写出 store 外
    - 合法名原样通过：消毒器原样返回、文件按原名落盘——只拒不改
    - dream settle 同名消毒：穿越名被同一 safe_topic_name 拒绝；store 外无 escape.md 落地—— settle 写路径与 append 同源消毒
    - 消毒单源结构守卫：无 dir.join(format!("{}.md", entry.name)) 原始名拼接；safe_topic_name 存在——所有主题路径拼接走消毒名
    - settle 工具面守卫：../escape 拒、bash-injection 通过——dream 管线任意处产出的非法名 写前即拒

### Rule: index-coordinate — 索引坐标系统（contract 109；2026-11-02 瘦身形）

场景: 追加与索引基线 等 6 项见证
  测试:
    过滤: test_append_and_index
    过滤: test_append_and_index_109
    过滤: test_append_same_topic_dedups_index
    过滤: test_append_trimmed_name_index_matches_file
    过滤: test_index_file_lines_uniform_format
    过滤: test_index_line_single_source
    过滤: test_append_dedup_key_not_forged_by_description
    层级: 单元
  假设 追加与索引基线：两次 append 不同主题；同名追加去重：同主题两次 append；空白填充名三坐标统一：主题名带首尾空白；索引行统一格式：三主题 append 后读回索引；索引行跨 crate 单源结构守卫：扫本 crate 与 shadow-core memory 生产源；去重键不可被描述伪造：b 的描述写 see a for details，随后 append a，再 append 描述尾巴伪造整行形状的 c
  当 追加与索引基线：append；同名追加去重：第二次 append；空白填充名三坐标统一：append；索引行统一格式：逐行检查；索引行跨 crate 单源结构守卫：数 format!("- {name} — ") 模板；去重键不可被描述伪造：append 三主题
  那么 以下各条同时成立：
    - 追加与索引基线：各主题文件落盘、索引行含两主题——追加不丢先前行
    - 同名追加去重：索引恰一条该主题行且为 `- name — hook` 形——重追加就地替换不堆叠（109）
    - 空白填充名三坐标统一：文件/索引行/去重键同用 trim 后名——旧代码 trim 落文件却索引原名的不一致 封死
    - 索引行统一格式：行首即主题名、不含 `](` 链接、名字每行只出现一次——旧链接形重复名字占掉半个字节帽
    - 索引行跨 crate 单源结构守卫：两 crate 生产段恰一处模板；index_line 公开可跨 crate 调；core settle 消费 单源而非手写；`- {name} — ` 模板恰出现一次；index_line_name 解析消费 至少两处
    - 去重键不可被描述伪造：三主题各保一行、b 与 a 行存活、c 的描述尾巴不产生坐标——按行首名字槽去重，模型写的描述不可替换别主题行（5dafde2）

场景: 单行钩预算裁剪
  测试:
    过滤: test_index_line_clips_hook_to_budget
    层级: 单元
  假设 超长中文钩
  当 index_line 构造
  那么 行不超单行字节预算、UTF-8 有效、名字坐标存活；普通钩逐字保留—— 单行超预算不再连自身把整个索引裁空

场景: 旧链接行就地迁移与旧形可解析
  测试:
    过滤: test_index_line_name_parses_compact_and_legacy
    过滤: test_append_migrates_legacy_line_in_place
    层级: 单元
  假设 盘上一份 2026-11-02 之前写下的链接形索引：alpha 行为 `- [alpha-topic](alpha-topic.md) — 旧钩`，另有一条 other 行；解析形态对照：紧凑形、旧链接形、尾巴伪造形、无分隔符形、名字带空格形、链接目标与标签不一致形
  当 解析同一主题的名字；随后 append 该主题
  那么 紧凑形与旧链接形解析出同一个名字、伪造尾巴只解析出自身名字、其余畸形形返回 None；append 后旧行被就地替换成紧凑形、行数不变、兄弟行不受影响——格式迁移不堆叠重复行

### Rule: index-caps — 索引双帽与截断

场景: 写时索引帽与裁剪计数 等 6 项见证
  标签: critical
  测试:
    过滤: test_memory_index_limit
    过滤: test_write_index_capped_returns_pruned_count
    过滤: test_write_index_capped_prunes_oldest_first
    过滤: test_truncate_index_empty_input_zero_lines
    过滤: test_truncate_index_under_caps_passthrough
    过滤: test_truncate_index_over_line_cap
    层级: 单元
  假设 写时索引帽与裁剪计数：索引先填满 200 行、再追加一条、再写超大行；裁剪计数返回可见：写 203 行、干净写、append 过帽三形态；最旧在前裁剪顺序：1000 行写入；空索引零行：空串与纯空白两形态；双帽下直通：双行短索引；超行帽截断：217 行索引
  当 写时索引帽与裁剪计数：append/write_index_capped；裁剪计数返回可见：各调 write_index_capped/append；最旧在前裁剪顺序：write_index_capped；空索引零行：truncate_index；双帽下直通：truncate_index；超行帽截断：truncate_index
  那么 以下各条同时成立：
    - 写时索引帽与裁剪计数：读回不超行帽、新行在场、字节帽亦守
    - 裁剪计数返回可见：返回挤出计数恰 3/0/1；最旧行从索引消失（其主题文件仍在盘）—— 写时裁剪是返回值不再是静默丢失
    - 最旧在前裁剪顺序：挤出恰 800、首条幸存行为 topic-0800——头排出保持幸存行顺序
    - 空索引零行：line_count/byte_count 均 0、无截断标记、WARNING 空——[""] 分裂伪影 不是行（MEM-7）
    - 双帽下直通：内容原样、两标记 false、WARNING 空
    - 超行帽截断：恰前 200 行注入、WARNING 点名 217 lines (limit: 200) 与 Only part of it was loaded

场景: 紧凑形恢复索引容量
  测试:
    过滤: test_compact_format_restores_index_capacity
    层级: 单元
  假设 143 条真实记忆形状：名约 39 字节、钩 32 个 CJK 字；对照同一批条目的旧链接形
  当 两种形状各写一次 write_index_capped
  那么 紧凑形 0 驱逐、143 行全部在场；旧链接形驱逐数大于 0——这正是旧格式让头部条目被吃掉的容量回归，夹具仍能区分两种形状

场景: 超字节帽在新行处截断 等 2 项见证
  测试:
    过滤: test_truncate_index_over_byte_cap_cuts_at_newline
    过滤: test_truncate_index_multibyte_safe
    层级: 单元
  假设 超字节帽在新行处截断：150 条 300 字节长行（行帽下字节帽上）；多字节安全截断：CJK 行超帽；对照无新行单行 CJK 超帽
  当 超字节帽在新行处截断：truncate_index；多字节安全截断：truncate_index
  那么 以下各条同时成立：
    - 超字节帽在新行处截断：内容在字节帽内、切点落在完整条目边界、WARNING 含 bytes——长行是字节帽 的目标失效形态
    - 多字节安全截断：不 panic、UTF-8 有效、字节帽内——原始字节帽可落多字节字符中点 （160 修订多字节安全修）

### Rule: store-durability — 存储持久化（MEM-N3/N8）

场景: 原子写结构守卫 等 4 项见证
  测试:
    过滤: test_store_writes_are_atomic_structural
    过滤: test_append_leaves_no_staging_residue
    过滤: test_oversized_index_cjk_cut_still_reads_lines
    过滤: test_oversized_index_read_is_bounded
    层级: 单元
  假设 原子写结构守卫：扫 append 与 write_index_capped 源体；追加无暂存残留：append 完成后列 store 目录；超大 CJK 索引截断后读行存活：78KB CJK 索引（1 字节前缀令切点落多字节字符中点）；超大索引读有界：外部写入 100KB 索引
  当 原子写结构守卫：检查写路径；追加无暂存残留：查 .tmp 文件；超大 CJK 索引截断后读行存活：read_index 后 append；超大索引读有界：read_index
  那么 以下各条同时成立：
    - 原子写结构守卫：主题写与索引写均经 atomic_write；裁剪为单次头排 drain、无 remove(0) 移位循环——原子纪律与 O(n) 裁剪钉在结构上
    - 追加无暂存残留：无暂存兄弟残留、主题与索引文件均完整在场——rename 只发布完整字节
    - 超大 CJK 索引截断后读行存活：帽内行读得出、append 不覆写空索引（先前 read_to_string InvalidData 致 empty append wipe 全部索引行的面封死）；预截断行在 append 后存活
    - 超大索引读有界：读长停在字节帽附近——外部超大索引不无限载入内存（MEM-N8 读侧）

场景: 索引读失败不得被当作 EOF 覆写 等 1 项见证
  测试:
    过滤: test_index_read_failure_is_not_mistaken_for_eof
    过滤: test_append_reads_the_index_through_the_fallible_accessor
    层级: 单元
  假设 索引路径被换成不可读的形态（存在但读失败，如目录）；扫描 append 源体
  当 走写路径的读取；查 append 用的是哪个访问器
  那么 以下各条同时成立：
    - 读失败必须让写路径看见错误：`append` 从失败读取得到的不是空列表，因而拒绝重写；展示面（召回列表、CLI 读out）仍退化为空——它不写，退化不损坏任何东西
    - `append` 只能走可失败访问器：用退化访问器会让「读失败」重新变成「EOF」，截断列表被写回、索引尾部全部丢失（本模块注释记录过的那次事故）

### Rule: lock-and-retirement — 锁面与退役守卫

场景: consolidate 锁纪律 等 5 项见证
  测试:
    过滤: test_consolidate_lock
    过滤: test_legacy_dream_pass_removed_structural
    过滤: test_legacy_dream_pass_removed_structural_92
    过滤: test_grep_recall_removed_structural
    过滤: test_auto_consolidate_on_session_end
    过滤: test_no_vector_dependency
    层级: 单元
  假设 consolidate 锁纪律：新鲜锁与 2 小时旧锁；机械 dream 面零残留结构守卫：扫生产源；grep-recall 零残留结构守卫：扫生产源；自动落盘走同一 store API：会话末 sink 两条 feedback entry；无向量依赖结构守卫：扫 Cargo.toml
  当 consolidate 锁纪律：排他创建；机械 dream 面零残留结构守卫：查五退役符号；grep-recall 零残留结构守卫：查 grep_recall；自动落盘走同一 store API：append；无向量依赖结构守卫：查四禁词
  那么 以下各条同时成立：
    - consolidate 锁纪律：新鲜锁阻塞（AlreadyExists=忙裁决）；旧锁时间戳可识别跨 1 小时窗—— 驱动据此打破旧锁
    - 机械 dream 面零残留结构守卫：DreamPass/absolutize_dates/replace_case_insensitive/grep_recall/ RECALL_MAX_PICKS 全无残留；lock_path 仍在（LLM 反思传递仍需锁）
    - grep-recall 零残留结构守卫：生产段无残留——LLM 选择预取（160 修订）取代子串召回，零调用者死面删除
    - 自动落盘走同一 store API：两索引行在场、主题文件在项目内 .shadow/memory——store 随项目走， 用户级目录不积累按项目聚合
    - 无向量依赖结构守卫：不含 embedding/vector/qdrant/semantic——PRD §1.3 硬约束结构钉死
