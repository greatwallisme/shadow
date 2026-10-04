# 审核报告：shadow-instructions（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码与测试 + 旧 finding 逐条复核 + 生产调用链核对；未跑 cargo） |
| crate 规模 | 2494 LOC / 5 个 .rs（`loader.rs` 760、`tests.rs` 1137、`lazy.rs` 389、`tests/discovery.rs` 187、`lib.rs` 21）+ `CLAUDE.md`、`Cargo.toml` |
| 依赖位置 | 依赖 `shadow-frontmatter`（frontmatter 切分/列表单源）、`shadow-sanitize`（定界符逃逸/受信清洗单源）、`shadow-protocol`（git root/fnv1a/platform）、`glob`、`ignore`、`thiserror`；被 `shadow-core`（`agent/mod.rs` 装配、`agent/turn.rs` lazy 通道）与 `shadow-cli`（`run.rs` 共享装配、`interactive.rs`、`add_dir.rs`、`reload.rs`）消费 |
| 参照合约 | 023（发现/优先级/scope/注入/信任，31 场景）、159（接线/互斥/上限/涵盖/顺序，21 场景）、172（lazy 通道，31 场景）、232（附加目录指令追加层）；牵连 005（前缀稳定）、033（注入防御边界）、173（keep-region 形状识别） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未审 lazy 事件的下游投影面（`shadow-tui/render`、`shadow-rollout/store`、`shadow-audit`）与 `shadow-provider` anthropic `map_messages`，仅审到事件发射点 |

## 0. 结论摘要

本 crate 的防御性设计与测试密度依旧位列仓库前列：信任门控（现由 `LazyTracker` 结构承载）、canonicalize 后两侧包含性检查、读前尺寸守卫、聚合上限、fence 感知 `@import` 展开、字节名选择器、跨机稳定指纹、lazy 非逐出去重与非普通文件守卫都在且有测试。**旧报告的 8 条 finding 全部已被 159/172/232 各轮修复覆盖**（IN-1 的 `paths` 字段已真正接线）。本轮新发现集中在 **232 附加目录指令层**（该层对附加根做「向上到 git root / 文件系统 root」的完整链收集，会与主链重复甚至越界注入祖先文档）与 **lazy/ diagnostics 的对称缺口**（非 model-written 跳过不去重、scope 未激活零诊断、单份坏文档致整层清空）。无 P1。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| NI-1 | **P2** | 附加目录指令层沿 git root 向上重收集整条链，与主链重复注入祖先 `AGENTS.md`；无仓库时一路走到文件系统根 | `add_dir.rs:82-101`、`run.rs:2694-2708`、`loader.rs:370-395`、`run.rs:3074-3090` |
| IN-1' | P2 | `paths` 已装配时接线，但公开方法 `matches_scope` 全仓零调用，成为死代码 | `loader.rs:128-142` |
| NI-2 | P3 | Global 层文档也被项目证据门控：未受信项目下带 `paths` 的全局文档静默丢弃，与「全局层属操作者自有域、不受项目信任门控」不一致 | `loader.rs:325-329,347,351-354` |
| NI-3 | P3 | `paths` scoped 文档「无证据不激活」无任何诊断，用户 typo 路径时文档静默消失 | `loader.rs:408-425`、`run.rs:2892-2905` |
| NI-4 | P3 | lazy 跳过诊断只对 model-written 类做会话级去重，over-cap/unreadable/aggregate 类每回合可重复上浮 | `lazy.rs:232,246-252,253-261`、`turn.rs:2361-2378` |
| NI-5 | P4 | `MAX_SCOPE_EVIDENCE_ENTRIES` 只按「已收文件数」中断，不约束目录遍历；注释称 "entries scanned" 不实 | `loader.rs:400,440-445` |
| NI-6 | P4 | `LazyInstructionSkipped.path` 字段承载完整人类可读 denial 串（含原因与路径），`reason` 固定四选一字符串 | `turn.rs:2374-2377`、`event.rs:511-515` |
| NI-7 | P3 | 任一文档发现失败（含全局文件）使整个 `<project-context>` 层降级为空，连带丢弃同项目正常文档；lazy 通道却是逐文件非致命 | `run.rs:2892-2905`、`loader.rs:326,340,347` |
| NI-8 | P4 | `changed_vs` 只比 `source_path`+`content`，不比 tier，跨层同路径迁移不报变更 | `loader.rs:233-253` |

