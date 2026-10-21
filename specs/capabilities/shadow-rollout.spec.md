spec: capability
name: "shadow-rollout"
tags: [capability]
satisfies: [REQ-SHADOW-011, REQ-SHADOW-031]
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

<!-- 来源: shadow-193-checkpoint-rewind -->
### Rule: shadow-193-checkpoint-rewind — 无归组场景收编（M3 全量搬定夺）


<!-- lint-ack: bdd-rule-grouping — 场景按行为面（备份/快照/恢复三选/安全规则/开关与迁移/交互门禁）平铺，维度即规则，无需二次分组 -->

场景: 写工具执行前备份新触碰文件
  测试:
    过滤: test_checkpoint_tracks_edit_before_write
    层级: 集成
    替身: 临时目录真实文件
  假设 会话此前未跟踪路径 "src/lib.rs" 且 file-history 目录为空
  当 edit 工具对该路径执行写入
  那么 blob 先于写入落盘且文件名为该写前内容的内容哈希
  并且 会话 JSONL 中该路径首现于写工具事件之前的备份记录

场景: 每回合开始追加一条回合快照
  测试:
    过滤: test_checkpoint_snapshot_at_turn_start
    层级: 集成
    替身: 临时 store 真事件流
  假设 上一回合跟踪了两个文件
  当 提交第二回合 prompt
  那么 UserPrompt 事件之前追加恰一条 source 为 turn 的 FileCheckpoint
  并且 其 files 含这两个路径的哈希与权限位

场景: 同内容只存一份 blob
  测试:
    过滤: test_checkpoint_content_addressed_dedup
    层级: 单元
    替身: 临时目录真实文件
  假设 两个不同路径的写前内容完全相同
  当 两个写工具先后执行
  那么 file-history 目录内只存在一个该内容的 sha2 blob

场景: 保旧 mtime 改写按内容记录
  测试:
    过滤: test_checkpoint_preserved_mtime_change_is_recorded
    层级: 单元
    替身: 临时目录真实文件（可回拨 mtime）
  假设 路径 "src/lib.rs" 已按内容备份记录
  当 路径被同尺寸改写为不同内容且观测 mtime 回拨早于上一观测（cp -p/rsync -a 保旧时间戳同型）
  那么 写前备份按内容比较记录新 blob 且快照记录新内容哈希（绝不复用旧哈希）

场景: 同尺寸同时间戳改写走内容比较
  测试:
    过滤: test_checkpoint_same_tick_rewrite_is_recorded
    层级: 单元
    替身: 临时目录真实文件
  假设 路径已按内容备份记录
  当 路径被同尺寸改写为不同内容且 mtime 未前移（同刻改写）
  那么 写前备份按内容比较记录新哈希并落新 blob

场景: /rewind 打开 picker 列出检查点
  测试:
    过滤: test_rewind_picker_lists_checkpoints
    层级: 单元
  假设 会话含三个 turn 快照与一条 restore 快照
  当 交互循环提交无参 rewind 命令
  那么 picker 列出四条且 restore 条目带恢复前快照标注
  并且 含文件改动的条目带改动标记

场景: 只回代码恢复文件且对话不动
  测试:
    过滤: test_rewind_files_only_restores
    层级: 集成
    替身: 临时目录真实文件
  假设 目标快照记录路径 "src/lib.rs" 的历史内容且当前内容已变
  当 选中该快照并执行只回代码
  那么 该文件恢复为快照内容且活动会话与消息序列不变

场景: 只回对话派生新分支并回填原 prompt
  测试:
    过滤: test_rewind_conversation_only_forks
    层级: 集成
    替身: 临时 store 真事件流
  假设 目标快照之后存在一个完整回合
  当 选中该快照并执行只回对话
  那么 store.fork 产出 parent_id 指向当前会话且 fork_point 等于该快照 seq 的新会话
  并且 磁盘文件内容不变且该回合原 prompt 文本回填可再编辑

场景: 回代码并回话双回退
  测试:
    过滤: test_rewind_code_and_conversation
    层级: 集成
    替身: 临时目录加临时 store
  假设 目标快照记录一个已修改路径且之后存在完整回合
  当 选中该快照并执行回代码+对话
  那么 新分支会话成为活动会话且该文件恢复为快照内容

场景: subagent 编辑经同一备份单点
  测试:
    过滤: test_subagent_edits_are_tracked
    层级: 集成
    替身: 真实 ToolRegistry 加临时目录
  假设 task 工具扇出的 subagent 对未跟踪路径执行 write
  当 该写入执行
  那么 blob 先于写入落盘且该路径进入跟踪集合

