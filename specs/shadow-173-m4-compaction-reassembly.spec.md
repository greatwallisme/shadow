spec: task
name: "shadow-173-m4-compaction-reassembly"
inherits: project
tags: [m4, fix, compaction, core, cache]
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
  摘要正文前带一句「本会话延续自先前因上下文耗尽而压缩的对话，以下摘要
  覆盖先前部分」（CC prompt.ts:345 / codex summary_prefix.md 同构中文化），
  后随既有摘要正文；消息首行保留 `[compacted session summary]` 标记以维持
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
  压缩后 re-read 重新获得，不占保留预算）
- 与记忆快照（160/158 D7）交互：压缩不触发记忆层重读——前缀层内容
  会话快照冻结，压缩后前缀与压缩前逐字节相同（含记忆层）
<!-- lint-ack: decision-coverage — 由压缩后前缀字节等同场景覆盖 -->
- session-memory 策略同构：磁盘摘要优先路径（session_memory_outcome）
  产出同样走 user 摘要消息 + verbatim 保留形态（两策略输出形态一致，
  不因策略不同而角色漂移）

## 边界

### 允许修改
- crates/shadow-core/src/compaction/**
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/context/**

### 禁止做
- 不把 system 前缀内容（基线/AGENTS.md/记忆/skills 层）写进压缩后
  messages（前缀由 ContextManager 在请求组装时前置，messages 里出现
  前缀副本=双重注入破坏缓存）
- 不改变触发语义（阈值/时间 micro/手动入口与 102/104/118 既有行为不变）
- 不引入摘要回读指针（CC transcript 路径指针形态 v1 不做）
- 不做压缩后用户可见警告（codex「多次压缩降低准确率」形态另行评估）
- verbatim 选取不得包含工具调用与工具结果消息

## 排除范围

- 摘要生成的提示词内容（fork 子代理生成器既有）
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
  那么 标记行 `[compacted session summary]` 之后紧跟引导语「本会话延续自
  先前因上下文耗尽而压缩的对话」（两家参考同构语义中文化）、摘要正文随后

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
