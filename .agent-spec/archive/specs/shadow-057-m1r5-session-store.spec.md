spec: task
name: "shadow-057-m1r5-session-store"
inherits: project
tags: [m1, review-fix, persistence, done]
depends: [shadow-003-session-persistence, shadow-036-m1r3-credential-resume, shadow-046-m1r4-session-store]
estimate: 2d
---
## 意图

处置 M1 第五轮评审发现的会话存储残余缺陷（8 项，全部 CONFIRMED）。核心问题：append 假设文件总以 `\n` 结尾，
崩溃留下无换行的完整坏行后，下次 append 拼接成「合法换行终止的坏 JSON」→ torn-tail trim 不删（要求无换行）
→ 会话永久 Corrupt；`read_to_string` 在撕裂尾行劈开多字节 UTF-8 时整文件 Io 错误，trim 永不运行 → 会话永久
brick（现有 torn-tail 测试只用 ASCII）；append seq 分配 check-then-act 竞态（跨进程无 flock）→ 双写者重复 seq；
`count_events` 把撕裂尾行当事件（只有 read_session 删）→ 崩溃后 seq 永久跳号 + 流空洞；create/fork 的
header 走 write_append 不 fsync + 无目录 fsync → 新建会话整文件可丢；`bump_count` 递增计数但不刷新缓存 stamp
→ 每次单事件 append 全文件重数 O(N²)（batch 路径不退化）；无最大会话文件大小守卫，resume 全文件读入内存 →
大会话 OOM；export 时 ToolCall arguments 只做叶名脱敏不做文本脱敏，`curl -H "Authorization: Bearer sk-live-..."`
命令串内凭证经导出泄出（UserPrompt/Error/PermissionDenied 有 sanitize_text，ToolCall 没有）。修复后追加原子、
撕裂尾健壮、seq 跨进程安全、计数与读取一致、目录 fsync、单事件 O(1)、大文件守卫、导出文本级脱敏。

## 已定决策

- append 前置检查：文件不以 `\n` 结尾时先补写换行再追加新事件（消除拼接坏行），并对既有合法无换行尾部做修复
- 读路径改字节读取：`read_to_string` 改为按字节读 + 容忍尾部非法 UTF-8（撕裂尾行可被识别并 trim），
  不因多字节字符劈裂导致整文件不可读
- append seq 分配加跨进程互斥：文件锁（如 `flock`/`FileExt::try_lock`）或原子预留，杜绝双写者重复 seq；
  保留进程内缓存加速
- `count_events` 与 `read_session` 对齐：撕裂尾行（无换行且解析失败）不计为事件；seq 分配基于同一口径
- create/fork 的 header 写 `sync_all()` + 所在 sessions 目录 fsync（新建会话崩溃后不消失）
- `bump_count` 同时刷新缓存 stamp（mtime/size），单事件 append 保持 O(1) 不整文件重数
- 会话文件加载/追加加 `session_size_limit` 大小守卫（如超限拒绝加载并报错，不整读入内存）
- export 的 ToolCall arguments：字符串值过 `sanitize_text`（与 UserPrompt/Error/PermissionDenied 同级），
  命令串内 `Authorization: Bearer <token>` 等文本级脱敏，叶名脱敏保留

## 边界

### 允许修改
- crates/shadow-rollout/src/store.rs
- crates/shadow-protocol/src/redact.rs（如需暴露 sanitize 辅助）

### 禁止做
- 不改变 JSONL 事件行格式与 seq 单源语义（合约 003/046 定义）
- 不引入 SQLite/嵌入式数据库（硬约束）
- 不改变审计投影的事件集合（合约 049 定，is_audit_event 单源在 protocol）

## 完成条件

### Rule: append-newline-safe — 追加前保证行尾换行

场景: 无换行尾部后追加不产生拼接坏行（critical）
  标签: critical
  测试:
    过滤: test_append_after_no_newline_tail_no_concat
    层级: 集成
  假设 会话文件末行为合法事件但无结尾换行
  当 追加一个新事件
  那么 文件两事件各占一行且均可被 read_session 解析（不 Corrupt）

场景: 撕裂尾行 trim 后追加 seq 连续
  测试:
    过滤: test_append_after_torn_tail_seq_continuous
    层级: 集成
  假设 崩溃留下撕裂尾行（无换行、解析失败）
  当 追加事件并重读
  那么 撕裂行被 trim 且新事件 seq 与完整事件连续（无跳号）

### Rule: utf8-torn-tolerated — 多字节撕裂尾可容忍

场景: 劈裂多字节字符的尾行不 brick 会话（critical）
  标签: critical
  测试:
    过滤: test_torn_multibyte_tail_recoverable
    层级: 集成
  假设 尾行含被劈裂的多字节 UTF-8 字符（如 "你" 仅存半个字节）且无换行
  当 以字节读取（替换 `read_to_string`）并 resume/load 会话
  那么 返回完整事件并 trim 撕裂尾（不返回 Io 错误整文件不可读）

