# 审核报告：shadow-protocol

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（逐行读码 + 全仓消费点计数 + 跨 crate 单源扫描）+ 机械复现（`/tmp/ptcheck` 以 path 依赖直接调用本 crate 的 `parse_http_response` / `request` / `abandoned_stream_indices`，真实 socket 验证）；另跑 `cargo test -p shadow-protocol`（83 passed）与 `cargo clippy -p shadow-protocol --all-targets`（零警告） |
| crate 规模 | 6060 LOC（生产 3044 + 测试 3016；`event.rs` 3542、`http.rs` 949、`question.rs` 505、`lib.rs` 227、`redact.rs` 219、`uri.rs` 158、`session.rs` 147、`subagent_log.rs` 114、`gitprobe.rs` 107、`hashing.rs` 61、`text.rs` 31） |
| 依赖位置 | 仅 `serde`/`serde_json`/`thiserror`/`chrono`/`uuid` + `rustls`/`webpki-roots`（http 单源例外）；被全部 25 个兄弟 crate 消费 |
| 合约 | 081/082（http 单源本体）+ 001/041（单源纪律）+ 049/191（脱敏、调试面）+ 027/155/181/184/187/190/192/193/199/204/205/211/216（事件词汇表与版本链） |
| 需求追溯 | HLD §2.1–§2.5；REQ-SHADOW 事件契约族 |
| 审核范围 | 全部 11 个源码文件（含全部内联测试）、crate `CLAUDE.md`、spec 081/082 全文（含「边界 / 禁止做」与场景清单）、以及全仓单源旁路扫描（fnv1a / HTTP 解析 / file:// / .git walk / 敏感键清单） |

## 结论

这是全仓最底层的共享真源，**骨架是健康的**：`type_name` 是穷尽 match（新增变体必然编译失败，强制作者落笔）、`min_session_version` / `is_audit_event` / `persists_mid_turn` 三个词汇表谓词各自带跨 crate 断言测试、`Event` 全程 `skip_serializing_if` 做到「旧读者字节不变」、版本链 21 步在 `lib.rs` 有逐版本记账且被 `test_session_version6_registration_and_roundtrip` 钉死、`http.rs` 的 chunk 算术全 `checked_*`（082 的恶意 size 打穿面确实封死）、redaction 遍历与 `SENSITIVE_KEYS` 是全仓唯一一份（audit/config/rollout/ssh 全部 re-export）。

但有三处**「机制存在、守卫失效」**的实质缺陷，都是本系列反复出现的同一形态：

1. **041「fnv1a 单源」在实践上已被旁路**——`shadow-skills` 与 `shadow-config` 各有一份逐字节相同的 FNV-1a 私有实现，而 `hashing.rs` 的单源守卫既不扫这两个文件、其检测针（`"fn fnv1a"`）也匹配不到它们（两份副本都叫 `fingerprint`）。守卫**双重失效**，是「守卫文件清单 + 针形随实现漂移」的教科书案例。
2. **http 单源的响应定界校验只长在 TLS 分支上**——`validate_response_framing` 仅在 `UnexpectedEof`（rustls 严格关流）时运行；明文路径读到干净 EOF 直接放行。实测：声明 `Content-Length: 1000` 却只发 5 字节就关连接的明文服务器，`request()` 返回 **Ok(5 字节 body)**；chunked 在块边界截断同样静默通过。而 mcp / hooks / lua 三消费方走的正是明文路径。
3. **`abandoned_stream_indices` 的「抛弃窗口」不看 turn_id**——文档明写「abandons the streamed fragment run **of its own turn_id**」，实现却抛弃「当前打开的那个 run」。在 187 附录 A #1 处理过的那种 live 交错（父/子 delta 相邻）下，结果是**恰好反过来**：丢弃另一 turn 的合法文本、保留本 turn 被废弃的半截文本。该函数被 resume 前缀重建（`cli/run.rs:756`）与子代理报告预算（`core/subagent/mod.rs:1156`）消费，前者正是缓存前缀律的面。