「旧 finding 仍存在」= 0 条（IN-1 以「已变更 + 遗留死代码」形态存在，见下）。

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| IN-1 | `paths` 是纸面字段，`matches_scope` 零调用，带 `paths:` 文档照样注入 | **已变更/部分修复**：`paths` 已装配时接线（`retain_in_scope` 定去留），旧「无条件注入」结论不成立；但公开 `matches_scope` 仍零生产/测试调用，谓词被内联复制一份 → 见新发现 IN-1' | 接线 `loader.rs:408-425,347`；死方法 `loader.rs:134`；测试 `tests.rs:882-903` |
| IN-2 | 空 `topic:` 让文档互相吞并 | **已修复** | `loader.rs:638-648`（`!trimmed.is_empty()` 才 `Some`）；测试 `tests.rs:857-878` |
| IN-3 | 注入块定界符可被内容伪造 | **已修复**：三拼写全量逃逸 | `loader.rs:205-223`（`escape_delimiter_pairs`）；测试 `tests.rs:936-975` |
| IN-4 | `paths` 列表方言第三份（只按逗号） | **已修复**：走 `shadow_frontmatter::parse_list` 共享语法 | `loader.rs:649-655`；测试 `tests.rs:905-933` |
| IN-5 | `@import` 目标 frontmatter 原样内联 | **已修复**：导入仅贡献正文，frontmatter 剥离 | `loader.rs:723-731`；测试 `tests.rs:977-1004` |
| IN-6 | `git_repository_root` 调两次、根部一致风险 | **已修复**：单次调用派生 walk/containment/evidence 三根 | `loader.rs:338-346` |
| IN-7 | lazy 通道洗白面（模型自写文件触发高信任框架回流） | **已修复**：「写入断链」按文件所在目录抑制 | `lazy.rs:129-133,225-243`；`turn.rs:2311-2330`；测试 `tests.rs:1046-1093` |
| IN-8 | lazy 信任纪律靠外部承载，`lazy.rs` 无 trust 参数 | **已修复**：`LazyTracker::trusted()` 结构承载信任，`collect` 恒空于未武装；cli 结构守卫 | `lazy.rs:119-126,176`；守卫 `run.rs:9105-9141`；测试 `tests.rs:1006-1020` |

## 2. 本轮新发现

### NI-1（P2）附加目录指令层向上重收集整条祖先链，与主链重复/越界注入

**位置**：`crates/shadow-cli/src/add_dir.rs:82-101`、`crates/shadow-cli/src/run.rs:2694-2708,3074-3090`、`crates/shadow-instructions/src/loader.rs:316-395`

**详细分析**。232 的附加层走共享助手：

```rust
// add_dir.rs:82-101
pub(crate) fn compose_additional_layer(roots: &[PathBuf], trusted: bool) -> (String, Vec<String>) {
    for root in roots {
        match crate::run::discover_project_context(root, None, trusted) { ... }
    }
}
```

`discover_project_context`（`run.rs:2694-2708`）以 `cwd = root` 构造 `InstructionLoader`，而 `discover` 的 `collect_project` 从 `cwd` **逐级向上走到 `walk_root`**（`loader.rs:370-395`）：`walk_root = git_repository_root(cwd)`（落回文件系统根）。两个后果：

1. **与主链重复**。若 cwd=`/repo/crates/a`、`/add-dir /repo/crates/b`（同仓库兄弟目录；域检查只拒 `within` 自身域，兄弟可加，见 `add_dir.rs:60-75`），附加层会从 `/repo/crates/b` 一路收集到 `/repo`，把仓库根 `/repo/AGENTS.md`（乃至 `/repo/crates/AGENTS.md`）再收一遍。主链（`git root→cwd`）已含同一文件，而 `compose_session_prompt`（`run.rs:3074-3090`）只做 `format!("{project_context}\n\n{additional}")` **无任何按 `source_path` 去重**——同一份指令块在系统提示词中出现两次，且附加层表头写着 `# Project instructions from /repo/crates/b`（`add_dir.rs:88-92`），内容却来自 `/repo`，属**归因误导**。
2. **无仓库根时越界**。附加根不在任何 git 仓库内时 `walk_root = filesystem_root`（`loader.rs:754-760`），于是从附加根一路收集到 `/`，把用户主目录/系统根下的不相干 `AGENTS.md` 拉进提示词——用户只加了「一个目录」。

