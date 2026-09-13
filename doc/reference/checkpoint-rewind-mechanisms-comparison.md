# checkpoint/rewind 机制调研：shadow 现状审计 + 四家参考实现 + 最优落地方案

日期：2026-09-13。性质：调研与设计建议，未改任何产品代码。
结论一句话：**shadow 目前没有任何 checkpoint/rewind 机制**（resume/fork 不是 rewind）；业界四家范式对比后，
推荐「CC 式触发骨架 + 内容寻址存储 + codex 事故教训安全规则 + 复用 shadow 自有 fork 做对话回退」的组合方案。

---

## 1. shadow 现状审计（2026-09-13，HEAD 7020955）

### 1.1 结论：三层全缺

| 层 | 现状 | 证据 |
|----|------|------|
| 数据层 | `shadow-rollout` 严格 append-only，无任何 truncate/delete/rewrite API；但 `SessionStore::fork(parent_id, model, fork_at)` 的 `fork_at` 参数本就支持任意 seq | crates/shadow-rollout/src/store.rs:267-288（fork）、store.rs:45（fork_at 必填）、store.rs:1219-1221（append-only 写入） |
| 工具层 | edit / write / apply_patch 写入前零备份；ssh write_file、Lua write_file 同样直写。会话 JSONL 只记工具参数，edit 的 old_string 理论可逆，write/apply_patch 只有新内容，**不可逆** | crates/shadow-core/src/tooling/mod.rs:1217（EditTool）、:1309（WriteTool）、:1364（ApplyPatchTool）、crates/shadow-ssh/src/lib.rs:491、crates/shadow-lua/stdlib/fs.rs:24 |
| 交互层 | 斜杠命令为穷举枚举，无 /undo /rewind /revert /checkpoint；按键面无任何回退入口 | crates/shadow-commands/src/commands.rs:65-126；crates/shadow-tui/src/render/mod.rs:1311-1320 |

注：全库检索命中的 snapshot/restore/undo 皆为同名异物——`CtxSnapshot`（token 用量原子对，
shadow-core/src/agent/mod.rs:94）、compaction 的 `restore_messages`（压缩后把近期文件重读进上下文，
只读不写，shadow-core/src/compaction/restore.rs）、TUI 终端模式 restore（shadow-tui/src/env/lifecycle.rs:172）、
hooks 的 `Rewakes`（后台钩子唤醒记录）。

### 1.2 两点对设计有决定意义的既有事实

1. **spec 192 已显式排除**：「排除范围：`--rewind-files` 类文件状态回卷」
   （specs/shadow-192-tui-resume.spec.md:79）。即文件回卷被有意划出 v1——本次调研是为正式立项补决策依据。
2. **对话回退的地基已存在但无人调用**：`fork_at` 支持任意事件序号，现有调用方只有
   `fork_at=0`（/clear、/compact 续接，shadow-cli/src/interactive.rs:1021、run.rs:9749）与
   `fork_at=last_seq`（resume picker Ctrl-F，interactive.rs:2470-2493）。「回退到历史某点再续聊」
   在数据层只是缺一个交互入口，不是缺存储机制。

### 1.3 一个 shadow 独有的结构优势

全部工具执行（主循环与 188 并行扇出 subagent）都经过同一个 `ToolOrchestrator` + `ToolRegistry`
（crates/shadow-core/src/tools/orchestrator.rs:51-59）。写前备份挂进 tooling 层一处，
**主循环与子代理的文件编辑天然全覆盖**。Claude Code 明确不恢复 subagent 编辑（官方文档 Limitations），
shadow 若做，覆盖面起点就比 CC 高。

---

## 2. 四家参考实现（2026-09-13 取证）

### 2.1 Claude Code——文件级拷贝备份（唯一原生完整实现）

来源：官方文档 code.claude.com/docs/en/checkpointing 与 /docs/en/agent-sdk/file-checkpointing；
泄漏源码 packages/agent/internal/fileHistoryCore.ts（1110 行）逐行取证。

机制：
- **两个触发点**：每次用户提交 prompt 前对全部已跟踪文件做快照（`fileHistoryMakeSnapshot`，
  handlePromptSubmit.tsx:534）；每个文件编辑工具执行前对单个文件补 v1 备份（`fileHistoryTrackEdit`，
  FileWriteTool.ts:259 / FileEditTool / NotebookEditTool.ts:312，await 在真正写入前）。
