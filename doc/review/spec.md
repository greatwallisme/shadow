# specs/ 合约库审计与迁移重构方案

| 字段 | 内容 |
| --- | --- |
| 审计日期 | 2026-09-24 |
| 审计对象 | `specs/**`（221 文件：220 任务合约 + `project.spec.md`）、`knowledge/requirements/**`、`.agent-spec/**`、`crates/*/CLAUDE.md` 中的验证调用约定 |
| 工具版本 | `agent-spec 1.2.0`（源码只读核对：`/root/project/reference/agent-spec`） |
| 审计方式 | 纯只读：机械解析（自写 Python 解析 220 合约 → 623 规则 / 2686 场景）+ `agent-spec parse/lint/audit/contract/archive` 实跑 + 工具源码逐行核对裁决语义 + 全仓测试函数名交叉索引 |
| 交付约束 | **本次未修改任何合约、未修改任何代码**；仅新增本报告 |
| 结论 | **P0=1（验证射程与合约射程脱钩，22% 场景系统性 skip）、P1=4、P2=6、P3=4** |

---

## 0. 结论摘要

合约库现在的问题**不是"写得不好"，而是"没有人退役 + 验证射程和合约射程不一致"**，导致门禁呈现**假绿**：

1. **143 个修复期合约（035–177）+ 43 个后续合约（178–221）从未退役**，全部留在 `specs/` 活跃扫描集里。`agent-spec archive --dry-run` 当前**选中 0 个**（无 `done/completed` 标签、无通过证据）。
2. **104/220 合约的场景测试分布在 >1 个 crate**，而仓库约定的验证命令是 `--code crates/<crate-dir>`。工具源码（`src/spec_verify/test_verifier.rs:132`）把 `--code` 向上找 `Cargo.toml` 得到的**第一个**目录当工作区根 —— 传 `crates/shadow-core` 就只跑 shadow-core 的包。结果：**593/2686（22%）场景落入 `Skip`**，112/220 合约至少有一条场景从未被检查。
3. **`Skip` 在 lifecycle 里是非通过**（`src/spec_gateway/lifecycle.rs:242`），但**没有任何自动化在跑**：仓库无 CI、`.agent-spec/runs/` 里只有 14 个 spec 名、32 条历史运行记录（最新的是 8 月），`cargo test --workspace`/`guard` 全靠人手动想起。**没实现的功能/被删掉的测试没有任何机制能主动发现。**
4. **边界已失去约束力**：116 个文件路径被 >1 个合约声明，`crates/shadow-cli/src/run.rs` 被 **36 个合约**同时声明为"允许修改"（`interactive.rs` 34 个）。任何改动都能被其中之一放行，BoundariesVerifier 永远不会报错。此外边界段头存在双方言：**33 个合约用英文** `### Allowed Changes` / `### Forbidden`（工具两种都识别，但人工检索与文档一致性上是隐患），`shadow-183` 连 `Forbidden` 都没有。

迁移方向已经由工具链给定（见 `.claude/skills/agent-spec-*`）：

> **task 合约一次性 → `promote` 成熟 Rule 进 `spec: capability` 活合约库（`specs/capabilities/`）→ 打 `done` 标签 + 留存通过证据 → `archive` 移出活跃集。**

---

## 1. 现状量化

### 1.1 规模与构成

| 指标 | 数值 |
| --- | --- |
| 合约文件 | 221（220 `spec: task` + 1 `spec: project`）；38,032 行 |
| 编号 | 001–221，**缺 210** |
| 规则（`### Rule:`） | 631（`agent-spec audit` 口径，0 unproven；自写解析 623，差异来自解析容错） |
| 场景 | 2686（`critical` 标记 470 条，占 17.5%） |
| 测试选择器 | 2686 全覆盖：块式（`过滤:`）1693 / 行内（`测试: name`）993 |
| 无解析到 `层级` 的场景 | **1033 / 2686（38%）**，其中 75 条写了 `层级:` 却被解析器丢弃 |
| 依赖边（`depends`） | 305（fix→fix 边 58） |
| 被 ≥1 合约依赖的合约 | 114 |

### 1.2 纪元分布（这是"乱"的结构来源）

| 编号区间 | 性质 | 数量 |
| --- | --- | --- |
| 001–034 | v1 能力基线（`satisfies` 齐全） | 34 |
| 035–076 | M1 评审修复 R3–R8 | 42 |
| 077–089 | M2 评审修复 | 13 |
| 090–118 | M3 评审修复 | 29 |
| 119–177 | M4 评审修复/特性 | 59 |
| 178–221 | M5/后续 特性+修复 | 43 |

**143 个合约是"一次性修复单"**（按标签统计 `review-fix` 121 + `fix` 14），它们的生命周期本该是"实现→验证→stamp→archive"，实际全部滞留。

### 1.3 门禁现状（假绿的证据）

| 门禁 | 现状 | 问题 |
| --- | --- | --- |
| `lint --min-score 0.7` | 全文 0 ERROR / 0 WARN / **434 INFO**（implicit-dep 324、bdd-implementation-detail-step 62、vague-verb 26、bdd-rule-grouping 19、platform-decision-tag 3） | INFO 级不阻断，lint **不检查测试名是否存在**、不检查跨 crate 射程、不检查边界覆盖率 |
| `lifecycle` | 需要手动逐合约跑，且默认 `--change-scope none` → **边界层根本不跑**（`src/spec_verify/boundaries.rs:22`） | 边界只在 `guard`（默认 staged）里生效 |
| `guard` | 仓库无 CI、无 git hook（`.github/` 不存在） | 220 合约 × 逐场景 `cargo test` ≈ **2686 次 cargo 调用**，实际不可能手动跑完 → 没人跑 |
| `archive` | `--dry-run` **选中 0 个** | 无 `done` 标签；`.agent-spec/runs/` 仅 32 条记录、覆盖 14 个 spec 名、且最新的是 8 月 |
| `lint-knowledge` / `requirements graph --gate` | 通过（27 docs / 0 findings） | 但 26 条 REQ **全部是 `status: proposed`**，从未 transition 到 accepted |
| `traceability` | 220 合约中 **176 个没有 `satisfies:`** | 需求 → 合约链路只覆盖 001–034；M4/M5 全部特性无需求来源 |

### 1.4 已经发生的静默失效（实证样本）

| 样本 | 现象 | 证据 |
| --- | --- | --- |
| `shadow-092`（memory 替换循环安全） | 合约**自身已声明废除**（frontmatter `superseded_by: shadow-180` + `superseded_date` + 正文"已废除…本合约保留原文作历史记录，完成条件不再约束实现"），6 条场景绑定的测试已随实现删除 → 永远 `Skip`；但文件仍在活跃扫描集里 | 选择器 `test_replace_case_insensitive_*` / `test_dream_absolutizes_dates` 全仓 0 命中；`superseded_by:` 是仓库**自造字段，工具不消费**（全库仅此 1 例） |
| `shadow-190` | 唯一一条运行记录：`22/23 passed, 0 failed, **1 skipped**` → `passing: false`，但合约仍在活跃集 | `.agent-spec/runs/.agent-spec/runs/1789183455-shadow-190-*.json`；缺失的 `test_tmux_status_pane_and_alert` 全仓 0 命中 |
| 12 个合约的**边界与验证面错位** | 18 条场景的测试落在合约 `允许修改` 的 crate 集合之外（如 `shadow-024` 只允许 `shadow-flags`，却有 3 条场景的测试在 `shadow-cli`/`shadow-config`）；`shadow-096` 只允许 `shadow-provider`，端到端场景的测试在 `shadow-core` | 边界描述的是"能改哪里"，与"谁来证明"脱节 |
| `shadow-182` / `shadow-197` | 两个合约共用一个**不存在**的幽灵选择器 `test_footer_hint_yields_to_hard_floor` | 全仓 0 命中；`shadow-205` 另有幽灵名 `test_minimal_marker_yields_to_hard_floor_at_narrow_width` |
| `shadow-160` | 一个合约 63 场景、跨 4 crate、874 行（最大） | 单合约体量已超过"可评审"阈值 |

### 1.5 单 crate `--code` 下的 skip 全景（按合约）

> 口径：自写解析 + 全仓 `fn` 索引（子串匹配，与 cargo `test <filter>` 同语义）。把每个合约的"主导 crate"当 `--code`，统计落在其他 crate / 无测试命中的场景数。112 个合约受影响，合计 **593 条**。

