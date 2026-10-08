spec: task
name: "shadow-173-m4-compaction-reassembly"
inherits: project
tags: [m4, fix, compaction, core, cache, done]
depends:
  - shadow-027-m3-compaction
  - shadow-158-m4-default-system-prompt-baseline
estimate: 2d
---

## 意图

处置压缩重组与三家参考的三个实差（doc/reference/
prompt-mechanisms-comparison.md §3/§5 取证）：①shadow 压缩摘要落在 system
消息位，而 claude-code 与 codex 均为 user 消息位（codex 源码注释明说模型
被训练为把压缩摘要视为历史最后一项，compact.rs:65-67）；②压缩后近期消息
全丢（CC messagesToKeep 逐字保留、codex 20K token 预算内逐字保留，shadow
只恢复 unsent 尾巴）；③system 前缀（158 七层）压缩后自然存活是 shadow
结构优点，但无任何场景钉死——实现者把层内容渲染进 messages 即静默丢失。
本合约钉死三者：摘要改 user 角色、新增 verbatim 近期保留、前缀存活入
不变量场景，并以命名常量上限约束压缩后基座预算。

## 已定决策

- 摘要角色定案：`[compacted session summary]` 从 system 消息改为 user
  消息（rebuild 输出首个 role=user）；引导语前缀移植两家同型语义——
  摘要正文前带 CC 原文引导语「This session is being continued from a
  previous conversation that ran out of context. The summary below covers
  the earlier portion of the conversation.」（CC prompt.ts:345 逐字引用，
  codex summary_prefix.md 同位对应；模型可见文案统一英文承载），空行
  分隔后随既有摘要正文；消息首行保留 `[compacted session summary]` 标记以维持
  审计/测试可识别面；`[file state]` 消息维持 system 角色不变但落位重建输出
  首条 leading 位（内部记账非对话内容，且必须留在 leading system 连续段内——
  anthropic map_messages 只映射 leading system 进 system blocks）
- verbatim 近期保留：压缩重建时在摘要消息之后按 token 预算从新到旧装填
  近期消息逐字保留，最终顺序保持旧→新（预算 `COMPACT_KEEP_TOKENS = 20_000`
  命名常量，codex COMPACT_USER_MESSAGE_MAX_TOKENS 同值同构）；wire 排位为
  摘要 user 消息在前、保留区随其后——摘要永远首条 user（三家同型、模型把
  摘要视为历史第一项），保留区是摘要的历史实例补充。选取只收 user/assistant
  纯文本消息（工具调用与工具结果不保留——体积大且摘要已覆盖其结论），
  被截断的边界消息按既有 truncate_tokens 截断
<!-- lint-ack: decision-coverage — 由保留选取与截断边界场景覆盖 -->
- `[file state]` 落位定案：维持 system 角色（内部记账非对话内容），但落位于
  frozen system prompt 之后的首部 leading 位（system 前缀尾端），而非 D8 图
  所画的 user 保留区之后——anthropic map_messages 只把 leading system 映射进
  system blocks，中部位 system 角色会原样透传进 Messages API messages 数组
  （合法角色仅 user/assistant）必 400；system 前缀内落位同时使其进入压缩后
  稳定前缀（同一会话后续压缩轮 file state 集合不变则字节稳定），对缓存纪律
  是净改善。D8 图的排位以本定案为准修订理解
<!-- lint-ack: decision-coverage — 由保留选取与截断边界场景覆盖 -->
- system 前缀存活不变量：压缩重建只替换 messages 存储与重置请求缓存，
  不触碰 ContextManager 的 system_prompt/schema/date——下一请求组装时
  158 七层前缀原样在位（现状 agent/mod.rs:1475 请求时前置插入的结构
  优点，本合约以场景钉死防回归）
<!-- lint-ack: observable-decision-coverage — 由压缩后前缀原样存活场景覆盖 -->
- 预算叠加上限：摘要帽（既有 SUMMARY_CAP_TOKENS=20K）+ 保留帽（20K）+
  file state 三者合计为压缩后基座，上限 `COMPACT_BASE_MAX_TOKENS = 45_000`
  命名常量；重建完成时断言基座不超上限（两头帽叠加不得逼近阈值窗口，
  否则失去压缩意义）
<!-- lint-ack: decision-coverage — 由基座预算叠加场景覆盖 -->
- 与 lazy 通道（172）交互：压缩回合清空 lazy 已注入集合（172 既有决策）；
  verbatim 保留区不包含 lazy 注入的 `<system-reminder>` 消息（其内容可在
  压缩后 re-read 重新获得，不占保留预算）；识别以完整包装形态为准——
  `<system-reminder>
Contents of <path>:` 开头且 `</system-reminder>` 结尾的消息才排除，
  用户正文恰好含有该标签字面子串的消息照常参与选取（字面子串匹配会误杀
  讨论该机制的用户内容）
