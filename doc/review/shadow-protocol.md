# 审核报告：shadow-protocol（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前 14 个源文件 + 旧 finding 逐条复核 + 全仓单源旁路扫描；未跑 cargo） |
| crate 规模 | 8015 LOC / 14 源文件（生产段 ~4080 + 测试段 ~3935）；`event.rs` 4244、`http.rs` 1124、`rpc.rs` 694、`question.rs` 505、`lib.rs` 330、`redact.rs` 256、`uri.rs` 158、`session.rs` 147、`platform.rs` 138、`subagent_log.rs` 114、`gitprobe.rs` 107、`pathing.rs` 88、`hashing.rs` 79、`text.rs` 31 |
| 依赖位置 | 依赖图最底层共享真源，被全部其他 crate 消费 |
| 参照合约 | 081/082（http 单源本体）；041（fnv1a/redact 单源）；022（rpc）；034（schema 冻结）；186（platform 家目录单源）；202/203（file:// 单源）；211（subagent run-log）；189（question）；155/184/187/190/192/193/199/204/205/216/217/219/174/180/225/227/232（事件词汇表与版本链） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁（test / clippy / fmt）；未审 shadow-contract 迁移实现细节 |

## 0. 结论摘要

旧报告（2026-09-20）的 7 条 finding **全部已处置**：PT-1（fnv1a 单源）改为「常数针 + 全 workspace 递归扫描」，两份旁路副本已改调 `shadow_protocol::fnv1a`；PT-2（明文截断静默返回 Ok）把 `validate_response_framing` 提到 `read_bounded` 的唯一退出路径；PT-3（`abandoned_stream_indices` 抛弃窗口）补上 `turn_id` 比对；PT-4（`min_session_version` 的 `_ => 1`）改成穷尽臂并有结构测试禁止通配；PT-5/PT-6/PT-7 分别以「删除死面 + 文档写实」「控制字符具名拒绝」「`PROVIDER_CREDENTIAL_LEAVES` 谓词下沉」收口。骨架依旧健康（`type_name` / `min_session_version` 穷尽 match、`skip_serializing_if` 向后兼容、chunk 算术全 `checked_*`）。

