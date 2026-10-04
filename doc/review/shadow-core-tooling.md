# 审核报告：shadow-core / tooling 面（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前生产代码 + 旧 finding 逐条复核 + 跨面装配/消费点核对；未跑 cargo） |
| 规模 | `tooling/mod.rs` 10159 行（生产 1–3813，`#[cfg(test)] mod tests` 3814–10159）＋ `image.rs` 226 ＋ `search_hint.rs` 313；生产合计约 4352 行。`tooling/tasks/`、`tooling/tasks.rs`（879）不在本轮范围 |
| 参照合约 | 006（主）+ 157 / 218 / 181 / 156 / 122 / 127 / 133 / 206 / 032 / 033 / 043 / 052 + 232（/add-dir 沙箱扩根）；跨面 121/124（ssh）、204/225（写闸）随读 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁（build/clippy/test）与 `agent-spec lifecycle`；未审 `tooling/tasks*` 任务工具族本体、`tools/orchestrator.rs` 编排主体（仅核对其与 tooling 的接口：sanitize chokepoint、image reference 投影、spill 计数）、`agent` 主循环、shadow-cli 装配；未用真实 SSH/HTTP 上游（仅静态核对 seam）；未构造隔离沙箱环境实证 232 附加根与符号链接交互（仅静态） |

## 0. 结论摘要

工具实现的主干依旧扎实：注册序字节稳定由测试钉住；子进程收集仍单源 `collect_child_output`（cap latch 不杀、deadline 才杀、`drain_deadline` 先于 spawn 锚定，122/127/133 语义与注释一致）；四层编排公共面（`def`/`checked_path_in_bounds`/`gate_permission`/`sanitize_external`）收敛；`read` 图片三级防线与 181 逐条对得上；web 工具 scheme 前置拒绝、状态码先于 content-type、错误体有界。

**旧报告 10 条 finding 本轮逐条复核，全部已修复（TL-5 主体修复，FIFO 面留一条新残留 N3）**：TL-1 预算已改为全树共享、TL-2 已按行保留 CRLF、TL-3 已补 `offset`/`limit` 并把 hint 对齐 schema、TL-4 转义改按奇偶、TL-5 已加文本读取帽并拒绝字符/块设备、TL-6 `ls` 已排序、TL-7 跳过项已携带成因、TL-8 已做 `resolve_for_boundary` + 沙箱复检、TL-9 已入合约并有用例、TL-10 图片 meta 已在构造点过 `sanitize_trusted_content`。**本轮未发现 P1/P2**：无正常路径可达的 panic / 持久化损坏 / 合约硬违反。新发现 9 条，集中在两处「无源头上限」（glob 结果、FIFO 读取）、一处 156 输出形状漂移与若干卫生/可诊断性项。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| N1 | P3 | 本轮新发现：`web_search` 多结果缺「条目间单空行」，与 156 明文形状漂移 | `tooling/mod.rs:3183-3193`；spec 156:100 |
| N2 | P3 | 本轮新发现：`glob` 无源头累积止损，大树 `**` 下 `Vec<String>` 无界（grep 有同族帽，glob 没有） | `tooling/mod.rs:1871,1922` vs `:1242` |
| N3 | P3 | 本轮新发现：FIFO 读取面（`read`）无字节帽，写者无穷时内存无界至工具超时；drop 解锁仅在无其他写者时产生 EOF | `tooling/mod.rs:618-635,770-771` |
| N4 | P4 | 本轮新发现：`arg()` 硬编码 `tool: "?"`，模型可见 `invalid arguments for tool ?: …` | `tooling/mod.rs:156-162`；`tools/mod.rs:93` |
| N5 | P4 | 本轮新发现：Minimal 剖面 edit/write 的 `search_hint` 丢掉「先 read」前置条件，模型首次报错才得知 | `search_hint.rs:66-74` vs `mod.rs:1976,2108` |
| N6 | P4 | 本轮新发现：grep 的 TRUNCATION_NOTE / 跳过尾注不计入剩余预算，可与近满命中叠加越过 `SINGLE_RESULT_LIMIT_CHARS` 触发 spill | `tooling/mod.rs:1242` vs `:1592-1615` |
| N7 | P4 | 本轮新发现：grep 单文件中途出错时，sink 里已收集的部分命中被丢弃（Err 臂直接 `continue`，不回写） | `tooling/mod.rs:1463,1471-1477` |
| N8 | P4 | 本轮新发现：`probe_dimensions` 仅取前 88 base64 字符（≈66 字节），常见带 EXIF 的 JPEG 探测失败回落常数；仅 PNG 有用例 | `image.rs:78-79`（用例在 `agent/mod.rs:1925`） |
| N9 | P4 | 本轮新发现：图片先全量 decode 再套像素帽，解码分配只受 image 默认 512 MiB `max_alloc`（非严格）兜底，未显式收紧 | `image.rs:94,104-109` |