场景: 写工具落盘路径经 filehistory 单点（结构守卫）
  测试:
    过滤: test_filehistory_backup_entry_structural
    层级: 单元
    命中: crates/shadow-core/src/tooling
  假设 源码树处于实现完成状态
  当 扫描 edit/write/apply_patch 三个写工具的落盘调用点
  那么 三者均经 filehistory 写前备份接口且备份接口外无对这三工具目标路径的直写旁路

场景: 恢复保权限
  测试:
    过滤: test_rewind_preserves_file_mode
    层级: 单元
    替身: 临时目录真实文件（unix 权限位）
  假设 目标快照记录的 mode 与当前文件 mode 不同
  当 执行文件恢复
  那么 文件内容与权限位均恢复为快照记录

场景: 写前备份 IO 失败不阻断写工具（fail-open）
  测试:
    过滤: test_checkpoint_backup_failure_does_not_block_write
    层级: 单元
    替身: 注入 IO 失败的备份替身
  假设 写前备份 IO 失败（blob 目录不可写）
  当 edit 工具对该路径执行写入
  那么 `fail-open` 生效：写工具照常执行且该路径保持未跟踪且无 panic

场景: 恢复前先快照当前态
  测试:
    过滤: test_restore_checkpoints_current_state_first
    层级: 集成
    替身: 临时目录加临时 store
  假设 会话处于含改动的状态
  当 执行任意文件恢复
  那么 恢复动作前先追加一条 source 为 restore 的 FileCheckpoint 且其出现在 picker 中

场景: 见证出生的缺席路径被删除
  测试:
    过滤: test_rewind_deletes_witnessed_birth_file
    层级: 集成
    替身: 临时目录真实文件
  假设 目标快照标记 "src/new.rs" 缺席且后续快照记录过它
  当 执行文件恢复
  那么 该文件被删除且计数计入 deleted

场景: 非见证出生的文件不删
  测试:
    过滤: test_rewind_skips_unwitnessed_file_deletion
    层级: 集成
    替身: 临时目录真实文件
  假设 目标快照标记某路径缺席且本会话任何快照均未记录过它存在
  当 执行文件恢复
  那么 该文件保留且计数计入 skipped

场景: symlink 路径跳过并计数
  测试:
    过滤: test_rewind_skips_symlinked_paths
    层级: 单元
    替身: 临时目录真实 symlink（unix）
  假设 快照内某路径当前为 symlink
  当 执行文件恢复
  那么 该路径内容不变且计数计入 skipped

场景: blob 缺失跳过并计数
  测试:
    过滤: test_rewind_skips_missing_blob
    层级: 单元
    替身: 临时目录删除 blob 制造缺失
  假设 目标快照引用的 blob 已被外部删除
  当 执行文件恢复
  那么 对应路径不变且计数计入 skipped 且恢复整体不中断

场景: 恢复结束输出三类计数
  测试:
    过滤: test_rewind_reports_restored_deleted_skipped
    层级: 集成
    替身: 临时目录真实文件
  假设 一次恢复命中 restored、deleted、skipped 各至少一路径
  当 恢复完成
  那么 notice 同时含三类计数值

场景: 非 edit 工具写不跟踪
  测试:
    过滤: test_checkpoint_ignores_non_edit_tool_writes
    层级: 集成
    替身: 真实 bash 工具加临时目录
  假设 回合内仅 bash 工具修改了一个从未跟踪的文件
  当 下一回合快照执行
  那么 该路径不出现在 FileCheckpoint 的 files 内

场景: 开关关闭零副作用且命令被拒
  测试:
    过滤: test_checkpointing_disabled_by_config
    层级: 集成
    替身: 临时目录加 false 配置
  假设 配置 features.checkpointing 为 false
  当 执行写工具与提交回合
  那么 file-history 目录无新文件且会话无 FileCheckpoint 事件
  并且 /rewind 输出不可用 notice 且不开 picker

场景: v14 旧会话迁移合法
  测试:
    过滤: test_v14_session_migrates_to_v15
    层级: 集成
    替身: 临时 store 内 v14 固件文件
  假设 会话文件 header version 为 14 且不含 FileCheckpoint 臂
  当 恢复该会话
  那么 迁移路径执行且恢复成功且 migrated 记录含 15

场景: 无检查点时 picker 空态
  测试:
    过滤: test_rewind_picker_empty_state
    层级: 单元
  假设 活动会话不含任何 FileCheckpoint
  当 提交无参 rewind 命令
  那么 显示空态提示且不崩溃

场景: 回合运行中 /rewind 被拒
  测试:
    过滤: test_rewind_during_turn_refused
    层级: 单元
  假设 当前回合处于运行中
  当 回合运行中提交 rewind 命令
  那么 输出 notice 且 picker 不打开

