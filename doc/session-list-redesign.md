# 会话候选列表装载机制调研（session list redesign）

状态：调研定稿，未立约、未改码。日期：2026-09-14。
触发问题：`/resume` 候选列表由 `SessionStore::session_summaries()` 产生，成本为每次打开 O(全部会话文件总字节)；对照三家参考实现的列表装载范式，评估是否收敛及如何收敛。

---

## 1. 问题陈述

shadow 现状的候选列表单一来源是 `crates/shadow-rollout/src/store.rs:781` 的 `session_summaries()`。三个具体缺陷：

### P1 全事件扫描成本为 O(总字节)

每个会话文件执行 `read_list_facts()`（`store.rs:1053`）：`fs::read` 读入**整个文件**，逐行 `serde_json::from_str::<Event>` 全量反序列化，只为提炼 4 个流上事实（event_count / title / first_prompt / closed，见 `facts_from_events`，`store.rs:1122`）。文档注释自认成本："cost is O(total session bytes) ONCE per picker open"（`store.rs:778`）。

规模对照（实测）：
- shadow 本项目 `.shadow/sessions`：98 个文件、4.9MB —— 现状无感。
- CC 同机同项目（`~/.claude/projects/-root-project-shadow`）：**220 个会话文件、920MB**。

shadow 达到同等规模时，每次打开 picker 要读 920MB 并全量 parse；`--continue` 与启动 unclean-exit 检查共用此面，意味着**每次启动**都付一次。

### P2 fork 子会话触发全链重建

零事件的 fork 子会话在列表时走 `self.resume()` 整链读回（`store.rs:806-816`）——一条多级 fork 链上每开一次 picker，每个零事件子会话都付一次全链读取。fork 深度上限 `MAX_FORK_DEPTH` 内的祖先链被反复重扫。

### P3 超限文件静默消失

超过 `SESSION_SIZE_LIMIT = 512MB`（`store.rs:57`）的文件直接从列表剔除，操作者无任何信号。对照 codex 的 `reached_scan_cap` 显式信号（见 §2.2），这是可观测性缺口：一个跑飞的会话达到上限后从 resume 面彻底蒸发，用户只剩"找不到昨天那个会话"。

---

## 2. 三家参考实现取证

### 2.1 Claude Code：写侧尾窗不变量 + 有界读

数据源：`packages/storage/src/sessionStorage.ts`（泄漏源码 monorepo）。装载链：

1. **列表阶段零内容读取**。`loadMessageLogs(limit?)` → `fetchLogs`（:2096）→ `getSessionFilesLite`（:4512）：仅 `readdir + stat`，按 mtime 降序，返回 `messages: []`、`firstPrompt: ''`、`isLite: true` 的占位行。
2. **元数据阶段有界读**。`enrichLogs` → `readLiteMetadata`（:4276）：每文件只读**头 64KB + 尾 64KB**（`LITE_READ_BUF_SIZE = 65536`，:17），在窗口内做**字符串 scrape**（`extractLastJsonStringField`），不 parse 全文件。
3. **写侧不变量是这套读法的地基**：`reAppendSessionMetadata`（:423-500）把 `last-prompt` / `custom-title` / `tag` 等元数据条目**无条件 re-append 到 EOF**，调用时机为 (a) compaction 边界落点前、(b) 会话退出清理时。源码注释明说目的："ensures metadata stays within the tail window that readLiteMetadata reads"。字段顺序有讲究：`lastPrompt` 先写、`customTitle`/`tag` 后写（更靠近 EOF，标题是尾窗读最关键的字段）。
4. **外部写者安全**：re-append 前先做一次尾窗读，把 SDK 侧（renameSession/tagSession）写入的更新值吸收进缓存，避免旧值复活。
5. **渐进加载**：`loadAllProjectsMessageLogs` 全项目视图用 `INITIAL_ENRICH_COUNT = 50`（:4114）首屏先富化 50 条。`/resume` picker 本体（`packages/repl/src/conversationRecovery.tsx:496`）调 `loadMessageLogs()` **不传 limit** —— CC 不设条数上限，靠每文件 128KB 的有界读控总量。另有 `logoV2Utils.ts:194` 用 `loadMessageLogs(10)` 取最近 10 条做启动画面。

### 2.2 codex：头部有界扫 + 硬扫描帽 + 分页 + 冷压缩

数据源：`codex-rs/rollout/src/list.rs`。