| skip 数 | 合约 |
| --- | --- |
| 20–23 | `180`(23)、`155`(22)、`160`(20) |
| 14–17 | `158`(17)、`204`(16)、`181`(16)、`216`(16)、`172`(14)、`184`(14) |
| 9–13 | `190`(13)、`186`(12)、`156`(12)、`182`(11)、`187`(11)、`193`(10)、`128`(9)、`205`(9)、`219`(9) |
| 其余 94 个合约 | 1–8 |

---

## 2. 根因分析

### R1（P0）验证射程 ⊥ 合约射程 —— `--code` 单 crate 约定与跨 crate 合约冲突

- 工具实现：`find_workspace_root()` 从 `--code` 目录**向上找到第一个含 `Cargo.toml` 的目录**即返回（`src/spec_verify/test_verifier.rs:132-151`），随后 `cargo test -q <filter>` 在该目录执行。
- shadow 的 `crates/*/Cargo.toml` 都是**工作区成员清单**，所以 `--code crates/shadow-core` 得到的根就是 `crates/shadow-core` 本身 → cargo 默认只测该成员包 → 其余 crate 的测试**必然 0 命中**。
- 而 104/220 合约跨 crate（`shadow-core` 被 117 个合约声明、`shadow-cli` 109 个、`shadow-tui` 50 个），`crates/*/CLAUDE.md` 与 `AGENTS.md` 又恰恰写的是 `--code crates/<crate-dir>`。
- 后果：22% 场景静默 `Skip`；`Skip` 虽在 lifecycle 判非通过，但因为没人跑，等于"没检查到"。

**修法（二选一，推荐双管）**：
1. 验证统一用 `--code .`（工作区根，虚拟 manifest → cargo 跑全部成员），零合约改动即可消除这一整类 skip；
2. 需要精确定位时，给场景加结构化选择器 `包:`（`Package:`）：`build_cargo_test_args()`（`test_verifier.rs:196`）会生成 `cargo test -q -p <package> <filter>`。

### R2（P1）一次性合约从不退役，活跃集无限增长

- 143 个修复期合约（按标签 `review-fix`/`fix` 共 135 个）+ 17 个 `feature` 合约全部还在 `specs/` 根目录被 `guard`/`trace`/`requirements plan` 当活跃合约扫描。
- 归档机制（`src/spec_archive.rs`）要求**两条同时满足**：`tags` 含 `done`/`completed`；`--run-log-dir` 下存在**通过且与当前 spec 路径 + 内容指纹一致**的 lifecycle 记录。当前 `archive --dry-run` 返回"无候选"——两个条件都不满足。
- 值得注意：仓库已经自发发明了退役标记（`superseded_by` / `superseded_date` + "已废除"横幅，仅 `shadow-092` 一例）——诉求已经出现，缺的只是承接它的机制。
- 附带一个已发生踩坑：run log 的写入路径**恒为 `<run-log-dir>/.agent-spec/runs/`**（`main.rs:3231`）。历史调用传的是 `--run-log-dir .agent-spec/runs`，于是落成 `.agent-spec/runs/.agent-spec/runs/`（双嵌套）；而文档化的 `archive --run-log-dir .` 找的是 `.agent-spec/runs/` —— 层级不一致时 archive 直接报 `archive-lifecycle-missing`。正确姿势是**统一 `--run-log-dir .`**。
- 后果：**合约库只进不出**，`guard`/`trace` 越跑越慢，最后没人跑（见 R8）。

### R3（P1）边界被"多重声明"稀释到失效

| 现象 | 数值 |
| --- | --- |
| 被 >1 合约声明的路径 | **116** |
| `crates/shadow-cli/src/run.rs` 的声明者 | **36 个合约** |
| `crates/shadow-cli/src/interactive.rs` | 34 个合约 |
| `crates/shadow-core/src/agent/**` | 18 个合约 |
| 无 allow-list 的合约（本仓 0 个） | 若某合约只有 `禁止做`，BoundariesVerifier 对未命中 forbidden 的改动一律放行（`boundaries.rs:76-84`） |
| 段头方言分裂 | 187 中文（`允许修改`/`禁止做`）vs 33 英文（`Allowed Changes`/`Forbidden`），1 个缺 `Forbidden` |

合约越多，边界是**并集** → 只要还有一个合约声明该文件，改动就合法。边界从"约束"退化成"清单"。

### R4（P1）176 个合约缺 `satisfies:`，需求层只覆盖 v1

- 26 条 REQ 只被 001–034 引用；M4/M5 的 LSP、checkpoint、图像输入、极简模式、subagent 观测等**没有任何需求来源**。
- `knowledge/requirements/*` 26 条全部 `status: proposed`（治理状态从未推进）；`knowledge/decisions/` 只有 1 条真实 ADR。
- 后果：`agent-spec trace` 只能回答 v1 的问题；新特性无法反查"为什么做、谁定的"。

### R5（P2）测试选择器与真实测试面已经开始漂移

| 现象 | 数值 |
| --- | --- |
| 选择器在仓库中**无任何子串命中** | 29 个（影响 30 条场景、17 个合约） |
| 选择器被 ≥2 个合约共用 | 141 个（最多 4 个合约共用同一个） |
| 同一合约内一个选择器绑多条场景 | 16 处（如 `088` 一条测试绑 4 条场景） |
| 同名函数定义在 >1 crate | 172 个（`run` 出现在 8 个 crate、`drop` 15 个） |

选择器是**子串过滤**（cargo `test <filter>`），所以"改名成更长的名字"仍能命中，但"删掉/重构掉"就直接 `Skip`；而共用 + 跨 crate 同名会让 `Skip`/`Pass` 的**归属变得不可解释**（一条测试通过同时"证明"了 4 条不同断言）。

### R6（P2）合约内部结构漂移，两个方言并存

| 分歧点 | 方言 A（187 个任务合约） | 方言 B（33 个任务合约，编号 141–220） |
| --- | --- | --- |
| 边界段头 | `### 允许修改` / `### 禁止做` | `### Allowed Changes` / `### Forbidden` |
| 场景分组 | `### Rule: <id> — <名>` | 多数无 Rule（19 处被 lint 提示，51 个合约 **0 条 Rule**） |
| 选择器 | 块式 `过滤:` + `层级:` | 多行内 `测试:` |

子问题：

- **层内字段静默丢失**：行内写法 `测试: test_x` 紧跟一行 `层级: 单元` —— 解析器只有在 `测试:` 为空时才进入字段块模式（`src/spec_parser/parser.rs:452-477`），随后 `// Ignore blank lines and non-step text inside scenarios`（`parser.rs:499`）把 `层级:` 行**丢弃**。共 75 条场景中招；另有 958 条场景干脆没写层级。结果 `层级` 字段实际解析率只有 62%。
- 层级词表不统一：`单元/集成/守卫` 与 `unit/integration/e2e` 并存。
- 50 个合约 **0 条 Rule** → `audit` 报 645 条 ungrouped 场景（占 24%）。（本报告附录用自写解析，同口径下为 679 / 51，量级一致。）
- 25 个合约的 `name:` 不是文件 slug（写成了中文长标题），如 `shadow-205`；5 个合约 `depends: []` 但正文明确依赖多个合约。

### R7（P2）`depends` 图里有"修复链"，但语义上没有"谁才是这条路径的当前所有者"

- 305 条边中 58 条是 fix→fix（修复合约依赖另一个修复合约）。
- 组合 R3：一条路径的历史由"若干修复合约 + 1 个能力合约"共同描述，**没有单一权威**。这正是"改这块代码该跑哪个合约"无法回答的根因。

### R8（P3）没有 CI/自动化，门禁依赖人的记忆

- 无 `.github/`、无 `install-hooks` 痕迹；`cargo test`/`clippy` 的零警告标准靠人执行。
- 全量 `guard` 的成本 ≈ 2686 次 cargo 调用（每场景一次），实际不可行 → 越不跑越不敢跑。
- `.agent-spec/runs/`、`.agent-spec/trace/` 都在 `.gitignore` → **归档证据天生不可持久化**，换一台机器/一次 clean clone，archive 就再也不可能通过。

### R9（P3）项目文档与实现进度已脱钩

`doc/dev-plan.md` 的评审记录写到 148，`CLAUDE.md` 说"145 任务合约"，实际 220；`doc/contract-audit.md` 只覆盖 001–034。**没有一份文档是合约库的当前权威清单**（dev-plan 号称是权威进度源，但已落后 72 个合约）。

### R10（P3）编号/命名无治理

- 缺号 210；编号是全局单调计数器，但**含义靠 slug 猜**（`m1r3`、`m4`、`m5`、无前缀混用）。
- 37 个合约没有 `m*` 里程碑标签（183–221 多数缺失），tag 词表无约束（`review-fix` / `fix` / `class-level` / `wiring` / `fix` 混用）。