另有一处结构性隐患：`min_session_version` 用 `_ => 1` 兜底，**新增事件变体不会编译失败**，而是静默被当作 v1 词汇写进任意旧头文件——这正是该机制存在的唯一目的（防旧读者 `Corrupt`）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| PT-1 | **P2** | 041 fnv1a 单源已被 skills/config 旁路；守卫的文件清单与检测针双重失效 | `hashing.rs:40-61`，副本 `skills/manager.rs:112`、`config/reload/report.rs:178` |
| PT-2 | **P2** | 明文路径无响应定界校验 → 声明长度不足/chunk 截断静默返回 Ok（截断的 body） | `http.rs:205`、`http.rs:320`、`http.rs:382` |
| PT-3 | **P2** | `abandoned_stream_indices` 抛弃窗口不校验 turn_id，与文档相反：丢合法文本、留废弃文本 | `event.rs:1511-1543` |
| PT-4 | **P2** | `min_session_version` 的 `_ => 1` 兜底关掉了新增变体的编译期护栏 | `event.rs:868` |
| PT-5 | P3 | `CLOSE_REASONS` 全仓零引用（含测试）；`DEBUG_CATEGORIES` 仅自身测试引用；`SUBAGENT_LOG_FORMAT_ID/VERSION` 只写不校验 | `event.rs:115,85`；`subagent_log.rs:16,22` + `rollout/subagent_log.rs:80-103` |
| PT-6 | P3 | `request` 对「自管帧键」与「含控制字符的头」一律静默丢弃，调用方无从得知 | `http.rs:131-136` |
| PT-7 | P3 | `provider.*` 凭据后缀清单在 config 与 execpolicy 各一份（协议 `SENSITIVE_KEYS` 之外的同类清单） | `config/reload/report.rs:167-172`、`execpolicy/security.rs:129-133` |

## 详细发现

### PT-1（P2）041「fnv1a 单源」已被两个 crate 旁路，且守卫结构上抓不到

`hashing.rs` 的模块文档写着「Every crate that fingerprints a cache prefix or instruction set uses this one implementation, so the algorithm, offset basis and prime cannot drift between copies」，并配了守卫：

```rust
// crates/shadow-protocol/src/hashing.rs:47-58
for rel in [
    "crates/shadow-core/src/agent/mod.rs",
    "crates/shadow-flags/src/registry.rs",
    "crates/shadow-instructions/src/loader.rs",
    "crates/shadow-lua/stdlib/text.rs",
] {
    let source = std::fs::read_to_string(root.join(rel)).expect("source readable");
    let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
    assert!(!non_test.contains("fn fnv1a"), "{rel} must not define its own fnv1a");
}
```

实际存在的旁路副本（全仓扫 `0xcbf2_9ce4_8422_2325` 常数，命中即 FNV-1a 实现）：

| 副本 | 签名 | 是否在守卫清单里 | 是否命中 `"fn fnv1a"` 针 |
| --- | --- | --- | --- |
| `crates/shadow-skills/src/manager.rs:112` | `fn fingerprint(body: &str) -> u64` | ❌ | ❌（叫 `fingerprint`） |
| `crates/shadow-config/src/reload/report.rs:178` | `pub fn fingerprint(bytes: &[u8]) -> u64` | ❌ | ❌（同上，且是 `pub`） |

两份副本当前与 `fnv1a` **逐字节等价**（同一 offset basis `0xcbf2_9ce4_8422_2325`、同一 prime `0x0000_0100_0000_01b3`），所以今天没有活漂移；但 041 的承诺是「algorithm, offset basis and prime cannot drift」，而这两个 crate 恰恰可以漂移而不被任何守卫拦下。`shadow-core` 另有一份**独立**的同型守卫（`core/agent/mod.rs:5176` 的 `!non_test.contains("fn fnv1a")`），同样是「私有清单 + 窄针」，三处守卫彼此不知情。

