# 压缩机制三家对照：claude-code / codex / shadow

取证日期：2026-09-02。HEAD：3b1690f。
证据来源：
- claude-code：`/root/project/reference/claude-code/packages/agent/compaction/`（还原命名 TS 单仓）
- codex：`/root/project/reference/codex/codex-rs/core/src/`（Rust）
- shadow：`crates/shadow-core/src/compaction/`、`src/context/mod.rs`、`src/agent/mod.rs`、`src/prompt/texts.rs`

所有引用均为逐字取证（file:line），非推断。

---

## 一、逐字段对照表

| # | 字段 | claude-code | codex | shadow | 判定 |
| --- | --- | --- | --- | --- | --- |
| 1 | 摘要请求消息形态 | 完整 role 结构 messages 数组原样发，摘要 prompt 只是末尾追加的一条 user 消息（compact.ts:1298-1307；fork 路径 forkedAgent.ts:524） | 完整 ResponseItem 数组 + prompt 作为 user item 追加（compact.rs:250-281） | 正常路径同构（filter_summarizable 保留 role，prompt 尾追 user，llm.rs:133/223-236）；**预截断路径把整段会话拍平成单条 user**（llm.rs:117-132） | 两家参考实现任何路径都不拍平。shadow 预截断路径为独有偏差 |
| 2 | 摘要 prompt | 9 段结构化模板 + `<analysis>`/`<summary>` 双块 + 禁工具前言/尾注 + 自定义指令插中间（prompt.ts:16-302） | 短模板：CONTEXT CHECKPOINT COMPACTION 交接摘要 4 要点（prompts/templates/compact/prompt.md:1-9） | 单段 dense prose 三要点（texts.rs:51 `COMPACT_SUMMARY_PROMPT`） | shadow 与 codex 同量级、远薄于 CC；无 analysis 草稿块、无禁工具前言（shadow 侧 tool urges 靠 llm.rs:90-94 丢弃兜底） |
| 3 | auto 触发阈值 | 窗口 − min(max_output,20k) − 13k，绝对值（autoCompact.ts:31-52,91-120；200k 模型=167k） | 窗口 × 90%（openai_models.rs:472-483） | 窗口 − 20k(RESERVED_FOR_SUMMARY) − 13k(AUTOCOMPACT_GUARD)（context/mod.rs:15-17,45） | **与 CC 公式逐字一致**（200k→167k） |
| 4 | 摘要输出帽 | min(20k, 模型 max_output)（context.ts:13, compact.ts:1321-1324） | **无帽**（模型默认） | 20k（SUMMARY_CAP_TOKENS，compaction/mod.rs:27） | 与 CC 一致，严于 codex |
| 5 | 输入侧预算 | 上条 API usage 实测 + 其后粗估（tokens.ts:257-260） | 无显式输入预算 | 预截断：窗口 − 20k − 4k(OUTPUT_RESERVE)，本地字符级估算（llm.rs:59-63,117-132） | 三家三种做法；shadow 用估算一次性收敛，CC 用实测+估算 |
| 6 | prompt-too-long 处理 | 重试 ≤3；按 API round 分组**从最老组丢**，丢量由错误串解析的精确 token gap 决定，解析失败丢 20% 组数——**非折半**；丢后补合成 user 标记（compact.ts:228-229,244-292,454-495） | ContextWindowExceeded → `remove_first_item()` 逐条丢最旧、retry 清零，默认 5 次（上限 100）（compact.rs:309-324, model-provider-info/lib.rs:26） | 重试 ≤3（MAX_SUMMARY_ATTEMPTS=3）；触发判定=错误串 `contains("HTTP 400")`；处置=整段折半保最新（llm.rs:29,151-157,210-216） | 保尾方向三家一致；shadow 的折半粒度粗于 CC（精确 gap）/codex（逐条）；400 识别三家都是字符串/错误形态匹配（CC 也是正则解析错误串，errors.ts:149-151），脆性主张弱化但 shadow 无精确 gap 可用 |
| 7 | 压缩后保留 | legacy 全量：**零原文保留**，改为文件恢复（最近 5 文件/50k 预算/单文件 5k）+ skill 重注入（25k）+ transcript 路径指针（compact.ts:123-131,1409-1458,prompt.ts:349-351）；session-memory：尾部原文 ≥10k/≥5 条、≤40k（sessionMemoryCompact.ts:58-62） | 本地路径：工具调用与 assistant 全文**全丢**，仅从最新回收旧 user 消息 ≤20k（COMPACT_USER_MESSAGE_MAX_TOKENS，compact.rs:57,644-682）+ summary user 消息 | keep_region 尾部 user+assistant 纯文本原文（合约 173），基座帽 45k；session-memory 优先门 ≥10k/≥5 条（compaction/mod.rs:52,512+） | session-memory 门与 CC 同参；keep 形态=codex 的 20k user 预算同构（173 明示）。**shadow 无 CC 的 post-compact 文件恢复/skill 重注入/transcript 指针三件套** |
| 8 | 摘要失败终态 | 上抛不降级；auto 侧**连续失败熔断器**（3 次后停试，防 BQ 事故：1279 会话 25 万次/日浪费调用，autoCompact.ts:96-99,296-301）；manual 弹错误通知 | 上抛 + Error 事件 + turn 终止（compact.rs:337-342, turn.rs:468-476）；**空摘要不报错**→"(no summary available)"（compact.rs:702-706）；另有换模型重试一次 | auto 路径 best-effort 跳过、回合继续（agent/mod.rs:1546-1552）；manual 上抛 LoopError::CompactionFailed（agent/mod.rs:970-985）；**空摘要=报错**（llm.rs:140-144） | shadow 无连续失败熔断：每回合超阈值都重试，provider 持续 5xx 时退化为 CC 已用熔断器修掉的「每回合一次废调用」循环 |
| 9 | microcompaction | cached MC：可压缩工具结果 >20 删最旧保 5，走 API cache_edits（cachedMicrocompact.ts:88-123）；time-based 默认关、60min（timeBasedMCConfig.ts:13-17） | 无独立 microcompact（TokenBudget 特性直接重置窗口） | time-based 30min idle（TIME_BASED_IDLE，compaction/mod.rs:56-57），回合开始驱动，短路 cache_edits/API 层（agent/mod.rs:1546-1552） | 形态不同属设计取舍；shadow time-based 默认开、阈值更短 |
| 10 | 手动/auto 分叉 | 同一 compactConversation，trigger/通知面不同；auto 失败静默重试、manual 才通知（compact.ts:754-762） | 同 inner 三分支，Trigger/Reason/Phase/注入策略分叉；auto 专属 CompHashChanged/ModelDownshift（tasks/compact.rs:36-77, turn.rs:1088-1150） | 同一 compact()，CompactionReason::Manual/Threshold/Time 分叉（compaction/mod.rs:96+, agent/mod.rs:1008,1083） | 三家同构 |