---

## 3. 目标模型（迁移后的稳态）

采用 agent-spec 的 **BDD-spine / living-spec-library** 两级结构：

```
specs/
  project.spec.md                 # 不变（项目级红线，唯一真源）
  capabilities/                   # 活合约库：稳定、少、每 crate 一份
    shadow-core.spec.md           #   spec: capability
    shadow-cli.spec.md            #   Rule id 稳定（kebab-case），不随重构改名
    shadow-provider.spec.md       #   每个路径只有一个 capability 声明
    ... (~26 份，对齐 crate 划分)
  tasks/                          # 一次性合约：短周期，实现后 archive
    shadow-222-....spec.md        #   frontmatter 必带 capability: + satisfies:
```

**不变式（迁移必须达成）**：

| # | 不变式 | 当前 | 目标 |
| --- | --- | --- | --- |
| I1 | 每个 `crates/**` 文件路径恰好被 **1 个** capability 声明 | 116 路径多重声明 | 0 |
| I2 | 每个 task 合约 `satisfies:` 非空且指向 `knowledge/` 已 accepted 的 artifact | 176 缺失 | 0 |
| I3 | 每个场景选择器在全仓**唯一命中且非空** | 29 空 / 141 共用 | 0 |
| I4 | 场景一律块式选择器（`过滤:` + `层级:`），层级词表取 `单元/集成/守卫` | 993 行内 / 1033 无层级 | 0 |
| I5 | 每个场景属于一个 `Rule:` | 645 ungrouped | 0 |
| I6 | 验证统一 `--code .`（跨 crate），块式选择器按需带 `包:` | 单 crate 约定 | 0 |
| I7 | 每个已完成的 task 有 run log 证据 + `done` 标签，并被 archive | archive 候选 0 | 全部历史合约 |
| I8 | `specs/` 活跃集规模受控（capability ≈ 26 + 在飞的 task） | 220 | ≤ 40 |
| I9 | CI 强制：`lint` + `lint-knowledge --gate` + `guard --change-scope worktree` | 无 | 每次提交 |

**命名与标签规范（迁移期同时落地）**：

- capability：`specs/capabilities/<crate-stem>.spec.md`，`name:` = 文件名（不许中文长标题）。
- task：`specs/tasks/shadow-NNN-<slug>.spec.md`，`name:` = 文件 stem；tag 至少 `[m<里程碑>, task]` + `[done]`/`[completed]` 收尾。
- Rule id：`^[a-z][a-z0-9-]*$`，**一旦 promote 进 capability 永不变更**。
- 层级词表：`单元 | 集成 | 守卫`（替代 `unit/integration/e2e`）。

---

## 4. 迁移方案（P0 → P6）

> 每一阶段都**先跑证据、再改合约**；每阶段的产物都可独立回滚（纯文件迁移 + git）。

### P0 — 恢复基线（不动合约）

| 项 | 动作 | 验收 |
| --- | --- | --- |
| P0.1 | 等当前在飞的修复回合（`003/032/160/162/180` 五个合约 + 对应代码）落地，`cargo build/test --workspace` 全绿 | 工作区可编译，`cargo test --workspace` 0 fail |
| P0.2 | 跑一次**全量**`--code .` 的 lifecycle，落 run log：<br>`for s in specs/shadow-*.spec.md; do agent-spec lifecycle "$s" --code . --format json --run-log-dir . > /dev/null; done` | 生成 ≥220 条 run log（落在 `.agent-spec/runs/`）；产出**真实的** skip/fail 清单 |
| P0.3 | 用 `agent-spec audit` + 本报告的机械口径生成 `doc/review/spec-baseline.md`（基线快照，含每条 skip 的归因） | 冻结基线数字（本报告 §1 即初版） |
| P0.4 | 统一 run log 路径为 **`--run-log-dir .`**（写入恒为 `<dir>/.agent-spec/runs/`，`main.rs:3231`）；把历史双嵌套日志搬回 `mv .agent-spec/runs/.agent-spec/runs/*.json .agent-spec/runs/`；并决定是否把 `runs/` 从 `.gitignore` 移出（见 §6 待定夺 3 / §7 风险 R-a） | `agent-spec archive --dry-run` 能读到记录（即使仍 0 候选） |

**为什么必须先做**：P1 之后所有"修好了"的判断都依赖这份基线；不先跑一次，就永远不知道 593 条 skip 里有多少是"没跑"，有多少是"跑不过"。

### P1 — 射程对齐（机械、零语义变更）

| 项 | 动作 | 验收 |
| --- | --- | --- |
| P1.1 | 全仓验证命令统一为 `--code .`：更新 `AGENTS.md`、`CLAUDE.md`、26 个 `crates/*/CLAUDE.md` 的命令行（把 `--code crates/<x>` 全部替换 / 注明跨 crate 一律 `--code .`） | grep 无 `--code crates/` 残留 |
| P1.2 | 修 29 个"无命中"选择器：先按 `agent-spec discover --from-codebase --code crates/<crate>` 反查真实测试名，重绑或**删除已死的场景**（`092` 属于后者） | 29 → 0；`092` 6 条死场景删除需在合约里写明"测试面已随实现删除" |
| P1.3 | 141 个跨合约共用选择器 + 16 处同合约复用：拆成各合约独立测试（真正重复的断言抽公共 helper），做到"一条测试只证明一条 Rule" | 共用 → 0 |
| P1.4 | 993 个行内选择器改块式 `过滤:` + `层级:`；补 958 条缺失层级；`unit/integration/e2e` 归一 | 解析出的层级覆盖 2686/2686 |
| P1.5 | 对同名跨 crate 的测试加 `包:` 精确绑定（172 个同名函数里，凡被合约引用的都要绑） | 每条选择器 `cargo test -p X <f>` 唯一命中 |

### P2 — 定 capability 地图 + 单源归属（先文档后代码）

| 项 | 动作 | 验收 |
| --- | --- | --- |
| P2.1 | 产出 `doc/spec-capability-map.md`：crate × capability × 路径归属表（建议 26 个 crate → 26 份 capability，跨切面（memory/compaction/subagent/LSP）在 `shadow-core` capability 内用 Rule 分区） | 702 个被声明路径中每条路径**恰好**落一个 capability |
| P2.2 | 用户定夺 3 个归属争议（见 §6 待定夺） | 无 TBD |
| P2.3 | 用 `agent-spec init --level task` 之外的路径手工建 `specs/capabilities/*.spec.md`（`spec: capability`），把 001–034 的能力规则 + 该 crate 全部历史修复合约的**仍然有效**规则搬进去 | 每个 capability 的 Rule 有 ≥1 场景；`audit` unproven=0 |

### P3 — promote + archive（退场）

对 035–221 的**每一个**历史合约重复以下四步：

```bash
# 1) 判定存活：哪些 Rule 的断言仍然成立且仍需要守卫？
#    （被 capability 已有 Rule 覆盖的 → 丢弃；独有的 → 保留）
# 2) 提升：把存活 Rule promote 进对应 capability（gate：其场景必须通过）
agent-spec promote specs/shadow-160-*.spec.md \
  --rule recall-cap-budget --to shadow-core --code .
# 3) 证据：给合约打 done，并留下通过记录
#    frontmatter: tags: [..., done]
agent-spec lifecycle specs/shadow-160-*.spec.md --code . --format json --run-log-dir .
# 4) 退场
agent-spec archive --dry-run          # 先看诊断
agent-spec archive                    # 移到 .agent-spec/archive/specs/ 并写 knowledge/context/spec-archives.md
```

| 项 | 动作 | 验收 |
| --- | --- | --- |
| P3.0 | 对已明确废除的合约（如 `092`：先例已写好 `superseded_by` + 横幅），直接确认无存活 Rule → 走 P3.3 归档 | 活跃集中不再有"已废除但仍被扫描"的合约 |
| P3.1 | 按 §9 附表逐合约执行 | `archive --dry-run` 候选覆盖全部 035–221 |
| P3.2 | `specs/` 活跃集收敛为 `capabilities/` + 在飞 task | `ls specs/*.spec.md` 为空 |
| P3.3 | 生成归档摘要 `knowledge/context/spec-archives.md` 并 review 关键词是否可检索 | 每个归档合约 1 行摘要 + 测试名 + 日期 |

### P4 — 需求与治理补齐

