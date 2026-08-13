spec: task
name: "shadow-025-auto-memory"
inherits: project
tags: [m3, memory, dream]
depends: [shadow-002-core-loop, shadow-026-subagents]
estimate: 6d
satisfies: [REQ-SHADOW-014]
---
## 意图

实现跨会话结构化记忆：MEMORY.md 索引 + 主题文件 + auto-dream 收敛。
明确排除向量召回，一律结构化文件存储与 grep 检索。

## 已定决策

- 目录：`~/.config/shadow/projects/<sanitized-root>/memory/`
- 索引：`MEMORY.md`（无 frontmatter，≤200 行 / 25KB，每行 `- [Title](file.md) — one-line hook`）
- 主题文件：每记忆一 markdown，YAML frontmatter：`name` / `description` / `type`；type 四类：`user` / `feedback` / `project` / `reference`
- 自动写入：会话结束时 fork 受限子代理自动沉淀纠错 / 偏好 / 技术决策
- 召回（无向量）：`MEMORY.md` 常驻 system prompt + `grep` 检索 + LLM 查询选择主题文件（扫描上限 200 文件、每轮 ≤5 个）
- dream 收敛：`/dream` 手动 + 会话结束空闲自动双触发；四阶段 Orient / Gather / Consolidate / Prune；`.consolidate-lock` 防并发

## 边界

### 允许修改
- crates/shadow-memory/**

### 禁止做
- 不引入 embedding / 向量库 / 语义检索
- 不绕过 `grep` 结构化召回
- 不并发执行 dream 而不加锁

## 完成条件

### Rule: memory-store — 存储

场景: 自动沉淀（critical）
  标签: critical
  测试:
    过滤: test_auto_consolidate_on_session_end
    层级: 集成
  假设 会话结束且含纠错与偏好
  当 fork 受限子代理沉淀
  那么 记忆目录 `~/.config/shadow/projects/<sanitized-root>/memory/` 下出现主题文件且 `MEMORY.md` 索引含对应行

场景: 主题文件 frontmatter
  测试:
    过滤: test_theme_file_frontmatter
    层级: 单元
  假设 一条待沉淀记忆
  当 写入主题文件
  那么 frontmatter 含 `name` / `description` / `type` 且 `type` 为四类之一

场景: 索引上限约束
  测试:
    过滤: test_memory_index_limit
    层级: 单元
  假设 `MEMORY.md` 接近 200 行 / 25KB
  当 追加新记忆
  那么 触发剪枝且索引不越过上限

### Rule: memory-recall — 召回

场景: grep 结构化召回
  测试:
    过滤: test_grep_based_recall
    层级: 单元
  假设 查询词存在于主题文件
  当 执行 `grep` 检索
  那么 返回匹配文件且每轮选择 ≤5 个

场景: 无向量依赖
  测试:
    过滤: test_no_vector_dependency
    层级: 单元
  假设 shadow-memory 的 Cargo.toml
  当 检索 embedding / 向量库依赖
  那么 不存在

### Rule: dream — 收敛

场景: /dream 四阶段收敛
  测试:
    过滤: test_dream_four_phases
    层级: 集成
  假设 记忆目录含冗余与矛盾条目
  当 触发 `/dream`
  那么 完成 Orient / Gather / Consolidate / Prune 且索引压回上限

场景: 相对日期转绝对
  测试:
    过滤: test_dream_absolutizes_dates
    层级: 单元
  假设 主题文件含相对日期
  当 Consolidate 阶段
  那么 相对日期转为绝对日期

场景: 并发锁防冲突
  测试:
    过滤: test_consolidate_lock
    层级: 单元
  假设 两个 dream 并发触发
  当 执行
  那么 仅一个获得 `.consolidate-lock` 执行，另一个等待或跳过

## 排除范围

- 嵌套子代理运行时（合约 026）
- 向量记忆（明确排除）
