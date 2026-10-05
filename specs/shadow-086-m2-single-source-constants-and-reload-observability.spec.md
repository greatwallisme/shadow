spec: task
name: "shadow-086-m2-single-source-constants-and-reload-observability"
inherits: project
tags: [m2, review-fix, cleanup, class-level]
depends: [shadow-078-m2-mcp-transport-lifecycle, shadow-081-m2-http-single-source,
  shadow-080-m2-config-provider-reliability]
estimate: 0.5d
---

## 意图

处置 M2 二轮评审 cleanup 类 findings 的**跨 crate 收敛合约**：三个独立低阶缺陷共享同一主题——
**081 建立的单源纪律未被 mcp 侧消费，与 reload 可观测性纪律被 IO 错误吞没**。其一，
`shadow-mcp/src/transport.rs:501` 本地重复定义 `MAX_HEAD_BYTES = 64*1024`，而
`shadow_protocol::http::MAX_HEAD_BYTES`（081 刚建的单源）全 workspace 零消费者，成为死常量——
081 的目标正是消灭 HTTP 常量/解析的兄弟副本，这是 041/077/081 一再复发的「单源已建、兄弟面
未消费」同构问题。其二，`shadow-cli/src/lib.rs:327` reload 候选构造
`std::fs::read_to_string(&skill.source_path).unwrap_or_default()` 将 IO 错误（权限变化、TOCTOU
文件消失）吞为空串，空指纹进入基线持久化污染后续 diff，错误完全不可见——与「变更必归因、
绝不静默」的 reload 设计前提（080）相悖。其三，`shadow-mcp/src/transport.rs:561`
`endpoint = Some(data_line.clone())` 后立即 break，clone 纯冗余（move 即可）；`request_once`
的 `params.clone()` 深拷贝热路径仅换低频重连副本，可由已序列化 body 复用替代。本合约把
「常量单源消费、reload IO 错误可观测、无冗余拷贝」固化为可守卫的不变量。

## 已定决策

- **`MAX_HEAD_BYTES` 单源消费（类级）**：transport.rs 删除本地 `MAX_HEAD_BYTES` 定义，SSE
  头读取上限改用 `shadow_protocol::http::MAX_HEAD_BYTES`（mcp 已依赖 protocol，零新增依赖）；
  同时 `MAX_LINE_BYTES`（16MB）与 protocol 单源 `MAX_BODY_BYTES`（16MB）语义相同（「单个
  HTTP 响应体/行」有界读家族），`MAX_LINE_BYTES` 本地定义一并删除、改用
  `shadow_protocol::http::MAX_BODY_BYTES`（同值同义合一，消除未来调整上限时两处漂移）。
- **reload IO 错误可观测（080 前提真实落地）**：`reload_cmd` 候选构造读文件失败时**不再
  `unwrap_or_default` 吞错**——失败项跳过候选构造、`err_out` 报告 `shadow: skill unreadable:
  <path>: <io error>` 家族措辞，且**不写入基线**（跳过项无指纹；文件恢复后下次 reload 正常
  diff），基线只含成功读取的 skills。错误家族与既有 `shadow: skill rejected:` 同构（前缀
  `shadow: skill` 家族，stderr 报告面不变）。
- **冗余拷贝消除（Eff）**：`read_endpoint_event` 的 `endpoint = Some(data_line)`（move，无
  clone）；`request_once` 构造 body 一次序列化，重连重发复用同一 body 字符串（`params.clone()`
  删除——重连路径参数经 body 复用不再需要参数副本）。
- **守卫（`test_http_consts_single_source`）**：mcp tests 内新增守卫——断言 transport.rs 源码
  不再含本地 `MAX_HEAD_BYTES`/`MAX_LINE_BYTES` 定义（`const MAX_..._BYTES` 字面组合），HTTP
  上限常量家族唯一来源为 `shadow_protocol::http`（对齐 081 守卫写法）。
- 既有行为零变化：`test_sse_head_bounded`（上限值不变 64KB）、`test_sse_line_bounded` 或同义
  既有行上限测试、`test_reload_first_run_reports_all_added` /
  `test_reload_diff_against_persisted_snapshot` /
  `test_reload_untrusted_project_skills_not_discovered` /
  `test_reload_trusted_project_skills_discovered` 全部不回归。

- 激活树 IO 错误与扫描帽命中可观测（2026-10-05 批3c修订，第三方复审 skills NEW-8）：skills 激活树走
  的 IO 错误经 errors 通道上浮点名路径；激活树扫描帽命中记截断 note——证据可能少计不再静默
  （与 core-tooling glob 帽同形）

## 边界