- **存储**：`~/.claude/file-history/{sessionId}/{sha256(路径)前16hex}@v{版本}`，`copyFile` 拷贝 + chmod 保权限；
  每个文件 v1 基线永久保留（回退到未跟踪时期的依据）。
- **快照元数据随会话 JSONL 持久化**（`recordFileHistorySnapshot`，sessionStorage.ts:1185），
  resume 恢复会话后 rewind 依然可用；换 session id resume 时把旧备份硬链迁移到新会话目录（失败降级拷贝）。
- **checkpoint 句柄 = user message 的 UUID**；rewind 菜单逐条列出历史 prompt。
- **rewind 语义**：删除「该时点不存在」的文件（备份记录 null 即缺席标记）；把修改过的文件拷回该时点内容；
  只动有差异的（stat 的 mode/size/mtime 指纹比较 + 内容兜底）。
- **保留策略**：每会话最近 100 个快照；retention sweep 约 30 天清理（cleanupPeriodDays 可调）。
- **菜单六选**：回代码+对话 / 只回对话 / 只回代码 / 从此压缩 / 压缩到此处 / 取消；入口 `/rewind`（别名 `/checkpoint`）
  或空输入双击 Esc。

官方明示的局限：bash 改动不跟踪；subagent 编辑不恢复（前台 fork skill 例外）；外部改动不跟踪；
symlink/hardlink 跳过并提示 skipped N files（v2.1.216 之前会沿 symlink 写入，属安全缺陷后修复）；
只回文件内容不动目录增删；会话级绑定；官方定位「非版本控制替代品」。

### 2.2 Qwen Code / OpenCode——影子 git 仓库

来源：qwenlm.github.io/qwen-code-docs checkpointing 页；codex-rewind 设计文对 OpenCode 的引述。

机制：文件修改工具获批准执行前，向用户主目录下的影子仓（`~/.qwen/history/<project_hash>`）整体 commit；
对话历史与待执行工具调用存项目临时目录 JSON。`/restore` 三合一：回滚全部文件 + 恢复对话 + 重新提出当时的工具调用。
默认禁用。

代价：大仓慢、占盘（OpenCode 官方文档自认「large repositories or projects with many submodules can incur
slow indexing and significant disk use」）；强依赖 git（多平台红线：不能假设用户装有 git）。

独有点：恢复时重新提出当时的工具调用（可再跑/可改/可忽略），CC 与 codex 系都没有。

### 2.3 codex 官方——两次失败尝试（最有价值的反面教材）

来源：openai/codex 仓库 issue/discussion #8214、#9203、#11626、#28241、#29388、PR #8424；
本地克隆取证 codex-rs/tui/src/app_backtrack.rs（现役 backtrack 纯对话层：双 Esc 选历史 prompt →
fork 出 source-preserving 分支重开编辑，不碰文件系统）。

- 尝试一（GhostCommit，已撤）：把 dangling commit 写进**用户自己的仓库**、恢复路径碰用户的 index
  → 用户 index 被破坏造成数据损失（#8214），两天后撤回（PR #8424）。为避开用户 index 而放弃 git stat 缓存
  → 每次快照全树重哈希，慢到需要 240 秒看门狗；部分快照无法支撑「不在快照=可删除」的推断，删除安全性不可证明。
- 尝试二（Desktop，在产）：全树 checkpoint 以 git 对象写进 `refs/codex/turn-diffs/`（仍在用户仓库内）
  → 5.7 GB 项目积累 102 GB 孤儿对象（#29388）；非标准 refs 破坏 libgit2 系客户端（#28241）。
- 结构性结论（原文）：**会话历史是 agent 自己的状态，不是项目的状态，它属于 agent 自己的目录**。
  两支团队都够谨慎，败因是同一个架构决定。

### 2.4 codex-rewind——第三代：内容寻址外部仓（2026-08）

来源：作者设计文（medium.com/@furry_ai_diary，2026-08-21）与 RFC（github.com/extracurricular-ai/codex-rewind）。

四个设计决定，每个都对应前两次事故的一条人命级教训：
1. **存储在 agent 自己目录**（`CODEX_HOME/file_snapshots/`，内容寻址 blobs + manifests），永不调用 git。
   manifest 记 (path, size, mtime, content_hash)，只对指纹变化的条目重新哈希——把 git 的 stat 缓存技巧
   在外部仓里重造，化解尝试一的延迟问题。