**建议**：把检测针从 `fn fnv1a` 换成 FNV-1a 的**常数**（`0xcbf2_9ce4_8422_2325`），并改为**全 workspace 递归扫描**（`rust_sources_under` 已有现成实现，见 `event.rs` 的 `test_debug_categories_single_source`），排除 `shadow-protocol/src/hashing.rs` 自身与测试段。这样新增第四份副本（无论叫什么名字）都会红，且不再需要维护文件清单。两份副本改为调用 `shadow_protocol::fnv1a`。

### PT-2（P2）明文路径无响应定界校验：截断的响应被静默当作完整 body

`read_bounded`（`http.rs:183-208`）的收尾是：

```rust
    if saw_unexpected_eof {
        validate_response_framing(&raw, url)?;
    }
    Ok(raw)
```

`saw_unexpected_eof` 只在 `UnexpectedEof` 分支置位（rustls 在 peer 未发 `close_notify` 时的严格关流）。**干净 EOF（`read` 返回 0，即 TCP FIN）不置位**，于是明文路径不做任何定界校验，直接进 `parse_http_response`，而后者对不足的 body 是**宽容截断**：

```rust
// http.rs:320
body_raw[..length.min(body_raw.len())].to_vec()
```

`read_bounded` 的注释为「只在 UnexpectedEof 时校验」给的辩护是「a clean EOF close means the server framed the response by closing, which is the legitimate 'no Content-Length, no chunked' read-to-close family」——这句只覆盖「无 CL、无 chunked」的情形；当响应**声明了** CL 或 chunked 时，干净关闭同样是一次截断，而代码不查。

机械复现（`/tmp/ptcheck`，path 依赖直调单源；三个用例都是「服务器写完即关」的真实 socket）：

```
[plaintext CL-truncated ] Ok(status=200, body="short", body_len=5)      // 声明 Content-Length: 1000，实发 5 字节
[plaintext chunk-truncated] Ok(status=200, body="hello", body_len=5)    // 5\r\nhello\r\n 后即关，无 0\r\n\r\n 终止块
[plaintext CL-complete  ] Ok(status=200, body="hello", body_len=5)
```

同形输入在 TLS 分支（`UnexpectedEof` + `validate_response_framing`）**会**报 `connection closed after 5 of 1000 declared body bytes` / `chunked body truncated`。即：**同一个单源，两条路径对同一截断给出不同结论**，而三消费方（mcp `transport.rs:1043`、hooks `http.rs:40`+`runner.rs:549`、lua `stdlib/http.rs:122`）走的全是明文路径。

`decode_chunked` 侧的宽容是**刻意**的（`http.rs:382` 注释「Consumed exactly to the end without a terminating zero chunk: tolerate a truncated final boundary as-is」），对「纯函数可被喂部分缓冲」的定位合理；问题在于**网络路径把部分缓冲当成了完整响应**——`request()` 明明读到了 EOF，却没有像 TLS 分支那样在把字节交给消费方之前校验一次。

**建议**：把 `validate_response_framing(&raw, url)?` 提到 `read_bounded` 的**两条退出路径**上（干净 EOF 与 UnexpectedEof 都校验）；「无 CL 无 chunked 读到关」本身会被该函数判为 Ok（它只在「声明了 CL 且不足」或「chunked 无终止块」时报错），所以不会误伤 read-to-close 家族。补一条明文截断的回归测试（现有 `test_minimal_http_body_bounded` 只测封顶）。

### PT-3（P2）`abandoned_stream_indices` 的抛弃窗口不校验 turn_id

文档（`event.rs:1496-1509`）写的是：

> a `StreamRetried` supersedes the streamed fragment run **of its own `turn_id`** that immediately precedes it

实现（`event.rs:1511-1543`）里 run 是按 turn_id 分组的，但 StreamRetried 的抛弃分支**不比对**：

```rust
if matches!(event.kind, EventKind::StreamRetried { .. }) {
    if let Some((_, run)) = open.take() {
        abandoned.extend(run);
    }
    continue;
}
```

