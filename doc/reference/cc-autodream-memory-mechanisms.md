# CC autoDream 与记忆功能机制全解（claude-code 2.1.212 decoded 取证）

取证日期：2026-09-23。真源：`/root/project/reference/claude-code/bun-demincer/work/claude-code-2.1.212/decoded/`（下文 `文件:行号` 均指该目录内文件）。本文是纯 CC 机制参考（shadow 对照现状见 §9；2026-09-02 那轮差距对照见 `memory-mechanisms-comparison.md`）。

用户点名的 8 个 tengu flag 全部定位并通读源码：onyx_plover（3709）、passport_quail（2240/3714）、moth_copse（2240）、stone_shell（2271）、silk_ledger（3651）、ochre_finch（2268）、memory_bulk_inflate（3653）、mem_push_delete_mode（3653）。

---

## 1. 特性开关总表

| flag | 位置 | 语义 | 官方默认 |
| --- | --- | --- | --- |
| `tengu_onyx_plover` | 3709.js:12-28 | autoDream 总闸。取值为对象 `{enabled, available, minHours, minSessions}` 或 null；null 即关闭。spinner 配置 `autoDreamEnabled` 可覆写（3709.js:25-27） | null（关） |
| `tengu_passport_quail` | 2240.js:77-80、3714.js:303 | 回合末记忆提取 fork 的总闸。`isPassportQuailEnabled()` = flag 开 且（非交互式场景需再过 `tengu_slate_thimble`） | false |
| `tengu_moth_copse` | 2240.js:44-48 | 置 `hasGuidelines()` 为真 = 启用 memory stores（多店）语义；使 stone_shell 目录式系统提示路径退位（2273.js:216） | false |
| `tengu_stone_shell` | 2271.js:15-25 | `shouldUseMemory()`：`# auto memory` 长模板系统提示的门。要求：无 `CLAUDE_COWORK_MEMORY_GUIDELINES`、无 stores、非 Windows | false |
| `tengu_silk_ledger` | 3651.js:20-25 | 组织级共享记忆（org memory）：account/org uuid 双键身份、rw/ro store 模式、凭据管理、`CLAUDE_CODE_DISABLE_ORG_MEMORY` 逃生门 | false |
| `tengu_ochre_finch` | 2268.js:9-26 | memory types 分类学帮助文本（追加进记忆提示）；配套 `memory-types` skill 引导语 | false |
| `tengu_memory_bulk_inflate` | 3653.js:606-739 | 团队 store 整库导出快路径：`exportAll()` NDJSON 流一次拉全（30 分钟 deadline、行数上限），失败回退逐文件 pull | true |
| `tengu_mem_push_delete_mode` | 3653.js:53-58 | 团队 store 删除传播模式：`corroborate`（默认；本地缺席需 2 次扫描且 ≥30 秒才向远端传播删除）/ `immediate` / `never` | corroborate |

非 flag 的同链门：

- `cf()`（0232.js:168）= `CLAUDE_CODE_SIMPLE` 或 `--bare`：**直接跳过回合末的提取与 dream**（3731.js:157）。
- `Mm()`（2240.js:26-43）auto memory 目录总门：memory paused、safe/bare 模式、`CLAUDE_CODE_DISABLE_AUTO_MEMORY`、`CLAUDE_CODE_SIMPLE`、remote 且无 `CLAUDE_CODE_REMOTE_MEMORY_DIR`、stores 特性开启（`isMemoryFeatureEnabled`，2240.js:69-76）任一命中即关；spinner 配置 `autoMemoryEnabled` 可覆写；默认开。
- `hasGuidelines()`（2240.js:44-48）= moth_copse 或 stores 已发现 或 `CLAUDE_MEMORY_STORES` 环境变量。
- `isMemoryPaused()`（0128.js）：`/pause-memory` 运行时暂停面（tool filter 第一条拒绝理由，3714.js:139-140）。

## 2. 触发机制与时机

### 2.1 触发点：回合结束（Stop 处理），不是工具轮次之间