本轮新发现 1 条 P2、2 条 P3、3 条 P4。**P2 是版本降级投影的真实缺陷**：`consolidate_deltas_for_version` 在 `header_version < 6` 时**绕过** pass-3 omission，导致 v9+ 词汇（HookFailed、CacheBreakAlert、SkillActivated、…）被写进 pre-v6 头文件，旧读者会 `Corrupt`——这正是 omission pass 存在的唯一目的，且现有测试只覆盖 `header_version >= 8`。其余为：lib.rs 版本链漏记两步（v22→v23、v26→v27）并含一处 off-by-one 文案；platform 单源守卫的检测针比其宣称的窄（漏掉 config 经 `EnvSource` 的 HOME 读）；以及 `MAX_HEAD_BYTES` 未在网络单源路径强制、chunk 帧走查与 redact 递归各有一份重复实现等收尾项。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| PT-1 | 已消除 | fnv1a 单源改为常数针 + 全 workspace 扫描，旁路副本已收编 | `hashing.rs:40-69` |
| PT-2 | 已消除 | 明文截断校验提到两条退出路径 | `http.rs:191-218` |
| PT-3 | 已消除 | 抛弃窗口补 `turn_id` 比对 | `event.rs:1914-1953` |
| PT-4 | 已消除 | `min_session_version` 穷尽臂 + 禁通配测试 | `event.rs:1068-1227, 2826-2846` |
| PT-5 | 已消除 | `CLOSE_REASONS` 删除；format id 已校验；version 文档写实 | `event.rs`、`subagent_log.rs:16-22`、`rollout/subagent_log.rs:80-103` |
| PT-6 | 已消除 | 控制字符请求头具名拒绝 | `http.rs:139-146` |
| PT-7 | 已消除 | `PROVIDER_CREDENTIAL_LEAVES` + 谓词下沉，双消费方改调 | `lib.rs:316-330`、`redact.rs:147-196` |
| **PR-1** | **P2（新）** | `header_version < 6` 时 omission pass 被绕过 → 新词汇写进 pre-v6 文件 | `event.rs:1855-1883` |
| PR-2 | P3（新） | 版本链文档漏记 v22→v23、v26→v27，且 v25→v26 段写「refuses a v27 file」off-by-one | `lib.rs:182-210` |
| PR-3 | P3（新） | platform 单源守卫的针只扫 `var_os`，漏掉 config 经 `EnvSource` 的 `env.get("HOME")` 两份副本 | `platform.rs:81-83`、`config/lib.rs:212-217, 1135-1157` |
| PR-4 | P4（新） | `MAX_HEAD_BYTES` 声明为响应头上限，但单源 `request`/`read_bounded` 从不强制 | `http.rs:30, 191-218` |
| PR-5 | P4（新） | chunked 帧走查与 redact 递归各有第二份实现，存在漂移面 | `http.rs:257 vs 415`、`redact.rs:33 vs 82-83` |
| PR-6 | P4（新） | `HTTPS_DEFAULT_PORT` 的文档描述 `parse_url` 旧行为（已过期） | `http.rs:555-558` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| PT-1 | 041 fnv1a 单源被 skills/config 旁路；守卫文件清单 + `fn fnv1a` 针双重失效 | **已消除**。守卫改为扫描 `crates/**/*.rs` 非测试段、检测针为算法常数 `0xcbf2_9ce4_8422_2325` / `0x0000_0100_0000_01b3`；全仓仅 `hashing.rs` 生产段携带常数（grep 确认）。`config/reload/report.rs:227` 的 `fingerprint` 改为 `shadow_protocol::fnv1a(bytes)`；`instructions/loader.rs:622`、`lua/stdlib/text.rs:116`、`core/subagent/mod.rs:2106` 等全部改调单源 | `hashing.rs:40-69`；`config/reload/report.rs:222-228` |
| PT-2 | 明文路径无响应定界校验，截断 body 静默返回 Ok | **已消除**。`read_bounded` 循环后**无条件**调用 `validate_response_framing(&raw, url)?`（位于干净 EOF 与 `UnexpectedEof` 的共同出口），新增 `test_plaintext_truncation_rejected_on_clean_close` 与 `test_plaintext_truncated_chunked_rejected_on_clean_close` | `http.rs:191-218`、`http.rs:624-690` |
| PT-3 | `abandoned_stream_indices` 抛弃窗口不校验 turn_id | **已消除**。抛弃分支改为 `if let Some((turn_id, run)) = open.take() && turn_id == event.turn_id`；新增 `test_abandoned_stream_indices_cross_turn_retry_keeps_foreign_run` | `event.rs:1934-1953`、`event.rs:2039` |
| PT-4 | `min_session_version` 的 `_ => 1` 关掉编译期护栏 | **已消除**。全部变体逐个/成组列出、无通配（`Self::StreamRetried => 21`、`SkillActivated|SkillToolDenied => 23`、`WorkspaceDirsChanged => 28` 等）；`test_min_session_version_exhaustive_arms` 断言函数体不含 `_ =>` | `event.rs:1068-1227`、`event.rs:2826-2846` |
| PT-5 | `CLOSE_REASONS` 零引用、`DEBUG_CATEGORIES` 仅自测、`SUBAGENT_LOG_FORMAT_ID` 只写不校验 | **已消除（按 025「死面退役」+ 写实纪律）**。`CLOSE_REASONS` 已从 `event.rs`/`lib.rs` 删除（grep 全仓零命中，仅留 `CLOSE_REASON_QUIT/HANGUP` 两个有生产消费的单值）；`DEBUG_CATEGORIES` 文档改为「No runtime consumer matches on this array today … declaration-order face」如实写实现；`rollout/subagent_log.rs:80-103` 读侧新增 `header.format == SUBAGENT_LOG_FORMAT_ID` 校验，`version` 明确降级为 diagnostic label | `event.rs:140-160`、`subagent_log.rs:16-22`、`rollout/subagent_log.rs:80-103` |
| PT-6 | 请求头自管帧键与控制字符一律静默丢弃 | **已消除**。自管帧键保留「单源契约式静默派生」；控制字符改为 `return Err("... header ... contains a control character; refused")`；新增 `test_request_header_control_chars_named_rejected` | `http.rs:131-152`、`http.rs:735-783` |
| PT-7 | `provider.*` 凭据后缀清单在 config 与 execpolicy 各一份 | **已消除**。`PROVIDER_CREDENTIAL_LEAVES` 与 `is_provider_credential_key` 落 `lib.rs` 单源，`execpolicy/security.rs:144`、`config/reload/report.rs:217` 双双改调；`redact.rs:151-196` 加结构守卫禁止私有 `auth_file`/`keyring` 字面量 | `lib.rs:316-330`、`redact.rs:151-196` |