场景: 写前备份落项目级 blob 池
  测试:
    过滤: test_backup_lands_in_project_scoped_pool
    层级: 集成
    替身: 临时项目目录真实文件
  假设 旧全局池 `~/.shadow/file-history` 在场且项目池为空
  当 edit 工具对未跟踪路径执行写入
  那么 blob 落在 `<项目>/.shadow/file-history/{content_hash}` 且旧全局池无新增文件

场景: 项目池未命中回退旧池只读
  测试:
    过滤: test_restore_falls_back_to_legacy_pool
    层级: 集成
    替身: 临时项目目录加预置旧池
  假设 目标快照引用的 blob 只存在于旧全局池 `~/.shadow/file-history`
  当 执行文件恢复
  那么 恢复成功且旧池该 blob 保持原样（未删除未改写）

场景: shadow gc 实删并报告
  测试:
    过滤: test_gc_command_reports_cleanup
    层级: 集成
    替身: 临时项目目录加过期会话与孤儿 blob
  假设 项目内存在超过保留期的会话文件与超过宽限期的孤儿 blob
  当 执行 `shadow gc`
  那么 两类文件被删除且报告分别含删除数与字节数
  <!-- 2026-10-09 修订注（用户实测缺陷B清偿）：报告尾段自解释保留窗——
  "sessions expire after 30 days, orphan blobs after 24 h" 两常数经
  SESSION_RETENTION_DAYS / BLOB_ORPHAN_GRACE_HOURS 单源取得（禁字面量），
  消除「大量文件却报 0」的误读 -->

场景: dry-run 只报告零删除
  测试:
    过滤: test_gc_dry_run_reports_without_deleting
    层级: 集成
    替身: 临时项目目录加过期会话与孤儿 blob
  假设 项目内存在可清理对象
  当 执行 `shadow gc --dry-run`
  那么 报告同样计数且磁盘无任何删除

场景: 快照引用的 blob 豁免清扫
  测试:
    过滤: test_blob_sweep_spares_referenced_blobs
    层级: 单元
    替身: 临时 store 真事件流加临时项目池
  假设 存活会话 FileCheckpoint 引用某 blob 且其 mtime 早于孤儿宽限期
  当 执行 blob 清扫
  那么 该 blob 保留

场景: 容量超帽最老先删
  测试:
    过滤: test_blob_sweep_cap_evicts_oldest_first
    层级: 单元
    替身: 注入 mtime 序的临时项目池
  假设 项目池总量超过软帽且引用集内外并存多枚 blob
  当 执行 blob 清扫
  那么 自最老 mtime 起删除至帽下且删除序列按 mtime 最老在前

场景: 启动自动清扫三面接线（结构守卫）
  测试:
    过滤: test_startup_sweep_wired_at_assembly
    层级: 单元
    命中: crates/shadow-cli/src
  假设 源码树处于实现完成状态
  当 扫描 run、interactive、serve 三装配面与 rpc 装配面
  那么 三会话承载面均在会话打开前调用清扫且 rpc 装配面无清扫调用

场景: 活动会话豁免老化清理
  测试:
    过滤: test_session_sweep_deletes_expired_and_spares_active
    层级: 单元
    替身: 回拨 mtime 的临时 store
  假设 活动会话文件 mtime 早于 30 天保留期
  当 执行 sessions 清扫
  那么 活动会话文件保留

场景: 新鲜孤儿受宽限保护
  测试:
    过滤: test_blob_sweep_spares_fresh_orphans
    层级: 单元
    替身: 时钟远超宽限期的可推进临时项目池
  假设 某 blob 落盘不足 24 小时且尚无任何 FileCheckpoint 引用，时钟已远离纪元使 cutoff 在场
    （2026-10-03 评审修订注 F-7：豁免必须经 mtime<cutoff 真比较臂——下溢臂恒真不可作判别）
  当 执行 blob 清扫后再推进 2 小时重扫
  那么 窗口内 1 小时处的 blob 保留且越窗后的同一 blob 被删（比较反置即红）

场景: 会话清理收缩 blob 引用集
  测试:
    过滤: test_gc_mark_shrinks_after_session_sweep
    层级: 集成
    替身: 临时项目目录加仅过期会话引用的 blob
  假设 某 blob 仅被一个超过保留期且无存活 fork 后代的会话 FileCheckpoint 引用
  当 执行 `shadow gc`
  那么 该会话先被删除且其引用的 blob 随后按孤儿规则删除

场景: 存活 fork 后代保护过期祖先
  测试:
    过滤: test_session_sweep_spares_fork_ancestors
    层级: 集成
    替身: 临时 store 内 fork 父子夹具（父回拨超保留期）
  假设 会话 B 由超过保留期的会话 A fork 派生且 B 为存活会话
  当 执行 sessions 清扫（活动会话为 B）
  那么 A 保留且 B 可正常 resume 与 checkpoint_facts