`_7u`（3731.js:145-510）是主线程 Stop hook 执行器。它在**一次用户请求的代理运行完整结束**时执行（工具轮次之间不触发）。记忆触发就在这里（3731.js:157-163）：

```
if (!cf()) {                                       // 非 simple / --bare
  handleSuggestionRequest(...)                     // 顺带：下一步输入建议
  if (!toolUseContext.agentId && isPassportQuailEnabled())
      executeExtractMemories(params, appendSystemMessage)   // ① 提取
  if (!toolUseContext.agentId)
      triggerAutoDream(params, appendSystemMessage)         // ② dream（内部多门，多数回合空跑）
}
```

要点：**触发与该回合是否用了工具无关**——重度工具使用的任务完成后同样触发提取；subagent（有 agentId）永不触发；simple/bare 模式全跳过。

### 2.2 ① extractMemories 门链与合并语义（3714.js）

入口 `a()`（3714.js:301-313）：

1. subagent 跳过（`agentId` 存在）。
2. `tengu_passport_quail` 未开 → 跳过。
3. `Mm()` 未开（auto memory 总门）→ 跳过。
4. remote 会话 → 跳过。
5. **进行中合并（coalesce）**：上一次提取还在跑 → 本次上下文 stash 起来（3714.js:306-311），记 `tengu_extract_memories_coalesced`；等在途完成后在 `finally` 里补一次 `isTrailingRun: true` 的合并提取（3714.js:289-299）。

核心 `s()`（3714.js:203-300）内部再筛：

- **直写跳过** `hasDirectMemoryWrite`（3714.js:37-53）：上次提取标记之后，主对话已有 write/edit 落在个人记忆目录内 → 本次跳过（主代理已经自己记了），记 `tengu_extract_memories_skipped_direct_write`。
- **无 prose 跳过** `hasUserProseAfter` + `isUserProseMessage`（3714.js:57-75）：上次提取之后没有一条 ≥3 词（`MIN_WORD_COUNT = 3`，3714.js:338）的非 meta 用户消息 → 跳过，记 `tengu_extract_memories_skipped_no_prose`。
- 每 N 回合节流：`tengu_bramble_lintel`（默认 1 = 每次都跑；非 trailing run 才计数，3714.js:222-227）。

执行形态：

- `runAgent` fork（`forkLabel: "extract_memories"`、`querySource: "extract_memories"`、`maxTurns: 5`、`skipTranscript: true`），prompt 复用主对话的 cache-safe 参数（同前缀共享 provider prompt cache；`skipCacheWrite` 受 `isBasaltSpurEnabled()` 控制，3714.js:234-243）。
- 提取前 `scanMemoryFiles` 扫记忆目录并把既有文件清单格式化进提示词（3714.js:232-233）。
- 提取后：`getWrittenMemoryPaths` 收集子代理写过的 `.md`（3714.js:183-195）；有产出则 `appendSystemMessage(mapFilesTouched(paths))` —— 主对话收到一条「Improved N memory files」式的系统通知；遥测 `tengu_extract_memories_extraction`（input/output/cache token、命中率、message_count、turn_count、files_written、memories_saved、duration_ms，3714.js:264-275）。
- 会话退出兜底 `drainPendingExtraction(60000)`：等在途提取最多 60 秒落盘（6204/6205.js 调用）。

### 2.3 ② autoDream 门链（3719.js）

`setupAutoDream` 把 `autoDreamFn` 装好，`triggerAutoDream` 每回合末调用，内部顺序（3719.js:28-83）：

