spec: capability
name: "shadow-rollout"
tags: [capability]
---

## 意图

会话持久化 JSONL的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-003-session-persistence -->
### Rule: session-write — 写入与恢复

场景: 事件 append-only 写入（critical）
  标签: critical
  测试:
    过滤: test_append_only_write
    层级: 集成
  假设 一个进行中的会话
  当 产生 3 个事件并落盘到 `.jsonl` 文件
  那么 文件含 3 行 UTF-8 JSON、每行可被 `serde_json` 解析，且后续写入为 `append-only` 追加

场景: resume 恢复
  测试:
    过滤: test_resume_restores_context
    层级: 集成
  假设 已持久化的会话 A 且已知其 `session_id`
  当 以 `--resume <session_id>` 启动
  那么 加载全部历史事件且上下文续接

场景: fork 继承父前缀
  测试:
    过滤: test_fork_inherits_parent_prefix
    层级: 单元
  假设 会话含事件 1..5
  当 在事件 3 处 `fork` 出子分支
  那么 子分支事件流以事件 1..3 开头

<!-- 来源: shadow-003-session-persistence -->
### Rule: session-integrity — 完整性与约束

场景: 版本自动迁移
  测试:
    过滤: test_version_auto_migration
    层级: 单元
  假设 旧版本会话文件（v1 格式）
  当 加载
  那么 按 `version` 迁移链自动升到当前版本且事件数量不变

场景: 损坏文件拒绝加载
  测试:
    过滤: test_corrupt_file_rejected
    层级: 单元
  假设 一个含非法 JSON 行的会话文件
  当 加载
  那么 返回明确错误且不写回损坏文件

场景: 无数据库依赖
  测试:
    过滤: test_no_db_dependency
    层级: 单元
  假设 shadow-rollout 的 Cargo.toml
  当 检索 sqlite / rusqlite / sled 依赖
  那么 不存在对应依赖

场景: 事件导出供审计
  测试:
    过滤: test_session_events_exportable
    层级: 集成
  假设 含多条事件的会话
  当 导出事件流
  那么 输出每条事件记录且可被审计复用

场景: append 进程内互斥——并发 append seq 严格单调（2026-09-24 评审修订新增）
  测试:
    过滤: test_append_batch_concurrent_seq_monotonic
    层级: 单元
  当 两个任务对同一 store 的同一会话并发 `append_batch`
  那么 落盘 seq 无重复且严格递增，计数缓存与磁盘行数一致
  （进程内互斥生效——第二写方不再复算同一 start_seq）

场景: 未知会话 id 追加零文件副作用（2026-09-28 RO-2 修订新增）
  测试:
    过滤: test_append_unknown_session_id_no_file_created
    层级: 单元
  假设 一个从未创建过的合法格式 session_id
  当 对其调用 `append` 与 `append_batch`
  那么 两者均返回 `NotFound` 且 sessions 目录下不产生任何文件

<!-- 来源: shadow-046-m1r4-session-store -->
### Rule: resume-cycle-guard — resume 环检测

场景: 自指父链被拒绝（critical）
  标签: critical
  测试:
    过滤: test_resume_self_parent_cycle_detected
    层级: 单元
  假设 session 头 `parent_id` 等于自身 id
  当 调用 resume
  那么 返回明确错误而非无限循环

场景: A↔B 互指被拒绝
  测试:
    过滤: test_resume_two_way_cycle_detected
    层级: 单元
  假设 session a 的 parent_id=b 且 b 的 parent_id=a
  当 调用 resume(a)
  那么 返回明确错误而非无限循环

<!-- 来源: shadow-046-m1r4-session-store -->
### Rule: session-id-validation — 会话 id 防穿越

场景: 穿越 id 被拒绝（critical）
  标签: critical
  测试:
    过滤: test_session_path_rejects_traversal_id
    层级: 单元
  当 以 `../../../victim` 为 session_id 调用 session_path/append
  那么 返回校验错误且不读写会话目录外路径

场景: 合法 id 正常
  测试:
    过滤: test_session_path_accepts_valid_id
    层级: 单元
  当 以 `a1b2-c3d4_e5` 为 session_id
  那么 路径为 `<sessions>/a1b2-c3d4_e5.jsonl`

<!-- 来源: shadow-046-m1r4-session-store -->
### Rule: append-not-quadratic — 追加不读全文件

场景: 计数缓存热路径上的追加 seq 正确（critical）（2026-09-28 RO-8④ 修订：
  与 057 的同体重复测试合并为一个，测试名归真——所见证的是缓存热路径上
  的 seq 正确性）
  标签: critical
  测试:
    过滤: test_appends_land_on_warm_count_cache
    层级: 单元
  假设 会话文件已有大批事件（计数缓存已预热）
  当 连续追加多次且 `fork_point` 为根会话（无父）
  那么 每次追加落盘且 seq 严格连续、读取所见与追加次数一致

场景: 帽下热路径追加不整文件重读（critical）（2026-09-28 bff91a2 复审 F-4
  修订新增：真实读量见证，仅 linux——/proc/self/io rchar 可观测）
  标签: critical
  测试:
    过滤: test_warm_cache_appends_do_not_reread_file
    层级: 单元
  假设 会话文件大于 256KB 尾窗且计数缓存已预热
  当 连续追加 50 次
  那么 读字节增量在尾窗预算内（每次追加只付尾窗读；计数缓存失守回落
       `count_events` 全数会读出约 50 倍文件体积，rchar 对页缓存命中
       同样计数、无法被缓存掩盖）