场景: 无可清理对象时空跑不失败
  测试:
    过滤: test_gc_noop_when_nothing_to_clean
    层级: 集成
    替身: 无 .shadow 目录的临时项目
  假设 项目目录不含 `.shadow`
  当 执行 `shadow gc`
  那么 退出码为 0 且报告计数为 0 且不创建目录

场景: 非 blob 形态条目不碰
  测试:
    过滤: test_blob_sweep_ignores_non_hash_entries
    层级: 单元
    替身: 临时项目池预置子目录与杂名文件
  假设 项目池内存在子目录与非 64-hex 文件名的条目
  当 执行 blob 清扫
  那么 二者原样保留

场景: 单文件删除失败不中断清扫
  测试:
    过滤: test_session_sweep_counts_per_file_failures
    层级: 单元
    替身: 只读夹具制造单文件删除失败
  假设 两个过期会话中其一删除失败
  当 执行 sessions 清扫
  那么 其余照删且失败计入跳过计数

场景: 过期活动会话的祖先豁免清扫
  测试:
    过滤: test_session_sweep_spares_stale_active_ancestors
    层级: 单元
    替身: 父子皆回拨超保留期的临时 store
  假设 活动会话自身 mtime 超保留期且由同为过期的会话 fork 派生
  当 执行 sessions 清扫（活动会话为该子代）
  那么 父链全保留且子代可正常 resume 拼接父前缀

场景: resume 刷新存活线跨进程生效
  测试:
    过滤: test_resume_touch_keeps_resumed_chain_out_of_sweep
    层级: 单元
    替身: 回拨后经真实 resume 的临时 store
  假设 过期链经 resume 装载且无任何活动豁免参数
  当 执行 sessions 清扫
  那么 链上文件因 mtime 被刷新全部豁免（并发进程同视野）

场景: 会话清扫连带回收工件
  测试:
    过滤: test_session_sweep_removes_sidecar_and_subagent_tree
    层级: 单元
    替身: 预置 facts sidecar 与 subagents 树的临时 store
  假设 过期会话伴存 facts sidecar 与子代理日志树
  当 执行 sessions 清扫
  那么 工件随会话删除且字节计入报告（dry-run 同账不落盘）

场景: 会话清扫连带回收 todo 旁车
  测试:
    过滤: test_session_sweep_removes_todo_sidecar
    层级: 单元
    替身: 预置 .todo.json 旁车的临时 store
  假设 过期会话伴存 174 契约的 `<id>.todo.json`
  当 执行 sessions 清扫
  那么 todo 旁车随会话删除且字节计入两面报告（dry-run 同账不落盘）
  <!-- 2026-10-09 修订注（用户实测顺带发现的真缺口）：reaper 原只管
  facts sidecar 与子代理树，todo 旁车成永久残留；session_artifact_bytes
  与 reap_session_artifacts 双面补齐，红验先行（todo stub 字节入账） -->

场景: mark 容忍断裂祖先链
  测试:
    过滤: test_checkpoint_referenced_hashes_reads_own_lines_past_broken_chain
    层级: 单元
    替身: 手工删除父文件的 fork 夹具
  假设 后代会话的祖先文件已被删除且其自有 FileCheckpoint 在场
  当 构建 blob 引用集
  那么 后代自有引用照常入 mark（祖先缺失不使后代失明）

场景: mark 排除将删会话使 dry-run 对账
  测试:
    过滤: test_checkpoint_referenced_hashes_skips_excluded_sessions
    层级: 单元
    替身: 双会话双检查点夹具
  假设 skip 集含其一会话 id
  当 构建 blob 引用集
  那么 被排除会话的哈希不入 mark 而其余照入

场景: dry-run 与湿跑计数一致
  测试:
    过滤: test_gc_dry_run_counts_match_wet
    层级: 集成
    替身: 过期会话引用 blob 的临时项目
  假设 仅过期会话引用某 blob 且无人引用它
  当 先后执行 dry-run 与湿跑 gc pass
  那么 两面报告同一 blob 删除集且湿跑实删

场景: 失败删除计入容量账
  测试:
    过滤: test_blob_sweep_counts_failed_removal_toward_cap
    层级: 单元
    替身: 注入删除失败的临时项目池
  假设 卡死 blob 字节使幸存者总额被顶过软帽
  当 执行 blob 清扫
  那么 帽相按盘上现状继续逐出最老幸存者（无修复时提前停手即红）