## 2. 本轮新发现

### P2

#### PR-1（P2）`consolidate_deltas_for_version` 在 pre-v6 头文件上绕过 omission pass

**位置**：`crates/shadow-protocol/src/event.rs:1855-1883`

**详细分析**：函数结构为「pass 1 图像降级（`header_version < 8`）→ 若 `header_version >= whole_block_version`（=6）则 filter-return → 否则 pass 2 把整块形态降级为 delta」。真正的 pass-3 omission（`filter(min_session_version() <= header_version)`）**只写在 `header_version >= 6` 的 early-return 分支里**：

```rust
// event.rs:1855-1866
    if header_version >= whole_block_version {
        // Pass 3 (contract 184 F9) — omit kinds the header predates ...
        return merged
            .into_iter()
            .filter(|event| event.kind.min_session_version() <= header_version)
            .collect();
    }
    // Pass 2 — pre-v6 headers additionally downgrade the whole-block kinds
    merged.into_iter().map(|event| { /* ReasoningText→ReasoningDelta, AssistantText→TextDelta */ }).collect()
}
```

因此 `header_version ∈ 1..=5` 时，pass 2 的最后一条 `return` **不带任何 filter**。后果：`HookFailed`(9)、`Compaction{summary:Some}`(7)、`ToolResultRef::Image`(8，pass 1 已转 Inline 除外)、`SubagentUsage`(12)、`CacheBreakAlert`(13)、`SessionTitleSet`/`SessionClosed`(14)、`FileCheckpoint`(15)、`Compaction{mode}`(16)、`LspDiagnosticsInjected`(17)、`StreamRetried`(21)、`ToolCallStarted`(22)、`SkillActivated`/`SkillToolDenied`(23)、`TodoUpdated`(25)、`FileChangeNotice`(26)、`LuaRunReport`(27)、`WorkspaceDirsChanged`(28) 全部原样写入 pre-v6 文件。旧读者遇到这些「其 schema 从未定义」的行就是 `Corrupt`——恰是 omission pass 唯一要防的面。

可达性确认：`shadow-rollout/src/store.rs:1019` 的 append 路径传入的正是 `Self::header_version(&path)?`，而它（`store.rs:2081-2091`）读的是**磁盘头原始 version**（缺失则 `unwrap_or_default()` = 0），文件头在 append 时**永不重写**；`store.rs:997-1003` 的注释本身也以「resume-and-append on a pre-v6 session」为前提。现有测试 `test_append_batch_to_old_header_keeps_old_vocabulary`（`store.rs:6994+`）与 `test_consolidate_for_version_omits_newer_vocabulary`（`event.rs:2778`）分别只覆盖「v5 × 纯 delta」与「v8/v9/v10 × 新词汇」，**没有一条覆盖「pre-v6 × 新词汇」**，缺陷因此长期不可见。

**建议修法**：把 omission filter 提取为独立闭包/函数，让 pass 2 的返回值也走一遍（或在 pass 2 之后统一 `filter`）。等价写法：将 early-return 的 filter 应用到 `merged` 的两个分支。补一条 `consolidate_deltas_for_version(&[HookFailed], 5)` 断言产出为空的测试。

### P3

#### PR-2（P3）版本链文档漏记 v22→v23、v26→v27，且 v25→v26 段 off-by-one

**位置**：`crates/shadow-protocol/src/lib.rs:176-220`

**详细分析**：`CURRENT_SESSION_VERSION` 的 doc block 自述「逐版本记录」，但相邻两步缺失：

- `lib.rs:182` 从 `v21 -> v22 (contract 219)` 直接跳到 `v23 -> v24 (contract 180)`，**缺 `v22 -> v23`**——即 contract 217 的 `skill_activated` / `skill_tool_denied`（`event.rs` 的 `min_session_version` 明确给这两变体返回 23）。
- `lib.rs:201-210` 的 `v25 -> v26 (contract 225)` 之后直接是 `v27 -> v28 (contract 232)`，**缺 `v26 -> v27`**——即 contract 227 的 `lua_run_report`（`min_session_version` 返回 27，且 `lib.rs:235` 定义了 `SESSION_VERSION_LUA_RUN_REPORT: u32 = 27`）。
- 同段 `lib.rs:208` 写「an older reader refuses a **v27** file as version-too-new」，但该段描述的是 v25→v26，应为 **v26**（off-by-one 复制粘贴）。