## 二、shadow 已对齐项（本轮取证确认）

1. 阈值公式与 CC 逐字同构（字段 3）。
2. 输出帽 20k 与 CC 一致（字段 4）。
3. session-memory 优先 + ≥10k/≥5 条门与 CC sessionMemoryCompact 同参（字段 7）。
4. keep_region = codex COMPACT_USER_MESSAGE_MAX_TOKENS 同构、含 assistant 纯文本（比 codex 只保 user 更宽，字段 7）。
5. 摘要输入过滤（keep_eligible：丢 tool 载荷/旧 marker/lazy wrapper）与两家方向一致（字段 2 附注）。
6. 400 重试上限 3 = CC MAX_PTL_RETRIES；截断保尾方向与 codex 一致（字段 6）。
7. 空摘要处置：shadow 报错比 codex 的 "(no summary available)" 占位更严格（字段 8，方向性取舍）。

## 三、findings（对照产生的差异项，待定夺）

- **F1（正确性/形态）** 预截断拍平：llm.rs:117-132 把 role 结构收敛为单条 user。CC/codex 任何路径均不拍平（CC-1/codex-1 证据）。触发条件=估算输入 > 窗口−20k−4k。
- **F2（能力缺口）** 无 post-compact 文件恢复：CC 压缩后重读最近 5 文件（50k/5k 帽）+ skill 重注入 + transcript 指针（compact.ts:123-131,1409-1458,prompt.ts:349-351）。codex 无此机制（以 20k user 原文预算替代）。shadow 的 FileState 仅喂 `[file state]` 宣告，无恢复。
- **F3（可靠性）** 无 auto 连续失败熔断：CC=3 次连续失败停试（autoCompact.ts:96-99，BQ 数据佐证必要性）；shadow 每回合超阈值即重试，provider 持续失败时产生无上界废调用循环。
- **F4（精度）** PTL 折半 vs 精确 gap：CC 从错误串解析实际 token gap 定丢量（compact.ts:244-292）；codex 逐条丢最旧。shadow 折半（llm.rs:151-157），粒度最粗，但方向（保尾）一致。
- **F5（质量，取舍类）** 摘要 prompt 厚度：CC 9 段+analysis 块；shadow/codex 短模板。若以「CC 对齐」为验收口径则此为差距，若以 codex 口径则为同量级。
