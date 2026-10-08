spec: task
name: "shadow-098-m3-compaction-summary-cap-enforcement"
inherits: project
tags: [m3, review-fix, core, compaction, class-level, done]
depends: [shadow-097-m3-subagent-result-budget]
estimate: 2d
---

## 意图

处置 M3 六轮评审确认的压缩摘要上限执法两族类级缺陷，均落在
`compaction/mod.rs`：

**(1) 摘要 cap 对 CJK 4× 超帽。** `truncate_tokens`（mod.rs:571-574）用
`cap_tokens * CHARS_PER_TOKEN`（4 字符/token）截断；而 `estimate_tokens`
（503-517）对 CJK 按 1 字符 = 1 token。**纯 CJK 会话** 95k token 触发压缩 →
摘要截到 `20_000*4 = 80_000` 字符 = 80_000 CJK token，远超 `SUMMARY_CAP_TOKENS`
= 20_000 预留窗 4 倍。093 引入 CJK 加权时未同步截断帽——`truncate_tokens` 与
`estimate_tokens` 用两种 token 近似（前者固定 chars/4，后者 CJK 加权），同一 token
概念两套口径即自相矛盾。`test_summary_cap_20k` 用拉丁会话，未暴露该缺陷。

**(2) session-memory 策略不应用 cap。** `compact()` 的 full 分支（364 行）
`truncate_tokens(&summary, SUMMARY_CAP_TOKENS)`；而 session-memory 分支
（345-350 → `session_memory_outcome` → `rebuild`）把磁盘 summary 原样携带，
唯一门是 `≥10k token / ≥5 行` 最小保真，**无上限**。磁盘 summary 写大时压缩后
上下文反而大于压缩前，且越过 provider 窗口。

本合约把「压缩摘要：上限在两种策略一致执行、且上限按 estimate_tokens 的 CJK
加权口径计算」固化为类级不变量。

## 已定决策

- **truncate_tokens 改为按 estimate_tokens 加权截断**：`truncate_tokens` 不再用
  固定 `cap*4` 字符，改为「逐 token 消耗直到 cap_tokens」的字符级近似：拉丁按 4
  字符/token、CJK 按 1 字符/token 推进，与 `estimate_tokens` **同一加权公式**
  （同一函数判定 `is_cjk`，不复制第二套脚本判定）。在字符边界截断（不切断多字节）。
  - 纯拉丁输入产生与旧 `chars/4` **完全相同**的截断长度（零回归）。
    钉定场景：`test_truncate_tokens_latin_unchanged`。
  - 纯 CJK 输入截断到约 `cap_tokens` 字符（≈ `cap_tokens` token），不再 4×。
  - truncate 后追加 `...` 省略号的既有行为保留。
- **估算/截断单源**：`truncate_tokens` 复用 `estimate_tokens` 的脚本判定与
  `is_cjk` 常量，不在 compaction 复制第二套公式（两套即漂移，正是本缺陷根因）。
- **session-memory 策略施加同一 cap**：`session_memory_outcome` 在 `rebuild` 前对
  summary 施加 `truncate_tokens(summary, SUMMARY_CAP_TOKENS)`，与 full 分支一致。
  最小保真门（≥10k/≥5 行）在截断**前**判定（保真门衡量磁盘摘要是否值得采用），
  截断后作为压缩结果进入上下文；调整后的 summary 若截断后低于最小保真门仍被采用
  （截断是 cap 而非保真门——已决定采用后不再二次弃用）。
  （钉定场景：`test_session_memory_summary_capped`、`test_session_memory_and_full_share_cap`、
  `test_session_memory_min_gate_before_truncate`）
- **cap 常量单源**：`compaction::SUMMARY_CAP_TOKENS` 与 `context::RESERVED_FOR_SUMMARY`
  （=20_000）均来自同一预留窗意图，本合约在 compaction 内以
  `SUMMARY_CAP_TOKENS` 为单源，不再出现第二处独立 20_000 摘要 cap 字面量（若已有则收敛）。
  [173 原地修订] `COMPACT_KEEP_TOKENS`（shadow-173 近期保留预算，同值 20_000）
  是独立语义槽而非摘要帽——它封顶「近期消息逐字保留区」，与摘要帽是两个上限；
  二者叠加受 `COMPACT_BASE_MAX_TOKENS` 总帽约束。允许的形态为恰好两处
  `20_000` 字面量、各自位于具名 const 定义行；结构守卫按此修订执法。
  （钉定场景：`test_compaction_cap_single_source`）
  anthropic 的 `SUMMARY_TOKEN_CAP` 死常量（见 102 清理）不在本合约范围。
- **CRC 零回归**：`should_compact`/`over_threshold`/`estimate_tokens` 语义不变；
  `estimate_tokens_messages`（含 tool 字段计费）不变；`truncate_chars` 保持工字面
  语义。既有 `test_summary_cap_20k`、`test_estimate_tokens_cjk_weighted`、
  `test_estimate_tokens_ascii_unchanged`、`test_truncate_tokens_boundary` 场景按新
  语义等价修正后仍通过。
<!-- lint-ack: decision-coverage — 三个被标决策（拉丁零回归/session-memory 同帽/cap 常量单源）的钉定场景已在决策条内逐名反引号引用（test_truncate_tokens_latin_unchanged、test_session_memory_summary_capped、test_compaction_cap_single_source），matcher 未识别该行文形态 -->

## 边界