`shadow-contract/src/migration.rs:274-337` 与 `versioning.rs:562-657` 两个 step **都有**登记，说明缺陷仅在协议侧这份「权威记账」文档，属文档-实现不同步。

**建议修法**：补写 v22→v23、v26→v27 两段，并把 `lib.rs:208` 的 `v27` 改为 `v26`；`v24->v25` 段与 `v25->v26` 段之间补空行。可考虑加一条与 `shadow-contract` 迁移表的交叉断言测试，防止未来再漏。

#### PR-3（P3）platform 单源守卫的检测针过窄，漏掉 config 的 `EnvSource` HOME 读

**位置**：`crates/shadow-protocol/src/platform.rs:81-83`；副本 `crates/shadow-config/src/lib.rs:212-217, 1135-1157`

**详细分析**：守卫 `no_local_home_reads_outside_the_single_source` 宣称「no non-test src file outside the allowlist may read `HOME` / `USERPROFILE` directly」，但检测针是精确字符串：

```rust
// platform.rs:81-82
let hits_local_read = non_test.contains("var_os(\"HOME\")")
    || non_test.contains("var_os(\"USERPROFILE\")");
```

而 `shadow-config` 的家目录解析经其可注入的 `EnvSource` 抽象，生产实装 `SystemEnv::get` 用 `std::env::var(name)`（`config/lib.rs:132-134`），因此 `platform_global_config`（`config/lib.rs:1135-1157` 双 `#[cfg]` 孪生）与 `Config::home_dir`（`config/lib.rs:212-217`）里的 `env.get("HOME")` / `env.get("USERPROFILE")` **不被针命中**。这形成三份同一机制的副本：`platform::home_dir`（进程 env）、`platform_global_config`（EnvSource env，`config/lib.rs:490` 的 `Loader::system()` 生产使用）、以及 `platform_global_config_path`（`config/lib.rs:1170-1172` 又改回 `platform::home_dir()`）。三者的平台 split（HOME/USERPROFILE）与「空值视为未设置」纪律各自维护。

`platform.rs:4-8` 的模块头确实提到「the config face documented for its own copy」，故 config 留存 EnvSource 副本**可能**是被允许的例外——但守卫的措辞与检测范围不匹配，无法对这类 `var()`/`env.get()` 读施加约束。**合约解释待核实**（186 是否允许 `EnvSource` 分支绕开单源）。

**建议修法**：把针扩为 `var("HOME")` / `var("USERPROFILE")` / `.get("HOME")` / `.get("USERPROFILE")` 的族，或在 `platform.rs` 提供 `home_from_env(&dyn EnvSource)` 供注入式面复用同一 split + 空值 discipline；若确为允许例外，则在守卫里把 config 显式加白并写明理由。

### P4

#### PR-4（P4）`MAX_HEAD_BYTES` 声明为响应头上限，但网络单源路径不强制

**位置**：`crates/shadow-protocol/src/http.rs:30, 191-218`

**详细分析**：`MAX_HEAD_BYTES` 的文档写「Upper bound on one HTTP response head (64 KiB), same rationale」，且被 `shadow-mcp/src/transport.rs:1374` 的 SSE 行读路径真正使用。但单源同步 `request`/`read_bounded` 只对「头 + body」合计有 `MAX_BODY_BYTES`(16 MiB) 上限（`http.rs:214`），**从不单独校验响应头**。一个发送 16 MiB 头的服务器会被接受。这与文档措辞不符。

**建议修法**：`read_bounded` 读到完整 `\r\n\r\n` 后即可校验头长 ≤ `MAX_HEAD_BYTES`（或把该常量从 http 路径真正接上），否则修正文档说「头仅受 16 MiB 总上限约束」。

#### PR-5（P4）chunked 帧走查与 redact 递归各存在第二份实现

**位置**：`crates/shadow-protocol/src/http.rs:257`（`chunked_body_terminated`）vs `http.rs:415`（`decode_chunked`）；`crates/shadow-protocol/src/redact.rs:33`（`redact_impl`）vs `redact.rs:82-83`（`strip_sensitive_leaves::walk`）

