# 跨会话记忆

记忆是**纯 markdown 文件**：没有向量、没有 embedding、没有语义检索。召回靠索引常驻 +
结构化检索 + 一个小模型选文件。这不是欠账，是设计决定。

## 1. 存在哪

```
<项目>/.shadow/memory/
├── MEMORY.md                 索引（≤ 200 行 / 25 KiB）
├── feedback_xxx.md           主题文件（一记忆一文件）
├── project_xxx.md
├── user_profile.md
└── reference_xxx.md
```

记忆随项目走。`[memory] enabled = false` 时整层不存在，也没有自动抽取。

## 2. 主题文件的格式

```markdown
---
name: topic_name
description: 一行钩子，会变成索引里那一行
type: feedback
---

正文。

**Why:** 为什么这条值得记住。
**How to apply:** 下次怎么用上它。
```

- `name` 必须是 ASCII 小写字母 / 数字 / `-` / `_`，且与文件名（去掉 `.md`）相同。
- `description` 是索引行的来源。
- `type` 是封闭词汇表，四选一：`user`（用户是谁）、`feedback`（怎么做事）、
  `project`（无法从仓库推导的项目上下文）、`reference`（外部系统的指针）。
  写别的词（`finding` / `note` / `todo`）文件会留在盘上但**永远不被索引**，召回看不到。
- `feedback` / `project` 建议带 `**Why:**` / `**How to apply:**` 结构。

## 3. `MEMORY.md` 索引

- 上限 **200 行 / 25 KiB**，两者都是硬帽。
- 每行形如 `- topic-name — one-line hook`（行首 `- `），**名字每行只出现一次**。
- 索引行由各主题文件 frontmatter 的 `description` **重建**。手改 `MEMORY.md` 里的行
  不会持久——要改条目就改那个文件的 `description`。
- 索引常驻系统提示词，所以它同时是**缓存前缀的一部分**：`/remember` 与抽取写入会在
  下一个会话才进提示（快照纪律），不会在会话中途改前缀。

## 4. 召回怎么工作（无向量）

一次召回发生在**你提交提示时**，由三部分组成：

1. **索引常驻**：`MEMORY.md` 本来就在系统提示里，模型知道有哪些主题。
2. **召回选择器**：多词提示会派生一个极小子代理，跑**同一个 provider**，只读清单
   （每个主题的 `name` + `description`），挑出最多 **5** 个主题文件名。单词提示直接跳过
   ——没有足够上下文做有意义的选择。
3. **注入**：被选中的主题文件正文注入到下一次请求头，每个文件行数 ≤ 200、字节 ≤ 4 KiB，
   每轮最多 5 个文件，每会话累计 ≤ 60 KiB。

几个关键细节：

- 选择器现在**不带工具表**——它只从清单的 name + description 里挑。给它 grep 换来的是
  每轮多一次往返和一个不属于任何后续请求的工具 schema 前缀。
- 超过会话字节预算时预取**根本不启动**（不是启动后再丢），省掉整轮选择器。
- 最新提示永远赢：还在飞的旧选择器会被中止，避免把"为上一句话挑的文件"注入进来。
- 选择失败降级为空选择——坏掉的召回不会打断回合。
- 记忆内容来自外部材料（网页、文件、工具输出），所以每个渲染面都做注入清洗
  （共享清理器 + 完整中和），且**不包成 `<external-data>` 块**——它是内部内容，但正文
  要 tag-safe。

## 5. 自动抽取

- 回合结束时派生一个受限子代理，从会话里提炼值得记住的纠错 / 偏好 / 技术决策。
- 它的工具面是专用注册表：只用 `read` / `grep` / `glob` / `write` / `edit`，且
  `write` / `edit` 被关在记忆目录里。`bash` 与其它工具**不在它的工具表里**。
- 默认 `extract_every_n_turns = 1`（每回合），`extract_max_turns = 5`。
- `auto_extract = false` 时关掉自动抽取，只保留手动的 `/remember`。

## 6. `/remember` 与 `/dream`

```bash
/remember 这个项目用 uv 管理 Python 环境
/dream
```

- **`/remember`**：手动补一条，立即落盘。
- **`/dream`**：手动收敛——合并重复、把相对日期改成绝对日期、删矛盾、把索引压回上限。
  它同样是一个受限子代理，默认 30 回合上限。

`[memory]` 里与 dream 相关的门槛：

| 键 | 默认 | 作用 |
| --- | --- | --- |
| `auto_dream_on_turn_end` | `true` | 回合末尝试 dream |
| `dream_min_hours` | `4` | 距上次合并至少 N 小时 |
| `dream_min_sessions` | `2` | 上次合并后至少 N 个新会话 |
| `dream_scan_throttle_secs` | `600` | 两次门检查的最小间隔 |
| `auto_dream_on_exit` | `false` | 会话退出时跑一次 |
| `dream_max_turns` / `dream_timeout_secs` | `30` / `120` | 退出时 dream 的上限 |

## 7. 边界与纪律

- **不做向量 / 语义检索**，连 roadmap 也不考虑。grep 是设计决定。
- 记忆**只在项目受信时**开启；未受信项目零读取、零注入、零抽取写入。
- 索引与主题文件都有硬帽。超帽时**写时裁剪最旧行**并返回裁剪计数，不是静默丢弃。
- 本仓自己的记忆在 `.shadow/memory/`，可以直接读来学这套格式的真实用法。
