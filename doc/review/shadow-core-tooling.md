# 审核报告：shadow-core / tooling 面（`src/tooling/`）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-23 |
| 审核方式 | 静态逐行审查（`tooling/mod.rs` 生产段 1–3486 行 + `image.rs` 全 203 行 + `search_hint.rs` 全 290 行）＋ 合约比对（006/052/122/127/133/156/157/181/206/218，及跨面 043/032/033）＋ 定点实证（`/tmp` 外部探针工程以 path 依赖调用 `shadow-core` 公开 API 复现，跑完即删；仓库内未写入任何代码）＋ 模块测试实跑 |
| 审核范围 | `crates/shadow-core/src/tooling/`：`mod.rs`（生产 3486 行／共 8715，其中 3487 起为 `mod tests`）、`image.rs`（203）、`search_hint.rs`（290）。跨面只核对装配/消费点：`tools/mod.rs`（registry、`ToolContext`、预算常量）、`tools/orchestrator.rs`（sanitize chokepoint、image reference 投影）、`tools/ask.rs`（`AskUserQuestionTool` 注册位）、`shadow-sandbox`（`check_path`）、`shadow-sanitize` |
| 参照合约 | 006（工具系统，本面主合约）+ 157（grep 内核）+ 218（glob 语义）+ 181（图片输入）+ 156（web 工具）+ 122/127/133（子进程输出/截止阀）+ 206（Minimal 工具面）+ 032/033/043/052 |
| 测试基线 | `cargo test -p shadow-core --lib 'tooling::'` → **147 passed / 0 failed**（隔离单跑 9.91s）。本报告所有结论均在绿基线上成立 |
| 未做 | 未跑全量 `cargo test`/`clippy`/`agent-spec lifecycle`；未审 `tools/` 编排本体与 `agent` 循环（仅核对其与 tooling 的接口）；未用真实 SSH/HTTP 上游（web/ssh 适配器以既有脚本会话/seam 断言为准）；sandbox 隔离模式的符号链接逃逸只做静态推断（TL-8 标"待核实"） |

**严重度定义**：P1 = 合约违反 / 崩溃 / 持久化数据错误，且已在生产装配路径上可达；P2 = 明确缺陷（行为错误、合约违背或内存/安全面缺口），有实证或强代码依据；P3 = 健壮性 / 合约-实现漂移 / 能力声明失真；P4 = 卫生 / 一致性 / 待定夺。

## 结论

工具实现的**主干是扎实的**：注册顺序字节稳定由测试钉住（`test_builtin_tools_registered_in_order`/`test_registration_order_stable`）；四层编排的公共面（`def`/`checked_path`/`gate_permission`/`sanitize_external`）收敛得干净；子进程收集是单源 `collect_child_output`（cap latch 不杀、deadline 才杀、`drain_deadline` 先于 spawn 锚定，122/127/133 语义与注释一致）；SSH 走"先校验后拨号"，session 失败不缓存、坏连接驱逐；web 工具的 URL scheme 前置拒绝、状态码先于 content-type、错误体有界截断；图片管线与 181 的像素帽/字节帽/质量阶梯/preflight 逐条对得上；todo 的两格式迁移、原子写（temp+fsync+rename）、`read_todos_pure` 不写盘都到位。

问题集中在两处**"量纲/边界"面**与若干**合约-实现漂移**：

1. **grep 的"累积止损"预算是按文件而非全树累积**（TL-1）：合约 157 明文要求"命中收集到 `SINGLE_RESULT_LIMIT_CHARS` 即停……防大树宽 pattern 下工具返回前内存无界增长（OOM 前科）"，实现却每个文件新建一个满额 sink。实证：20 个文件各约 5 KB 命中 → 工具返回 **139872 字符**，既无截断尾注也远超 50 K 限额。覆盖该决策的测试只造了单文件，掩盖了多文件面。
2. **`apply_patch` 把整文件 CRLF 归一化为 LF**（TL-2）：`apply_line_patch` 用 `content.lines()` 切分（`lines()` 会吞掉行尾 `\r`）再以 `"\n"` 回拼，未触及的行也被改。实证：`"alpha\r\nbeta\r\ngamma\r\n"` 经 `-beta/+BETA` 后落盘为 `"alpha\nBETA\ngamma\n"`。`edit` 面用 `replace` 保字节，两者不一致。