1. `canAutoDream()`（3719.js:20-24）：非 remote、`Mm()` 开、`isAutoDreamEnabled()`（3709.js:23-28）。
2. 距上次整并 ≥ `minHours`：读 `.consolidate-lock` 文件的 mtime 作为「上次整并时间」（3451.js，`lockFileName = ".consolidate-lock"`、`lockMaxAgeMs = 3600000`）；不足 24 小时（默认）直接返回。
3. 距上次**扫描尝试** ≥ `SCAN_THROTTLE_MS = 600000`（10 分钟，3719.js:205）——时间门过了也别每回合都列会话。
4. `getRecentSessions(sinceMtime)`（3451.js:60-64）：**transcripts 目录里 mtime 晚于锁时间的会话 id 列表**（`listSessionFilesInDir`），剔除当前会话；数量 < `minSessions`（默认 5）→ 跳过，记 `tengu_auto_dream_skipped {reason: "sessions", session_count, min_required}`。
5. 抢锁（3719.js:72-83）：拿不到（别的进程在整并）→ 跳过，`reason: "lock"`。
6. 全门通过才 fork（`forkLabel: "auto_dream"`、`querySource: "auto_dream"`、`skipTranscript: true`）。遥测 `tengu_auto_dream_fired {hours_since, sessions_since, team_memory_enabled}`。
7. 失败回滚：fork 阶段失败要 `updateMtime` 回写旧时间（3451.js:49-60），否则「下次触发被推迟到 minHours 之后」；完成/失败/中止各有遥测（`tengu_auto_dream_completed/failed`）。

配置默认 `DEFAULT_CONFIG = { minHours: 24, minSessions: 5 }`（3720.js:27），可被 onyx_plover 对象的 `minHours`/`minSessions` 覆写（3719.js:7-19）。

fork 时的运行时附加上下文（3719.js:99-105）拼进 dream 提示词：

- 工具约束预告：「Shell access is restricted to read-only commands (`ls`, `find`, `grep`, `cat`, `stat`, `wc`, `head`, `tail`, and similar) plus deleting `.md` paths inside the memory directory…」
- 「Sessions since last consolidation (N):」逐条列出会话 id。
- 附带 `countDailyLogs`（记忆目录 `logs/` 下的 `.md` 计数，3719.js:191-199）进遥测。

### 2.4 Dream 子代理进度呈现（3719.js:91-135、164-190）

- `createDreamSession` 在 taskRegistry 注册一个可见的 dream 任务；`createOnMessageHandler` 逐消息累计文本与工具调用数，并从 Edit/Write 的 `file_path`、shell rm 命令（正则抽 `.md` 路径）实时跟踪 `filesTouched`。
- 完成且 `filesTouched > 0`：向 appState `pendingMemoryUpdates` 推 `{source: "dream", summary: "consolidated N memory files", paths}`，UI 呈现「Improved …」通知。

## 3. 提取提示词逐字要点（`nYu`，3713.js）

开头身份句：「You are now acting as the memory extraction subagent. Analyze the most recent ~N messages above and use them to update your persistent memory systems.」

随后依次（要点保真）：

1. 工具白名单声明：READ/grep/glob + **只读** shell（Windows/POSIX 两套措辞按平台选择）+ Edit/Write 限记忆目录内路径 + shell `rm`/`Remove-Item` 限记忆目录内路径。「All other tools — MCP, Agent, write-capable shell, etc — will be denied.」
2. 回合预算策略：「You have a limited turn budget. Edit requires a prior Read of the same file, so the efficient strategy is: turn 1 — issue all Read calls in parallel for every file you might update; turn 2 — issue all Write/Edit calls in parallel. Do not interleave reads and writes across multiple turns.」
3. 硬约束：「You MUST only use content from the last ~N messages to update your persistent memories. Do not waste any turns attempting to investigate or verify that content further — no grepping source files, no reading code to confirm a pattern exists, no git commands.」
4. 既有文件清单（有则附）：「## Existing memory files … Check this list before writing — update an existing file rather than creating a duplicate.」
5. 空手契约：「If nothing is worth saving, output only 'Nothing to save.' Do not explain why.」
6. 显式记/忘：「If the user explicitly asks you to remember something, save it immediately…If they ask you to forget something, find and remove the relevant entry.」
7. 格式引用：「Apply the memory-writing guidance and frontmatter format from the Memory section of your system prompt — it is already in your context above.」（types 版本多一句 memory types；memory-only 模式补「skip the project-skill upkeep step」）。

types 分类学本体（ochre_finch 门，2268.js:12-26）是追加在**主代理**记忆段的「## Types of memory」清单：逐类型 `- **type** — description`，并引导「决定保存后调用 `memory-types` skill 查 scope/body 结构与示例」。