旧 finding：**仍存在 0 条**（详见 §1）。

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| TL-1 | grep 累积止损按文件重置，全树返回量无界 | **已修复** | `GrepSink` 持共享 `remaining: &'a mut usize`（`mod.rs:1190,1197-1201`）；扣除在 `:1242`；`grep_walk_sync` 单一份 `let mut remaining`（`:1429`），跨文件耗尽即 `break`（`:1516`）；用例 `test_grep_tree_wide_budget_stops_across_files`（`:6420`）——每文件均远低于限额、仅全树累计触发止损 |
| TL-2 | `apply_patch` 把整文件 CRLF 归一化为 LF | **已修复** | 新 `split_file_lines` 保留每行终止符（`:2291`）、`resolve_line_endings` 左到右继承（`:2326`）、`apply_line_patch` 已不用 `str::lines` 回拼（`:2371`）；用例 `test_apply_line_patch_preserves_crlf_line_endings`（`:5622`）断言 `alpha\r\nbeta\r\ngamma\r\n` 保留 |
| TL-3 | Minimal `read` hint 宣称不存在的 line range | **已修复** | `read` schema 增 `offset`/`limit`（`mod.rs:934`）、`optional_line_number`（`:683`）；hint 现与实现一致（`search_hint.rs:41-43`）；用例 `test_read_line_range_window`（`:6485`） |
| TL-4 | `adapt_pattern_anchors` 连续反斜杠后转义态不归零，`\\$` CRLF parity 缺失 | **已修复** | 转义态改按奇偶：`prev_backslash = c == '\\' && !prev_backslash`（`:1299-1332` 内，具体 `:1327`）；锚点表补 `(r"\\$", r"\\\r?$")`（`:7189`） |
| TL-5 | `read` 文本路径无体积上限；字符设备泄漏读线程 | **主体修复 / FIFO 面残留** | 新 `MAX_TEXT_READ_BYTES`（`:683`）、`read_text_bounded`（`:754-807`）元数据先拒超帽、字符/块设备显式拒绝（`:759-780`）、窗口字节预算（`:847-903`）；用例 `test_read_oversize_text_preflight_rejected`（`:6548`）、`test_read_char_device_rejected`（`:6583`）、`test_read_line_window_byte_budget`（`:6927`）。**残留**：FIFO 面 `read_file_cancellable` 仍 `read_to_end` 无帽（`:618-635`）——见 N3 |
| TL-6 | `ls` 输出无序 | **已修复** | `names.sort()`（`:1119`）；用例 `test_ls_sorted_lexicographic`（`:6607`） |
| TL-7 | grep 丢弃单文件错误成因 | **已修复** | Err 臂 push `format!("{}: {err}", …)`（`:1471-1477`）、walker 臂同形（`:1444-1451`）；用例 `test_grep_unreadable_file_skipped_not_fatal`（`:6336`）断言 `mem: ` 与 `(unreadable)` 并存 |
| TL-8 | 文件工具符号链接边界不对称（词法检查后直接跟随） | **已修复** | 新 `checked_path_in_bounds`（`:280-305`）+ `resolve_for_boundary`（`:208-278`，含 dangling-link 追链与 hop 上限），read/ls/edit/write/apply_patch 全改用（`:948,1106,1985,2119,2213`）；用例 `test_file_tool_symlink_target_sandbox_rechecked`（`:6629`）、`test_write_dangling_symlink_target_boundary`（`:6771`）、`test_file_tools_keep_lexical_path_for_rules_and_hooks`（`:6827`）、`test_default_mode_dangling_symlink_write_unchanged`（`:6903`） |
| TL-9 | 状态类文件工具忽略 `Ask` 判定 | **已修复（已入合约 + 用例）** | `gate_permission` 注释明确 deny-only 立场（`:306-323`，`Ask` 直接放行）；用例 `test_state_tools_ask_verdict_proceeds`（`:6722`）同时钉住 edit 放行、bash 同策略 park |
| TL-10 | 图片 meta 绕过 033 sanitize chokepoint | **已修复** | `image_meta_line` 构造点过 `shadow_sanitize::sanitize_trusted_content`（`image.rs:139-165`）；用例 `test_image_meta_line_trusted_sanitized`（`:6994`）；orchestrator 图片 early-return 仍在（`tools/orchestrator.rs:604-651`）但已非未清洗串 |

