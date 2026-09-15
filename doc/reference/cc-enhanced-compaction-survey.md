# CC 源码「增强压缩」机制取证

- 取证日期：2026-09-15；仓库：`/root/project/reference/claude-code`（git HEAD `7d1db24a`）
- 范围：`packages/agent/compaction/` 基线取证（阈值公式/PTL 重试/keep 策略/文件恢复/熔断/
  microcompact 三路/snip，见 `doc/reference/compaction-mechanisms-comparison.md`）**之外**
  的增强压缩机制族
- 每条断言均标注 `文件:行号`；引用前缀约定见第一节

## 一、取证基座与引用约定

同一仓库存在两层代码，引用时以路径前缀区分，二者忠实度不同：

| 前缀 | 树 | 对应版本 | 忠实度 |
| --- | --- | --- | --- |
| `packages/` | 语义化重建树（提交 `fdf67900`，2026-07-12） | CC 2.1.207 | 多数模块为完整实现；少数文件头部标注 `// Auto-generated stub`（见下） |
| `DO/` = `bun-demincer/work/claude-code-2.1.212/decoded-organized/` | demincer 解码树 | CC 2.1.212 | **原始码**；标识符经 AI 重命名 39,329 条（`bun-demincer/CLAUDE.md:200`），个别残留混淆名（如 `Tio`/`Or`/`uc`），字符串字面量与逻辑完整 |

`bun-demincer/CLAUDE.md:196-207` 记载：该树可重组出可运行二进制
`bun-demincer/extracted/claude-code-local`（139MB，`-p` 深启动验证通过），故其代码体
可作行为级证据。stub 判定规则：`packages/agent/compaction/reactiveCompact.ts:1` 与
`packages/agent/contextCollapse/index.ts:1` 头部为 `Auto-generated stub`——接口签名、
消费方接线、feature 旗标均为真，函数体为空；判定某机制是否存在必须下探 `DO/` 解码树，
不得只看重建树。

另：`bun-demincer/CLAUDE.md:183-194` 记载 tengu 本地开关机制——注入点
`resplit/2238.js` 函数 `S$c`（格式化名 `getFeatureValueWithSource`，位于
`DO/../decoded-organized/platform/2238.js`），经 `~/.claude.json` 的
`tenguLocalOverrides` 或环境变量 `CLAUDE_CODE_TENGU_OVERRIDES` 按特性强制开启，
默认全关；281 个 `tengu_*` 特性已分类（224 本地/44 云端/13 混合）。

## 二、机制总览

源码无 "enhanced" 字面命名；「增强压缩」= 一族机制，围绕 prompt-too-long（PTL）
形成分层恢复，自上而下：

```
会话健康期   autocompact 阈值（effective−13k）未到 → 后台按估算提前预计算压缩（§三）
PTL 到达     ① 有就绪预计算 → 瞬时换入（precomputed_compact_swap，§3.4-3.5）
             ② 无 → 响应式压缩整会话（reactive_compact_retry，§四）
             ③ context collapse 开启 → 先 drain 暂存塌缩再落 ②（§五）
             ④ 全部不可用 → blocking-limit 合成错误终止（§七）
用户主动     /compact（含 PTL 降级臂）；partial compact 定向压缩（§六）
```

| # | 机制 | 关键证据位置 | 实现形态 |
| --- | --- | --- | --- |
| 1 | 预计算压缩 | `DO/messages/3269.js`、`DO/messages/3267.js`、`DO/messages/3740.js` | 完整真码 |
| 2 | 响应式压缩 | `packages/agent/query.ts:1093-1149`；`DO/messages/3740.js:1843-1917` | 真码（重建树个别文件为 stub 接口） |
| 3 | 上下文塌缩 | `packages/agent/query.ts:391-409,1060-1090` | 接线真码；引擎本体两树均无字符串可定位 |
| 4 | 局部定向压缩 | `packages/agent/compaction/compact.ts:772-996` | 完整真码 |
| 5 | 三阈值警告 | `packages/agent/compaction/contextWindowManager.ts:8-124` | 完整真码 |
| 6 | 压缩后统一清理 | `packages/agent/compaction/postCompactCleanup.ts:31-77` | 完整真码 |

## 三、预计算压缩（precomputed compact）

机制：会话尚健康时按 token 估算**提前在后台预计算**压缩摘要；PTL/阈值到来时**瞬时
换入**，预计算锚点之后的新消息以 `messagesSince` 保留——压缩等待趋近于零。附带
跨 agent 借用、进程重启再水化、连败熔断三件辅助设施。

### 3.1 开关链