复现（`/tmp/ptcheck`）：

```
事件：TextDelta(turn-A,"legit ") → TextDelta(sub-1,"child-legit") → StreamRetried(turn-1)
输出：abandoned={1} retained=["parent-partial"]
```

即：**本 turn 被废弃的半截文本被保留，另一 turn 的合法文本被丢弃**，与意图完全相反。可达路径正是 187 附录 A #1 处理过的 live 交错——`consolidate_deltas` 为同一场景专门加了 `head.turn_id == event.turn_id` 的 run 延续条件（`event.rs:1290-1305`），`abandoned_stream_indices` 是同一族的投影却**没有同步加**。

消费方：`cli/run.rs:756`（resume 时的 provider 前缀重建，注释自称「the rebuilt prefix matches the live message store (the cache-prefix law)」）与 `core/subagent/mod.rs:1156`（子代理报告预算计费）、`core/memory/mod.rs:759/1489`（记忆摘要）。前缀重建面出错即前缀与实时 store 分叉，属缓存前缀律。

**建议**：抛弃分支加 `if run_turn_id == event.turn_id`（run 的 turn_id 需要随 `open` 一起带出，当前 `open.take()` 里已有该字段）；补一条「跨 turn 的 StreamRetried 不抛弃前一 turn 文本」的测试，与 `test_abandoned_stream_indices_phase_boundary_anchors_retention` 并列。

### PT-4（P2）`min_session_version` 的 `_ => 1` 关掉了编译期护栏

`EventKind` **不是** `#[non_exhaustive]`，所以穷尽 match 可以把「新增变体必须补臂」变成编译错误。`type_name`（`event.rs:695-739`）正是这么写的——38 个变体逐一列出、无通配，是干净的护栏。但同族的 `min_session_version`（`event.rs:798-881`）以

```rust
            _ => 1,
```

收尾，覆盖了剩下约 24 个变体。后果：作者新增一个 v22 词汇的 kind、忘了加臂，`min_session_version()` 返回 1，`consolidate_deltas_for_version` 的 omission pass 便**不会**拦它，该 kind 会被写进任意旧头文件——正是 184 F9 / 187-F23 建立该机制要防的「旧读者 `Corrupt`」。今天 21 个版本的实际行为都正确（测试逐 kind 钉了 6/7/8/9/10/11/12/13/14/15/16/17/21），缺的是**未来**的那一步。

对照：`is_audit_event`（`event.rs:960-1035`）与 `persists_mid_turn`（`event.rs:1037-1061`）也用 `matches!` 隐式兜底，但它们的兜底方向是**安全**的（新 kind 默认不进审计、子代理来源默认 live-only）；`min_session_version` 的兜底方向是**不安全**的。

**建议**：把 `_ => 1` 展开为逐变体臂（v1 家族可以合并成若干 `Self::A {..} | Self::B {..} => 1` 的组，成本可控），删掉通配；这样新增变体时编译器直接点名。若嫌臂表冗长，至少在 `lib.rs` 加一条「新增变体必须同步 `min_session_version`」的硬性说明并配一条枚举全变体的测试（枚举本身要手写，但比静默兜底强）。

### PT-5（P3）三个「只写不读」的公开面

| 符号 | 全仓引用 | 说明 |
| --- | --- | --- |
| `CLOSE_REASONS`（`event.rs:115`） | **0**（除定义与 `lib.rs` re-export） | `TITLE_SOURCES` 有 3 处消费、`CLOSE_REASONS` 一处都没有——连测试都不枚举它。`CLOSE_REASON_QUIT/HANGUP` 两个**单值**常量有生产消费（`cli/interactive.rs:890,16471`），只有数组面是死的 |
| `DEBUG_CATEGORIES`（`event.rs:85`） | 仅本 crate 的 `test_debug_categories_single_source` | 文档称「tests and consumers enumerate the vocabulary HERE」，实际无外部消费者 |
| `SUBAGENT_LOG_FORMAT_ID` / `SUBAGENT_LOG_VERSION`（`subagent_log.rs:16,22`） | 仅本 crate 的构造器与测试 | 读侧 `rollout::read_run_log`（`rollout/subagent_log.rs:80-103`）只做 `serde_json::from_str::<SubagentLogHeader>`，**既不比对 `format` 也不比对 `version`** |