## 2. 本轮新发现

### N1（P3）`web_search` 多结果渲染缺「条目间单空行」，与 156 精确形状漂移

`render_search_rows` 在条目之间只 `out.push('\n')` 一次：

```rust
// tooling/mod.rs:3183-3193
for (index, row) in rows.iter().enumerate() {
    if index > 0 { out.push('\n'); }
    let _ = writeln!(out, "{}. {}", index + 1, row.title);
    let _ = writeln!(out, "  {}", row.url);
    let _ = write!(out, "  {}", row.snippet);   // 无行尾
}
```

上一条的 snippet 行与下一条的序号行之间只有**一个** `\n`，即两条结果相邻成行，没有空行。合约 156 明文要求「条目间单空行」（`specs/shadow-156-m4-web-search-fetch-tools.spec.md:100`），代码注释 `mod.rs:3182` 也自称「one blank line between entries」，实现与之矛盾。现有适配器用例都只喂单条结果（`:9164,9205,9789`），多条面从未被钉住。**建议**：`push_str("\n\n")`（或条目渲染改为前置换行两次），并补一条两条有效结果的精确形状用例。

### N2（P3）`glob` 无源头累积止损，大树 `**` 下结果 Vec 无界

`glob_walk` 把所有命中行收集进 `Vec<String>` 后排序、join，全程无任何 cap：

```rust
// tooling/mod.rs:1871
let mut lines: Vec<String> = Vec::new();
...
// tooling/mod.rs:1922-1924
lines.sort();
let mut out = lines.join("\n");
```

grep 因 157 的「OOM 前科」有全树累计止损（`remaining`，`:1242`），glob 是同一 ignore walker 的姊妹工具却无同族帽。编排层 spill 只在工具**返回之后**发生，工具内部累积（尤其 `**` 遍历整仓）在超时前不受 `SINGLE_RESULT_LIMIT_CHARS` 约束；`glob` 走 `spawn_blocking`（`:1734`），per-call 超时丢弃 future 后该 blocking walk 仍继续跑并继续累积。**建议**：给 `glob_walk` 加与 grep 同族的累计止损（复用 `SINGLE_RESULT_LIMIT_CHARS` 与 `TRUNCATION_NOTE`），或据实把「glob 不设帽」写进 218 并说明理由。

### N3（P3）FIFO 读取面（`read`）无字节帽，写者无穷时内存无界

`read_text_bounded` 对非字符/块设备（FIFO 等）走 `read_file_cancellable`，后者在专用线程里 `read_to_end` 进 `Vec`，**无任何量纲上限**：

```rust
// tooling/mod.rs:618-627
let _reader = std::thread::spawn(move || {
    let result = (|| -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::OpenOptions::new().read(true).open(&reader_path)?;
        let mut out = Vec::new();
        file.read_to_end(&mut out)?;   // 无 cap
        Ok(out)
    })();
    ...
});
```

注释（`:754-770`）自认「bounded by its writer」——但写者可以无界。`read <fifo>` 且后台进程持续写入时，内存随写者输出线性增长，直到工具超时丢 future 才由 `Unblock`（`:604-616`）打开 FIFO 结束读取；而 `Unblock` 仅在**没有其他写者**时才能让 reader 见 EOF，多写者场景下专用线程可能永久泄漏。旧 TL-5 已拒绝字符/块设备，FIFO 面是同类问题的残缺。**建议**：在专用线程内按 `MAX_TEXT_READ_BYTES` 有界读（`Read::take(budget)`），超帽即截断/报错；或把 FIFO 面收敛为拒绝（图片面已拒非普通文件）。

