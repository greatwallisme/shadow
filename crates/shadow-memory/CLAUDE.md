# shadow-memory — 跨会话结构化记忆（025/160/180）

记忆 = 纯 markdown 主题文件目录 + `MEMORY.md` 索引。**无向量、无 embedding、无语义检索（PRD §1.3 硬约束）**。

## 结构与常量

- `MemoryStore::open(project_root)` — 打开存储；`append` 追加主题文件并更新索引，返回被索引帽挤出的最旧行数（写时裁剪可见，2026-09-23 修订），去重按**行首名字槽解析**（`index_line_name`）匹配、禁回退整行子串（描述可锻键，同日二次修订）；`index_line_name` 同时认旧链接行，所以格式迁移不堆重复行；`write_index_capped` 索引硬帽 200 行 / 25 KiB，同返回裁剪计数
- `truncate_index` — 索引读时双帽截断 + WARNING 检测（180-D）；空输入报 `line_count = 0`
- `index_line` — 索引行格式**跨 crate 单源**（109，2026-09-23 修订）：本 crate `append` 与 `shadow-core` 的 settle 都调它，禁止任何第二处 `- name — hook` 手写模板（守卫扫两份记忆源文件生产段，范围措辞勿自称「全仓」）；**名字每行只出现一次**（2026-11-02 瘦身：旧链接形 `- [name](name.md) — hook` 让 143 条真实记忆超出 25 KiB 帽、头部条目被写时裁剪吃掉）；描述经它折叠单行并**按单行字节预算裁剪**（单行超预算会把整索引连自己裁空，同日二次修订）
- `safe_topic_name` — 条目名消毒单源（103）：append 与 dream 拼接前同源拦截路径穿越
- frontmatter 方言：`to_markdown` 写侧描述折行单行化；`from_markdown` 跳空行（与 skills/agents 同族一致）、type 词 ASCII 大小写折叠（词汇表仍封闭，错误携原值）、行内无 ASCII 冒号时全角冒号作键分隔（有 ASCII 冒号则全角冒号随值 verbatim）、全无冒号行仍报错
- 召回 / 自动提取 / dream 反思的业务环在 `shadow-core` `memory/`（160/180）——本 crate 只管 store 与文件事实；`DreamPass` / `grep_recall` / `absolutize_dates` 已退役删除（防回潮测试钉死），勿复活

## 边界

- frontmatter 切分用 `shadow-frontmatter` 单源；字段集（`MemoryType` 等）留在本 crate
- 不要为记忆做任何「智能」检索扩展——grep 是设计决定，不是欠账

## 验证

```bash
cargo test -p shadow-memory
cargo clippy -p shadow-memory --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-memory.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-memory.spec.md   # 跨 crate 一律 --code .
```
