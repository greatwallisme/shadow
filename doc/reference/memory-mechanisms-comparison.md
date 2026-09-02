# 记忆机制对照：shadow auto-memory/dream vs Claude Code 2.1.212

调研日期：2026-09-02。对照基线：CC 2.1.212（decoded-organized + `packages/memory/src/` 完整源码）。
用户发现三问题（1 记忆内容粗浅 2 无 improve memory 机制 3 MEMORY.md 行数检测），逐条取证后全部成立，
且差距比用户指出更深。shadow 侧结论均已对当前 HEAD d5baeeb 代码核实（file:line 实读）。

---

## 0. 总差距结论

shadow 的 auto-memory（合约 160）+ dream（合约 025/029）实现了 CC 机制的「骨架」：完美分叉抽取代理、
受限工具面、frontmatter 四类型、MEMORY.md 索引、200 行/25 KiB 写时帽、锁下四阶段 dream。
但 CC 的质量来自 **提示词信息量**（几 KB 的类型学指导）与 **dream 是真正的 LLM 反思代理**，而 shadow
在这两点上都是空壳或退化形态。逐条如下。

---

## 1. 问题一：shadow 形成的记忆内容很粗浅 — 成立，根因在提取提示词

**shadow 侧（crates/shadow-core/src/prompt/assets/memory-extract.md，77 行）**

- 类型学仅四行枚举（L33-38）：
  - `user`：who the user is — role, expertise, preferences, environment facts
  - `feedback`：guidance the user has given…include why it matters
  - `project`：ongoing work, goals, constraints not derivable from the code alone
  - `reference`：pointers to external resources
- 「How to save」仅格式：frontmatter 三字段 + `**Why:**`/`**How to apply:**` 一句话提及（L64-65）
- 无 when_to_save / how_to_use / body_structure / examples 四面指导

**CC 侧（packages/memory/src/memoryTypes.ts，TYPES_SECTION_INDIVIDUAL）**

- 每类型四件套 `<description>` `<when_to_save>` `<how_to_use>` `<body_structure>` `<examples>`，
  全部含正反例。总量级：shadow 四行 vs CC 数 KB。
- 关键差异条目（全部 shadow 缺失）：
  - user：负判断记忆禁令（"Avoid writing memories about the user that could be viewed as a negative
    judgement"）
  - feedback 双向记录：「Record from failure AND success: if you only save corrections, you will avoid
    past mistakes but drift away from approaches the user has already validated, and may grow overly
    cautious.」——CC 有 eval 证据支撑（memory-prompt-iteration case 3，0/2 → 3/3）
  - feedback 的 confirmations are quieter — watch for them（确认比纠正更安静，要主动盯）
  - project：always convert relative dates…（shadow 只在 dream pass 里代码级 `absolutize_dates`，
    且只处理 yesterday/today/tomorrow 三词）
  - body_structure：lead with rule + Why + How to apply
- WHAT_NOT_TO_SAVE（L186-195）shadow 也薄得多：CC 明确列出「debugging solutions or fix recipes」、
  「anything already documented in CLAUDE.md」、以及 **explicit-save gate**（"These exclusions apply
  even when the user explicitly asks you to save. If they ask you to save a PR list or activity
  summary, even ask what was surprising or non-obvious — that is the part worth keeping."）——shadow
  的版本是反向：用户显式让记就记，无质量闸门。
- CC 还有 WHEN_TO_ACCESS_SECTION（含 MEMORY_DRIFT_CAVEAT：verify memory against current state，
  stale 则更新源）、TRUSTING_RECALL_SECTION、「Memory and other forms of persistence」（plan/task 与
  memory 的分工）。shadow 主代理系统提示（baseline.md，75 行）只有 L75 一句 "then memory notes"，
  模型根本不知道有记忆系统、如何往里写、如何引用。

**结论**：shadow 提取子代理拿到的指导信息量约为 CC 的十分之一，产出「粗浅」是提示词决定的，不是
分叉机制决定——分叉机制本身两侧同构。