| 位置 | 内容 |
| --- | --- |
| `DO/messages/3269.js:31-36` | `isPrecompactEnabled()` = `isWarningLevel()` && `isRemoteCompactEnabled()` && GrowthBook `tengu_sepia_moth` && 设置项 `precomputeCompactionEnabled`（默认 true） |
| `DO/messages/3256.js:8-12` | `isWarningLevel()`：`DISABLE_COMPACT`、`DISABLE_AUTO_COMPACT` 环境变量或 `autoCompactEnabled=false` 则整体关闭 |
| `DO/messages/3256.js:13-21` | `isRemoteCompactEnabled()`：`CLAUDE_CODE_REMOTE` 环境下需 GrowthBook `tengu_reactive_compact_remote`（带缓存），否则关闭 |
| `DO/messages/3269.js:40-42` | `isSidecarSessionEnabled()` = `tengu_amber_packet` && 持久化未关 |
| `DO/messages/3269.js:28-30` | `etr(agentId)`：空值归一为 `"main"` |

### 3.2 武装（生产侧 `startPrecomputeCompact`）

`DO/messages/3269.js:156-326`：

- :151 守卫——响应式压缩已真实尝试过（`hasAttemptedReactiveCompact`）则不再武装；
  :166 连败计数 ≥ `kIu` 拒绝武装
- :168-169 取末条消息 uuid 为 `precomputedAtUuid`（换入有效性的边界锚）
- :171-186 SDK 单 prompt 门控：`userPromptCount<=1 && !historyRewritten` 时以
  `sdk_single_prompt_gate` 拒绝，发一次性遥测 `tengu_precomputed_compact_arm_gated`
- :187 每次武装独立 `AbortController`；:193 `computeBufferFraction(model,
  autoCompactWindow, querySource)` 计算武装比例（遥测携带 `armFractionSource` 与
  `matchedWindowKey`——按窗口分档调参）
- :195-210 遥测 `tengu_precomputed_compact_started`：armTrigger（默认 `"estimate"`）、
  `estimateGapTokens`、`preCompactTokens`（`totalTokensWithAnchor`）、messageCount、
  `precomputeAttemptNumber`、windowSource
- 武装体（异步 IIFE）：先 `preCompactHook({trigger:"auto"})`，hook 拒绝（blockedBy）
  则武装中止；随后调 `compactGroups(messages, params, {customInstructions})`
  （定义见 3.3）
- 失败臂 `DO/messages/3269.js:250-285`：遥测 `tengu_precomputed_compact_failed`
  （reason/cause/status/durationMs/attemptNumber/clearReason）；aborted 记
  `compact_precomputed_aborted`，其余记 `compact_precomputed_<reason>`；连败 +1，
  达 `kIu` 发 `tengu_precomputed_compact_rearm_capped`；entry 置 `failed`
- 就绪臂 `DO/messages/3269.js:286-295`：遥测 `tengu_precomputed_compact_ready`
  （durationMs/attempts/groupsPreserved/totalGroups）；成功清零连败计数
- sidecar 落盘 `DO/messages/3269.js:296-305`：`agentId==="main"` 且 sidecar 开启时，
  经 `scheduleSidecarCleanup` promise 链（:43-48）调 `persistPrecompact`（:107-140）
  写 `getPrecompactPath(sessionId)`
- entry 形态 `DO/messages/3269.js:311-320`：`{status:"pending", precomputedAtUuid,
  preCompactTokens, startedAt, abortController, preCompactHookDisplay, settled}`；
  :326 写入 `precompactEntries_3269` 表；:328 起 `setPrecompactState` 仅允许
  `pending` 且同一 `AbortController` 的 entry 转移（防陈旧写入）

### 3.3 分组压缩引擎 `compactGroups`

`DO/messages/3267.js:118` 起，预计算与响应式共用的后台压缩执行器：

- :124 组数过少直接失败 `{reason:"too_few_groups", attempts:0}`
- :142 aborted 臂
- :161 逐 attempt 遥测 `tengu_reactive_compact_attempt`
- :153/:173 `tengu_compact_credits_clamp_rescue`——credits 钳制救援臂
- :183 成功结果含 `groupsPreserved`（保留组数）

### 3.4 消费与换入 `usePrecompact`

`DO/messages/3269.js:401-457`：

- 触发门 :414：`trigger === "threshold"`（主动阈值触发）**或**
  `isWithheld413 === true && !hasAttemptedReactiveCompact`（响应式触发）
- :415 命中触发门时先 `rehydratePrecompact`（见 3.7）；:416-421 未命中或 threshold
  场景无 entry → `{kind:"none"}`