2. **三分区有界集合**替代全树遍历：git index 跟踪的文件（项目边界）+ 本会话编辑触碰过的文件（会话边界）
   + 近期修改残余（硬护栏：至多 100 个额外文件、跳过 >16 MB、churn 目录不下钻）。
   实测：全树遍历 70,609 文件/116 GB 且随构建持续膨胀，三分区并集约 6,096 文件/59 MB 且不随构建漂移。
3. **独立的快照忽略边界**（`.codexsnapignore`，与 .gitignore 分立且对称）：被忽略的路径永不捕获、永不恢复、永不删除。
4. **删除只建立在「亲眼见证的出生」上**（墓碑记录），不建立在「我枚举全了」的主张上；**每次恢复前先对当前状态
   做 checkpoint——恢复本身可撤销**，删除规则偶尔出错的代价从「丢一个文件」降为「多一次往返」。
5. **跟踪是会话级全生命周期的**（开或关，禁中途切换）：中途半跟踪会产生无快照间隙，恢复跨越间隙时
  得到的是静默错误答案而非响亮报错。

作者刻意不做的事：只回代码不回对话（模型将基于描述了已不存在改动的 transcript 推理，语义不自洽）。

---

## 3. 最优解：对 shadow 的推荐方案

### 3.1 范式定案

**不选影子 git**：违多平台红线（git 不可假设存在）、违轻量原则、且 codex 两次事故已证明 git 旁路的
工程代价（stat 缓存丢失、删除安全性不可证明）。
**不选纯 CC 式**（每版本一拷贝）：`{路径}@v{n}` 每版本一份全量拷贝，同一文件反复横跳时存储翻倍；
内容寻址的实现复杂度与之几乎相同而去重是免费的。

**推荐组合**：

| 维度 | 采纳 | 来源 |
|------|------|------|
| 触发骨架 | 每用户回合开始做全量快照 + 写工具执行前对单文件补备份（await 完成，同步门） | CC |
| 存储 | 内容寻址：`~/.shadow/file-history/{content_hash}`（全局共享，**不分会话子目录**——fork/resume 派生的新会话 id 必须能 restore 继承快照引用的 blob）；SHA-256（`sha2` 新依赖）；快照事件记录 `{path → content_hash 或 absent, mode}` | codex-rewind |
| 变更检测 | size/mode/mtime 指纹捷径 + 内容哈希兜底（内容寻址下哈希即地址，检测与命名合一） | CC + codex-rewind |
| 删除安全 | 只删「本会话跟踪期内见过的文件」且目标快照标记 absent；等价 CC 的 null 语义，天然含墓碑思想 | CC（与 codex-rewind 墓碑同构） |
| 恢复安全 | restore 前自动对当前态做一次快照（恢复可撤销）；symlink/hardlink/非常规文件跳过并计数上报 | codex-rewind + CC v2.1.216 |
| 对话回退 | **复用 `SessionStore::fork`**：回退到历史 seq = `fork_at=Some(target_seq)` 开新分支续写，保持 append-only 不变量 | shadow 自有（此为 shadow 方案对四家的独有优势：对话历史天然是树） |
| 保留策略 | 备份文件随会话删除（沿用会话清理节奏）；快照元数据在会话 JSONL 内、随会话天然可 resume | CC 的会话绑定思想，简化为无独立 sweep |
| 跟踪范围 | v1 跟踪 edit/write/apply_patch（tooling 层单点，主循环+subagent 全覆盖）；bash/ssh/Lua 写不跟踪并如实告知 | CC 的诚实局限 + shadow 结构优势 |

### 3.2 shadow 侧落点（分层，不写代码，供合约起草）

| 层 | 改动 |
|----|------|
| shadow-protocol | 新事件种类（文件快照记录，含 path→hash 映射）；wire schema 版本递增（当前 v14 → v15）；事件词汇表单源 |
| shadow-core（或新薄 crate shadow-filehistory） | 存储引擎：哈希寻址备份目录、指纹比较、restore 算法、跳过计数；挂在 tooling/mod.rs 写工具执行闭包前与回合边界 |
| shadow-rollout | 零改动（fork_at 任意 seq 已支持）；仅消费方增加 |
| shadow-commands | 穷举枚举新增 `/rewind`（可带 `/checkpoint` 别名，CC 同款） |
| shadow-tui / shadow-cli | rewind 选择器模态（先例：192 resume picker）；列出历史回合 + 每项三选（回代码+对话 / 只回对话 / 只回代码） |
| shadow-sdk / shadow-server | 暴露 rewind 能力（CC Agent SDK 的 rewindFiles 等价物），v1 可后置 |