## 2. 问题二：shadow 没有 improve memory 机制 — 成立，dream 是纯代码 pass，零 LLM

**CC 侧（consolidationPrompt.ts / 2.1.212 team/3717.js generateDreamPrompt）**

CC 的 dream 是一个**完整的反思代理 prompt**（约 3KB），四阶段全由模型驱动：
- Phase 1 Orient：ls 目录、读 MEMORY.md、skim 主题文件、ls -R logs/（每会话一个活动日志文件）
- Phase 2 Gather recent signal：会话日志（最近 1-3 天，前缀编码 `>`/`<`/`.`）→ 已漂移的旧记忆 →
  grep JSONL 转录（"Don't exhaustively read transcripts. Look only for things you already suspect matter."）
- Phase 3 Consolidate：合并新信号进既有主题文件（not near-duplicates）、相对日期转绝对、删除被
  代码现状反驳的事实（fix at the source）
- Phase 4 Prune and index：MEMORY.md 保持 <200 行 且 <25KB；删除 stale/superseded 指针；**降级
  超长索引行**（>200 chars 的行是内容跑进索引了——shorten the line, move the detail）；解决矛盾
- 附加段：team memory 保守修剪原则；Reconcile memories against CLAUDE.md（memory stale→删记忆 /
  CLAUDE.md stale→标注矛盾交给用户）；Return a brief summary

**shadow 侧（crates/shadow-memory/src/lib.rs:336-443 DreamPass::run）**

四个「阶段」全部是确定性代码，无任何模型调用：
- Orient = `read_index` + `topic_files`
- Gather = 读所有 topic 文件
- Consolidate = `absolutize_dates`（只替换 yesterday/today/tomorrow 三个词）+ 按 name 精确匹配
  合并 body（`push('\n') + push_str` 纯拼接——不是语义合并，是串接）
- Prune = `write_index_capped`（超帽时从最旧行开始静默删，**无任何 CC 式「降级/移动详情」逻辑，
  也无 CC 式删 stale 指针——shadow 从不做语义级改进**）
- 无 transcript/logs 源，无 CLAUDE.md reconcile，无「删除被现实反驳的记忆」——一切改进动作
  shadow 都没有。`/dream` 报告的 "consolidated" 只有行数与主题数。

**结论**：CC 的 dream = 一次受锁约束的 LLM 反思 pass；shadow 的 dream = 一次字符串处理。
「没有 improve memory 机制」成立，且 shadow 的 `/dream` 给用户的观感是「跑了但什么也没变好」。

## 3. 问题三：MEMORY.md 行数检测 — 成立，shadow 只有写时静默裁剪，无检测/警告面

**CC 侧（memoryEntrypoint.ts + memdir.ts truncateEntrypointContent）**

- 常量 `MAX_ENTRYPOINT_LINES = 200`、`MAX_ENTRYPOINT_BYTES = 25_000`（与 shadow 的
  INDEX_MAX_LINES/INDEX_MAX_BYTES 数值相同，shadow 这两个常量本身没抄错）
- **读时检测**：`buildMemoryPrompt` 每次注入系统提示时走 `truncateEntrypointContent`——先按行截，
  再按字节在最后一个换行处截；**截断时在内容尾部追加 WARNING**（"MEMORY.md is 217 lines (limit:
  200). Only part of it was loaded. Keep index entries to one line under ~200 chars; move detail
  into topic files."）——模型看得见截断发生了，知道要提示用户整理索引。
- **观测**：`logMemoryDirCounts` 把 was_truncated / was_byte_truncated / line_count 打点
  （tengu_memdir_loaded）
- **反馈环**：dream Phase 4 prompt 直接引用 `MAX_ENTRYPOINT_LINES` 常量值（"so it stays under
  ${LINE_CAP} lines AND under ~25KB"），dream 负责把索引收回帽内。