- entry 尚 `pending` → 先发 `compact_progress/compact_start` 与
  `sdk_status:"compacting"`（UX 先行反馈）
- **跨 agent 借用**：`borrowFrom` 非空则 `borrowPrecompact(borrowFrom, signal)` 优先
  于本地取回 `getPrecomputedData(agentId)`（:365-399：取 entry→删表→
  `clearSidecarSession`；ready/failed/pending 三分支；turn 中止时**保留 entry** 不消费）
- 边界校验 :434 附近：`getBoundaryMessages(messages, ready.precomputedAtUuid)` 返回
  null（锚点失配）→ 丢弃；借用场景发 `tengu_precompute_borrow_boundary_miss`，
  本地场景 `logPrecompactDiscarded(…, "boundary_uuid_missing")`
- 成功 :441 起：`{kind:"applied", swap:{compactResult, preCompactHookDisplay,
  messagesSince, statusAtPTL: pending?"pending":"ready", leadMs, totalMs, borrowed,
  rehydrated}}`——`leadMs = detectedAt − startedAt`（PTL 到来距武装完成的提前量）
- :459 起 `tengu_precomputed_compact_consumed`：kind/waitedMs/borrowed/rehydrated/
  precomputeTotalMs（或失败臂 failureReason）

### 3.5 主循环换入臂

`DO/messages/3740.js`（查询状态机，2488 行）PTL withheld 臂：

- :334 借用资格：`Ce = toolUseContext.precomputeSourceKey !== undefined &&
  未发生过压缩 && 非 compact 模式`
- :1841-1842 紧邻调用前取精确缺口：`Zi = Or && xr ? getExcessTokens(xr) : void 0`
  （`Or` = isWithheld413）
- :1843-1852 `usePrecompact({trigger:"ptl", isWithheld413:Or(:1847),
  hasAttemptedReactiveCompact, borrowFrom: Ce ? precomputeSourceKey : undefined(:1849),
  detectedAt, querySource})`
- :1857 起 `Tio(…)`（响应式压缩执行器，混淆名）：接收 `precomputed:uc`、
  `precomputeOutcome:Os`、`userWaitStartedAt`、`initialTokenGap:Zi`
- 换入成功：:1878-1881 task_budget 结转 `remaining = max(0, previous −
  lastTotalTokensWithIterations(换入前消息))`；:1883-1885 padded-countdown 模式同步
  倒计时；:1884 `buildCompactResultWithoutKept(od)` 逐条 yield 进度事件后
  `buildCompactResult(od)` 为新消息集；:1892 **`hasAttemptedReactiveCompact:
  uc === void 0`——换入不计为已尝试响应式压缩**（保留后续再压资格）；:1900 状态
  转移 `reason: uc ? "precomputed_compact_swap" : "reactive_compact_retry"`
  后 `continue` 重试请求
- :1907-1910 若消费时 entry 尚 pending（early compact start 已发出），补发
  `compact_end` 与 `sdk_status:null`
- 换入与响应式均失败：:1907-1917 `reason = "image_error" | "prompt_too_long"`，非
  compact 来源且未中止则发 `tengu_ptl_surfaced_to_user`（含 precomputedKind/
  precomputedFailureCause/`reactiveUnsupported: !isRemoteCompactEnabled()`），随后
  直接返回——**不执行 stop hooks**（防「错误→hook 注入更多 token→再错」死亡螺旋；
  重建树同语义注释见 `packages/agent/query.ts:1143-1147`）
- 主动路径同形：task_budget 结转与进度事件在 `DO/messages/3740.js:414-422`；该路径
  PTL 上抛遥测在 :678；SDK 请求携带 task_budget `{total, remaining}` 在 :895-896

### 3.6 借用语义

- 借用方向：子 agent/旁路（持有 `precomputeSourceKey`）可复用主 agent 的预计算结果，
  免自身重复压缩
- 校验三重：借用来源 entry 存在且 `status==="pending"` 时即提前发压缩 UX 反馈；
  换入前经 `getBoundaryMessages` 锚点校验（锚不符即弃，见 3.4）；`borrowed` 与
  `rehydrated` 两个布尔全程随遥测流转

### 3.7 再水化与 sidecar 会话

- `DO/messages/3269.js:49-97` `rehydratePrecompact`：仅 `agentId==="main"`、
  sidecar 开启、本会话未处理过（`processedSidecarSessions` 去重）、表中无 entry 时，
  `readPrecompact(sessionId)` 读回持久化结果并置 `pending`；失败走 :99-106
  `handleRehydrationRejected`——**进程重启后已完成或进行中的预计算仍可用**
