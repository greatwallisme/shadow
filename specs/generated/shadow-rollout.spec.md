spec: capability
name: "shadow-rollout"
tags: [capability]
satisfies: [REQ-SHADOW-011, REQ-SHADOW-031, REQ-SHADOW-DEBUG]
---

## 意图

会话持久化（合约 003/034/046/057/155/178/187/192/193/194/196/199/205/213）。
**文件即状态**：`<project>/.shadow/sessions/<id>.jsonl` 首行是 `SessionHeader`，其后每行一个
`Event`；零数据库依赖。

它保证四件事：

1. **追加是 O(1) 且不丢。** 热路径只付撕裂尾窗口的读取代价（`/proc/self/io` 的 rchar 计量可以证明
   ——页缓存命中同样计入，所以整文件重读藏不住）；计数缓存插入在 `write_all` 成功之后、`sync_all`
   容错检查之前（写成功但 sync 失败仍要推进计数，否则重试会用新 seq 复制已写行）。
2. **写入即投影。** 持久化边界把 delta 折叠成整块事件（155），且按**目标文件的版本词汇**写：向
   v6 之前的文件追加只写该版本认识的事件类型，图像词汇向 v8 之前的文件降级为摘要行——老读者
   只应看到它定义的词汇，而不是 `VersionTooNew` 或 Corrupt。子代理载荷流永不落盘，但它的生命周期
   / 用量 / 失败记录逐字落盘（委派失败是操作者可见记录的一部分）。
3. **加载必经合约迁移。** 读面与列表面都走 `migrate_session` 的同一条单变换（`EventRewrite` 步
   按构造可达每个加载）；版本高于当前支持的是 `VersionTooNew`（与加载面同一词汇）；只有**缺失**
   version 才是 v0 遗留文件。`CURRENT_SESSION_VERSION` bump 必须与 `shadow-contract` 迁移步同批。
4. **导出必须脱敏到族的粒度。** `redact_event` 的 match 编译期穷尽（无兜底，新增变体漏臂即编译错）；
   每个审计族跑真 export 的行为见证守卫钉住覆盖——名称对照守卫在编译期穷尽下是恒真的，所以已退役。