另与合约措辞冲突：spec 232（`specs/shadow-232-additional-working-dirs.spec.md:61-62`）写「附加根无指令文档时追加层为空串」，但祖先链有文档时该根自身无文档，追加层仍非空。现有测试夹具的附加树是没有 `.git` 的 `tempfile::tempdir()`（`add_dir.rs:741-756`），祖先目录无 `AGENTS.md`，因此**恰好绕过了重复/越界路径**。

**建议修法**：附加层的收集边界应收在「附加根本身」（只收该根一层的 `directory_docs`），或保留向上链但**按 `source_path` 减去主链冻结快照中已有的文档**；无仓库时不得回退到文件系统根（宁可只收该根）。同时把 `# Project instructions from {root}` 表头改成实测来源路径，并同步 spec 措辞。

### IN-1'（P2）`matches_scope` 死代码，谓词被内联复制

**位置**：`crates/shadow-instructions/src/loader.rs:128-142`

全仓 `grep -rn "matches_scope"` 仅命中定义行本身（`loader.rs:134`），无生产、无测试调用。旧 IN-1 的接线改用了另一条路径：`retain_in_scope` 不调 `matches_scope`，而是内联复制同一谓词（`loader.rs:415-423`：`doc.paths.is_empty() || any(path_matches(...))`）。即「公开面命名一种语义、生产面另抄一份」，与本仓「单源」纪律相悖，且死方法继续以 `pub` 暴露会误导下游以为可用。

**建议修法**：让 `retain_in_scope` 直接调用 `matches_scope` 单一谓词；或删除公开方法（若确定不再需要工具调用级 scope）。

### NI-2（P3）Global 层 scoped 文档被项目证据门控，未受信时静默丢弃

**位置**：`loader.rs:325-329`（收集 global）、`loader.rs:347`（受信分支对所有 docs 含 global 跑 `retain_in_scope`）、`loader.rs:351-354`（未受信分支 `retain_in_scope(None)`）

`collect_global` 先于信任门执行并把全局文档推入同一个 `docs`；随后 `retain_in_scope` 作用于**合并后的全部文档**。因此：

- 未受信项目：`retain_in_scope(None)` 把**带 `paths` 的全局文档也一并丢弃**——而全局层按设计是操作者自有域、不受项目信任门控（对比 `run.rs` 中 skills 的「the global tier is the operator's own domain and loads regardless of project trust」、`load_doc` 对 Global 的包含性豁免 `loader.rs:516-523`），且同一全局文件的**无 `paths`** 版本在未受信项目里照常注入——同一文件因是否声明 scope 而行为分叉。
- 受信项目：全局 scoped 文档的激活取决于**项目树**证据（`evidence_root`），语义可接受但与全局层的自治定位不清晰，文档未说明。
- 附带：若 `platform_global_dir()` 恰落在项目树内（用户 cwd 为 `~/.shadow`），`directory_docs(global_dir)` 与 `collect_project` 会收集同一文件两次（Global + Workspace/Project），无去重。

**建议修法**：`retain_in_scope` 只作用于 project-chain 文档（Global tier 直接放行，或在 Global 分支单独处理且在文档中写明其 scope 语义）；并对 global_dir 与链重叠做一次 `source_path` 去重。

### NI-3（P3）scoped 文档未激活零诊断

**位置**：`loader.rs:408-425`、`run.rs:2892-2905`