其余为能力声明失真（TL-3：Minimal 剖面 `read` 的提示宣称存在"line range"参数，schema/实现都没有）、CRLF parity 缺口（TL-4）、`read` 缺体积上限（TL-5）与一致性/卫生项（TL-6～TL-10）。**未发现 P1**：无正常路径可达的 panic / 持久化损坏。（TL-2 若判为"改写用户文件内容"，可上调为 P1 边缘——见该条讨论。）

本面**不存在缓存前缀稳定性类风险**：工具表顺序、描述文本（`search_hint` 只在 Minimal 换、Full 面字节稳定）都由固定插入序与守卫测试钉住。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| TL-1 | **P2** | grep 目录模式的累积止损预算按文件重置，非全树累积：宽树 × 中等命中面下工具返回量无界（实证 20 文件 → 139872 字符、无截断尾注），违背 157 "累积止损防 OOM" 决策 | `tooling/mod.rs:749-758`、`:1011`、`:1062-1065` |
| TL-2 | **P2** | `apply_patch` 经 `str::lines()` + `"\n"` 回拼，把**整文件** CRLF 归一化为 LF（含未触及行）；`edit` 面不如此，二者不一致（实证 `alpha\r\nbeta\r\ngamma\r\n` → `alpha\nBETA\ngamma\n`） | `tooling/mod.rs:1742-1791` |
| TL-3 | P3 | Minimal 剖面 `read` 的 search hint 宣称 "optionally by line range"，但 read 的 schema 仅 `path`、全剖面描述与实现均无行范围语义——模型可见的错误能力声明 | `tooling/search_hint.rs:42`；`tooling/mod.rs:556-575` |
| TL-4 | P3 | `adapt_pattern_anchors` 的转义态在连续两个反斜杠后不归零：`\\$`（"行尾反斜杠"的自然写法）不被改写为 `\\\r?$`，CRLF parity 缺口（实证 LF 命中 / CRLF 不命中）；锚点表测试未覆盖该形态 | `tooling/mod.rs:848-883`；测试 `:5723` |
| TL-5 | P3 | `read` 文本路径无任何体积上限（图片路径有 64 MiB preflight 帽）：巨型文本文件整体读入内存可 OOM；非规则文件（字符设备）走专用线程 `read_to_end`，`Unblock` 对 `/dev/zero` 类设备无效 → 线程泄漏 + 内存持续增长 | `tooling/mod.rs:468-516` vs `:527-552` |
| TL-6 | P4 | `ls` 输出未排序（`read_dir` 目录序随文件系统漂移），与 glob 2026-09-22 修订确立的确定性排序取向不一致，且无测试钉住 | `tooling/mod.rs:673-691` |
| TL-7 | P4 | grep 单文件搜索错误降级为跳过时丢弃真实成因（`let _ = err;`）：尾注只标 `unreadable`，EACCES/EIO 无从区分，削弱 157 "跳过不致命" 的可诊断性 | `tooling/mod.rs:1018-1024` |
| TL-8 | P4（待核实） | 符号链接边界不对称：grep/glob 已按 157/218 评审修订对根 `canonicalize` 并复检沙箱，read/edit/write/apply_patch 仍走词法 `checked_path` 后直接跟随符号链接。隔离模式（bwrap）有 OS 兜底，词法边界本身可被链接绕过——是否需对齐待定 | `tooling/mod.rs:164-181` vs `:1099`、`:1234` |
| TL-9 | P4（待定夺） | 状态类文件工具（edit/write/apply_patch/todo）只把 `Deny` 当阻断，`Ask` 直接放行：默认 Ask 策略下模型可无审批改文件，而 bash/ssh 会 park。代码注释自认有意，但未见合约背书 | `tooling/mod.rs:174-199` vs `:1945-1960`、`:2224-2240` |
| TL-10 | P4 | 图片分支的 meta 文本（含 `path.display()`）在 orchestrator 走 image reference 的 early-return 面，绕过 033 sanitize chokepoint（"kept verbatim"）；文本路径虽有下游清洗，narrative 上该面是唯一未过清洗的模型可见串 | `tooling/image.rs:139-150`；`tools/orchestrator.rs:476-525` |