场景: unclean 提示与清扫对账
  测试:
    过滤: test_unclean_notice_reconciled_after_sweep
    层级: 单元
    替身: 临时 store 加回拨会话
  假设 unclean 提示所指候选被启动清扫删除
  当 清扫落地后执行对账
  那么 指向已删候选的提示撤销而幸存候选的提示保留


场景: unix 反斜杠文件名存储形保真
  测试:
    过滤: test_storage_path_preserves_unix_backslash_filename
    层级: 集成
  假设 workspace 内存在名字含反斜杠的合法 unix 文件
  当 storage_path 与 resolve_path 往返（FH-2 存储形分隔符归一收窄后）
  那么 unix 面名字逐字节保真（windows 面分隔符归一语义不变）

场景: 同内容臂校验 blob 在盘
  测试:
    过滤: test_unchanged_backup_verifies_blob_present
    层级: 集成
  假设 路径内容 hash 与台账一致但其 blob 已被软帽淘汰
  当 写前备份「内容相同」臂触发
  那么 blob 在盘校验失败即就地补写（不走 Unchanged 短路）且 restore 可用

场景: 快照 blob 写失败回退旧条目
  测试:
    过滤: test_snapshot_blob_write_failure_keeps_previous
    层级: 集成
  假设 文件已改但 snapshot_existing 的 blob 写失败（只读池）
  当 snapshot_files 返回
  那么 该路径条目回退 previous_entry（不携带无盘 blob 的新 hash）

场景: mark 扫描跳过早于最老 blob 的会话
  测试:
    过滤: test_referenced_mark_skips_sessions_older_than_oldest_blob
    层级: 单元
  假设 池内最老 blob mtime 为 T，存在 mtime 早于 T 的会话文件
  当 构建 referenced mark
  那么 早于 T 的会话文件不被读取（计数可见）且 mark 等价集不变（含新会话引用全保）

场景: 禁用引擎 /rewind 出不可用提示
  测试:
    过滤: test_rewind_picker_disabled_engine_notice
    层级: 单元
  假设 引擎存在但 set_enabled(false)
  当 打开 /rewind picker
  那么 出 checkpointing 不可用提示且不打开 picker（与 apply 面对称）

场景: 缺席删除臂跳过非 regular 路径
  测试:
    过滤: test_restore_absent_skips_non_regular
    层级: 集成
  假设 见证出生的路径现为 symlink
  当 缺席恢复臂执行 non-regular 探测
  那么 跳过并计 NON_REGULAR（不直删链接，与 present 臂纪律对齐）

<!-- 来源: shadow-194-session-list-facts-cache -->
### Rule: shadow-194-session-list-facts-cache — 无归组场景收编（M3 全量搬定夺）


<!-- lint-ack: bdd-rule-grouping — 场景按命中/增量/降级/容错四个维度平铺，维度即规则，无需二次分组 -->

场景: 戳一致时列表直接采信 facts 不扫描事件行
  测试:
    过滤: test_session_summaries_adopt_facts_on_stamp_match
    层级: 单元
  假设 会话已有与 jsonl 对账戳一致的 `facts.json` 且其中 `event_count` 为人为标记值
  当 调用 session_summaries
  那么 返回的 `event_count` 为该标记值（证明读取自 `facts.json` 而非事件行扫描）
  并且 列表按 mtime 降序 + id 降序与现行排序一致

场景: append 后 facts 计数与戳同步更新
  测试:
    过滤: test_append_updates_facts_count_and_stamp
    层级: 单元
  假设 会话存在且 facts 已建立
  当 向该会话 append 一条事件
  那么 `facts.json` 的 `event_count` 增加 1 且 `stamp` 与 jsonl 现值一致

场景: 标题事件落盘同步更新 facts
  测试:
    过滤: test_title_set_updates_facts
    层级: 单元
  假设 会话存在且无标题
  当 追加 source 为 user 的 `SessionTitleSet` 事件
  那么 `facts.json` 携带该标题且来源为 user

场景: 干净退出标记同步更新 facts
  测试:
    过滤: test_session_closed_updates_facts
    层级: 单元
  假设 会话存在且 `closed` 为 false
  当 追加 `SessionClosed` 事件
  那么 `facts.json` 的 `closed` 变为 true

场景: fork 创建写入继承计数
  测试:
    过滤: test_fork_writes_facts_with_inherited_count
    层级: 单元
  假设 父会话存在且事件数大于 0
  当 对父会话执行 fork
  那么 子会话 `facts.json` 的 `inherited_count` 等于 fork 点 seq 且文件即时存在