<!-- lint-ack: decision-coverage — truncate 加权决策由 truncate-cjk-weighted 规则
场景覆盖；session-memory cap 决策由 session-memory-applies-cap 规则场景覆盖；
单源决策由 single-source 场景覆盖；零回归由各场景覆盖；决策关键词为技术中文
表述未被 matcher 识别 -->

### 允许修改
- crates/shadow-core/src/compaction/mod.rs（truncate_tokens 加权实现 + 复用
  estimate_tokens/is_cjk + session_memory_outcome 施加 cap）
- crates/shadow-core/src/compaction/tests.rs（新守卫 + 断言按新语义修正）
- crates/shadow-core/src/context/mod.rs（RESERVED_FOR_SUMMARY 若作为共享常量被
  compaction 引用，仅当收敛需要）

### 禁止做
- 不允许 `truncate_tokens` 保留固定 `cap*CHARS_PER_TOKEN` 字符/句法（对 CJK 4×
  超帽——本合约核心缺陷）
- 不允许在 compaction 复制第二套脚本判定/CJK 权重公式（必须复用 estimate_tokens
  与 is_cjk，否则又一处漂移）
- 不允许 session-memory 分支跳过 `truncate_tokens(summary, SUMMARY_CAP_TOKENS)`
  （与 full 分支上限不一致即半完成形态）
- 不允许改 `estimate_tokens` 的 CJK 加权语义或 `is_cjk` 码点集合（093 已定案）
- 不允许改 `SUMMARY_CAP_TOKENS`/`RESERVED_FOR_SUMMARY` 常量数值（20k 预留窗不变）
- 不新增依赖
- 不改 `estimate_tokens_messages` / `should_compact` / `micro_compact` 的触发语义

## 完成条件

### Rule: truncate-cjk-weighted — 摘要截断按 estimate_tokens 加权口径执行

场景: 纯 CJK 摘要截断到 cap（critical）
  标签: critical
  测试:
    过滤: test_truncate_tokens_cjk_capped
    层级: 单元
  假设 一个 `"中".repeat(80_000)` 的纯 CJK 文本（≈80_000 token，旧口径 20k 帽全量
    进入）
  当 truncate_tokens(text, 20_000)
  那么 结果 ≤ 20_000 字符（≈20_000 token，CJK 1 字/token）
  并且 estimate_tokens(截断结果) ≤ 20_000
  （不再 80_000 token 全量进入，cap 在 CJK 下真实生效）

场景: 拉丁输入截断零回归（critical）
  标签: critical
  测试:
    过滤: test_truncate_tokens_latin_unchanged
    层级: 单元
  当 纯拉丁文本经 truncate_tokens(text, cap)
  那么 截断长度与旧 `cap*4` 字符规则完全相同（CJK 加权对非 CJK 不可见）

场景: 截断不切断多字节字符
  测试:
    过滤: test_truncate_tokens_char_boundary
    层级: 单元
  假设 含 CJK/emoji 的文本
  当 truncate_tokens 截断
  那么 结果为合法 UTF-8（字符边界截断）

### Rule: session-memory-applies-cap — session-memory 与 full 策略上限一致

场景: session-memory 摘要施加 SUMMARY_CAP_TOKENS（critical）
  标签: critical
  测试:
    过滤: test_session_memory_summary_capped
    层级: 单元
  假设 磁盘 summary.md 远大于 20k token（如 500k 字节拉丁文本）
  当 compact() 走 session-memory 策略
  那么 进入上下文的 summary ≤ 20_000 token（按 estimate_tokens 计量）
  而不是整份 500k 原样携带（压缩后上下文 > 压缩前）

场景: 最小保真门在截断前判定
  测试:
    过滤: test_session_memory_min_gate_before_truncate
    层级: 单元
  假设 磁盘 summary 超最小保真门（≥10k / ≥5 行）但内容可超 cap
  当 compact() 判定采用 session-memory
  那么 因超最小门而被采用，且随后截断到 cap
  （保真门与上限是两个正交判定，顺序为先门后 cap）

场景: session-memory cap 一致性守卫（critical）
  标签: critical
  测试:
    过滤: test_session_memory_and_full_share_cap
    层级: 单元
  当 同一超 cap 摘要分别经 session-memory 与 full 策略
  那么 两策略进上下文的 summary token 均 ≤ SUMMARY_CAP_TOKENS
  （两分支上限一致，不出现一个截断一个不截断）

### Rule: compact-cap-single-source — 摘要 cap 单源

场景: compaction 仅摘要帽一处独立 20k 字面量（critical）
  标签: critical
  测试:
    过滤: test_compaction_cap_single_source
    层级: 单元
  当 结构守卫扫描 compaction 非测试源码
  那么 与 SUMMARY_CAP_TOKENS 分离的第二处独立 `20_000` 摘要 cap 字面量不存在
  （172 的 `COMPACT_KEEP_TOKENS` 是保留预算的语义槽、非摘要帽，其与摘要帽
  合计受 173 的 COMPACT_BASE_MAX_TOKENS 上限约束——两常量各钉各的语义，
  守卫允许恰好两处且必须各自出现在具名 const 定义行，防第三处漂移）

场景: 摘要 cap 20k 零回归
  测试:
    过滤: test_summary_cap_20k
    层级: 单元
  当 200 轮拉丁长会话经 compact()
  那么 摘要 token ≤ SUMMARY_CAP_TOKENS（按 estimate_tokens 计量）