<!-- 来源: shadow-046-m1r4-session-store -->
### Rule: concurrent-writer-seq — 并发写 seq 唯一

场景: 外部写者追加后 seq 不重复（critical）
  标签: critical
  测试:
    过滤: test_external_writer_appended_seq_no_collision
    层级: 单元
  假设 缓存已命中后再有外部进程追加了事件
  当 本地追加且 `cached_count` 命中校验到文件变化
  那么 seq 基于最新文件内容分配，不产生重复 seq

<!-- 来源: shadow-046-m1r4-session-store -->
### Rule: torn-line-recovery — 撕裂行可恢复

场景: 崩溃残留半行被修复（critical）
  标签: critical
  测试:
    过滤: test_torn_trailing_line_trimmed_on_read
    层级: 单元
  假设 文件末尾存在不完整 JSON 行
  当 读取/resume
  那么 丢弃该半行并成功解析完整事件，而非整会话 Corrupt

场景: 超窗（>256KB）撕裂尾在追加前被截断修复（2026-09-28 RO-3 修订新增）
  测试:
    过滤: test_oversized_torn_tail_truncated_on_append
    层级: 单元
  假设 文件末尾存在长度超过 256KB 尾窗、无换行结尾的撕裂残行
  当 追加前预处理（回扫定位真实行首并分类）后再追加、随后读取
  那么 残行被截断至行首、新事件成为新尾行且会话成功加载（不再因补 `\n`
       把可恢复会话钉成永久 Corrupt）

场景: 超窗合法无换行尾行被终止而非截断（2026-09-28 RO-3 修订新增）
  测试:
    过滤: test_oversized_legal_line_terminated_on_append
    层级: 单元
  假设 文件末尾存在长度超过尾窗、无换行结尾但整体合法的 JSON 行
  当 追加前预处理后再追加、随后读取
  那么 该行被补 `\n` 终止保留、新事件另起一行且两行均可解析

场景: 追加事件落盘可读（2026-09-28 RO-8 修订更名：fsync 由写路径构造保证，
  页缓存回读无法见证 sync 调用本身，测试名归真为所见事实）
  测试:
    过滤: test_append_event_readable_after_write
    层级: 单元
  当 追加事件
  那么 事件内容立即可读回且读取所见与写入一致

<!-- 来源: shadow-046-m1r4-session-store -->
### Rule: version-too-new-reachable — 版本门禁真实可达

场景: 过新版本返回明确错误
  测试:
    过滤: test_future_version_error_not_corrupt
    层级: 单元
  假设 会话文件 `version` 高于当前支持版本
  当 读取该会话
  那么 返回 `VersionTooNew` 明确错误而非笼统 `Corrupt`

<!-- 来源: shadow-046-m1r4-session-store -->
### Rule: count-parity — count 与 read 对齐

场景: 含空行的会话 seq 不漂移
  测试:
    过滤: test_blank_line_no_seq_drift
    层级: 单元
  假设 会话文件含空行
  当 count_events 与 read_session
  那么 两者事件计数一致且后续追加 seq 连续

<!-- 来源: shadow-046-m1r4-session-store -->
### Rule: session-dir-private — 会话目录私有

场景: 会话目录权限 0700
  测试:
    过滤: test_sessions_dir_permissions_0700
    层级: 单元
  当 创建会话目录
  那么 权限为 0700（组/其他不可读）

<!-- 来源: shadow-057-m1r5-session-store -->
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

<!-- 来源: shadow-057-m1r5-session-store -->
### Rule: utf8-torn-tolerated — 多字节撕裂尾可容忍

场景: 劈裂多字节字符的尾行不 brick 会话（critical）
  标签: critical
  测试:
    过滤: test_torn_multibyte_tail_recoverable
    层级: 集成
  假设 尾行含被劈裂的多字节 UTF-8 字符（如 "你" 仅存半个字节）且无换行
  当 以字节读取（替换 `read_to_string`）并 resume/load 会话
  那么 返回完整事件并 trim 撕裂尾（不返回 Io 错误整文件不可读）

<!-- 来源: shadow-057-m1r5-session-store -->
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

<!-- 来源: shadow-057-m1r5-session-store -->
### Rule: count-matches-read — 计数与读取同口径

场景: 撕裂尾行不计入 count_events（critical）
  标签: critical
  测试:
    过滤: test_count_events_skips_torn_tail
    层级: 单元
  假设 文件含撕裂尾行（无换行、解析失败）
  当 count_events 计数
  那么 撕裂行不计入事件数（seq 不因撕裂行跳号）

<!-- 来源: shadow-057-m1r5-session-store -->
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

<!-- 来源: shadow-057-m1r5-session-store -->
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

<!-- 来源: shadow-057-m1r5-session-store -->
### Rule: session-size-guard — 大文件守卫

场景: 超限会话文件拒绝加载（critical）
  标签: critical
  测试:
    过滤: test_oversized_session_rejected
    层级: 单元
  假设 会话文件超过 `session_size_limit` 上限
  当 resume/load
  那么 返回大小超限错误且不整读入内存

<!-- 来源: shadow-057-m1r5-session-store -->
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