| 项 | 动作 | 验收 |
| --- | --- | --- |
| P4.1 | 为 M4/M5 的独有能力补 `knowledge/requirements/req-shadow-027+.md`（LSP / checkpoint / 图像输入 / 极简模式 / subagent 观测 / memory 质量 / 会话列表 / 中断响应 …） | 每个 capability 的每条 Rule 可回溯到 ≥1 REQ |
| P4.2 | `agent-spec requirements transition <ID> --to accepted` 推进 26 条 proposed | 0 条 proposed |
| P4.3 | 给 capability 补 `satisfies:`；task 合约 frontmatter 加 `capability:` | 176 缺失 → 0 |
| P4.4 | 把 `doc/dev-plan.md` 从"进度台账"改造成"里程节点"，权威清单交给 `specs/` + `audit`（避免 R9 复发） | dev-plan 不再声称"145 合约" |

### P5 — 门禁自动化

| 项 | 动作 | 验收 |
| --- | --- | --- |
| P5.1 | 加 `.github/workflows/spec.yml`（或本地 `agent-spec install-hooks`）：`lint --min-score 0.7` + `lint-knowledge --gate` + `requirements graph --gate` + `guard --spec-dir specs --code . --change-scope worktree` | 每次 PR 必跑 |
| P5.2 | 因 `guard` 全量成本高（2686 次 cargo），改为**变更驱动**：先用 `agent-spec atlas affected` / `--change <path>` 缩小到"声明了该路径的 capability"，只跑命中的 capability | 单次门禁 < 5 min |
| P5.3 | 加结构守卫（`agent-spec check-structure`）：禁止 `specs/tasks/**` 出现 `capability` 之外的新合约、禁止 `crates/**` 出现无归属路径 | 违规即非零退出 |
| P5.4 | 归档策略量化：活跃 task 数 > 12 或某 capability 规则 > 40 时告警 | `audit` 日报 |

### P6 — 常态化

- 新功能 = 先写 `specs/tasks/shadow-NNN-*.spec.md`（带 `capability:` + `satisfies:` + 块式选择器），实现 → lifecycle（`--code .`）→ promote 存活 Rule → 打 `done` → archive。
- 每季度一次 `agent-spec audit` 复核 ungrouped / unproven / open questions。

---

## 5. 分期投入与顺序约束

```
P0 (基线)  ──►  P1 (射程/选择器)  ──►  P2 (capability 地图)  ──►  P3 (promote+archive)  ──►  P4 (需求)  ──►  P5 (CI)
   │                  │                      │                          │
   └── 必须先有全绿构建；否则一切都是 uncertain，无法区分"没跑"与"跑不过"
```

- P1 与 P2 可部分并行，但 **P3 必须等 P2**：没有 capability 地图就没有 promote 的落点。
- P3 必须等 P0 的 run log：archive 硬要求通过证据。
- P5 必须等 P3：活跃集不收敛，`guard` 不可能进 CI。

---

## 6. 待用户定夺（3 项）

1. **capability 粒度**：一 crate 一份（26 份，边界天然单一）vs 一领域一份（约 12 份，但单份会跨 crate 且重新引入多重声明）。建议**一 crate 一份**，跨切面用 Rule 分区。
2. **跨 crate 特性的归属**：像 `181 图像输入`（跨 7 crate）、`189 AskUserQuestion`（跨 5 crate）这类特性，最终规则应落在**哪个** capability？（建议：落在"协议/事件定义所在 crate"的 capability，其余 crate 只保留"消费面"Rule。）
3. **run log 是否入库**：`.agent-spec/runs/` 现在被 gitignore → 归档证据不可持久。选项：(a) 把 `runs/` 纳入版本控制（体积小、文本）；(b) 归档时把证据摘要写入 `knowledge/context/spec-archives.md`（已可检索、已入库），`runs/` 仍本地；(c) P5 的 CI 每次重跑再生。建议 **(b)+(c)**。

---

## 7. 风险与对策

| # | 风险 | 影响 | 对策 |
| --- | --- | --- | --- |
| R-a | 归档后历史上下文丢失（为什么当初这么改） | 决策链断裂 | promote 保留 Rule id；`spec-archives.md` 摘要 + 原文留在 `.agent-spec/archive/specs/`（入库） |
| R-b | P1 修选择器会**暴露真实失败**（测试名修对后才发现测试没过或压根没实现） | 短期红灯变多 | 这正是目标。预算单独一轮修复；按 capability 分批，先修 shadow-core/provider/cli 三个高频域 |
| R-c | 行内→块式批量改写碰 2686 处 | 机械错误风险 | 写一次性脚本 + 每批跑 `agent-spec parse` 全量 0 error 校验（当前 parse 已 0 error，可作为回归基线） |
| R-d | 合并规则时"过度合并"成巨型 capability | 重新变成没人看的大文件 | 单 capability ≤ 40 条 Rule；超限拆 Rule 分区或按子模块再分 |
| R-e | archive 是**移动**文件，git 历史需要 `--follow` 才连续 | 追溯成本 | 归档 commit 单独提交、消息带原路径，便于 `git log --follow` |
| R-f | 26 条 REQ 转 accepted 会让 `requirements plan --gate` 变严 | 门禁突然变红 | 与 P4.1 补需求同步做，一次性收敛 |

---

## 8. 验证方案（如何证明迁移成功）

| 指标 | 基线（本报告实测） | 目标 | 采集命令 |
| --- | --- | --- | --- |
| 单 crate `--code` 下的 skip 场景数 | 593 | 0（统一 `--code .`） | P0.2 的 run log 汇总 |
| 有 skip 的合约数 | 112 | 0 | 同上 |
| 无命中选择器 | 29 | 0 | `discover` 交叉 + 自写索引 |
| 无解析层级的场景 | 1033 | 0 | `agent-spec parse` 全量 |
| ungrouped 场景 | 645（`audit` 口径） | 0 | `agent-spec audit` |
| 边界段头方言数 | 2（187 中 / 33 EN） | 1 | 自写扫描 |
| 缺 `Forbidden` 的合约 | 1（`shadow-183`） | 0 | 自写扫描 |
| 路径多重声明 | 116 | 0 | 自写扫描 |
| 边界与验证面错位的合约 | 12（18 条场景） | 0 | 自写扫描 |
| 无 `satisfies:` 的合约 | 176（220 任务合约） | 0 | 自写扫描 |
| `proposed` 需求数 | 26 | 0 | `requirements graph --gate` |
| `specs/` 活跃合约数 | 220 | ≤ 40 | `ls specs/*.spec.md` |
| archive 候选数 | 0 | 历史全量 | `archive --dry-run` |
| 有 run log 的 spec 名 | 14 | 全量在途 | `ls .agent-spec/runs` |

**端到端验收（迁移收尾时）**：

```bash
cargo test --workspace                       # 0 fail
cargo clippy --workspace --all-targets       # 0 warn（现行硬标准不变）
agent-spec lint --min-score 0.7 specs/**/*.spec.md   # 0 ERROR / 0 WARN
agent-spec audit --spec-dir specs            # ungrouped=0 / unproven=0
agent-spec lint-knowledge --gate             # exit 0
agent-spec requirements graph --gate         # exit 0
agent-spec guard --spec-dir specs --code . --change-scope worktree   # exit 0 且耗时 < 5min
for s in specs/capabilities/*.spec.md; do agent-spec lifecycle "$s" --code . ; done   # 全部 pass、0 skip
```

---

## 9. 附录 A — 全量合约处置清单

列含义：**无Rule** = 未归入任何 `### Rule:` 的场景数；**跨crate** = 场景测试分布在不同 crate 数；**无测试** = 选择器在仓库中无命中（子串口径）；**边界方言** = `中`（`允许修改`/`禁止做`）/`EN`（`Allowed Changes`/`Forbidden`）；**禁做** = 是否有 `Forbidden` 段；**depends** = 依赖边数。
**建议处置**：A1 = 升格为 capability 并吸收同 crate 历史规则 / A2 = promote 存活 Rule 后 archive / A3 = 先修测试绑定再退场。