### N4（P4）`arg()` 硬编码 `tool: "?"`，模型可见工具名为 `?`

```rust
// tooling/mod.rs:156-162
fn arg<'a>(args: &'a serde_json::Value, key: &str) -> Result<&'a str, ToolError> {
    args.get(key).and_then(serde_json::Value::as_str)
        .ok_or_else(|| ToolError::InvalidArguments {
            tool: "?".to_owned(),      // ← 真实工具名丢失
            detail: format!("missing string `{key}`"),
        })
}
```

`ToolError::InvalidArguments` 的 Display 为 `invalid arguments for tool {tool}: {detail}`（`tools/mod.rs:93`），orchestrator 在 Err 臂直接 `error.to_string()` 送模型（`tools/orchestrator.rs:714`），于是缺参时模型看到的是 `invalid arguments for tool ?: missing string `path``。read/grep/glob/edit/write/apply_patch/bash/ssh/web_*/task 均经此 helper。**建议**：`arg` 增 `tool: &str` 形参（调用点已各自知道工具名），或在 orchestrator 侧按 `call.tool_name` 覆写 `ToolError::tool`。

### N5（P4）Minimal 剖面 edit/write 的 hint 丢失「先 read」前置条件

`edit`/`write` 的完整描述携带强制前置条件（`mod.rs:1976`、`:2108`），但 Minimal 下被单行 hint 顶替：

```rust
// search_hint.rs:66-74
impl SearchHint for EditTool  { fn search_hint ... "Replace an exact string occurrence in a file." }
impl SearchHint for WriteTool { fn search_hint ... "Write content to a file, overwriting it." }
```

Minimal 六件套含 edit/write（`search_hint.rs:193-200`），模型在工具表里看不到「先读」要求，直到首次调用被 `check_write` 拒绝（`read_state.rs:72` `File has not been read yet. Read it first before writing to it.`）才得知。206 要求 hint「语义完整可独立阅读」（spec 206 禁止做段）。**建议**：hint 补一句前置（如 `Replace an exact string occurrence in a file (read it first).`），并加一条「hint 覆盖工具强制前置」的守卫测试。

### N6（P4）grep 尾注不计入剩余预算，可与近满命中叠加触发 spill

命中按 `line.chars().count() + 16` 从共享 `remaining` 扣除（`:1242`），但 TRUNCATION_NOTE（`:1592-1595`）与跳过尾注（`:1596-1615`，上限 `cap/4 = 12500` 字符）是**追加**在 `out` 之后、不参与扣减。`+16` 的 over-count 通常留有 headroom（`test_grep_output_budget_via_existing_pipeline` 仅断言 `< limit + 2000`），但少数长命中行（如 10 行 × ~4980 字符）可使实际 `out` 逼近 50000，此时尾注可把结果推过 `SINGLE_RESULT_LIMIT_CHARS`，触发编排层 spill，与 157「源头钉在限额内、零 spill」的决策（spec 157:33-34,294-296）出现边界漂移。**建议**：把尾注字符并入同一预算（渲染尾注前先扣额度），或明确把「note 不占预算」写进 157。

### N7（P4）grep 单文件中途出错时丢弃已收集的部分命中

`sink.hits` 在文件搜索成功后才回写 `outcome.out`；若 `search_path` 返回 Err（读错误中途发生），Err 臂直接 `continue`，此前 `sink` 里的命中一并丢弃：

```rust
// tooling/mod.rs:1463,1471-1477
let mut sink = GrepSink::new(cancel, &mut remaining);
let search_result = searcher.search_path(&matcher, entry.path(), &mut sink);
if let Err(err) = search_result {
    outcome.skipped.push((format!("{}: {err}", …), GrepSkipReason::Unreadable));
    continue;   // sink.hits 被 drop
}
```

ripgrep 语义是「报错前已命中照常输出」。概率低（需同一文件先命中后读错），但属行为缺口。**建议**：Err 臂先回写 `sink.hits` 再 push skip。

### N8（P4）`probe_dimensions` 头部窗口太短，常见 JPEG 探测失败