## 4. 主代理系统提示装配（`getMemoryPrompt`，2273.js:177-303）

五级优先：

1. `CLAUDE_COWORK_MEMORY_GUIDELINES` 全量覆写 → `# auto memory\n<guidelines>`（2273.js:181-192）。
2. 目录式且无 stores 且 `shouldUseMemory()`（stone_shell 路径，2273.js:216-229）→ `U1c`（2271.js:32-40）：`# auto memory` + `memoryPromptTemplate` + 附加段（team 索引等）。
3. `Mm() && OS(e)` → `buildMemoryPrompt`（另一模型面）。
4. Windows → team memory 指令（`generateTeamMemoryInstructions`）。
5. 目录式兜底 → `buildGuidelines("auto memory", dir, {skipIndex: hasGuidelines()})`（2273.js:278-292）。

都不满足 → 返回 null（同时打 `tengu_memdir_disabled`）。

装配动作之一是 `setMemoryGuidelines(true/false)`（2273.js:189/227/242/265/275/289）锁存 `hasMemoryWritingGuidance()`——dream/提取提示词据此选择引用措辞（3713.js:38-44、3719.js:106）。

### 4.1 长模板 `memoryPromptTemplate`（stone_shell 路径，2271.js:41-122）

结构（要点保真）：

- 开场：记忆目录路径 + 「你存这里的对未来会话可见；本会话其余什么都不留存；目录里全是你在过往会话里存的笔记」。
- **How to use your memories**：记忆帮你是更有效的协作者；犯错被纠正后不记就会重犯。使用姿态 = 「像人一样把记忆当起点/背景，回答前对照当前现状验证」（48 行整段）。
- **Good vs. bad memories** 三判据，各带正/反清单：
  - Applicable：能改变未来行为（用户纠正过的路线、用户陈述的偏好、非显然的流程/不变量）。不适用：环境已自明的（CLAUDE.md、代码结构、git 历史）、无行为后果的叙事、纯工具参数/输出。
  - Durable：跨会话有效的偏好/流程，写到比单实例更一般层（「retry > 3 对该服务适得其反」而非「这里改成了 3」）。不 durable：live status 措辞（in-flight / currently broken / must merge before X）、快速翻转的时点快照（role holders、branch/PR 清单、修复状态）。
  - Legible：单一主题、完整句子、Wikipedia 短文风、自足引用、写 why。不 legible：多主题拼盘、缩写链、未解析指代（"the fix"、"Pam's active work area"）、草稿体。
- **When to write to memory**（硬义务）：用户纠正（含反问式质疑「wait, won't this break X?」也算纠正，答完就要记）与环境新知（工具结果发现模式失效/工具不存在，继续工作前先记）。时效纪律：**必须在本回合的工具调用里完成写入才算回合结束**——「回复里给出 next-step offer 也算纠正已发生，等确认正是记忆溜走的路径」（109 行整段）。
- **How to write to memory**：一文件一记忆 + frontmatter（`name` kebab-case、`description` 一行）。

### 4.2 精简变体 `buildGuidelines`（2273.js:76-143）与索引纪律

- 两步写法：Step 1 写 topic 文件（frontmatter + rendered types）；Step 2 往 `MEMORY.md` 加一行指针（「`MEMORY.md` is an index, not a memory — each entry one line under ~150 chars: `- [Title](file.md) — one-line hook`. It has no frontmatter. Never write memory content directly into it.」）。
- `MEMORY.md` 恒载入上下文：`LINE_CAP = 200` 行（2265.js:24），读时 `stripFrontmatter`/`truncateEntrypointContent`（2273.js:9-48）行帽+字节帽（SPLICE_CAP）双截，**截断在尾部追加 WARNING**（「Only part of it was loaded. Keep index entries to one line under ~200 chars; move detail into topic files.」）；空索引显示「Your MEMORY.md is currently empty…」。
- 其他段：exclusions、memory staleness 警告（2268.js:56-57「记忆是时点快照，回答前先对现状验证；冲突时信现状，并更新/删除陈旧记忆」）、`Memory and other forms of persistence`（plan 用于方案对齐、tasks 用于会话内进度、memory 只留给跨会话之物）、引用指令（gorse_fathom memory-only 模式 + saltMarsh `<cc-memory filenames="…">` 标签引用规范，2268.js:36-46）。
- 自定义 agent：`initializeMemory`（2273.js:144-176）同机制给 agent 级 memoryDir，`MEMORY.md` 内容直接内联，类型标 `auto` vs `agent`，打 `tengu_memdir_loaded` 观测。