| # | spec | 纪元 | 规则 | 场景 | 无Rule | 跨crate | 无测试 | 边界方言 | 禁做 | satisfies | depends | 建议处置 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | `shadow-001-workspace` | 能力基线 | 2 | 8 | 0 | 1 | 0 | 中 | 有 | 有 | 0 | A1 升格 capability（吸收同 crate 修复规则） |
| 2 | `shadow-002-core-loop` | 能力基线 | 2 | 7 | 0 | 1 | 0 | 中 | 有 | 有 | 1 | A1 升格 capability（吸收同 crate 修复规则） |
| 3 | `shadow-003-session-persistence` | 能力基线 | 2 | 8 | 0 | 1 | **1** | 中 | 有 | 有 | 1 | A1 升格 capability（吸收同 crate 修复规则） |
| 4 | `shadow-004-provider-deepseek` | 能力基线 | 3 | 12 | 0 | 3 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 5 | `shadow-005-cache-discipline` | 能力基线 | 2 | 7 | 0 | 1 | 0 | 中 | 有 | 有 | 1 | A1 升格 capability（吸收同 crate 修复规则） |
| 6 | `shadow-006-tool-system` | 能力基线 | 3 | 12 | 0 | 1 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 7 | `shadow-007-permission-model` | 能力基线 | 3 | 7 | 0 | 1 | 0 | 中 | 有 | 有 | 1 | A1 升格 capability（吸收同 crate 修复规则） |
| 8 | `shadow-008-config-layer` | 能力基线 | 3 | 12 | 0 | 1 | 0 | 中 | 有 | 有 | 1 | A1 升格 capability（吸收同 crate 修复规则） |
| 9 | `shadow-009-cli-modes` | 能力基线 | 3 | 6 | 0 | 2 | 0 | 中 | 有 | 有 | 3 | A1 升格 capability（吸收同 crate 修复规则） |
| 10 | `shadow-010-tui-framework` | 能力基线 | 2 | 7 | 0 | 1 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 11 | `shadow-011-tui-env-adaptation` | 能力基线 | 2 | 10 | 0 | 1 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 12 | `shadow-012-mcp-client` | 能力基线 | 2 | 6 | 0 | 1 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 13 | `shadow-013-hooks-system` | 能力基线 | 3 | 14 | 0 | 1 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 14 | `shadow-014-slash-commands` | 能力基线 | 2 | 5 | 0 | 1 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 15 | `shadow-015-lua-runtime` | 能力基线 | 2 | 7 | 0 | 1 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 16 | `shadow-016-lua-stdlib` | 能力基线 | 3 | 5 | 0 | 1 | 0 | 中 | 有 | 有 | 1 | A1 升格 capability（吸收同 crate 修复规则） |
| 17 | `shadow-017-skills` | 能力基线 | 4 | 17 | 0 | 2 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 18 | `shadow-018-agents` | 能力基线 | 2 | 9 | 0 | 2 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 19 | `shadow-019-config-hot-reload` | 能力基线 | 3 | 10 | 0 | 1 | 0 | 中 | 有 | 有 | 4 | A1 升格 capability（吸收同 crate 修复规则） |
| 20 | `shadow-020-cache-diagnostics` | 能力基线 | 3 | 6 | 0 | 1 | 0 | 中 | 有 | 有 | 1 | A1 升格 capability（吸收同 crate 修复规则） |
| 21 | `shadow-021-provider-openai` | 能力基线 | 4 | 11 | 0 | 2 | 0 | 中 | 有 | 有 | 1 | A1 升格 capability（吸收同 crate 修复规则） |
| 22 | `shadow-022-sdk` | 能力基线 | 3 | 6 | 0 | 1 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 23 | `shadow-023-project-instruction-files` | 能力基线 | 5 | 16 | 0 | 1 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 24 | `shadow-024-feature-flags` | 能力基线 | 2 | 8 | 0 | 3 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 25 | `shadow-025-auto-memory` | 能力基线 | 3 | 18 | 0 | 3 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 26 | `shadow-026-subagents` | 能力基线 | 2 | 6 | 0 | 1 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 27 | `shadow-027-compaction` | 能力基线 | 3 | 23 | 0 | 2 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 28 | `shadow-028-provider-anthropic` | 能力基线 | 4 | 10 | 0 | 2 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 29 | `shadow-029-remote-server` | 能力基线 | 3 | 6 | 0 | 1 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 30 | `shadow-030-ssh-remote` | 能力基线 | 2 | 5 | 0 | 1 | 0 | 中 | 有 | 有 | 1 | A1 升格 capability（吸收同 crate 修复规则） |
| 31 | `shadow-031-auth-audit` | 能力基线 | 2 | 7 | 0 | 2 | 0 | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 32 | `shadow-032-linux-sandbox` | 能力基线 | 2 | 9 | 0 | 1 | **3** | 中 | 有 | 有 | 2 | A1 升格 capability（吸收同 crate 修复规则） |
| 33 | `shadow-033-prompt-injection-defense` | 能力基线 | 3 | 9 | 0 | 2 | 0 | 中 | 有 | 有 | 3 | A1 升格 capability（吸收同 crate 修复规则） |
| 34 | `shadow-034-contract-stability` | 能力基线 | 4 | 16 | 0 | 5 | 0 | 中 | 有 | 有 | 3 | A1 升格 capability（吸收同 crate 修复规则） |
| 35 | `shadow-035-m1r3-permission-security` | 修复 | 4 | 10 | 0 | 3 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 36 | `shadow-036-m1r3-credential-resume` | 修复 | 3 | 7 | 0 | 2 | 0 | 中 | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 37 | `shadow-037-m1r3-provider-wiring` | 修复 | 3 | 9 | 0 | 2 | **2** | 中 | 有 | — | 3 | A3 先修测试绑定 → promote → archive |
| 38 | `shadow-038-m1r3-core-loop-semantics` | 修复 | 3 | 6 | 0 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 39 | `shadow-039-m1r3-cache-prefix-wiring` | 修复 | 3 | 6 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 40 | `shadow-040-m1r3-test-hygiene` | 修复 | 3 | 5 | 0 | 1 | **1** | 中 | 有 | — | 2 | A3 先修测试绑定 → promote → archive |
| 41 | `shadow-041-m1r3-reuse-cleanup` | 修复 | 2 | 5 | 0 | 2 | 0 | 中 | 有 | — | 3 | A2 规则拆入各 crate capability → archive |
| 42 | `shadow-042-m1r4-permission-security` | 修复 | 7 | 12 | 0 | 3 | 0 | 中 | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 43 | `shadow-043-m1r4-tool-pipeline` | 修复 | 9 | 12 | 0 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 44 | `shadow-044-m1r4-core-loop` | 修复 | 6 | 9 | 0 | 2 | 0 | 中 | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 45 | `shadow-045-m1r4-provider-reliability` | 修复 | 6 | 10 | 0 | 1 | 0 | 中 | 有 | — | 3 | A2 promote → archive |
| 46 | `shadow-046-m1r4-session-store` | 修复 | 8 | 11 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 47 | `shadow-047-m1r4-config-layer` | 修复 | 5 | 8 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 48 | `shadow-048-m1r4-cli-modes` | 修复 | 6 | 8 | 0 | 1 | **1** | 中 | 有 | — | 2 | A3 先修测试绑定 → promote → archive |
| 49 | `shadow-049-m1r4-redaction-audit` | 修复 | 4 | 6 | 0 | 2 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 50 | `shadow-050-m1r4-tui-wiring` | 修复 | 4 | 9 | 0 | 2 | 0 | 中 | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 51 | `shadow-051-m1r4-cache-diagnostics` | 修复 | 3 | 7 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 52 | `shadow-052-m1r5-permission-security` | 修复 | 7 | 16 | 0 | 2 | 0 | 中 | 有 | — | 3 | A2 规则拆入各 crate capability → archive |
| 53 | `shadow-053-m1r5-tool-pipeline` | 修复 | 7 | 10 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 54 | `shadow-054-m1r5-core-loop` | 修复 | 5 | 9 | 0 | 3 | 0 | 中 | 有 | — | 3 | A2 规则拆入各 crate capability → archive |
| 55 | `shadow-055-m1r5-provider-sse` | 修复 | 7 | 8 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 56 | `shadow-056-m1r5-provider-credential` | 修复 | 6 | 9 | 0 | 1 | 0 | 中 | 有 | — | 3 | A2 promote → archive |
| 57 | `shadow-057-m1r5-session-store` | 修复 | 8 | 11 | 0 | 1 | 0 | 中 | 有 | — | 3 | A2 promote → archive |
| 58 | `shadow-058-m1r5-config-layer` | 修复 | 7 | 13 | 0 | 2 | 0 | 中 | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 59 | `shadow-059-m1r5-cli-modes` | 修复 | 6 | 9 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 60 | `shadow-060-m1r5-tui-wiring` | 修复 | 6 | 9 | 0 | 1 | 0 | 中 | 有 | — | 3 | A2 promote → archive |
| 61 | `shadow-061-m1r6-permission-security` | 修复 | 3 | 10 | 0 | 1 | 0 | 中 | 有 | — | 4 | A2 promote → archive |
| 62 | `shadow-062-m1r6-cache-flags-wiring` | 修复 | 3 | 8 | 0 | 1 | 0 | 中 | 有 | — | 5 | A2 promote → archive |
| 63 | `shadow-063-m1r7-process-substitution` | 修复 | 4 | 11 | 0 | 1 | 0 | 中 | 有 | — | 3 | A2 promote → archive |
| 64 | `shadow-064-m1r7-resume-dangling-toolcall` | 修复 | 4 | 8 | 0 | 1 | 0 | 中 | 有 | — | 3 | A2 promote → archive |
| 65 | `shadow-065-m1r7-interactive-persist` | 修复 | 4 | 7 | 0 | 1 | 0 | 中 | 有 | — | 3 | A2 promote → archive |
| 66 | `shadow-066-m1r7-compaction-fork-wiring` | 修复 | 4 | 9 | 0 | 1 | 0 | 中 | 有 | — | 4 | A2 promote → archive |
| 67 | `shadow-067-m1r7-interrupt-behavior` | 修复 | 3 | 5 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 68 | `shadow-068-m1r7-core-efficiency` | 修复 | 5 | 10 | 0 | 1 | 0 | 中 | 有 | — | 3 | A2 promote → archive |
| 69 | `shadow-069-m1r7-execpolicy-efficiency` | 修复 | 1 | 4 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 70 | `shadow-070-m1r7-cli-efficiency` | 修复 | 3 | 5 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 71 | `shadow-071-m1r7-tui-efficiency` | 修复 | 5 | 7 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 72 | `shadow-072-m1r7-invariant-guards` | 修复 | 5 | 10 | 0 | 1 | 0 | 中 | 有 | — | 5 | A2 promote → archive |
| 73 | `shadow-073-m1r8-compact-fork-continuation` | 修复 | 2 | 10 | 0 | 1 | 0 | 中 | 有 | — | 3 | A2 promote → archive |
| 74 | `shadow-074-m1r8-redirect-target-family-guard` | 修复 | 2 | 11 | 0 | 1 | 0 | 中 | 有 | — | 4 | A2 promote → archive |
| 75 | `shadow-075-m1r8-policy-and-turn-semantics` | 修复 | 2 | 8 | 0 | 3 | 0 | 中 | 有 | — | 4 | A2 规则拆入各 crate capability → archive |
| 76 | `shadow-076-m1r8-prefix-clone-and-persist-invariant` | 修复 | 2 | 8 | 0 | 2 | 0 | 中 | 有 | — | 3 | A2 规则拆入各 crate capability → archive |
| 77 | `shadow-077-m2-lua-plugin-trust-hardening` | 修复 | 3 | 11 | 0 | 2 | 0 | 中 | 有 | — | 3 | A2 规则拆入各 crate capability → archive |
| 78 | `shadow-078-m2-mcp-transport-lifecycle` | 修复 | 5 | 10 | 0 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 79 | `shadow-079-m2-hooks-decision-semantics` | 修复 | 4 | 11 | 0 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 80 | `shadow-080-m2-config-provider-reliability` | 修复 | 4 | 12 | 0 | 3 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 81 | `shadow-081-m2-http-single-source` | 修复 | 3 | 19 | 0 | 4 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 82 | `shadow-082-m2-http-parse-hardening` | 修复 | 4 | 10 | 0 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 83 | `shadow-083-m2-mcp-sse-reconnect-bound` | 修复 | 1 | 6 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 84 | `shadow-084-m2-provider-idle-timeout-symmetry` | 修复 | 1 | 6 | 0 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 85 | `shadow-085-m2-hooks-async-rewake-nonblocking` | 修复 | 1 | 6 | 0 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 86 | `shadow-086-m2-single-source-constants-and-reload-observability` | 修复 | 3 | 8 | 0 | 2 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 87 | `shadow-087-m2-mcp-transport-id-and-bound` | 修复 | 4 | 10 | 0 | 1 | 0 | 中 | 有 | — | 3 | A2 promote → archive |
| 88 | `shadow-088-m2-hooks-rewake-signal-death` | 修复 | 2 | 6 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 89 | `shadow-089-m2-mcp-frame-classification` | 修复 | 5 | 15 | 0 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 90 | `shadow-090-m3-anthropic-wire-contract` | 修复 | 5 | 11 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 91 | `shadow-091-m3-anthropic-reliability-symmetry` | 修复 | 3 | 9 | 0 | 2 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 92 | `shadow-092-m3-memory-replace-loop-safety` | 修复 | 2 | 6 | 0 | 0 | **6** | 中 | 有 | — | 0 | A3 先修测试绑定 → promote → archive |
| 93 | `shadow-093-m3-constant-semantics-dead-surface` | 修复 | 6 | 15 | 0 | 2 | **1** | 中 | 有 | — | 0 | A3 先修测试绑定 → promote → archive |
| 94 | `shadow-094-m3-anthropic-warmup-wire-compliance` | 修复 | 3 | 12 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 95 | `shadow-095-m3-idle-message-single-source-and-retry-loop-hygiene` | 修复 | 3 | 10 | 0 | 2 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 96 | `shadow-096-m3-anthropic-tools-wire-translation` | 修复 | 3 | 7 | 0 | 2 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 97 | `shadow-097-m3-subagent-result-budget` | 修复 | 2 | 7 | 0 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 98 | `shadow-098-m3-compaction-summary-cap-enforcement` | 修复 | 3 | 8 | 0 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 99 | `shadow-099-m3-role-alternation-after-failure` | 修复 | 3 | 5 | 0 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 100 | `shadow-100-m3-anthropic-resilience` | 修复 | 3 | 10 | 0 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 101 | `shadow-101-m3-subagent-production-wiring` | 修复 | 2 | 7 | 0 | 2 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 102 | `shadow-102-m3-compaction-production-trigger` | 修复 | 3 | 8 | 0 | 2 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 103 | `shadow-103-m3-memory-hardening-and-dead-surface` | 修复 | 3 | 9 | 0 | 2 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 104 | `shadow-104-m3-auto-compaction-preserves-unsent-user` | 修复 | 0 | 6 | 6 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 105 | `shadow-105-m3-subagent-result-budget-fallback-discriminator` | 修复 | 0 | 5 | 5 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 106 | `shadow-106-m3-compaction-event-identity` | 修复 | 0 | 5 | 5 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 107 | `shadow-107-m3-placeholder-dedup-any-assistant` | 修复 | 0 | 6 | 6 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 108 | `shadow-108-m3-backoff-predicate-single-source` | 修复 | 0 | 5 | 5 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 109 | `shadow-109-m3-memory-index-name-coordinates` | 修复 | 0 | 6 | 6 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 110 | `shadow-110-m3-compaction-inputs-production-wiring` | 修复 | 0 | 5 | 5 | 3 | 0 | 中 | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 111 | `shadow-111-m3-review-test-effectiveness` | 修复 | 0 | 5 | 5 | 3 | 0 | 中 | 有 | — | 3 | A2 规则拆入各 crate capability → archive |
| 112 | `shadow-112-m3-role-alternation-timeout-chain` | 修复 | 0 | 4 | 4 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 113 | `shadow-113-m3-subagent-tool-only-result-reachability` | 修复 | 0 | 4 | 4 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 114 | `shadow-114-m3-micro-preserves-file-state` | 修复 | 0 | 4 | 4 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 115 | `shadow-115-m3-compaction-trigger-zero-copy` | 修复 | 0 | 3 | 3 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 116 | `shadow-116-m3-warmup-prefix-cost-alignment` | 修复 | 0 | 3 | 3 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 117 | `shadow-117-m3-compaction-counter-seeding` | 修复 | 0 | 4 | 4 | 2 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 118 | `shadow-118-m3-review-tail-cleanups` | 修复 | 0 | 5 | 5 | 3 | **1** | 中 | 有 | — | 2 | A3 先修测试绑定 → promote → archive |
| 119 | `shadow-119-m4-redaction-shape-completeness` | 修复 | 0 | 9 | 9 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 120 | `shadow-120-m4-ssh-security-resource-class` | 修复 | 0 | 10 | 10 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 121 | `shadow-121-m4-ssh-production-wiring` | 修复 | 0 | 5 | 5 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 122 | `shadow-122-m4-subprocess-output-cap-class` | 修复 | 0 | 5 | 5 | 2 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 123 | `shadow-123-m4-ws-seq-session-level` | 修复 | 0 | 4 | 4 | 1 | 0 | 中 | 有 | — | 1 | A2 promote → archive |
| 124 | `shadow-124-m4-ssh-tool-gate-boundary-class` | 修复 | 6 | 14 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 125 | `shadow-125-m4-ssh-config-endpoint-resolution` | 修复 | 4 | 15 | 0 | 2 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 126 | `shadow-126-m4-sandbox-process-tree-kill` | 修复 | 4 | 7 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 127 | `shadow-127-m4-child-output-cap-drain-semantics` | 修复 | 8 | 13 | 0 | 4 | 0 | 中 | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 128 | `shadow-128-m4-ssh-sdk-wiring-test-shape` | 修复 | 13 | 18 | 0 | 4 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 129 | `shadow-129-m4-bash-shell-command-prefix` | 修复 | 5 | 6 | 0 | 2 | 0 | 中 | 有 | 有 | 0 | A2 规则拆入各 crate capability → archive |
| 130 | `shadow-130-m4-tui-keyboard-protocol` | 修复 | 4 | 6 | 0 | 2 | 0 | 中 | 有 | 有 | 0 | A2 规则拆入各 crate capability → archive |
| 131 | `shadow-131-m4-tui-visual-overhaul` | 修复 | 10 | 42 | 0 | 2 | 0 | 中 | 有 | 有 | 0 | A2 规则拆入各 crate capability → archive |
| 132 | `shadow-132-m4-tui-input-review-fix` | 修复 | 4 | 17 | 0 | 2 | 0 | 中 | 有 | 有 | 0 | A2 规则拆入各 crate capability → archive |
| 133 | `shadow-133-m4-tool-deadline-spawn-race-fix` | 修复 | 1 | 6 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 134 | `shadow-134-m4-config-init-sample` | 修复 | 3 | 4 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 135 | `shadow-135-m4-effort-default-wiring` | 修复 | 4 | 9 | 0 | 2 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 136 | `shadow-136-m4-deepseek-reasoning-replay` | 修复 | 3 | 11 | 0 | 2 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 137 | `shadow-137-m4-reasoning-persistence` | 修复 | 4 | 12 | 0 | 4 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 138 | `shadow-138-m4-anthropic-budget-clamp` | 修复 | 2 | 3 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 139 | `shadow-139-m4-cli-config-review-fixes` | 修复 | 4 | 6 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 140 | `shadow-140-m4-tui-wrap-parity` | 修复 | 2 | 4 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 141 | `shadow-141-m4-tui-bang-shell-exec` | 修复 | 5 | 18 | 0 | 4 | 0 | EN | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 142 | `shadow-142-m4-tui-input-completion` | 修复 | 5 | 28 | 0 | 2 | 0 | EN | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 143 | `shadow-143-m4-turn-boundary-no-hard-ceiling` | 修复 | 2 | 6 | 0 | 2 | 0 | 中 | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 144 | `shadow-144-m4-model-limits-configurable` | 修复 | 4 | 11 | 0 | 3 | 0 | 中 | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 145 | `shadow-145-m4-terminal-hangup-lifecycle` | 修复 | 2 | 3 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 146 | `shadow-146-m4-tui-exit-arms-and-input-source-lifecycle` | 修复 | 3 | 9 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 147 | `shadow-147-m4-session-limits-resolution-chain-assembly` | 修复 | 3 | 7 | 0 | 3 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 148 | `shadow-148-m4-subagent-boundary-inheritance` | 修复 | 3 | 8 | 0 | 1 | 0 | 中 | 有 | — | 2 | A2 promote → archive |
| 149 | `shadow-149-m4-tui-live-event-bus` | 修复 | 4 | 11 | 0 | 2 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 150 | `shadow-150-m4-token-usage-truthfulness` | 修复 | 3 | 11 | 0 | 4 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 151 | `shadow-151-m4-timeline-merge-tool-visibility` | 修复 | 4 | 19 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 152 | `shadow-152-m4-input-editing-cursor-ime` | 修复 | 4 | 12 | 0 | 2 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 153 | `shadow-153-m4-permission-ask-approval-gate` | 修复 | 4 | 13 | 0 | 3 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 154 | `shadow-154-m4-footer-ctx-percent-precision` | 修复 | 2 | 13 | 0 | 1 | **1** | 中 | 有 | — | 0 | A3 先修测试绑定 → promote → archive |
| 155 | `shadow-155-m4-session-log-delta-consolidation` | 修复 | 4 | 39 | 0 | 6 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 156 | `shadow-156-m4-web-search-fetch-tools` | 修复 | 3 | 26 | 0 | 3 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 157 | `shadow-157-m4-grep-ripgrep-kernel` | 修复 | 2 | 18 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 158 | `shadow-158-m4-default-system-prompt-baseline` | 修复 | 3 | 43 | 1 | 3 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 159 | `shadow-159-m4-agents-md-auto-load-wiring` | 修复 | 2 | 17 | 0 | 2 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 160 | `shadow-160-m4-memory-recall-wiring` | 修复 | 9 | 63 | 0 | 4 | **2** | 中 | 有 | — | 0 | A3 先修测试绑定 → promote → archive |
| 161 | `shadow-161-m4-mcp-production-wiring` | 修复 | 3 | 13 | 0 | 2 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 162 | `shadow-162-m4-serve-real-execution-chain` | 修复 | 2 | 16 | 0 | 1 | **1** | 中 | 有 | — | 0 | A3 先修测试绑定 → promote → archive |
| 163 | `shadow-163-m4-hooks-production-firing` | 修复 | 3 | 15 | 0 | 2 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 164 | `shadow-164-m4-lua-agents-flags-extension-wiring` | 修复 | 5 | 19 | 0 | 4 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 165 | `shadow-165-m4-audit-production-entry` | 修复 | 4 | 12 | 0 | 3 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 166 | `shadow-166-m4-orphan-hangup-hardening` | 修复 | 3 | 8 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 167 | `shadow-167-m4-tui-markdown-table-rendering` | 修复 | 1 | 3 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 168 | `shadow-168-m4-approval-ask-no-timeout` | 修复 | 1 | 3 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 169 | `shadow-169-m4-approval-dialog-reliability` | 修复 | 3 | 17 | 0 | 2 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 170 | `shadow-170-m4-footer-cache-stat-label` | 修复 | 1 | 2 | 0 | 1 | **1** | 中 | 有 | — | 0 | A3 先修测试绑定 → promote → archive |
| 171 | `shadow-171-m4-skills-model-visibility` | 修复 | 3 | 15 | 0 | 3 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 172 | `shadow-172-m4-lazy-module-instructions` | 修复 | 5 | 29 | 0 | 4 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 173 | `shadow-173-m4-compaction-reassembly` | 修复 | 3 | 19 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 174 | `shadow-174-m4-todo-status-and-reminder` | 修复 | 3 | 20 | 0 | 2 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 175 | `shadow-175-m4-live-bus-lagged-visibility` | 修复 | 1 | 3 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 176 | `shadow-176-m4-tui-render-discipline` | 修复 | 5 | 19 | 0 | 1 | 0 | 中 | 有 | — | 0 | A2 promote → archive |
| 177 | `shadow-177-m4-tui-command-text-rendering` | 修复 | 4 | 14 | 0 | 2 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 178 | `shadow-178-m5-clear-session` | 新特性 | 1 | 10 | 0 | 4 | 0 | 中 | 有 | 有 | 4 | A2 规则拆入各 crate capability → archive |
| 179 | `shadow-179-m5-post-compact-file-restore` | 新特性 | 1 | 8 | 0 | 1 | 0 | EN | 有 | 有 | 1 | A2 promote → archive |
| 180 | `shadow-180-m5-memory-quality-overhaul` | 新特性 | 6 | 40 | 0 | 7 | **3** | 中 | 有 | — | 0 | A3 先修测试绑定 → promote → archive |
| 181 | `shadow-181-m5-image-input-pipeline` | 新特性 | 5 | 36 | 0 | 7 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 182 | `shadow-182-m5-tui-status-mode-effort` | 新特性 | 0 | 27 | 27 | 4 | **3** | EN | 有 | — | 0 | A3 先修测试绑定 → promote → archive |
| 183 | `shadow-183-tui-mcp-completion` | 新特性 | 0 | 18 | 18 | 2 | 0 | 中 | **缺** | — | 0 | A2 规则拆入各 crate capability → archive |
| 184 | `shadow-184-hooks-robustness-observability` | 新特性 | 0 | 25 | 25 | 7 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 185 | `shadow-185-m5-tui-viewport-rendering` | 新特性 | 3 | 8 | 0 | 2 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 186 | `shadow-186-m5-mcp-concurrent-startup` | 新特性 | 0 | 34 | 34 | 3 | 0 | 中 | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 187 | `shadow-187-subagent-attribution-observability` | 新特性 | 6 | 25 | 0 | 6 | 0 | 中 | 有 | 有 | 2 | A2 规则拆入各 crate capability → archive |
| 188 | `shadow-188-subagent-parallel-fanout` | 新特性 | 5 | 16 | 0 | 1 | 0 | 中 | 有 | 有 | 2 | A2 promote → archive |
| 189 | `shadow-189-askuserquestion-tool` | 新特性 | 7 | 52 | 0 | 5 | 0 | EN | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 190 | `shadow-190-cache-observability-wiring` | 新特性 | 6 | 23 | 0 | 5 | **1** | EN | 有 | — | 4 | A3 先修测试绑定 → promote → archive |
| 191 | `shadow-191-debug-surface` | 新特性 | 3 | 11 | 0 | 6 | 0 | EN | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 192 | `shadow-192-tui-resume` | 新特性 | 0 | 21 | 21 | 2 | 0 | EN | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 193 | `shadow-193-checkpoint-rewind` | 新特性 | 0 | 24 | 24 | 3 | 0 | EN | 有 | — | 3 | A2 规则拆入各 crate capability → archive |
| 194 | `shadow-194-session-list-facts-cache` | 新特性 | 0 | 16 | 16 | 2 | 0 | EN | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 195 | `shadow-195-tui-input-multiline-editing` | 新特性 | 0 | 16 | 16 | 2 | 0 | EN | 有 | — | 4 | A2 规则拆入各 crate capability → archive |
| 196 | `shadow-196-tui-prompt-history` | 新特性 | 0 | 14 | 14 | 2 | 0 | EN | 有 | — | 2 | A2 规则拆入各 crate capability → archive |
| 197 | `shadow-197-interrupt-responsiveness` | 新特性 | 0 | 13 | 13 | 3 | **1** | EN | 有 | — | 3 | A3 先修测试绑定 → promote → archive |
| 198 | `shadow-198-compaction-reactive-recovery` | 新特性 | 0 | 15 | 15 | 2 | 0 | EN | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 199 | `shadow-199-partial-compact-pivot` | 新特性 | 0 | 16 | 16 | 3 | 0 | EN | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 200 | `shadow-200-context-collapse` | 新特性 | 0 | 14 | 14 | 1 | 0 | EN | 有 | — | 0 | A2 promote → archive |
| 201 | `shadow-201-post-compact-isolation-audit` | 新特性 | 0 | 8 | 8 | 1 | 0 | EN | 有 | — | 0 | A2 promote → archive |
| 202 | `shadow-202-lsp-client-base` | 新特性 | 0 | 26 | 26 | 1 | 0 | EN | 有 | — | 0 | A2 promote → archive |
| 203 | `shadow-203-lsp-manager-tool-config` | 新特性 | 0 | 27 | 27 | 3 | 0 | EN | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 204 | `shadow-204-lsp-diagnostics-wiring` | 新特性 | 0 | 37 | 37 | 6 | 0 | EN | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 205 | `shadow-205-minimal-startup-profile` | 新特性 | 0 | 22 | 22 | 5 | **1** | EN | 有 | — | 0 | A3 先修测试绑定 → promote → archive |
| 206 | `shadow-206-minimal-prompt-and-tools` | 新特性 | 0 | 14 | 14 | 2 | 0 | EN | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 207 | `shadow-207-minimal-discovery-gates` | 新特性 | 0 | 19 | 19 | 1 | 0 | EN | 有 | — | 1 | A2 promote → archive |
| 208 | `shadow-208-subagent-budget-harvest-result-fix` | 新特性 | 0 | 22 | 22 | 3 | 0 | EN | 有 | — | 3 | A2 规则拆入各 crate capability → archive |
| 209 | `shadow-209-subagent-review-fixes` | 新特性 | 0 | 12 | 12 | 1 | 0 | EN | 有 | — | 3 | A2 promote → archive |
| 211 | `shadow-211-subagent-run-logs` | 新特性 | 0 | 21 | 21 | 1 | 0 | EN | 有 | — | 3 | A2 promote → archive |
| 212 | `shadow-212-tui-footer-narrow-multiline` | 新特性 | 0 | 16 | 16 | 1 | 0 | EN | 有 | — | 0 | A2 promote → archive |
| 213 | `shadow-213-tui-subagent-live-view` | 新特性 | 0 | 25 | 25 | 3 | 0 | EN | 有 | — | 0 | A2 规则拆入各 crate capability → archive |
| 214 | `shadow-214-tui-narrow-table-adaptive` | 新特性 | 0 | 19 | 19 | 1 | 0 | EN | 有 | — | 0 | A2 promote → archive |
| 215 | `shadow-215-subagent-record-full-injection-bounded` | 新特性 | 0 | 8 | 8 | 1 | 0 | EN | 有 | — | 2 | A2 promote → archive |
| 216 | `shadow-216-stream-idle-retry-and-window-raise` | 新特性 | 5 | 22 | 0 | 6 | 0 | 中 | 有 | — | 1 | A2 规则拆入各 crate capability → archive |
| 217 | `shadow-217-skill-allowed-tools-enforcement` | 新特性 | 2 | 11 | 0 | 3 | 0 | 中 | 有 | 有 | 3 | A2 规则拆入各 crate capability → archive |
| 218 | `shadow-218-glob-ignore-semantics` | 新特性 | 0 | 18 | 18 | 1 | 0 | EN | 有 | — | 1 | A2 promote → archive |
| 219 | `shadow-219-tool-start-observability-queued-state` | 新特性 | 0 | 17 | 17 | 4 | 0 | EN | 有 | — | 3 | A2 规则拆入各 crate capability → archive |
| 220 | `shadow-220-frontmatter-split-semantics` | 新特性 | 0 | 11 | 11 | 1 | 0 | EN | 有 | — | 3 | A2 promote → archive |
| 221 | `shadow-221-experimental-command-wiring` | 新特性 | 4 | 7 | 0 | 2 | 0 | 中 | 有 | 有 | 3 | A2 规则拆入各 crate capability → archive |