```rust
// image.rs:78-86
let head = base64_data.get(..88)                       // 88 base64 ≈ 66 原始字节
    .and_then(|h| base64::...decode(h).ok());
... ImageReader::new(...).with_guessed_format()?.into_dimensions()
```

PNG 的 IHDR（offset 16）与 WebP 的 VP8X（offset 12..30）在 66 字节内，JPEG 的 SOF 常位于带 EXIF 的 APP1（可数 KB）之后，超出窗口 → 探测失败 → ctx 估算回落常数（181 允许回落，spec 181:131「无尺寸回落保守常数」）。当前只有 PNG 用例（`agent/mod.rs:1925`），JPEG/WebP 无覆盖。这非合约违反，但让「上传面解析 header」对最常见的照片格式失效。**建议**：JPEG 分支扫描到 SOF（或在无限制时多读一段头），并补 JPEG/WebP 用例。

### N9（P4）图片先全量 decode 再套像素帽，解码分配仅默认 512 MiB 兜底

```rust
// image.rs:94
let mut decoded = match image::load_from_memory(bytes) { … };
...
// image.rs:104-109 像素帽在 decode 之后才生效
let scale = f64::from(MAX_PIXELS_PER_SIDE) / f64::from(original_w.max(original_h).max(1));
if scale < 1.0 { decoded = decoded.resize_exact(…); }
```

`MAX_PIXELS_PER_SIDE`（2000）只约束输出，解码期分配由 `image` 的 `ImageReader` 默认 `Limits` 兜底：width/height 默认**无上限**，`max_alloc` 默认 512 MiB（非严格，部分解码器可忽略）。即压缩炸弹（小体积、超大尺寸）在 64 MiB 源帽之内仍可能触发数百 MiB 的瞬时分配；`decode()` 会在 `limits.reserve(decoder.total_bytes())`（image 0.25.10 `io/image_reader_type.rs:319`）处按 max_alloc 提前失败，故**有界非无界**，但不以像素帽为界。**建议**：改用 `ImageReader::with_guessed_format()?.limits(Limits{ max_image_width: Some(2000), max_image_height: Some(2000), max_alloc: Some(…较小值) }).decode()`，让解码在源头按像素帽失败。

## 3. 性能优化建议（工具执行、子进程、IO、正则/glob、分配）

- `line_diff_counts`（`mod.rs:86-113`）对每次 edit 的最坏分配是 `LINE_DIFF_LCS_CELL_CAP = 16_777_216` 个 `u32`（64 MiB）；超出即退化为 `bag_diff_counts`。常规编辑远低，但一次超长 `old_string`/`new_string` 会先分配 64 MiB 再算。可考虑更低的上限或 `O(min(n,m))` 的滚动数组，避免尖峰。
- `resolve_for_boundary`（`:208-278`）+ 沙箱复检在**沙箱模式每次文件工具调用**都跑（`checked_path_in_bounds:280-305`），最多 16 次 `read_link`/`canonicalize` 组合 syscall。语义正确，但热路径成本存在；默认（无沙箱）模式已短路为 0，可接受。
- `binary_read_fact`（`:718-752`）在 `read_to_string` 已读完整文件（≤64 MiB）并因非法 UTF-8 失败后，再 `std::fs::read` 读**第二次**只为拿字节数。可在首次读时保留长度（改走 `read` + `from_utf8`），省一次全量 IO。
- grep 命中先存 `GrepHit{String}` 再 `writeln!` 进 `outcome.out`（`:1190,1503-1512`），存在一次逐行 String 分配+拷贝；预算下界已受控，可忽略。
- `read_line_window_sync` 用 `BufReader` 默认 8 KiB 逐行推进，超大 `offset` 是 O(offset) 但内存有界；可接受。

## 4. 易用性优化建议（工具描述、错误信息、搜索提示）

- N1（web_search 空行）直接改善多结果可读性。
- N4（`tool ?`）是模型可见的错误文案缺陷，修一次收益覆盖全部工具。
- N5（Minimal hint 前置条件）避免极简剖面下模型「先撞墙再学」。
- `read` 超帽错误已引导用 `offset`/`limit`（`:768-771`），良好；可在消息里带上文件实际字节数，便于模型判断窗口大小。
- grep 的 `include` 非数组/非字符串、pattern 含换行都有可读的分类错误（`:1627-1655,1274-1298`）；`glob` 空 pattern、非法 glob 同理（`:1700-1710,1745-1756`）——保持。
- `apply_patch` 的「line not found / context mismatch」信息清晰（`:2380-2428`）；`split_file_lines` 已消除 CRLF 噪声。