### Rule: seq-cross-process-safe — 双写者 seq 不重复

场景: 并发双写方 append 不产生重复 seq（critical）（2026-09-28 RO-5 修订：
  拓扑对齐生产——同一 store 实例 `clone()` 双线程见证进程内互斥（契约 003
  保证的面，两平台同源）；原双独立实例拓扑断言的是仅 unix flock 提供的
  跨实例保证，移入下方 cfg(unix) 专属场景）
  标签: critical
  测试:
    过滤: test_concurrent_append_no_duplicate_seq
    层级: 集成
  假设 同一 store 实例的两个克隆句柄并发向同一会话 append
  当 双方完成写入
  那么 文件无重复 seq 事件且可完整解析

场景: 跨实例（跨进程 flock 面）append 不产生重复 seq（2026-09-28 RO-5
  修订新增；仅 unix——非 unix 平台无 flock，该保证不存在，如实不入表）
  测试:
    过滤: test_concurrent_cross_instance_append_no_duplicate_seq
    层级: 集成
  假设 两个独立 store 实例（unix，flock 生效）并发向同一会话 append
  当 双方完成写入
  那么 文件无重复 seq 事件且可完整解析

### Rule: count-matches-read — 计数与读取同口径

场景: 撕裂尾行不计入 count_events（critical）
  标签: critical
  测试:
    过滤: test_count_events_skips_torn_tail
    层级: 单元
  假设 文件含撕裂尾行（无换行、解析失败）
  当 count_events 计数
  那么 撕裂行不计入事件数（seq 不因撕裂行跳号）

### Rule: header-durable — create/fork 持久化

场景: 新建会话 header 立即在盘且可加载（critical）（2026-09-28 RO-8 修订
  更名：header 后 fsync 与目录 sync 由 create 路径构造保证，页缓存回读
  无法见证 sync 调用本身，测试名归真为所见事实）
  标签: critical
  测试:
    过滤: test_create_session_header_present_and_loadable
    层级: 集成
  当 create 会话并立即（无附加 append）检查磁盘
  那么 header 文件在盘、内容可读且会话可立即加载

### Rule: append-o1 — 单事件追加 O(1)

场景: 计数缓存热路径上的单事件追加 seq 正确（critical）（2026-09-28 RO-8④
  修订：与 046 的同体重复测试合并为一个（见 046
  test_appends_land_on_warm_count_cache），测试名归真——所见证的是缓存
  热路径上的 seq 正确性）
  标签: critical
  测试:
    过滤: test_appends_land_on_warm_count_cache
    层级: 单元
  假设 会话已有大批事件（计数缓存已预热）
  当 追加事件
  那么 追加落盘且 seq 严格连续、读取所见与追加次数一致

场景: 热路径追加不整文件重数（critical）（2026-09-28 bff91a2 复审 F-4 修订
  新增：真实读量见证，仅 linux——/proc/self/io rchar 对页缓存命中同样计数）
  标签: critical
  测试:
    过滤: test_warm_cache_appends_do_not_reread_file
    层级: 单元
  假设 会话文件大于尾窗且计数缓存已预热
  当 连续追加 50 次
  那么 读字节增量在尾窗预算内（O(1) 不整文件重数由真实读量见证，
       非散文断言）

### Rule: session-size-guard — 大文件守卫

场景: 超限会话文件拒绝加载（critical）
  标签: critical
  测试:
    过滤: test_oversized_session_rejected
    层级: 单元
  假设 会话文件超过 `session_size_limit` 上限
  当 resume/load
  那么 返回大小超限错误且不整读入内存

### Rule: export-text-redaction — 导出文本级脱敏

场景: 命令串内 Bearer 凭证被脱敏（critical）
  标签: critical
  测试:
    过滤: test_export_redacts_token_in_command_string
    层级: 集成
  假设 ToolCall { tool_name: "bash", arguments: {"command": "curl -H 'Authorization: Bearer sk-live-abc123' https://api"} }
  当 export(session, Jsonl)
  那么 导出结果不含 `sk-live-abc123`（命令串经 sanitize_text 脱敏）

场景: ToolCall 与 UserPrompt/PermissionDenied 脱敏同源同级（critical）
  标签: critical
  测试:
    过滤: test_export_redaction_same_source_across_events
    层级: 集成
  假设 ToolCall.command、UserPrompt.text、PermissionDenied.reason 各含同一凭证串 `sk-live-abc123`
  当 export(session, Jsonl)
  那么 三个事件导出结果都不含该凭证串（同一 sanitize_text 单源）

场景: 普通命令文本保持可读
  测试:
    过滤: test_export_keeps_benign_command
    层级: 集成
  假设 ToolCall arguments 命令串为 `ls -la`
  当 export(session, Jsonl)
  那么 导出结果保留 `ls -la` 原文（不误伤）

## 排除范围

- 会话树/fork 语义本身（合约 003/046 覆盖）
- 审计投影事件集合调整（合约 049 覆盖）
- resume 环检测/深度上限（合约 046 覆盖）