> 合计 220 行；`无测试` 列非 0 的合约共 17 个（30 条场景），必须在 promote 之前处理。
> `边界方言` 列取值 `中`/`EN`，迁移后应全部收敛为一种（建议中文，与 187 个存量一致）。


## 10. 附录 B — 只读复现命令

```bash
# 库健康总览
agent-spec audit --spec-dir specs --format text

# 全量 lint 严重度分布（当前 0 ERROR / 0 WARN / 434 INFO）
agent-spec lint --min-score 0.7 specs/shadow-*.spec.md --format text \
  | grep -E '^\s*\[(ERROR|WARN|INFO)' | sed -E 's/.*\[([A-Z]+).*/\1/' | sort | uniq -c

# 归档现况（当前：No specs selected）
agent-spec archive --dry-run

# 单合约裁决矩阵（Rule × Scenario × Test × Verdict × Provenance）
agent-spec matrix specs/shadow-160-m4-memory-recall-wiring.spec.md --code . --format markdown

# 反查某合约绑定的测试是否真实存在
agent-spec parse specs/shadow-092-m3-memory-replace-loop-safety.spec.md --format json
rg -n 'fn test_replace_case_insensitive' crates   # 0 命中 → 该场景永远 Skip

# 跨 crate 射程实证（同一合约换 --code 的差异）
agent-spec lifecycle --code crates/shadow-lua specs/shadow-077-m2-lua-plugin-trust-hardening.spec.md
agent-spec lifecycle --code .              specs/shadow-077-m2-lua-plugin-trust-hardening.spec.md
```