第三项值得单列：`subagent_log.rs` 的模块文档论证该文件族「deliberately NOT the session-file format … a child run log must never be readable as a forked session — hence its own format id」。实践中这条不变量是靠**字段形状**（`parent_session_id` / `subagent_id` / `agent_name` 是会话头没有的必填字段）而不是靠 format id 成立的；一个 `format: "shadow-session"` 或任意垃圾串的头行照样被读成 `SubagentRunLog`。仓库对这类「声明了但无人执行」的形态一贯要求写实（187-F18 的「requires a v11 writer 无机制」就是先例）。建议：`read_run_log` 补一次 `header.format == SUBAGENT_LOG_FORMAT_ID` 的校验（version 同理），或把文档改写成「靠字段形状区分」并说明 format id 是诊断标签。

按 025 的「死面随退役删除，不留零调用 API」纪律，`CLOSE_REASONS` 建议删除或改为在测试里真正枚举（例如断言 `CLOSE_REASONS` 覆盖所有 `SessionClosed` reason 生产者用到的常量）。

### PT-6（P3）`request` 静默丢弃调用方请求头

`http.rs:131-136`：

```rust
        if is_managed_header(name)
            || name.chars().any(is_ctl_char)
            || value.chars().any(is_ctl_char)
        {
            continue;
        }
```

三类情况（自管帧键、头名含控制字符、头值含控制字符）一律**静默跳过**，调用方拿不到任何反馈。安全上「丢弃」是正确方向（082/081 的红线是别让它们上到 wire），但「静默」让一个拼错 `Content-Length` 的 Lua 脚本以为自己设了头。spec 081 对 lua 面的要求是「脚本重名即**具名拒绝**」——那层拒绝在 lua 桥接侧，单源这一层没有。建议：至少对「自管帧键」保持现状并在文档里明确「静默丢弃是单源契约」，对控制字符则返回 `Err`（这是纯粹的调用方 bug，不是配置分歧）。

### PT-7（P3）`provider.*` 凭据后缀清单的第二份

`config/reload/report.rs:167-172` 与 `execpolicy/security.rs:129-133` 各有一份 `["api_key", "api_key_env", "auth_file", "keyring"]`（后者还有一份 `["api_key", "api_key_env", "base_url"]`）。两者语义都是「provider 凭据类」，且 execpolicy 那份**同时**委托了 `shadow_protocol::SENSITIVE_KEYS`（`security.rs:137-143`），说明作者知道单源在哪——只是这类清单没被 `SENSITIVE_KEYS` 覆盖（`SENSITIVE_KEYS` 是叶子名集合，`api_key_env` / `auth_file` / `keyring` 是 provider 专有类）。属于协议单源**边界之外**的同类清单，建议下沉到 protocol（例如 `PROVIDER_CREDENTIAL_LEAVES`）或至少在两处注释里互相指认。

## 通过的检查项