- sidecar 清理链：`DO/messages/3269.js:43-48`（串行 promise 链）、:141-144
  `clearSidecarSession`（消费时清理）

### 3.8 精确缺口来源

- `DO/model/2872.js:120-128` `getExcessTokens`：从 413 响应 `errorDetails` 解析
  `actualTokens/limitTokens`，差值为正才返回——即换入臂的 `initialTokenGap`
- `DO/model/2872.js:131-147` `getPromptTooLongMessage`：单交换会话不可压缩的三种
  用户文案（system prompt/工具定义/附件主导的判别）

## 四、响应式压缩（reactive compact）

真实 413（withheld prompt-too-long）或媒体尺寸错误到达时的整会话压缩重试。

- 主循环臂：`packages/agent/query.ts:1093-1149`——`tryReactiveCompact({hasAttempted,
  querySource, aborted, messages, cacheSafeParams})`，一次性旗标
  `hasAttemptedReactiveCompact` 防循环；成功则 `buildPostCompactMessages` → 转移
  `reactive_compact_retry` 重试；失败臂 :1143-1149 上抛 withheld 错误并**故意跳过
  stop hooks**（注释原文：错误→hook 阻塞→重试→错误，hook 每轮注入更多 token）
- `/compact` 命令降级臂：`packages/command-runtime/src/commands/compact/compact.ts:175`
  ——手动压缩遇到 PTL 时调 `reactiveCompactOnPromptTooLong`；:197-206 注释说明其跑
  PostCompact hooks 不跑 PreCompact（两个调用方都在外层跑 PreCompact）
- pre-empt 抑制：`packages/agent/query.ts:585-625`——RC 与 autoCompact 同开时**不做**
  blocking-limit 合成错误 pre-empt（合成错误先于 API 调用返回，RC 将永远看不到真实
  PTL，"RC can act as fallback when proactive fails"）；:597-600 `collapseOwnsIt`
  同理让位 context collapse；:601-611 `mediaRecoveryEnabled` 每回合提升一次——
  withhold（流内）与 recover（流后）必须一致，`CACHED_MAY_BE_STALE` 会在 5-30 秒
  流式期间翻转，"withhold-without-recover would eat the message"
- 构建期旗标：`feature('REACTIVE_COMPACT')`（command-runtime compact.ts:47）
- 重建树 stub 接口（六函数，函数体空）：`packages/agent/compaction/reactiveCompact.ts:7-22`
  `isReactiveOnlyMode`/`isReactiveCompactEnabled`/`reactiveCompactOnPromptTooLong`/
  `isWithheldPromptTooLong`/`isWithheldMediaSizeError`/`tryReactiveCompact`；接线层
  `packages/agent/internal/queryRuntime.ts:404-420`、`packages/agent/agentHostBindings.ts:530-560`
- 2.1.212 真码主干即 §3.4-3.5（`usePrecompact` + `Tio`）与 `DO/messages/3267.js:118`
  分组压缩引擎

## 五、上下文塌缩（context collapse）

- 构建期旗标：`feature('CONTEXT_COLLAPSE')`——`packages/agent/query.ts:598`、
  `packages/agent/compaction/postCompactCleanup.ts:42`
- 每回合投影（`packages/agent/query.ts:391-409`，真码）：在 autocompact **之前**应用
  折叠并按需提交更多——"the collapsed view is a read-time projection over the REPL's
  full history. Summary messages live in the collapse store, not the REPL array"——
  塌缩是读取时投影，原始历史保留在 REPL 数组
- 溢出恢复（`packages/agent/query.ts:1060-1090`，真码）：真实 413 先 drain 全部暂存
  塌缩，状态转移 `collapse_drain_retry`，且以上一转移 ≠ `collapse_drain_retry` 门控
  防二次 drain；:591-596 注释明确层级——collapse drain 之后 falls through 到
  reactive compact，`isAutoCompactEnabled` 合取项保留用户显式
  `DISABLE_AUTO_COMPACT` 语义
- 接口面（重建树 stub，`packages/agent/contextCollapse/index.ts:6-66`）：
  `ContextCollapseStats{collapsedSpans, collapsedMessages, stagedSpans, health{...}}`、
  `applyCollapsesIfNeeded`、`recoverFromOverflow → DrainResult{committed, messages}`、
  `isWithheldPromptTooLong`、`resetContextCollapse`、`initContextCollapse`