### 3.3 诚实局限（设计文档必须写明，与 CC 对齐）

bash/ssh/Lua 写入与外部改动不跟踪；目录增删不回滚；远程文件不跟踪；非文件系统副作用不可撤销。
定位与 CC 一致：会话级快速恢复，非版本控制替代品。

### 3.4 决策点（2026-09-13 用户定夺完毕）

1. v1 范围：**文件+对话双回退**（对话回退复用 `store.fork`，CC 同款三选菜单）。
2. 备份开关：**默认开**（`features.checkpointing`，CC 同款）。
3. 引擎位置：**shadow-core 子模块** `filehistory`（compaction 先例）。
4. 立项：**已起草 specs/shadow-193-checkpoint-rewind.spec.md**（23 场景 / 11 决策，lint 100% 零 issues；
   192 排除范围行已修订交叉引用），实现待合约验收后进行。第五项设计期新增定案：备份失败策略为
   `fail-open`（CC trackEdit 与 codex-rewind 同型尽力而为，备份是安全网不是闸门）。

---

## 4. 二轮复查补钉（2026-09-13，对 193 合约的遗漏技术细节审计）

用户令复查遗漏后逐条对质源码/依赖，修入合约 11 处：

1. **blob 会话隔离与 fork 矛盾（设计级）**：原定 `{session_id}/{hash}` 子目录——对话回退 fork 出新
   session id 后，继承快照引用的 blob 在父目录，restore 必 miss。CC 以硬链迁移（copyFileHistoryForResume）
   解决的是它非内容寻址的问题；内容寻址本无会话隔离必要 → 改全局 `{content_hash}` 平铺。
2. **`fork_at` 含端点语义已对质源码证实**：`test_fork_at_zero_empty_prefix_and_seq_from_one` +
   `append` 的 `seq = fork_point + own + 1` —— fork_at = 最后继承的父事件 seq（含端点），合约原措辞正确。
3. **哈希算法与依赖未钉**：workspace 无 sha2/blake3 → 钉 SHA-256（`sha2` 新依赖）。
4. **mtime 指纹粒度碰撞**：同 size 同 tick 改写会拿到陈旧哈希→restore 覆盖为新内容丢失 → 钉
   「仅 mtime 严格早于已记录指纹才短路，否则内容比较兜底」（CC checkOriginFileChanged 同型）+ 新增碰撞场景。
5. **新建文件写前备份**：ENOENT → 缺席标记入跟踪不落 blob（CC createBackup null 同型）。
6. **Allowed Changes 缺口**：`EventKind::` 遍布 12 crate，新臂穷尽匹配可能强制触碰 rollout/sanitize/
   audit/sdk/server → 边界扩入（限定「仅新事件臂适配」）。
7. **config 快照冻结**：新增 `features.checkpointing` 须伴随 `shadow-contract` 配置快照版本化变更（034）。
8. **跟踪集合持久化**：钉=事件流内全部快照路径并集，resume/fork 从事件流重建，无独立状态文件。
9. **MCP 工具写入**补入排除范围；**/compact、/clear 后父检查点不跨会话续用**补入排除（新会话空前缀）。
10. **三选交互形态**钉为行内三选（Esc 返回）；**files 空的快照仅提供只回对话**（CC 同款）。
11. **跨平台 mode 矛盾**：原「模块内无平台分支」与 u32 mode 捕获冲突 → 钉唯一 cfg 面=权限访问器
    （unix PermissionsExt 完整位 / windows 只读位）；wire path 分隔符统一正斜杠。
12. **fail-open 的可测性**：引擎留注入 seam（179 RestoreReader 先例），否则失败替身场景无法落地。

## 5. 取证清单

- shadow：HEAD 7020955 全库检索 + tooling/rollout/commands/tui 源码逐点核实 + specs/shadow-192 边界原文
- CC：官方文档两页全文；泄漏源码 fileHistoryCore.ts 全文、rewind/index.ts、调用点 grep（FileWriteTool/FileEditTool/NotebookEditTool/handlePromptSubmit/QueryEngine/REPLView/sessionStorage）
- codex：本地克隆 app_backtrack.rs；issue #8214/#9203/#11626/#28241/#29388、PR #8424（经设计文引述）
- Qwen Code：官方 checkpointing 文档全文
- codex-rewind：作者设计文全文（含 RFC 链接）
- pi：本地克隆取证（undo-stack=输入框撤销栈；无文件级机制）
