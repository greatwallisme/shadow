spec: task
name: "shadow-109-m3-memory-index-name-coordinates"
inherits: project
tags: [m3, review-fix, memory, class-level, single-source]
depends: [shadow-103-m3-memory-hardening-and-dead-surface]
estimate: 0.5d
---

## 意图

处置 M3 七轮评审两条 findings：**(a) 索引去重永不匹配**——`append` 的索引行格式 `- [name](name) — desc`（无 `.md`）但去重搜索 `format!("({}.md)", entry.name)` 找 `.md` 形（lib.rs:241-249），同名 topic 重复 append 恒追加重复索引行；`DreamPass::run_phases` 却写 `(name.md)` 形（lib.rs:440-448）——索引两种格式混存。(b) **名字坐标不一致**——`safe_topic_name` trim 后文件写 `<trimmed>.md`（237-239）但索引行/去重用 raw `entry.name`（241-249），带首尾空白的名字落盘为 `foo.md` 而索引指向 `" foo"`。

事实链：append 的 `line` 格式（241）无 `.md`、去重搜索（245）有 `.md`；DreamPass 索引行（444）有 `.md`；`safe_topic_name`（174-185）返回 trim 后名、append（237-239）与 run_phases（434-437）用它写文件、索引行（241/444）用 raw `entry.name`。

**交互推演**：索引行的职责是「topic 文件的链接 + 去重键」——行格式与去重搜索必须同一坐标（同格式字符串单源），文件路径与索引引用必须同一名字坐标（trim 后名或原名二选一，不得混用）。修复触碰的既有机制：`write_index_capped` 修剪、`read_index` 解析、103 的 `safe_topic_name` 语义。

## 已定决策

- **索引行格式与去重搜索统一单源**：索引行恒为 `- [name](name.md) — desc`（补 `.md` 后缀，与 DreamPass 一致）；去重搜索恒 `({name}.md)`；格式字符串抽为单一 `fn index_line(entry) -> String`（append 与 run_phases 共用，禁止两处手写格式）。
- **名字坐标统一**：`safe_topic_name` 的 trim 语义保留（103 决策），但 `append` 与 `run_phases` 的**文件路径与索引行/去重键全部使用 sanitized 名**——raw `entry.name` 不再进入任何路径或索引构造；`entry.name` 仅保留在 frontmatter 内容本身。
- **反向实现捕获力**：测试断言同名重复 append 只产生一行索引、trim 名 append 的索引行链接与文件名一致；撤掉修复（回退无 `.md` 行格式或 raw 名索引）测试必须红。
- **零回归纪律**：103 既有场景原样通过——`test_memory_name_rejects_path_traversal`、`test_memory_legal_name_passthrough`、`test_memory_dream_phase_sanitizes_names_too`、`test_append_and_index`（其断言 `line.contains("alpha-topic")` 兼容新格式）；`write_index_capped` 修剪语义不动。

## 边界

### 允许修改
- crates/shadow-memory/src/lib.rs（index_line 单源 + 名字坐标统一 + 测试）

### 禁止做
- 不允许索引行格式与去重搜索不一致（坐标分叉即半完成形态）
- 不允许 raw `entry.name` 进入文件路径或索引行/去重键（sanitized 名是唯一坐标）
- 不允许改动 `safe_topic_name` 的拒绝/trim 语义（103 决策不动）
- 不允许出现第二处索引行格式字符串（index_line 单源）

## 完成条件

场景: 同名重复 append 索引单行（critical）
  测试: test_append_same_topic_dedups_index
  假设 空 store
  当 对同名 topic "alpha-topic" 连续 append 两次
  那么 索引含且仅含一行 "alpha-topic" 条目
  并且 该行格式为 `- [alpha-topic](alpha-topic.md) — ...`

场景: trim 名 append 的文件与索引坐标一致
  测试: test_append_trimmed_name_index_matches_file
  当 append 名称为 " padded " 的条目
  那么 落盘文件为 "padded.md"
  并且 索引行引用 "(padded.md)"
  并且 索引行与去重搜索坐标一致

场景: dream 后索引格式统一（零回归）
  测试: test_append_and_index
  当 append 两个不同 topic 后运行 dream pass
  那么 索引全部条目为 `(name.md)` 形
  并且 无 `(name)` 无后缀形条目混存

场景: 索引行格式单源守卫（反向实现捕获）
  测试: test_index_line_single_source
  当 检查 memory 生产源码
  那么 `fn index_line` 存在且 append 与 run_phases 均调用之
  并且 生产源码不存在第二处 `format!("- [{}]({})` 或 `format!("- [{}]({}.md)` 字面量

场景: 非法名仍拒绝（零回归）
  测试: test_memory_name_rejects_path_traversal
  当 append 名称 "../evil" / "a/b" / ".hidden"（既有场景 `test_memory_name_rejects_path_traversal`、`test_memory_legal_name_passthrough`、`test_memory_dream_phase_sanitizes_names_too` 原样通过）
  那么 返回 MemoryError::InvalidName 且无文件落盘

场景: 索引写盘为统一格式（file-output 维度）
  测试: test_index_file_lines_uniform_format
  当 连续 append 多个 topic 后读取 MEMORY.md 文件
  那么 每行均为 `- [name](name.md) — desc` 格式
  并且 无 `(name)` 无后缀形行存在

<!-- lint-ack: precedence-fallback-coverage — 「统一格式→统一名字坐标」的先后由索引行单源守卫与 trim 名场景正反断言，次序本身是构造细节 -->
<!-- lint-ack: bdd-rule-grouping — 场景按坐标一致性维度平铺 -->
<!-- lint-ack: verification-metadata-suggestion — 非法名拒绝与零回归场景由文件系统夹具计算验证，无外部 I/O 需人工审核 -->