- 2.1.212 现状：env schema 有键——`DO/provider/0440.js:233-234`
  `CLAUDE_CONTEXT_COLLAPSE` 与 `CLAUDE_CONTEXT_COLLAPSE_MODEL`（**塌缩使用独立模型
  配置**）；观测持久化侧确凿——`DO/ui-shell/4511.js:57-59` 导出
  `recordContextCollapseCommit/Snapshot/Reset`，:1477-1489 实现，:2237-2259
  `contextCollapseCommits/contextCollapseSnapshot` 按 sessionId 过滤（会话作用域）。
  引擎本体在两棵树中均无字符串可定位（标识符改名或远端门控），如实存疑
- **辨析**：`DO/team/3635.js:366-390` `createCollapsedSummary`（type
  `collapsed_read_search`）与 `DO/messages/5243.js:409`、`DO/messages/5465.js:202`
  是 transcript UI 折叠 read/search 工具组的另一特性，与 CONTEXT_COLLAPSE 无关，
  不可混引

## 六、局部定向压缩（partial compact）

围绕选定消息索引的定向压缩，`packages/agent/compaction/compact.ts:772-996`
`partialCompactConversation(allMessages, pivotIndex, context, cacheSafeParams,
userFeedback?, direction='from')`：

- 双方向语义（:772-776 注释）：`'from'` 压缩枢轴**之后**、保留之前——前缀缓存保留；
  `'up_to'` 压缩枢轴**之前**、保留之后——缓存必然失效。类型别名
  `packages/agent/messageShapes.ts:81`
- 陈旧边界陷阱（:791-806）：`'up_to'` 必须从保留段剥除旧 compact boundary/summary
  ——`summary_B` 位于保留段之前时，`boundary_A` 会在
  `findLastCompactBoundaryIndex` 反向扫描中获胜并丢掉 `summary_B`；`'from'` 则保留
  （摘要位于保留段之后，反向扫描不受影响，且删除旧摘要会丢失其覆盖的历史）
- 请求省 token（:858-864）：`'up_to'` 只发送待摘要段（前缀直命中缓存）；`'from'`
  发全量（尾段不具缓存性）；PTL 重试断缓存前缀但救用户（CC-1180）——复用
  `truncateHeadForPTLRetry` + `MAX_PTL_RETRIES`（:866-884）
- 每方向专属 prompt：`packages/agent/compaction/prompt.ts:273-287`
  `getPartialCompactPrompt`——`PARTIAL_COMPACT_UP_TO_PROMPT` / `PARTIAL_COMPACT_PROMPT`
  二选一，沿用 NO_TOOLS_PREAMBLE + `Additional Instructions:` + NO_TOOLS_TRAILER 结构
- 钩子与反馈合并（:832-840）：PreCompact hooks 结果与用户反馈拼为 `User context: …`
- 空侧防护（:808-814）：方向侧无消息可摘要时按方向给出明确错误
- 遥测：`tengu_partial_compact_failed`（reason=prompt_too_long、direction、
  messagesSummarized，:886/:907/:916）与 `tengu_partial_compact`（:996）；callSite
  `compact_partial`（:967）
- 重建树内无调用点：消息级 UI 入口未随 `packages/` 树重建，机制本体完整

## 七、三阈值警告体系

`packages/agent/compaction/contextWindowManager.ts`（132 行，完整实现）：

- 常数（:8-14）：`MAX_OUTPUT_TOKENS_FOR_SUMMARY=20_000`、`AUTOCOMPACT_BUFFER_TOKENS=
  13_000`、`WARNING_THRESHOLD_BUFFER_TOKENS=20_000`、`ERROR_THRESHOLD_BUFFER_TOKENS=
  20_000`、`MANUAL_COMPACT_BUFFER_TOKENS=3_000`、`MAX_CONSECUTIVE_AUTOCOMPACT_FAILURES=3`
- `getEffectiveContextWindowSize`（:27-46）= 窗口 − min(模型 maxOutput, 20k)；env
  `CLAUDE_CODE_AUTO_COMPACT_WINDOW` 可压低窗口
- `getAutoCompactThreshold`（:50-72）= effective − 13k；env
  `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` 百分比覆盖（取 min 防放大）
- `calculateTokenWarningState`（:76-124）五态：`percentLeft`、
  `isAboveWarningThreshold`、`isAboveErrorThreshold`、`isAboveAutoCompactThreshold`、
  `isAtBlockingLimit`（= effective − 3k 手动余量；env
  `CLAUDE_CODE_BLOCKING_LIMIT_OVERRIDE` 供测试）
- 消费臂：`packages/agent/query.ts:614-624`——所有恢复路径不可用且无 RC/collapse
  接管时，达 blocking limit 即合成 prompt-too-long 错误返回 `{reason:'blocking_limit'}`