场景: 零事件 fork 子会话列表不经全链重建
  测试:
    过滤: test_fork_child_listed_without_full_chain_rebuild
    层级: 单元
    替身: 临时 store 真事件流
  假设 祖先链为千事件祖会话经两级 fork 派生出零事件孙会话
  当 调用 session_summaries
  那么 孙会话出现在列表且 `event_count` 等于其 `inherited_count`
  并且 `resume()` 全链读回不被列表路径触发

场景: facts 缺失降级全扫描并写回
  测试:
    过滤: test_missing_facts_triggers_rebuild_and_writeback
    层级: 单元
  假设 会话 jsonl 存在而 `facts.json` 被删除
  当 调用 session_summaries
  那么 列表字段与现行全扫描语义一致且 `facts.json` 被重建写回

场景: 截过期降级全扫描且值正确
  测试:
    过滤: test_stale_stamp_falls_back_to_full_scan
    层级: 单元
  假设 会话追加过事件而 `facts.json` 的 `stamp` 停留在旧值
  当 调用 session_summaries
  那么 该会话字段按事件流实际值返回且 `facts.json` 被重建

场景: facts 损坏降级重建不崩溃
  测试:
    过滤: test_corrupt_facts_falls_back_to_full_scan
    层级: 单元
  假设 `facts.json` 内容为非法 JSON
  当 调用 session_summaries
  那么 列表正常返回且 `facts.json` 被重建为合法内容

场景: 超限会话呈现降级行并注记原因
  测试:
    过滤: test_oversized_session_degraded_row
    层级: 单元
  假设 store 内存在超过 `SESSION_SIZE_LIMIT` 的会话文件
  当 调用 session_summaries
  那么 该会话以携带 `degraded` 原因 oversized 的条目出现且文件内容不被读取

场景: 损坏会话呈现降级行并注记原因
  测试:
    过滤: test_corrupt_session_degraded_row
    层级: 单元
  假设 会话文件中部存在无法解析的事件行
  当 调用 session_summaries
  那么 该会话以携带 `degraded` 原因 corrupt 的条目出现且不中断其余会话列举

场景: header 行不可解析的会话呈现 corrupt 降级行（2026-10-06 批4c1 N-5 修订新增）
  测试:
    过滤: test_unparseable_header_degrades_its_row
    层级: 单元
  假设 会话文件首行（header）为无法解析的 JSON
  当 调用 session_summaries
  那么 该会话以携带 `degraded` 原因 corrupt 的降级行出现（身份=文件 stem，其余字段取 stamp 兜底），
    不再静默消失；文件 IO 失败（读取窗口内被删/无权限）仍走跳过语义——打不开的文件
    不是损坏会话（[194 修订 2026-10-06 批4c1，第三方复审 rollout N-5 用户定夺 a + 评审
    C4] 本合约意图「从静默剔除改为降级行显式呈现」随伸到 header 面；Io 与 Corrupt
    分流系评审 C4，防 readdir-读窗口竞态出幽灵行）

场景: 版本过新会话呈现 too-new 降级行并注记原因（2026-09-28 RO-9 修订新增）
  测试:
    过滤: test_list_face_too_new_degraded_row_reason
    层级: 单元
  假设 磁盘上存在版本号超出当前支持的会话文件
  当 调用 session_summaries
  那么 该会话以携带 `degraded` 原因 too-new 的条目出现且不中断其余会话列举

场景: 版本超出 u32 宽度的会话仍呈现 too-new 降级行而非消失（2026-09-28
  bff91a2 复审 F-5 修订新增）
  测试:
    过滤: test_list_face_u32_overflow_version_still_lists_too_new
    层级: 单元
  假设 会话 header 的 version 字段超出 `SessionVersion` 的 u32 宽度
  （typed 解析必然失败）
  当 调用 session_summaries
  那么 该行以 too-new 降级出现且行字段从原始 header 宽容提取
  （不再被 typed 解析失败静默剔除）

场景: picker 灰行渲染与恢复拒绝
  测试:
    过滤: test_picker_renders_degraded_row_and_refuses_enter
    层级: 单元
  假设 列表存在一条 `degraded` 条目
  当 picker 渲染该条目并对其按 Enter
  那么 灰行显示原因注记且恢复被拒并输出 notice 且活动会话不变

场景: facts 不可写不阻塞追加主路径
  测试:
    过滤: test_append_succeeds_when_facts_unwritable
    层级: 单元
    替身: facts 路径目录占位
  假设 会话的 `facts.json` 路径被同名目录占据
  当 向该会话 append 一条事件
  那么 jsonl 追加成功且事件完整且不产生错误外泄

场景: facts 原子替换无临时文件残留
  测试:
    过滤: test_facts_write_leaves_no_temp_file
    层级: 单元
  假设 会话存在且触发一次 facts 重建
  当 重建写回完成
  那么 sessions 目录内无 `.tmp` 后缀残留文件且 `facts.json` 为完整合法 JSON