**详细分析**：两块都是「同一机制的第二个实现」，与 041/081 反复退役的形态同族。（a）`validate_response_framing` 用 `chunked_body_terminated` 独立走一遍 chunk 帧，`parse_http_response` 又用 `decode_chunked` 走一遍；两者对 `;` 扩展、CRLF、size 进制的规则虽当前一致，但任一处改动都可能只改一边。（b）`strip_sensitive_leaves` 的 `walk` 与 `redact_impl` 结构几乎相同，模块文档自称「Same traversal and case discipline as [`redact_tree`]」，却是独立实现。

**建议修法**：chunk 走查抽为单个 `chunk_frames()` 迭代器两侧共用；redact 侧把 `strip` 表达为 `redact_tree` 的一个「删除而非替换」策略参数。低优先，但属「守卫文外漂移面」。

#### PR-6（P4）`HTTPS_DEFAULT_PORT` 文档描述的是 `parse_url` 旧行为

**位置**：`crates/shadow-protocol/src/http.rs:555-558`

**详细分析**：文档写「[`parse_url`] keeps the scheme-agnostic port default at 80; … so the caller applies this override」。但 `parse_url` 现已 `parse_url_with_scheme_default(url, parse_url_scheme(url)?)`（`http.rs:439-441`），https 缺省端口就是 443，不再需要「caller override」。文案过期。

**建议修法**：更新为「https 默认 443 由 `parse_url` 经 scheme 直出」并说明显式 `:80` 保持 80。

## 3. 性能优化建议

1. **`consolidate_deltas` 对整批事件深拷贝**（`event.rs:1624-1740`）：函数签名取 `&[Event]`，对每个事件 `event.clone()`，包括图像 `ToolResultRef::Image.data`（base64，可达数 MB）与整块文本。持久化边界每批一次，图像会话下是一次显著的整块复制。建议增加 `consolidate_deltas_owned(events: Vec<Event>) -> Vec<Event>` 或让 store 传入 owned Vec，pass-through 分支直接 `move` 而非 `clone`。证据：`event.rs:1677, 1706, 1731`。
2. **`redact_impl` 每个节点 `path.join(".")` 分配**（`redact.rs:39`）：对大 tool 参数树，每键一次 O(depth) 字符串拼接 + `to_ascii_lowercase()`（`redact.rs:69`）。可在遍历时携带预拼前缀（`String` 追加/截断）复用缓冲，避免每节点新串。
3. **`subagent_record_key` 每次投递重序列化 kind**（`event.rs:96-116`）：文档已如实记档「2-3 recomputations per record per turn」为 accepted cost，但三个投递面对同一记录会各算一遍；若投递层能缓存 key（不入 wire），可省。属已权衡项，列出备查。
4. **`read_bounded` 无预分配**（`http.rs:192`）：`Vec::new()` 逐块增长，16 MiB 上限下会多次 realloc。可在解析出 head 的 `Content-Length` 后 `reserve`，或初始 `with_capacity` 一个合理值。

## 4. 易用性优化建议

1. **HTTP 错误是 `Result<_, String>`**（`http.rs:74-84, 343-350`）：调用方（mcp/hooks/lua）只能字符串匹配错误族，难做分类重试。建议加一个 `HttpError` 枚举（Resolve/Connect/Timeout/Framing/Truncated/Tls），`Display` 保留现有文本，消费方按 variant 决策。
2. **`request` 头参数为 `&[(&str, &str)]`**（`http.rs:74`）：调用方需自行组 Vec；可提供 `Header` newtype 或 builder，便于类型化构造与文档化自管帧键行为。
3. **`is_https_url` 返回 `Result<bool, String>`**（`http.rs:452-456`）：对只想判 scheme 的调用方，bool 语义被 scheme 校验错误复杂化；可拆为 `scheme_of(url) -> Result<Scheme>` + `is_https` 便捷判定。
4. **`parse_http_response` 不校验状态行 HTTP 版本/原因短语**（`http.rs:351-359`）：仅取第二个空白分隔 token；遇到 `HTTP/9` 或缺 reason 的畸形行仍返回 Ok。建议至少校验 `HTTP/1.x` 前缀。
5. **`count_phrase(count, singular, plural)` 需调用方同时传单复数**（`text.rs:12-18`）：由 `definition/results` 这类不规则复数证明必要，但常见情形重复。可在调用侧提供 `count_phrase_s(count, "error")` 便捷函数（`s` 规则）。

## 5. 稳定性优化建议