`retain_in_scope` 用 `docs.retain(...)` 静默丢文档，既不返回诊断也不写 stderr；上层 `project_context_layer_or_warn` 只在 `Err` 时告警，`Ok` 时对「文档被 scope 门丢弃」一无所知。用户把 `paths:` 拼错（或在错误层级写 scope）时，得到的是「AGENTS.md 没生效」而零线索——正是旧 IN-2 定性为「本 crate 唯一能静默丢内容」的同族形态，只是换到了 scope 面。对比：lazy 通道对每个跳过都上浮 `LazyInstructionSkipped`（`lazy.rs:246-261`），skills 解析错误也逐条回告。仓库取向是「typo 必须浮现」。

**建议修法**：`retain_in_scope` 返回被丢弃文档的 `(path, scopes)` 列表，由装配面以 `err_out` 告警（不致命）；或在 `InstructionSet` 上暴露 diagnostics。

### NI-4（P3）非 model-written 跳过诊断每回合重复上浮

**位置**：`lazy.rs:232`（仅 model-written 分支 `denied.insert`）、`lazy.rs:246-252`（aggregate denial）、`lazy.rs:253-261`（read 失败/超帽 denial）、`turn.rs:2361-2378`

`denied` 会话级去重集只在「模型写入目录」分支插入。over-cap、unreadable、非普通文件、aggregate 超帽这四类 denial 直接 `self.denials.push(...)`，`take_denials` 消费后**下一回合 `collect` 会重新生成同一条**（超帽文件仍在盘上、仍未被 `injected` 收录）。于是「某目录常被读 + 该目录 AGENTS.md 永久超帽」会**每回合**发一条 `LazyInstructionSkipped`（`turn.rs` 每回合 `take(10)` 截帽，不解决跨回合重复）。注释（`lazy.rs:230-232`）自陈「重复的 identical skip 是噪声非可观测」——该理由同样适用于这四类，去重却未覆盖。

**建议修法**：把 `denied` 的会话级去重扩展到全部跳过类别（键用 `(path, reason-kind)`），或引入每回合/会话的同类抑制。

### NI-5（P4）scope 证据帽只界文件数，不界目录遍历

**位置**：`loader.rs:400`（常量与注释）、`loader.rs:440-445`

```rust
for entry in walker.flatten() {
    if files.len() >= MAX_SCOPE_EVIDENCE_ENTRIES { break; }   // 仅按已收文件数
    if entry.file_type().is_some_and(|ft| ft.is_dir()) { continue; }  // 目录不计数、不中断
    ...
    files.push(...)
}
```

注释称「Maximum project-tree entries scanned」，但实际只按 `files.len()` 中断。一个「少量文件 + 极多空目录」的树（或多卷/挂载点）会把 walker 走到底才停，`50_000` 帽不生效。`shadow-skills` 同形（`crates/shadow-skills/src/discovery.rs:214-233`），属两处镜像的既有形态；此处至少是**注释不实**，worst-case 是**目录遍历无界**。

**建议修法**：同时用一个「访问条目计数」与 `files.len()` 双帽，或把注释改成「已收文件数」。若属与 skills 的有意镜像，宜在注释中注明镜像对象。

### NI-6（P4）`LazyInstructionSkipped.path` 承载整条人类可读串

**位置**：`turn.rs:2374-2377`、`event.rs:511-515`、`lazy.rs:246-251`

发射点把整条 denial 字符串塞进 `path`，`reason` 恒为固定串 `"over-cap / unreadable / non-regular / model-written"`：

```rust
kind: EventKind::LazyInstructionSkipped {
    path: denial.clone(),                 // "lazy instruction skipped (…): /abs/path"
    reason: "over-cap / unreadable / non-regular / model-written".to_owned(),
},
```

`event.rs:512` 注释限定 `path` 为「skipped file's path (or the chain marker naming the turn)」，但 per-file denial 实际把原因+路径整体放入该字段；`reason` 字段反而丢失了具体原因（TUI `render/mod.rs:3098` 直接显示 `path`）。wire 语义上 `path` 不再是路径，审计/投影按字段解析会失准。

**建议修法**：`LazyTracker` 端结构化返回 `(path: PathBuf, reason: &'static str/ String)`，发射点分别填 `path`/`reason`；或明确 widened 语义并同步 `event.rs` 文档与消费面。

### NI-7（P3）单份坏文档致整层清空，韧性弱于 lazy 通道

