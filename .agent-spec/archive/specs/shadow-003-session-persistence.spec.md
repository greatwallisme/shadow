spec: task
name: "shadow-003-session-persistence"
inherits: project
tags: [m1, session, jsonl, done]
depends: [shadow-002-core-loop]
estimate: 4d
satisfies: [REQ-SHADOW-011]
---
## 意图

实现会话的纯文件化持久化：JSONL 事件日志 + 会话树（branch/fork）+ resume + 版本自动迁移。
会话文件既是运行数据，也是审计日志的来源，零数据库依赖。

## 已定决策

- 存储：`<project>/.shadow/sessions/<session_id>.jsonl`，`append-only`
- 事件序列化：每行一个事件对象，`serde_json` 编码，UTF-8
- 会话树：父/分支关系以字段记录，`fork` 子分支继承父前缀事件
- 版本迁移：文件头带 `version` 字段，加载时按迁移链自动升到当前版本
- `--resume <session_id>` 加载已有事件流并续接上下文
- `session_id` 采用 uuidv7 格式，可跨 `--resume` 复用为缓存锚点
- **append 进程内互斥（2026-09-24 评审修订新增）**：append_batch 临界区
  「cached_count 读 → seq 编号 → 落盘 → 计数缓存更新」整体套进程内 Mutex，
  所有平台统一——同一 store 实例的并发写方（后台记忆任务 sink 与回合
  主循环，合约 160 的 2026-09-23 接线引入的第二写方）串行通过；unix 面
  flock 跨进程语义不变，Windows 无 flock 面由进程内 Mutex 保证同进程
  seq 单调（跨进程并发写同一文件仍属未定义，如实记录不夸大）。
  2026-09-28 rollout 审核（RO-2/RO-5/RO-6）修订：写入口对未知（合法格式）
  session_id 在取锁前返回 `NotFound`，被拒绝的调用零文件副作用（不再由
  `lock_file` 的 create 语义留下空 `.jsonl` 孤儿、也不再误报 `Corrupt`）；
  append_batch 的全 live-only 早退分支同样在进程内互斥下执行子日志分流
  （「子锁只在父锁下获取」对两条路径为真）；并发测试拓扑对齐生产——
  同实例 `clone()` 见证进程内互斥（两平台同源），跨实例 flock 跨进程
  语义以 `cfg(unix)` 单独钉定（非 unix 上该保证不存在，如实记录）
<!-- lint-ack: decision-coverage — 由 append 进程内互斥并发 seq 单调场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-rollout/**

### 禁止做
- 不引入 SQLite / 任何嵌入式数据库
- 不覆盖既有事件（`append-only`）
- 不在会话文件中记录明文凭据
- [2026-10-05 批3修订 rollout N-1/N-3] facts 重扫写回的 stamp 取在扫描**之前**——
  扫描期间并发 append 不再产出「陈旧内容+匹配 stamp」被严格面采信（旧 stamp 取在
  扫描后；现在 stamp 描述扫描实际读到的状态，竞窗后下次严格读 miss 即重扫）；
  header 首行读取加 1MiB 界——无换行的巨型单行文件不再整读入内存（超界=Corrupt）

## 完成条件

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
