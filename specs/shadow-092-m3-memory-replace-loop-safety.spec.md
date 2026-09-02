spec: task
name: "shadow-092-m3-memory-replace-loop-safety"
inherits: project
tags: [m3, review-fix, memory, class-level]
estimate: 0.5d
superseded_by: shadow-180-m5-memory-quality-overhaul
superseded_date: 2026-09-02
---

> **已废除（2026-09-02，用户定夺）**：本合约修复的 `replace_case_insensitive`
> 坐标系缺陷族，其唯一生产消费者是 DreamPass Consolidate 阶段的
> `absolutize_dates`。shadow-180 将 dream 升级为 LLM 反思代理（CC
> generateDreamPrompt 同款，日期绝对化为 prompt 明文指令，由模型在语境中
> 完成），纯代码 pass 整体退役，`absolutize_dates` / `replace_case_insensitive`
> 及其测试面随之删除。日期语义归 LLM 语境判断（代码词面替换本就把行文里的
> "shipped today" 误换成日期，删除即根治）。本合约保留原文作历史记录，
> 完成条件不再约束实现。

## 意图

处置 M3 四轮评审探针实证的 `replace_case_insensitive` 坐标系缺陷（M3 R3 修复 #8「每词一次
lowercase」重写自身引入的回归）：循环内 `rest.split_at(offset + pos)` 把 `search`（从
`lowered[offset..]` 切片）返回的**相对**位置 `pos` 当作 `rest` 的**绝对**索引使用——同词
第二次出现时近距场景直接 panic（`"today and today"` → byte index out of bounds）、远距场景
静默丢字节（200 字符间隔的双出现输出 202 字节，期望 207）。`absolutize_dates` 对
yesterday/today/tomorrow 逐词调用该函数，用户笔记中同一相对日期出现两次即让 DreamPass
的 Consolidate 阶段 panic，整个 dream 失败（`run_phases` 无捕获）。现有测试
`test_dream_absolutizes_dates` 只覆盖单次出现，把缺陷钉在盲区。本合约把「多出现替换的
正确性 + 单次 lowercase 的效率语义保留」固化为类级不变量。

## 已定决策

- **坐标系统一为绝对索引**：修复方案保持「每词一次 lowercase 副本」的效率骨架（R3 #8 的
  效率意图保留），但循环内所有索引使用同一坐标系——`search` 在 `lowered` 上做
  `find(word)` 得到 `pos` 时，`rest` 的对应切点为 `pos` 相对 `search` 起点的换算（实现
  形态不限：如全程用 `lowered.find(word)` 返回的绝对位置 + 在 `lowered`/原文本同步切片，
  或 `rest` 与 `search` 共用同一推进偏移的游标写法），不变量是：
  `test_replace_case_insensitive_double_close` / `test_replace_case_insensitive_double_far` /
  `test_replace_case_insensitive_triple` 三个形态的替换既不 panic 也不丢字节。ASCII-only
  lowering 保字节偏移不变的前提假设保留（三个替换词 yesterday/today/tomorrow 均为 ASCII，
  lowered 与原文等长等偏移成立）。
- **表驱动钉死缺陷形状**：测试用例必须覆盖四类形态——单次出现（现状基线）、近距双出现
  （原 panic 形状）、远距双出现（原静默丢字节形状）、三次及以上出现（循环第三轮迭代）。
  每类断言输出与期望字符串**完全相等**（非仅长度/包含关系——丢字节类缺陷只有全等断言
  能暴露）。
- **dream 全链路不因替换崩溃**：`DreamPass::run_phases` 的 Consolidate 阶段对含双相对日期
  的主题文件正常完成（端到端场景 `test_dream_survives_double_relative_dates`），产物日期
  为绝对 ISO 日期。
- **大小写不语义保留**：`"Yesterday"` / `"TODAY"` 等大小写变体与全小写形态同样被替换
  （`to_ascii_lowercase` 语义不变，`test_replace_case_insensitive_mixed_case` 钉死基线行为）。

## 边界

### 允许修改
- crates/shadow-memory/src/lib.rs（`replace_case_insensitive` 函数体）
- crates/shadow-memory/src/tests.rs（表驱动新场景 + dream 端到端场景）

### 禁止做
- 不改 `absolutize_dates` 的对外签名与替换词集合（yesterday/today/tomorrow、本地时区
  参考日语义不变——M3 R2 已裁决）
- 不改 `MemoryEntry` / frontmatter / DreamPass 四阶段结构
- 不回退到每迭代一次 lowercase 的 O(n·k) 形态（效率意图保留）
- 不引入 regex 或新依赖
- 不改 `write_index_capped` / `grep_recall` / 锁机制

## 完成条件

<!-- lint-ack: decision-coverage — 「坐标系统一为绝对索引」与「dream 全链路不因替换崩溃」两个决策的覆盖场景实际存在（multi-occurrence-correctness 规则的 double_close/double_far/triple 场景与 dream-consolidate-survives 规则的 test_dream_survives_double_relative_dates 场景），matcher 对技术中文关键词无法连接，人工确认覆盖成立 -->

### Rule: multi-occurrence-correctness — 多出现替换不 panic 不丢字节

场景: 近距双出现全等替换（critical）
  标签: critical
  测试: test_replace_case_insensitive_double_close
  层级: 单元
  假设 文本 `"today and today"` 与替换词 today → "2026-08-18"
  当 `replace_case_insensitive` 执行
  那么 返回 `"2026-08-18 and 2026-08-18"` 且不 panic

场景: 远距双出现全等替换（critical）
  标签: critical
  测试: test_replace_case_insensitive_double_far
  假设 文本为 `"today" + "x"×200 + "today tail"` 与替换词 today → "D"
  当 `replace_case_insensitive` 执行（`test_replace_case_insensitive_double_close` / `test_replace_case_insensitive_double_far` 同族形态）
  那么 返回 `"D" + "x"×200 + "D tail"`（逐字节全等，无尾部丢失）

场景: 三次出现循环收敛
  测试: test_replace_case_insensitive_triple
  假设 文本 `"yesterday, yesterday and yesterday"` 与替换词 yesterday
  当 `replace_case_insensitive` 执行
  那么 三处全部替换且输出与期望全等

场景: 大小写变体替换保留
  测试: test_replace_case_insensitive_mixed_case
  假设 文本 `"Today and TODAY and today"`
  当 `replace_case_insensitive` 以 today 替换执行
  那么 三处大小写形态全部替换为同一目标串

### Rule: dream-consolidate-survives — dream 链路多相对日期端到端

场景: 双相对日期主题文件 dream 完成
  测试: test_dream_survives_double_relative_dates
  层级: 集成
  假设 主题文件 body 含 `"met yesterday, deployed yesterday"`（同一相对日期两次）
  当 `DreamPass::run` 执行
  那么 返回 Ok 且产物文件中两处均为绝对 ISO 日期（无 panic、无丢字节的半替换形态）

场景: 单出现基线零回归
  测试: test_dream_absolutizes_dates
  假设 M3 基线的单相对日期主题文件
  当 `DreamPass::run` 执行
  那么 既有断言原样通过（绝对化语义与本地时区参考日不变）