**位置**：`run.rs:2892-2905`、`loader.rs:326,340,347`

`discover` 对 global 与每个 chain 文档一律 `?`：任一份文档 `Io`/`Oversized`/`@import` 错误都会让整个 `discover` 返回 `Err`，`project_context_layer_or_warn` 随即把整层降级为 `String::new()`。即：一个损坏的全局 `~/.shadow/AGENTS.md`（或链上任一项目文档）会**连带丢弃同一项目内其它所有正常文档**。159 合约确以「空层+警告」定稿，故非合约违反；但与 172 lazy 通道「逐文件非致命 skip + 诊断」（`lazy.rs:253-261`）形成韧性落差，对多文档项目不友好。

**建议修法**：保留 159 的空层语义作为兜底，同时尝试逐文档尽力加载（坏文档跳过、其余照常注入并逐条告警），或在警告中明确「本层全部文档已因 <file> 丢弃」。

### NI-8（P4）`changed_vs` 不比较 tier

**位置**：`loader.rs:233-253`

`changed_vs` 仅按 `source_path` 匹配并比较 `content`；同一路径从 Project 迁移到 Workspace（内容不变、注入位置/标签变化）不会被记为变更。属缓存归因的边缘漏报，实际触发面极小。

**建议修法**：比较条件加入 `tier`（`prev.tier != doc.tier || prev.content != doc.content`）。

## 3. 性能优化建议（树遍历、文件读取、缓存、前缀稳定性）

- **scope 证据树每会话/每根重走**。`retain_in_scope` 一旦存在 scoped 文档，就对 `evidence_root` 做整树 walk（`loader.rs:347,432-456`）。装配期一次可接受，但 232 的 `/reload` 与附加根 watcher auto-apply **每轮对每个附加根重走一棵树**（`reload.rs:410`、`add_dir.rs:143`）；N 个附加根 × 大树 × 每次编辑触发 watcher，I/O 成倍。建议：按根缓存证据（带目录 mtime 失效），或先由 scope 形态（是否 glob、前缀深度）短路。
- **证据收集可短路**。`retain_in_scope` 只要每份 scoped 文档「命中一次」即通过，而当前先 `collect_scope_evidence` 收满 5 万条再逐条 `any`（`loader.rs:413-424`），可改为「边遍历边对未命中文档打分、全部命中即停」。
- **`prefix_inject` 每文档重建 delimiter/pairs Vec**（`loader.rs:205-223`）。三拼写的 delimiter 是常量，可在 `InstructionSet` 构造时只建一次并复用，少一次每文档堆分配。
- **`build_set` 克隆 topic 文档**（`loader.rs:592` `or_insert_with(|| doc.clone())`）。可先算胜者再移动，避免 owner 文档的一次 `String` 克隆（内容可达 256KiB）。
- **前缀稳定性**：`prefix_inject`、`fingerprint`、`changed_vs` 均只依赖冻结 `content` 字节与基名，重组路径（`run.rs:3100-3115`）前缀可复现。新增的 NI-1 重复注入会**改变 `<project-context>` 字节**并因此改变 `SystemPromptChanged` 归因面——去重修复同时也是前缀卫生修复。

## 4. 易用性优化建议

- 落地 NI-3：scope 未激活必须有一条 `err_out` 点名文件与未命中的 scope；否则「文档写了不生效」无解。
- 落地 NI-1 表头：`# Project instructions from {root}` 应显示**实测来源路径**（或按来源分块），否则模型会把 `/repo` 的规则误记为 `/repo/crates/b` 的规则。
- 文档澄清 `paths` 的匹配基准：证据是**相对 `evidence_root`（git 仓库根；无仓库时 cwd 子树）**，裸 scope 还会「任意深度同组件」命中（`loader.rs:144-161,432-456`）。当前 crate `CLAUDE.md` 与 spec 023 均未点明，用户会按文档目录相对路径理解而踩空。
- 落地 NI-6：`LazyInstructionSkipped` 的 `path`/`reason` 分开，TUI 才能同时给出路径与具体原因，而非把整串塞进一个字段。
- `InstructionLoader` 目前只暴露 `prefix_inject`（字节）；`discover_project_context` 用 `from_utf8_lossy` 丢弃 `InstructionSet`（指纹/`changed_vs`/逐文档归因）——生产装配若想接「哪些文件变了」的 005 诊断，需要额外通道。可考虑在装配面保留 `InstructionSet`。