1. **优先修 PR-1**：这是本 crate 唯一会导致「旧读者 Corrupt」的实际缺陷，且现无测试覆盖 pre-v6 × 新词汇组合；修复即回归测试。
2. **`min_session_version` 护栏的实际强度**：`test_min_session_version_exhaustive_arms`（`event.rs:2826-2846`）只禁止 `_ =>` 字面量；新增变体若被直接塞进末尾 v1 复合臂（`event.rs:1212-1227`），编译器与测试都不会红。文档（`event.rs:1062-1067`）称「fails to compile until its vocabulary version is declared」，措辞强于机制。建议改文档为「必须落笔声明（可为 v1 组）」，或把 v1 组拆成逐个变体臂以真正强制。属护栏措辞与实现一致性问题。
3. **`parse_url` 对空 authority / userinfo 无拒绝**（`http.rs:463-508`）：`http:///path` 得 host=""，随后 connect 失败为运行期字符串错误而非分类的 URL 错误；`http://user@host/x` 会把 `user@host` 当主机名。建议在 scheme 解析处拒绝空 authority 与含 `@` 的 authority（或明确支持 userinfo）。
4. **`file_url` 只编码 ` #%?` 与空格**（`uri.rs:31-38`）：路径含换行、`"`、`<`、`>` 或非 ASCII 时产出非严格 URI（非 ASCII 已文档化为「passes through」，但控制字符会使 LSP URI 非法）。建议对 ASCII 控制字符一并百分号编码。
5. **`git_repository_root` 用 `.exists()`**（`gitprobe.rs:36`）：跟随符号链接且不区分 `.git` 是文件/目录/坏链接；worktree 断链时当前会继续向上走（行为可接受），但可加 `.symlink_metadata` 判型以更精确。
6. **测试段 `unsafe`（edition 2024 的 `set_var`）**（`platform.rs:117,125,130,134`）：生产段零 `unsafe` 仍成立，但旧报告「零 unsafe」的表述已不再字面成立；已带 `SAFETY` 注释与 `HOME_LOCK`，建议在 crate 文档/审查清单中注明该测试例外，避免后续审查误判。

## 6. 通过的检查项

- **红线核对**：本 crate 纯数据契约 + 单源 HTTP，无 SQLite/嵌入库、无向量/embedding、无 Responses API、无 Ollama/llama.cpp 引用（grep 全 crate 零命中）。
- **代码纪律（生产段）**：非测试区零 `unwrap()` / `todo!()` / `unimplemented!()` / `panic!` / `unsafe` / file 级 `#[allow]`（`#[x]` 脚本化扫描 14 文件全部为空）；`unsafe` 仅出现在 `platform.rs` 测试段的 `set_var`（edition 2024 要求，带 SAFETY + 锁）。
- **零内部依赖**：`Cargo.toml` 仅 serde/serde_json/thiserror/chrono/uuid + rustls/webpki-roots；无 `shadow-*` 依赖。`rustls` 仅 `http.rs` 引用，`gitprobe`/`hashing`/`text`/`uri`/`redact`/`session` 纯数据类型。
- **单源纪律（fnv1a）**：常数针 + 全 workspace 递归扫描成立；副本全清（grep `0xcbf2_9ce4_8422_2325` 仅 `hashing.rs`）。
- **单源纪律（HTTP 解析 / TLS 信任面 / 依赖）**：`test_single_http_client_source`（禁 `read_to_end` + head 手劈）、`test_tls_trust_face_single_source`（禁消费方自建 `RootCertStore`/`ClientConfig::builder()`；mcp 的副本位于 `#[cfg(test)]` 段，`transport.rs:1612-1636` 生产臂取单源）、`test_http_consumers_no_new_dependencies`（禁 reqwest）三守卫均在；mcp/hooks/lua 三消费方实调 `shadow_protocol::http::request`（`transport.rs:1541`、`hooks/http.rs:40`、`lua/stdlib/http.rs:148`）。
- **单源纪律（file:// / .git walk / 家目录 / 敏感键）**：`uri.rs` 被 core/lsp 全量委托（`lsp/manager.rs:963`、`core/tools/mod.rs:1787`）；`git_repository_root` 为 `.git` walk 单源（消费方无第二份 walk-up）；`platform::home_dir` 被 mcp/instructions/config/cli 消费；`SENSITIVE_KEYS`(18) + `redact_tree` 被 audit/config/rollout 委托，`PROVIDER_CREDENTIAL_LEAVES` 双消费方改调（详见 PR-3 的残留副本）。
- **向后兼容**：`Event` 无 `deny_unknown_fields`；`origin`/`duration_ms`/`mode`/`pivot_seq`/`width`/`height`/`is_first` 等全 `#[serde(default)]` + `skip_serializing_if`；`question.rs` 结构体层全 `deny_unknown_fields` 并如实记档内标签枚举的 serde 限制（`question.rs:9-20`）。
- **082 硬化**：`decode_chunked` 全 `checked_add`、超 16 位十六进制先行拒绝、大小写不敏感头匹配、表驱动边界族测试齐备（`http.rs:415-470, 895-970`）。
- **版本锚点**：`SESSION_VERSION_RESUME_SURFACE/FILE_CHECKPOINT/TURN_USAGE_DIAGNOSTICS/WORKSPACE_DIRS/LUA_RUN_REPORT/FILE_CHANGE_NOTICE` 与 `CURRENT_SESSION_VERSION=28` 一致；`test_session_version6_registration_and_roundtrip` 与 shadow-contract 迁移表对齐（除 PR-2 的两处文档缺记）。