场景: 单会话查询面走 facts 命中
  测试:
    过滤: test_single_session_queries_read_facts
    层级: 单元
  假设 会话已有与 jsonl 戳一致的 `facts.json` 且 `event_count` 为人为标记值
  当 调用 session_event_count 与 session_title
  那么 返回值来自 `facts.json` 标记值而非事件扫描

场景: continue 目标经 facts 路径保持不变
  测试:
    过滤: test_continue_target_uses_facts_path
    层级: 集成
    替身: 临时 store 真事件流
  假设 store 内多个会话中其一 mtime 最新且全部 facts 有效
  当 以 continue 面解析恢复目标
  那么 选中会话与 mtime 最新会话一致
  并且 启动检查对 closed 为 true 的最近会话不输出恢复提示
  并且 启动检查对 closed 为 false 的最近会话输出恢复提示

<!-- 来源: shadow-211-subagent-run-logs -->
### Rule: shadow-211-subagent-run-logs — 无归组场景收编（M3 全量搬定夺）


场景: 子代理逐轮明细落盘自包含（critical）
  标签: critical
  测试:
    过滤: test_subagent_log_self_contained_transcript
    层级: 单元
  假设 append_batch 收到含 origin 的混合批次（assistant 文本、tool_call、tool_result、turn_usage）
  当 分流执行
  那么 sessions 下 parent id 子目录内存在 subagent id 命名的 jsonl，含 header 行与全部命中事件、
  事件 seq 从 1 起稠密

场景: 父文件不承载子代理明细（critical）
  标签: critical
  测试:
    过滤: test_parent_session_free_of_child_transcript
    层级: 单元
  假设 同一混合批次含逐轮明细与六类白名单行
  当 分流执行后读回父会话文件
  那么 父文件仅含白名单 origin 行与 origin=None 行、无任何逐轮明细行

场景: header 自描述关联
  测试:
    过滤: test_subagent_log_header_carries_parent_binding
    层级: 单元
  假设 origin 带 subagent_id、agent_name、depth 与 parent_call_id
  当 首次落盘
  那么 首行 format 为 shadow-subagent-log 且 parent_session_id、subagent_id、agent_name、
  parent_call_id 与来源一致

场景: v19 无 parent_call_id 行仍落盘
  测试:
    过滤: test_v19_origin_without_parent_call_id_logs
    层级: 单元
  假设 origin.parent_call_id 为 None（v19 时代行）
  当 分流执行
  那么 header 的 parent_call_id 为 null 且事件行完整落盘

场景: 白名单摘要行子日志内同样落一份（2026-10-21 单写者修订：父面与子面各自单一写者）
  测试:
    过滤: test_whitelist_rows_also_land_in_child_log
    层级: 单元
  假设 批次含带 origin 的 subagent_start、subagent_usage、subagent_stop
  当 父面 append_batch 与子面 append_child_rows 各自写入同批
  那么 父 append_batch 不产生任何子日志
  并且 三行在父文件与子日志各存一份、内容一致

场景: 并行 fan-out 各归各文件
  测试:
    过滤: test_parallel_subagents_log_to_distinct_files
    层级: 单元
  假设 同一批次含两个不同 subagent_id 的 origin 事件
  当 分流执行
  那么 两个独立文件各自只含己方 subagent_id 的事件、互不串行

场景: 同批内孙代事件归属自身文件
  测试:
    过滤: test_grandchild_events_log_to_own_file
    层级: 单元
  假设 同一批次含 depth=1 与 depth=2 两个 subagent_id 的 origin 事件
  当 分流执行
  那么 孙代行落在以孙代 subagent_id 命名的文件且 depth 保持 2

场景: 续批追加编号稠密
  测试:
    过滤: test_subagent_log_appends_dense_across_batches
    层级: 单元
  假设 同一 subagent_id 的两个批次先后 append
  当 第二批分流执行
  那么 子日志 seq 接续第一批不断裂不重叠、既有行不被改写

场景: 无子代理不产生子目录
  测试:
    过滤: test_no_subagent_no_subagents_dir
    层级: 单元
  假设 会话仅 append origin=None 批次
  当 分流执行
  那么 该会话目录不存在、父文件照常落盘

场景: 会话列表不受子日志污染
  测试:
    过滤: test_session_list_ignores_subagent_dir
    层级: 单元
  假设 子日志文件已落盘
  当 session_ids 与 session_summaries 扫描
  那么 返回结果与无子日志时一致、子日志文件不作为会话出现