- 多轮压缩幂等（[173 评审修订]）：上一轮产出的 `[compacted session summary]`
  消息永不进入下一轮 verbatim 保留区也不计入其预算——它不是会话内容而是
  重组机制自身的载体，二次压缩只产出新摘要、旧摘要随整段历史一起被新摘要
  覆盖，否则重建输出出现「新摘要后紧跟旧摘要全文」的自我复制污染
<!-- lint-ack: decision-coverage — 由多轮压缩旧摘要不回流场景覆盖 -->
- 基座总帽数学（[173 评审修订]）：`COMPACT_BASE_MAX_TOKENS` 断言的三项输入中
  摘要与保留区各有独立固定帽，唯独 `[file state]` 文本是自由变元——其来源
  `file_state_from_events` 必须自带上限（read 列表最多
  `FILE_STATE_MAX_PATHS` 条路径），使最坏态基座恒在断言余量内；无上限时
  长会话 spilled 读累计会把每轮 compact 推入 BaseOverBudget 且 auto 路径
  静默吞错终局失效。断言失败的 auto 触发必须发 `EventKind::Error`
  （kind="compaction_failed"，词表零扩展）并打 tracing::warn，禁止静默丢弃
  （compression 永远可观测）。
  [2026-10-05 批2修订] 条数帽不封字节自由度——512 条长路径的
  `[file state]` 文本仍可撑破 45k 基座（第三方复审 C-3）：增
  `FILE_STATE_MAX_TOKENS` 帽约束 `[file state]` 公告文本整体，超帽按确定性
  顺序截断路径（announce/restore 两副本同规则），条数帽退为次级上限。
<!-- lint-ack: decision-coverage — 由基座断言失败可观测场景覆盖 -->
- 微压缩 head 保护边界精确化（[173 评审修订]）：`rebuild_head_end` 的
  连续纯文本游走以「user/assistant 角色严格交替」为 keep 区判据——重建输出
  的保留区天然交替（装填自交替会话历史），首个相邻重复角色即宣告 keep 区
  结束、后续普通对话轮交还陈旧中段剔除路径。恒等游走到 len() 会把 idle
  微压缩退化成全店克隆 no-op，虚发 Compaction 事件并把缓存稳态窗口与
  lazy 去重集一并扰动
- 与记忆快照（160/158 D7）交互：压缩不触发记忆层重读——前缀层内容
  会话快照冻结，压缩后前缀与压缩前逐字节相同（含记忆层）
<!-- lint-ack: decision-coverage — 由压缩后前缀字节等同场景覆盖 -->
- session-memory 策略同构：磁盘摘要优先路径（session_memory_outcome）
  产出同样走 user 摘要消息 + verbatim 保留形态（两策略输出形态一致，
  不因策略不同而角色漂移）

- [173 修订 2026-10-05 批3b]（第三方复审 C-6；同日评审复审修正呈报）：
  partial 摘要请求同套 keep_eligible 过滤——片段压缩的 From/UpTo 视图先
  方向域、后消息资格过滤（与 full 路径同一单源），工具 payload、系统记录、
  旧 marker 不再进摘要请求（既有排除语义对 partial 生效），摘要预算不再被
  工具体吃掉；方向段全部不合格时显式报错（空摘要被采纳=From 重建把真实
  工具回合结论换成薄 marker 的面封死）。注：指令头是尾追 user 消息不修
  首条，「首条 assistant 踩 Anthropic 400」为 full/partial 共有的预存形态，
  本修订不改其语义（呈报原句过度，此处归真）；配判别测试。
- [173 修订 2026-10-05 批3b]（第三方复审 C-11）最低保真门归真：非空行数当
  消息数改为 token 阈值 + 按空行分段的真实消息边界计数——5 行标题式小摘要
  不再过门被采纳（比不压缩丢更多上下文的面封死）；配判别测试。

## 边界

