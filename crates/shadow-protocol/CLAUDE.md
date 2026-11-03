# shadow-protocol — 事件契约与会话 wire schema 的唯一真源

`core` / `tui` / `cli` / `sdk` / `server` 共享的类型化 `Event` 模型与 JSONL 会话格式的唯一定义点（001）。**任何组件不得自建事件词汇表或 wire schema。**

## 模块

- `event.rs` — `Event` / `EventKind`（serde 内部标签产生 `type` 判别符）；每事件一行：共享 envelope（`seq` / `ts` / `turn_id`）+ 变体字段
- `session.rs` — `SessionHeader`（首行，`FORMAT_ID = "shadow-session"`）+ 会话 wire schema；`lib.rs` 的 `CURRENT_SESSION_VERSION` bump 必须伴随 `shadow-contract` 迁移步骤（HLD §2.5）
- `rpc.rs` — JSON-RPC 2.0 wire 单源（contract 022，2026-09-28 复审扩展）：信封分类/批帧/
  方法词表（`RPC_METHODS` 携 Shared/RpcOnly 传输面标注 + `RpcImmediateArm` 即时臂**类别**标注，
  传输面按类别执行而非方法名特判）、错误码、钉定错误文本（含 `unknown_method_message`）、
  出站信封（请求/结果/错误/解析错误/通知/批六个构造器，批元素 trim 防行劈裂）与**应答策略
  单源 `respond`**（通知不应答/批元素级/空 method=-32700/空批单个 -32700，经
  `RpcMethodDispatch` trait 注入方法表；`InboundLine::Malformed` 只表「JSON 不可解析」）；
  响应侧分帧单源 `classify_reply`/`ReplyLine`；`interrupt_marker` 在 `event.rs`；
  任何传输面（shadow rpc / SDK handle_rpc+serve / client）不得自建第二份
- `redact.rs` — 敏感键清单单源：audit / config 显示 / rollout 导出 / ssh 日志全部 re-export 匹配这一份，**任何面不得自建清单漂移**；`PROVIDER_CREDENTIAL_LEAVES` + `is_provider_credential_key`（lib.rs）为 provider 凭据叶词表及其匹配谓词的单一来源，execpolicy 安全键分类与 config reload restart 门共同消费谓词（2026-09-22 评审修订及收尾）
- `http.rs` — 跨 crate 最小 HTTP 单源（081）：mcp / hooks / lua 消费，**禁止第四份手写客户端、禁止引入 reqwest**；
  https 分支走 rustls+ring+webpki-roots（081 第三轮修订，纯 Rust 零系统 OpenSSL）；同步 TLS 实现只落本模块一处；
  `tls_client_config()` 公开导出共享 `Arc<ClientConfig>`——mcp SSE 异步拨号（tokio-rustls，081 第五轮修订授权的唯一例外）
  亦从本单源取信任面，**任何消费方不得自建根证书库/ClientConfig**；
  另导出 `is_https_url`（scheme 判定单源）与 `MANAGED_HEADERS`/`is_managed_header` 单源自管帧键清单（Host/Content-Length/Connection/Proxy-Authorization）
- `proxy.rs` — 全局网络代理单源（234 / REQ-SHADOW-046）：代理 URL 解析（http/https/socks5/socks5h，
  userinfo redaction 与 percent 编解码）、`no_proxy`/loopback 匹配、CONNECT/SOCKS5 协商字节、进程级
  `install_plan`/`active_plan` 共享 cell；reqwest 投影面在 `shadow-provider::proxy`（本 crate 不引 reqwest）
- `question.rs` — `AskUserQuestion` 共享 wire 类型单源（contract 189）：`QuestionPayload`/`QuestionSpec` 校验（1..4 问/2..4 项/header≤12/双唯一）、宿主回填结构 `QuestionAnswer`/`QuestionAnnotationEntry`/`QuestionOutcome`、serve/WebUI 原始作答上行 `RawQuestionAnswer`；结构体层 deny_unknown_fields（内标签枚举受 serde 限制，模块头如实记档）
- `platform.rs` — 平台家目录解析单源（contract 186 修订，MC-8）：unix `$HOME` / windows `%USERPROFILE%` + 空值视为未设置；消费面=shadow-config 全局路径面、shadow-mcp 目录缓存、shadow-instructions 全局指令目录、shadow-cli 全局 skills 目录，**任何 crate 不得本地重定义家目录解析**（跨 crate 结构守卫 `no_local_home_reads_outside_the_single_source` 封口）；记档例外=shadow-ssh 的 known_hosts 基座（`~/.ssh` 域，contract 120 钉定 `HOME`→`USERPROFILE` 回退链，2026-09-28 复审已补空值过滤）
- `debug.rs` — 调试词汇的**数据面**（REQ-SHADOW-DEBUG）：`DebugChannel`（九个通道的封闭枚举 +
  `DEBUG_CHANNELS` 目录）、`DebugLevel`（`off`/`silent`/`trace`/`verbose` 四值 + `DEBUG_LEVELS`）、
  `DebugField`、行上限（`DEBUG_FIELDS_MAX` / `DEBUG_MESSAGE_MAX_CHARS`）与
  `truncate_debug_message`（按 `char` 截断）。**只放数据**：sink trait、report trait、文件/广播
  实现都在 `shadow-debug`，本 crate 不长行为与 I/O
- `hashing.rs` / `gitprobe.rs` — 前缀指纹与 git 状态探测

## 边界（合约硬约束）

- 零内部依赖、无业务逻辑：事件/会话/redact/hash 面只是数据契约；**网络 I/O 例外仅 `http.rs` 与
  `proxy.rs` 两处**（前者由合约 081 第三轮修订授权；后者由合约 234 授权——CONNECT/SOCKS5 拨号与
  TLS 包装，TLS 信任面复用 `http::tls_client_config` 单源），不得再向本 crate 其他模块扩散
- 新增事件变体 = 全系统词汇表扩展，须同步评审 TUI 渲染 / SDK RPC / server 转发 / rollout 持久化四个消费面
- schema 变更受 shadow-034 契约冻结：v1 后只能走版本化迁移，禁止静默变更

## 验证

```bash
cargo test -p shadow-protocol
cargo clippy -p shadow-protocol --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-protocol.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-protocol.spec.md   # 跨 crate 一律 --code .
cargo clippy -p shadow-protocol --all-targets   # 零警告
```