- `isMainThreadSource`（:128-132）：querySource 为空或 `repl_main_thread` 前缀
- 警告抑制 store：`packages/agent/compaction/compactWarningState.ts:37-45`
  `compactWarningStore` + `suppressCompactWarning`/`clearCompactWarningSuppression`；
  React hook 单独放 `compactWarningHook.ts:1-16`——注释：把 React 拖进该模块图会连带
  进入 print-mode 启动路径（microCompact 只引纯 state 函数）

## 八、压缩后统一清理

`packages/agent/compaction/postCompactCleanup.ts:31-77` `runPostCompactCleanup(querySource?)`
——auto/manual/reactive 三路收敛同一清理：

- 主线程门控（:36-39）：`querySource===undefined || startsWith('repl_main_thread') ||
  ==='sdk'`；:12-39 注释：subagent 同进程共享模块级状态（context-collapse store、
  getMemoryFiles 一次性 hook 旗标、getUserContext 缓存），subagent 压缩时重置会腐蚀
  主线程
- `resetMicrocompactState()`（:41）；CONTEXT_COLLAPSE 开启且主线程才
  `resetContextCollapse()`（:42-50）
- 双层缓存陷阱（:51-61 注释）：`getUserContext` 是包裹 `getClaudeMds→getMemoryFiles`
  的外层 memo——只清内层则下一回合命中外层、已武装的 InstructionsLoaded hook 永不
  触发，故两层同清
- **skill_listing 不重注入**（:65-69 注释）："re-injecting the full skill_listing
  (~4K tokens) post-compact is pure cache_creation"；:17-20 注释：已调 skill 内容
  刻意不清——须跨多次压缩存活供下次 compact attachments
- 其余：`clearSystemPromptSections`（:62）、`clearClassifierApprovals`（:63）、
  `clearSpeculativeChecks`（:64）、`clearBetaTracingState`（:70）、
  `COMMIT_ATTRIBUTION` 下 sweepFileContentCache（:71-75）、`clearSessionMessagesCache`（:76）

## 九、周边事实与未定谳项

- `/compact` 命令组装（`packages/command-runtime/src/commands/compact/compact.ts:50`
  起）：先 `getMessagesAfterCompactBoundary` 投影（REPL 为回滚保留的 snipped 消息
  不进压缩模型）；无自定义指令时先试 session-memory 压缩，再落
  `compactConversation`；全程 `suppressCompactWarning`、`microcompactMessages`、
  `runPostCompactCleanup`、`notifyCompaction`（缓存断裂探测）、`getUpgradeMessage`
- task_budget 跨压缩结转在换入臂与主动臂同形（`DO/messages/3740.js:1878-1881`、
  :414-422）；SDK 请求携带 `{total, remaining}`（:895-896）
- 压缩族 tengu 事件清单（遥测面）：`tengu_compact(_failed/_ptl_retry/_cache_prefix)`、
  `tengu_auto_compact_succeeded`、`tengu_partial_compact(_failed)`、
  `tengu_sm_compact_*`（6 种）、`tengu_cached_microcompact`、
  `tengu_time_based_microcompact`、`tengu_precomputed_compact_started/consumed/
  failed/ready/rearm_capped/arm_gated`、`tengu_precompute_borrow_boundary_miss`、
  `tengu_reactive_compact_attempt`、`tengu_compact_credits_clamp_rescue`、
  `tengu_ptl_surfaced_to_user`
- 未定谳：客户端对 Anthropic API 服务端压缩（beta `compact-2026-01-12`）与上下文
  编辑（`clear_tool_uses`）的接线——仓库 grep 命中 contextManagement 系文件
  （`packages/provider/src/claudeLegacyRuntime.ts`、`packages/agent/messages.ts`、
  `staticPromptSections.ts`、`apiMicrocompact.ts`、`types/compaction.ts`、
  `prompts.ts`），两种模式各自落点未分辨，客户端是否真接服务端压缩未验证

## 十、Provider 依赖评估（OpenAI 兼容端点可移植性）

结论先行：增强压缩的**主干**——预计算/响应式/主动摘要压缩、partial compact、三阈值
警告、统一清理——**不依赖 Anthropic 专有 API 能力**，只需要两个前提：普通 chat
completion 请求（摘要请求即全量 messages + system + 尾部 user 摘要消息，唯一透传参数
是 `thinkingConfig`，`packages/agent/compaction/compact.ts:1309`），以及溢出时返回
**可识别、带 token 数的 400 错误**。真正绑定 Anthropic 的只有两处，且 CC 源码自身
把这两处声明为可降级增强项：