### 允许修改
- crates/shadow-core/src/compaction/**
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/context/**
- crates/shadow-instructions/src/lazy.rs（仅限导出既有包装常量供 core 复用，
  不得改变注入形态语义）
- crates/shadow-cli/src/interactive.rs 测试夹具构造器归一

### 禁止做
- 不把 system 前缀内容（基线/AGENTS.md/记忆/skills 层）写进压缩后
  messages（前缀由 ContextManager 在请求组装时前置，messages 里出现
  前缀副本=双重注入破坏缓存）
- 不改变触发语义（阈值/时间 micro/手动入口与 102/104/118 既有行为不变）
- 不引入摘要回读指针（CC transcript 路径指针形态 v1 不做）
- 不做压缩后用户可见警告（codex「多次压缩降低准确率」形态另行评估）
- verbatim 选取不得包含工具调用与工具结果消息
- [173 评审修订] 上一轮 `[compacted session summary]` 消息永不进入
  verbatim 保留区或摘要生成输入（多轮幂等红线）；`EventKind::Error`
  （kind="compaction_failed"）之外不新增 protocol 事件**variant**
  （[027 修订 2026-09-01 措辞精确化] variant 冻结不等于字段冻结：`Compaction`
  variant 增列 `summary: Option<String>` 字段是唯一例外，属摘要正文落盘根治，
  serde Option 缺省对旧文件零迁移）

## 排除范围

- 摘要生成的提示词内容（027 修订：`LlmSummaryGenerator` 已实现，
  指令常量 `COMPACT_SUMMARY_PROMPT` 单源 prompt/texts.rs）
- 跨午夜日期提醒与压缩的交互（158 排除面已定）
- 压缩后用户可见警告事件
- transcript 全文回读指针

## 完成条件

### Rule: summary-role — 摘要角色与引导语

场景: 摘要落在 user 消息位（critical）
  标签: critical
  测试:
    过滤: test_compact_summary_is_user_role
    层级: 单元
  当 驱动一次全量压缩
  那么 重建消息含 user 角色摘要（无 system 位摘要消息），摘要 user 消息
  早于保留区全部消息；当 file_state 非空时唯一 system 消息是 file state、
  且位于该 user 摘要之前

场景: 引导语形态
  测试:
    过滤: test_compact_summary_leading_sentence
    层级: 单元
  当 检查摘要消息正文
  那么 标记行 `[compacted session summary]` 之后紧跟 CC 原文引导语「This
  session is being continued from a previous conversation」、摘要正文随后

场景: file state 维持 system 位
  测试:
    过滤: test_file_state_stays_system_role
    层级: 单元
  假设 送入压缩的会话含非空 file_state
  当 重建完成
  那么 `[file state]` 消息仍为 system 角色且位于重建输出首条（leading 区）、
  内容形态不变——rebuild 输出形如 [system: [file state], user: 摘要,
  verbatim 保留区…]；agent 请求组装在 index 0 前置 frozen prompt 后，
  file state 与 frozen prompt 同属 leading system 连续段、全部进入 anthropic
  system blocks。禁止落位到 user 摘要或保留区之后的中部位（Messages API
  合法消息角色仅 user/assistant，中部 system 原样透传必 400）

场景: 保留区排位为摘要之后旧到新
  测试:
    过滤: test_keep_region_after_summary_old_to_new
    层级: 单元
  当 检查重建输出顺序
  那么 首个 user 角色消息为摘要（索引 = leading system 数），其后保留区按
    旧→新排列直至存储末尾（装填方向新→旧仅是预算紧缩时丢弃远端，
    不改变最终序）——D8 图画法以本排位为准

场景: session-memory 路径同形态
  测试:
    过滤: test_session_memory_path_same_shape
    层级: 单元
  假设 磁盘摘要满足最低保真门
  当 session-memory 策略产出
  那么 摘要消息同样 role=user 含同一引导语（两策略形态一致）

### Rule: verbatim-keep — 近期消息逐字保留

场景: 预算内近期消息逐字保留（critical）
  标签: critical
  测试:
    过滤: test_recent_messages_kept_verbatim_within_budget
    层级: 单元
  假设 末尾三条 user/assistant 纯文本消息合计在保留预算内
  当 压缩重建
  那么 三条消息逐字节出现且顺序旧→新、全部位于摘要 user 消息之后

场景: 预算耗尽从新到旧截断
  测试:
    过滤: test_keep_budget_fills_new_to_old
    层级: 单元
  假设 近期消息总量超保留预算
  当 重建选取
  那么 最新消息优先完整保留、次新按 truncate_tokens 截断、更旧的
  不保留（从新到旧装填）

场景: 工具消息不进保留区
  测试:
    过滤: test_tool_messages_excluded_from_keep
    层级: 单元
  假设 末尾存在 tool 调用与 tool 结果消息
  当 重建选取
  那么 保留区无任何 role=tool 消息与 assistant 工具调用载荷

场景: 保留帽为命名常量
  测试:
    过滤: test_keep_tokens_named_constant_structural
    层级: 守卫
  假设 shadow-core 生产段源码
  当 扫描保留预算数值来源
  那么 COMPACT_KEEP_TOKENS 经命名常量单点定义、无生产字面量

### Rule: prefix-survival — 前缀存活与预算

场景: 压缩后 system 前缀原样存活（critical）
  标签: critical
  测试:
    过滤: test_prefix_survives_compaction_unchanged
    层级: 集成
  假设 会话已装配 158 七层前缀并完成一次压缩
  当 驱动压缩后下一请求
  那么 请求 system 字段与压缩前逐字节相同（层内容零丢失、无双重注入）

场景: 压缩后基座不超上限
  测试:
    过滤: test_compact_base_within_budget_cap
    层级: 单元
  当 摘要帽与保留帽同时打满的重建
  那么 三者合计 token 不超 COMPACT_BASE_MAX_TOKENS 且断言在位
  （叠加不逼近阈值窗口）

场景: unsent 尾巴恢复语义不变
  测试:
    过滤: test_unsent_tail_restore_after_reassembly
    层级: 集成
  假设 压缩回合存在未发送的当前用户消息
  当 重建完成
  那么 unsent 尾巴仍为存储末尾且语义与 104 一致（live prompt 保留）

场景: 磁盘摘要腐损拒绝采用并降级全量
  测试:
    过滤: test_corrupt_disk_summary_falls_back_to_full
    层级: 单元
  假设 session_summary_path 指向的文件内容为非法 UTF-8 腐损字节
  当 压缩执行
  那么 session-memory 策略拒绝采用、全量策略产出且重建成功（腐损磁盘
  摘要不中断压缩、不进上下文）

场景: lazy 注入消息不占保留预算
  测试:
    过滤: test_lazy_reminders_not_in_keep_region
    层级: 单元
  假设 压缩前尾部存在 172 的 system-reminder 注入消息
  当 重建选取
  那么 保留区不含该消息（预算全部留给真实对话）

场景: 含标签字面的用户正文照常保留（[173 评审修订]）
  测试:
    过滤: test_user_text_mentioning_tag_kept
    层级: 单元
  假设 用户消息正文含有 `<system-reminder>` 字面子串但不匹配注入包装形态
  当 重建选取
  那么 该消息逐字进入保留区（字面子串不触发排除，防误杀）

场景: 多轮压缩旧摘要不回流保留区（[173 评审修订]）
  测试:
    过滤: test_previous_summary_excluded_from_keep_region
    层级: 单元
  假设 store 内已含上一轮 `[compacted session summary]` user 消息且其落在
    预算窗口内
  当 二次压缩重建选取
  那么 该消息不进保留区也不消耗预算（新摘要覆盖旧摘要，零自我复制）

场景: 基座断言失败可观测（[173 评审修订]）
  测试:
    过滤: test_auto_compaction_base_over_budget_emits_error_event
    层级: 集成
  假设 file_state 文本足以把重建基座推过 COMPACT_BASE_MAX_TOKENS 且 auto
    触发成立
  当 compact_for_turn 收到 BaseOverBudget
  那么 回合事件流出现 EventKind::Error kind="compaction_failed" 且存储保持
    压缩前形态、回合本身不中断

场景: file state 路径数上限（[173 评审修订]）
  测试:
    过滤: test_file_state_from_events_caps_read_paths
    层级: 单元
  假设 会话事件累计 spilled 读超过 FILE_STATE_MAX_PATHS 条不同路径
  当 file_state_from_events 产出
  那么 read 列表恰好截取前 FILE_STATE_MAX_PATHS 条（排序序）且文档标注该帽
    （无上限的路径列表会把基座总帽断言推入永久失败）

场景: head 边界以角色交替收束（[173 评审修订]）
  测试:
    过滤: test_head_end_stops_at_role_repeat_after_marker
    层级: 单元
  假设 重建形态 store 的摘要 user 消息之后跟保留区交替序列、再后是普通
    对话段（user,user 连续或纯文本轮次）
  当 drop_stale_tails 计算保护头
  那么 head 保护恰在首个相邻重复角色处收束、其后陈旧对话段照常参与剔除
    （idle 微压缩对重建后会话仍能清除中段、不再全店克隆 no-op）

场景: partial 摘要请求过滤不合格消息（2026-10-05 批3b修订新增）
  测试:
    过滤: test_partial_summary_request_filters_ineligible
    层级: 单元
  当 片段压缩视图中含工具消息、系统记录与旧 marker 时发起摘要请求
  那么 请求视图仅含过 keep_eligible 的合格消息（与 full 路径同一单源）

场景: 保真门按 token 与消息分段计数（2026-10-05 批3b修订新增）
  测试:
    过滤: test_session_memory_gate_token_and_segments
    层级: 单元
  当 磁盘摘要仅 5 行标题（token 量低于门）时走 session-memory 策略
  那么 保真门拒绝、回退全量策略（行数不再冒充消息数）