- `read_head_summary`（:1102）：每文件只读**头部 10 条记录**（`HEAD_RECORD_LIMIT = 10`，:123），拿到 preview 与 first_user_message 即提前 break；不足再补扫至 `USER_EVENT_SCAN_LIMIT`。
- `MAX_SCAN_FILES = 10000`（:122）硬帽；`ThreadsPage` 携带 `next_cursor` 分页游标与 `reached_scan_cap` 显式信号（:37-47）。
- 冷会话文件由后台 worker zstd 压缩（`compression.rs:24` `spawn_rollout_compression_worker`），读侧透明解压。
- 元数据的权威存储是 SQLite `state_db`（`list.rs:66` "SQLite-owned metadata"）—— **shadow 红线禁嵌入式数据库，此路不可走**。

### 2.3 pi：header 单行范式（最轻）

`packages/agent/src/harness/session/jsonl/repo.ts:65` `listJsonlSessionMetadata`：每文件**只读第一行** header，`parseHeader` 得全部元数据，mtime 取自 stat。列表成本 O(文件数 × 1 行)。代价是元数据必须全部塞进 header，header 变更需要改写文件首行。

### 2.4 范式对照

| | shadow 现状 | CC | codex | pi |
|---|---|---|---|---|
| 条数上限 | 无 | 无 | 10000 + cursor 分页 | 无 |
| 每文件读取 | 全文件全行 parse | 头 64KB + 尾 64KB 字符串 scrape | 头 10 条记录 | 首行 1 行 |
| 元数据位置 | 流事件内（扫描得来） | 尾窗 re-append 条目 + 首行 | 头部记录 + SQLite | header 首行 |
| 成本量级 | O(总字节) | O(文件数 × 128KB) | O(文件数 × 10 行) | O(文件数 × 1 行) |
| 超限/截断信号 | 静默剔除 | — | `reached_scan_cap` 显式 | — |

共同点：**三家都不扫全文件**；CC 与 codex 的可行前提都是"列表元数据在写时已知、落在文件头部或尾部窗口"。

---

## 3. shadow 现状约束盘点

### 3.1 关键事实：SessionSummary 的全部字段都是写时已知的

`SessionSummary`（`store.rs:116-145`）8 个字段逐一核对：

| 字段 | 来源 | 写时可知性 |
|---|---|---|
| `created_at` / `model` / `parent_id` | header 首行 | 已在首行 |
| `session_id` / `size` / `modified` | 文件名 + stat | 零读取 |
| `event_count` | 流事实 | `append()` 已有 O(1) 内存计数 `cached_count`/`bump_count`（`store.rs:363,373,380`） |
| `closed` | `SessionClosed` 事件 | 写入该事件的瞬间即知 |
| `title` | `SessionTitleSet` 事件 | 写入瞬间即知 |
| `first_prompt` | 首条 `UserPrompt` | 会话内第一次出现即知，此后不变 |

**结论：列表事实从不需要读回事件流。现状全扫描是对历史实现的惯性，不是信息论必需。**

### 3.2 演进纪律约束

- `Event` 流是 `shadow-protocol` 唯一真源词汇表，消费方有 TUI / SDK / audit / server / rollout 五家；`EventKind` 加臂触发 wire 版本演进 + 多处穷尽 match（192 记忆在案：EventKind 加臂三处穷尽）。
- 会话文件第一行已是**非 Event 的 header JSON**（`read_header_json`，`store.rs:1176`），存在"行类型 ≠ Event"的先例；但 `read_list_facts` 与 `read_session` 对 mid-file 非 Event 行一律判 `Corrupt`（`store.rs:1096-1100`），新行类型必须配版本门。
- 192 合约边界允许修改 shadow-protocol / shadow-rollout / shadow-contract / shadow-cli / shadow-tui（specs/shadow-192-tui-resume.spec.md 边界节），本次改动若立约，主体落点在 shadow-rollout + shadow-protocol。
- `session_ids()` 按 `.jsonl` 后缀过滤目录项（`store.rs:226-239`）——会话目录内共存旁路文件的枚举面已经安全。
- 红线：禁 SQLite/嵌入式库；append-only JSONL 是会话存储纪律（003）。

---

## 4. 候选方案与权衡

### 方案 A：header 首行改写维护事实

列表元数据全部进 header，像 pi 一样列表只读首行。**否决**：shadow 的 header 位于文件首行，更新事实要求原地改写首行，破坏 append-only 单一追加与 torn-tail 截断纪律（首行改写崩溃 = 整文件不可读），三家中仅 pi 这么做且 pi 无 append-only 承诺。

### 方案 B：尾记录（CC 同款，事件流内）

新增事实快照记录周期 re-append 到文件尾，列表读"首行 + 尾窗"。