> `packages/agent/compaction/microCompact.ts:287-293`："For contexts where cached
> microcompact is not available (**external builds, non-ant users, unsupported
> models**, sub-agents), no compaction happens here; **autocompact handles context
> pressure instead**."

| 机制 | 对 API 的真实依赖 | OpenAI 端点判定 |
| --- | --- | --- |
| 预计算/响应式/主动摘要压缩（主干） | 普通 messages+system 请求（NO_TOOLS 约束），无专有 wire 字段 | 可用（去 thinking 透传即可） |
| PTL 检测（触发前提） | Anthropic 400 带 `errorDetails`（`DO/model/2872.js:120-128` actualTokens/limitTokens）；OpenAI 400 `context_length_exceeded` 消息文本含数字 | 可用（换解析锚——shadow `crates/shadow-provider/src/reduce.rs` 已实现三家 400 文案归一，等价已验证） |
| 三阈值警告 / blocking-limit | 纯本地算术（窗口表 + 估算器，contextWindowManager.ts） | 可用，零适配 |
| postCompactCleanup | 纯客户端状态清理 | 可用，零适配 |
| partial compact（from/up_to） | 请求组织方式，无专有参数；缓存论证基于前缀匹配 | 可用——OpenAI/DeepSeek 自动前缀缓存同为前缀匹配，方向结论同构；无显式断点仅影响成本核算，不影响正确性 |
| task_budget 结转 | 结转算法为本地减法；「服务端倒计时注入」为 Anthropic beta | 可用（降级为纯本地记账） |
| cached microcompact | `cache_edits` 块（`packages/agent/compaction/cachedMicrocompact.ts:17,118`；`microCompact.ts:301` 注释 "cache_reference and cache_edits are added at API layer"）——**Anthropic 缓存编辑专有能力** | **不可用** → 降级本地替换路径（CC 自带 time-based 本地路径即等价物） |
| API 侧 context management | `ContextManagementConfig`（`packages/agent/compaction/apiMicrocompact.ts:22-24`，180k 触发清到 40k）= Anthropic context-management beta 参数 | **不可用** → 纯客户端 micro_compact 替代 |

适配要点（面向 OpenAI 兼容端点移植）：

1. PTL 解析锚替换：`errorDetails` 结构化字段 → 错误消息文本数字解析
2. `thinkingConfig` 透传去除（OpenAI 端无该参数；思考块回放问题随之消失）
3. 显式 `cache_control` 的精细操作（skipCacheWrite 防污染、断点放置）在自动缓存
   端点不可表达——但压缩**正确性**不依赖它们，CC 在不可用场景的降级声明
   （microCompact.ts:287-293）即设计者自己的回答
4. 模型上下文窗口表本地维护（CC 侧本就是本地元数据，无 API 依赖）

限定说明：CC 二进制本身只对接 Anthropic API 家族（`packages/agent/compaction/compact.ts:10`
`import { APIUserAbortError } from '@anthropic-ai/sdk'`，覆盖 1P/Bedrock/Vertex）——
「provider 无关」指机制所需的最小 API 面，并非该二进制已支持 OpenAI。服务端压缩
（beta `compact-2026-01-12`）在客户端的接线状态仍未定谳，见第九节。

## 十一、Shadow 对照差距

shadow 现状 = `crates/shadow-core/src/compaction/{mod,llm,restore}.rs`
（027 双帽主动压缩/熔断×3、173 session-memory 优先、179 压缩后文件恢复、
micro_compact `mod.rs:363`、类型化 PTL 精确丢头——但 PTL 仅在摘要生成器
`llm.rs:172` 消费）：

| 增强面 | CC 证据（见上文节号） | shadow |
| --- | --- | --- |
| 预计算压缩（提前武装+瞬时换入+借用+sidecar 再水化） | §三 | **无（最大缺口）** |
| 主循环响应式压缩（真实 413 整会话重试+死亡螺旋防护+pre-empt 抑制） | §四 | **无**（主循环无 PTL 恢复臂） |
| 局部定向压缩（from/up_to 双向+每向 prompt+陈旧边界清理） | §六 | **无** |
| 三阈值警告态（warning/error/blocking+UI 抑制） | §七 | **无**（仅 auto 阈值单态） |
| 上下文塌缩（暂存塌缩+drain+读取时投影） | §五 | **无** |
| 压缩后统一清理的主/子 agent 门控语义 | §八 | 部分（`clear_session`/`reset_session_counters` 分治，无门控） |

## 十二、file:line 总索引