## 详细发现

### TL-1（P2）grep 目录模式的"累积止损"实为按文件重置，全树返回量无界

合约 157 的对应用户决策原文（`specs/shadow-157-m4-grep-ripgrep-kernel.spec.md`）：

> 输出上限数值不自建：……工具内以同一常量做**累积止损**（命中收集到 `SINGLE_RESULT_LIMIT_CHARS` 即停，尾注 `TRUNCATION_NOTE` 标记），防大树宽 pattern 下工具返回前内存无界增长（OOM 前科）……

实现把预算挂在每个文件的 sink 上：

```rust
// tooling/mod.rs:749-758
fn new(cancel: Option<&'a Arc<...>>) -> Self {
    Self { hits: Vec::new(), cancel,
        budget: crate::tools::SINGLE_RESULT_LIMIT_CHARS,   // ← 每文件满额
        cancelled: false, over_budget: false, utf8_broken: false }
}
```
```rust
// tooling/mod.rs:1006-1065（grep_walk_sync 主循环）
let mut sink = GrepSink::new(cancel);              // :1011 每个 entry 重建
let search_result = searcher.search_path(&matcher, entry.path(), &mut sink);
...
for hit in sink.hits { writeln!(outcome.out, ...) } // 结果累加进全树的 outcome.out
if sink.over_budget { outcome.over_budget = true; break; }  // :1062 只在"单文件"耗尽时止损
```

`outcome.out` 是跨文件累加的 `String`，唯一能让整树停下的条件是**某一个文件**在 `budget`（50 000 字符）耗尽（`sink.over_budget`）。因此"整树总量 ≤ 50 K"这一文档/合约承诺并不成立——`grep_walk_sync` 的函数注释（`:955-956`）写"Collection stops once `SINGLE_RESULT_LIMIT_CHARS` chars of hits have accumulated, so memory stays bounded no matter how wide the tree or pattern is"与此直接矛盾。

**实证**（`/tmp` 探针，调 `builtin_registry().get("grep").run(ctx, {"pattern":"hit","path":<20 文件目录>})`，每文件 100 行命中，单文件约 5 KB ≪ 50 K）：

```
[A] grep dir-mode total chars = 139872 (SINGLE_RESULT_LIMIT_CHARS = 50000), truncation-note present = false
```

139872 字符既无 `TRUNCATION_NOTE`，也远超限额——即 20 个"各自合规"的文件把工具返回值放大到近 3 倍限额；文件数越多线性放大。下游 orchestrator 会把 >50 K 的结果 spill 到磁盘，所以并非端到端无界，但**工具返回前**的内存累积（合约要防的"OOM 前科"）没有被堵住。

覆盖该决策的测试 `test_grep_collection_budget_stops_with_note`（`:5550`）注释声称"memory stays bounded no matter how wide the tree is"，但用例只写了一个 20000 行的大文件——单文件面必然触发 `over_budget`，多文件面从未被覆盖。

**建议**：把预算改成跨文件的累计量（例如 sink 持一个 `&mut usize` 剩余额，或 `grep_walk_sync` 维护 `total` 并在 appending 后判断），并在 `test_..._stops_with_note` 之外补一个"多文件、单文件均不超限、总量超限"的用例；或据实把合约/注释收敛为"每文件止损"（但那与 157 的 OOM 论证不符，不推荐）。

### TL-2（P2）`apply_patch` 抹平整文件行尾（CRLF → LF）

`apply_line_patch` 以 `str::lines()` 切分文件、以 `"\n"` 回拼：

```rust
// tooling/mod.rs:1742-1791
let file: Vec<&str> = content.lines().collect();   // :1743  lines() 吞掉行尾 `\r`
...
let mut result = out.join("\n");                    // :1784  统一以 LF 回拼
if content.ends_with('\n') { result.push('\n'); }
```

`str::lines` 的定义会剥离 `\r\n` 中的 `\r`。于是即使补丁只触及一行，**整文件所有行**的行尾都会被改写为 LF。