## 5. 稳定性优化建议

- **NI-4 去重扩展**：四类非 model-written 跳过会话级去重，消除每回合事件噪声与审计膨胀。
- **NI-7 逐文档降级**：坏文档不应连坐整层。
- **NI-5 双帽**：目录遍历也纳入上限，避免巨型空目录树卡住装配（当前仅在文件数达标时中断）。
- **NI-2 global/链重叠去重**：防止同一文件双 tier 注入及 scoped 全局文档的信任语义分叉。
- **lazy 会话态不跨 resume**：`written`/`denied` 不持久化（spec 172 已注明「跨会话不持久，待需求实证」）。风险：resume 后模型此前写入的指令目录可能被 lazy 重新注入高信任框架。当前为合约内已接受的取舍，建议在 172 spec 保留跟踪条目；本轮不判为缺陷。
- **`inject_lazy_instructions` 每回合 `take(10)` 静默丢弃多余 denial**（`turn.rs:2361-2364`）：极端多跳过时可观测性被截断，建议至少在截断时补一条「另有 N 条跳过」的汇总。

## 6. 通过的检查项

- **红线核对**：无 SQLite/嵌入式库、无向量/embedding、无 Responses API/Ollama；源码段（`loader.rs`/`lazy.rs`/`lib.rs`）`grep` 无 `unwrap()`/`todo!`/`unimplemented!`/`panic!`/`expect(`、无 `unsafe`、无 `#![allow]`/`#![expect]`、无放宽 lint（`crates/shadow-instructions/Cargo.toml` `[lints] workspace = true`）。
- **信任门控（绝对规则）**：loader 项目链仅在 `self.trusted` 时收集（`loader.rs:330-348`），未受信零读取；`without_global` 明确「绝不回退 cwd 相对路径」（`loader.rs:281-288`）；lazy 信任由 `LazyTracker` 结构承载、`collect` 未武装即恒空（`lazy.rs:119-126,176`），cli 有文本结构守卫（`run.rs:9105-9141`）。
- **包含性检查（两侧）**：文档自身 `DocEscape`（`loader.rs:516-529`，Global 豁免有据）+ `@import` 目标 `ImportEscape` 均在 canonicalize 后 `starts_with(root)`（`loader.rs:683-690`）。
- **读前尺寸守卫**：`load_doc`（`loader.rs:535-544`）与 `expand_imports`（`loader.rs:692-700`）先 `metadata().len()` 再读；展开后权威检查（`loader.rs:549-556`）；链聚合检查在优先级解析后（`loader.rs:356-362`）。
- **注入块定界符逃逸**：三拼写全量改写，指纹与 `changed_vs` 保持原始字节（`loader.rs:205-223`；注释说明「presentation only」）。
- **`@import` 展开**：fence 感知、深度上限、canonicalize 环检测、缺失引用报 `MissingImport`、导入仅正文（`loader.rs:662-752`）。
- **选择器大小写纪律**：`exact_named_file` 按 `read_dir` 字节名匹配（`loader.rs:497-508`）。
- **指纹跨机稳定**：只哈希 tier 标签 + 基名 + 内容（`loader.rs:616-624`），`fnv1a` 走 `shadow-protocol` 单源。
- **lazy 通道（172）**：非逐出去重、compaction 清空、resume 播种、每回合聚合帽、非普通文件守卫、`should_trigger` 严格子目录、写入断链、显示面清洗、denial 上浮均在（`lazy.rs:129-387`；`turn.rs:2331-2400`）。
- **spec 场景可解析**：逐条 grep 核实 023/159/172 的场景过滤名测试全部存在（含 `test_assembly_freezes_project_context_for_children`、`test_dedup_set_non_evicting_structural`、`test_lazy_channel_armed_only_inside_trust_gate` 等 15/15）。未跑 lifecycle，计数以实际运行为准。