**shadow 侧**

- `write_index_capped`（lib.rs:262-280）：写时 while 循环从最旧行开始删，**无任何检测/警告信号，
  无观测打点，模型不可见**。行被删了，模型与用户都永远不知道。
- `memory_layer`（shadow-core/src/memory/mod.rs:69-79）：读时 verbatim join，注释明说
  「the caps already live at write time in write_index_Capped」——即 shadow 刻意选择了写时静默删，
  放弃了 CC 的读时检测+WARNING+反馈环。
- 更重的一条：**shadow 模型侧完全不知道 200 行帽存在**——extract prompt L73 只说 "the index is
  truncated after 200 lines, so keep it concise"（告知抽取代理），但主代理系统提示没有记忆指令段，
  主代理（/remember、dream 之外的写路径）不知道。

**结论**：用户看到的「CC 有行数检测机制」= 读时检测 + WARNING 注入 + dream 反馈环三点；
shadow 三点皆无，只有写时静默丢行。

## 4. 附加差距（取证中浮现的更多缺口）

1. **主代理无记忆素养**：CC 把完整记忆指令段（类型学/保存规则/引用规则/drift caveat/persistence
   分工）放进主代理系统提示（buildMemoryPrompt）；shadow 主代理系统提示零记忆指令，
   baseline.md:75 只有一句 "then memory notes"。主代理在会话内不会主动保存记忆，全部依赖回合末
   抽取代理。
2. **`grep_recall` 生产零调用**（crates/shadow-memory/src/lib.rs:304，grep 全 workspace 仅定义+
   测试引用）：CC 召回 = buildMemoryPrompt 注入 + findRelevantMemories（小模型选 ≤5 文件）双路；
   shadow 召回 = 索引常驻注入单路，主题文件 grep 召回从未接线生产。
3. **每回合退出 drain 等待 60s**（extract_drain_timeout_secs 默认 60）——CC 的 print.ts drain 也是
   60s，两侧同构，无差距。此项不计缺口。
4. **CC 有 daily-log 模式**（buildAssistantDailyLogPrompt，KAIROS gate）：长会话 append-only 日志
   + 夜间提炼进 MEMORY.md；shadow 无对应物。此项可归入 v1 非目标（CC 也是 feature-gated），不计入
   核心差距，但 dream 的「从会话日志收集信号」思想值得吸收。
5. **CC dream 有 cron/nightly 形态**（/dream nightly → CronList/CronDelete/CronCreate 装后台任务）；
   shadow dream 触发面 = 手动 /dream + auto_dream_on_exit（默认 false）。此项为触发面差距，非机制
   缺口。

## 5. 可行动修复方向（供定夺，未经同意不动合约/代码）

按「对齐 CC」目标排序：

| # | 方向 | 对齐 CC 的落点 | 涉及 |
| --- | --- | --- | 027/160/025 修订 |
| A | 提取提示词补齐类型学四件套 + WHAT_NOT_TO_SAVE 强化 + explicit-save gate | memoryTypes.ts 全文对齐 | memory-extract.md + 守卫 |
| B | 主代理系统提示补记忆素养段（含 drift caveat + persistence 分工） | buildMemoryLines | baseline/提示词装配 |
| C | dream 升级为 LLM 反思代理（四阶段 prompt 对齐 generateDreamPrompt；锁保留） | consolidationPrompt.ts | 025 修订 + core 装配 |
| D | 读时截断检测 + WARNING 注入 + 观测打点 + dream prompt 引用帽常量 | memdir.ts 三点 | 027/160 修订 |
| E | `grep_recall` 接线或删除（零调用死代码） | findRelevantMemories | 025/160 修订 |

A/B/D 与 CC 常量与文本均可逐字对齐；C 是结构性改动（dream 从纯代码 pass 变 LLM pass，涉及锁
时长、退出臂 spawn_blocking、成本），需要用户定夺是否做。E 需定夺接线还是删除。
