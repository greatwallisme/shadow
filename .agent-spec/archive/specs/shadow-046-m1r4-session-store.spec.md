spec: task
name: "shadow-046-m1r4-session-store"
inherits: project
tags: [m1, review-fix, security, persistence, done]
depends: [shadow-003-session-persistence, shadow-036-m1r3-credential-resume]
estimate: 2d
---
## 意图

处置 M1 第四轮评审发现的会话存储缺陷（VER-15/16/17/D5，全部 CONFIRMED）。核心问题：`resume()` 沿 parent 链无环检测，
手改的 session 头 `parent_id` 自指或 A↔B 互指会使 resume 无限循环（无界文件读 DoS）；`session_path()` 直接拼接未清洗的
session_id 致路径穿越（`--resume ../../../victim` 读取并追加任意 `.jsonl`）；每次 append 无条件 `fork_point()` 读整个文件
（仅解析首行）使 M 次追加 O(M²)；`cached_count` 命中不复查文件且 count→seq→write 无锁，并发写产生重复 seq；
`count_events` 计空行而 `read_session` 跳过空行致 seq 漂移；append 无 fsync 且撕裂尾行永不修复，崩溃后会话永久 Corrupt；
`.shadow/sessions` 目录默认 umask 权限（世界可读）存放用户 prompt 与工具载荷；`VersionTooNew` 死代码；`fork(None)` 子会话
seq 从 1 开始且 resume 拉全父事件致 seq 重复。修复后会话文件读写安全、崩溃可恢复、seq 唯一且并发写正确。

## 已定决策

- `resume()` 父链遍历加 visited 集合 + 深度上限 + `current == parent` 检测，检测到环返回明确错误
- session_id 校验：仅接受 `[A-Za-z0-9_-]`（拒绝 `/`、`..`、绝对路径、控制字符），CLI `--resume` 入口同样校验
- `fork_point` 缓存/惰性化：追加路径不每次读整个文件（缓存首行解析结果），根会话不再无条件全量读
- `cached_count` 命中时校验文件大小/修改时间（mtime 变化则重计）；count→seq→write 加文件锁（跨进程）或
  原子 seq 分配
- `count_events` 与 `read_session` 对齐：跳过空行
- append 增加 flush + fsync；读取侧对尾部不完整 JSON 行做 trim 修复（丢弃半个行）而非整会话 Corrupt
- `.shadow/sessions` 目录创建权限 0700（`DirBuilder::mode(0o700)` 或等价）
- 移除 `VersionTooNew` 死代码或让其真实可达（migrate_header 的错误不再映射为 Corrupt）
- `fork(None)` 语义明确：拒绝 `None`（强制 fork_point 必填）或文档化并保证 seq 唯一（子从父最大 seq 后继续）

## 边界

### 允许修改
- crates/shadow-rollout/src/store.rs
- crates/shadow-rollout/src/lib.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/interactive.rs

### 禁止做
- 不引入任何数据库依赖（纯文件 JSONL 不变）
- 不改变既有会话 JSONL wire schema（事件形状不变）
- 不删除 resume 的父链合并语义（完整消息历史重建）

## 完成条件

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

## 排除范围

- 会话文件加密（非目标）
- 会话树的 DAG 合并/重写语义（合约 003 既有行为）