### 允许修改
- crates/shadow-mcp/src/transport.rs（常量单源消费 + clone 消除 + 守卫测试）
- crates/shadow-mcp/src/tests.rs、crates/shadow-cli/tests/cli.rs（守卫 + reload IO 报告测试）
- crates/shadow-cli/src/lib.rs（reload 候选构造 IO 错误可观测）
- crates/shadow-skills/src/discovery.rs（实现期发现：候选构造读 IO 错误的确定性可观测面
  落在 discovery 的静默 `continue`——SKILL.md 存在但不可读时连 rejected 都不算、无声
  消失；把该 IO 错误并入 errors 返回面，`shadow: skill unreadable:` 家族措辞在 CLI 侧
  统一产出，discovery 只返回 `路径: io 错误` 结构信息）

### 允许修改（按守卫与测试落位需要）
- crates/shadow-mcp/tests/transports.rs（若既有行上限测试需断言措辞对齐）

### 禁止做
- 不改 protocol 单源常量的值（64KB/16MB 数值与语义不变；调整属未来合约）
- 不改 SSE 头/行读取的有界语义本身（只改常量来源，机制不动）
- 不改 reload 的指纹算法、基线路径、信任门语义（080 已定；只改 IO 错误处理）
- 不改 `post_json`/`request_once` 对外行为形状（body 复用是内部实现）
- 不引入新依赖
- 不把守卫写成扫描注释字面量（守卫只扫代码结构，注释中提常量名不违规）

## 完成条件

### Rule: http-consts-single-source — HTTP 上限常量单源消费

场景: mcp 本地 HTTP 上限常量定义删除（critical）
  标签: critical
  测试:
    过滤: test_http_consts_single_source
    层级: 单元
  当 `test_http_consts_single_source` 守卫扫描 transport.rs 非测试源码
  那么 不含本地 `const MAX_HEAD_BYTES` / `const MAX_LINE_BYTES` 定义
    并且 SSE 头读取上限引用 `shadow_protocol::http::MAX_HEAD_BYTES`
    并且 SSE 行读取上限引用 `shadow_protocol::http::MAX_BODY_BYTES`（上限家族唯一来源为单源）

场景: SSE 头上限行为不回归（负例）
  测试:
    过滤: test_sse_head_bounded
    层级: 单元
  假设 本地 stub server（127.0.0.1）无限涓流 head 不发 `\r\n\r\n`
  当 SSE 连接建立读取头
  那么 64KB 上限报错语义不变（`test_sse_head_bounded` 值与措辞来自单源消费，行为零变化）

场景: SSE 行上限行为不回归（负例）
  测试:
    过滤: test_sse_line_bounded
    层级: 单元
  假设 本地 stub server（127.0.0.1）无限涓流单行不发换行
  当 SSE 事件流读取
  那么 16MB 上限报错语义不变（`MAX_BODY_BYTES` 同值消费，行为零变化）

场景: 激活树 IO 错误与帽命中可见
  测试:
    过滤: test_skill_activation_tree_errors_and_cap_visible
    层级: 集成
  假设 激活树走遇不可读条目或扫描帽命中
  当 激活证据收集完成
  那么 IO 错误上浮诊断、帽命中记截断 note——证据少计不再静默

### Rule: reload-io-observable — reload 读取失败可见且不污染基线

场景: 读取失败的 skill 跳过并报告（critical）
  标签: critical
  测试:
    过滤: test_reload_unreadable_skill_reported_not_baseline
    层级: 集成
  假设 项目内某 skill 文件在 discover 后、读取前被删除（TOCTOU）
  当 `reload_cmd` 执行
  那么 stderr 含 `shadow: skill unreadable: <path>` 家族错误
  并且 该路径不写入 `.shadow/reload-fingerprints.json`（跳过项无指纹）
  并且 exit code 非 0（与既有 skill rejected 报告纪律一致，实际为 1）

场景: 文件恢复后下次 reload 正常 diff（负例）
  测试:
    过滤: test_reload_recovers_after_unreadable
    层级: 集成
  假设 上轮 reload 报告某 skill unreadable 且未入基线
  当 文件恢复后再次 reload
  那么 该 skill 按新增/变更正常报告（基线未污染，恢复正常 diff）

场景: reload 既有四测试不回归（负例）
  测试:
    过滤: test_reload_first_run_reports_all_added
    层级: 集成
  当 `test_reload_first_run_reports_all_added` 与 `test_reload_diff_against_persisted_snapshot`
    与 `test_reload_untrusted_project_skills_not_discovered`
    与 `test_reload_trusted_project_skills_discovered` 运行
  那么 全部通过（指纹算法/基线路径/信任门语义不变）

### Rule: no-redundant-copy — 热路径与连接建立路径无冗余拷贝

场景: endpoint 行 move 语义（负例）
  测试:
    过滤: test_sse_connect
    层级: 集成
  当 SSE 连接建立（endpoint 事件读取）
  那么 连接成功且 endpoint 路径正确（move 替代 clone 后行为不变，由既有 connect 测试背书）

场景: 请求参数不再深拷贝（负例）
  测试:
    过滤: test_sse_reconnects_after_stream_drop
    层级: 集成
  当 请求经历断流重连（既有 078 场景）
  那么 重连后请求成功（body 复用替代 params.clone 后行为不变，由既有重连测试背书）