## 7. 建议优先级

1. **NI-1（P2）**：附加目录指令层重复/越界注入是当前唯一能污染系统提示词内容的缺陷，且 232 是 HEAD 新增面，优先修（收窄 walk 到根 + 与主链按 `source_path` 去重 + 表头归因）。
2. **IN-1'（P2）**：`matches_scope` 死代码/谓词复制，随 NI-1 一并收敛为单源谓词。
3. **NI-2（P3）**：Global 层信任语义分叉与 global/链重叠双收集，与 skills 全局层定位对齐。
4. **NI-4（P3）**：lazy 跳过去重扩展，消除每回合事件噪声。
5. **NI-7（P3）**：逐文档降级，提升多文档项目韧性。
6. **NI-3（P3）**：scope 未激活诊断，成本低、用户可感知强。
7. NI-5 / NI-6 / NI-8（P4）：注释与 wire 语义归真、边缘归因，收尾项。

---
*本轮只读审核，未修改任何源码/测试/配置；仅覆盖写本报告。crate 规模与测试计数取自 `wc -l`（loader 760 / tests 1137 / lazy 389 / discovery 187 / lib 21 = 2494）。*

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：023/159/172 的 eager 三层链、`@import` 展开、`paths` 装配时定去留、信任门控与 lazy 尾部通道均已落地；设计-实现差距集中在 232 附加目录指令层——它沿祖先链重收集并与主链无去重（偏离 232 §62 的「附加根无指令文档时追加层为空串」），另有若干设计承诺仅部分兑现（scoped 未激活零诊断、lazy 跳过去重仅 model-written、单份坏文档连坐整层）与一处谓词复制（IN-1'）。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| specs/shadow-023-...:已定决策；023 spec:发现 Rule | 项目级 `.shadow/AGENTS.md`（cwd→git root 逐级）+ 全局 `~/.shadow/AGENTS.md`，兼容 `CLAUDE.md`/`AGENTS.md` | 实现（同目录互斥取 AGENTS.md；Global<Project<Workspace 层序） | 一致 | `crates/shadow-instructions/src/loader.rs:316-329,370-395` |
| specs/shadow-023-...:@import 决策 | `@import` 递归展开、导入文件仅贡献正文、缺失引用报错 | 实现（fence 感知、深度帽、canonicalize 环检测、frontmatter 剥离） | 一致 | `crates/shadow-instructions/src/loader.rs:723-731` |
| specs/shadow-023-...:paths 装配时定去留 | `paths` 与树内文件都不匹配的文档不进合并集；未受信零树读 | 实现 | 一致 | `crates/shadow-instructions/src/loader.rs:408-425,347,351-354` |
| specs/shadow-159-...:已定决策「全局层=操作者自有域、不受项目信任门控」（171 同族语义） | 全局层文档不因项目未受信而被门控 | `retain_in_scope` 作用于**合并后全部文档**（含 global）：未受信时带 `paths` 的全局文档被一并丢弃，同一全局文件的**无 `paths`** 版本却照常注入——同文件因是否声明 scope 行为分叉 | 偏离 | `crates/shadow-instructions/src/loader.rs:325-329,347,354,408-425` |
| specs/shadow-232-...:62 | 「附加根无指令文档时追加层为空串（零字节引入）」 | 附加层经 `discover_project_context` 从附加根**逐级向上到 git root / 文件系统根**重收集整条链；`compose_session_prompt` 只 `format!("{project_context}\n\n{additional}")`，无按 `source_path` 去重 → 祖先 `AGENTS.md` 重复注入、归因表头写附加根 | 偏离 | `crates/shadow-cli/src/add_dir.rs:82-101`；`crates/shadow-cli/src/run.rs:2748-2763,3137`；`specs/shadow-232-additional-working-dirs.spec.md:62` |
| specs/shadow-023-...（086 可观测 family）；023 spec:scope Rule | scoped 文档「无证据不激活」应可观测 | `retain_in_scope` 静默 `docs.retain(...)`，既不返回诊断也不写 stderr；用户 typo `paths` 时文档静默消失 | 部分实现 | `crates/shadow-instructions/src/loader.rs:408-425`；`crates/shadow-cli/src/run.rs:2951` |
| specs/shadow-172-...:跳过诊断上浮 | 每次跳过产 `LazyInstructionSkipped`，denial 会话级一次 | 会话级去重集 `denied` 只在 model-written 分支插入；over-cap/unreadable/non-regular/aggregate 四类每回合重新上浮 | 部分实现 | `crates/shadow-instructions/src/lazy.rs:232,246-261`；`crates/shadow-core/src/agent/turn.rs:2361-2378` |
| specs/shadow-159-...:意图「单份坏 markdown 文件不得夺走整个系统提示词」 | 坏文档降级为空层 + 警告，会话仍以完整基线运行 | `discover` 对 global 与链上每份文档一律 `?`：任一份 `Io`/`Oversized`/`@import` 错误使整个 `discover` 返回 `Err`，`project_context_layer_or_warn` 把整层降级为空串，连坐同项目正常文档（严格字面只保证系统提示词**基线**不丢） | 部分实现/偏离（韧性弱于 lazy 逐文件跳过） | `crates/shadow-instructions/src/loader.rs:326,340,347`；`crates/shadow-cli/src/run.rs:2951` |
| 单源纪律（023/159）；023 spec:已定决策 | 公开面命名一种语义、生产面复用同一谓词 | 公开 `matches_scope` 全仓零调用（无生产/测试）；`retain_in_scope` 内联复制同一谓词 | 偏离（单源旁路 + 死代码） | `crates/shadow-instructions/src/loader.rs:128-142,413-423` |
| specs/shadow-172-...:收集有界 | 单回合收集聚合帽 `MAX_CHAIN_BYTES`，先查后读 | 实现；但 `MAX_SCOPE_EVIDENCE_ENTRIES` 只按「已收文件数」中断，注释称 "entries scanned" 不实，目录遍历不计数 | 部分实现（注释/边界不实） | `crates/shadow-instructions/src/loader.rs:400,440-445` |
| specs/shadow-172-...:事件持久化 | `LazyInstructionSkipped{path,reason}` 的 `path` 为被跳过文件路径 | `path` 字段承载完整人类可读 denial 串（含原因），`reason` 恒为固定四选一串 | 偏离（wire 语义失准） | `crates/shadow-core/src/agent/turn.rs:2374-2377`；`crates/shadow-protocol/src/event.rs:511-515` |
| specs/shadow-159-...:cache-linkage | `changed_vs` 归因变更文件 | 只比 `source_path`+`content`，不比 `tier`；同路径跨层迁移不报变更 | 部分实现（边缘漏报） | `crates/shadow-instructions/src/loader.rs:233-253` |
| specs/shadow-159-...:结构守卫「生产 discover 仅一处」 | 三入口共用共享装配助手 | 实现（唯一 `discover_project_context` 定义 + 守卫测试） | 一致 | `crates/shadow-cli/src/run.rs:2748`；`specs/shadow-159-...:完成条件 test_single_discovery_assembly_structural` |

### 明确 deferred / excluded（非差距）

| 设计出处 | 设计面 | 性质 |
| --- | --- | --- |
| specs/shadow-159-...:132-139 排除范围 | `paths` 工具调用级强制隔离、指令文件热重载、marketplace/远程指令源、模块级 lazy（172 承载）、codex REPLACEMENT_NOTICE | 明确 excluded |
| specs/shadow-172-...:153-158 排除范围 | `@import` 在 lazy 通道的适用性、多文件批量 read 合并注入、topic/paths 作用域元数据消费、子代理会话内 lazy 注入 | 明确 excluded |
| specs/shadow-172-...:142-149 禁止做 | `grep`/`glob`/`edit` 触发（v1 只 read）、CC 形条件规则、IDE 打开文件触发 | 明确 excluded |
| specs/shadow-023-...:已定决策 | `paths` 装配时定去留（工具调用级拦截 v1 冻结为提示级） | 设计冻结，实现一致 |
| specs/shadow-159-...:已定决策 | v1 无自动重发现触发器（会话内编辑不热重载，下会话快照生效） | 设计取舍，实现一致 |