## 5. Dream 提示词四阶段逐字要点（`generateDreamPrompt`，3717.js:7-74）

标题与定位：「# Dream: Memory Consolidation — You are performing a dream, a reflective pass over your memory files…」；给出记忆目录与 transcripts 目录（「large JSONL files — grep narrowly, don't read whole files」）。

- **Phase 1 Orient**：`ls` 记忆目录；读 `MEMORY.md`；skim 既有 topic 文件防重复；`ls -R logs/`——**记忆目录下的每会话活动日志**（`logs/YYYY/MM/DD/`，有 `sessions/` 子目录也一并看）。
- **Phase 2 Gather recent signal**（优先级排序）：1) session logs（`logs/YYYY/MM/DD/<id>-<title>.md`，读最近 1–3 天，行前缀 `>` user、`<` assistant、`.` tool call）；2) 与现状矛盾的既有记忆；3) 按需窄 grep JSONL transcripts（给了模板命令 `grep -rn "<narrow term>" <dir>/ --include="*.jsonl" | tail -50`）。收尾告诫：「Don't exhaustively read transcripts. Look only for things you already suspect matter.」
- **Phase 3 Consolidate**：写/改顶层 topic 文件；「Use the memory file format and type conventions from your system prompt's auto-memory section — it's the source of truth」；合并近重复、相对日期转绝对、删被现况否证的事实（「fix it at the source」）。
- **Phase 4 Prune and index**：`MEMORY.md` 保持 ≤ `LINE_CAP`(200) 行且 ≤~25KB；单条 ≤~150 字符；删 stale/superseded 指针；**降级超长索引行**（>200 字符的行是把内容写进了索引——缩短该行、把详情挪进 topic 文件）；补新指针；解决文件间矛盾。
- **Reconcile memories against CLAUDE.md**（`reconcileSection`，3717.js:77-85）：memory stale → 删记忆或改到与 CLAUDE.md 一致（why 还有用就留 why）；memory 更晚且明确纠正 CLAUDE.md → **dream 中不许改 CLAUDE.md**，在记忆上标注「contradicts CLAUDE.md — verify which is current」并写进摘要交用户；非冲突（补细节/带理由收窄）→ 不动。附注：「feedback 记忆的 why=用户纠正 叙事不构成它比 CLAUDE.md 新的证据」。
- Windows/team 附加段（3717.js:75-76）：`team/` 子目录保守剪除（「不确定就留着——陈旧团队记忆代价小，删掉队友的承重笔记代价大」）；dream 中不做个人→team 晋升（那是 `/remember` 的用户决定）。
- 收尾：「Return a brief summary of what you consolidated, updated, or pruned. If nothing changed (memories are already tight), say so.」

## 6. 执行沙箱（`createToolFilter`，3714.js:137-173）

顺序判定：