fork / 检查点 / 提交历史：fork 在零点即空前缀、seq 从 1 起、画像继承；检查点事实走 fork 父链；
提交历史有 100 条上限、锁覆盖**每一次**提交（不只是两个都在上限的情形）。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-rollout/**：：；`store.rs`（append / append_batch / 迁移接线 / fork / 列表事实 / 标题 / 清扫 / 导出投影）；`history.rs`（提交历史：上限、锁、去重语义）；`atomic.rs`（staging + rename 原子写）；`flock.rs`（目录 flock 守卫）；`subagent_log.rs`（子代理运行日志读写）；`lib.rs`

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁引入 SQLite 或任何嵌入式数据库（会话 = append-only JSONL，纯文件）
- 禁让 resume 绕过迁移路径（M4 评审教训：曾有 resume 绕过迁移的断层）；列表事实同样必须走 同一变换，不得从原始盘上字节派生
- 禁把版本高于当前支持的文件读成 Corrupt（必须 `VersionTooNew`，与加载面同一词汇）
- 禁把「存在但非整数」的 version 折叠成 v0（只有**缺失**才是 v0 遗留）
- 禁在追加时绕过持久化投影（`consolidate_deltas` 是唯一入口，有结构守卫）
- 禁向旧版本文件写入该版本不认识的事件类型（图像词汇必须降级）
- 禁让子代理载荷流落进会话文件（生命周期 / 用量 / 失败记录才落）
- 禁让 `debug_trace` 行进入会话（live-only）
- 禁在 write_all 之前推进计数缓存，也禁在 sync 容错检查之后才推进（重试会复制已写行）
- 禁让追加退化成整文件重读（热路径只付撕裂尾窗口）
- 禁让导出漏掉任一审计族、或用 `other` 兜底（match 必须编译期穷尽）
- 禁让自由文本族按直通导出（用户提示 / 压缩摘要 / 错误消息 / 钩子正文 / 权限文本 / 诊断 summary+preview 都必须清洗）
- 禁让 `bash_exec` 的输出进入导出（命令消毒、输出整体丢弃——任意机器文本无法被凭据形状洗净）
- 禁让会话文件或目录权限不是 0600 / 0700（JSONL 里是完整提示文本与工具载荷）；已存在的宽松目录 必须就地收紧
- 禁让清洗移除 id（提交历史无去重：两条相同提交都要落）
- 禁让 `CURRENT_SESSION_VERSION` 单独 bump 而不配对 `shadow-contract` 迁移步
- 禁让 staging 残留跨崩溃累积（清扫要移除）
- 禁让事实回写的戳描述「扫描后的文件」（必须描述扫描**读到**的内容）

## 完成条件

### Rule: rollout-debug-row — 落盘批次的调试行

库 crate 不得直接写进程 stderr：`eprintln!` 绕过调试面的档位门与文件轮转，还会插进活的 TUI
帧中间，且无法被断言。本 crate 曾是全仓唯一一处生产违规（会话 flush 的 fsync 告警）。

持久化是「回合结束时到底慢在哪」的第一个嫌疑面。

场景: 每批一行、空批零行 等 1 项见证
  标签: critical
  测试:
    过滤: test_append_batch_reports_one_store_row
    层级: 单元
  假设 一个装了 `CollectingSink` 的 store
  当 依次追加空批与非空批
  那么 空批零行；非空批恰好一行、通道为 `store`，message 含行数与 `ok` 字段

### Rule: session-write — 写入与恢复

场景: 事件 append-only 写入 等 3 项见证
  标签: critical
  测试:
    过滤: test_append_only_write
    过滤: test_resume_restores_context
    过滤: test_fork_inherits_parent_prefix
    层级: 集成
  假设 事件 append-only 写入：一个进行中的会话；resume 恢复：已持久化的会话 A 且已知其 `session_id`；fork 继承父前缀：会话含事件 1..5
  当 事件 append-only 写入：产生 3 个事件并落盘到 `.jsonl` 文件；resume 恢复：以 `--resume <session_id>` 启动；fork 继承父前缀：在事件 3 处 `fork` 出子分支
  那么 以下各条同时成立：
    - 事件 append-only 写入：文件含 3 行 UTF-8 JSON、每行可被 `serde_json` 解析，且后续写入为 `append-only` 追加
    - resume 恢复：加载全部历史事件且上下文续接
    - fork 继承父前缀：子分支事件流以事件 1..3 开头

### Rule: session-integrity — 完整性与约束

场景: 版本自动迁移 等 6 项见证
  测试:
    过滤: test_version_auto_migration
    过滤: test_corrupt_file_rejected
    过滤: test_no_db_dependency
    过滤: test_session_events_exportable
    过滤: test_append_batch_concurrent_seq_monotonic
    过滤: test_append_unknown_session_id_no_file_created
    层级: 单元
  假设 版本自动迁移：旧版本会话文件（v1 格式）；损坏文件拒绝加载：一个含非法 JSON 行的会话文件；无数据库依赖：shadow-rollout 的 Cargo.toml；事件导出供审计：含多条事件的会话；未知会话 id 追加零文件副作用：一个从未创建过的合法格式 session_id
  当 版本自动迁移：加载；损坏文件拒绝加载：加载；无数据库依赖：检索 sqlite / rusqlite / sled 依赖；事件导出供审计：导出事件流；append 进程内互斥——并发 append seq 严格单调：两个任务对同一 store 的同一会话并发 `append_batch`；未知会话 id 追加零文件副作用：对其调用 `append` 与 `append_batch`
  那么 以下各条同时成立：
    - 版本自动迁移：按 `version` 迁移链自动升到当前版本且事件数量不变
    - 损坏文件拒绝加载：返回明确错误且不写回损坏文件
    - 无数据库依赖：不存在对应依赖
    - 事件导出供审计：输出每条事件记录且可被审计复用
    - append 进程内互斥——并发 append seq 严格单调：落盘 seq 无重复且严格递增，计数缓存与磁盘行数一致 （进程内互斥生效——第二写方不再复算同一 start_seq）
    - 未知会话 id 追加零文件副作用：两者均返回 `NotFound` 且 sessions 目录下不产生任何文件

### Rule: resume-cycle-guard — resume 环检测

场景: 自指父链被拒绝 等 2 项见证
  标签: critical
  测试:
    过滤: test_resume_self_parent_cycle_detected
    过滤: test_resume_two_way_cycle_detected
    层级: 单元
  假设 自指父链被拒绝：session 头 `parent_id` 等于自身 id；A↔B 互指被拒绝：session a 的 parent_id=b 且 b 的 parent_id=a
  当 自指父链被拒绝：调用 resume；A↔B 互指被拒绝：调用 resume(a)
  那么 以下各条同时成立：
    - 自指父链被拒绝：返回明确错误而非无限循环
    - A↔B 互指被拒绝：返回明确错误而非无限循环

### Rule: session-id-validation — 会话 id 防穿越

场景: 穿越 id 被拒绝 等 2 项见证
  标签: critical
  测试:
    过滤: test_session_path_rejects_traversal_id
    过滤: test_session_path_accepts_valid_id
    层级: 单元
  假设 会话根目录；两个 session_id 取值：`../../../victim` 与 `a1b2-c3d4_e5`
  当 穿越 id 被拒绝：以 `../../../victim` 为 session_id 调用 session_path/append；合法 id 正常：以 `a1b2-c3d4_e5` 为 session_id
  那么 以下各条同时成立：
    - 穿越 id 被拒绝：返回校验错误且不读写会话目录外路径
    - 合法 id 正常：路径为 `<sessions>/a1b2-c3d4_e5.jsonl`

### Rule: append-not-quadratic — 追加不读全文件

场景: 计数缓存热路径上的追加 seq 正确 等 2 项见证
  标签: critical
  测试:
    过滤: test_appends_land_on_warm_count_cache
    过滤: test_warm_cache_appends_do_not_reread_file
    层级: 单元
  假设 计数缓存热路径上的追加 seq 正确：会话文件已有大批事件（计数缓存已预热）；帽下热路径追加不整文件重读：会话文件大于 256KB 尾窗且计数缓存已预热
  当 计数缓存热路径上的追加 seq 正确：连续追加多次且 `fork_point` 为根会话（无父）；帽下热路径追加不整文件重读：连续追加 50 次
  那么 以下各条同时成立：
    - 计数缓存热路径上的追加 seq 正确：每次追加落盘且 seq 严格连续、读取所见与追加次数一致
    - 帽下热路径追加不整文件重读：读字节增量在尾窗预算内（每次追加只付尾窗读；计数缓存失守回落 `count_events` 全数会读出约 50 倍文件体积，rchar 对页缓存命中 同样计数、无法被缓存掩盖）——该 O(1) 由真实读量计量见证，不是散文断言

### Rule: concurrent-writer-seq — 并发写 seq 唯一

场景: 外部写者追加后 seq 不重复（critical）
  标签: critical
  测试:
    过滤: test_external_writer_appended_seq_no_collision
    层级: 单元
  假设 缓存已命中后再有外部进程追加了事件
  当 本地追加且 `cached_count` 命中校验到文件变化
  那么 seq 基于最新文件内容分配，不产生重复 seq

### Rule: torn-line-recovery — 撕裂行可恢复

场景: 崩溃残留半行被修复 等 4 项见证
  标签: critical
  测试:
    过滤: test_torn_trailing_line_trimmed_on_read
    过滤: test_oversized_torn_tail_truncated_on_append
    过滤: test_oversized_legal_line_terminated_on_append
    过滤: test_append_event_readable_after_write
    层级: 单元
  假设 崩溃残留半行被修复：文件末尾存在不完整 JSON 行；超窗：文件末尾存在长度超过 256KB 尾窗、无换行结尾的撕裂残行；超窗合法无换行尾行被终止而非截断：文件末尾存在长度超过尾窗、无换行结尾但整体合法的 JSON 行
  当 崩溃残留半行被修复：读取/resume；超窗：追加前预处理（回扫定位真实行首并分类）后再追加、随后读取；超窗合法无换行尾行被终止而非截断：追加前预处理后再追加、随后读取；追加事件落盘可读：追加事件
  那么 以下各条同时成立：
    - 崩溃残留半行被修复：丢弃该半行并成功解析完整事件，而非整会话 Corrupt
    - 超窗：残行被截断至行首、新事件成为新尾行且会话成功加载（不再因补 `\n` 把可恢复会话钉成永久 Corrupt）
    - 超窗合法无换行尾行被终止而非截断：该行被补 `\n` 终止保留、新事件另起一行且两行均可解析
    - 追加事件落盘可读：事件内容立即可读回且读取所见与写入一致

### Rule: version-too-new-reachable — 版本门禁真实可达

场景: 过新版本返回明确错误
  测试:
    过滤: test_future_version_error_not_corrupt
    层级: 单元
  假设 会话文件 `version` 高于当前支持版本
  当 读取该会话
  那么 返回 `VersionTooNew` 明确错误而非笼统 `Corrupt`

### Rule: count-parity — count 与 read 对齐

场景: 含空行的会话 seq 不漂移
  测试:
    过滤: test_blank_line_no_seq_drift
    层级: 单元
  假设 会话文件含空行
  当 count_events 与 read_session
  那么 两者事件计数一致且后续追加 seq 连续

### Rule: session-dir-private — 会话目录私有

场景: 会话目录权限 0700
  测试:
    过滤: test_sessions_dir_permissions_0700
    层级: 单元
  当 创建会话目录
  那么 权限为 0700（组/其他不可读）

### Rule: append-newline-safe — 追加前保证行尾换行

场景: 无换行尾部后追加不产生拼接坏行 等 2 项见证
  标签: critical
  测试:
    过滤: test_append_after_no_newline_tail_no_concat
    过滤: test_append_after_torn_tail_seq_continuous
    层级: 集成
  假设 无换行尾部后追加不产生拼接坏行：会话文件末行为合法事件但无结尾换行；撕裂尾行 trim 后追加 seq 连续：崩溃留下撕裂尾行（无换行、解析失败）
  当 无换行尾部后追加不产生拼接坏行：追加一个新事件；撕裂尾行 trim 后追加 seq 连续：追加事件并重读
  那么 以下各条同时成立：
    - 无换行尾部后追加不产生拼接坏行：文件两事件各占一行且均可被 read_session 解析（不 Corrupt）
    - 撕裂尾行 trim 后追加 seq 连续：撕裂行被 trim 且新事件 seq 与完整事件连续（无跳号）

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

场景: 并发双写方 append 不产生重复 seq 等 2 项见证
  标签: critical
  测试:
    过滤: test_concurrent_append_no_duplicate_seq
    过滤: test_concurrent_cross_instance_append_no_duplicate_seq
    层级: 集成
  假设 并发双写方 append 不产生重复 seq：同一 store 实例的两个克隆句柄并发向同一会话 append；跨实例：两个独立 store 实例（unix，flock 生效）并发向同一会话 append
  当 并发双写方 append 不产生重复 seq：双方完成写入；跨实例：双方完成写入
  那么 以下各条同时成立：
    - 并发双写方 append 不产生重复 seq：文件无重复 seq 事件且可完整解析
    - 跨实例：文件无重复 seq 事件且可完整解析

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
  标签: critical
  测试:
    过滤: test_create_session_header_present_and_loadable
    层级: 集成
  当 create 会话并立即（无附加 append）检查磁盘
  那么 header 文件在盘、内容可读且会话可立即加载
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

场景: 命令串内 Bearer 凭证被脱敏 等 3 项见证
  标签: critical
  测试:
    过滤: test_export_redacts_token_in_command_string
    过滤: test_export_redaction_same_source_across_events
    过滤: test_export_keeps_benign_command
    层级: 集成
  假设 命令串内 Bearer 凭证被脱敏：ToolCall { tool_name: "bash", arguments: {"command": "curl -H 'Authorization: Bearer sk-live-abc123' https://api"} }；ToolCall 与 UserPrompt/PermissionDenied 脱敏同源同级：ToolCall.command、UserPrompt.text、PermissionDenied.reason 各含同一凭证串 `sk-live-abc123`；普通命令文本保持可读：ToolCall arguments 命令串为 `ls -la`
  当 命令串内 Bearer 凭证被脱敏：export(session, Jsonl)；ToolCall 与 UserPrompt/PermissionDenied 脱敏同源同级：export(session, Jsonl)；普通命令文本保持可读：export(session, Jsonl)
  那么 以下各条同时成立：
    - 命令串内 Bearer 凭证被脱敏：导出结果不含 `sk-live-abc123`（命令串经 sanitize_text 脱敏）
    - ToolCall 与 UserPrompt/PermissionDenied 脱敏同源同级：三个事件导出结果都不含该凭证串（同一 sanitize_text 单源）
    - 普通命令文本保持可读：导出结果保留 `ls -la` 原文（不误伤）

### Rule: checkpoint-rewind — checkpoint 回溯与清扫（contract 193 收编）

场景: v14 旧会话迁移合法 等 6 项见证
  测试:
    过滤: test_v14_session_migrates_to_v15
    过滤: test_session_sweep_deletes_expired_and_spares_active
    过滤: test_session_sweep_spares_fork_ancestors
    过滤: test_session_sweep_counts_per_file_failures
    过滤: test_session_sweep_spares_stale_active_ancestors
    过滤: test_resume_touch_keeps_resumed_chain_out_of_sweep
    层级: 集成
  假设 v14 旧会话迁移合法：会话文件 header version 为 14 且不含 FileCheckpoint 臂；活动会话豁免老化清理：活动会话文件 mtime 早于 30 天保留期；存活 fork 后代保护过期祖先：会话 B 由超过保留期的会话 A fork 派生且 B 为存活会话；单文件删除失败不中断清扫：两个过期会话中其一删除失败；过期活动会话的祖先豁免清扫：活动会话自身 mtime 超保留期且由同为过期的会话 fork 派生；resume 刷新存活线跨进程生效：过期链经 resume 装载且无任何活动豁免参数
  当 v14 旧会话迁移合法：恢复该会话；活动会话豁免老化清理：执行 sessions 清扫；存活 fork 后代保护过期祖先：执行 sessions 清扫（活动会话为 B）；单文件删除失败不中断清扫：执行 sessions 清扫；过期活动会话的祖先豁免清扫：执行 sessions 清扫（活动会话为该子代）；resume 刷新存活线跨进程生效：执行 sessions 清扫
  那么 以下各条同时成立：
    - v14 旧会话迁移合法：迁移路径执行且恢复成功且 migrated 记录含 15
    - 活动会话豁免老化清理：活动会话文件保留
    - 存活 fork 后代保护过期祖先：A 保留且 B 可正常 resume 与 checkpoint_facts
    - 单文件删除失败不中断清扫：其余照删且失败计入跳过计数
    - 过期活动会话的祖先豁免清扫：父链全保留且子代可正常 resume 拼接父前缀
    - resume 刷新存活线跨进程生效：链上文件因 mtime 被刷新全部豁免（并发进程同视野）

场景: 会话清扫连带回收工件 等 5 项见证
  测试:
    过滤: test_session_sweep_removes_sidecar_and_subagent_tree
    过滤: test_session_sweep_removes_todo_sidecar
    过滤: test_checkpoint_referenced_hashes_reads_own_lines_past_broken_chain
    过滤: test_checkpoint_referenced_hashes_skips_excluded_sessions
    过滤: test_referenced_mark_skips_sessions_older_than_oldest_blob
    层级: 单元
  假设 会话清扫连带回收工件：过期会话伴存 facts sidecar 与子代理日志树；会话清扫连带回收 todo 旁车：过期会话伴存 174 契约的 `<id>.todo.json`；mark 容忍断裂祖先链：后代会话的祖先文件已被删除且其自有 FileCheckpoint 在场；mark 排除将删会话使 dry-run 对账：skip 集含其一会话 id；mark 扫描跳过早于最老 blob 的会话：池内最老 blob mtime 为 T，存在 mtime 早于 T 的会话文件
  当 会话清扫连带回收工件：执行 sessions 清扫；会话清扫连带回收 todo 旁车：执行 sessions 清扫；mark 容忍断裂祖先链：构建 blob 引用集；mark 排除将删会话使 dry-run 对账：构建 blob 引用集；mark 扫描跳过早于最老 blob 的会话：构建 referenced mark
  那么 以下各条同时成立：
    - 会话清扫连带回收工件：工件随会话删除且字节计入报告（dry-run 同账不落盘）
    - 会话清扫连带回收 todo 旁车：todo 旁车随会话删除且字节计入两面报告（dry-run 同账不落盘） <!-- 2026-10-09 修订注（用户实测顺带发现的真缺口）：reaper 原只管 facts sidecar 与子代理树，todo 旁车成永久残留；session_artifact_bytes 与 reap_session_artifacts 双面补齐，红验先行（todo stub 字节入账） -->
    - mark 容忍断裂祖先链：后代自有引用照常入 mark（祖先缺失不使后代失明）
    - mark 排除将删会话使 dry-run 对账：被排除会话的哈希不入 mark 而其余照入
    - mark 扫描跳过早于最老 blob 的会话：早于 T 的会话文件不被读取（计数可见）且 mark 等价集不变（含新会话引用全保）

### Rule: session-list-facts-cache — 会话列表 facts 缓存（contract 194 收编）

场景: 戳一致时列表直接采信 facts 不扫描事件行 等 6 项见证
  测试:
    过滤: test_session_summaries_adopt_facts_on_stamp_match
    过滤: test_append_updates_facts_count_and_stamp
    过滤: test_title_set_updates_facts
    过滤: test_session_closed_updates_facts
    过滤: test_fork_writes_facts_with_inherited_count
    过滤: test_fork_child_listed_without_full_chain_rebuild
    层级: 单元
  假设 戳一致时列表直接采信 facts 不扫描事件行：会话已有与 jsonl 对账戳一致的 `facts.json` 且其中 `event_count` 为人为标记值；append 后 facts 计数与戳同步更新：会话存在且 facts 已建立；标题事件落盘同步更新 facts：会话存在且无标题；干净退出标记同步更新 facts：会话存在且 `closed` 为 false；fork 创建写入继承计数：父会话存在且事件数大于 0；零事件 fork 子会话列表不经全链重建：祖先链为千事件祖会话经两级 fork 派生出零事件孙会话
  当 戳一致时列表直接采信 facts 不扫描事件行：调用 session_summaries；append 后 facts 计数与戳同步更新：向该会话 append 一条事件；标题事件落盘同步更新 facts：追加 source 为 user 的 `SessionTitleSet` 事件；干净退出标记同步更新 facts：追加 `SessionClosed` 事件；fork 创建写入继承计数：对父会话执行 fork；零事件 fork 子会话列表不经全链重建：调用 session_summaries
  那么 以下各条同时成立：
    - 戳一致时列表直接采信 facts 不扫描事件行：返回的 `event_count` 为该标记值（证明读取自 `facts.json` 而非事件行扫描）；列表按 mtime 降序 + id 降序与现行排序一致
    - append 后 facts 计数与戳同步更新：`facts.json` 的 `event_count` 增加 1 且 `stamp` 与 jsonl 现值一致
    - 标题事件落盘同步更新 facts：`facts.json` 携带该标题且来源为 user
    - 干净退出标记同步更新 facts：`facts.json` 的 `closed` 变为 true
    - fork 创建写入继承计数：子会话 `facts.json` 的 `inherited_count` 等于 fork 点 seq 且文件即时存在
    - 零事件 fork 子会话列表不经全链重建：孙会话出现在列表且 `event_count` 等于其 `inherited_count`；`resume()` 全链读回不被列表路径触发

场景: facts 缺失降级全扫描并写回 等 6 项见证
  测试:
    过滤: test_missing_facts_triggers_rebuild_and_writeback
    过滤: test_stale_stamp_falls_back_to_full_scan
    过滤: test_corrupt_facts_falls_back_to_full_scan
    过滤: test_oversized_session_degraded_row
    过滤: test_corrupt_session_degraded_row
    过滤: test_unparseable_header_degrades_its_row
    层级: 单元
  假设 facts 缺失降级全扫描并写回：会话 jsonl 存在而 `facts.json` 被删除；截过期降级全扫描且值正确：会话追加过事件而 `facts.json` 的 `stamp` 停留在旧值；facts 损坏降级重建不崩溃：`facts.json` 内容为非法 JSON；超限会话呈现降级行并注记原因：store 内存在超过 `SESSION_SIZE_LIMIT` 的会话文件；损坏会话呈现降级行并注记原因：会话文件中部存在无法解析的事件行；header 行不可解析的会话呈现 corrupt 降级行：会话文件首行（header）为无法解析的 JSON
  当 facts 缺失降级全扫描并写回：调用 session_summaries；截过期降级全扫描且值正确：调用 session_summaries；facts 损坏降级重建不崩溃：调用 session_summaries；超限会话呈现降级行并注记原因：调用 session_summaries；损坏会话呈现降级行并注记原因：调用 session_summaries；header 行不可解析的会话呈现 corrupt 降级行：调用 session_summaries
  那么 以下各条同时成立：
    - facts 缺失降级全扫描并写回：列表字段与现行全扫描语义一致且 `facts.json` 被重建写回
    - 截过期降级全扫描且值正确：该会话字段按事件流实际值返回且 `facts.json` 被重建
    - facts 损坏降级重建不崩溃：列表正常返回且 `facts.json` 被重建为合法内容
    - 超限会话呈现降级行并注记原因：该会话以携带 `degraded` 原因 oversized 的条目出现且文件内容不被读取
    - 损坏会话呈现降级行并注记原因：该会话以携带 `degraded` 原因 corrupt 的条目出现且不中断其余会话列举
    - header 行不可解析的会话呈现 corrupt 降级行：该会话以携带 `degraded` 原因 corrupt 的降级行出现（身份=文件 stem，其余字段取 stamp 兜底）， 不再静默消失；文件 IO 失败（读取窗口内被删/无权限）仍走跳过语义——打不开的文件 不是损坏会话（[194 修订 2026-10-06 批4c1，第三方复审 rollout N-5 用户定夺 a + 评审 C4] 本合约意图「从静默剔除改为降级行显式呈现」随伸到 header 面；Io 与 Corrupt 分流系评审 C4，防 readdir-读窗口竞态出幽灵行）

场景: 版本过新会话呈现 too-new 降级行并注记原因 等 5 项见证
  测试:
    过滤: test_list_face_too_new_degraded_row_reason
    过滤: test_list_face_u32_overflow_version_still_lists_too_new
    过滤: test_append_succeeds_when_facts_unwritable
    过滤: test_facts_write_leaves_no_temp_file
    过滤: test_single_session_queries_read_facts
    层级: 单元
  假设 版本过新会话呈现 too-new 降级行并注记原因：磁盘上存在版本号超出当前支持的会话文件；版本超出 u32 宽度的会话仍呈现 too-new 降级行而非消失：会话 header 的 version 字段超出 `SessionVersion` 的 u32 宽度 （typed 解析必然失败）；facts 不可写不阻塞追加主路径：会话的 `facts.json` 路径被同名目录占据；facts 原子替换无临时文件残留：会话存在且触发一次 facts 重建；单会话查询面走 facts 命中：会话已有与 jsonl 戳一致的 `facts.json` 且 `event_count` 为人为标记值
  当 版本过新会话呈现 too-new 降级行并注记原因：调用 session_summaries；版本超出 u32 宽度的会话仍呈现 too-new 降级行而非消失：调用 session_summaries；facts 不可写不阻塞追加主路径：向该会话 append 一条事件；facts 原子替换无临时文件残留：重建写回完成；单会话查询面走 facts 命中：调用 session_event_count 与 session_title
  那么 以下各条同时成立：
    - 版本过新会话呈现 too-new 降级行并注记原因：该会话以携带 `degraded` 原因 too-new 的条目出现且不中断其余会话列举
    - 版本超出 u32 宽度的会话仍呈现 too-new 降级行而非消失：该行以 too-new 降级出现且行字段从原始 header 宽容提取 （不再被 typed 解析失败静默剔除）
    - facts 不可写不阻塞追加主路径：jsonl 追加成功且事件完整且不产生错误外泄
    - facts 原子替换无临时文件残留：sessions 目录内无 `.tmp` 后缀残留文件且 `facts.json` 为完整合法 JSON
    - 单会话查询面走 facts 命中：返回值来自 `facts.json` 标记值而非事件扫描

### Rule: subagent-run-logs — 子代理逐轮运行日志（contract 211 收编）

场景: 子代理逐轮明细落盘自包含 等 6 项见证
  标签: critical
  测试:
    过滤: test_subagent_log_self_contained_transcript
    过滤: test_parent_session_free_of_child_transcript
    过滤: test_subagent_log_header_carries_parent_binding
    过滤: test_v19_origin_without_parent_call_id_logs
    过滤: test_whitelist_rows_also_land_in_child_log
    过滤: test_parallel_subagents_log_to_distinct_files
    层级: 单元
  假设 子代理逐轮明细落盘自包含：append_batch 收到含 origin 的混合批次（assistant 文本、tool_call、tool_result、turn_usage）；父文件不承载子代理明细：同一混合批次含逐轮明细与六类白名单行；header 自描述关联：origin 带 subagent_id、agent_name、depth 与 parent_call_id；v19 无 parent_call_id 行仍落盘：origin.parent_call_id 为 None（v19 时代行）；白名单摘要行子日志内同样落一份：批次含带 origin 的 subagent_start、subagent_usage、subagent_stop；并行 fan-out 各归各文件：同一批次含两个不同 subagent_id 的 origin 事件
  当 子代理逐轮明细落盘自包含：分流执行；父文件不承载子代理明细：分流执行后读回父会话文件；header 自描述关联：首次落盘；v19 无 parent_call_id 行仍落盘：分流执行；白名单摘要行子日志内同样落一份：父面 append_batch 与子面 append_child_rows 各自写入同批；并行 fan-out 各归各文件：分流执行
  那么 以下各条同时成立：
    - 子代理逐轮明细落盘自包含：sessions 下 parent id 子目录内存在 subagent id 命名的 jsonl，含 header 行与全部命中事件、 事件 seq 从 1 起稠密
    - 父文件不承载子代理明细：父文件仅含白名单 origin 行与 origin=None 行、无任何逐轮明细行
    - header 自描述关联：首行 format 为 shadow-subagent-log 且 parent_session_id、subagent_id、agent_name、 parent_call_id 与来源一致
    - v19 无 parent_call_id 行仍落盘：header 的 parent_call_id 为 null 且事件行完整落盘
    - 白名单摘要行子日志内同样落一份：父 append_batch 不产生任何子日志；三行在父文件与子日志各存一份、内容一致
    - 并行 fan-out 各归各文件：两个独立文件各自只含己方 subagent_id 的事件、互不串行

场景: 同批内孙代事件归属自身文件 等 6 项见证
  测试:
    过滤: test_grandchild_events_log_to_own_file
    过滤: test_subagent_log_appends_dense_across_batches
    过滤: test_no_subagent_no_subagents_dir
    过滤: test_session_list_ignores_subagent_dir
    过滤: test_debug_trace_excluded_from_subagent_log
    过滤: test_resume_unaffected_by_subagent_logs
    层级: 单元
  假设 同批内孙代事件归属自身文件：同一批次含 depth=1 与 depth=2 两个 subagent_id 的 origin 事件；续批追加编号稠密：同一 subagent_id 的两个批次先后 append；无子代理不产生子目录：会话仅 append origin=None 批次；会话列表不受子日志污染：子日志文件已落盘；debug 事件不落子日志：批次含带 origin 的 DebugTrace 事件；resume 读回父会话不受子日志影响：父会话已落盘且子日志存在
  当 同批内孙代事件归属自身文件：分流执行；续批追加编号稠密：第二批分流执行；无子代理不产生子目录：分流执行；会话列表不受子日志污染：session_ids 与 session_summaries 扫描；debug 事件不落子日志：分流执行；resume 读回父会话不受子日志影响：store resume 该会话
  那么 以下各条同时成立：
    - 同批内孙代事件归属自身文件：孙代行落在以孙代 subagent_id 命名的文件且 depth 保持 2
    - 续批追加编号稠密：子日志 seq 接续第一批不断裂不重叠、既有行不被改写
    - 无子代理不产生子目录：该会话目录不存在、父文件照常落盘
    - 会话列表不受子日志污染：返回结果与无子日志时一致、子日志文件不作为会话出现
    - debug 事件不落子日志：DebugTrace 不出现在子日志也不出现在父文件、批次内其余事件正常落盘
    - resume 读回父会话不受子日志影响：载入事件集与无子日志时一致

场景: 默认开启无需配置 等 6 项见证
  测试:
    过滤: test_subagent_logging_default_on_without_config
    过滤: test_subagent_log_failure_does_not_block_parent
    过滤: test_child_rows_retry_lands_once_and_parent_never_diverts
    过滤: test_invalid_session_id_no_filesystem_side_effect
    过滤: test_sibling_child_log_survives_one_child_failure
    过滤: test_child_log_dense_across_store_instances
    层级: 单元
  假设 默认开启无需配置：会话以默认构造的 SessionStore 落盘、无任何配置步骤；子日志写失败不阻断父落盘：子日志文件路径被同名目录占位（子日志写必失败）；父面不分流、子行重投恰落一次：一行带 origin 的 subagent_stop；非法会话 id 零文件系统副作用：append_batch 收到字符集非法的会话 id（含 .. 或 /）；单子日志失败兄弟照常落盘：同批两个子代理、首个子日志路径被目录占位（写必失败）；跨实例续批编号仍稠密：同一根先后构造两个 SessionStore 实例、同一子代理跨实例续批
  当 默认开启无需配置：含 origin 事件的批次 append；子日志写失败不阻断父落盘：含 origin 事件的批次 append；父面不分流、子行重投恰落一次：先经 append_batch 写父面，再经 append_child_rows 写入并原样重投一次，再对未知会话 append_child_rows；非法会话 id 零文件系统副作用：批次 append；单子日志失败兄弟照常落盘：分流执行；跨实例续批编号仍稠密：第二实例分流执行
  那么 以下各条同时成立：
    - 默认开启无需配置：子日志文件直接存在（默认开启无开关决策）
    - 子日志写失败不阻断父落盘：append 返回 Ok 且父文件照常承载白名单行（失败保底决策）
    - 父面不分流、子行重投恰落一次：父面写入后 subagents 目录不存在；子日志恰好一份 header 一份事件行且 seq 为 1；未知会话返回 NotFound
    - 非法会话 id 零文件系统副作用：返回 SessionIdInvalid 且 store 根内外均无新建目录
    - 单子日志失败兄弟照常落盘：append 返回 Ok、被占路径保持目录、兄弟子日志照常承载己方行
    - 跨实例续批编号仍稠密：子日志恰一行 header、事件 seq 全程为 1 起稠密

场景: 全 live-only 批并发分流子日志仍稠密 等 4 项见证
  测试:
    过滤: test_concurrent_live_only_batches_child_log_dense
    过滤: test_child_id_path_safety
    过滤: test_child_log_divert_dedup_survives_consolidated_runs
    过滤: test_child_log_divert_keeps_same_ts_newer_seq_event
    层级: 单元
  假设 Windows 保留设备名 id 不安全：child id 为 CON、nul、Com1、lpt9 之一；合并 run 重报价不重写尾部：同一 text-delta run 随 mid-turn 批与回合尾批两次到达分流；同 ts 新 seq 事件不被游标吞掉：新事件 ts 恰等于游标 ts 而 seq 更大
  当 全 live-only 批并发分流子日志仍稠密：同一 store 实例的两个克隆句柄并发向同一会话推全 live-only 子代理增量批；Windows 保留设备名 id 不安全：child_id_is_path_safe 判定；合并 run 重报价不重写尾部：第二次分流执行；同 ts 新 seq 事件不被游标吞掉：分流过滤（(ts, seq) 字典序）
  那么 以下各条同时成立：
    - 全 live-only 批并发分流子日志仍稠密：子日志事件 seq 无重复且为稠密前缀（2026-09-28 bff91a2 复审 F-7 修订： 原文「与分流批次总数一致」超出测试见证——合约 213 去重游标下体量不作担保， 先到的 (ts,seq) 游标可把后到的整批合法丢弃；见证是稠密非体量）
    - Windows 保留设备名 id 不安全：全部返回 false 且 console 与 null-object 返回 true
    - 合并 run 重报价不重写尾部：日志恰一条合并行（游标取写入侧源事件，非文件末行的 run 头 ts）
    - 同 ts 新 seq 事件不被游标吞掉：该事件照常落地（严格 ts 过滤的永久丢行排除） <!-- lint-ack: bdd-rule-grouping — 修复合约平铺场景，与 105/187/206/208/209 既有修复合约结构一致，无 Rule 提升面 -->

### Rule: persist-projection — 追加时的持久化投影

场景: 投影把 delta 折叠成整块事件 等 6 项见证
  标签: critical
  测试:
    过滤: test_append_batch_persists_consolidated_events
    过滤: test_append_batch_consolidates_production_shaped_indices
    过滤: test_consolidated_events_seq_continuous
    过滤: test_store_append_path_consolidates_structural
    过滤: test_append_batch_to_old_header_keeps_old_vocabulary
    过滤: test_image_events_downgrade_to_old_header
    层级: 单元
  假设 投影把 delta 折叠成整块事件：一个批次含六条 delta（三条推理、三条同分支文本）；生产形态的递增索引也合并：生产驱动给每条文本 delta 分配严格递增的 fragment 索引；合并后 seq 连续：一个被合并成单行的批次，随后再追加一条单事件；追加路径必经投影：store 源码的 append_batch 生产体；旧头文件保持旧词汇：向一个 v6 之前的会话文件追加一批 delta；图像事件向旧头降级：一批携带 v8 图像词汇的事件要写进 v8 之前的文件
  当 投影把 delta 折叠成整块事件：经 append_batch 落盘并读回；生产形态的递增索引也合并：投影；合并后 seq 连续：读回；追加路径必经投影：扫描；旧头文件保持旧词汇：落盘；图像事件向旧头降级：落盘
  那么 以下各条同时成立：
    - 投影把 delta 折叠成整块事件：落在文件里的恰是两条整块事件（文件里也只有两行数据）
    - 生产形态的递增索引也合并：递增的一段被合并成一个整块（「只认同索引」的旧形态会让每个碎片各占一行——真实会话里 出现过 1252 条单字符行）
    - 合并后 seq 连续：首行拿到第一个 seq，后续事件接着编号且无空洞
    - 追加路径必经投影：它调用 `consolidate_deltas`——没有任何持久化路径能绕过投影
    - 旧头文件保持旧词汇：合并结果按该文件自己的词汇写成一条完整文本 delta 行，绝不写成 v6 才有的类型 （老读者只应看到它认识的类型，而不是 VersionTooNew 或 Corrupt）
    - 图像事件向旧头降级：图像工具结果降级为其摘要 Inline 行，图像载体绝不进入无法表达它的 schema

场景: 子代理载荷不落盘、记录照落 等 6 项见证
  测试:
    过滤: test_append_batch_drops_subagent_payload_keeps_records
    过滤: test_append_batch_child_error_persists
    过滤: test_append_batch_payload_only_batch_is_noop
    过滤: test_debug_trace_not_persisted
    过滤: test_append_batch_sequential_seq
    过滤: test_count_events_ignores_header
    过滤: test_appends_land_on_warm_count_cache_57
    过滤: test_warm_cache_appends_do_not_reread_file_57
    层级: 单元
  假设 子代理载荷不落盘、记录照落：一个子代理回合产出的载荷流（带 origin 的 delta、工具调用与结果、它的 turn usage）；子代理错误记录必须落盘：一个归因到子代理的错误记录；纯载荷批次是空操作：一个只含 live-only 子代理载荷事件的批次；debug_trace 不入会话：一个含 debug_trace 行与其它行的批次；批内 seq 顺序分配：一个含 prompt / delta / usage 的批次，随后再来一批；计数缓存与热路径：一个重复追加的会话；以及统计事件数
  当 子代理载荷不落盘、记录照落：落盘；子代理错误记录必须落盘：落盘；纯载荷批次是空操作：落盘；debug_trace 不入会话：落盘；批内 seq 顺序分配：读回；计数缓存与热路径：追加并计数
  那么 以下各条同时成立：
    - 子代理载荷不落盘、记录照落：载荷流不进会话文件，而它的生命周期/用量/失败记录逐字落盘——不论哪种入口驱动该回合
    - 子代理错误记录必须落盘：该记录被持久化（委派失败是操作者可见记录的一部分），而该子代理的其余载荷流不落
    - 纯载荷批次是空操作：什么都不写；随后的父批次仍从文件的真实计数重新编号（提前返回不得污染计数缓存）
    - debug_trace 不入会话：debug_trace 被过滤掉（不论 origin），同批其它行不受影响且 seq 仍然稠密
    - 批内 seq 顺序分配：首批 seq 为 1,2,3，第二批接着编号
    - 计数缓存与热路径：计数不含头行；热路径只付出撕裂尾窗口的读取代价，不做整文件重读（用 `/proc/self/io` 的 rchar 计量，页缓存命中同样计入，所以整文件重读藏不住）

场景: 写入边界先推进计数再 sync 等 2 项见证
  测试:
    过滤: test_store_write_boundary_advances_count_before_sync_structural
    过滤: test_oversized_json_but_not_event_tail_truncated_on_append
    层级: 守卫
  假设 写入边界先推进计数再 sync：append 的生产体；大行在追加侧截断：一条超过 256KB、是合法 JSON 但不是合法 Event 的行
  当 写入边界先推进计数再 sync：扫描写入/同步的顺序；大行在追加侧截断：追加
  那么 以下各条同时成立：
    - 写入边界先推进计数再 sync：计数缓存插入发生在 write_all 成功之后、sync_all 容错检查之前——写成功但 sync 失败时计数 仍要推进，否则调用方重试会用新 seq 复制已写入的行
    - 大行在追加侧截断：它被截断（这是读面会 TRIM 的形态）；若原样落成一个以换行结尾的非法行，读面永远不会 trim 它，文件将永久 Corrupt

### Rule: rollout-migration-wiring — 迁移接线

场景: 读路径经合约单变换 等 6 项见证
  标签: critical
  测试:
    过滤: test_read_path_routes_lines_through_contract_migration
    过滤: test_list_face_routes_lines_through_contract_migration
    过滤: test_list_face_refuses_future_version_file
    过滤: test_v0_file_loads_through_migration
    过滤: test_resume_v13_session_migrates
    过滤: test_partial_wire_v16_persists_and_migrates
    层级: 单元
  假设 读路径经合约单变换：同一份磁盘字节；列表面经同一变换：同一份 v0 文件；列表面对未来版本降级：一个版本高于当前支持的文件；v0 真实文件可加载：一个真实的 v0 文件（无 `model` 字段）；v13 会话可恢复：一个 v14 之前的文件；部分压缩方言持久化并迁移：带 mode/from 与 mode/up_to 的事件，以及一条不含这些字段的 v15 行
  当 读路径经合约单变换：分别经 store 的加载与 `migrate_session`；列表面经同一变换：`read_list_facts` 扫描；列表面对未来版本降级：列表面扫描；v0 真实文件可加载：加载；v13 会话可恢复：恢复；部分压缩方言持久化并迁移：落盘并读回
  那么 以下各条同时成立：
    - 读路径经合约单变换：两者输出一致（含应用的版本集）——`EventRewrite` 步骤按构造可达每一个加载
    - 列表面经同一变换：它派生的事实与 `migrate_session` 后的事件一致（列表面永不与加载面分歧）
    - 列表面对未来版本降级：返回 `VersionTooNew`（与加载面同一词汇，行降级为「需升级」而不是误导性的 Corrupt）， 且在任何事件行被读之前就挡住
    - v0 真实文件可加载：model 取默认、版本升到当前、事件全数存活
    - v13 会话可恢复：头部走到当前版本且 `migrated` 记录应用的步骤，消费者按 raw_version 判断门控
    - 部分压缩方言持久化并迁移：前两者整块往返，v15 行经 serde 默认读成完整模式，v15→v16 是恒等步

场景: LSP 词汇两代恢复 等 2 项见证
  测试:
    过滤: test_lsp_wire_v17_resume_of_v16_session
    过滤: test_lsp_wire_v18_resume_of_v17_session
    过滤: test_model_null_header_row_degrades_not_disappears
    层级: 单元
  假设 LSP 词汇两代恢复：一个 v16 与一个 v17 的会话文件；`model: null` 的行降级而非消失：一个 `model: null` 的头行
  当 LSP 词汇两代恢复：分别恢复；`model: null` 的行降级而非消失：列表面扫描
  那么 以下各条同时成立：
    - LSP 词汇两代恢复：头部走到当前版本；v16 的提醒族事件保持语义、注入正文逐字节重放；v17 事件反序列化时 summary/preview 两字段为空而正文逐字节重放
    - `model: null` 的行降级而非消失：该行被降级（Corrupt）——不得用 `.ok()?` 把它丢掉，否则一个不可读会话会读成「不存在」

### Rule: rollout-fork — fork 与谱系

场景: fork 在零点即空前缀 等 6 项见证
  标签: critical
  测试:
    过滤: test_fork_at_zero_empty_prefix_and_seq_from_one
    过滤: test_fork_child_seq_continues
    过滤: test_grandchild_fork_seq_no_collision
    过滤: test_checkpoint_facts_walks_fork_parent_chain
    过滤: test_checkpoint_referenced_hashes_unions_sessions
    过滤: test_last_workspace_dirs_snapshot_scans_chain_descendant_first
    过滤: test_workspace_dirs_scan_prefilters_and_reverse_walks
    层级: 单元
  假设 fork 在零点即空前缀：一个 fork_at=0 的子会话（`/clear` 与 `/compact` 的续接形态）；子会话 seq 继续：父前缀 seq 1..3；孙会话不越界：一次两次 fork；检查点事实走 fork 父链：一个 fork 子会话；检查点引用哈希并集合：多个会话（含 fork 继承来的检查点）；工作目录快照按链取最近：一个没有自有快照的 fork 子会话，与一个自有快照的子会话
  当 fork 在零点即空前缀：读子会话；子会话 seq 继续：子会话追加两条；孙会话不越界：读孙会话；检查点事实走 fork 父链：取检查点事实；检查点引用哈希并集合：求 blob 清扫的保留集；工作目录快照按链取最近：读基线
  那么 以下各条同时成立：
    - fork 在零点即空前缀：它不继承任何父事件、自己的追加从 seq 1 开始，父会话仍可独立恢复，头部记录 fork 点
    - 子会话 seq 继续：seq 为 1..5 且无冲突
    - 孙会话不越界：只继承它自己 fork 点之前的前缀（父的第 3 条不被重复纳入），seq 保持唯一
    - 检查点事实走 fork 父链：它列出从父前缀继承的检查点（按追加顺序、各自配拼接后流中最近的提示）+ 自己的检查点
    - 检查点引用哈希并集合：它是所有会话检查点哈希的并集
    - 工作目录快照按链取最近：前者答父会话的快照（最近持有快照的文件胜出），后者自己的快照压过父的；扫描按字节速度跳过 非候选行并在最近快照处停止（不退回整文件反序列化的旧形态）

场景: 启动画像继承 等 2 项见证
  测试:
    过滤: test_fork_at_zero_inherits_profile
    过滤: test_fork_of_legacy_parent_without_profile_key_is_full
    过滤: test_fork_refuses_corrupt_parent_profile_loudly
    过滤: test_minimal_session_header_records_profile
    过滤: test_resume_legacy_session_without_profile_field_is_full
    过滤: test_header_reads_only_the_header_line
    过滤: test_header_version_probe_reads_first_line_only_shape
    层级: 单元
  假设 启动画像继承：Minimal 父会话；无 `startup_profile` 键的旧父会话；画像词被篡改的父会话；一个 Minimal 会话；头部只读首行：一个头部 + 若干事件的会话文件
  当 启动画像继承：分别 fork / 创建 / 恢复；头部只读首行：只读头部
  那么 以下各条同时成立：
    - 启动画像继承：子会话记录 Minimal；旧父会话按 serde 默认读成 Full、子也记 Full；篡改画像词是响亮的 Corrupt（绝不静默变成 Full 子会话）；Minimal 创建的头部写出该词而恢复原样读回
    - 头部只读首行：得到与恢复同一套严格解析的类型化头部（继承的画像随之而来）；id 缺失是响亮的 NotFound； 画像词损坏与严格恢复一样报 Corrupt（不搞第二套宽松词汇）

### Rule: rollout-list — 列表、标题与清扫

场景: 列表排序与跳过空文件 等 6 项见证
  测试:
    过滤: test_session_summaries_orders_titles_and_skips_empty
    过滤: test_session_title_read_face_and_corrupt_file_skip
    过滤: test_user_title_beats_auto_title
    过滤: test_resume_torn_tail_line_skipped
    过滤: test_startup_detects_unclean_exit
    过滤: test_picker_skips_oversized_files
    过滤: test_oversized_file_strict_faces_refuse_even_when_cache_stamped
    过滤: test_sweep_non_file_session_name_skips_consistently
    层级: 单元
  假设 列表排序与跳过空文件：多个会话文件（含只有头部的、含用户标题与自动标题的）；标题读取面与损坏文件：一个损坏文件与一个带用户标题的文件；撕裂尾行被排除：一个被崩溃截断最后一行的会话；不洁退出检测：一个「有内容 + 当前版本 + 从未关闭」的会话；超大文件严格面拒绝：一个被稀疏扩展到超过上限的会话；以及一次刚跨过上限的追加（缓存被戳到超大长度）；半冻结的会话名一致跳过：一个目录占用了 `<id>.jsonl` 这个名字
  当 列表排序与跳过空文件：列表；标题读取面与损坏文件：读标题；撕裂尾行被排除：列表；不洁退出检测：启动检测；超大文件严格面拒绝：列表 / 读；半冻结的会话名一致跳过：干跑与湿跑清扫
  那么 以下各条同时成立：
    - 列表排序与跳过空文件：最新在前、只有头部的跳过、用户标题不论追加位置都胜过自动标题、`first_prompt` 为折叠空白 并截断后的提示
    - 标题读取面与损坏文件：损坏文件返回 Err（由调用方决定跳过，不是静默否定）；用户标题在任何追加位置都胜出， 且自动标题生成器的存在性检查能看到它
    - 撕裂尾行被排除：该文件仍列出，撕裂尾不计入事件数
    - 不洁退出检测：判为不洁退出（三个限定条件都承重）
    - 超大文件严格面拒绝：内容从未被读取（大小门在任何内容读之前），会话降级列出而不是消失；即便缓存被戳成超大 长度，严格面仍答 TooLarge，绝不从该缓存返回 `Ok`
    - 半冻结的会话名一致跳过：两者都计为跳过（不得一个算「将删除」另一个算「跳过」）；活会话的子代理目录不计入

场景: 清扫移除崩溃临时残留 等 4 项见证
  测试:
    过滤: test_sweep_removes_crash_tmp_residue
    过滤: test_preexisting_loose_sessions_dir_tightened_to_0700
    过滤: test_session_file_permissions_0600
    过滤: test_facts_writeback_stamp_precedes_scan
    过滤: test_session_wire_version_reads_the_real_header
    层级: 单元
  假设 清扫移除崩溃临时残留：一个被杀死进程遗留在 `.jsonl` 之外的 staging 兄弟文件；会话目录与文件权限：一个已存在且权限宽松的会话目录；以及新建的会话文件；事实回写戳先于扫描：事实回写的实现；会话 wire 版本探测：一个降级头部的真实文件与一个缺失文件
  当 清扫移除崩溃临时残留：清扫；会话目录与文件权限：打开 store；事实回写戳先于扫描：扫描戳的取点；会话 wire 版本探测：探测版本
  那么 以下各条同时成立：
    - 清扫移除崩溃临时残留：超过保留期后它被移除并计数（否则每次崩溃留一个文件，无界增长）
    - 会话目录与文件权限：目录被就地收紧到 0700（创建模式只在创建时生效），文件本身为 0600——JSONL 里是完整提示文本 与工具载荷，不能只靠父目录的 0700
    - 事实回写戳先于扫描：戳描述的是扫描**读到**的内容而不是扫描后的文件——扫描期间发生的并发追加不得产出一个 戳匹配更新文件的 sidecar（那个 sidecar 会被当作权威而内容已陈旧）
    - 会话 wire 版本探测：真实文件答它自己的头部版本（降级的头读作那个年代）；缺失文件默认当前版本

### Rule: rollout-header-guard — 头部读取壁垒

场景: 头部读取有界 等 2 项见证
  标签: critical
  测试:
    过滤: test_header_line_bounded_on_newline_free_file
    过滤: test_header_line_reader_is_bounded_structural
    过滤: test_header_line_fork_point_stays_valid_json
    层级: 守卫
  假设 头部读取有界：一个完全没有换行的巨型单行文件；fork 点嵌入保持合法 JSON：一次 fork 写出的头部行
  当 头部读取有界：读头部；fork 点嵌入保持合法 JSON：解析
  那么 以下各条同时成立：
    - 头部读取有界：有界读取器报 Corrupt 而不是把整个文件读进来；结构守卫钉住读取器使用带上限的读法 （行为面无法区分——旧的无界读取器同样会因头部 JSON 解析失败而报错——所以必须有这条结构钉）
    - fork 点嵌入保持合法 JSON：头部仍是合法 JSON 且 fork 点字段位于顶层（不是靠修剪花括号的把戏）

### Rule: rollout-history — 提交历史

场景: 历史裁剪到一百条 等 6 项见证
  测试:
    过滤: test_history_trimmed_to_100
    过滤: test_append_refuses_blank_display
    过滤: test_entry_shape_roundtrip
    过滤: test_consecutive_duplicate_submits_both_recorded
    过滤: test_history_reader_skips_corrupt_line
    过滤: test_current_session_entries_first
    层级: 单元
  假设 历史裁剪到一百条：连续提交超过 100 条；空白行拒绝：提交一条纯空白；条目形状固定：一条提交；无去重：连续提交两条完全相同的文本；损坏行跳过：文件里夹了一行损坏内容；当前会话条目优先：多个会话的条目混合
  当 历史裁剪到一百条：读文件；空白行拒绝：追加；条目形状固定：序列化再解析；无去重：读历史；损坏行跳过：读；当前会话条目优先：召回
  那么 以下各条同时成立：
    - 历史裁剪到一百条：最多 100 条，最旧的被裁掉、最新的在尾部（断言落在**解析后**的条目上——按原始字符串判会 恒真）
    - 空白行拒绝：不创建文件、`recent` 为空（空行永不进入历史）
    - 条目形状固定：落盘形状恰为 `{display, session, ts}` 三个键（多一个字段就是 wire 面变更）
    - 无去重：两条都在（历史是记录，不是集合）
    - 损坏行跳过：跳过该行，其余仍可用（顺序保持最新在前）
    - 当前会话条目优先：当前会话的条目排在其它会话之前，各组内最新在前

场景: 并发追加不丢条目
  测试:
    过滤: test_concurrent_full_history_appends_never_lose_entries
    过滤: test_concurrent_mixed_history_appends_no_loss
    过滤: test_concurrent_sessions_appends_never_lose_entries
    层级: 集成
  假设 两个句柄在达到上限时并发提交；一次在限下追加与一次在限时重写的混合；两个会话句柄并行写 同一根目录
  当 提交完成
  那么 每条条目都在——锁覆盖**每一次**提交，不只是两个都在上限的情形（旧形态会让一个限下的 O_APPEND 落在旧 inode 上，而并发的重写正卡在重读与改名之间）

### Rule: rollout-export — 导出与脱敏

场景: 导出覆盖每一个审计族 等 6 项见证
  标签: critical
  测试:
    过滤: test_export_covers_every_audit_family
    过滤: test_export_audit_family_redaction_shapes
    过滤: test_export_redacts_user_prompt_text
    过滤: test_export_redacts_compaction_summary
    过滤: test_export_redacts_error_message_credentials
    过滤: test_export_redacts_hook_and_permission_text_families
    过滤: test_lsp_diagnostics_export_redacts_summary_and_preview
    过滤: test_export_redacts_bash_exec_output
    过滤: test_redact_lua_run_report_sanitizes
    过滤: test_redact_value_nested
    过滤: test_export_projection_serializer_shape_and_read_scopes
    层级: 单元
  假设 导出覆盖每一个审计族：每一个 `EventKind` 变体各跑一次真实导出面；导出脱敏各自由文本族：用户提示、压缩摘要、错误消息、钩子注入正文、权限判定文本、钩子失败原因、LSP 诊断的 summary/preview 各自嵌着凭据样式的值；bash_exec 输出整体丢弃：一条 bash_exec 事件带命令与捕获输出；lua 运行报告脱敏：一份运行报告，其错误体回显脚本源码、terminal 文本含凭据；嵌套值脱敏：一个嵌套对象与数组，深层藏着敏感键；导出投影序列化形状与读取范围：一个 forked 会话
  当 导出覆盖每一个审计族：检查；导出脱敏各自由文本族：导出；bash_exec 输出整体丢弃：导出；lua 运行报告脱敏：导出；嵌套值脱敏：脱敏；导出投影序列化形状与读取范围：分别以 resume（链范围）与 load（单文件范围）读入同一序列化器
  那么 以下各条同时成立：
    - 导出覆盖每一个审计族：自由文本族必须不泄漏植入的凭据、仅标识符的族必须逐字往返——过去的「其它」兜底是恒真的 名字比对守卫，让一个按直通处理的自由文本族一直绿着
    - 导出脱敏各自由文本族：每一处都被清洗（与审计面同一份脱敏来源），`<redacted>` 在场
    - bash_exec 输出整体丢弃：命令被消毒而输出**整体丢弃**——任意机器文本无法被凭据形状洗净，所以遵循审计摘要面 「输出永不进入」的纪律
    - lua 运行报告脱敏：文本面被清洗，而标识符与数值字段逐字不变
    - 嵌套值脱敏：深层敏感键被替换而相邻非敏感键保留
    - 导出投影序列化形状与读取范围：两个范围的字节形状各自被钉定（resume 携带继承前缀、load 不携带）——这是 HLD §2.4 的约定

场景: 子代理日志读写
  测试:
    过滤: test_log_path_layout
    过滤: test_read_run_log_roundtrip_and_absent_file
    过滤: test_read_run_log_rejects_foreign_format_id
    过滤: test_child_log_divert_is_content_idempotent
    层级: 单元
  假设 一次子代理运行日志的写入与读取；一个缺失文件；一个格式 id 不对的头部；以及同一批 origin 事件两次到达转流面
  当 分别处理
  那么 路径按父会话 id + 子 id 组合（任何文件工具据此可映射回会话）；写入的批次读回为类型化头部 加稠密 seq 事件、缺失文件读作 None；外来格式 id 读作缺席（不会伪造出一个可读的 fork 会话）； 重复到达的事件按 ts 游标去重，实时视图里不会出现重复记录

### Rule: rollout-atomic — 原子写

场景: 写入往返与覆盖 等 2 项见证
  测试:
    过滤: test_write_file_roundtrip_and_overwrite
    过滤: test_write_file_failure_reports_err_and_leaves_no_residue
    层级: 单元
  假设 写入往返与覆盖：同一路径连续写两次不同内容；写失败报错且不留残留：目标路径是一个目录（最终改名必然失败）
  当 写入往返与覆盖：分别读回；写失败报错且不留残留：写入
  那么 以下各条同时成立：
    - 写入往返与覆盖：依次得到第二次与前一次的内容，且两次写后目标旁都没有 staging 残留
    - 写失败报错且不留残留：返回错误、staging 兄弟文件被清理、目标本身未被触碰（不预测 staging 名——它现在带每调用 序号）

### Rule: event-window — 会话事件窗口分页

场景: 窗口三向取数 等 4 项见证
  标签: critical
  测试:
    过滤: test_load_window_tail_returns_the_newest_events
    过滤: test_load_window_before_pages_up_without_gaps
    过滤: test_load_window_after_tops_up_from_the_anchor
    过滤: test_load_window_of_a_header_only_session_is_empty
    层级: 单元
  假设 窗口三向取数：一个有 10 条事件的会话；同一会话按 `Before(8)` 向上翻页；同一会话按 `After(2)` 从锚点补齐；一个只有头部的零事件会话
  当 窗口三向取数：`load_window(Tail, 3)`；`load_window(Before(8), 3)`；`load_window(After(2), 3)`；`load_window(Tail, 10)`
  那么 以下各条同时成立：
    - 尾部窗口给最新事件：返回 seq 8..10，`first_seq`=8、`last_seq`=10、`has_more_before`=true、`has_more_after`=false（首屏要的是会话停在哪里，不是从哪里开始）
    - 向上翻页无空洞：返回 seq 5..7——锚点下方最新的三条，不是最早的——两向 `has_more` 都为 true；若从错的一端驱逐，就会丢掉紧邻锚点的行并翻出一个洞
    - 从锚点补齐向上：返回 seq 3..5——锚点上方最早的三条，两向 `has_more` 都为 true；若此处改取最新窗口，调用方把锚点推进到 `last_seq` 后会永远重复同一页，永远到不了夹在中间的事件
    - 只有头部的会话：空事件、`first_seq` 与 `last_seq` 均为 None、两向 `has_more` 均为 false（空窗口不是错误）

场景: 窗口与全量读取同口径 等 5 项见证
  标签: critical
  测试:
    过滤: test_load_window_trims_a_torn_tail
    过滤: test_load_window_tolerates_a_torn_multibyte_tail
    过滤: test_load_window_rejects_a_too_new_version
    过滤: test_load_window_rejects_unknown_and_invalid_ids
    过滤: test_load_window_matches_the_reference_window
    层级: 单元
  假设 窗口与全量读取同口径：三条事件后追加一行无换行的残 JSON；同一位置追加一行在「你」的首字节处截断的残行；一个头部版本为 `CURRENT_SESSION_VERSION+1` 的文件；id 为 `../../etc/passwd` 与一个格式合法但不存在的 id；以及从 0 到 6 条事件的文件，逐个锚点（Tail、`Before(0..=n+1)`、`After(0..=n+1)`）配 limit 1..=4
  当 窗口与全量读取同口径：`load_window(Tail, 2)`；两个方向各取一次；`load_window(Tail, 10)`；分别 `load_window(Tail, 10)`；逐组合取窗口并与参照实现比对
  那么 以下各条同时成立：
    - 撕裂尾被修剪：返回 seq 2..3 而不报 Corrupt（与 `read_session` 共用 contract 052 的同一谓词）；已终止但解析不出的行仍报 Corrupt（真损坏不许被当成撕裂尾吞掉）
    - 劈裂多字节的残尾同样被修剪：两个方向（倒读与顺读）都按字节切行、按有损转换取文本，都给出 seq 1..3 而不是 `Io` 错误——一个 `String` 类型的行读会让一行残尾把整页钉死
    - 太新的版本被拒：返回 `VersionTooNew` 而不是 `Corrupt`，也不是静默给出错读的事件——版本门在迁移之前，迁移会改写版本号，门放后面就是死代码；倒读从不回走到头部，所以头部是单独读、单独过门的
    - 穿越形状与未知 id：前者返回 `SessionIdInvalid`（路径规则在 store，传入输层就不再有第二份），后者返回 `NotFound`
    - 逐组合等于参照实现：事件序列、`has_more_before`、`has_more_after`、`first_seq`、`last_seq` 全部逐字段相等；参照实现是不走文件的定义（稠密 seq 上直接切片），所以两个扫描实现都不许有自己的一套语义

场景: 尾部翻页只读尾部
  标签: critical
  测试:
    过滤: test_load_window_tail_reads_only_the_tail
    层级: 单元
  假设 一个约 440KB / 1200 条事件的文件（跨四个以上的 64KiB 倒读块）
  当 取 `load_window(Tail, 5)`
  那么 返回 seq 1196..1200 且本次读取的字节数不超过两个块加半个块的预算——「答对」不是这条的性质（整文件读也答对），
    被测量的是读取量；rchar 计入页缓存命中，所以答案藏不到缓存后面。整文件读会读到 448762 字节，实测预算 163840

场景: 尾部页看不见它没走到的损坏
  标签: critical
  测试:
    过滤: test_load_window_pages_around_damage_it_never_walks
    层级: 单元
  假设 同一 1200 条事件的文件，在第 600 行之后插入一行带换行的 `{"broken": true}`（算子裁决 2026-11-04：每页只校验自己返回的行）
  当 先取尾部页 `Tail(5)`，再取 `Before(1100, 5)`，然后以 200 为页宽一路向上翻直到撞上那行
  那么 以下各条同时成立：
    - 尾部页正常返回：seq 1196..1200，`has_more_before`=true——它从文件尾倒读，从没走到第 600 行
    - 远高于损坏的页照常读出正确内容：seq 1095..1099，且最后一条的提示文本以 `bulk-1098-` 开头（倒读跨块切行切在正确的位置）
    - 翻到损坏的页报错：返回 `Corrupt` 而不是跳过它——跳过会让这处损坏永远翻不到，而客户端下一次上翻正好落在这一行上

### Rule: after-page-locate — 补齐页的定位

补齐（`After`）原本要顺序读到锚点：文件没有行偏移索引，而锚点是一个 seq。但 seq 随字节偏移
单调增长（追加侧只写递增 seq、从不重写），所以偏移是可二分的：每次探针落在行中间，读到下一个
换行后的那一行只解出 `seq`。4MB 文件约 22 次探针。

探针预算必须有界：界不收缩的二分会让整个测试二进制挂起，而挂起比失败更糟。

场景: 补齐翻页只读锚点邻域
  标签: critical
  测试:
    过滤: test_load_window_after_reads_only_the_neighbourhood
    层级: 单元
  假设 一个 4MB 以上 / 4000 条事件的文件（平均行长远大于一次探针的读取量），以及同一 store 里一个 10 条事件的小会话
  当 取 `load_window(After(1000), 5)` 与 `load_window(After(3), 5)`
  那么 以下各条同时成立：
    - 页内容正确：前者返回 seq 1001..1005 且两向 `has_more` 都为 true；后者返回 seq 4..8
    - 读取量只与探针次数有关：前者的读取字节数有上限（预算 512KiB，实测约 10 万字节级），而文件是 4.2MB；
      整文件顺读会读到全部字节，二分定位不会——这条用 rchar 测量，和尾部页那条同一个口径

场景: 探针把无法定序的行交给顺序扫描
  标签: critical
  测试:
    过滤: test_probe_line_classifies_damaged_and_oversized_lines
    过滤: test_load_window_after_reports_damage_inside_the_page
    层级: 单元
  假设 一个三条事件的会话；一个把中间那条事件换成带换行的 `{"broken": true}` 的同一会话；以及一个把坏行插在补齐页内部（seq 5 与 6 之间）的会话
  当 直接对头部之后第一个偏移与坏行自身偏移各探一次；对第三个会话取 `load_window(After(3), 5)`
  那么 以下各条同时成立：
    - 健康行分类为带 seq 的事件：头部之后第一个偏移给出 seq 1
    - 无法定序的行分类为 `Damaged`：有换行但没有 `seq` 的行不参与排序，定位器据此放弃排序、把读交给顺序扫描
      （若把它当成某个 seq，二分就会从一个错的秩出发）
    - 页内的损坏被报出：坏行落在补齐页内部时返回 `Corrupt`，绝不跳过——跳过只会让它在渲染里变成一个洞；
      页外的坏行对这次读不可见，按算子 2026-11-04 的裁决，与尾部页同一规则

### Rule: live-session-row — 当前会话的空行也列出

场景: 只有头部的当前会话仍有列表行
  测试:
    过滤: test_session_summary_including_empty_is_the_picker_row_for_the_live_session
    层级: 单元
  假设 一个刚创建、零事件的会话，以及同一个会话追加一条提示之后；另有一个不存在但格式合法的 id
  当 分别调用 `session_summaries()` 与 `session_summary_including_empty()`
  那么 列表面按设计跳过只有头部的会话（每个新会话都从这一形态开始），而当前会话面仍给出该行且 `event_count`=0；
    有内容之后两面给出**同一行**（一个构造，不是第二份投影：`event_count`/`size`/`model`/`closed` 逐项相等）；
    不存在的 id 在两面都缺席——这个分支放宽的是「只有头部」，不是「是否存在」
