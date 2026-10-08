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