- **代码纪律**：全 crate 零 `unwrap()` / `todo!()` / `unimplemented!()` / `panic!`（生产段；测试段用 `expect("…")` 带理由）；零 `unsafe`；零 `#[allow]` / `#[expect]`（file 级与 item 级都没有）——`cargo clippy -p shadow-protocol --all-targets` 零警告零错误。
- **零内部依赖**：`Cargo.toml` 无任何 `shadow-*` 依赖；唯一非数据契约依赖是 `rustls` + `webpki-roots`，落在 `http.rs`（081 第三轮修订授权的唯一例外），且未向其他模块扩散（`gitprobe` 纯 `std::fs`、`hashing`/`text`/`uri`/`redact`/`session` 纯数据类型）。
- **版本链记账完整**：`lib.rs` 的 `CURRENT_SESSION_VERSION` 文档逐版本（v6…v21）记录了「什么变体/字段、谁引入、旧文件如何读」；三个锚点常量（`SESSION_VERSION_RESUME_SURFACE=14` / `SESSION_VERSION_FILE_CHECKPOINT=15` / `SESSION_VERSION_TURN_USAGE_DIAGNOSTICS=13`）在 `test_session_version6_registration_and_roundtrip` 里与 21 一同钉死，且各自的**陈旧陷阱**都写进了文档（190 的「header 版本永远是当前版本，只有 pre-migration 值能当闸门」是这类文档的范例）。
- **词汇表谓词的跨 crate 契约**：`is_audit_event` 的集合与 `shadow-audit` 的投影臂有一致性测试（049 侧）；`persists_mid_turn` 是「四个入口模式共用 `SessionStore::append_batch` 单一执行点」的声明源；`min_session_version` 被 `consolidate_deltas_for_version` 的 omission pass 直接消费（184 F9 的「加变体自动扩展降级」设计，除 PT-4 的兜底外成立）。
- **序列化向后兼容**：所有加法字段都 `#[serde(default)]`，可选字段 `skip_serializing_if`，`Event` 无 `deny_unknown_fields`（有意，为旧读者容忍新键）；v6/v15/v17/v19/v11-legacy 五种「旧字节」都有逐字面量测试（`v6_line` / `v15_line` / `v17_line` / `v19_line` / 带 `subagent_id`+`agent_name` 的 v11 usage 行）；冻结样本 `specs/assets/*.v10/v11.jsonl` 有版本号与 kind 序列双重钉死（187-F17：历史证据不许原地重写）。
- **`ToolResultRef` 的 untagged 三形态**：`Inline`（字符串）/ `Spilled`（含 `path` 的对象）/ `Image`（`type:"image"` 判别符 + 必填 `media_type`/`data`）三者在 serde untagged 下按形状可区分，有往返测试；`display_text` 对 image **只输出字节数、绝不带 base64**（181 的「会话 JSONL 是唯一落盘图像面」）。
- **`consolidate_deltas` 的边界规则完整**：同 index 与 index+1 都续 run、跳号/回退切断、`turn_id` 变化切断（187 附录 A #1 的 live 交错）、空 delta 不产生行、整函数幂等（`test_consolidate_idempotent`）、1000 个 delta 塌成 1 行（155 的真实动机场景）。`consolidate_deltas_for_version` 三 pass 的顺序有注释论证（先转换后省略，否则会把将要降级的 run 杀掉）。
- **`http.rs` 的 082 硬化确实生效**：`decode_chunked` 全程 `checked_add` + 超 16 位十六进制先行拒绝（`0xffffffffffffff9c` 落到错误家族而非 panic，`test_chunked_oversize_size_rejected` + 表驱动 `test_chunked_size_boundary_family`）；头匹配走 `header_value_contains` 的大小写不敏感单源（`test_transfer_encoding_case_insensitive` 覆盖代理发小写头）；`Host` 携带 authority 原样（含显式端口与 IPv6 方括号，`test_host_header_includes_port` 用真实回环记录请求行）；`MAX_BODY_BYTES` 16MiB 封顶有真 socket 测试。
- **`http.rs` 的单源守卫组**：`test_single_http_client_source`（禁 `read_to_end` + `split_once("\r\n\r\n")`）、`test_tls_trust_face_single_source`（禁消费方自建 `RootCertStore` / `ClientConfig::builder()`）、`test_http_consumers_no_new_dependencies`（禁 reqwest）三者都扫代码结构而非注释，与 spec 081/082 的「禁止做」逐条对应；`tls_client_config` 的 `OnceLock<Arc<ClientConfig>>` 摊销与 `MANAGED_HEADERS` / `is_https_url` 的导出都落在单源。
- **spec 场景 ↔ 测试对齐**：081 的 10 个过滤名（`test_single_http_client_source` / `test_minimal_http_parses_chunked_and_status` / `test_minimal_http_delimiting_precedence` / `test_minimal_http_body_bounded` / `test_http_consumers_no_new_dependencies` / `test_tls_trust_face_single_source` / `test_https_request_round_trip` / `test_parse_url_https_default_port` + 跨 crate 的 `test_http_hook_kind_label`、`test_all_stdlib_modules_available`）与 082 的 7 个过滤名**全部可解析且通过**（`cargo test -p shadow-protocol` 83 passed）。081/082 的「禁止做」逐条核对：无 reqwest、无系统 OpenSSL、TLS 只落单源一处、未改 `MinimalHttpResponse` 形状、未在消费方做本地再防御。
- **`question.rs` 的严格性分层**：四个结构体全 `deny_unknown_fields`，内标签枚举的 serde 限制（变体内容里的可选键 typo 被忽略）在**模块头如实记档**并说明依赖上层的结构体层补足——这是「已知限制写实」的正例。校验规则（1..4 问 / 2..4 项 / header≤12 **字符**而非字节 / 问题文本唯一 / 选项标签唯一）逐条有拒绝测试并断言错误文本具名。
- **`redact.rs` 是真正的单源**：`SENSITIVE_KEYS`（18 项）与 `redact_tree` 被 audit / config / rollout / ssh 全部 re-export 消费，`test_redaction_traversal_single_source` 断言 config 与 audit 都含 `shadow_protocol::redact_tree`；`redact_sensitive_leaves`（值替换）与 `strip_sensitive_leaves`（字段整体移除）是 191 的两个强度档，各自有测试且文档说明「为什么显示面保留键名、trace 面不保留」。
- **`uri.rs` 的三平台同源**：`file_url` 归一化分隔符、补前导斜杠、对 `#`/`%`/`?`/空格做百分号编码（`#` 不编码会把 URI 截成 fragment 的坑有注释与测试），`file_path` 是逆运算（Windows 盘符还原 + 百分号解码，坏 hex / 截断 `%` 不 panic），往返测试覆盖非 ASCII 与 URL 敏感字符；Windows 专属分支用 `#[cfg(windows)]` 门控。
- **`gitprobe.rs` 的三处私有副本已收敛**（2026-09-03 评审）：`git_repository_root` 是 `.git` walk-up 的单源（12 处消费），`.git` 文件形态（worktree/submodule）与相对路径对进程 cwd 归一化都有测试。
- **`text.rs` / `hashing.rs` 的小面质量**：`count_phrase` 的「1 error / N errors」单源（7 处消费，含「复数词不是后缀」的泛型形态测试）；`fnv1a` 的输出值被 `test_fnv1a_output_unchanged` 钉在字节稳定性契约上（持久化指纹与 Lua 脚本依赖）。

## 建议优先级

1. **PT-2**：明文截断静默返回 Ok，是三消费方（mcp/hooks/lua）**当下就会踩到**的路径，且修复只需把一次 `validate_response_framing` 调用挪到两条退出路径上。
2. **PT-3**：抛弃窗口反向工作，直接影响 resume 前缀重建（缓存前缀律面）与子代理报告计费；修复是一个 turn_id 比对。
3. **PT-1**：041 的单源承诺已在两个 crate 失效，守卫的针与清单都要改（换成常数针 + 全 workspace 递归扫描），否则第三、第四份副本会继续被漏掉。
4. **PT-4**：把 `_ => 1` 换成穷尽臂，让编译器守住未来每一次词汇表扩展——这是本 crate 唯一一处「新变体静默降级」的口子。
5. **PT-5 / PT-6 / PT-7**：收尾。其中 PT-5 的 `read_run_log` 校验若不补，建议至少把模块文档改成与实现一致（字段形状区分），避免继续用「format id」为一条无人执行的不变量背书。