## 5. 稳定性优化建议（截止阀、资源上限、超时、沙箱边界、平台差异）

- N2（glob 无帽）与 N3（FIFO 无帽）是仅有的两处「源头上限缺失」，优先补。
- N6（尾注越界 spill）、N7（部分命中丢失）为边界一致性。
- N9（解码分配）把资源上界从「默认 512 MiB」收紧到显式像素帽，避免压缩炸弹的瞬时高水位。
- 沙箱边界：`checked_path_in_bounds` 与 232 的 `CoreSandboxGate::check_path`（`shadow-sandbox/src/lib.rs:729-750`，附加根用 `path_within` 词法判定）组合正确；但附加根与符号链接的交互（附加根未 canonicalize、复检用 resolved 目标对词法根）本轮只做静态推断，未构造隔离环境实证——**待核实**：附加根为 symlink 时，resolved 目标是否仍被附加根集合接纳。
- 平台门控齐全：`read_file_cancellable` unix/非 unix 双实现（`:591,637`）、字符/块设备拒绝包在 `#[cfg(unix)]`（`:759-780`）、`ProcessGroupGuard` 与 `local_shell` 的 windows 分支（`:2995-3060`）、`glob` 分隔符按 `std::path::is_separator` 折叠（`:1765-1804,1898-1902`）。

## 6. 通过的检查项

- **单源纪律**：`sanitize_external` 委托 `shadow_sanitize::sanitize_for_model_context`（`mod.rs:324-336`）；`CHILD_OUTPUT_CAP_BYTES` / `CHILD_OUTPUT_TRUNCATION_MARKER` 直接 re-export `shadow-protocol`（`:350,356`）；`collect_child_output` 是唯一子进程收集路径（`:464`）；`strip_session_env` 单一 env 剥离点（`:420`，sandbox `run_with_timeout` 同源）；图片全部决策单源在 `image.rs`；路径包含判定单源 `shadow-protocol::pathing`（`shadow-sandbox/src/lib.rs:290-305,729-750`）。
- **无 `unwrap()` / `todo!()` / `unimplemented!()`**：生产段（1–3813）仅有带 reason 的 `expect`——`:512,530`（`stdout/stderr live`，由 `is_some()` 守卫）、`:1510,1513,1596,1615`（`writeln!` 到 `String` 不可能失败）。
- **无 lint 放宽**：`mod.rs`/`image.rs`/`search_hint.rs` 均无 `#![allow]` / `#![expect]` / item 级 `#[allow]`。
- **平台门控**：见 §5 末条，unix / windows 分支齐全且语义分明。
- **注册序与提示面**：`test_builtin_tools_registered_in_order` / `test_registration_order_stable`（`:5543,5569`）钉住 15 件内建序；`search_hint.rs:184-232` 穷举校验 hint 非空单行且名字集等于注册表；`SearchHintTool` 保留全部编排属性（`search_hint.rs:257-283` 用例断言 `outer_timeout_arg` / `is_concurrency_safe` 存活）。
- **权限/边界**：所有文件工具先 `checked_path_in_bounds`；状态类工具过 `gate_permission`（032/052）；ssh「先校验后拨号」、沙箱激活拒绝、失败驱逐缓存（`:2497-2631,2651-2660`）；bash 前缀在 gate 之后拼接、沙箱内执行（`:2860-2900`）。

## 7. 建议优先级

1. **N3**：FIFO 读取加字节帽（唯一可能在工具超时前把内存推向无界的读取面，且旧 TL-5 的残缺）。
2. **N2**：glob 源头累积止损（与 grep 157 帽对齐，防大树 OOM 同型）。
3. **N1**：web_search 条目间补空行（156 明文精确形状，有明确修复点）。
4. **N6 / N7**：grep 尾注预算与部分命中的边界一致性。
5. **N4 / N5**：错误文案 `tool ?` 与 Minimal hint 前置条件（模型可见面易用性）。
6. **N9 / N8**：图片解码显式 limits 与 JPEG 尺寸探测窗口（资源与估算精度，非合约违反）。