```
[DO/ = bun-demincer/work/claude-code-2.1.212/decoded-organized/]
DO/messages/3269.js:31-36       isPrecompactEnabled 开关链（tengu_sepia_moth / precomputeCompactionEnabled）
DO/messages/3256.js:8-21        isWarningLevel / isRemoteCompactEnabled（tengu_reactive_compact_remote）
DO/messages/3269.js:40-42       isSidecarSessionEnabled（tengu_amber_packet）
DO/messages/3269.js:43-48       scheduleSidecarCleanup 串行链
DO/messages/3269.js:49-106      rehydratePrecompact 再水化 + 拒绝处理
DO/messages/3269.js:107-144     persistPrecompact / clearSidecarSession
DO/messages/3269.js:151         hasAttemptedReactiveCompact 武装守卫
DO/messages/3269.js:156-326     startPrecomputeCompact 全流程（SDK 门:171-186、
                                computeBufferFraction:193、started 遥测:195-210、
                                失败臂:250-285、就绪臂:286-295、entry:311-320）
DO/messages/3269.js:328-336     setPrecompactState 同 AbortController 门
DO/messages/3269.js:365-399     getPrecomputedData 消费
DO/messages/3269.js:401-457     usePrecompact（触发门:414、借用优先、
                                边界失配遥测:434、swap 构造:441 起、consumed 遥测:459 起）
DO/messages/3267.js:118-183     compactGroups 分组压缩引擎（too_few_groups:124、
                                credits 钳制救援:153/173、attempt 遥测:161、groupsPreserved:183）
DO/messages/3740.js:334         precomputeSourceKey 借用资格
DO/messages/3740.js:414-422,678 主动臂 task_budget 结转与 PTL 上抛
DO/messages/3740.js:895-896     SDK 请求 task_budget {total, remaining}
DO/messages/3740.js:1843-1917   PTL withheld 臂（usePrecompact:1843、isWithheld413:1847、
                                borrowFrom:1849、Tio:1857、结转:1878-1881、换入不计已试:1892、
                                转移:1900、失败上抛:1907-1917）
DO/model/2872.js:120-147        getExcessTokens / 单交换不可压缩文案
DO/provider/0440.js:233-234     CLAUDE_CONTEXT_COLLAPSE(_MODEL) env schema
DO/ui-shell/4511.js:57-59,1477-1489,2237-2259  collapse 提交/快照观测持久化
DO/team/3635.js:366-390         collapsed_read_search（另一 UI 特性，勿混引）
bun-demincer/CLAUDE.md:183-194  tenguLocalOverrides 本地开关机制（注入点 resplit/2238.js S$c）
bun-demincer/CLAUDE.md:196-207  解码树/可运行二进制/281 特性分类记载

[packages/ = CC 2.1.207 重建树]
packages/agent/query.ts:391-409    折叠投影（autocompact 前，read-time projection）
packages/agent/query.ts:585-625    pre-empt 抑制（collapseOwnsIt/RC 门控）+ blocking-limit 臂:614-624
packages/agent/query.ts:601-611    mediaRecoveryEnabled hoist
packages/agent/query.ts:1060-1090  collapse drain 臂（collapse_drain_retry）
packages/agent/query.ts:1093-1149  reactive compact 臂 + 失败臂死亡螺旋注释:1143-1147
packages/agent/compaction/compact.ts:772-996   partialCompactConversation
packages/agent/compaction/prompt.ts:273-287    getPartialCompactPrompt 双模板
packages/agent/compaction/contextWindowManager.ts:8-124  常数/阈值公式/五态
packages/agent/compaction/compactWarningState.ts:37-45   抑制 store
packages/agent/compaction/compactWarningHook.ts:1-16     React hook 分文件理由
packages/agent/compaction/postCompactCleanup.ts:31-77    统一清理
packages/agent/compaction/reactiveCompact.ts:1-22        stub（仅此树）
packages/agent/contextCollapse/index.ts:1-67             stub 接口（仅此树）
packages/agent/messageShapes.ts:81                       PartialCompactDirection
packages/agent/internal/queryRuntime.ts:404-420          RC 绑定封装
packages/agent/agentHostBindings.ts:530-560              RC 惰性 require 接线
packages/command-runtime/src/commands/compact/compact.ts:47,175,197-206  /compact RC 降级
packages/agent/compaction/cachedMicrocompact.ts:17,118   cache_edits 块构造（Anthropic 专有）
packages/agent/compaction/microCompact.ts:287-293,301    不可用降级声明 / cache_edits API 层注入注释
packages/agent/compaction/apiMicrocompact.ts:22-24       ContextManagementConfig（Anthropic beta）
packages/agent/compaction/compact.ts:10,1309             @anthropic-ai/sdk 依赖 / thinkingConfig 透传
```