1. `isMemoryPaused()` → 全部拒绝（「Run /pause-memory to resume automemory」）。
2. repl 工具 → 放行。
3. READ/grep/glob → 放行（先过 `checkReadNetworkPathSafety` 网络路径安全检查）。
4. shell 类：schema 校验后 `isReadOnly(input)` 直接放行只读命令；否则走 `isRmCommand`（3714.js:103-133，POSIX）逐项校验——恰好一条简单命令、argv[0]=rm、无重定向、无环境变量前缀、无递归 flag、无通配符、每个目标绝对路径且 `.md` 结尾且 `isPersonalPath`——全过才放行删记忆文件；Windows 侧 `isRemoveItemCommand`（3714.js:83-102）同语义（`-Path`/`-LiteralPath` 白名单）。其余拒绝，拒绝文案里点明白名单。
5. Edit/Write：`file_path` 以 `.md` 结尾且 `isValidPath` = `isSubpathOfMemoryDir`（2240.js:137-142：在记忆目录之下且不落入排除词目录——`excludedWords`：`.git/hooks/.husky/.githooks/node_modules/.vscode/.idea/head/config/objects/refs/.claude/skills/commands/agents/.cargo/.devcontainer/.yarn/.mvn`，2240.js:4-24）。
6. 其余一律拒绝（「only Read, Grep, Glob, read-only Bash, and Edit/Write within <dir> are allowed」）。

拒绝即遥测：`tengu_auto_mem_tool_denied {tool_name}`。

## 7. 团队/组织层（silk_ledger / moth_copse 族，3653.js）

纯企业/团队面，个人 auto memory 不经过这层：

- 多店同步 `createMultiStoreState`（3653.js:64-93）：每店 `mount` 目录 + scope（team/user）+ 后端 partition；`.memory-sync` manifest 记 partitionId（manifestVersion 1）。
- pull `pullStore`（3653.js:461-605）：canonicity fail-closed（mount 目录逃逸即拒）→ basis 校验（manifest 缺失/换 partition → 作废 basis 或抑制整店）→ `bulkInflate` 快路径 → 逐文件回退；写入保护（首次 pull 保住并发本地写）、远端删除遇本地未推改动的 conflict notice（保留本地、逐案文案）、`pullWrittenMtimes` 防 pull 覆盖刚写的文件。
- `bulkInflate`（3653.js:606-739）：`exportAll()` NDJSON（`processMemoryExport`：30 分钟 deadline、并发上限 6、行长/行数上限），路径合法化 + secret 检测（`detectSecrets` 命中即跳过）、同路径多版本去重（findLast 定仲裁版本）；不完整即整体回退逐文件 pull。
- push `pushStore`（3653.js:875-1075）：ro 店/discovery 店权限门 → 差异扫描 → create/update（404 回退 create、ConflictError 恢复链：refetch 限 `maxConflictRefetches = 3` 次 / 5 分钟窗，超出交 conflict notice）→ 删除传播按 `getPushDeleteMode()`：corroborate 需连续 2 次 missing 且 ≥ `deleteConfirmationDelay = 30000`ms 才传播，immediate 立即，never 只计数；重出现的待删项撤销。
- 韧性：连续 `maxPermanentFailures = 3` 次永久失败 → 抑制该店 `suppressionDuration = 300000`ms（5 分钟）+ 用户通知（「Recent memory writes are saved locally but are NOT being persisted to shared memory…」）；恢复时补发通知；周期 resync `tengu_memory_store_resync_interval_minutes`（默认 60，下限 1，可禁）。
- 尺寸纪律：`maxFileSize = 102400`（100KB）超限跳过；`maxConcurrentWrites = 6`。
- 观测：`tengu_team_mem_multistore_sync`（每轮 pull/push 读写删/冲突/失败汇总）、`tengu_team_mem_push_delete_deferred`、`tengu_team_mem_conflict_recovered`、`tengu_team_mem_foreign_partition_suppressed` 等。

## 8. 常量速查

| 常量 | 值 | 位置 |
| --- | --- | --- |
| autoDream 默认门 | minHours 24 / minSessions 5 | 3720.js:27 |
| 扫描节流 | 600000ms（10min） | 3719.js:205 |
| 整并锁 | `.consolidate-lock`，maxAge 1h | 3451.js |
| 提取 fork | maxTurns 5，skipTranscript | 3714.js:240-241 |
| prose 门 | ≥3 词用户消息 | 3714.js:338 |
| 提取节流 | tengu_bramble_lintel，默认 1 | 3714.js:222 |
| 退出 drain | 60s | 3714.js:323 |
| 索引帽 | 200 行 / ~25KB（SPLICE_CAP） | 2265.js:23-24 |
| 索引行长 | ~150 字符（警示线 ~200） | 3717.js:54 |
| bulk inflate deadline | 1800000ms（30min） | 3653.js:1296 |
| 删除确认窗 | 30000ms + 2 次扫描 | 3653.js:1300 |
| 冲突 refetch | 3 次 / 300000ms 窗 | 3653.js:1304-1305 |
| 店抑制 | 3 次连续永久失败 → 停 300000ms | 3653.js:1312-1313 |
| 周期 resync | 60min（下限 1min） | 3653.js:1309-1310 |
| 文件上限 | 100KB / 并发写 6 | 3653.js:1293-1294 |