**覆盖边界**：本轮读遍 `tooling/` 生产段、`image.rs`、`search_hint.rs` 全量，并核对 `tools/mod.rs`（预算常量、spill、read_state 接线）、`tools/orchestrator.rs`（sanitize chokepoint、image reference、聚合预算）、`shadow-sandbox`（`check_path`、232 附加根）、`shadow-protocol::pathing`、`shadow-sanitize`（边界与幂等）。未覆盖：`tooling/tasks*`、`tools/` 编排主体与 `agent` 循环、真实 SSH/HTTP 上游、隔离沙箱 e2e。所有结论均以当前 HEAD `3cbe79e` 静态代码为据；标「待核实」处未做运行时实证。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：tooling 面的合约设计（157/218 内核语义、181 图片管线、156 web 工具、206 Minimal 面、122/127/133 子进程帽与期限）均已落地；差距一半来自「PRD §6.7 承诺、却无任何合约立约」的 v1 能力面（流式工具输出、按需/延迟工具、绝对上限），一半是四条实现级残缺（glob 无源头止损、图片探测/解码资源界、web_search 空行形状、Minimal hint 前置条件）。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `doc/hld.md:58`（§1.3） | `tooling/` 承载工具实现（含 image 输入） | 已落 `tooling/{mod,image,search_hint,tasks}.rs` | 已实现 | `crates/shadow-core/src/tooling/mod.rs:1-22`；`tooling/image.rs:1`；`tooling/search_hint.rs:1` |
| `specs/shadow-157-m4-grep-ripgrep-kernel.spec.md:20-105` | grep 内核（ignore walker + grep-regex）、全树累计止损、跳过尾注、CRLF 锚点 | 全部落地（N6/N7 为边界残留） | 已实现 | `tooling/mod.rs:1242`（共享 `remaining` 扣减）；`:7189`（锚点表）；`:1592-1615`（尾注） |
| `specs/shadow-218-glob-ignore-semantics.spec.md:25-46` | glob 同款 walker/globset、字面直查、字典序、深度上限 | 全部落地 | 已实现 | `tooling/mod.rs:1871`、`:1922-1924`（排序）、`:1700-1756`（字面/空模式） |
| `specs/shadow-157-m4-grep-ripgrep-kernel.spec.md:87-89`（止损先例） | grep 有全树累计止损，glob 为同 walker 姊妹 | glob 无同族帽，`Vec<String>` 无界（报告 N2） | 部分实现 | `tooling/mod.rs:1871,1922-1924` vs `:1242` |
| `specs/shadow-181-m5-image-input-pipeline.spec.md:29-153` | read 图片分支 + 三级防线 + wire v8 + 上传 + 渲染 + 审计 + ctx 计量 | 全链落地 | 已实现 | `tools/orchestrator.rs:603-660`（Image 投影）；`tooling/image.rs:94-165`；`shadow-server/src/lib.rs:244-290`；`shadow-webui/assets/app.js:456-540`；`shadow-audit/src/lib.rs:116`；`shadow-tui/src/render/mod.rs:601-610` |
| `specs/shadow-181-m5-image-input-pipeline.spec.md:120,131`（尺寸回落） | 上传面解析 header 得宽高，无尺寸回落常数 | 仅 PNG 有用例；JPEG/EXIF 超 66B 窗口探测失败（报告 N8） | 部分实现 | `tooling/image.rs:78-86` |
| `specs/shadow-181-m5-image-input-pipeline.spec.md:90`（三级防线·解码帽） | 解码帽 = image crate 分配预算 | 未显式按像素帽收紧解码分配（报告 N9） | 部分实现 | `tooling/image.rs:94,104-109` |
| `specs/shadow-156-m4-web-search-fetch-tools.spec.md:22-118` | 密钥门控三层装配、反污染边界、web_fetch 行为 | 三入口解析上移 + 注册/挂 target 落地 | 已实现 | `shadow-cli/src/run.rs:1093,3735,3770`；`interactive.rs:575`；`rpc.rs:285` |
| `specs/shadow-156-m4-web-search-fetch-tools.spec.md:98-100` | 每条结果三行、条目间单空行 | 条目间仅一个 `\n`，形状漂移（报告 N1） | 部分实现 | `tooling/mod.rs:3183-3193` vs `specs/shadow-156-m4-web-search-fetch-tools.spec.md:100` |
| `specs/shadow-206-minimal-prompt-and-tools.spec.md:35-45,74` | `search_hint` 单行、六件套收窄、编排属性保留、禁占位 | 全部落地 | 已实现 | `tooling/search_hint.rs:184-201,232-275` |
| `specs/shadow-206-minimal-prompt-and-tools.spec.md:74` | hint 语义完整可独立阅读 | edit/write hint 丢「先 read」前置（报告 N5） | 部分实现 | `tooling/search_hint.rs:66-74` vs `tooling/mod.rs:1976,2108` |
| `specs/shadow-122-m4-subprocess-output-cap-class.spec.md:23-30` / `shadow-127-m4-child-output-cap-drain-semantics.spec.md:38-90` / `shadow-133-m4-tool-deadline-spawn-race-fix.spec.md:32-50` | 子进程 cap 单源、截断后排空、期限权威先于 spawn、hooks/lua 入家族 | 全部落地 | 已实现 | `tooling/mod.rs:340,369,464,517`；`shadow-hooks/src/runner.rs:1017,1029`；`shadow-lua/stdlib/process.rs:108,136` |
| `specs/shadow-164-m4-lua-agents-flags-extension-wiring.spec.md:52-58,116-133` | lua 工具注册经层仲裁、全局入口 | 落地（`LuaGlobal < LuaProject < Mcp`） | 已实现 | `tools/mod.rs:1269-1311`；`shadow-mcp/src/wiring.rs:829`；`shadow-cli/src/run.rs:1827` |
| `doc/prd.md:379`（§6.7.4） | 绝对上限 100K tokens / 400KB | 无独立常量与判定；仅 50K 单结果 + 200K 聚合（聚合严于该值，结构蕴含） | 部分实现 | `tools/mod.rs:1671,1675`（无绝对上限常量） |
| `doc/prd.md:380`（§6.7.4） | 长输出（bash/进程）流式增量给 TUI / SDK | 无流式工具输出面（完成后一次性回填） | 未实现 | `tooling/mod.rs` 无 `on_progress`/accumulator（全仓 grep 零命中） |
| `doc/prd.md:386-387`（§6.7.5） | 按需/延迟加载（`defer_loading`）+ `addedToolNames` 增补 | 无延迟工具机制，builtin 全量常驻 | 未实现 | `tools/mod.rs:43-79`（`ToolDefinition` 无该字段） |
| `doc/prd.md:355`（§6.7.1） | 「`apply_patch / task / todo` 与 MCP/扩展按需激活」 | `builtin_registry` 无条件注册全 15 位 | 文档未回改 | `tooling/mod.rs:31-55` |
| `doc/prd.md:350`（§6.7.1） | 内建 `todo` 工具 | 174 已由 `TaskCreate/Update/Get/List` 接替，PRD 未回改 | 文档未回改 | `tooling/mod.rs:44-48`；`specs/shadow-006-tool-system.spec.md:16` |

**明确 deferred / excluded（非差距）**

| 项 | 设计出处 | 性质 |
| --- | --- | --- |
| web_search / web_fetch | `doc/prd-non-v1-inventory.md:12` | 已被实现消耗（勾销） |
| 结构化 JSON 输出、before/after 上下文行、多模式 OR、sed 替换 | `specs/shadow-157-m4-grep-ripgrep-kernel.spec.md:121-125` | 排除范围 |
| no-ignore / hidden 开关 | `specs/shadow-157-m4-grep-ripgrep-kernel.spec.md:114-119`、`specs/shadow-218-glob-ignore-semantics.spec.md:59-64` | v1 冻结，禁参数 |
| Tavily Extract/Crawl/Research、博查 AI Search/Reranker、图片/视频结果、搜索缓存去重 | `specs/shadow-156-m4-web-search-fetch-tools.spec.md:153-159` | 排除范围 |
| OpenAI Responses API 传输 | `specs/shadow-181-m5-image-input-pipeline.spec.md:187` | 硬红线排除 |
| 向量/embedding/语义检索、SQLite、本地模型 | `doc/prd-non-v1-inventory.md:44-49` | 硬约束（连 roadmap 也不考虑） |