## 7. 建议优先级

1. **PR-1（P2）**：唯一会造成旧读者 `Corrupt` 的真实缺陷；改动小（把 omission filter 复用到 pass 2 出口）+ 一条回归测试。
2. **PR-2（P3）**：schema 权威文档漏两步 + off-by-one，属长期演进安全网；补文即可，建议配交叉断言。
3. **PR-3（P3）**：单源守卫的检测范围与宣称不符；先核实 186 是否允许 EnvSource 分支，再决定「扩针」还是「加白 + 写实」。
4. **PR-4 / PR-5 / PR-6（P4）**：收尾。PR-4 若认 `MAX_HEAD_BYTES` 为契约常量则应真正接上，否则改文档；PR-5 的两处第二实现是漂移面，低优先；PR-6 纯文案。
5. **性能 / 易用性建议**：`consolidate_deltas` owned 入口（图像大 payload 深拷贝）与 `HttpError` 枚举两项收益最高，可在下一次触碰对应模块时顺手落地。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：HLD §2 会话/审计事件 schema 的实体面已落地且为设计超集（header 八字段、12 类基础事件、`is_audit_event` 投影单源、迁移链），但「审计导出 CLI 形态 `--audit-export <id> [--format jsonl|csv]`」与「`error.message` 脱敏入投影」两项设计**未实现**，且 HLD §2.2 的 `payload` 包裹形状、§2.3 `tool_result.ref` 字段名均为文档未回改；pre-v6 版本降级投影绕过 omission（PR-1）是 §2.5「禁止写旧读者不识别的行」的唯一真实偏离。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| HLD §2.1（hld.md:78-86） | 首行 header 携 `format/version/session_id/created_at/parent_id/model`，路径 `.shadow/sessions/<uuidv7>.jsonl` | `SessionHeader` 含全部字段并新增 `startup_profile`（默认 Full）；session_id 为 uuidv7 | 一致（超集） | `crates/shadow-protocol/src/session.rs:67-81`、`crates/shadow-rollout/src/store.rs:291` |
| HLD §2.2（hld.md:90-92） | 事件基元 `{seq,ts,type,turn_id,payload:{...}}`（`payload` 包裹变体） | `Event{seq,ts,turn_id,kind}` + `EventKind` 内部标签 `#[serde(tag="type")]`，变体字段**扁平**挂在 `type` 旁，无 `payload` 包裹 | 文档未回改 | `crates/shadow-protocol/src/event.rs:30-44, 226`；`docs/protocol/protocol.md:118-130` |
| HLD §2.3（hld.md:98-100） | `turn_started{model,provider}` / `text_delta{index,text}` / `tool_call{call_id,tool_name,arguments}` | 三变体字段逐字一致 | 一致 | `crates/shadow-protocol/src/event.rs:229, 232, 253-257` |
| HLD §2.3（hld.md:101） | `tool_result{call_id,ok,budget_kind,ref}`，`ref` 为内联或 `file://` 落盘路径 | 实现 `{call_id,ok,tool_name?,budget_kind?,reference,duration_ms?}`，字段名 **`ref`→`reference`**，且追加 `tool_name`/`duration_ms` | 文档未回改（字段更名） | `crates/shadow-protocol/src/event.rs:259-281`；`docs/protocol/protocol.md:127` |
| HLD §2.3（hld.md:102-103） | `permission_request{permission_kind,tool,decision}` / `permission_denied{permission_kind,tool,reason}` | 逐字一致（`text` 为 153 追加字段） | 一致 | `crates/shadow-protocol/src/event.rs:291-300, 343-347` |
| HLD §2.3（hld.md:104-109） | `user_prompt{text}` / `compaction{reason,strategy,tokens_before,tokens_after}` / `memory_updated{action,memory_path}` / `subagent_start{agent_name,subagent_id}` / `subagent_stop{subagent_id,ok}` / `error{kind,message}` | 全部存在，字段一致（各带 additive 字段） | 一致 | `crates/shadow-protocol/src/event.rs:354-359, 399-418, 420, 422-445, 484` |
| HLD §2.4（hld.md:113-114） | 审计投影保留 `tool_call/permission_request/permission_denied/user_prompt/error/subagent_*`，丢弃 `text_delta/turn_started`（可留摘要） | `is_audit_event` 为投影集合单源，是设计**超集**（含 `bash_exec`/注入族/`compaction`/dream 等，contract 141/049/160/172/174/180/184/204/217/225/227 演进），显式排除 `tool_result`（049） | 一致（演进超集） | `crates/shadow-protocol/src/event.rs:1312-1407`；`crates/shadow-audit/src/lib.rs:58-66` |
| HLD §2.4（hld.md:115） | 导出前 `error.message` 与 `tool_call.arguments` 敏感键脱敏（替换 `<redacted>`） | `tool_call.arguments` 经 `sanitize_value` 脱敏；但 `project` 的 summary match **无 `EventKind::Error` 臂**，error 记录命中 `_ => String::new()`，message 直接落空（既未脱敏也未保留摘要） | 未实现 / 偏离 | `crates/shadow-audit/src/lib.rs:79-84`（ToolCall 脱敏）、`:79-297`（无 Error 臂）、`:297`（`_ => String::new()`） |
| HLD §2.4（hld.md:116） | 导出格式 JSONL（原样投影）或 CSV 摘要；命令 `--audit-export <session_id> [--format jsonl|csv]` | 实现为 `shadow audit <session_id> [--out <path>]` 子命令，**仅 JSONL**；无 `--format`、无 CSV 分支；flag/子命令命名与设计不符 | 未实现（CSV）/ 文档未回改（命令形态） | `crates/shadow-cli/src/lib.rs:192-199, 1162-1164`；`crates/shadow-cli/src/run.rs:421-440`；`crates/shadow-contract/src/cli.rs:80` |
| HLD §2.5（hld.md:118-121） | header `version` 字段 + 加载时按迁移链 `v(n)→v(n+1)` 逐级升级 | `migrate_session` 单变换 + `CURRENT_SESSION_VERSION = 28`，`shadow-rollout` 双读路径接线 | 一致（实现机制缺口见 shadow-contract 报告 §8 N-1） | `crates/shadow-protocol/src/lib.rs:221`；`crates/shadow-contract/src/migration.rs:471-490` |
| HLD §2.5（hld.md:120-121） | 破坏性变更 `version+1` + 迁移函数，禁止静默替换（对齐 §13.5） | `consolidate_deltas_for_version` 在 `header_version < 6` 时**绕过** pass-3 omission，v9+ 新词汇被写进 pre-v6 文件头（旧读者 `Corrupt`）——PR-1 | 偏离 | `crates/shadow-protocol/src/event.rs:1855-1883` |
| HLD §2.5（hld.md:120）/PRD §13.5（prd.md:894） | 会话格式版本化，加载自动迁移 | `lib.rs` 版本链 doc block 漏记 `v22→v23`、`v26→v27` 且 `lib.rs:208` off-by-one（PR-2），属权威记账文档未回改 | 文档未回改 | `crates/shadow-protocol/src/lib.rs:176-220` |

**明确 deferred / excluded（非差距）**

| 项 | 设计出处 | 定性 |
| --- | --- | --- |
| Python/TypeScript SDK 官方实现 | PRD §11.4（prd.md:801-802）、prd-non-v1-inventory 第 10 项 | 排除项（社区主导）；官方交付=协议规范 + conformance 套件，均已提供，非差距 |
| 向量/embedding 语义检索、SQLite/嵌入式库、本地模型、OpenAI Responses API | PRD §1.3（prd.md:51-61）、prd-non-v1-inventory 三 | 硬约束排除项，本 crate grep 零命中，非差距 |
| SSE/流式 HTTP 之外的传输 | 081 单源边界 | 设计未要求，非差距 |