## 9. shadow 对照现状（2026-09-23 对当前 HEAD 核实；同日定夺后 B3-1/2/3/4/5 与 7 已立项清偿——触发形状对齐 CC Stop 真形 + prose 门、dream 回合末尝试臂（4h/2 会话/10min，默认开）、非交互提取默认关、子代理对齐只读 shell+rm、「Nothing to save」行、MemorySaved 横幅 + stale 提醒（tail 注入不破缓存）+ 门链 2C 探针；6 团队/组织层维持 v1 范围外。详见 specs/shadow-160/180 同日修订）

已对齐（09-02 对照文档 A–E 五方向全部清偿）：

- A 提取提示词：`crates/shadow-core/src/prompt/assets/memory-extract.md`（137 行）已含四类型四件套（description/when_to_save/how_to_use/body_structure/examples）、WHAT_NOT_TO_SAVE、explicit-save gate、两步写法、回合预算策略、「MUST only use content from the last ~N messages」。
- B 主代理记忆素养：`MEMORY_LITERACY_SECTION`（`crates/shadow-core/src/prompt/texts.rs:128`）随 `<memory>` 层注入（`crates/shadow-core/src/memory/mod.rs` `memory_layer_with_truncation`）。
- C dream=LLM 反思代理：合约 180，`run_dream`（mod.rs）完美 fork + 受限注册表 + `dream.md` 四阶段（含 reconcile 段与帽常量引用）+ 确定性 settle + RAII 锁。
- D 读时截断 WARNING：`truncate_index`/`warning()`（`crates/shadow-memory/src/lib.rs:428/455`）+ timeline 通报。
- E 死代码：`DreamPass`/`grep_recall`/`absolutize_dates` 已退役删除（防回潮测试钉死）。

残余差异（诚实清单，未做任何取舍决定）：

1. 触发形状：CC 在**每个用户请求完成**时触发提取（与是否用了工具无关，3731.js:157-163）；shadow 的 `is_quiet_turn`（`crates/shadow-core/src/memory/mod.rs:1833`）只让「零工具调用」的回合计入节奏——重度工具使用的会话中途永不触发，只有退出 drain。mod.rs:1830-1832 注释声称这是「the CC stop-hook trigger shape」，与 CC 实际形状不符。
2. prose 门：CC 有「≥3 词用户 prose since 上次提取」门（3714.js:57-75）；shadow 无对应物（以 direct-write 标记替代了 CC 的直写跳过，这一半是同构的）。
3. autoDream 触发臂：CC 为回合末尝试 + 时间/会话数门（24h/5 会话/10min 节流）；shadow 只有 Manual（`/dream`）与 Exit（`auto_dream_on_exit`，默认 false）两臂（`DreamTrigger`，mod.rs:407-423），无时间/会话数门参数。
4. 空手契约：CC 提取提示词有「nothing to save 输出仅一句」；shadow 版无此行。
5. 非交互面：CC 非交互需 `tengu_slate_thimble` 才开提取；shadow `run`/`rpc` 模式同样观察+提取（`auto_extract` 默认 true）。
6. 团队/组织整层（§7）与 moth_copse stores、daily logs（KAIROS）、memory-types skill：shadow 无对应物（v1 范围为个人记忆）。
7. 工具面取舍：CC 提取/dream 子代理允许只读 shell + rm 记忆目录 .md；shadow 子表完全无 bash（更严，2026-09-02 用户定夺，dream 提示词 Phase 2 相应改为 grep 工具）。