**实证**（探针调 `apply_patch` 工具，输入文件 `"alpha\r\nbeta\r\ngamma\r\n"`，补丁 `-beta\n+BETA\n`）：

```
[B] file bytes after patch = "alpha\nBETA\ngamma\n"  (CRLF preserved = false)
```

未被触及的 `alpha`、`gamma` 行也丢了 `\r`。这与 `EditTool` 的实现相冲突——`edit` 走 `content.replace(&old_string, &new_string)`，除替换串本身外逐字节保真（`:1564`），因此 **同一 workspace 内两个写工具对行尾的处理不一致**。对 CRLF 仓库（Windows 检出、或 `.gitattributes` 未强制 LF 的文件），`apply_patch` 会制造"整文件改动"的 diff。

对比测试只覆盖 LF（`test_apply_line_patch_ordered`/`_unified_context`/`_rejects_malformed_lines`），无 CRLF 用例。

**建议**：按行尾风格保真地切分/回拼（例如保留原行终止符，或检测文件是否 CRLF 后以 `\r\n` 回拼）；至少补一条 CRLF 用例把行为钉成"保真"。若判定"工具输出统一 LF 可接受"，应写进合约并同步 `edit` 的面（当前两面不一致本身就是缺陷）。

### TL-3（P3）Minimal 剖面 `read` 的能力声明含不存在的参数

`search_hint.rs:42`：

```rust
"Read the full contents of a file, optionally by line range; image files return as visual blocks."
```

但 `read` 的 schema 只有 `path`（`tooling/mod.rs:565`），`ReadTool::run` 也只读 `path`（`:572-620`），全剖面描述（`:561`）同样没有行范围语义，实现里也没有 offset/limit 参数：

```
[C] read schema properties = {"path":{"type":"string"}}
[C] read MINIMAL description = "Read the full contents of a file, optionally by line range; image files return as visual blocks."
```

Minimal 剖面下这句话**直接进入模型可见的工具表**（206），描述了一个不存在的参数。与 TL-5（`read` 无体积上限）叠加时尤其有害：模型被告知可以按行读取来规避大文件，实际没有这个开关。`test_minimal_tool_schema_uses_search_hint` 只断言"hint 非空、单行、比全描述短"，不校验真伪。

**建议**：删去 "optionally by line range"，或补齐 `read` 的行范围参数（更能顺带解决 TL-5）；若保留措辞，需要一个把 hint 与 schema 参数面对齐的守卫。

### TL-4（P3）`adapt_pattern_anchors` 连续反斜杠后转义态不归零，`\\$` 的 CRLF parity 缺失

```rust
// tooling/mod.rs:854-877
'$' if !prev_backslash && !in_class => { out.push_str("\\r?$"); }
_ => { out.push(c); }
}
if c != '\\' { prev_backslash = false; }   // ← 只有"非反斜杠"才复位
```