- 变体 B1（`EventKind` 新臂）：事实记录占用 Event 流与 seq 空间 —— 全部五个消费方（TUI reducer / SDK / audit 投影 / server / rollout）都要加忽略臂 + wire bump，且会污染"事件 = 对话与生命周期"的词汇纯度。**否决**。
- 变体 B2（非 Event 独立行，类似 header 行）：`{"type":"facts",...}` 行 re-append 到 EOF，不占 seq、不进 `EventKind`。但 mid-file 未知行现行判 `Corrupt`，旧二进制读到 v16 文件必须走 too-new 拒绝 —— 无论如何都要 wire/版本动，且 `event_count` 若把事实行误计入会自增自毁，需要行级分流读法。可行为，成本为：wire 版本 bump + `read_session`/`read_list_facts` 行分流 + 消费方版本矩阵更新。

### 方案 C：sidecar 事实缓存（推荐）

新增 `<project>/.shadow/sessions/<id>.facts.json` 旁路小文件，作为 jsonl 的**派生投影缓存**：

- 内容：`event_count`、`title{title,source}`、`first_prompt`、`closed`、`inherited_count`（fork_point）、对账戳 `{jsonl_size, jsonl_mtime_nsec}`。
- 写时机：session 创建（初值）、每次 `append` 后（O(1) 增量更新，全部字段写时可知，见 §3.1）、`SessionTitleSet`、`SessionClosed`、fork 创建。
- 读路径：`session_summaries` 读 header 首行 + facts 文件；对账戳与 jsonl 现值一致则直接采信，不一致或缺失则**降级为现行全扫描并重建 facts**（fail-open 自愈，与 `cached_count` 的 stamp 对账同款模式，`store.rs:380-393` 已有先例）。
- 崩溃窗口：jsonl 追加成功而 facts 写失败 → 戳不匹配 → 下次自动重建，正确性不受影响，只损失一次性能。
- 零 wire 变更、零 `EventKind` 臂、零消费方波及；`session_ids()` 后缀过滤天然不枚举 facts 文件。
- 顺带根治 P2：facts 携带 `inherited_count`，fork 子会话列表不再触发全链 `resume()` 重建（fork_point 本可从 facts 读，无需读 header 之外的内容）。
- 代价：目录每会话多一个小文件（98 会话 ≈ 98 个 <1KB 文件）；外部删除 facts 只触发重建不损正确性。

### 方案 D：纯读侧优化（只读尾窗，无写侧配套）

不写 facts，读侧只读尾窗找事实。**否决为独立方案**：shadow 的事件流没有 CC 的"元数据必然在尾窗"写侧不变量，标题/首条提示可能停在文件任意位置，尾窗命中率不可控，退化路径仍是全扫描。可作为 C 的降级读法组件保留。

### 推荐

**C 为主线 + 现行全扫描保留为降级重建路径**。理由：
1. 是唯一零 wire/零消费方波及的方案（B2 最少动版本矩阵）；
2. 与 workspace 既有 stamp 对账缓存模式同构（`counts` 内存缓存先例），不引入新机制类别；
3. 禁 DB 红线内最干净的缓存形态：jsonl 恒为真源，facts 永远可丢弃重建；
4. 同时根治 P1/P2 并为 P3 提供信号化改造的落点。

---

## 5. 决策记录（2026-09-14 用户定夺）

- **D1 元数据载体 → 方案 C sidecar 缓存**：`<id>.facts.json` 派生投影，写时 O(1) 更新 + stamp 对账 + 缺失/不一致即全扫描重建自愈；零 wire 变更、零 EventKind 臂、零消费方波及。
- **D2 条数上限 → 无上限**：CC 实证路径；facts 命中后每文件成本为一次小文件读，mtime + UUIDv7 排序不变。
- **D3 超限/异常呈现 → 灰行 + 原因注记**：超限（>512MB）/损坏文件保留在列表中，渲染为降级行并注记原因，不可 resume；根治 P3 静默蒸发。
- **D4 渐进装载 → 不随首轮立项**：stamp 全命中后装载已毫秒级；首屏 stat 行 + 后台补 facts 留作数千会话超大盘的后续增强。
- **D5 存量迁移 → 惰性重建**：存量会话首次进列表时降级走现行全扫描并顺手写回 facts，此后命中；不引入后台预热链路。

下一步：按上述决策起草任务合约（agent-spec）。主体落点 shadow-rollout（facts 读写 + `session_summaries` 读路径 + fork `inherited_count`）与 shadow-tui / shadow-cli（降级行渲染），均在 192 边界允许的 crate 集合内。

---

## 6. 若立项：验收度量建议

- picker 打开成本从 O(总字节) 降为 O(文件数 × 常量)：98 文件规模 < 10ms；构造 1000 会话 × 50MB 的合成库验证 < 100ms 量级（stamp 全命中路径）。
- 降级重建路径与现行行为逐字节等价（同 skip 集、同排序、同 fork 投影）。
- facts 缺失 / 戳不匹配 / 外部篡改 / 超限四类注入测试均自愈且列表不缺失、不重复。
- `--continue` 与启动 unclean-exit 检查共用新路径，启动成本同比例下降。