工具语义依据（只读核对）：`/root/project/reference/agent-spec/`
`src/spec_verify/test_verifier.rs`（工作区根解析 / `-p` 参数 / Skip 判定）、
`src/spec_verify/boundaries.rs`（无 change set 即不跑 / 无 allow-list 即放行）、
`src/spec_gateway/lifecycle.rs:242`（`is_passing` = failed+skipped+uncertain 全为 0）、
`src/spec_archive.rs`（`done` 标签 + 指纹匹配的通过证据）、
`src/spec_parser/parser.rs:452-499`（选择器字段块模式 / 非步骤文本丢弃）。

---

## 11. 附录 C — 与本次审计无关但需知晓的现场状态

- 工作区有 **5 个合约文件处于未提交修改**（`003/032/160/162/180`），且另一个 agent 正在做对应代码修复；审计期间 `cargo test -p shadow-core --no-run` 曾因该在途改动失败（`shadow_rollout::session_file_name` 找不到 / `MemorySettings::default` 缺失），随后 `cargo check -p shadow-core` 恢复通过 —— **该构建状态属对方在途工作，本报告未触碰**。P0.1 必须先等它收尾。
- 缺号 `shadow-210` 未在 git 历史中发现对应删除记录，迁移时按"编号唯一即可"处理，不必补号。