当字符本身是 `\`（无论第几个）时，`prev_backslash` 保持 `true`。于是 `\\$`（正则里 = 字面反斜杠 + 锚点，也就是"行尾是反斜杠"的自然写法）在第二个 `\` 处把 `prev_backslash` 留在 `true`，紧接着的 `$` 被当作"被转义的字面美元"原样输出，**得不到 `\r?$` 改写**。

**实证**（CRLF 与 LF 各一文件，内容 `a\` + 换行、`b` + 换行；pattern `\\$`）：

```
[anchor] LF  file pattern=\\$ -> Ok("...1:a\\ ...")     // 命中
[anchor] CRLF file pattern=\\$ -> Ok("...(空)")          // 不命中
```

即 157 的"CRLF 锚点兼容"对 `\\$` 这一形态失效（LF 仍正确，故属 CRLF parity 缺口而非普遍错误）。锚点表测试（`test_grep_anchor_adaptation_table`，`:5723`）覆盖了 `\$`、`a\$b$`、`[\]]$` 等，但**没有 `\\$`**。

修复方向：把复位条件改为"消费到非转义位置即复位"——最简即令 `\\` 对（成对反斜杠）之后的下一字符处于未转义态（等价于按奇偶而非布尔维护转义态）。

### TL-5（P3）`read` 文本路径无体积上限；字符设备会泄漏读线程

图片路径有清晰的三层防御（`read_bytes_cancellable`，`:527-552`）：`is_file()` 检查、以 metadata 长度先拒超 64 MiB（`MAX_SOURCE_FILE_BYTES`），再读。文本路径（`read_file_cancellable`，`:468-516`）没有任何对应上界：

```rust
if std::fs::metadata(path)?.file_type().is_file() {
    return tokio::task::spawn_blocking(move || std::fs::read_to_string(&path)).await...;  // :489 无 cap
}
```

巨型文本文件（多 GB 日志）会被整体读进内存，`read_to_string` 在遇到无效字节前先按文件大小扩容——在 orchestrator 的 50 K spill 判定之前就已 OOM。工具超时只约束时间不约束内存。这与图片面"a multi-gigabyte file never enters memory just to be downscaled"的取向自相矛盾。

次要面：非规则文件走专用线程 `read_to_end`（`:494-509`），`Unblock` 的 drop 守卫对 FIFO 有效（opening for write 让 reader 见 EOF），但对 `/dev/zero` 这类字符设备无效——`read_to_end` 永不结束、线程不被回收、内存持续增长，直到超时丢 future 也无法终止该 detached 线程。`read /dev/zero`（或任何无界设备）因此是"泄漏线程 + 无界内存"的形态。

**建议**：给文本路径加与图片面同族的 preflight 体积帽（或行数帽），并让超长文件走显式截断/行范围（与 TL-3 联动）；字符设备路径补充显式拒绝或真正的可中断读。

### TL-6（P4）`ls` 输出无序

`LsTool` 直接按 `read_dir` 顺序拼接（`:673-691`），无排序。glob 在 2026-09-22 修订中特意"命中行一次字典序排序"以消除"目录序随文件系统漂移"的不确定性（218），`ls` 未跟进。工具描述未承诺顺序，但同一 workspace 的两个目录列举工具确定性取向不一致；无测试钉住。**建议**：对条目排序（或明示不承诺顺序并写入合约）。

### TL-7（P4）grep 丢弃单文件错误成因

```rust
// tooling/mod.rs:1018-1024
if let Err(err) = search_result {
    outcome.skipped.push((entry.path().to_string_lossy().into_owned(), GrepSkipReason::Unreadable));
    let _ = err;   // ← 真实错误被丢弃
    continue;
}
```

跳过是 157 的既定语义（对齐 ripgrep），但把 `err` 直接丢掉后，尾注只有 `unreadable` 标签，无法区分 EACCES / EIO / ELOOP。既然已有 `[grep skipped: …]` 聚合面，携带成因成本极低。**建议**：把错误摘要并入 skip 条目（有界截断），或至少 `tracing::debug!` 记录。

### TL-8（P4，待核实）文件工具的符号链接边界不对称

`checked_path`（`:164-181`）对 `ctx.sandbox.check_path` 的调用是**词法**的（`shadow-sandbox` 的 `lexically_normalize` 只处理 `.`/`..`，不解析符号链接）。grep/glob 已按 157/218 的评审修订先 `canonicalize` 再复检（`:1099`、`:1234`）：

> 根路径 canonicalize 后再走沙箱复检……词法边界检查被符号链接绕过的口子闭合

而 read/edit/write/apply_patch 仍是"词法检查 → 直接跟随符号链接"。在 `Bubblewrap` 隔离模式下 OS 兜底（挂载约束），`LocalDirect` 无边界（检查本为空操作），因此**是否构成真实逃逸取决于 032 各模式的边界承载面**——本报告只做静态标注，未构造隔离环境实证。若 032 存在"以 `check_path` 为唯一边界"的模式，则应把 canonicalize+复检推广到四个文件工具；否则建议在注释里写明"词法检查是快路径，边界由 OS 承担"，避免读者按 grep 的措辞误判。

### TL-9（P4，待定夺）状态类文件工具忽略 `Ask` 判定

`gate_permission`（`:174-199`）只对 `Decision::Deny` 短路，`Ask` 直接放行（注释：*Ask verdicts proceed — the operation is bounded to a path that is already sandbox-checked; explicit deny rules are the administrative backstop*）。而 `bash`（`:2224`）与 `ssh`（`:1945`）在 `Ask` 上 park 到审批门（153）。execpolicy 对 `write /path` 这类未知命令的默认判定正是 `Ask`（`shadow-execpolicy/src/model.rs:265`），因此**默认策略下模型可不经审批改写文件**。这是有意的设计（注释自陈），但现有测试只钉 `Deny` 面（`test_all_state_tools_honor_deny`），未见合约明文背书。**建议**：要么在合约里明示"文件工具为 deny-only 面，Ask 不 park"，要么让 edit/write/apply_patch/todo 与 bash/ssh 同走 park；现状是"行为已定、依据未记"。

### TL-10（P4）图片 meta 文本绕过 033 sanitize chokepoint

`finish_outcome`（`tools/orchestrator.rs:476-525`）对 parts-face 输出走 early-return 的 image reference 分支，meta 文本"kept verbatim, never joined away"。文本工具面（read/grep/bash/ssh/…）都过 `sanitize_for_model_context`，唯图片 meta 不过。meta 由 `tooling/image.rs:139-150` 构造，内嵌 `path.display()`（模型提供的路径，风险低）。属边界卫生项，记录以备契约面明确"图片 meta 是否需清洗"。**建议**：在合约 033/181 里写明该面的豁免或补清洗。

## 已验证正确的要点（供对照，非穷举）

- 注册序与工具表字节稳定：`test_builtin_tools_registered_in_order` / `test_registration_order_stable` 钉住 12 件内建序（含 189 的 `AskUserQuestion`）；`search_hint` 的 Minimal 六件套与全量清单由 `test_minimal_tool_registry_narrows_to_six_core` / `test_all_builtin_tools_have_single_line_search_hint` 钉住，`SearchHintTool` 保留全部编排属性。
- 子进程收集单源与截止阀：cap latch 只截断不杀、deadline 才中止、`drain_deadline` 先于 spawn 锚定（133）、post-cap grace 杀 immortal producer、进程组守卫 RAII 群杀（043/122/126/127/128 R9），`reap_reserve` 有界（`test_reap_reserve_bounded`）。
- 权限/边界：所有文件工具先 `checked_path`（043），状态类工具过 `gate_permission`（032/052）；ssh 校验先行、配置/误配置分类报错（121/124/125）、沙箱激活时拒绝（032）、失败驱逐缓存（124 R7）。
- sanitize chokepoint：`external_output=true` 的工具在 orchestrator 单点清洗，成功/错误两臂都覆盖，且靠 wrapped-shape 守卫幂等（033）；`ls` 未自带清洗但有该 chokepoint 兜底。
- 图片管线：扩展路由 + magic-byte 校验 + 会话能力门（非厂商名）；像素帽 2000、原始帽 3.75 MB、JPEG 阶梯 80/60/40/20、preflight 64 MiB、媒体类型取自实际编码产物（181 全条对齐）。
- web 工具：`web_search` 仅在凭据解析后进表（绝不"注册但报错"）、`web_fetch` 恒注册且免凭据；scheme 前置拒绝、状态码先于 content-type、错误体有界、cancel 逐 chunk 检查（156）。
- todo：两格式迁移（legacy 原地升级）、`read_todos_pure` 不写盘、temp+fsync+rename 原子写、单 in-progress 互斥、completed 不可复活（174）。
- 无 `unwrap()`/`todo!()`/`unimplemented!()`；`expect` 均带 reason 或落在"不可能失败"处（如 `writeln!` 到 `String`）。

## 未做 / 后续

- 未跑 `cargo clippy -p shadow-core --all-targets` 与 `agent-spec lifecycle`；本次为审核，未改任何代码，故未触发合约回归。
- TL-8 的隔离模式逃逸、TL-9 是否符合 032/007 原意，需要项目方按合约立场定夺；本报告只给证据与建议，不擅自改行为。
- 建议的修复顺序：TL-1（合约违背且有 OOM 论证）与 TL-2（静默改文件内容）优先；TL-3/TL-5 可一并做（二者互为补丁）；TL-4 补锚点表用例即可暴露；其余为一致性收尾。