场景: debug 事件不落子日志
  测试:
    过滤: test_debug_trace_excluded_from_subagent_log
    层级: 单元
  假设 批次含带 origin 的 DebugTrace 事件
  当 分流执行
  那么 DebugTrace 不出现在子日志也不出现在父文件、批次内其余事件正常落盘

场景: resume 读回父会话不受子日志影响
  测试:
    过滤: test_resume_unaffected_by_subagent_logs
    层级: 单元
  假设 父会话已落盘且子日志存在
  当 store resume 该会话
  那么 载入事件集与无子日志时一致

场景: 默认开启无需配置
  测试:
    过滤: test_subagent_logging_default_on_without_config
    层级: 单元
  假设 会话以默认构造的 SessionStore 落盘、无任何配置步骤
  当 含 origin 事件的批次 append
  那么 子日志文件直接存在（默认开启无开关决策）

场景: 子日志写失败不阻断父落盘
  测试:
    过滤: test_subagent_log_failure_does_not_block_parent
    替身: occupied_path_directory
    层级: 单元
  假设 子日志文件路径被同名目录占位（子日志写必失败）
  当 含 origin 事件的批次 append
  那么 append 返回 Ok 且父文件照常承载白名单行（失败保底决策）

场景: 父面不分流、子行重投恰落一次（2026-10-21 单写者修订：子日志唯一写者=生产侧 append_child_rows）
  测试:
    过滤: test_child_rows_retry_lands_once_and_parent_never_diverts
    层级: 单元
  假设 一行带 origin 的 subagent_stop
  当 先经 append_batch 写父面，再经 append_child_rows 写入并原样重投一次，再对未知会话 append_child_rows
  那么 父面写入后 subagents 目录不存在
  并且 子日志恰好一份 header 一份事件行且 seq 为 1
  并且 未知会话返回 NotFound

场景: 非法会话 id 零文件系统副作用
  测试:
    过滤: test_invalid_session_id_no_filesystem_side_effect
    层级: 单元
  假设 append_batch 收到字符集非法的会话 id（含 .. 或 /）
  当 批次 append
  那么 返回 SessionIdInvalid 且 store 根内外均无新建目录

场景: 单子日志失败兄弟照常落盘
  测试:
    过滤: test_sibling_child_log_survives_one_child_failure
    层级: 单元
  假设 同批两个子代理、首个子日志路径被目录占位（写必失败）
  当 分流执行
  那么 append 返回 Ok、被占路径保持目录、兄弟子日志照常承载己方行

场景: 跨实例续批编号仍稠密
  测试:
    过滤: test_child_log_dense_across_store_instances
    层级: 单元
  假设 同一根先后构造两个 SessionStore 实例、同一子代理跨实例续批
  当 第二实例分流执行
  那么 子日志恰一行 header、事件 seq 全程为 1 起稠密

场景: 全 live-only 批并发分流子日志仍稠密（2026-09-28 rollout 审核 RO-6
  修订新增：早退分支的子日志分流同样在父会话进程内互斥下执行——
  「子锁只在父锁下获取」对父面与早退两条路径为真）
  测试:
    过滤: test_concurrent_live_only_batches_child_log_dense
    层级: 单元
  当 同一 store 实例的两个克隆句柄并发向同一会话推全 live-only 子代理增量批
  那么 子日志事件 seq 无重复且为稠密前缀（2026-09-28 bff91a2 复审 F-7 修订：
  原文「与分流批次总数一致」超出测试见证——合约 213 去重游标下体量不作担保，
  先到的 (ts,seq) 游标可把后到的整批合法丢弃；见证是稠密非体量）

场景: Windows 保留设备名 id 不安全
  测试:
    过滤: test_child_id_path_safety
    层级: 单元
  假设 child id 为 CON、nul、Com1、lpt9 之一
  当 child_id_is_path_safe 判定
  那么 全部返回 false 且 console 与 null-object 返回 true

场景: 合并 run 重报价不重写尾部
  测试:
    过滤: test_child_log_divert_dedup_survives_consolidated_runs
    层级: 单元
  假设 同一 text-delta run 随 mid-turn 批与回合尾批两次到达分流
  当 第二次分流执行
  那么 日志恰一条合并行（游标取写入侧源事件，非文件末行的 run 头 ts）

场景: 同 ts 新 seq 事件不被游标吞掉
  测试:
    过滤: test_child_log_divert_keeps_same_ts_newer_seq_event
    层级: 单元
  假设 新事件 ts 恰等于游标 ts 而 seq 更大
  当 分流过滤（(ts, seq) 字典序）
  那么 该事件照常落地（严格 ts 过滤的永久丢行排除）
<!-- lint-ack: bdd-rule-grouping — 修复合约平铺场景，与 105/187/206/208/209 既有修复合约结构一致，无 Rule 提升面 -->
